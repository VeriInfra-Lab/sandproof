#!/usr/bin/python3 -I
"""Isolated gate-A application observation outside the frozen SDK ingress."""

import json
import os
from pathlib import Path
import secrets
import stat
import subprocess
import sys
import time

NESTED = "/work/checkpoint-probe-" + "b" * 32


def _worker_start_ticks(proc, host_ticks):
    """Read the target's start_ticks in its own time namespace (CRIU restores use timens)."""
    target_time = proc / "ns/time"
    own_time = Path("/proc/self/ns/time")
    if target_time.exists() and own_time.exists() and not os.path.samestat(target_time.stat(), own_time.stat()):
        raw = subprocess.check_output(
            ["/usr/bin/nsenter", f"--time={target_time}", "--", "/bin/cat", str(proc / "stat")],
            text=True, timeout=2, stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        return int(raw.rsplit(")", 1)[1].split()[19])
    return host_ticks


def observe(pid, ticks, namespace, whole_root=False):
    proc = Path("/proc") / str(pid)
    if (proc / "ns/pid").stat().st_ino != namespace:
        return False
    token = secrets.token_hex(16)
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    local_pid = pid
    if whole_root:
        status = (proc / "status").read_text().splitlines()
        local_pid = next(int(row.split()[-1]) for row in status if row.startswith("NSpid:"))
        workspace = os.open("work", flags)
        try:
            directory = os.open(Path(NESTED).name, flags, dir_fd=workspace)
        finally:
            os.close(workspace)
    else:
        directory = os.open(NESTED, flags)
    temporary = ".health-" + token
    try:
        fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o644,
                     dir_fd=directory)
        with os.fdopen(fd, "w", encoding="ascii") as request:
            json.dump([token, 0], request, separators=(",", ":"))
        try:
            os.link(temporary, "request", src_dir_fd=directory, dst_dir_fd=directory,
                    follow_symlinks=False)
        finally:
            os.unlink(temporary, dir_fd=directory)
        deadline = time.monotonic() + 3.0
        while time.monotonic() < deadline:
            try:
                fd = os.open("reply", os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
                with os.fdopen(fd, "rb") as reply:
                    if not stat.S_ISREG(os.fstat(reply.fileno()).st_mode):
                        return False
                    raw = reply.read(4097)
                if len(raw) > 4096:
                    return False
                value = json.loads(raw)
            except FileNotFoundError:
                value = {}
            if value.get("token") == token:
                fields = (proc / "stat").read_text().rsplit(")", 1)[1].split()
                host_ticks = int(fields[19])
                expected_ticks = _worker_start_ticks(proc, host_ticks)
                return (value["pid"] == local_pid and host_ticks == ticks
                        and value["start_ticks"] == expected_ticks
                        and (proc / "ns/pid").stat().st_ino == namespace
                        and type(value["counter"]) is int and value["counter"] == value["offset"]
                        and type(value["nonce"]) is str and len(value["nonce"]) == 64)
            time.sleep(0.02)
        return False
    finally:
        os.close(directory)


if __name__ == "__main__":
    try:
        args = sys.argv[1:]
        whole_root = args[-1:] == ["--whole-root"]
        valid = observe(*map(int, args[:-1] if whole_root else args), whole_root=whole_root)
    except (OSError, ValueError, KeyError, TypeError, IndexError, StopIteration):
        valid = False
    sys.exit(0 if valid else 1)
