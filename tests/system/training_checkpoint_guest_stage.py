"""Stage a disposable training checkpoint guest disk; does not boot it."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import subprocess
import tarfile

from training_checkpoint_guest_probe import ROOT, RUNTIME, TRIAL_MODES, cold_runtime

SDK_PIN = 'ccaf9fc0ffe6ac39c7ec786af7608ab1de19467b'
INIT = """#!/bin/sh
set -eu
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
trap 'sync; reboot -f' EXIT
mount -t proc proc /proc
mount -t sysfs sys /sys
mountpoint -q /dev || mount -t devtmpfs devtmpfs /dev
mkdir -p /dev/pts /dev/shm
mountpoint -q /dev/pts || mount -t devpts -o mode=0620,ptmxmode=0666 devpts /dev/pts
test -e /dev/ptmx || ln -s pts/ptmx /dev/ptmx
mountpoint -q /dev/shm || mount -t tmpfs -o mode=1777,nosuid,nodev tmpfs /dev/shm
mount -t cgroup2 cgroup2 /sys/fs/cgroup
mount -t tmpfs tmpfs /run
mount -t tmpfs -o mode=1777 tmpfs /tmp
mount -o remount,rw /
mount --make-rprivate /
ip link set lo up
mkdir -p /work /opt/checkpoint-b-fixture
tar -xf /sandproof-b-fixture.tar -C /opt/checkpoint-b-fixture
cd /opt/checkpoint-b-fixture
export PYTHONPATH=/opt/checkpoint-b-fixture/deps
exec /usr/bin/python3 -u tests/system/training_checkpoint_guest_fixture.py @MODULES@
"""


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def omit_cache(info):
    return None if '__pycache__' in Path(info.name).parts else info


def stage(args):
    mode = args.mode or ('cold-only-v2' if args.cold_only else 'stable')
    if args.cold_only and mode != 'cold-only-v2':
        raise ValueError('cold-only cannot stage a source capture mode')
    if not re.fullmatch('[0-9a-f]{64}', args.image_sha256) or digest(args.image) != args.image_sha256:
        raise ValueError('approved base guest image fingerprint mismatch')
    if not re.fullmatch('[0-9a-f]{64}', args.kernel_sha256) or digest(args.kernel) != args.kernel_sha256:
        raise ValueError('approved guest kernel fingerprint mismatch')
    if args.image.stat().st_size != 10 * 1024**3:
        raise ValueError('fixed 10 GiB gear is required')
    provenance = json.loads((args.sdk_site / 'e2b-2.51.0.dist-info/direct_url.json').read_bytes())
    if provenance['vcs_info']['commit_id'] != SDK_PIN:
        raise ValueError('fixed SDK site and installed dependencies required')
    modules = ROOT / 'tools/hot_fanout'
    for name in ('checkpoint.py', 'checkpoint_linux.py', 'checkpoint_candidate.py', 'checkpoint_material.py'):
        if not (modules / name).is_file():
            raise ValueError('integrated lane 2 backend checkout required')
    from tools.hot_fanout.service import IMPORT_FRAMED_VERSION, import_trailer
    if IMPORT_FRAMED_VERSION != 2 or import_trailer('0' * 64) != b'SPC-END\0' + bytes(32):
        raise ValueError('integrated lane 2 import v2 backend required')
    os.umask(0o077)
    args.output.mkdir(mode=0o700)
    output = args.output.resolve()
    disk = output / 'root.ext4'
    uds = output / 'b.sock'
    if len(os.fsencode(uds)) > 100:
        raise ValueError('Firecracker UDS requires a short private fixture path')
    cp = shutil.which('cp')
    if cp is None:
        raise OSError('GNU cp missing')
    subprocess.run([cp, '--sparse=always', '--reflink=auto', str(args.image), str(disk)],
                   check=True, timeout=90)
    disk.chmod(0o600)
    with tarfile.open(output / 'payload.tar', 'x', dereference=True) as payload:
        payload.add(args.sdk_site, arcname='deps', filter=omit_cache)
        payload.add(ROOT / 'tools/__init__.py', arcname='tools/__init__.py')
        payload.add(modules, arcname='tools/hot_fanout', filter=omit_cache)
        for name in ('_assertions_required.py', 'training_checkpoint_guest_probe.py',
                     'training_checkpoint_guest_fixture.py',
                     '_training_checkpoint_workload.py', '_training_checkpoint_worker.py'):
            payload.add(ROOT / 'tests/system' / name, arcname='tests/system/' + name)
    runtime = cold_runtime(secrets.token_hex(16)) if mode == 'cold-only-v2' else RUNTIME
    options = ['--mode', mode]
    if args.modules:
        options.append('--modules')
    if mode == 'cold-only-v2':
        options.extend(('--cold-id', runtime['runtime_id'].removeprefix('b-cold-')))
    (output / 'init').write_text(INIT.replace('@MODULES@', ' '.join(options)))
    for command in ('write payload.tar /sandproof-b-fixture.tar', 'write init /sandproof-b-init',
                    'set_inode_field /sandproof-b-init mode 0100755'):
        subprocess.run(['/usr/sbin/debugfs', '-w', '-R', command, str(disk)], cwd=output,
                       check=True, timeout=90)
    for name, source in (('sandproof-b-fixture.tar', 'payload.tar'), ('sandproof-b-init', 'init')):
        path = output / 'readback'
        subprocess.run(['/usr/sbin/debugfs', '-R', f'dump /{name} readback', str(disk)], cwd=output,
                       check=True, timeout=90)
        if digest(path) != digest(output / source):
            raise ValueError('staged guest payload did not read back')
        path.unlink()
    boot = {
        'boot-source': {'kernel_image_path': str(args.kernel.resolve()),
                        'boot_args': 'console=ttyS0 reboot=k panic=1 pci=off acpi=off init=/sandproof-b-init'},
        'drives': [{'drive_id': 'root', 'path_on_host': str(disk), 'is_root_device': True,
                    'is_read_only': False}],
        'machine-config': {'vcpu_count': 4, 'mem_size_mib': 2048},
        'vsock': {'guest_cid': 3, 'uds_path': str(uds)},
    }
    (output / 'firecracker.json').write_text(json.dumps(boot, indent=2) + '\n')
    identity = disk.stat()
    receipt = dict(runtime=runtime, disk_identity=[identity.st_dev, identity.st_ino, identity.st_size],
                   kernel_sha256=args.kernel_sha256, image_sha256=args.image_sha256, staged_sha256=digest(disk), sdk_commit=SDK_PIN,
                   staged_disk=str(disk), module_load=args.modules, trial_mode=mode, import_version=2,
                   guest_files=dict(payload_sha256=digest(output/'payload.tar'), init_sha256=digest(output/'init')))
    (output / 'staged.json').write_text(json.dumps(receipt, indent=2) + '\n')
    print(json.dumps(receipt))
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('image', 'kernel', 'sdk-site', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--image-sha256', required=True)
    parser.add_argument('--kernel-sha256', required=True)
    parser.add_argument('--modules', action='store_true')
    parser.add_argument('--mode', choices=TRIAL_MODES, help='exact protected diagnostic mode for this disk')
    parser.add_argument('--cold-only', action='store_true', help='stage a new import-only runtime identity')
    return stage(parser.parse_args())


if __name__ == '__main__':
    raise SystemExit(main())
