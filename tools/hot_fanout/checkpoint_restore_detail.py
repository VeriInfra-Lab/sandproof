"""Bounded, private diagnostic observations for one historical Restore child."""

import base64
import hashlib
import os
import re
import secrets
import selectors
import subprocess
import sys
import time

# Extra markers do not change the chain's exit status. Both launchers replace
# themselves, preserving the process and namespace ownership of the one Restore.
_CGROUP_LAUNCH = """
import os, sys
def mark(value):
    try:
        os.write(2, (value + "\\n").encode())
    except OSError:
        pass
try:
    os.write(int(sys.argv[1]), b"0")
except OSError as error:
    mark("SP_RESTORE cgroup_error " + str(error.errno or 0))
    raise
mark("SP_RESTORE cgroup_joined")
os.close(int(sys.argv[1]))
try:
    os.execv(sys.argv[2], sys.argv[2:])
except OSError as error:
    mark("SP_RESTORE namespace_exec_error " + str(error.errno or 0))
    raise
"""

_NAMESPACE_LAUNCH = """
import os, sys
def mark(value):
    try:
        os.write(2, (value + "\\n").encode())
    except OSError:
        pass
mark("SP_RESTORE namespace_entered")
mark("SP_RESTORE tool_invoked")
try:
    os.execv(sys.argv[1], sys.argv[1:])
except OSError as error:
    mark("SP_RESTORE tool_exec_error " + str(error.errno or 0))
    raise
"""

_ERROR = re.compile(
    rb"^(?:\(\s*[0-9]+\.[0-9]+\)\s*)?(?:[ \t]{0,6}[1-9][0-9]{0,9}: )?"
    rb"Error \((?:[a-zA-Z0-9_/-]{1,100}/)?([a-zA-Z0-9_-]{1,45}\.[ch])"
    rb":([1-9][0-9]{0,5})\):\s*(.*)"
)
_SOURCES = frozenset(b"""
cgroup.c config.c cpu.c cr-dump.c cr-restore.c crtools.c files.c files-reg.c filesystems.c
image.c kerndat.c log.c mem.c mount.c mount-v2.c namespaces.c net.c parasite-syscall.c
pidfd.c proc_parse.c pstree.c sk-unix.c tty.c util.c
cgroup.h criu-log.h image.h mount.h namespaces.h pidfd.h pstree.h util.h
""".split())
_CODES = (
    ("permission", (b"permission denied", b"operation not permitted")),
    ("missing", (b"no such file", b"not found")),
    ("invalid", (b"invalid argument", b" has bad mode ")),
    ("unsupported", (b"not supported", b"unsupported")),
    ("resource", (b"no space left", b"cannot allocate memory", b"too many open files")),
    ("io", (b"input/output error",)),
)
_PREDICATES = (
    (b"cannot open", "cannot open <path>"),
    (b"couldn't open", "cannot open <path>"),
    (b"can't open", "cannot open <path>"),
    (b"error while loading shared libraries", "cannot load shared library <path>"),
    (b"reassociate to namespace", "cannot enter <namespace>"),
    (b"fork failed", "fork failed"),
    (b"cannot allocate memory", "cannot allocate memory"),
    (b"mount", "mount operation failed for <path>"),
    (b"restore", "restore operation failed for <input>"),
    (b"exec", "cannot execute <path>"),
)
_ERRNOS = (
    (b"no such file or directory", "ENOENT=2"),
    (b"operation not permitted", "EPERM=1"),
    (b"permission denied", "EACCES=13"),
    (b"invalid argument", "EINVAL=22"),
    (b"no space left on device", "ENOSPC=28"),
    (b"cannot allocate memory", "ENOMEM=12"),
    (b"input/output error", "EIO=5"),
)
_LINES = 1024
_WIDTH = 512
_MODE = re.compile(rb"^File .+ has bad mode (0[0-7]{1,7}) \(expect (0[0-7]{1,7})\)\s*$")


def wrap(argv, membership, observer, mount_setup=()):
    namespace_end = argv.index("--") + 1
    inside = [*mount_setup, sys.executable, "-I", "-c", observer.script(_NAMESPACE_LAUNCH),
              *argv[namespace_end:]]
    return [sys.executable, "-I", "-c", observer.script(_CGROUP_LAUNCH), str(membership),
            *argv[:namespace_end], *inside]


class RestoreDetail:
    def __init__(self):
        self.marker = "SP_RESTORE_" + secrets.token_hex(16)
        self.detail = dict(cgroup="unknown", cgroup_errno=None, namespace="unknown",
                           namespace_errno=None, tool="unknown", tool_errno=None,
                           first_tool_error=None, first_criu_error=None, exit_status=None,
                           stderr_limited=False)
        self.raw = dict(first_tool_error=None, first_criu_error=None)
        self.pending = bytearray()
        self.truncated = False
        self.lines = 0

    def script(self, source):
        return source.replace("SP_RESTORE", self.marker)

    def feed(self, block):
        for index, part in enumerate(block.split(b"\n")):
            if index:
                if self.lines < _LINES:
                    self._line(bytes(self.pending))
                else:
                    self.detail["stderr_limited"] = True
                self.lines += 1
                self.pending.clear()
                self.truncated = False
            if self.lines < _LINES and not self.truncated:
                room = _WIDTH - len(self.pending)
                self.pending.extend(part[:room])
                if len(part) > room:
                    self.truncated = True
                    self.detail["stderr_limited"] = True

    def _line(self, line):
        value = self.detail
        prefix = self.marker.encode("ascii") + b" "
        if not self.truncated and line.startswith(prefix):
            self._marker(line[len(prefix):])
        elif (value["cgroup"] == "joined" and value["namespace"] == "unknown"
              and line.startswith(b"nsenter: ")):
            value["namespace"] = "enter_error"
            self._error("first_tool_error", line, line, component="nsenter")
        elif value["tool"] == "invoked" and line.startswith((
            b"/usr/lib/sandproof-checkpoint/loader:",
            b"/usr/lib/sandproof-checkpoint/criu-real: error while loading shared libraries:",
            b"/usr/lib/sandproof-checkpoint/criu: ",
        )):
            value["tool"] = "loader_error"
            self._error("first_tool_error", line, line, component="loader")
        elif value["tool"] == "invoked":
            match = _ERROR.match(line)
            if match:
                source, number, message = match.groups()
                code = next((code for code, tokens in _CODES
                             if any(token in message.lower() for token in tokens)), "other")
                self._error("first_criu_error", line, message,
                            source=source.decode("ascii") if source in _SOURCES else None,
                            line=int(number), code=code)
                value["tool"] = "criu_started"

    def _error(self, field, raw_line, message, **identity):
        if self.detail[field] is not None:
            return
        lowered = message.lower()
        predicate = next((safe for token, safe in _PREDICATES if token in lowered), "error at original tool boundary")
        if identity.get("source") == "files-reg.c" and not self.truncated:
            mode = _MODE.fullmatch(message)
            if mode is not None:
                actual, expected = (number.decode("ascii") for number in mode.groups())
                predicate = f"File <path> has bad mode {actual} (expect {expected})"
        errno = next((safe for token, safe in _ERRNOS if token in lowered), None)
        location = identity.get("component") or (
            f"CRIU {identity['source'] or '<source>'}:{identity['line']}")
        summary = f"{location}: {predicate}"
        if errno is not None:
            summary += f" ({errno})"
        self.raw[field] = base64.b64encode(raw_line).decode("ascii")
        self.detail[field] = dict(identity, summary=summary, line_sha256=hashlib.sha256(raw_line).hexdigest())

    def _marker(self, line):
        value = self.detail
        if line == b"cgroup_joined" and value["cgroup"] == "unknown":
            value["cgroup"] = "joined"
        elif line == b"namespace_entered" and value["cgroup"] == "joined" and value["namespace"] == "unknown":
            value["namespace"] = "entered"
        elif line == b"tool_invoked" and value["namespace"] == "entered" and value["tool"] == "unknown":
            value["tool"] = "invoked"
        match = re.fullmatch(rb"(cgroup_error|namespace_exec_error|tool_exec_error) ([0-9]{1,4})", line)
        if not match:
            return
        kind, raw = match.groups()
        errno = int(raw)
        key, stage, expected = {
            b"cgroup_error": ("cgroup", "write_error", "unknown"),
            b"namespace_exec_error": ("namespace", "exec_error", "unknown"),
            b"tool_exec_error": ("tool", "exec_error", "invoked"),
        }[kind]
        if self.detail[key] == expected:
            self.detail[key] = stage
            self.detail[key + "_errno"] = errno if 1 <= errno <= 4095 else None

    def wait(self, child, timeout):
        deadline = time.monotonic() + timeout
        fd = child.stderr.fileno()
        os.set_blocking(fd, False)
        with selectors.DefaultSelector() as selector:
            selector.register(fd, selectors.EVENT_READ)
            while child.poll() is None:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise subprocess.TimeoutExpired(child.args, timeout)
                if selector.select(min(remaining, 0.05)) and not self._drain(fd, 1):
                    child.wait(timeout=max(0, deadline - time.monotonic()))
                    break
            if self._drain(fd, 8):
                self.detail["stderr_limited"] = True
            if self.pending and self.lines < _LINES:
                self._line(bytes(self.pending))
        return child.returncode

    def _drain(self, fd, reads):
        for _ in range(reads):
            try:
                block = os.read(fd, 4096)
            except BlockingIOError:
                return True
            if not block:
                return False
            self.feed(block)
        return True
