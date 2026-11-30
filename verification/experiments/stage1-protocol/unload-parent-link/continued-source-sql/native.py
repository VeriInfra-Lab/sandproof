"""Check continued source-metadata errors against the parent's actual reopened SQLite journal."""
import hashlib
import json
import os
from pathlib import Path
import re

from unload_audit_driver import command, digest, load

HERE = Path(__file__).resolve().parent
prepare = load(HERE/'preparation.py')
TEST = ('controller::lifecycle_inbox::source_work::tests::'
        'proof_recovered_pause_preserves_missing_metadata_error')
FAILURE = 'continued reader and parent must preserve QueryReturnedNoRows before rejecting the source count'
VARIANTS = ('original', 'early-count-guard', 'restored')


def run(project, output, result):
    output.mkdir(mode=0o700)
    target = (output.parent/'target').resolve()
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), CARGO_NET_OFFLINE='true', CARGO_INCREMENTAL='0')
    src, tests = project/prepare.SOURCE, project/prepare.TESTS
    original, previous = src.read_bytes(), tests.read_bytes()
    fragment = (project/HERE.relative_to(prepare.ROOT)/'native.rs.in').read_bytes()
    if fragment in previous:
        raise ValueError('missing-metadata probe is already installed')
    probe = previous + b'\n' + fragment
    rows = {}
    try:
        tests.write_bytes(probe)
        for variant in VARIANTS:
            logs = output/variant
            logs.mkdir()
            rust = (prepare.restore(src.read_bytes(), original) if variant == 'restored'
                    else prepare.selected(original, variant))
            src.write_bytes(rust)
            raw = command(result, env, project, logs, 'compile', ['cargo', 'test', '--locked', '--offline', '-p',
                'sandproof-controller-service', '--features', 'rusqlite/hooks', '--lib', '--no-run', '--message-format=json'])
            artifacts = [json.loads(line) for line in raw.splitlines() if line.startswith('{')]
            binary, = [item for item in artifacts if item.get('reason') == 'compiler-artifact'
                       and item['target']['name'] == 'sandproof_controller_service' and item['profile']['test']
                       and item['target']['src_path'] == str(project/'controller-service/src/lib.rs') and item['executable']]
            executable = Path(binary['executable']).resolve(strict=True)
            if binary['fresh'] is not False or not executable.is_relative_to(target):
                raise ValueError('expected the newly compiled metadata probe')
            before = digest(executable)
            code = 101 if variant == 'early-count-guard' else 0
            log = command(result, env, project, logs, 'test', [executable, TEST, '--exact', '--test-threads=1',
                          '--nocapture'], expected=code)
            if code == 101:
                if (FAILURE not in log or 'left: ("CorruptStore", "CorruptStore")' not in log or '\n    ' + TEST + '\n' not in log
                        or 'FAILED. 0 passed; 1 failed;' not in log):
                    raise ValueError('wrong Rust did not return CorruptStore in both calls')
            elif 'test ' + TEST + ' ... ok' not in log or 'test result: ok. 1 passed; 0 failed;' not in log:
                raise ValueError('missing successful missing-metadata probe')
            if src.read_bytes() != rust or tests.read_bytes() != probe or digest(executable) != before:
                raise ValueError('source metadata inputs changed during the test')
            rows[variant] = dict(source_sha256=digest(src), executable_sha256=before, exit_code=code)
    finally:
        src.write_bytes(original)
        tests.write_bytes(previous)
    return dict(test=TEST, probe_sha256=hashlib.sha256(fragment).hexdigest(), variants=rows)


def validate(receipt, formal):
    rows = receipt['variants']
    if (receipt.get('test') != TEST or receipt.get('probe_sha256') != digest(HERE/'native.rs.in')
            or set(rows) != set(VARIANTS) or set(formal) != {'original', 'early-count-guard'}
            or formal['original'] == formal['early-count-guard']):
        raise ValueError('missing paired Rust metadata probe')
    for variant in VARIANTS:
        row = rows[variant]
        source = formal['original' if variant == 'restored' else variant]
        if (row['source_sha256'] != source or row['exit_code'] != (101 if variant == 'early-count-guard' else 0)
                or not re.fullmatch('[0-9a-f]{64}', row['executable_sha256'])):
            raise ValueError('native and formal historical readers differ: ' + variant)
