"""Check the complete set of physical inputs for one original Rust history variant."""
import argparse
import os
from pathlib import Path
import sys

import capture
from preparation import HERE, STAGE

sys.path.insert(0, str(HERE.parent/'native-completion'))
from physical import check, load, write_json

history = load('original_continued_history', HERE.parent/'continued-history/check.py')
ROOTS = {'correct': 'HistoricalWitness', 'same-operation': 'HistoricalWrong'}


def materialize(variant, output, generated, packages, mcp, parent=None, native=None, ir=None, aeneas=None):
    files = capture.sources.origin_files()
    if variant == 'correct':
        project, inputs = history.materialize(parent, native, ir, 'correct', output/'parent', packages, mcp, aeneas)
        for name, checksum in inputs.items():
            data = capture.sources.checked(project/name, checksum)
            if files.setdefault(name, data) != data:
                raise ValueError('different parent/source-origin views: ' + name)
    files.update(generated)
    for path in HERE.glob('*.lean.in'):
        files[path.stem] = path.read_bytes()
    root = ROOTS[variant]
    selected = history.select(files, root)
    if variant != 'correct' and 'HistoricalPlans.lean' in selected:
        raise ValueError('wrong case imports the proof of the correct history function')
    project = output/'project'
    inputs = history.leaf.write_project(project, selected, root, 'unload-historical-identity', packages, mcp)
    write_json(output/'inputs.json', dict(variant=variant, files=inputs))
    return project, inputs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--variant', choices=ROOTS, required=True)
    for name in ('output', 'tools', 'packages', 'lean-mcp'):
        parser.add_argument('--' + name, type=Path, required=True)
    for name in ('parent', 'native', 'native-ir'):
        parser.add_argument('--' + name, type=Path)
    args = parser.parse_args()
    if args.variant == 'correct' and (args.parent is None or args.native is None):
        parser.error('the correct parent composition requires --parent and --native')
    os.umask(0o077)
    os.sched_setaffinity(0, sorted(os.sched_getaffinity(0))[:4])
    output = args.output.resolve()
    output.mkdir(mode=0o700)
    packages = args.packages.resolve(strict=True)
    mcp = args.lean_mcp.resolve(strict=True)
    tools = args.tools.resolve(strict=True)
    record = dict(variant=args.variant, commands=[], complete=False)
    try:
        generated = capture.capture(args.variant, output, tools, record)
        ir = args.native_ir or (args.native/'source/artifacts/native-readiness.llbc' if args.native else None)
        project, inputs = materialize(args.variant, output, generated, packages, mcp, args.parent,
                                      args.native, ir, tools/'bin/aeneas')
        os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
        check(project, args.variant, inputs, output/'physical', root=ROOTS[args.variant])
        record['complete'] = True
    finally:
        write_json(output/'result.json', record)


if __name__ == '__main__':
    main()
