"""Check the actual Full and sandbox projections, the typed payload, and its exact physical inputs."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import sys
import tarfile

from payload_sources import ROOT_MODULE, SWAPPED_INPUTS, GET_SANDBOX, HERE, ROOT, binding, compose, guard, history, mapping
from payload_input import SWAP
sys.path.insert(0, str(HERE.parents[1]))
from unload_audit_driver import digest, load


def check_parent(folder, variant):
    project = folder / 'project'
    record = json.loads((folder / 'result.json').read_bytes())
    physical = folder / 'physical'
    checked = json.loads((physical / 'checked.json').read_bytes())
    if variant == 'original':
        name, count, checksum = 'RecoveredQuestionConstructor', 270, guard.PARENT_SHA
    elif variant == SWAP:
        name, count, checksum = 'RecoveredQuestionWrong', 271, SWAPPED_INPUTS
    else:
        raise ValueError('unknown constructor variant')
    inventory = binding.closure(project, [name + '.lean'], active_view='lakefile.toml')
    guard.check_plan.check_inventory(inventory, count, checksum)
    src = (ROOT / guard.accessor.CTOR_SOURCE).read_bytes()
    rust = guard.accessor.swap_receipt(src) if variant == SWAP else src
    if (record.get('complete') is not True or record.get('variant') != variant
            or record['constructor'] != hashlib.sha256(rust).hexdigest()
            or checked.get('variant') != variant or checked['actual']['files'] != inventory):
        raise ValueError('expected the exact #1165 constructor and its original physical files: ' + variant)
    registered = binding.load('payload_registered', HERE.parents[1] / 'registered.py')
    registered._saved_physical_view(checked['actual'], project, physical / 'physical-files', checked['commands'])
    return project


def check_comparison(folder):
    record = json.loads((folder / 'result.json').read_bytes())
    if record.get('complete') is not True or len(record['commands']) != 1:
        raise ValueError('expected the original completed CaptureCaller capture')
    call, = record['commands']
    log = folder / 'capture-caller.log'
    if (call['argv'] != ['bash', 'verification/experiments/capture-handoff/regenerate.sh', 'caller']
            or call['cwd'] != str(folder / 'source') or call['exit_code'] != 0 or Path(call['log']) != log
            or call['log_sha256'] != digest(log) or record['archive'] != digest(folder / 'source.tar')):
        raise ValueError('different original capture command or archive')
    base = folder / 'caller'
    ir = base / 'capture_handoff.llbc'
    if digest(ir) != record['ir']:
        raise ValueError('different CaptureCaller IR')
    for name in ('CaptureCaller/Types.lean', 'CaptureCaller/Funs.lean', 'translation.json'):
        raw = base / 'lean' / name
        if digest(raw) != record['generated'][name] or raw.read_bytes() != (ROOT / guard.caller_view.RAW / name).read_bytes():
            raise ValueError('different captured World input: ' + name)
    entries = json.loads((base / 'lean/translation.json').read_bytes())['functions']
    entry = mapping(entries, 'sandbox_controller_core::model::{sandbox_controller_core::model::World}::sandbox_record',
                    'CaptureCallerRust.sandbox_controller_core.' + GET_SANDBOX, 'CaptureCaller/Funs.lean',
                    'controller-core/src/model.rs')
    view = json.loads(ir.read_bytes())
    fn, = [f for f in view['translated']['fun_decls'] if f and f['def_id'] == entry['def_id']]
    if view['has_errors'] or fn['item_meta']['opacity'] != 'Transparent' or 'Structured' not in fn['body']:
        raise ValueError('missing original transparent World lookup')
    with tarfile.open(folder / 'source.tar') as archive:
        for name in ('controller-core/src/model.rs', 'controller-core/src/store.rs',
                     'verification/experiments/capture-handoff/regenerate.sh'):
            data = (ROOT / name).read_bytes()
            if archive.extractfile(name).read() != data or (folder / 'source' / name).read_bytes() != data:
                raise ValueError('different current and captured source: ' + name)
            if name.endswith('.rs'):
                file, = [f for f in view['translated']['files'] if f and f['name'].get('Local') == name]
                if file['contents'] is not None and file['contents'].encode() != data:
                    raise ValueError('different embedded Rust: ' + name)
    return entry['rust_name']


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('question-original', 'question-wrong', 'comparison', 'projections-capture', 'projections-project',
                 'native', 'output', 'packages', 'lean-mcp'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    out = args.output.resolve()
    out.mkdir(mode=0o700)
    record = dict(complete=False, commands=[], cases={}, ning_acceptance=False)
    try:
        parent = check_parent(args.question_original.resolve(strict=True), 'original')
        wrong = check_parent(args.question_wrong.resolve(strict=True), SWAP)
        record['sandbox'] = check_comparison(args.comparison.resolve(strict=True))
        native = load(HERE / 'native.py')
        host = args.native.resolve(strict=True)
        native.read_logs(json.loads((host / 'result.json').read_bytes()), host)
        files, record['projection'] = compose(parent, wrong, args.projections_capture.resolve(strict=True),
                                               args.projections_project.resolve(strict=True), out)
        packages = args.packages.resolve(strict=True)
        os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
        project = out / 'project'
        hashes = history.leaf.write_project(project, files, ROOT_MODULE, 'unload-recovered-payload',
                                            packages, args.lean_mcp.resolve(strict=True))
        binding.write_json(out / 'inputs.json', dict(root=ROOT_MODULE, files=hashes))
        actual = binding.check(project, 'payload', hashes, out / 'physical', root=ROOT_MODULE)
        checked = json.loads((out / 'physical/checked.json').read_bytes())
        record['commands'] = checked['commands']
        record['cases']['payload'] = dict(actual, complete=True)
        record['complete'] = True
    finally:
        binding.write_json(out / 'result.json', record)


if __name__ == '__main__':
    main()
