"""Check the same recovered-question specification on a real #1018 constructor."""
import argparse
import hashlib
import json
import os
from pathlib import Path

import check_plan
from accessor_provider import HISTORY, PROJECTS, WRONG, admitted, normalized
from work_input import HERE

ROOTS = {'original': 'RecoveredQuestionConstructor', WRONG: 'RecoveredQuestionWrong'}


def compose(parent, provider, variant):
    files = check_plan.compose(parent)
    if len(files.keys() & provider.keys()) != 190:
        raise ValueError('unexpected intersection of the record and constructor providers')
    for name, data in provider.items():
        value = normalized(name, data)
        if files.setdefault(name, value) != value:
            raise ValueError('different shared physical input: ' + name)
    for name in ('HistoricalTables', 'HistoricalActivation', 'HistoricalCase'):
        files[name + '.lean'] = (HERE.parent/'historical-identity'/(name + '.lean.in')).read_bytes()
    fixture = HISTORY.select(files, 'HistoricalCase')
    check_plan.check_inventory({n: hashlib.sha256(b).hexdigest() for n, b in fixture.items()}, 29,
                               '3420164ff374138013a7f764f101cc6b8c1fbd9de811b2e299f6d62e6e374cb4')
    root = ROOTS[variant]
    for name in ('RecoveredQuestionInputs', 'RecoveredQuestionCase', root):
        files[name + '.lean'] = (HERE/(name + '.lean.in')).read_bytes()
    return HISTORY.select(files, root)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('binding-original', 'accessor-original', 'accessor-project', 'output', 'packages', 'lean-mcp'):
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--accessor-wrong', type=Path)
    parser.add_argument('--variant', choices=PROJECTS, required=True)
    parser.add_argument('--prepare-only', action='store_true')
    args = parser.parse_args()
    variant = args.variant
    if (variant == WRONG) != (args.accessor_wrong is not None):
        parser.error('--accessor-wrong is required exactly for the swapped constructor')
    binding = args.binding_original.resolve(strict=True)
    receipt = json.loads((binding/'result.json').read_bytes())
    if receipt.get('complete') is not True or receipt.get('variant') != 'original':
        raise ValueError('expected the completed normal first-binding case')
    os.umask(0o077)
    output = args.output.resolve()
    output.mkdir(mode=0o700)
    record = dict(complete=False, variant=variant, ning_acceptance=False)
    try:
        other = args.accessor_wrong.resolve(strict=True) if args.accessor_wrong else None
        provider, record['constructor'] = admitted(args.accessor_original.resolve(strict=True), other,
                                                   args.accessor_project.resolve(strict=True), variant, output)
        root = ROOTS[variant]
        project = output/'project'
        packages = args.packages.resolve(strict=True)
        files = compose(binding/'project', provider, variant)
        inputs = HISTORY.leaf.write_project(project, files, root, 'unload-recovered-question', packages,
                                             args.lean_mcp.resolve(strict=True))
        check_plan.binding.write_json(output/'inputs.json', dict(root=root, files=inputs))
        if not args.prepare_only:
            os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
            check_plan.binding.check(project, variant, inputs, output/'physical', root=root)
            record['complete'] = True
    finally:
        check_plan.binding.write_json(output/'result.json', record)


if __name__ == '__main__':
    main()
