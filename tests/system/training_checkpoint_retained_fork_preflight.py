"""Check staged retained-Fork center inputs on Ning before taking a KVM lease."""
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
import stat
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from _gate_a_guest_assets import WHOLE_ROOT_CAPTURE_DIAG_V6_SOURCE
from _hot_fanout_config import WHOLE_ROOT_B_ONLY_V7_REVISION, WHOLE_ROOT_CAPTURE_DIAG_V6_REVISION
from _retained_fork_acceptance import REVISIONS, carrier_map, matrix_plan, wrong_retained_descriptor
from lifecycle_unload_runtime import original_json
from tools.check_kvm_host import trusted_path
from tools.system_acceptance import private_path, unique_keys


def observe_seal(path, limit, *, expected, decode=False):
    """Observe a stable read-only artifact, with an optional full content pin."""
    if path.resolve(strict=True) != path:
        raise ValueError('sealed input requires its canonical source')
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(descriptor, 'rb') as source:
        info = os.fstat(source.fileno())
        if (not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= limit
                or info.st_mode & 0o222 or info.st_nlink != 1):
            raise ValueError('bounded immutable original asset required')
        if decode:
            raw = source.read(limit + 1)
            if len(raw) != info.st_size or hashlib.sha256(raw).hexdigest() != expected:
                raise ValueError(f'original sealed {path.name} bytes differ')
            result = json.loads(raw, object_pairs_hook=unique_keys)
        else:
            observed = hashlib.file_digest(source, 'sha256').hexdigest()
            if info.st_size != limit or observed != expected:
                raise ValueError(f'original sealed {path.name} bytes differ')
            result = dict(bytes=info.st_size, sha256=observed, device=info.st_dev, inode=info.st_ino)
        identity = lambda value: (value.st_dev, value.st_ino, value.st_size, value.st_mode,
                                  value.st_uid, value.st_nlink, value.st_mtime_ns, value.st_ctime_ns)
        if identity(info) != identity(os.fstat(source.fileno())) or identity(info) != identity(path.lstat()):
            raise ValueError('original sealed input changed during observation')
    return result


def original_sealed_assets():
    result = {}
    # These fingerprints identify original media receipts. The deployment
    # verifier handles the separate v6 descriptor projection with SDK startup.
    pins = {
        WHOLE_ROOT_CAPTURE_DIAG_V6_REVISION: (
            WHOLE_ROOT_CAPTURE_DIAG_V6_SOURCE,
            '059083d43f472baf6c7353aee0aa33d4f240205cc4b9c0773cd5532c780c49a6',
            'a7471369fb5f617505b84d206fa1c6c2bac43997befbe97aec877cd37a05268c'),
        WHOLE_ROOT_B_ONLY_V7_REVISION: (
            Path('/var/lib/sandproof-retention/ning/payloads/27414595da2541588e04bdb62e2bc933/product'),
            '34f07becf2df40abf305896d7585fee0aa509ad28438cf42db29ecd397da3559',
            '12cb596b0c165aa11277dbd821d55811df10d380a529737e15b5b278d929dff1'),
    }
    for revision, (root, receipt_pin, tool_pin) in pins.items():
        receipt = observe_seal(root/'receipt.json', 65536, expected=receipt_pin, decode=True)
        tools = observe_seal(root/'tools-manifest.json', 65536, expected=tool_pin, decode=True)
        binding = receipt['binding']
        if (binding['revision'] != revision or receipt['tool_sha256'] != tool_pin or tools['schema'] != 1
                or binding['kernel']['path'] != str(root/'kernel')
                or binding['rootfs']['path'] != str(root/'rootfs.ext4')):
            raise ValueError('original sealed revision, tool or media path differs')
        result[f"{binding['template_id']}-{revision}"] = {
            kind: observe_seal(Path(binding[kind]['path']), binding[kind]['size_bytes'],
                               expected=binding[kind]['sha256']) for kind in ('kernel', 'rootfs')
        }
    return result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--sealed-assets', action='store_true', help='rehash the fixed original Ning donors')
    roles = ('original', 'original-host', 'upgraded', 'upgraded-host')
    for role in roles:
        parser.add_argument('--' + role, type=Path)
        parser.add_argument('--' + role + '-sha256')
    args = parser.parse_args(argv)
    configs = [getattr(args, role.replace('-', '_')) for role in roles]
    pins = [getattr(args, role.replace('-', '_') + '_sha256') for role in roles]
    if args.sealed_assets:
        if any(configs + pins):
            parser.error('sealed donors and projected role inputs are distinct observations')
        print(json.dumps(dict(phase='original-sealed-assets', artifacts=original_sealed_assets()), sort_keys=True))
        return 0
    if not all(configs + pins):
        parser.error('independently pinned staged center and host configurations required for both revisions')
    original, original_host, upgraded, upgraded_host = (
        original_json(private_path(path), 1024**2, expected_sha256=pin)
        for path, pin in zip(configs, pins, strict=True)
    )
    carriers = matrix_plan(original, original_host, upgraded, upgraded_host)
    retained = carriers[REVISIONS[0]]
    artifacts = {}
    for item in original['templates']['templates']:
        revision = f"{item['template_id']}-{item['revision']}"
        artifacts[revision] = {}
        for kind in ('kernel', 'rootfs'):
            spec = item[kind]
            path = trusted_path(Path(spec['path']))
            with path.open('rb') as source:
                if path.stat().st_size != spec['size_bytes'] or hashlib.file_digest(source, 'sha256').hexdigest() != spec['sha256']:
                    raise ValueError(f'{revision} {kind} bytes differ from the protected descriptor')
            artifacts[revision][kind] = dict(bytes=spec['size_bytes'], sha256=spec['sha256'])
    try:
        carrier_map(wrong_retained_descriptor(upgraded, retained))
    except ValueError:
        pass
    else:
        raise ValueError('wrong retained descriptor passed preflight')
    print(json.dumps(dict(phase='artifact-and-profile-preflight', retained=retained['template_revision'],
                          new_default=upgraded['checkpoint_save']['historical_fork']['cold_create']['template_revision'],
                          artifacts=artifacts), sort_keys=True))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
