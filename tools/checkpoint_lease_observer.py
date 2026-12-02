#!/usr/bin/python3 -I
"""Read the original root supervisor lease without changing admission state."""
import fcntl
import json
import os
from pathlib import Path
import re
import stat
import sys

SUPERVISOR = Path('/var/lib/sandproof-ci/supervisor')
MARKERS = ('paused', 'exclusive-host')
DIR = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
FILE = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC


def identify(info):
    return [info.st_dev, info.st_ino, info.st_mode, info.st_uid, info.st_gid]


def version(info):
    return identify(info) + [info.st_nlink, info.st_size, info.st_mtime_ns, info.st_ctime_ns]


def root_directory(path):
    fd = os.open('/', DIR)
    try:
        for component in path.parts[1:]:
            child = os.open(component, DIR, dir_fd=fd)
            os.close(fd)
            fd = child
            info = os.fstat(fd)
            if info.st_uid != 0 or info.st_mode & 0o022:
                raise ValueError('supervisor path must be root controlled')
        if os.fstat(fd).st_mode & 0o077:
            raise ValueError('private supervisor directory required')
        return fd
    except BaseException:
        os.close(fd)
        raise


def private_file(root, name):
    fd = os.open(name, FILE, dir_fd=root)
    info = os.fstat(fd)
    if (not stat.S_ISREG(info.st_mode) or info.st_uid != 0
            or info.st_mode & 0o077 or info.st_nlink != 1 or info.st_dev != os.fstat(root).st_dev):
        os.close(fd)
        raise ValueError('original private supervisor file required')
    return fd


def marker_identity(directory, name, lease):
    with os.fdopen(private_file(directory, name), 'rb') as marker:
        before = version(os.fstat(marker.fileno()))
        value = marker.read(257)
        if (len(value) > 256 or json.loads(value, object_pairs_hook=unique_keys) != {'e2e': lease}
                or version(os.fstat(marker.fileno())) != before
                or version(os.stat(name, dir_fd=directory, follow_symlinks=False)) != before):
            raise ValueError('original supervisor marker changed or differs')
        return before


def unique_keys(pairs):
    if len(dict(pairs)) != len(pairs):
        raise ValueError('duplicate supervisor marker fields')
    return dict(pairs)


def observe(lease, root=SUPERVISOR):
    if os.geteuid() != 0 or re.fullmatch('[0-9a-f]{64}', lease) is None:
        raise ValueError('root observer and one exact lease identity required')
    root_fd = root_directory(root)
    try:
        with os.fdopen(private_file(root_fd, 'admission.lock'), 'rb') as guard:
            # The writer uses this same lock for creating/releasing the pair.
            # A nonblocking read refuses a transition in progress.
            fcntl.flock(guard, fcntl.LOCK_SH | fcntl.LOCK_NB)
            lock = identify(os.fstat(guard.fileno()))
            markers = {name: marker_identity(root_fd, name, lease) for name in MARKERS}
            reopened = root_directory(root)
            try:
                directory = identify(os.fstat(root_fd))
                if (directory != identify(os.fstat(reopened))
                        or lock != identify(os.stat('admission.lock', dir_fd=reopened, follow_symlinks=False))
                        or markers != {name: marker_identity(reopened, name, lease) for name in MARKERS}):
                    raise ValueError('original supervisor lease changed during observation')
            finally:
                os.close(reopened)
            return dict(scope='original-root-supervisor', lease=lease, directory=directory,
                        admission_lock=lock, markers=markers,
                        boot_id=Path('/proc/sys/kernel/random/boot_id').read_text().strip())
    finally:
        os.close(root_fd)


def main():
    if len(sys.argv) != 2:
        return 2
    try:
        print(json.dumps(observe(sys.argv[1]), separators=(',', ':')))
    except (OSError, ValueError, RecursionError):
        # Do not reveal root paths, contents, or diagnostics to the caller.
        return 1
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
