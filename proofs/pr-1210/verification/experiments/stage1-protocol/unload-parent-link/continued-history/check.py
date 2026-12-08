"""Replay the Unload parent and native method and install the original continuation reader."""
import argparse
import json
import os
from pathlib import Path
import sys

import sources

HERE = Path(__file__).resolve().parent
PARENT = HERE.parent
sys.path.insert(0, str(PARENT/'native-completion'))
from physical import ROOT, STAGE, check, load, write_json

leaf = load('history_leaf_inputs', PARENT/'native-completion/check.py')
views = load('history_imports', STAGE/'unload-base-provenance/materialize.py')
ROOTS = {'correct': 'HistoryParentCorrect', 'ignore-status': 'HistoryParentWrong'}
COMMON = ('PendingIdentity', 'PendingContinued', 'HistorySnapshot', 'HistoryParentPort', 'PendingParentCase')


def select(files, root):
    selected = {}
    pending = [root + '.lean']
    while pending:
        name = pending.pop()
        if name not in selected:
            data = selected[name] = files[name]
            pending.extend(module.replace('.', '/') + '.lean' for module in views.imports(data))
    return selected


def materialize(parent, native, ir, variant, output, packages, mcp, aeneas):
    output.mkdir(mode=0o700)
    project, reviewed = leaf.materialize(parent, native, ir, variant, output/'completion', packages, mcp, aeneas)
    files = {name: sources.checked(project/name, digest) for name, digest in reviewed.items()}
    shared = PARENT/'shared-completion'
    types = 'SandproofNativeReadiness/Types.lean'
    files[types] = views.apply_isolation(files[types], json.loads((shared/'native-type-attributes.json').read_bytes()))
    files['NativeDiscriminants.lean'] = (shared/'NativeDiscriminants.lean.in').read_bytes()
    external = 'SandproofNativeReadiness/FunsExternal.lean'
    before = b'import SandproofNativeReadiness.Types\n'
    if files[external].count(before) != 1:
        raise ValueError('expected one native Types import')
    files[external] = files[external].replace(before, b'import NativeDiscriminants\n')
    reader = sources.reader_files()
    rows = 'SandproofOriginalSourceRows/Types.lean'
    for view in (views.read_json('isolation.json')['SandproofOriginalSourceRows.Types'],
                 json.loads((HERE/'row-attributes.json').read_bytes())):
        reader[rows] = views.apply_isolation(reader[rows], view)
    for group in (sources.origin_files(), reader):
        for name, data in group.items():
            if files.setdefault(name, data) != data:
                raise ValueError('different definitions of the same module: ' + name)
    root = ROOTS[variant]
    for name in (*COMMON, root):
        files[name + '.lean'] = (HERE/(name + '.lean.in')).read_bytes()
    project = output/'project'
    inputs = leaf.write_project(project, select(files, root), root, 'unload-continued-history', packages, mcp)
    write_json(output/'inputs.json', dict(files=inputs, variant=variant))
    return project, inputs


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    for name in ('parent', 'native', 'output', 'packages', 'lean-mcp'):
        cli.add_argument('--' + name, required=True, type=Path)
    cli.add_argument('--variant', choices=ROOTS, required=True)
    cli.add_argument('--native-ir', type=Path)
    cli.add_argument('--aeneas', type=Path, default=ROOT/'.tools/aeneas/bin/aeneas')
    cli.add_argument('--prepare-only', action='store_true')
    args = cli.parse_args()
    output = args.output.resolve()
    packages = args.packages.resolve(strict=True)
    project, inputs = materialize(args.parent.resolve(strict=True), args.native.resolve(strict=True),
        args.native_ir or args.native/'source/artifacts/native-readiness.llbc', args.variant, output,
        packages, args.lean_mcp.resolve(strict=True), args.aeneas)
    if not args.prepare_only:
        os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
        check(project, args.variant, inputs, output/'physical', root=ROOTS[args.variant])


if __name__ == '__main__':
    main()
