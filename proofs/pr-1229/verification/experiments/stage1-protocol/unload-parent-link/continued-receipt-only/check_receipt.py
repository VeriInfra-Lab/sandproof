"""Check both recovered-work parents with the same typed providers and native controls."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'continued-saved-order'))
import check_order as order
from control_input import RECEIPT
from native_values import fixture, module
from joint_view import OPTION_EQ, external_signatures

row, leaf = order.row, order.leaf
ROOT = 'ReceiptVmWitness'
VM_EQ = 'sandbox_controller_core.ids.VmId.Insts.CoreCmpPartialEqVmId.eq'
EXTERNAL = row.LIB + '/FunsExternal_Template.lean'


def retained_prefix(prefix):
    # The removed guard was the only use of both dictionaries. Remove exactly
    # their generator-delimited declarations before comparing all remaining bytes.
    chunks = prefix.split(b'/-- ')
    keep = []
    removed = []
    names = [name.removesuffix('.eq') for name in (OPTION_EQ, VM_EQ)]
    for chunk in chunks:
        matches = [n for n in names if ('\nimpl_def ' + n + ' ').encode() in chunk]
        if matches:
            if len(matches) != 1 or not chunk.startswith(b'Trait implementation: [') or chunk.count(b'\nimpl_def ') != 1:
                raise ValueError('unexpected guard dictionary declaration')
            removed.extend(matches)
        else:
            keep.append(chunk)
    if sorted(removed) != sorted(names):
        raise ValueError('expected exactly the Option and VM equality dictionaries')
    return b'/-- '.join(keep)


def wrong_parent(original, wrong):
    return order.project_parent(original, wrong, 'ReceiptOnly', retained_prefix)


def carriers():
    # These eight complete declarations are the source-origin representation used
    # by #1167. Importing that entire separate crate would also register unrelated
    # global discriminants for Command a second time.
    generated = row.ROOT / 'verification/aeneas/stage1-protocol/source-origin/correct/SandproofSourceOrigin/Types.lean'
    names = {'ids::' + n for n in ('VmId', 'ManifestDigest', 'SnapshotId', 'FsId')}
    names.add('model::SnapshotManifestRef')
    names.update('capture::continuation::' + n for n in ('CaptureSealEnd', 'CaptureWorkEnd', 'CaptureWorkEndReceipt'))
    wanted = {('sandbox_controller_core::' + n + ']').encode() for n in names}
    declarations = []
    for block in generated.read_bytes().split(b'/-- [')[1:]:
        name = block.split(b'\n', 1)[0]
        if name in wanted:
            wanted.remove(name)
            declarations.append(b'/-- [' + block)
    if wanted or len(declarations) != len(names):
        raise ValueError('missing source-origin receipt or native identity declaration')
    return (b'import Aeneas\nopen Aeneas Aeneas.Std\nnamespace SandproofSourceOriginRust\n' +
            b''.join(declarations) + b'end SandproofSourceOriginRust\n')


def inputs(original, generated, projected, database):
    files = order.common_files() | order.modules(original, generated)
    files['RowValidationSpec.lean'] = (row.HERE / 'RowValidationSpec.lean.in').read_bytes()
    files['WorkOutcomes.lean'] = (HERE.parent / 'continued-work-outcomes/WorkOutcomes.lean.in').read_bytes()
    files['ReceiptVmCarriers.lean'] = carriers()
    files['ReceiptVmInput.lean'] = module(fixture(database))
    files['ReceiptOnlyActual.lean'] = projected
    for name in ('ReceiptVmProof', ROOT):
        files[name + '.lean'] = (HERE / (name + '.lean.in')).read_bytes()
    return files


def check(original, controls, tools, packages, mcp, out):
    out.mkdir(mode=0o700)
    compiled = json.loads((controls / 'result.json').read_bytes())
    order.native.read_logs(compiled, controls)
    correct, ir, _ = row.read(original, 'original', tools)
    if correct['source'] != subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=row.ROOT, text=True).strip():
        raise ValueError('original joint capture must match the candidate commit')
    wrong = out / RECEIPT
    actual = order.capture(original, correct, ir, compiled, tools, wrong, variant=RECEIPT,
                           component=HERE, project_parent=wrong_parent, changed_interfaces=(EXTERNAL,))
    normal, reduced = (external_signatures((folder / 'generated' / EXTERNAL).read_bytes())
                       for folder in (original, wrong))
    if normal.keys() - reduced.keys() != {OPTION_EQ, VM_EQ} or normal != reduced | {n: normal[n] for n in (OPTION_EQ, VM_EQ)}:
        raise ValueError('unexpected change in the generated external functions')
    project = out / 'project'
    database = controls / 'saved-vm/journal'
    files = inputs(original, correct['generated'], actual, database)
    expected = leaf.write_project(project, files, ROOT, 'unload-receipt-only', packages, mcp)
    os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
    checked = leaf.check(project, RECEIPT, expected, out / 'physical', root=ROOT)
    if row.read(original, 'original', tools)[0] != correct:
        raise ValueError('original joint capture changed')
    order.native.read_logs(compiled, controls)
    commands = [cmd for path in (wrong / 'result.json', out / 'physical/checked.json')
                for cmd in json.loads(path.read_bytes())['commands']]
    leaf.write_json(out / 'result.json', dict(complete=True, source=correct['source'], archive=correct['archive'],
                                              cases={RECEIPT: dict(checked, complete=True)},
                                              native_fixture=order.selection.digest(database),
                                              commands=commands))


if __name__ == '__main__':
    cli = argparse.ArgumentParser(description=__doc__)
    for flag in ('original', 'native', 'tools', 'packages', 'lean-mcp', 'output'):
        cli.add_argument('--' + flag, type=Path, required=True)
    args = cli.parse_args()
    os.umask(0o077)
    check(*(p.resolve(strict=True) for p in (args.original, args.native, args.tools, args.packages, args.lean_mcp)),
          args.output.resolve())
