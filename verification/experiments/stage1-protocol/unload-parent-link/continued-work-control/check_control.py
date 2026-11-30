"""Reuse the physical normal #1166 provider and check the unsealed/VM value theorems."""
import argparse
import json
import os
from pathlib import Path
import sys

from control_input import HERE
sys.path.insert(0, str(HERE.parent / 'continued-work-receipt'))
import check_guard as guard
from unload_audit_driver import digest

ROOT = 'RecoveredVmComparison'
PARENT = 'RecoveredReceiptCase'
PARENT_HASH = 'd8bceeb6ba864f78c8a6eed1dc2aca9b0d5d18548296100bde7adb8178c63cee'
binding = guard.check_plan.binding


def compose(project):
    hashes = binding.closure(project, [PARENT + '.lean'], active_view='lakefile.toml')
    guard.check_plan.check_inventory(hashes, 273, PARENT_HASH)
    files = {name: guard.HISTORY.sources.checked(project / name, value) for name,value in hashes.items()}
    for name in ('RecoveredReceiptVm', ROOT):
        files[name + '.lean'] = (HERE / (name + '.lean.in')).read_bytes()
    return hashes, guard.HISTORY.select(files, ROOT)


def admitted(provider, accessor, output):
    normal = provider / 'original'
    project = normal / 'project'
    hashes, files = compose(project)
    checked = json.loads((normal / 'physical/checked.json').read_bytes())
    capture = json.loads((provider / 'comparison/result.json').read_bytes())
    if (capture.get('complete') is not True or checked.get('variant') != 'original'
            or checked['actual']['files'] != hashes or len(capture['commands']) != 1):
        raise ValueError('incomplete or disconnected normal #1166 provider')
    call, = capture['commands']
    log = provider / 'comparison/capture-caller.log'
    if (call['argv'] != ['bash', 'verification/experiments/capture-handoff/regenerate.sh', 'caller']
            or call['cwd'] != str(provider / 'comparison/source') or call['exit_code'] != 0
            or Path(call['log']) != log or digest(log) != call['log_sha256']):
        raise ValueError('different #1166 comparator command or log')
    for name in ('CaptureCaller/Types.lean', 'CaptureCaller/Funs.lean', 'translation.json'):
        raw = provider / 'comparison/caller/lean' / name
        if raw.read_bytes() != (guard.ROOT / guard.caller_view.RAW / name).read_bytes():
            raise ValueError('different comparator from the parent capture: ' + name)
    if digest(provider / 'comparison/caller/capture_handoff.llbc') != capture['ir']:
        raise ValueError('different comparator IR from the parent capture')
    # Reuse the normal #1018 admission independently of the parent's separate wrong-getter run.
    if guard.admitted(files, accessor, None, 'original', None, output) != digest(guard.ROOT / guard.END):
        raise ValueError('different Rust end getter from the witnessed original')
    registered = binding.load('vm_provider_registered', HERE.parents[1] / 'registered.py')
    registered._saved_physical_view(checked['actual'], project, normal / 'physical/physical-files', checked['commands'])
    return files


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('receipt-provider', 'accessor-original', 'native', 'packages', 'lean-mcp', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    out = args.output.resolve()
    out.mkdir(mode=0o700)
    result = dict(complete=False, commands=[], cases={}, ning_acceptance=False)
    try:
        files = admitted(args.receipt_provider.resolve(strict=True), args.accessor_original.resolve(strict=True), out)
        host = args.native.resolve(strict=True)
        probe = binding.load('recovered_control_native', HERE / 'native.py')
        probe.read_logs(json.loads((host / 'result.json').read_bytes()), host)
        packages = args.packages.resolve(strict=True)
        os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
        project = out / 'project'
        hashes = guard.HISTORY.leaf.write_project(project, files, ROOT, 'unload-recovered-control',
                                                  packages, args.lean_mcp.resolve(strict=True))
        binding.write_json(out / 'inputs.json', dict(root=ROOT, files=hashes))
        actual = binding.check(project, 'original', hashes, out / 'physical', root=ROOT)
        checked = json.loads((out / 'physical/checked.json').read_bytes())
        result['commands'] = checked['commands']
        result['cases']['original'] = dict(actual, complete=True)
        result['complete'] = True
    finally:
        binding.write_json(out / 'result.json', result)


if __name__ == '__main__':
    main()
