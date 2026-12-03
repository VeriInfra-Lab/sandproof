"""Check the original reader, real callback and its input row in one extraction."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess

from row_view import HERE, LIB, receipt_modules, row_modules
from check_gate import shared_work
from capture_row import ROOT, capture, read
from receipt_profile import CALLBACK, receipt_names
from check_row import common_files, leaf

PROOF = 'CursorOutcomes'
OBSERVATION = HERE.parents[1] / 'unload-continued-observation'


def declarations(path, prefix):
    pattern = r'(?ms)^def\s+([\w.]+)\b.*?(?=\n/--|\nend [\w.]+\s*\Z)'
    selected = [m for m in re.finditer(pattern, path.read_text()) if m[1].startswith(prefix)]
    result = {m[1]: m[0].rstrip() for m in selected}
    if len(result) != len(selected):
        raise ValueError('duplicate generated declaration under ' + prefix)
    return result


def compare(before, after, prefix, count):
    expected, actual = [declarations(path, 'controller.lifecycle_inbox.source_work.full.continuation.' + prefix)
                        for path in (before, after)]
    if len(expected) != count or actual != expected:
        raise ValueError('different generated ' + prefix + ' implementation or callbacks')


def proof_files(*, receipt):
    files = {}
    pkg = HERE.parent
    for source in [pkg / 'continued-row-validation/RowValidationSpec.lean.in',
                   pkg / 'continued-work-outcomes/WorkOutcomes.lean.in',
                   *(pkg / 'continued-outbox-gate' / (n + '.lean.in') for n in ('ReadyWorkGate', 'IssuedOutboxReads')),
                   *(HERE.parents[1] / 'original-source-rows' / (n + '.lean.in')
                     for n in ('OriginalRowsDriver', 'OriginalRowsInvariant')),
                   OBSERVATION / 'proof-inputs/ContinuedDriverAgreement.lean.in',
                   *(HERE / (n + '.lean.in') for n in ('ContinuedDriverActual', 'ReturnedRow', 'ReturnedCursorRow', PROOF))]:
        files[source.stem] = source.read_bytes()
    if receipt:
        files['CurrentReceipt.lean'] = (HERE / 'CurrentReceipt.lean.in').read_bytes()
    return files


def check_protocol(full):
    registered = ROOT / 'verification/aeneas/foundations/SandproofFoundations'
    joint = full / 'generated' / LIB
    methods = receipt_names() | {'PROTOCOL_VERSION', CALLBACK}
    before, now = [declarations(p / 'Funs.lean', 'sandproof_protocol.') for p in (registered, joint)]
    for short in methods:
        name = 'sandproof_protocol.' + short
        if before[name] != now[name]:
            raise ValueError('different historical receipt implementation: ' + name)
    for module, variants in ((registered, ['Sandbox', 'Vm', 'Workspace', 'NetworkSlot']),
                             (joint, ['Sandbox', 'Vm', 'Workspace', 'Snapshot', 'NetworkSlot'])):
        body, = re.findall(r'(?m)^inductive sandproof_protocol.ResourceKind where\n((?:^\|.*\n)+)', (module / 'Types.lean').read_text())
        if re.findall(r'^\| (\w+) : sandproof_protocol.ResourceKind$', body, re.M) != variants:
            raise ValueError('different protocol resource kinds')


def check(ready, tools, packages, mcp, output, *, receipt=False):
    if subprocess.check_output(['git', 'status', '--porcelain'], cwd=ROOT):
        raise ValueError('expected clean candidate')
    head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
    base, _, _ = read(ready, 'original', tools, ready=True)
    if base['source'] != head:
        raise ValueError('issued cursor belongs to another candidate')
    root = 'CurrentReceipt' if receipt else PROOF
    case = 'returned-validated-receipt' if receipt else 'returned-cursor-row'
    output.mkdir(mode=0o700)
    full = output / 'capture'
    capture(full, 'original', tools, ready=True, rows=True, receipt=receipt)
    both, _, _ = read(full, 'original', tools, ready=True, rows=True, receipt=receipt)
    if (both['source'], both['archive']) != (head, base['archive']):
        raise ValueError('different reader and scanner archives')
    shared_work(ready, full)
    generated = Path('generated') / LIB / 'Funs.lean'
    compare(ready / generated, full / generated, 'ready_records', 11)
    for prefix in ('continued_row', 'scan_continued_rows'):
        compare(OBSERVATION / 'extraction/Funs.lean', full / generated, prefix, 3)
    if receipt:
        check_protocol(full)
    files = {name: data for name, data in common_files().items()
             if receipt or name in ('SandboxModel/ProofAuditCommand.lean', 'SandproofFoundations/TypesExternal.lean')}
    make_modules = receipt_modules if receipt else row_modules
    files.update(make_modules(full, both['generated']))
    files.update(proof_files(receipt=receipt))
    project = output / 'project'
    expected = leaf.write_project(project, files, root, 'unload-returned-row', packages, mcp)
    os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
    actual = leaf.check(project, case, expected, output / 'physical', root=root)
    if read(ready, 'original', tools, ready=True)[0] != base or read(full, 'original', tools, ready=True, rows=True, receipt=receipt)[0] != both:
        raise ValueError('capture changed during physical checking')
    receipts = json.loads((output / 'physical/checked.json').read_bytes())
    leaf.write_json(output / 'result.json', dict(complete=True, source=head, archive=base['archive'],
                    reader_ir=base['ir'], row_ir=both['ir'], actual=actual,
                    commands=both['commands'] + receipts['commands'], ning_acceptance=False))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ('ready', 'tools', 'packages', 'lean-mcp', 'output'):
        parser.add_argument('--' + arg, type=Path, required=True)
    parser.add_argument('--receipt', action='store_true', help='also extract the real WorkReceipt contract')
    args = parser.parse_args()
    os.umask(0o077)
    check(*(v.resolve(strict=True) for v in (args.ready, args.tools, args.packages, args.lean_mcp)),
          args.output.resolve(), receipt=args.receipt)
