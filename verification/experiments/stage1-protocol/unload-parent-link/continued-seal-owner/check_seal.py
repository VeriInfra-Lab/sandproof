"""Check the owner of the selected Seal and the question returned by the recovered Unload caller."""
import argparse
import json
import os
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'continued-work-fields'))
import check_fields as fields
from payload_sources import mapping

binding, history = fields.binding, fields.history
BASE = {
    'original': ('GetterConstructionCase', 301, '4cf879de52ed2acdbbd4081d7a090014bbbe54fd6a52705e6e5edd891093b6d2'),
    'local-key': ('GetterConstructionLocalKey', 303, 'e95910529aee2af314a4657aebbecb003e03769543fc6d1167c7c1ce71549a81'),
}
ROOTS = {'original': 'SealOwnerQuestion', 'local-key': 'SealOwnerLocalKey'}
RUST = 'sandbox_controller_core::model::{sandbox_controller_core::model::World}::logical_effect'
SOURCE = 'controller-core/src/model.rs'
MODULE = 'CaptureCaller/Funs.lean'
NAME = 'model.World.logical_effect'
FROZEN = Path('verification/aeneas/capture-handoff/caller')


def full_capture(folder):
    stamp = json.loads((folder/'result.json').read_bytes())
    if stamp.get('complete') is not True:
        raise ValueError('the upstream complete CaptureCaller readback is required')
    generated = folder/'caller/lean'
    selection = fields.parent.capture_work.selection
    if selection.generated_files(generated) != stamp['generated']:
        raise ValueError('the original CaptureCaller output changed after generation')
    root = fields.parent.capture_work.ROOT
    for name in (MODULE, 'CaptureCaller/Types.lean', 'translation.json'):
        if (generated/name).read_bytes() != (root/FROZEN/name).read_bytes():
            raise ValueError('different complete upstream capture: ' + name)


def lookup_body(folder, files):
    """Read this symbol at its actual def_id in this extraction, including its body and source span."""
    root = fields.parent.capture_work.ROOT
    ir = folder/'caller/capture_handoff.llbc'
    stamp = json.loads((folder/'result.json').read_bytes())
    checked = history.sources.checked
    payload = json.loads(checked(ir, stamp['ir']))
    commands = stamp['commands']
    log = folder/'capture-caller.log'
    if (payload['has_errors'] or len(commands) != 1 or commands[0] != dict(
            argv=['bash', 'verification/experiments/capture-handoff/regenerate.sh', 'caller'],
            cwd=str(folder/'source'), exit_code=0, log=str(log), log_sha256=fields.parent.capture_work.selection.digest(log))):
        raise ValueError('expected the actual successful CaptureCaller generator command')
    traits = payload['translated']
    for name in (SOURCE, 'controller-core/src/ids.rs', 'controller-core/src/store.rs'):
        file, = [f for f in traits['files'] if f and f['name'].get('Local') == name]
        if file['contents'].encode() != (root/name).read_bytes() or (folder/'source'/name).read_bytes() != (root/name).read_bytes():
            raise ValueError('different Rust source at ' + name)
    generated = folder/'caller/lean'
    entries = json.loads((generated/'translation.json').read_bytes())['functions']
    entry = mapping(entries, RUST, 'CaptureCallerRust.sandbox_controller_core.' + NAME, MODULE, SOURCE)
    decl, = [d for d in traits['fun_decls'] if d and d['def_id'] == entry['def_id']]
    span = decl['item_meta']['span']['Untagged']['data']
    if (decl['item_meta']['opacity'] != 'Transparent' or 'Structured' not in decl['body']
            or traits['files'][span['file_id']]['name'].get('Local') != SOURCE
            or (span['beg']['line'], span['end']['line']) != (entry['source']['begin_line'], entry['source']['end_line'])):
        raise ValueError('expected the mapped transparent World::logical_effect in the original IR')
    body = fields.parent.declaration((generated/MODULE).read_bytes(), NAME)
    if (fields.parent.declaration((root/FROZEN/MODULE).read_bytes(), NAME) != body
            or fields.parent.declaration(files[MODULE], NAME) != body):
        raise ValueError('different complete logical-effect lookup in the capture and the provider')
    return body


def compose(files, body, variant):
    files = dict(files)
    added = {p.stem: p.read_bytes() for p in HERE.glob('*.lean.in')}
    added['SealOwnerView.lean'] = (b'import SandproofSourceOrigin.Funs\n\nopen Aeneas Aeneas.Std Result\n'
        b'namespace SandproofSourceOriginRust.sandbox_controller_core\n' + body +
        b'\nend SandproofSourceOriginRust.sandbox_controller_core\n')
    if files.keys() & added.keys():
        raise ValueError('the seal owner proof shadows a provider')
    return history.select(files | added, ROOTS[variant])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ('fields', 'caller', 'packages', 'lean-mcp', 'output'):
        parser.add_argument('--' + arg, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    out = args.output.resolve()
    out.mkdir(mode=0o700)
    result = dict(complete=False, cases={}, commands=[], ning_acceptance=False)
    try:
        packages = args.packages.resolve(strict=True)
        os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
        caller = args.caller.resolve(strict=True)
        full_capture(caller)
        for variant, root in ROOTS.items():
            files = fields.getter.admitted(args.fields.resolve(strict=True), variant, BASE[variant])
            source = compose(files, lookup_body(caller, files), variant)
            case = out/variant
            case.mkdir()
            project = case/'project'
            inputs = history.leaf.write_project(project, source, root, 'unload-seal-owner',
                packages, args.lean_mcp.resolve(strict=True))
            binding.write_json(case/'inputs.json', dict(root=root, files=inputs))
            actual = binding.check(project, variant, inputs, case/'physical', root=root)
            result['commands'].extend(json.loads((case/'physical/checked.json').read_bytes())['commands'])
            result['cases'][variant] = dict(actual, complete=True)
        result['complete'] = True
    finally:
        binding.write_json(out/'result.json', result)


if __name__ == '__main__':
    main()
