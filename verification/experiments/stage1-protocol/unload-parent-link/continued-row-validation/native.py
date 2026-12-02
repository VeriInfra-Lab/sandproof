"""Run one SQLite reader across the original validator, error propagating validator and restoration."""
import argparse
import json
import os
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from row_input import HERE, PRODUCTION_INPUTS, ROOT, VALIDATOR, WRONG, reader, variant_source
sys.path.insert(0, str(HERE.parents[1]))
from unload_audit_driver import load

replay = load(HERE.parent / 'continued-action-match/native.py')
MESSAGE = 'the recovered work caller must return CorruptStore for an invalid Full binding'


def inputs():
    return ((ROOT / VALIDATOR).read_bytes(), b'\n' + (HERE / 'probe.rs.in').read_bytes(),
            (ROOT / replay.prior.TESTS).read_bytes() + b'\n' + reader())


def check_output(text, case):
    if case == WRONG:
        markers = (MESSAGE, '\n    ' + replay.prior.READ + '\n', 'FAILED. 0 passed; 1 failed;')
        if not all(marker in text for marker in markers):
            raise ValueError('missing the actual parent binding-error assertion')
    else:
        replay.prior.check_output(text, 'original')


FIXTURE = replay.ReaderCase(VALIDATOR, WRONG, inputs, variant_source, check_output)


def production_inputs(project):
    return {str(p): replay.checksum((project / p).read_bytes()) for p in PRODUCTION_INPUTS}


def run(project, out):
    expected = production_inputs(ROOT)
    if production_inputs(project) != expected:
        raise ValueError('different native caller, key, accessor, validator or constructor')
    receipt = replay.run(project, out, FIXTURE)
    receipt['production_inputs'] = expected
    receipt['complete'] = production_inputs(project) == expected
    (out / 'result.json').write_text(json.dumps(receipt, indent=2) + '\n')
    read_logs(receipt, out)
    return receipt


def read_logs(receipt, folder):
    if receipt.get('production_inputs') != production_inputs(ROOT):
        raise ValueError('missing or changed production files in the native reader')
    replay.read_logs(receipt, folder, FIXTURE)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--archive-source', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    out = args.output.resolve()
    out.mkdir(mode=0o700)
    run(args.archive_source.resolve(strict=True), out)
