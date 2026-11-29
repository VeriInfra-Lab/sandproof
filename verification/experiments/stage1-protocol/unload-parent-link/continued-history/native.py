"""Run the Pending Create SQL probe inside the parent suite's private Rust archive."""
import hashlib
import json
import os
from pathlib import Path
import re

from unload_audit_driver import command, digest, load

HERE = Path(__file__).resolve().parent
STAGE = HERE.parents[1]
ROOT = STAGE.parents[2]
READINESS = load(STAGE/'native-readiness/prepare.py')
TEST = ('controller::lifecycle_inbox::readiness::tests::'
        'proof_pending_create_reads_no_continuation_sql_and_stays_incomplete')
FAILURE = 'Pending Create must reach the continuation check'
VARIANTS = ('correct', 'ignore-status', 'restored')


def fixture(project):
    return b'\n'.join([(project/READINESS.TEST_ROOT).read_bytes(),
        (project/READINESS.HERE/'native_common.rs.in').read_bytes(),
        (project/HERE.relative_to(ROOT)/'native-test.rs.in').read_bytes()])


def run(project, output, result):
    output.mkdir(mode=0o700)
    target = (output.parent/'target').resolve()
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), CARGO_NET_OFFLINE='true', CARGO_INCREMENTAL='0')
    business = project/READINESS.SOURCE
    tests = project/READINESS.TEST_ROOT
    original, previous = business.read_bytes(), tests.read_bytes()
    probe = fixture(project)
    rows = {}
    try:
        for variant in VARIANTS:
            logs = output/variant
            logs.mkdir()
            business.write_bytes(original)
            tests.write_bytes(previous)
            _, prepared = READINESS.prepare(project, variant)
            tests.write_bytes(probe)
            raw = command(result, env, project, logs, 'compile', ['cargo', 'test', '--locked', '--offline',
                '-p', 'sandproof-controller-service', '--features', 'rusqlite/hooks', '--lib', '--no-run',
                '--message-format=json'])
            artifacts = [json.loads(line) for line in raw.splitlines() if line.startswith('{')]
            binary, = [item for item in artifacts if item.get('reason') == 'compiler-artifact'
                and item['target']['name'] == 'sandproof_controller_service' and item['profile']['test']
                and item['target']['src_path'] == str(project/'controller-service/src/lib.rs') and item['executable']]
            executable = Path(binary['executable']).resolve(strict=True)
            if binary['fresh'] is not False or not executable.is_relative_to(target):
                raise ValueError('expected a freshly compiled Pending probe: ' + variant)
            before = digest(executable)
            wrong = variant == 'ignore-status'
            code = 101 if wrong else 0
            log = command(result, env, project, logs, 'test', [executable, TEST, '--exact', '--test-threads=1',
                '--nocapture'], expected=code)
            if wrong:
                if FAILURE not in log or '\n    ' + TEST + '\n' not in log or 'FAILED. 0 passed; 1 failed;' not in log:
                    raise ValueError('wrong Rust did not reach the Pending assertion')
            elif 'test ' + TEST + ' ... ok' not in log or 'test result: ok. 1 passed; 0 failed;' not in log:
                raise ValueError('missing Pending native probe: ' + variant)
            if digest(business) != prepared['prepared_source_sha256'] or tests.read_bytes() != probe or before != digest(executable):
                raise ValueError('Pending native probe changed during execution')
            rows[variant] = dict(source_sha256=digest(business), executable_sha256=before, exit_code=code)
    finally:
        business.write_bytes(original)
        tests.write_bytes(previous)
    return dict(test=TEST, fixture_sha256=hashlib.sha256(probe).hexdigest(), variants=rows)


def validate(receipt, formal):
    rows = receipt['variants']
    if (receipt.get('test') != TEST or receipt.get('fixture_sha256') != hashlib.sha256(fixture(ROOT)).hexdigest()
            or set(rows) != set(VARIANTS) or set(formal) != {'correct', 'ignore-status'}):
        raise ValueError('missing Pending native fixture or variant')
    for variant in VARIANTS:
        reference = formal['correct' if variant == 'restored' else variant]
        row = rows[variant]
        if (row['source_sha256'] != reference or row['exit_code'] != (101 if variant == 'ignore-status' else 0)
                or not re.fullmatch('[0-9a-f]{64}', row['executable_sha256'])):
            raise ValueError('Pending native evidence differs from formal input: ' + variant)
    if formal['correct'] == formal['ignore-status']:
        raise ValueError('unchanged ignore-status Rust variant')
