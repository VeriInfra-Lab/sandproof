"""Bounded local transport for the privileged fan-out guest adapter."""

from concurrent.futures import ThreadPoolExecutor
import logging
import os
from pathlib import Path
import socket
import re
import select
import stat
import struct
import time

from .control import GuestFanout, private_directory
from .linux import MAX_MESSAGE, _decode, _encode, _packet, _receive

CONTROL_PORT = 770
LOGGER = logging.getLogger(__name__)


def _dispatch(owner, message, checkpoint=None):
    if type(message) is not dict:
        raise ValueError("invalid fan-out operation")
    operation = message.get("operation")
    if checkpoint is not None and isinstance(operation, str) and operation.startswith("checkpoint_"):
        return checkpoint.dispatch(message)
    if (operation in {"start", "observe", "release"} and checkpoint is not None
            and getattr(checkpoint, "blocks_fanout", lambda: False)()):
        raise ValueError("fan-out is held for a whole-VM freeze")
    if checkpoint is not None and operation in {"observe", "release"}:
        historical = getattr(checkpoint, "branch_control", lambda _: None)(message)
        if historical is not None:
            return historical
    if owner is None:
        raise ValueError("fan-out is disabled for this guest")
    if operation == "probe" and message.keys() == {"operation"}:
        return owner.probe()
    if operation == "start" and message.keys() == {"operation", "plan"}:
        return owner.start(message["plan"])
    if operation == "observe" and message.keys() == {"operation", "batch_id"}:
        return owner.observe(message["batch_id"])
    if operation == "release" and message.keys() in (
        {"operation", "batch_id"}, {"operation", "batch_id", "branch_id"},
    ):
        return owner.release(message["batch_id"], message.get("branch_id"))
    raise ValueError("invalid fan-out operation")


TRANSFER_SECONDS = 90
IMPORT_FRAMED_VERSION = 2
CAPTURE_FAILURE_WIRE = {"checkpoint_capture_failure_cleanup", "checkpoint_capture_failure_observe"}


def import_trailer(manifest_sha256):
    return b"SPC-END\0" + bytes.fromhex(manifest_sha256)


class _MaterialReader:
    def __init__(self, connection, length, deadline, last, trailer):
        self.connection = connection
        self.remaining = length
        self.deadline = deadline
        self.last = last
        self.trailer = trailer

    def read(self, size):
        if self.remaining:
            data = _read_exact(self.connection, min(self.remaining, size), self.deadline)
            self.remaining -= len(data)
            return data
        if self.last:
            if self.trailer is not None:
                if _read_exact(self.connection, len(self.trailer), self.deadline) != self.trailer:
                    raise ValueError("checkpoint import end marker differs from the manifest")
                return b""
            self.connection.settimeout(_remaining(self.deadline))
            return self.connection.recv(1)
        return b""


def _material_exchange(owner, connection, message):
    from .checkpoint import Plan, VERSION
    from .checkpoint_material import BLOCK, MAX_HOST_PLAN_BYTES, _host_records

    operation = message["operation"]
    reading = operation == "checkpoint_material_read"
    expected = {"operation", "version", "plan", "ordinal"} if reading else {
        "operation", "version", "plan", "original_operation", "original_source",
    }
    versions = (VERSION,) if reading else (VERSION, IMPORT_FRAMED_VERSION)
    if message.keys() != expected or type(message["version"]) is not int or message["version"] not in versions:
        raise ValueError("invalid checkpoint material request")
    plan = Plan.parse(message["plan"])
    deadline = time.monotonic() + TRANSFER_SECONDS
    if reading:
        ordinal = message["ordinal"]
        with owner.export_materials(plan, ordinal=ordinal) as export:
            if type(ordinal) is not int or not 0 <= ordinal < len(export.readers) or export.readers[ordinal] is None:
                raise ValueError("invalid material ordinal")
            connection.settimeout(_remaining(deadline))
            _write_frame(connection, {"status": "stream", "plan": plan.wire(),
                                      "ordinal": ordinal, "file": export.files[ordinal]})
            for chunk in iter(lambda: export.readers[ordinal].read(BLOCK), b""):
                connection.settimeout(_remaining(deadline))
                connection.sendall(chunk)
        return
    count = int.from_bytes(_read_exact(connection, 4, deadline), "big")
    if not 0 < count <= MAX_HOST_PLAN_BYTES:
        raise ValueError("invalid host adoption manifest length")
    manifest = bytes(_read_exact(connection, count, deadline))
    original_operation, original_source = message["original_operation"], message["original_source"]
    records = _host_records(plan, manifest, original_operation, original_source)
    trailer = import_trailer(plan.material_sha256) if message["version"] == IMPORT_FRAMED_VERSION else None
    readers = tuple(_MaterialReader(connection, row["bytes"], deadline, index == len(records) - 1, trailer)
                    for index, row in enumerate(records))
    owner.import_materials(plan, manifest, original_operation, original_source, readers)
    if any(reader.remaining for reader in readers):
        # An existing verified import can return before consuming duplicate
        # bytes. Drain exact framing before acknowledging the replay.
        from .checkpoint_material import _hash_stream
        for reader, row in zip(readers, records, strict=True):
            if _hash_stream(reader, row["bytes"]) != bytes(row["sha256"]):
                raise ValueError("replayed material bytes differ from adoption")
    connection.settimeout(_remaining(deadline))
    _write_frame(connection, {"status": "imported", "plan": plan.wire()})


def _capture_failure_exchange(owner, connection, message):
    from .checkpoint import VERSION
    from .checkpoint_material import MAX_HOST_PLAN_BYTES

    if (message.keys() != {"operation", "version", "plan", "manifest_sha256"}
            or type(message["version"]) is not int):
        raise ValueError("invalid framed failed capture request")
    deadline = time.monotonic() + TRANSFER_SECONDS
    count = int.from_bytes(_read_exact(connection, 4, deadline), "big")
    if not 0 < count <= MAX_HOST_PLAN_BYTES:
        raise ValueError("failed capture manifest exceeds its bound")
    manifest = bytes(_read_exact(connection, count, deadline)).decode()
    reply = owner.dispatch(dict(message, version=VERSION, manifest=manifest))
    connection.settimeout(_remaining(deadline))
    _write_frame(connection, reply)


def _reply_message(owner, connection, message, send, checkpoint=None, *, framed=False):
    try:
        try:
            if (checkpoint is not None and framed and type(message) is dict
                    and type(message.get("operation")) is str and message["operation"] in CAPTURE_FAILURE_WIRE
                    and message.get("version") == IMPORT_FRAMED_VERSION):
                _capture_failure_exchange(checkpoint, connection, message)
                return
            if (checkpoint is not None and framed and type(message) is dict
                    and message.get("operation") in ("checkpoint_material_read", "checkpoint_material_import")):
                try:
                    _material_exchange(checkpoint, connection, message)
                except (OSError, ValueError, RecursionError, RuntimeError) as error:
                    LOGGER.warning("%s interrupted (%s, errno=%s)", message["operation"],
                                   type(error).__name__, getattr(error, "errno", None))
                    return
                return
            result = _dispatch(owner, message, checkpoint)
        except (ValueError, RecursionError):
            result = {"status": "rejected"}
        connection.settimeout(1)
        send(connection, result)
    except OSError:
        # Disconnect, timeout, or a filesystem error is an inconclusive
        # exchange. The caller can observe the original batch identity.
        return


def _reply(owner, connection, receive, send, checkpoint=None):
    connection.settimeout(1)
    try:
        try:
            message = receive(connection)
            if message is None:
                return
        except (ValueError, RecursionError):
            connection.settimeout(1)
            send(connection, {"status": "rejected"})
            return
    except OSError:
        return
    _reply_message(owner, connection, message, send, checkpoint, framed=receive is _read_frame)


def _remaining(deadline):
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise TimeoutError("fan-out control exchange expired")
    return remaining


def _read_exact(connection, size, deadline):
    result = bytearray()
    while len(result) < size:
        connection.settimeout(_remaining(deadline))
        chunk = connection.recv(size - len(result))
        if not chunk:
            raise OSError("fan-out control exchange ended")
        result.extend(chunk)
    return result


def _read_frame(connection, deadline=None):
    if deadline is None:
        deadline = time.monotonic() + connection.gettimeout()
    size = int.from_bytes(_read_exact(connection, 4, deadline), "big")
    if not 1 <= size <= MAX_MESSAGE:
        raise ValueError("invalid fan-out stream frame length")
    return _decode(_read_exact(connection, size, deadline))


def _write_frame(connection, value):
    payload = _encode(value)
    connection.sendall(len(payload).to_bytes(4, "big") + payload)


def _serve_vsock_connection(owner, connection, checkpoint):
    with connection:
        _reply(owner, connection, _read_frame, _write_frame, checkpoint)


def _serve_vsock_message(owner, connection, message, checkpoint):
    with connection:
        _reply_message(owner, connection, message, _write_frame, checkpoint, framed=True)


def serve_vsock(owner, *, checkpoint=None, after_listen=None, max_workers=16):
    """Serve host-originated requests only on Firecracker's VM-private channel."""
    with (socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM) as listener,
          ThreadPoolExecutor(max_workers=max_workers, thread_name_prefix="vsock-worker") as executor):
        listener.bind((socket.VMADDR_CID_ANY, CONTROL_PORT))
        listener.listen(max(16, max_workers))
        if after_listen is not None:
            after_listen()
        while True:
            connection, peer = listener.accept()
            if peer[0] != socket.VMADDR_CID_HOST:
                connection.close()
                continue
            try:
                readable = bool(select.select([connection], [], [], 0)[0])
            except (OSError, TypeError, ValueError):
                readable = False
            if not readable:
                try:
                    executor.submit(_serve_vsock_connection, owner, connection, checkpoint)
                except BaseException:
                    connection.close()
                    raise
                continue
            try:
                connection.settimeout(1)
                try:
                    message = _read_frame(connection)
                except (ValueError, RecursionError):
                    connection.settimeout(1)
                    _write_frame(connection, {"status": "rejected"})
                    connection.close()
                    continue
            except OSError:
                connection.close()
                continue
            if (checkpoint is not None and type(message) is dict
                    and message.get("operation") in ("checkpoint_material_read", "checkpoint_material_import")):
                try:
                    executor.submit(_serve_vsock_message, owner, connection, message, checkpoint)
                except BaseException:
                    connection.close()
                    raise
            else:
                _serve_vsock_message(owner, connection, message, checkpoint)


def _firecracker_exchange(connection, request, deadline):
    connection.sendall(f"CONNECT {CONTROL_PORT}\n".encode("ascii"))
    line = bytearray()
    while len(line) < 16 and not line.endswith(b"\n"):
        line.extend(_read_exact(connection, 1, deadline))
    if not re.fullmatch(rb"OK [1-9][0-9]{0,9}\n", line):
        raise OSError("Firecracker fan-out control connection refused")
    connection.settimeout(max(0.001, deadline - time.monotonic()))
    _write_frame(connection, request)
    response = _read_frame(connection, deadline)
    if type(response) is not dict:
        raise OSError("fan-out operation result unavailable")
    return response


def call_firecracker_vsock(uds, request, timeout):
    """The caller owns and verifies this exact runtime's protected UDS path."""
    if timeout <= 0:
        raise ValueError("positive control timeout required")
    deadline = time.monotonic() + timeout
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(timeout)
        connection.connect(os.fspath(uds))
        return _firecracker_exchange(connection, request, deadline)


def serve(owner, endpoint):
    """Serve one request at a time after claiming the incarnation's journal."""
    endpoint = Path(endpoint)
    private_directory(endpoint.parent)
    try:
        meta = endpoint.lstat()
    except FileNotFoundError:
        pass
    else:
        if not stat.S_ISSOCK(meta.st_mode) or meta.st_uid != os.geteuid():
            raise ValueError("fan-out control endpoint occupied")
        endpoint.unlink()
    with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as listener:
        listener.bind(str(endpoint))
        endpoint.chmod(0o600)
        listener.listen(16)
        try:
            while True:
                connection, _ = listener.accept()
                with connection:
                    peer = connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
                    _, uid, _ = struct.unpack("iII", peer)
                    if uid == os.geteuid():
                        _reply(owner, connection, _receive, _packet)
        finally:
            endpoint.unlink(missing_ok=True)


def serve_from_checkpoint(backend, *, state, checkpoint_id, endpoint=None,
                          max_branches, max_batches, ports, workload=None, checkpoint=None,
                          whole_vm=False, after_listen=None):
    """Use at the trusted workload's single-threaded preparation boundary."""
    if endpoint is not None and (checkpoint is not None or after_listen is not None):
        raise ValueError("workspace checkpoint requires the host-only vsock")
    with GuestFanout(state, checkpoint_id, backend, max_branches=max_branches,
                     max_batches=max_batches, ports=ports) as owner:
        locks = (owner._lock,) if checkpoint is None else (owner._lock, checkpoint.lock)
        backend.attach_prepared_donor(workload, manager_fds=locks)
        try:
            if whole_vm and checkpoint is not None:
                from .whole_vm import WholeVmGuest
                checkpoint = WholeVmGuest(checkpoint, owner)
            if endpoint is None:
                # The donor fork must precede the listener and any background
                # work. Its ready reply is independent of workspace tooling.
                serve_vsock(owner, checkpoint=checkpoint, after_listen=after_listen)
            else:
                serve(owner, endpoint)
        finally:
            backend.close()


def call(endpoint, request, timeout):
    with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as connection:
        connection.settimeout(timeout)
        connection.connect(os.fspath(endpoint))
        _packet(connection, request)
        response = _receive(connection)
        if type(response) is not dict:
            raise OSError("fan-out operation result unknown")
        return response
