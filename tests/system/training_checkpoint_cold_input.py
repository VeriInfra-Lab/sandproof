"""Verify the immutable inputs from a stopped first-B guest fixture."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess

from tools.system_acceptance import private_path
from training_checkpoint_guest_probe import BUDGET, CAPTURE, ORIGINAL_OPERATION, need

GUEST_SOURCE = '/checkpoint-b-probe/scopes/source/upper/checkpoint-probe-' + 'b' * 32
WITNESS_NAMES = ('reply', 'marker', 'ready', 'cursor', 'source.stat', 'source.path')
RESULT_NAMES = ('witness/result.json', 'vm/staged.json', 'vm/serial.log', 'vmm-exit.json')


def bounded_file(path, limit=64 * 1024):
    path = private_path(path)
    with path.open('rb') as stream:
        raw = stream.read(limit + 1)
    need(len(raw) <= limit, 'original evidence file exceeds its bound')
    return raw


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def inventory(raw, base, names):
    expected = {str(base / name): name for name in names}
    result = {}
    for line in raw.decode('ascii').splitlines():
        match = re.fullmatch(r'([0-9a-f]{64})  (.+)', line)
        need(match is not None and match[2] in expected, 'unexpected original evidence inventory path')
        name = expected[match[2]]
        need(name not in result, 'duplicate original evidence inventory path')
        result[name] = match[1]
    need(set(result) == set(names), 'original evidence inventory incomplete')
    return result


def verified(raw, expected):
    need(re.fullmatch('[0-9a-f]{64}', expected or '') is not None and sha(raw) == expected,
         'original evidence fingerprint mismatch')
    return raw


def disk_identity(info):
    return f'{info.st_dev}:{info.st_ino} {info.st_size}'


def verify_disk(path, files):
    path = private_path(path)
    source = files['source.path'].decode('ascii').strip()
    need(source == GUEST_SOURCE, 'unexpected original guest workload path')
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW), 'rb') as disk:
        found = os.fstat(disk.fileno())
        need(disk_identity(found) == files['source.stat'].decode('ascii').strip(),
             'original source disk device, inode or size changed')
        for name in WITNESS_NAMES[:4]:
            observed = subprocess.run(
                ['/usr/sbin/debugfs', '-R', f'cat {source}/{name}', f'/proc/self/fd/{disk.fileno()}'],
                pass_fds=(disk.fileno(),), capture_output=True, timeout=8, check=True)
            need(observed.stdout == files[name], 'source disk differs from independent workload witness')
        def same_version(observed):
            return (disk_identity(observed), observed.st_mtime_ns, observed.st_ctime_ns) == (
                disk_identity(found), found.st_mtime_ns, found.st_ctime_ns)
        need(same_version(os.fstat(disk.fileno())) and same_version(path.stat()),
             'original source disk changed while reading witness')
    return found


def check_source_reply(files, material_source):
    reply = json.loads(files['reply'])
    ready = json.loads(files['ready'])
    need(type(reply) is dict and set(reply) == {'pid', 'start_ticks', 'nonce', 'token', 'counter', 'offset'}
         and ready == {key: reply[key] for key in ('pid', 'start_ticks')}
         and type(reply['pid']) is int and reply['pid'] > 0
         and type(reply['start_ticks']) is int and reply['start_ticks'] > 0
         and type(reply['counter']) is int and type(reply['offset']) is int
         and reply['counter'] == reply['offset'] == 12
         and re.fullmatch('[0-9a-f]{64}', reply['nonce']) is not None
         and re.fullmatch('[0-9a-f]{32}', reply['token']) is not None
         and files['marker'] == b'twelve' and files['cursor'] == b'abcdefghijklmnopqrstuvwxyz0123456789',
         'invalid independent B witness')
    need(type(material_source) is dict and set(material_source) == {'pid', 'start_ticks', 'pid_namespace'}
         and all(type(value) is int and value > 0 for value in material_source.values())
         and material_source['start_ticks'] == reply['start_ticks'],
         'original capture process and source witness differ')
    return {key: value for key, value in dict(reply, file='twelve').items() if key != 'token'}


def load(args):
    from tools.hot_fanout.checkpoint_material import _size

    old = private_path(args.cold_from, directory=True)
    dest = args.vsock.parent
    need(old / 'vm' != dest, 'cold destination must be a different private VM')
    results = inventory(verified(bounded_file(old / 'results.sha256'), args.source_results_sha256),
                        old, RESULT_NAMES)
    originals = {name: json.loads(verified(bounded_file(old / name), results[name]))
                 for name in ('witness/result.json', 'vm/staged.json', 'vmm-exit.json')}
    exited = originals['vmm-exit.json']
    need(exited.get('exited') is True and type(exited.get('pid')) is int and exited['pid'] > 0
         and type(exited.get('wait_status')) is int, 'original VMM exit not established')

    disk_path = old / 'vm/root.ext4'
    original_stage = originals['vm/staged.json']
    staged = json.loads(bounded_file(dest / 'staged.json'))
    target_disk = private_path(dest / 'root.ext4')
    need(original_stage.get('staged_disk') == str(disk_path)
         and staged.get('staged_disk') == str(target_disk)
         and staged.get('staged_sha256') == args.image_sha256
         and all(staged[key] == original_stage[key]
                 for key in ('kernel_sha256', 'image_sha256', 'sdk_commit', 'module_load')),
         'cold destination must use the same approved image stack')

    witness = private_path(old / 'original-workload-readback', directory=True)
    pins = inventory(verified(bounded_file(witness / 'files.sha256'), args.source_readback_sha256),
                     Path('original-workload-readback'), WITNESS_NAMES)
    files = {name: verified(bounded_file(witness / name), pins[name]) for name in WITNESS_NAMES}
    old_disk = verify_disk(disk_path, files)
    new_disk = target_disk.stat()
    need((old_disk.st_dev, old_disk.st_ino) != (new_disk.st_dev, new_disk.st_ino)
         and new_disk.st_size == old_disk.st_size
         and staged.get('disk_identity') == [new_disk.st_dev, new_disk.st_ino, new_disk.st_size],
         'different original and destination disk identities required')

    material_root = private_path(old / 'witness', directory=True)
    manifest = verified(bounded_file(material_root / 'manifest.json'), args.source_manifest_sha256)
    value = json.loads(manifest)
    need(type(value) is dict and set(value) == {'checkpoint', 'scope', 'operation', 'source',
                                                 'physical_parents', 'files'}
         and value['checkpoint'] == CAPTURE['checkpoint_id'] and value['scope'] == CAPTURE['scope']
         and value['operation'] == ORIGINAL_OPERATION and value['physical_parents'] == [],
         'original checkpoint key, source plan or scope mismatch')
    records = value['files']
    result = originals['witness/result.json']
    need(result['manifest_sha256'] == args.source_manifest_sha256 and result['material'] == records
         and _size(records, BUDGET) == BUDGET and len(records) == 3
         and all(record['bytes'] == BUDGET // 3 for record in records),
         'expected original three-volume capture receipt')
    paths = []
    for row in records:
        path = private_path(material_root / (row['name'] + '.ext4'))
        need(path.stat().st_size == row['bytes'], 'original material length changed')
        with path.open('rb') as stream:
            need(hashlib.file_digest(stream, 'sha256').digest() == bytes(row['sha256']),
                 'original material digest changed')
        paths.append(path)
    baseline = check_source_reply(files, value['source'])
    return staged['runtime'], manifest, value['source'], paths, baseline
