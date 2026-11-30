"""Connect the extracted Work parent to the receipt getter on its own selected record."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'continued-work-parent'))
import check_parent as parent

binding, guard, history = parent.binding, parent.guard, parent.history
native = binding.load('getter_row_native', HERE.parent / 'continued-work-receipt/native.py')
WRONG = guard.WRONG
ROOTS = {'original': 'GetterParentCase', WRONG: 'GetterParentWrong'}
PARENT = ('WorkParentCase', 293, '327fb74fa232d031c6cabead39bc094e0d6bee627f39c491fa5eed64a83a4469')
GETTERS = {
    'original': ('RecoveredReceiptCase', 273, 'd8bceeb6ba864f78c8a6eed1dc2aca9b0d5d18548296100bde7adb8178c63cee'),
    WRONG: ('RecoveredReceiptWrong', 280, '72fe9b261d907d684aad3ed36edb563b3049a6e0f36dc0f99462de4e70330dd7'),
}


def source_files(project, pinned):
    root, count, checksum = pinned
    inputs = binding.closure(project, [root + '.lean'], active_view='lakefile.toml')
    guard.check_plan.check_inventory(inputs, count, checksum)
    return {name: history.sources.checked(project / name, digest) for name, digest in inputs.items()}


def admitted(folder, variant, pinned):
    project = folder / variant / 'project'
    files = source_files(project, pinned)
    hashes = {name: hashlib.sha256(data).hexdigest() for name, data in files.items()}
    result = json.loads((folder / 'result.json').read_bytes())
    physical = project.parent / 'physical'
    checked = json.loads((physical / 'checked.json').read_bytes())
    actual = checked['actual']
    if (result.get('complete') is not True or checked['variant'] != variant
            or result['cases'].get(variant) != dict(actual, complete=True) or actual['files'] != hashes):
        raise ValueError('expected the complete provider and its full physical readback: ' + pinned[0])
    reg = binding.load('getter_row_registered', HERE.parents[1] / 'registered.py')
    reg._saved_physical_view(actual, project, physical / 'physical-files', checked['commands'])
    return files


def combine(work, getter):
    shared = work.keys() & getter.keys()
    if len(shared) != 271 or any(work[name] != getter[name] for name in shared):
        raise ValueError('different shared sources for the parent and receipt reader')
    return work | getter


def compose(work, getter, variant):
    files = combine(work, getter)
    for path in HERE.glob('*.lean.in'):
        if path.stem in files:
            raise ValueError('new proof shadows a provider: ' + path.stem)
        files[path.stem] = path.read_bytes()
    selected = history.select(files, ROOTS[variant])
    if ('SourceEndAccessorReceiptWrong.lean' in selected) != (variant == WRONG):
        raise ValueError('incorrect getter for the selected proof')
    return selected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ('parent', 'getters', 'accessor-original', 'accessor-wrong', 'accessor-wrong-project',
                 'native', 'packages', 'lean-mcp', 'output'):
        parser.add_argument('--' + flag, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    out = args.output.resolve()
    out.mkdir(mode=0o700)
    result = dict(complete=False, cases={}, commands=[], getters={}, ning_acceptance=False)
    try:
        work = admitted(args.parent.resolve(strict=True), 'original', PARENT)
        packages = args.packages.resolve(strict=True)
        os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
        for variant, root in ROOTS.items():
            case = out / variant
            case.mkdir()
            getter = admitted(args.getters.resolve(strict=True), variant, GETTERS[variant])
            result['getters'][variant] = guard.admitted(getter, args.accessor_original.resolve(strict=True),
                args.accessor_wrong.resolve(strict=True), variant, args.accessor_wrong_project.resolve(strict=True), case)
            project = case / 'project'
            inputs = history.leaf.write_project(project, compose(work, getter, variant), root,
                'unload-work-getter', packages, args.lean_mcp.resolve(strict=True))
            binding.write_json(case / 'inputs.json', dict(root=root, files=inputs))
            audit = binding.check(project, variant, inputs, case / 'physical', root=root)
            result['commands'].extend(json.loads((case / 'physical/checked.json').read_bytes())['commands'])
            result['cases'][variant] = dict(audit, complete=True)
        host = args.native.resolve(strict=True)
        native.read_logs(json.loads((host / 'result.json').read_bytes()), host, result['getters'])
        result['complete'] = True
    finally:
        binding.write_json(out / 'result.json', result)


if __name__ == '__main__':
    main()
