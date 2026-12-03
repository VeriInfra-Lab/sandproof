"""Re-extract the ready reader and recovered work together and check the outbox gate."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

from reader_view import HERE, LIB, ready_modules

sys.path.insert(0, str(HERE.parent / 'continued-row-validation'))
from capture_row import ROOT, capture, read
from check_row import common_files, leaf
from unload_audit_driver import load

GUARD = load(HERE.parent / 'continued-work-receipt/native.py')
PROOF = 'IssuedOutboxReads'
WORK = 'controller.lifecycle_inbox.source_work.'
DECLARATIONS = [WORK + name for name in ('full.key', 'SourceWork.request', 'full.validate.full_binding',
                                        'full.validate.validate_record', 'full.continuation.work')]
DECLARATIONS.append('capture.continuation.OriginalContinueWorkRequest.from_ended_source')


def shared_work(normal, joint):
    def declaration(text, name):
        pattern = r'(?ms)^def ' + re.escape(name) + r'\b.*?(?=\n/--|\nend ' + LIB + r'\s*\Z)'
        result, = re.findall(pattern, text)
        return result.rstrip()
    a, b = [(folder / 'generated' / LIB / 'Funs.lean').read_text() for folder in (normal, joint)]
    if any(declaration(a, n) != declaration(b, n) for n in DECLARATIONS):
        raise ValueError('combined reader has a different generated work, validator, key, accessor or constructor')


def check(original, native, tools, packages, mcp, output):
    if subprocess.check_output(['git', 'status', '--porcelain'], cwd=ROOT):
        raise ValueError('expected a clean proof checkout')
    head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
    row, _, _ = read(original, 'original', tools)
    if row['source'] != head:
        raise ValueError('original work belongs to another candidate')
    tests = json.loads((native / 'result.json').read_bytes())
    end = (ROOT / GUARD.END).read_bytes()
    hashes = {'original': hashlib.sha256(end).hexdigest(), GUARD.MUTANT: hashlib.sha256(GUARD.wrong_end(end)).hexdigest()}
    GUARD.read_logs(tests, native, hashes)
    output.mkdir(mode=0o700)
    joint = output / 'capture'
    capture(joint, 'original', tools, ready=True)
    both, _, _ = read(joint, 'original', tools, ready=True)
    if (both['source'], both['archive']) != (head, row['archive']):
        raise ValueError('reader, work and validator must come from the same archive')
    shared_work(original, joint)
    files = common_files() | ready_modules(joint, both['generated'])
    original_rows = HERE.parents[1] / 'original-source-rows'
    for template in (original_rows / 'OriginalRowsDriver.lean.in', original_rows / 'OriginalRowsInvariant.lean.in',
                     HERE / 'ReadyWorkGate.lean.in', HERE.parent / 'continued-row-validation/RowValidationSpec.lean.in',
                     HERE.parent / 'continued-work-outcomes/WorkOutcomes.lean.in', HERE / (PROOF + '.lean.in')):
        files[template.stem] = template.read_bytes()
    project = output / 'project'
    expected = leaf.write_project(project, files, PROOF, 'unload-ready-work-gate', packages, mcp)
    os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
    actual = leaf.check(project, 'ready-work-outbox', expected, output / 'physical', root=PROOF)
    if read(joint, 'original', tools, ready=True)[0] != both or read(original, 'original', tools)[0] != row:
        raise ValueError('capture changed during formal checking')
    GUARD.read_logs(tests, native, hashes)
    result = json.loads((output / 'physical/checked.json').read_bytes())
    leaf.write_json(output / 'result.json', dict(complete=True, source=head, archive=row['archive'],
                    original_ir=row['ir'], joint_ir=both['ir'], actual=actual,
                    commands=both['commands'] + result['commands'], ning_acceptance=False))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('original', 'native', 'tools', 'packages', 'lean-mcp', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    check(*(v.resolve(strict=True) for v in (args.original, args.native, args.tools, args.packages, args.lean_mcp)),
          args.output.resolve())
