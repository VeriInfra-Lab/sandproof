"""Check the owner of the selected Seal and the question returned by the recovered Unload caller."""
import argparse
import json
import os
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'continued-work-fields'))
import check_fields as fields
import current_caller
from payload_sources import mapping

binding, history = fields.binding, fields.history
BASE = {
    'original': ('GetterConstructionCase', 301, '6f06adf62a91ebd97ee2832f2a4de45733fa75d7c88b4895bed628b5a1737e6f'),
    'local-key': ('GetterConstructionLocalKey', 303, 'd4f715252241527e80116c68de72eec81e9670cffdb073b5122b3b8e01d815e9'),
}
ROOTS = {'original': 'SealOwnerQuestion', 'local-key': 'SealOwnerLocalKey'}
RUST = 'sandbox_controller_core::model::{sandbox_controller_core::model::World}::logical_effect'
SOURCE = 'controller-core/src/model.rs'
MODULE = 'CaptureCaller/Funs.lean'
NAME = 'model.World.logical_effect'


def lookup_body(captured, traits, files):
    entries = json.loads(captured[current_caller.MAPPING])['functions']
    entry = mapping(entries, RUST, 'CaptureCallerRust.sandbox_controller_core.' + NAME, MODULE, SOURCE)
    decl, = [d for d in traits['fun_decls'] if d and d['def_id'] == entry['def_id']]
    span = decl['item_meta']['span']['Untagged']['data']
    if (decl['item_meta']['opacity'] != 'Transparent' or 'Structured' not in decl['body']
            or traits['files'][span['file_id']]['name'].get('Local') != SOURCE
            or (span['beg']['line'], span['end']['line']) != (entry['source']['begin_line'], entry['source']['end_line'])):
        raise ValueError('expected the mapped transparent World::logical_effect in the original IR')
    if files[MODULE] != captured[MODULE]:
        raise ValueError('different complete logical-effect provider in the current project')
    return fields.parent.declaration(captured[MODULE], NAME)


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
        captured, traits = current_caller.read(caller)
        for variant, root in ROOTS.items():
            files = fields.getter.admitted(args.fields.resolve(strict=True), variant, BASE[variant])
            source = compose(files, lookup_body(captured, traits, files), variant)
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
