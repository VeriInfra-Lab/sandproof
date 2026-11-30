"""Prepare the fixed isolated workload directory before starting the original worker."""
import os
from pathlib import Path

ROOT = Path('/work/checkpoint-probe-' + 'b' * 32)
UID = GID = 1000
CURSOR = b'abcdefghijklmnopqrstuvwxyz0123456789'


def initialize(root=ROOT):
    # A private image is provisioned once. Reusing this unit on a used image
    # must not overwrite the original application or its witness.
    root.mkdir(mode=0o700)
    for name, value in (('marker', b'twelve'), ('cursor', CURSOR)):
        fd = os.open(root / name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o660)
        with os.fdopen(fd, 'wb') as output:
            output.write(value)
            output.flush()
            os.fchown(output.fileno(), UID, GID)
            os.fchmod(output.fileno(), 0o660)
            os.fsync(output.fileno())
    fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        os.fchown(fd, UID, GID)
        os.fchmod(fd, 0o770)
        os.fsync(fd)
    finally:
        os.close(fd)


if __name__ == '__main__':
    initialize()
