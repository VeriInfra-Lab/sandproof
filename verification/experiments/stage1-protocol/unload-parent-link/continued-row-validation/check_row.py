"""Check both extracted validators and parents using one decoded-row contract."""
import argparse
import json
import os
from pathlib import Path
import sys

from capture_row import HERE, VARIANTS, read
from joint_view import common_files, modules
from row_input import WRONG
sys.path.insert(0, str(HERE.parent / 'native-completion'))
import check as leaf
from unload_audit_driver import load

native = load(HERE / 'native.py')
ROOTS = {'original': 'RowValidationProof', WRONG: 'RowValidationWrong'}


def project_sources(folder, variant, tools, compiled):
    receipt, _, _ = read(folder, variant, tools)
    if compiled['cases'][variant]['rust'] != receipt['rust_sha256']:
        raise ValueError('compiled reader and extracted validator have different production inputs')
    root = ROOTS[variant]
    sources = common_files() | modules(folder, receipt['generated'])
    for name in ('RowValidationSpec', root):
        sources[name + '.lean'] = (HERE / (name + '.lean.in')).read_bytes()
    if read(folder, variant, tools)[0] != receipt:
        raise ValueError('joint Rust or Lean sources changed while building the project')
    return sources, (receipt['source'], receipt['archive'])


def check_pair(controls, original, wrong, tools, packages, mcp, out):
    out.mkdir(mode=0o700)
    result = dict(complete=False, commands=[], cases={})
    try:
        os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
        compiled = json.loads((controls / 'result.json').read_bytes())
        native.read_logs(compiled, controls)
        source_pair = None
        for variant, capture in zip(VARIANTS, (original, wrong), strict=True):
            sources, revision = project_sources(capture, variant, tools, compiled)
            if source_pair is not None and revision != source_pair:
                raise ValueError('expected two variants of one exact source archive')
            source_pair = revision
            root = ROOTS[variant]
            folder = out / variant
            folder.mkdir()
            project = folder / 'project'
            files = leaf.write_project(project, sources, root, 'unload-row-validation', packages, mcp)
            leaf.write_json(folder / 'inputs.json', dict(root=root, files=files))
            physical = folder / 'physical'
            actual = leaf.check(project, variant, files, physical, root=root)
            checked = json.loads((physical / 'checked.json').read_bytes())
            result['commands'].extend(checked['commands'])
            result['cases'][variant] = dict(actual, complete=True)
        native.read_logs(compiled, controls)
        result['complete'] = True
    finally:
        leaf.write_json(out / 'result.json', result)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('native', 'original', 'wrong', 'tools', 'packages', 'lean-mcp', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    check_pair(args.native.resolve(strict=True), args.original.resolve(strict=True), args.wrong.resolve(strict=True),
               args.tools.resolve(strict=True), args.packages.resolve(strict=True), args.lean_mcp.resolve(strict=True),
               args.output.resolve())
