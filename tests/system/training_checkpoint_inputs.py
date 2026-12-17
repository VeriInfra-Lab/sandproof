"""Read approved checkpoint intake evidence without starting services or a VM."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import argparse
import hashlib
import json
from pathlib import Path
import sys

from lifecycle_unload_quota import validate_run_receipt
from lifecycle_unload_runtime import checked_file, retained_deployment_lease
from tools.capture_acceptance import validate_settings
from training_checkpoint_acceptance import digest, fields, require, unique_keys


PILOT_KERNEL = '0ba5e9ee744bcb2bac3391e967cf36cfeb10fd3add067055321cb136cd5004c0'
INPUTS = ('host', 'fixture', 'guest', 'kernel_config', 'quota', 'deployment', 'captures')
LIMIT = 1024**2


def read_pinned(path, expected):
    require(digest(expected) and path.is_absolute(), 'an independently pinned absolute input is required')
    observation = checked_file(path, LIMIT)
    payload = path.read_bytes()
    require(len(payload) == observation['bytes']
            and hashlib.sha256(payload).hexdigest() == expected
            and bytes(observation['sha256']).hex() == expected, 'approved input fingerprint mismatch')
    return payload


def read_json(payload):
    return json.loads(payload, object_pairs_hook=unique_keys)


def check_guest(host, guest, kernel_config, fixture, candidate, template_id):
    require(host.get('scope') == 'host_prerequisites_only' and host.get('prerequisites_passed') is True,
            'original successful KVM prerequisite report required')
    checks = host['checks']
    facts = {row['name']: row for row in checks}
    required = {'source', 'host', 'identity', 'kvm', 'tun', 'cgroup_v2', 'host_tools', 'disk', 'memory',
                'kernel', 'rootfs', 'firecracker', 'jailer', 'firecracker_version', 'jailer_version'}
    require(set(facts) == required and len(checks) == len(facts)
            and all(row['status'] == 'pass' for row in checks), 'incomplete original host checks')
    require(facts['source']['revision'] == candidate and facts['source']['dirty'] is False,
            'host prerequisites belong to a different checkout')
    require(facts['kvm']['api_version'] == 12
            and all(facts[f'{name}_version']['version'] == '1.16.1'
                    for name in ('firecracker', 'jailer')), 'incorrect fixed KVM/Firecracker version')
    require(guest.get('schema') == 1, 'original guest build receipt required')
    for name in ('inputs_sha256', 'profile_sha256', 'envd_sha256', 'runtime_sha256'):
        require(digest(guest.get(name)), 'incomplete fixed guest provenance')
    native = fixture['native']
    require(native['bounded_host']['console_policy'] == 'discard', 'original bounded console policy required')
    matches = [entry for entry in fixture['catalog']['templates'] if entry['template_id'] == template_id]
    require(type(template_id) is str and bool(template_id) and len(matches) == 1,
            'one approved registered training template required')
    [template] = matches
    for role, name in (('kernel', 'kernel'), ('rootfs', 'rootfs.ext4')):
        actual = facts[role]
        built = guest['artifacts'][name]
        require(digest(built['sha256']) and built['sha256'] == actual['sha256'] == actual['expected_sha256']
                and template[role]['sha256'] == actual['sha256']
                and template[role]['path'] == actual['path'],
                'registered training image differs from the approved guest build')
    kernel = facts['kernel']['sha256']
    required_options = {'CONFIG_VSOCKETS=y', 'CONFIG_VIRTIO_VSOCKETS=y'}
    require(kernel != PILOT_KERNEL and required_options <= set(kernel_config.splitlines()),
            'the original pilot kernel cannot serve the product vsock path')
    require(guest['artifacts']['rootfs.ext4']['bytes'] == template['rootfs']['size_bytes']
            == template['resources']['disk_bytes'] == 10 * 1024**3
            and template['resources']['memory_mib'] == 2048,
            'approved 2 GiB RAM and 10 GiB root disk required')
    return {role: facts[role]['sha256'] for role in ('kernel', 'rootfs', 'firecracker', 'jailer')}


def preflight(bundle, candidate):
    fields(bundle, ('candidate', 'template_id', 'ci_state_root', 'kernel_build', 'inputs'), 'invalid preflight manifest')
    require(digest(candidate, 40) and bundle['candidate'] == candidate, 'candidate mismatch')
    fields(bundle['inputs'], INPUTS, 'missing original prerequisite input')
    inputs = {}
    for name, entry in bundle['inputs'].items():
        fields(entry, ('path', 'sha256'), 'invalid prerequisite input')
        raw = read_pinned(Path(entry['path']), entry['sha256'])
        inputs[name] = raw.decode('ascii') if name == 'kernel_config' else read_json(raw)
    assets = check_guest(inputs['host'], inputs['guest'], inputs['kernel_config'], inputs['fixture'],
                         candidate, bundle['template_id'])
    require(bundle['kernel_build'] == {'kernel_sha256': assets['kernel'],
                'config_sha256': bundle['inputs']['kernel_config']['sha256']},
            'approved kernel build must bind configuration to the supplied binary')
    captures = validate_settings(inputs['captures'], 1)
    quota = validate_run_receipt(inputs['quota'], inputs['deployment'], captures,
                                 bundle['inputs']['deployment']['sha256'])
    args = argparse.Namespace(ci_state_root=Path(bundle['ci_state_root']))
    lease = retained_deployment_lease(args, quota)
    for name, expected in quota['raw_output_sha256'].items():
        read_pinned(Path(quota['deployment_control']) / f'{name}.txt', expected)
    return {'status': 'inputs-checked', 'candidate': candidate, 'assets': assets,
            'quota_receipt_sha256': bundle['inputs']['quota']['sha256'],
            'lease_sha256': hashlib.sha256(lease.identity.encode()).hexdigest()}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bundle', required=True, type=Path)
    parser.add_argument('--bundle-sha256', required=True)
    parser.add_argument('--commit', required=True)
    args = parser.parse_args(argv)
    try:
        bundle = read_json(read_pinned(args.bundle, args.bundle_sha256))
        result = preflight(bundle, args.commit)
    except (ValueError, OSError, TypeError, KeyError) as error:
        print(str(error) if type(error) is ValueError else type(error).__name__, file=sys.stderr)
        return 1
    print(json.dumps(result))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
