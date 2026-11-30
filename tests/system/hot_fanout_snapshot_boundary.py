"""Observe the existing checkpoint listener across a disposable VMM's capture boundary."""

from contextlib import closing
import http.client
import json
import os
from pathlib import Path
import socket
import stat
import struct
import subprocess
import time

from tools.hot_fanout.service import _firecracker_exchange


def connected(path, process, timeout):
    original = path.lstat()
    if not stat.S_ISSOCK(original.st_mode) or original.st_uid != os.geteuid():
        raise ValueError("expected the private fixture socket")
    connection = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        connection.settimeout(timeout)
        connection.connect(str(path))
        credentials = connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
        peer, uid, gid = struct.unpack("3i", credentials)
        current = path.lstat()
        if (peer, uid, gid) != (process.pid, os.geteuid(), os.getegid()) or (
                original.st_dev, original.st_ino) != (current.st_dev, current.st_ino):
            raise ValueError("fixture socket or VMM peer changed")
        if process.poll() is not None:
            raise ValueError("fixture VMM exited")
        return connection
    except BaseException:
        connection.close()
        raise


def api(root, process, method, route, body=None, timeout=5):
    with closing(http.client.HTTPConnection("localhost", timeout=timeout)) as connection:
        connection.sock = connected(root / "api.sock", process, timeout)
        payload = None if body is None else json.dumps(body)
        connection.request(method, route, payload, {"Content-Type": "application/json"})
        response = connection.getresponse()
        data = response.read(65537)
        if len(data) > 65536 or not 200 <= response.status < 300:
            raise ValueError(f"fixture API {method} {route} returned {response.status}")
        return response.status, json.loads(data) if data else None


def probe(root, process):
    deadline = time.monotonic() + 2
    with connected(root / "fanout.vsock", process, 2) as stream:
        return _firecracker_exchange(stream, {"operation": "probe"}, deadline)


def wait_for_listener(root, process):
    deadline = time.monotonic() + 30
    while True:
        if process.poll() is not None:
            raise ValueError("fixture VMM exited before its checkpoint listener became ready")
        try:
            witness = probe(root, process)
        except OSError:
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.1)
        else:
            if set(witness) != {"status", "guest_boot_id", "listener_pid", "listener_nonce"}:
                raise ValueError("invalid checkpoint listener witness")
            if witness["status"] != "checkpoint_fixture_ready":
                raise ValueError("probe reached a different guest listener")
            return witness


def capture_boundary(root, process, boundary, report):
    baseline = wait_for_listener(root, process)
    report["baseline_listener_ready"] = True
    _, original = api(root, process, "GET", "/")
    if original["state"] != "Running":
        raise ValueError("original fixture is not Running")
    api(root, process, "PATCH", "/vm", {"state": "Paused"})
    _, paused = api(root, process, "GET", "/")
    if paused["state"] != "Paused":
        raise ValueError("capture boundary did not reach Paused")
    report["paused_verified"] = True

    # Deliberately end the synthetic capture at one of two fixed boundaries.
    # Neither mode has any Sandproof authorization or publication effects.
    state, memory = root / "state.bin", root / "memory.bin"
    if boundary == "after-snapshot-create":
        status, _ = api(root, process, "PUT", "/snapshot/create", {
            "snapshot_type": "Full", "snapshot_path": state.name, "mem_file_path": memory.name,
        }, timeout=60)
        if any(not path.is_file() or path.stat().st_size == 0 for path in (state, memory)):
            raise ValueError("completed snapshot request has no complete artifact identities")
        report["snapshot_create_http_status"] = status
    elif boundary == "before-snapshot-create":
        if state.exists() or memory.exists():
            raise ValueError("pre-request fixture already contains snapshot materials")
        report["snapshot_create_http_status"] = None
    else:
        raise ValueError("unknown fixture capture boundary")

    api(root, process, "PATCH", "/vm", {"state": "Resumed"})
    _, resumed = api(root, process, "GET", "/")
    if resumed["state"] != "Running" or resumed["id"] != original["id"]:
        raise ValueError("the same VMM did not return to Running")
    report["original_vmm_running"] = True
    try:
        current = probe(root, process)
    except OSError as error:
        report["listener_after_resume"] = type(error).__name__
        return False
    if current != baseline:
        raise ValueError("guest listener identity changed after resuming the original VMM")
    report["listener_after_resume"] = "same_guest_listener"
    return True


def run(root, output, firecracker, boundary, report):
    report["kind"] = "firecracker-capture-boundary-component"
    report["capture_boundary"] = boundary
    report["checkpoint_control_continued"] = False
    report["fixture_vmm_exited"] = False
    with (output / "serial.log").open("xb") as serial:
        process = subprocess.Popen(
            [firecracker, "--api-sock", "api.sock", "--config-file", "vm.json"],
            cwd=root, stdin=subprocess.DEVNULL, stdout=serial, stderr=subprocess.STDOUT,
        )
        try:
            report["checkpoint_control_continued"] = capture_boundary(
                root, process, boundary, report,
            )
        except (OSError, ValueError, KeyError, http.client.HTTPException) as error:
            report["failure"] = {"type": type(error).__name__, "detail": str(error)}
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=5)
            report["fixture_vmm_exited"] = process.poll() is not None


LISTENER_INIT = """#!/bin/sh
set -eu
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
mount -t proc proc /proc
mount -t sysfs sys /sys
mountpoint -q /dev || mount -t devtmpfs devtmpfs /dev
mount -t tmpfs -o mode=0755 tmpfs /run
mkdir /run/sandproof-fanout-test
tar xf /sandproof-fanout.tar -C /run/sandproof-fanout-test
cd /run/sandproof-fanout-test
exec /usr/bin/python3 -u -c '
import os
from pathlib import Path
import secrets
from tools.hot_fanout.service import serve_vsock

class CheckpointFixture:
    def __init__(self):
        self.identity = dict(status="checkpoint_fixture_ready", listener_pid=os.getpid(),
            guest_boot_id=Path("/proc/sys/kernel/random/boot_id").read_text().strip(),
            listener_nonce=secrets.token_hex(16))

    def probe(self):
        return self.identity

serve_vsock(CheckpointFixture())
'
"""
