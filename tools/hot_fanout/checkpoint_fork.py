"""Historical branch activation on the existing, authenticated guest listener."""

from dataclasses import asdict
import ctypes
import hashlib
import http.client
import json
import os
from pathlib import Path
import select
import shutil
import socket
import threading
import time

from .checkpoint import Plan, VERSION
from .checkpoint_linux import Process, _pids
from .checkpoint_restore import LinuxRestoreEffects, _process
from .control import identifier, private_directory, sync_directory
from .linux import ENVD_SHA256, _owns_tcp_listener, _root, _spawn_member, _status, _wait_exit, pin_envd

# Same isolated SDK 0.9.0 bytes recorded in the workspace guest asset lock.
WORKSPACE_ENVD_SHA256 = "ba9241eb02f6eb7a540b32f30966635d23dab35535811ecadc6965eb365164ab"
ROUTE = "checkpoint_fork_route"
ENV = {"PATH": "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin", "LANG": "C.UTF-8"}


def _close_extra(keep):
    for entry in Path("/proc/self/fd").iterdir():
        fd = int(entry.name)
        if fd > 2 and fd not in keep:
            try:
                os.close(fd)
            except OSError:
                pass


def _port(value):
    if type(value) is not int or not 31000 <= value < 31100:
        raise ValueError("invalid original branch port")
    return value


def _pump(first, second):
    other = {first: second, second: first}
    pending = {first: b"", second: b""}
    read_open = {first, second}
    write_open = {first, second}
    first.setblocking(False)
    second.setblocking(False)
    while read_open or any(pending.values()):
        read, write, _ = select.select(
            [source for source in read_open if not pending[other[source]]],
            [target for target, buffer in pending.items() if buffer], [], 300,
        )
        if not read and not write:
            return
        for source in read:
            try:
                block = source.recv(64 * 1024)
            except BlockingIOError:
                continue
            if block:
                pending[other[source]] = block
            else:
                read_open.discard(source)
        for target in write:
            try:
                sent = target.send(pending[target])
            except BlockingIOError:
                continue
            pending[target] = pending[target][sent:]
        for target in tuple(write_open):
            if other[target] not in read_open and not pending[target]:
                target.shutdown(socket.SHUT_WR)
                write_open.remove(target)


def _bridge(incoming, netns, port, slots):
    try:
        with incoming:
            # Socket creation (and therefore its network namespace) must be
            # done by the branch worker after entering the pinned namespace.
            os.setns(netns, 0)
            with socket.create_connection(("127.0.0.1", port), timeout=3) as inside:
                _pump(incoming, inside)
    except OSError:
        pass
    finally:
        slots.release()


def _relay(listener, netns, port):
    _close_extra({listener.fileno(), netns})
    slots = threading.BoundedSemaphore(16)
    while True:
        incoming, _ = listener.accept()
        if not slots.acquire(blocking=False):
            incoming.close()
            continue
        threading.Thread(target=_bridge, args=(incoming, netns, port, slots), daemon=True).start()


def _binary_digest(value):
    blob = json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()
    return list(hashlib.sha256(blob).digest())


class BranchListeners:
    def __init__(self, checkpoint, native, data, workspace_envd=None):
        self.checkpoint = checkpoint
        self.native = native
        self.envd = native.envd if workspace_envd is None else Path(workspace_envd)
        self.envd_sha256 = ENVD_SHA256 if workspace_envd is None else WORKSPACE_ENVD_SHA256
        self.data = Path(data)
        self.effects = LinuxRestoreEffects(None, checkpoint.candidate_lookup)
        private_directory(self.data)

    def launch(self, plan, receipt, port, token):
        candidate = self.checkpoint.candidate_lookup(plan)
        if candidate is None or self.effects.candidate_state(plan, receipt) != "T":
            raise ValueError("original historical process is no longer stopped")
        keeper = candidate.init
        scope = Path("/proc") / str(keeper.pid) / "ns"
        # Kernel namespace file descriptors pin the actual namespaces. Recheck
        # both the keeper and original stopped worker after opening them.
        netns = os.open(scope / "net", os.O_RDONLY | os.O_CLOEXEC)
        try:
            pidns = os.open(scope / "pid", os.O_RDONLY | os.O_CLOEXEC)
            try:
                return self._start(plan, receipt, candidate, port, token, netns, pidns)
            finally:
                os.close(pidns)
        finally:
            os.close(netns)

    def _start(self, plan, receipt, candidate, port, token, netns, pidns):
        if (os.fstat(pidns).st_ino != candidate.init.pid_namespace
                or self.effects.candidate_state(plan, receipt) != "T"):
            raise ValueError("candidate namespaces changed")
        slot = self.data / plan.candidate_id
        slot.mkdir(mode=0o700)
        for directory in ("root", "upper", "work"):
            (slot / directory).mkdir(mode=0o700)
        native = self.native
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
            listener.bind(("0.0.0.0", port))
            listener.listen(16)
            relay = _spawn_member(candidate.scope, lambda: _relay(listener, netns, port))
        envd = pin_envd(self.envd, self.envd_sha256)
        pinned_image = os.fstat(envd)
        read, write = os.pipe2(os.O_CLOEXEC | os.O_NONBLOCK)
        try:
            def launch():
                os.setns(netns, 0)
                os.setns(pidns, 0)
                child = os.fork()
                if child:
                    os.write(write, str(child).encode())
                    _close_extra(set())
                    os._exit(max(0, _wait_exit(child)))
                _close_extra({envd})
                _root(ctypes.CDLL(None, use_errno=True), slot, native.lowers, native.last_cap,
                      workspace=candidate.merged)
                os.execve(envd, ["envd", "-isnotfc", "-no-cgroups", "-port", str(port)], ENV)

            _spawn_member(candidate.scope, launch)
            if not select.select([read], [], [], 2)[0]:
                raise TimeoutError("branch envd launch unconfirmed")
            envd_pid = int(os.read(read, 32))
        finally:
            os.close(read)
            os.close(write)
            os.close(envd)
        binding = {"envd": asdict(Process.read(envd_pid)), "relay": asdict(Process.read(relay)),
                   "image": [pinned_image.st_dev, pinned_image.st_ino]}
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline:
            try:
                if (self._present(candidate, port, binding)
                        and _status(port, "GET", "/health", 0.25) == 204):
                    break
            except (OSError, http.client.HTTPException):
                pass
            time.sleep(0.02)
        else:
            raise TimeoutError("branch listener unavailable")
        init = json.dumps({"accessToken": token, "defaultUser": native.default_user,
                           "defaultWorkdir": "/work"})
        if (_status(port, "POST", "/init", 0.5, body=init) != 204
                or not self.ready(plan, receipt, port, token, binding, states={"T"})):
            raise ValueError("branch SDK initialization failed")
        self.effects.candidate_signal(plan, receipt)
        while time.monotonic() < deadline + 1:
            if self.ready(plan, receipt, port, token, binding, states={"R", "S"}):
                return binding
            time.sleep(0.02)
        raise TimeoutError("historical process did not resume")

    @staticmethod
    def _present(candidate, port, binding):
        envd, relay = (_process(binding[key]) for key in ("envd", "relay"))
        pids = _pids(candidate.scope)
        if (not envd.current() or not relay.current() or not {envd.pid, relay.pid} <= pids
                or envd.pid_namespace != candidate.init.pid_namespace):
            return False
        process = Path("/proc") / str(envd.pid)
        image = (process / "exe").stat()
        work = (process / "root/work").stat()
        return ([image.st_dev, image.st_ino] == binding["image"]
                and os.path.samestat(work, candidate.merged.stat())
                and _owns_tcp_listener(candidate.scope, port))

    def ready(self, plan, receipt, port, token, binding, *, states=None):
        candidate = self.checkpoint.candidate_lookup(plan)
        if candidate is None:
            return False
        if states is not None and self.effects.candidate_state(plan, receipt) not in states:
            return False
        return (self._present(candidate, port, binding)
                and _status(port, "GET", "/files?path=%2Fetc%2Fpasswd", 0.25, token=token) == 200)

    @staticmethod
    def exited(binding):
        return any(not _process(binding[key]).current() for key in ("envd", "relay"))

    def clean(self, plan):
        # CRIU cleanup kills the entire original cgroup, including relay and
        # envd. Prove its separately mounted root is now gone before removing it.
        path = self.data / plan.candidate_id
        if self.checkpoint.candidate_lookup(plan) is not None:
            return False
        if path.exists():
            shutil.rmtree(path)
            sync_directory(self.data)
        return not path.exists()


class HistoricalForkGuest:
    def __init__(self, owner, listeners):
        self.owner = owner
        self.listeners = listeners
        self.directory = owner.state / "fork"
        private_directory(self.directory)
        sync_directory(owner.state)

    def __getattr__(self, name):
        return getattr(self.owner, name)

    def _path(self, plan):
        return self.directory / (plan.operation_id + ".json")

    def _store(self, path, row):
        self.owner._write(path, row)
        sync_directory(self.directory)

    @staticmethod
    def _historical_plan(plan):
        return (plan.kind == "prepare" and plan.target.kind == "branch"
                and plan.target.target_id == plan.candidate_id
                and plan.target.generation == 1)

    def import_materials(self, plan, *args):
        with self.owner.requests:
            if not self._historical_plan(plan):
                return self.owner.import_materials(plan, *args)
            self.owner._check_plan(plan)
            path = self.owner.state / (plan.operation_id + ".json")
            row = self.owner._row(path, plan)
            if row is not None and row["phase"] == "fork_prepare_failed":
                raise ValueError("original historical preparation is fenced")
            if (row is None or row["phase"] == "importing") and not self.owner.backend.available():
                self._fence_preparation(path, plan, row)
                raise ValueError("original historical import unavailable")
            try:
                return self.owner.import_materials(plan, *args)
            except (OSError, ValueError, RuntimeError):
                current = self.owner._row(path, plan)
                if current is not None and current["phase"] == "importing":
                    self._fence_preparation(path, plan, current)
                raise

    def dispatch(self, request):
        with self.owner.requests:
            action = request.get("operation")
            if action == ROUTE:
                return self._route(request)
            if action not in ("checkpoint_prepare", "checkpoint_observe", "checkpoint_discard"):
                return self.owner.dispatch(request)
            if (request.keys() != {"operation", "version", "plan"}
                    or type(request["version"]) is not int or request["version"] != VERSION):
                raise ValueError("invalid historical preparation request")
            plan = Plan.parse(request["plan"])
            if not self._historical_plan(plan):
                return self.owner.dispatch(request)
            self.owner._check_plan(plan)
            if action == "checkpoint_discard":
                return self._discard(request, plan)
            path = self.owner.state / (plan.operation_id + ".json")
            original = self.owner._row(path, plan)
            if original is not None and original["phase"] == "fork_prepare_failed":
                return {"version": VERSION, "plan": plan.wire(), "status": "unavailable"}
            result = self.owner.dispatch(request)
            if result["status"] not in ("unknown", "unavailable"):
                return result
            current = self.owner._row(path, plan)
            if current is not None and current["phase"] in ("discarding", "discarded"):
                return result
            # There is no concurrent prepare while the original guest owner is
            # locked. Close the ordinal explicitly before reporting failure.
            # The failed result grants cleanup only; a stopped or partial
            # candidate remains owned until exact discard.
            if action == "checkpoint_prepare" and (result["status"] == "unavailable" or (
                    original is not None and original["phase"] == "imported")):
                self._fence_preparation(path, plan, current)
                return {"version": VERSION, "plan": plan.wire(), "status": "unavailable"}
            return result

    def _fence_preparation(self, path, plan, row):
        if row is None:
            self.owner._reserve(plan)
        self.owner._write(path, {"plan": plan.wire(), "phase": "fork_prepare_failed"})

    def _discard(self, request, plan):
        path = self._path(plan)
        row = self.owner._row(path, plan)
        if row is not None and row["phase"] != "released":
            row["phase"] = "closing"
            self._store(path, row)
        result = self.owner.dispatch(request)
        if result.get("status") == "discarded":
            if not self.listeners.clean(plan):
                return {**result, "status": "unknown"}
            if row is not None and row["phase"] != "released":
                row["phase"] = "released"
                row.pop("token", None)
                self._store(path, row)
        return result

    def _route(self, request):
        fields = {"operation", "version", "original"}
        if (request.keys() not in (fields, fields | {"access_token"})
                or type(request["version"]) is not int or request["version"] != VERSION):
            raise ValueError("invalid historical activation")
        original = request["original"]
        if type(original) is not dict or original.keys() != {
                "batch_id", "ordinal", "count", "plan", "prepared", "port"}:
            raise ValueError("invalid original branch registration")
        identifier(original["batch_id"])
        ordinal, count, port = original["ordinal"], original["count"], _port(original["port"])
        if type(ordinal) is not int or type(count) is not int or not 0 <= ordinal < count <= 64:
            raise ValueError("invalid branch ordinal")
        plan = Plan.parse(original["plan"])
        self.owner._check_plan(plan)
        if (plan.kind != "prepare" or plan.target.kind != "branch"
                or plan.target.target_id != plan.candidate_id or plan.target.generation != 1):
            raise ValueError("invalid exact branch plan")
        path = self._path(plan)
        row = self.owner._row(path, plan)
        reply = {"version": VERSION, "original": original}
        token = request.get("access_token")
        if row is not None:
            if (row["original"] != original
                    or (token is not None and row.get("token") not in (None, token))):
                raise ValueError("original branch registration changed")
            if row["phase"] == "ready":
                observed = self._observe_ready(plan, row, reply)
                if observed["status"] == "routed":
                    return observed
                try:
                    if not self.listeners.exited(row["binding"]):
                        return observed
                except OSError:
                    return observed
                # The recorded listener cannot be restarted under this receipt.
                row["phase"] = "failed"
                self._store(path, row)
                return dict(reply, status="failed")
            if row["phase"] == "launching":
                # The original activation may already have started. Fence
                # further starts and let the host drive exact full cleanup.
                row["phase"] = "failed"
                self._store(path, row)
            return dict(reply, status="failed")
        if type(token) is not str or not 1 <= len(token) <= 128:
            return dict(reply, status="unknown")
        prepared = self.owner.dispatch({"operation": "checkpoint_observe", "version": VERSION,
                                        "plan": plan.wire()})
        if prepared.get("status") != "prepared" or _binary_digest(prepared) != original["prepared"]:
            return dict(reply, status="unknown")
        for old in self._batch(original["batch_id"]):
            if (old["original"]["ordinal"] == ordinal or old["original"]["count"] != count
                    or old["original"]["port"] == port):
                raise ValueError("duplicate original branch position")
        row = {"plan": plan.wire(), "original": original, "prepared": prepared["receipt"],
               "token": token, "phase": "launching"}
        self._store(path, row)
        try:
            row["binding"] = self.listeners.launch(plan, row["prepared"], port, token)
        except (OSError, ValueError, RuntimeError, http.client.HTTPException):
            row["phase"] = "failed"
            self._store(path, row)
            return dict(reply, status="failed")
        row["phase"] = "ready"
        self._store(path, row)
        return self._observe_ready(plan, row, reply)

    def _observe_ready(self, plan, row, reply):
        try:
            if self.listeners.ready(plan, row["prepared"], row["original"]["port"],
                                    row["token"], row["binding"]):
                return dict(reply, status="routed", listener=row["binding"]["envd"])
        except (OSError, ValueError, RuntimeError, http.client.HTTPException):
            pass
        return dict(reply, status="unknown")

    def _batch(self, batch_id):
        identifier(batch_id)
        rows = [json.loads(path.read_bytes()) for path in self.directory.glob("*.json")]
        selected = [row for row in rows if row["original"]["batch_id"] == batch_id]
        return sorted(selected, key=lambda row: row["original"]["ordinal"])

    def branch_control(self, message):
        """Use the original SDK route's Observe and Release on this guest."""
        with self.owner.requests:
            if message.get("operation") not in ("observe", "release"):
                return None
            batch_id = message.get("batch_id")
            rows = self._batch(batch_id)
            if not rows:
                return None
            if message["operation"] == "release":
                if message.keys() != {"operation", "batch_id", "branch_id"}:
                    raise ValueError("historical release requires one original ID")
                branch = identifier(message["branch_id"])
                matches = [row for row in rows if row["plan"]["candidate_id"] == branch]
                if len(matches) != 1:
                    raise ValueError("historical release changes the original branch")
                plan = Plan.parse(matches[0]["plan"])
                self._discard({"operation": "checkpoint_discard", "version": VERSION,
                               "plan": plan.wire()}, plan)
                rows = self._batch(batch_id)
            elif message.keys() != {"operation", "batch_id"}:
                raise ValueError("invalid historical branch observation")
            active, released = [], []
            for row in rows:
                plan = Plan.parse(row["plan"])
                if row["phase"] == "released":
                    released.append(plan.candidate_id)
                elif row["phase"] == "ready" and self._observe_ready(plan, row, {})["status"] == "routed":
                    active.append({"branch_id": plan.candidate_id, "port": row["original"]["port"]})
            if len(active) + len(released) != rows[0]["original"]["count"]:
                return {"status": "pending", "batch_id": batch_id}
            if not active:
                return {"status": "released", "batch_id": batch_id}
            return {"status": "ready", "batch_id": batch_id, "branches": active, "released": released}
