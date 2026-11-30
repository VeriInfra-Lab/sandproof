#!/usr/bin/python3 -I
"""Confirm a fenced, actual Gate A worker using an independent zero-step challenge."""
import json
import os
from pathlib import Path
import re
import secrets
import stat
import sys
import time

ROOT = 'checkpoint-probe-' + 'b' * 32
LIMIT = 4096


def require(pred):
    if not pred:
        raise ValueError('original Gate A worker continuity is unconfirmed')


def read_at(fd, name):
    child = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=fd)
    with os.fdopen(child, 'rb') as source:
        original = os.fstat(source.fileno())
        if original.st_nlink == 0:
            raise FileNotFoundError(name)
        require(stat.S_ISREG(original.st_mode) and original.st_nlink == 1 and original.st_size <= LIMIT)
        raw = source.read(LIMIT + 1)
        require(len(raw) == original.st_size)
    return raw


def identity(proc, ticks, namespace):
    fields = (proc / 'stat').read_text().rsplit(')', 1)[1].split()
    require(len(fields) > 19 and int(fields[19]) == ticks and fields[0] in ('R', 'S')
            and (proc / 'ns/pid').stat().st_ino == namespace)
    pids = next(row.split()[1:] for row in (proc / 'status').read_text().splitlines()
                if row.startswith('NSpid:'))
    return int(pids[-1])


def verify(pid, ticks, namespace, *, proc_root=Path('/proc'), workspace=Path('.')):
    proc = proc_root / str(pid)
    inner_pid = identity(proc, ticks, namespace)
    require(os.path.samestat(workspace.stat(), (proc / 'root/work').stat()))
    fd = os.open(workspace / ROOT, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        ready = json.loads(read_at(fd, 'ready'))
        original = json.loads(read_at(fd, 'reply'))
        require(ready == {'pid': inner_pid, 'start_ticks': ticks}
                and set(original) == {'pid', 'start_ticks', 'nonce', 'counter', 'offset', 'token'}
                and (original['pid'], original['start_ticks']) == (inner_pid, ticks)
                and type(original['counter']) is int and type(original['offset']) is int
                and original['counter'] == original['offset'] == 12
                and re.fullmatch('[0-9a-f]{64}', original['nonce'])
                and read_at(fd, 'marker') == b'twelve')
        token = secrets.token_hex(16)
        temp = '.health-' + token
        challenge = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600, dir_fd=fd)
        try:
            with os.fdopen(challenge, 'wb') as out:
                out.write(json.dumps([token, 0]).encode('ascii'))
                out.flush()
                worker_dir = os.fstat(fd)
                os.fchown(out.fileno(), worker_dir.st_uid, worker_dir.st_gid)
            os.link(temp, 'request', src_dir_fd=fd, dst_dir_fd=fd, follow_symlinks=False)
        finally:
            os.unlink(temp, dir_fd=fd)
        end = time.monotonic() + 2
        while time.monotonic() < end:
            try:
                observed = json.loads(read_at(fd, 'reply'))
            except FileNotFoundError:
                time.sleep(.02)
                continue
            if observed.get('token') == token:
                require(observed == dict(original, token=token) and read_at(fd, 'marker') == b'twelve'
                        and identity(proc, ticks, namespace) == inner_pid)
                return
            time.sleep(.02)
        raise TimeoutError('original Gate A worker challenge expired')
    finally:
        os.close(fd)


if __name__ == '__main__':
    try:
        values = sys.argv[1:]
        require(len(values) == 3 and all(re.fullmatch('[1-9][0-9]{0,19}', item) for item in values))
        verify(*map(int, values))
    except (OSError, ValueError, IndexError, StopIteration, TypeError):
        sys.exit(1)
