"""Check the recovered Pause plan used by the first matched record on the #1164 reader."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import sys

from work_input import HERE

sys.path.insert(0, str(HERE.parent/'continued-record-binding'))
import check as binding

BINDING_ROOT = 'RecordBindingCorrect'
BINDING_SHA = '3a3934b5ee48941dcc7c9752d08d259ed7e642c0000ef89cda0f86668c3ff4b7'
HISTORICAL_SHA = '7d941437bb7027cd688fd0aa71dbf373ea2d9714867eb77e82d04478b72e7234'
NAME = 'RecoveredRecordPlan'


def check_inventory(hashes, count, checksum):
    data = json.dumps(hashes, sort_keys=True, separators=(',', ':')).encode()
    if len(hashes) != count or hashlib.sha256(data).hexdigest() != checksum:
        raise ValueError('different physical source closure for the admitted provider')


def compose(project):
    inputs = binding.closure(project, [BINDING_ROOT + '.lean'], active_view='lakefile.toml')
    check_inventory(inputs, 239, BINDING_SHA)
    files = {name: binding.HISTORY.sources.checked(project/name, h) for name, h in inputs.items()}
    for name in ('HistoricalSpec.lean', 'HistoricalGuard.lean', 'HistoricalPlans.lean'):
        if name in files:
            raise ValueError('unexpected historical provider within the first binding root')
        files[name] = (HERE.parent/'historical-identity'/(name + '.in')).read_bytes()
    historical = binding.HISTORY.select(files, 'HistoricalPlans')
    check_inventory({n: hashlib.sha256(b).hexdigest() for n, b in historical.items()}, 34, HISTORICAL_SHA)
    files[NAME + '.lean'] = (HERE/(NAME + '.lean.in')).read_bytes()
    return binding.HISTORY.select(files, NAME)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('binding-original', 'output', 'packages', 'lean-mcp'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    parent = args.binding_original.resolve(strict=True)
    receipt = json.loads((parent/'result.json').read_bytes())
    if receipt.get('complete') is not True or receipt.get('variant') != 'original':
        raise ValueError('expected the completed normal first-binding case')
    os.umask(0o077)
    output = args.output.resolve()
    output.mkdir(mode=0o700)
    packages = args.packages.resolve(strict=True)
    os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
    files = compose(parent/'project')
    project = output/'project'
    inputs = binding.HISTORY.leaf.write_project(project, files, NAME, 'unload-record-plan', packages,
                                                 args.lean_mcp.resolve(strict=True))
    binding.write_json(output/'inputs.json', dict(root=NAME, files=inputs))
    binding.check(project, 'original', inputs, output/'physical', root=NAME)


if __name__ == '__main__':
    main()
