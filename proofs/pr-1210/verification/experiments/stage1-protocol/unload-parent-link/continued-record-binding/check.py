"""Check the real complete local-binding comparison at the first retained Unload record."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import sys

from binding_mutation import HERE, ROOT
from binding_capture import VARIANTS, extract_wrong, replay_original, selection

sys.path.insert(0, str(HERE.parent/'native-completion'))
from physical import check, closure, load, write_json

parent = load('binding_record_selection', HERE.parent/'continued-record-selection/check.py')
HISTORY = parent.history
BASE = '61395f24c38e6457e4cf578937391504a1d0941f'
INPUTS = '286529351d5663427455650a8155f829c4ea15f50969290f1ec2fb097f4b4d48'
ROOTS = {'original': 'RecordBindingCorrect', 'ignore-operation': 'RecordBindingWrong'}
COMPARATOR = rb'^def\s+controller\.internal_inbox\.model\.InternalLocalBinding\.Insts\.CoreCmpPartialEqInternalLocalBinding\.eq\n.*?(?=\n\n/--)'


def exact_comparator(data):
    bodies = re.findall(COMPARATOR, data, flags=re.MULTILINE | re.DOTALL)
    if len(bodies) != 1:
        raise ValueError('expected one complete local-binding PartialEq declaration')
    return bodies[0]


def check_comparator(original, provider):
    if exact_comparator(original) != exact_comparator(provider):
        raise ValueError('imported provider differs from the derived Rust binding comparator')


def check_provider(project):
    inventory = closure(project, ['HistoryRecordCorrect.lean'], active_view='lakefile.toml')
    encoded = json.dumps(inventory, sort_keys=True, separators=(',', ':')).encode()
    if len(inventory) != 237 or hashlib.sha256(encoded).hexdigest() != INPUTS:
        raise ValueError('different physical input closure for the original #1163 result')
    files = {n: HISTORY.sources.checked(project/n, checksum) for n, checksum in inventory.items()}
    base = HERE.parents[1]/'source-work-match/inventory.json'
    work = HISTORY.sources.frozen(base, BASE)
    for name, checksum in work['inputs'].items():
        HISTORY.sources.checked(ROOT/name, checksum)
    path = ROOT/'verification/aeneas/stage1-protocol/source-work-match/correct/SandproofSourceWorkMatch/Funs.lean'
    original = HISTORY.sources.checked(path, work['generated']['correct']['Funs.lean'])
    check_comparator(original, files['SandproofSourceRetentionProviders/Funs.lean'])
    return files


def compose(provider, raw, variant):
    files = dict(provider)
    funs = selection.LIB+'/Funs.lean'
    files[funs] = selection.install_caller(files[funs], raw)
    files.update({p.stem: p.read_bytes() for p in HERE.glob('*.lean.in')})
    result = HISTORY.select(files, ROOTS[variant])
    if variant == 'ignore-operation' and {'HistoryRecordCaller.lean', 'RecordBindingCorrect.lean'} & result.keys():
        raise ValueError('the operation-omission environment imports the normal caller proof')
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--variant', choices=VARIANTS, required=True)
    for name in ('selection', 'output', 'tools', 'packages', 'lean-mcp'):
        parser.add_argument('--'+name, type=Path, required=True)
    parser.add_argument('--prepare-only', action='store_true')
    args = parser.parse_args()
    os.umask(0o077)
    output = args.output.resolve()
    output.mkdir(mode=0o700)
    prior = args.selection.resolve(strict=True)
    tools = args.tools.resolve(strict=True)
    variant, name = args.variant, ROOTS[args.variant]
    record = dict(variant=variant, commands=[], complete=False, ning_acceptance=False)
    try:
        files = check_provider(prior/'project')
        raw = (replay_original(prior/'caller', output, tools, record) if variant == 'original'
               else extract_wrong(output/'caller', tools, record))
        project = output/'project'
        packages, mcp = args.packages.resolve(strict=True), args.lean_mcp.resolve(strict=True)
        inputs = HISTORY.leaf.write_project(project, compose(files, raw, variant), name,
                                             'unload-record-binding', packages, mcp)
        write_json(output/'inputs.json', dict(root=name, files=inputs))
        if not args.prepare_only:
            os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
            check(project, variant, inputs, output/'physical', root=name)
            record['complete'] = True
    finally:
        write_json(output/'result.json', record)


if __name__ == '__main__':
    main()
