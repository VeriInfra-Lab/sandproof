"""Check both extracted action predicates against the same row, World and ownership contract."""
import argparse
import json
import os
from pathlib import Path

from action_input import HERE, WRONG
from action_view import declarations
from capture_action import VARIANTS
from check_owner_fields import SEAL, compose, seal

native = seal.binding.load('selected_action_native', HERE / 'native.py')
ROOTS = {'original': 'MatchedActionProof', WRONG: 'MatchedActionWrong'}


def project_sources(provider, capture, variant, tools, compiled):
    record = json.loads((capture / 'result.json').read_bytes())
    if compiled['cases'][variant]['rust'] != record['rust_sha256']:
        raise ValueError('the compiled and extracted action sources differ: ' + variant)
    root = ROOTS[variant]
    added = {name + '.lean': (HERE / (name + '.lean.in')).read_bytes() for name in ('MatchedActionSpec', root)}
    added['MatchedActionView.lean'] = declarations(capture, variant, tools, provider)
    if added.keys() & provider.keys():
        raise ValueError('action matcher would shadow an existing proof')
    if record != json.loads((capture / 'result.json').read_bytes()):
        raise ValueError('action compiler receipt changed during assembly')
    return seal.history.select(provider | added, root)


def check(seals, caller, controls, original, wrong, tools, packages, mcp, out):
    out.mkdir(mode=0o700)
    result = dict(complete=False, commands=[], cases={})
    try:
        os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
        compiled = json.loads((controls / 'result.json').read_bytes())
        native.read_logs(compiled, controls)
        captured, view = seal.current_caller.read(caller)
        accepted = seal.fields.getter.admitted(seals, 'original', SEAL)
        provider = compose(accepted, captured, view)
        for variant, capture in zip(VARIANTS, (original, wrong), strict=True):
            src = project_sources(provider, capture, variant, tools, compiled)
            root = ROOTS[variant]
            folder = out / variant
            folder.mkdir()
            project = folder / 'project'
            inputs = seal.history.leaf.write_project(project, src, root, 'unload-matched-action', packages, mcp)
            seal.binding.write_json(folder / 'inputs.json', dict(root=root, files=inputs))
            actual = seal.binding.check(project, variant, inputs, folder / 'physical', root=root)
            result['commands'].extend(json.loads((folder / 'physical/checked.json').read_bytes())['commands'])
            result['cases'][variant] = dict(actual, complete=True)
        result['complete'] = True
    finally:
        seal.binding.write_json(out / 'result.json', result)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('seals', 'caller', 'native', 'original', 'wrong', 'tools', 'packages', 'lean-mcp', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    check(args.seals.resolve(strict=True), args.caller.resolve(strict=True), args.native.resolve(strict=True),
          args.original.resolve(strict=True), args.wrong.resolve(strict=True), args.tools.resolve(strict=True),
          args.packages.resolve(strict=True), args.lean_mcp.resolve(strict=True), args.output.resolve())
