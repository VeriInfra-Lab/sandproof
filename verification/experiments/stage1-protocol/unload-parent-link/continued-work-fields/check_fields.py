"""Check the complete constructed Unload value with the original and local-operation parents."""
import argparse
import json
import os
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'continued-work-getter'))
import check_getter as getter

binding, parent, history = getter.binding, getter.parent, getter.history
NORMAL = ('GetterParentCase', 299, '9fa877bea7f8d0f89b1e2d1b663f66c44f838bb2719b631b9d52ac21f0c185aa')
LOCAL = ('WorkParentLocalKeyCase', 290, '820406f6d2d5fb2b349c77d166293f2e7fa43e86b4a333cb257e1d94b215f883')
ROOTS = {'original': 'GetterConstructionCase', 'local-key': 'GetterConstructionLocalKey'}
CALLS = {
    'controller.lifecycle_inbox.source_work.SourceWork.impl.requirement': 'SourceSavedQuestionView.lean',
    'capture.source.SourceObservationRequirement.Insts.CoreCloneClone.clone': 'SourceSavedQuestionView.lean',
    'sandbox_controller_core.model.NetworkPolicy.Insts.CoreCloneClone.clone': 'SourceSavedQuestionView.lean',
    parent.CONSTRUCTOR: 'SourceEndAccessorView.lean',
}
NAMESPACE = b'SandboxModel.Stage1Protocol.UnloadHistory.WorkParent.Actual'


def calls_from_capture(provider, archive, output):
    manifest = archive / 'result.json'
    receipt = manifest.read_bytes()
    getter.guard.admitted(provider, original=archive, wrong=None, variant='original', project=None, output=output)
    name = 'SandproofSourceEndAccessor/Funs.lean'
    digest = json.loads(receipt)['generated'][name]
    raw = history.sources.checked(archive / 'generated' / name, digest)
    for symbol, page in CALLS.items():
        if parent.declaration(raw, symbol) != parent.declaration(provider[page], symbol):
            raise ValueError('different captured call at ' + symbol)
    if manifest.read_bytes() != receipt:
        raise ValueError('accessor capture receipt changed during readback')


def local_view(normal, local):
    left, right = parent.work_declaration(normal), parent.work_declaration(local)
    parent.changed_operation(left, right)
    if normal.replace(left, right) != local:
        raise ValueError('different call-site adapter for the negative parent')
    start, end = b'namespace ' + NAMESPACE + b'\n', b'end ' + NAMESPACE + b'\n'
    if local.count(start) != 1 or local.count(end) != 1 or local.count(NAMESPACE) != 2:
        raise ValueError('expected a single namespace for the actual parent')
    result = local.replace(NAMESPACE, NAMESPACE.removesuffix(b'Actual') + b'LocalKeyActual')
    if parent.work_declaration(result) != right:
        raise ValueError('changed the extracted negative declaration')
    return result


def compose(provider, local, variant):
    files = dict(provider)
    for path in HERE.glob('*.lean.in'):
        if path.stem in files:
            raise ValueError('construction proof shadows a provider: ' + path.stem)
        files[path.stem] = path.read_bytes()
    if variant == 'local-key':
        files['GetterConstructionLocalView.lean'] = local_view(provider['WorkParentActual.lean'], local['WorkParentActual.lean'])
    return history.select(files, ROOTS[variant])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('getter', 'parent', 'accessor', 'native', 'packages', 'lean-mcp', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    out = args.output.resolve()
    out.mkdir(mode=0o700)
    result = dict(complete=False, commands=[], cases={}, ning_acceptance=False)
    try:
        provider = getter.admitted(args.getter.resolve(strict=True), 'original', NORMAL)
        parent_out = args.parent.resolve(strict=True)
        local = getter.admitted(parent_out, 'local-key', LOCAL)
        calls_from_capture(provider, args.accessor.resolve(strict=True), out)
        native_dir = args.native.resolve(strict=True)
        native = json.loads((native_dir / 'result.json').read_bytes())
        rows = parent.replay_pair.native.read_native(native, native_dir, include_accessor='swap-receipt-bindings' in native['cases'])
        captures = json.loads((parent_out / 'result.json').read_bytes())['captures']
        for variant in ROOTS:
            if captures[variant]['rust'] != rows[variant]['rust']:
                raise ValueError('different native and extracted work parent for ' + variant)
        packages = args.packages.resolve(strict=True)
        os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
        for variant, root in ROOTS.items():
            case = out / variant
            case.mkdir()
            project = case / 'project'
            inputs = history.leaf.write_project(project, compose(provider, local, variant), root,
                'unload-construction-fields', packages, args.lean_mcp.resolve(strict=True))
            binding.write_json(case / 'inputs.json', dict(root=root, files=inputs))
            actual = binding.check(project, variant, inputs, case / 'physical', root=root)
            result['commands'].extend(json.loads((case / 'physical/checked.json').read_bytes())['commands'])
            result['cases'][variant] = dict(actual, complete=True)
        result['complete'] = True
    finally:
        binding.write_json(out / 'result.json', result)


if __name__ == '__main__':
    main()
