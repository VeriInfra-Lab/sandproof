"""Replay a successfully validated recovered question on all three real SQLite builds."""
import argparse
import json
import os
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1]))
from unload_audit_driver import load

rows = load(HERE.parent / 'continued-row-validation/native.py')
replay = rows.replay
work = load(HERE.parent / 'continued-work-question/work_input.py')
WRONG = 'local-key'
MESSAGE = 'the validated question must use the recovered capture operation'


def select(source, variant):
    changed = work.local_key(source)
    if variant not in ('original', WRONG, 'restored'):
        raise ValueError('unknown recovered question variant')
    return changed if variant == WRONG else source


def inputs():
    template = (HERE.parent / 'continued-work-question/native.rs.in').read_bytes()
    selected = b'    let row = &selected.records[0];\n'
    if template.count(selected) != 1:
        raise ValueError('expected the original recovered row in the SQLite reader')
    reader = template.replace(selected, selected + b'    row.proof_validated_question(&world);\n')
    return ((work.ROOT / work.SOURCE).read_bytes(), b'\n' + (HERE / 'probe.rs.in').read_bytes(),
            (work.ROOT / work.TESTS).read_bytes() + b'\n' + reader)


def check_output(text, variant):
    if variant != WRONG:
        replay.prior.check_output(text, 'original')
    elif not all(x in text for x in (MESSAGE, '\n    ' + replay.prior.READ + '\n', 'FAILED. 0 passed; 1 failed;')):
        raise ValueError('expected actual successful construction followed by the recovered operation assertion')


FIXTURE = replay.ReaderCase(work.SOURCE, WRONG, inputs, select, check_output)


def read_logs(receipt, folder):
    if receipt.get('production_inputs') != rows.production_inputs(work.ROOT):
        raise ValueError('native validator and caller inputs differ')
    replay.read_logs(receipt, folder, FIXTURE)


def run(project, out):
    expected = rows.production_inputs(work.ROOT)
    if rows.production_inputs(project) != expected:
        raise ValueError('different production sources in native archive')
    receipt = replay.run(project, out, FIXTURE)
    receipt['production_inputs'] = expected
    receipt['complete'] = rows.production_inputs(project) == expected
    (out / 'result.json').write_text(json.dumps(receipt, indent=2) + '\n')
    read_logs(receipt, out)
    return receipt


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('archive-source', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    out = args.output.resolve()
    out.mkdir(mode=0o700)
    run(args.archive_source.resolve(strict=True), out)
