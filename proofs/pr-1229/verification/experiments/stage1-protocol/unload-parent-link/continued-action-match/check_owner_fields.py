"""Check the selected action's ownership fields using the complete recovered Seal and caller receipts."""
import argparse
import json
import os
from pathlib import Path

from action_fields import compose, seal

ROOT = 'ActionOwnerFields'
SEAL = ('SealOwnerQuestion', 307, 'a15a04c0e1db0a4bad565b9337a6b59577f4236022a6d91214a3681b30030a3f')


def check(seals, caller, packages, mcp, out):
    out.mkdir(mode=0o700)
    receipt = dict(complete=False, commands=[], cases={}, ning_acceptance=False)
    try:
        os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
        captured, view = seal.current_caller.read(caller)
        files = seal.fields.getter.admitted(seals, 'original', SEAL)
        src = compose(files, captured, view)
        project = out / 'project'
        inputs = seal.history.leaf.write_project(project, src, ROOT, 'unload-action-owner', packages, mcp)
        seal.binding.write_json(out / 'inputs.json', dict(root=ROOT, files=inputs))
        actual = seal.binding.check(project, 'original', inputs, out / 'physical', root=ROOT)
        receipt['commands'] = json.loads((out / 'physical/checked.json').read_bytes())['commands']
        receipt['cases']['original'] = dict(actual, complete=True)
        receipt['complete'] = True
    finally:
        seal.binding.write_json(out / 'result.json', receipt)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('seals', 'caller', 'packages', 'lean-mcp', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    check(args.seals.resolve(strict=True), args.caller.resolve(strict=True), args.packages.resolve(strict=True),
          args.lean_mcp.resolve(strict=True), args.output.resolve())
