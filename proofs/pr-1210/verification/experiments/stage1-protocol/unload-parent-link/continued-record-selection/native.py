"""Compile the original, skip-first, and restored real reader with the same SQLite test."""
import argparse
import json
import os
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
STAGE = HERE.parents[1]
sys.path.insert(0, str(STAGE))
from unload_audit_driver import command, digest, load

prepare = load(HERE/'preparation.py')

TEST = ('controller::lifecycle_inbox::source_work::tests::'
        'proof_continued_reader_visits_the_first_matching_source_work_record')


def run(project, output):
    """Use a private Git archive. Restore both Rust files even when a probe fails."""
    target = output/'target'
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), CARGO_NET_OFFLINE='true', CARGO_INCREMENTAL='0')
    src, tests = project/prepare.SOURCE, project/prepare.TESTS
    original, previous = src.read_bytes(), tests.read_bytes()
    fragment = (HERE/'native.rs.in').read_bytes()
    if (project/'.git').exists() or original != (prepare.ROOT/prepare.SOURCE).read_bytes() or fragment in previous:
        raise ValueError('expected an unmodified private archive of the current reader')
    probe = previous + b'\n' + fragment
    record = dict(test=TEST, probe=digest(HERE/'native.rs.in'), commands=[], variants={}, complete=False)
    try:
        tests.write_bytes(probe)
        for variant in (*prepare.VARIANTS, 'restored'):
            folder = output/variant
            folder.mkdir()
            rust = prepare.restore(src.read_bytes(), original) if variant == 'restored' else prepare.selected(original, variant)
            src.write_bytes(rust)
            raw = command(record, env, project, folder, 'compile', [
                'cargo', 'test', '--locked', '--offline', '-p', 'sandproof-controller-service',
                '--lib', '--no-run', '--message-format=json'])
            builds = [json.loads(line) for line in raw.splitlines() if line.startswith('{')]
            test, = [r for r in builds if r.get('reason') == 'compiler-artifact' and r['profile']['test']
                     and r['target']['name'] == 'sandproof_controller_service'
                     and r['target']['src_path'] == str(project/'controller-service/src/lib.rs') and r['executable']]
            binary = Path(test['executable']).resolve(strict=True)
            if test['fresh'] or not binary.is_relative_to(target):
                raise ValueError('expected a freshly compiled private test executable')
            before = digest(binary)
            code = 101 if variant == 'skip-first' else 0
            log = command(record, env, project, folder, 'native',
                          [binary, TEST, '--exact', '--test-threads=1', '--nocapture'], expected=code)
            expected = (('the continued reader must visit the first source-work record', 'left: ("CorruptStore", None)',
                         '\n    ' + TEST + '\n', 'FAILED. 0 passed; 1 failed;') if code else
                        ('test ' + TEST + ' ... ok', 'test result: ok. 1 passed; 0 failed;'))
            if not all(text in log for text in expected):
                raise ValueError('the required source-work assertion did not execute')
            if src.read_bytes() != rust or tests.read_bytes() != probe or digest(binary) != before:
                raise ValueError('native inputs changed during the probe')
            record['variants'][variant] = dict(rust=digest(src), binary=before, exit_code=code)
        record['complete'] = True
    finally:
        src.write_bytes(original)
        tests.write_bytes(previous)
        (output/'result.json').write_text(json.dumps(record, indent=2) + '\n')
    return record


def validate(record, formal):
    rows = record['variants']
    if (record.get('complete') is not True or record.get('test') != TEST
            or record.get('probe') != digest(HERE/'native.rs.in')
            or set(formal) != set(prepare.VARIANTS) or formal['original'] == formal['skip-first']
            or set(rows) != {*prepare.VARIANTS, 'restored'}):
        raise ValueError('incomplete paired native and formal caller variants')
    for variant, code in [('original', 0), ('skip-first', 101), ('restored', 0)]:
        expected = formal['original' if variant == 'restored' else variant]
        if rows[variant].get('rust') != expected or rows[variant].get('exit_code') != code:
            raise ValueError('native and formal inputs disagree: ' + variant)
        if len(bytes.fromhex(rows[variant]['binary'])) != 32:
            raise ValueError('missing test executable digest')
    if rows['original']['binary'] == rows['skip-first']['binary']:
        raise ValueError('the two native executables are identical')


if __name__ == '__main__':
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('--archive-source', type=Path, required=True)
    cli.add_argument('--output', type=Path, required=True)
    args = cli.parse_args()
    out = args.output.resolve()
    out.mkdir(mode=0o700)
    run(args.archive_source.resolve(strict=True), out)
