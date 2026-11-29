"""Replay the Unload captures and check the detailed and fallback ledger paths."""
import argparse
import os
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
PARENT = HERE.parent
sys.path.insert(0, str(PARENT/'native-completion'))
from physical import ROOT, check, load, write_json

record = load('ledger_record_input', PARENT/'record-completion/check.py')
source = load('ledger_original_source', HERE/'source.py')
COMMON = ('LedgerResultPorts', 'LedgerQueryErrors', 'LedgerFallback', 'LedgerParentFallback', 'LedgerExamples')
ROOTS = {'correct': 'LedgerCorrect', 'ignore-status': 'LedgerWrong'}


def materialize(base, parent, native, ir, variant, output, packages, mcp, aeneas):
    output.mkdir(mode=0o700)
    prepared, reviewed = record.materialize(base, parent, native, ir, variant, output/'record', packages, mcp, aeneas)
    source.ledger_source(prepared)
    files = {}
    record.merge_inputs(files, prepared, reviewed)
    extra = ('LedgerParentReturn',) if variant == 'correct' else ()
    for name in (*COMMON, *extra, ROOTS[variant]):
        files[name + '.lean'] = (HERE/(name + '.lean.in')).read_bytes()
    project = output/'project'
    inputs = record.shared.leaf.write_project(project, files, ROOTS[variant], 'unload-ledger-result', packages, mcp)
    write_json(output/'inputs.json', dict(files=inputs, original_ledger=source.ORIGINAL, variant=variant))
    return project, inputs


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    for name in ('base', 'parent', 'native', 'output', 'packages', 'lean-mcp'):
        cli.add_argument('--' + name, required=True, type=Path)
    cli.add_argument('--variant', choices=ROOTS, required=True)
    cli.add_argument('--native-ir', type=Path)
    cli.add_argument('--aeneas', type=Path, default=ROOT/'.tools/aeneas/bin/aeneas')
    cli.add_argument('--prepare-only', action='store_true')
    args = cli.parse_args()
    output = args.output.resolve()
    packages = args.packages.resolve(strict=True)
    project, inputs = materialize(args.base.resolve(strict=True), args.parent.resolve(strict=True),
        args.native.resolve(strict=True), args.native_ir or args.native/'source/artifacts/native-readiness.llbc',
        args.variant, output, packages, args.lean_mcp.resolve(strict=True), args.aeneas)
    if not args.prepare_only:
        os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
        check(project, args.variant, inputs, output/'physical', root=ROOTS[args.variant])


if __name__ == '__main__':
    main()
