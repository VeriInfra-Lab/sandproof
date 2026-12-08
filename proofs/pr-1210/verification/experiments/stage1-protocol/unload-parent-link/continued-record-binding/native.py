"""Run the reopened-journal local-operation probe in three independently compiled variants."""
import argparse
import json
import os
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1]))
from unload_audit_driver import command, digest, load

mutation = load(HERE/'binding_mutation.py')
TEST = 'controller::lifecycle_inbox::source_work::tests::proof_local_operation_mismatch_precedes_the_outbox_query'
VARIANTS = ('original', 'ignore-operation', 'restored')
COMPILE = ['cargo', 'test', '--locked', '--offline', '-p', 'sandproof-controller-service',
           '--lib', '--no-run', '--message-format=json']
ASSERTION = [TEST, '--exact', '--test-threads=1', '--nocapture']


def compiled_path(log, project):
    rows = [json.loads(line) for line in log.splitlines() if line.startswith('{')]
    binary, = [r for r in rows if r.get('reason') == 'compiler-artifact'
               and r['target']['name'] == 'sandproof_controller_service' and r['profile']['test']
               and r['target']['src_path'] == str(project/'controller-service/src/lib.rs') and r['executable']]
    if binary['fresh'] is not False:
        raise ValueError('expected the freshly compiled controller test executable')
    return Path(binary['executable'])


def check_assertion(log, label):
    if label == 'ignore-operation':
        expected = ('the local operation mismatch must precede the outbox query', 'left: "Sql"',
                    'right: "CorruptStore"', '\n    ' + TEST + '\n', 'FAILED. 0 passed; 1 failed;')
    else:
        expected = ('test ' + TEST + ' ... ok', 'test result: ok. 1 passed; 0 failed;')
    if not all(marker in log for marker in expected):
        raise ValueError('missing the expected local-binding assertion in ' + label)


def run(project, output):
    source, tests = project/mutation.SOURCE, project/mutation.TESTS
    original, previous = source.read_bytes(), tests.read_bytes()
    fragment = (HERE/'native.rs.in').read_bytes()
    if ((project/'.git').exists() or original != (mutation.ROOT/mutation.SOURCE).read_bytes() or
            previous != (mutation.ROOT/mutation.TESTS).read_bytes() or fragment in previous):
        raise ValueError('expected the unmodified caller in a private source archive')
    wrong = mutation.ignore_operation(original)
    probe = previous + b'\n' + fragment
    target = output/'target'
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), CARGO_NET_OFFLINE='true', CARGO_INCREMENTAL='0')
    result = dict(test=TEST, fragment=digest(HERE/'native.rs.in'), commands=[], variants={}, complete=False)
    try:
        tests.write_bytes(probe)
        for label in VARIANTS:
            if label == 'restored' and source.read_bytes() != wrong:
                raise ValueError('restoration did not start with the tested ignore-operation caller')
            data = wrong if label == 'ignore-operation' else original
            source.write_bytes(data)
            folder = output/label
            folder.mkdir()
            log = command(result, env, project, folder, 'compile', COMPILE)
            binary = compiled_path(log, project).resolve(strict=True)
            if not binary.is_relative_to(target):
                raise ValueError('test executable is outside the private target')
            checksum = digest(binary)
            code = 101 if label == 'ignore-operation' else 0
            log = command(result, env, project, folder, 'test', [binary, *ASSERTION], expected=code)
            check_assertion(log, label)
            if source.read_bytes() != data or tests.read_bytes() != probe or digest(binary) != checksum:
                raise ValueError('local-binding inputs changed during ' + label)
            result['variants'][label] = dict(rust=digest(source), binary=checksum, exit_code=code)
        read_logs(result, lambda name: output/name)
        result['complete'] = True
    finally:
        source.write_bytes(original)
        tests.write_bytes(previous)
        (output/'result.json').write_text(json.dumps(result, indent=2) + '\n')
    return result


def validate(result, formal):
    rows = result['variants']
    if (result.get('complete') is not True or result.get('test') != TEST
            or result.get('fragment') != digest(HERE/'native.rs.in') or set(rows) != set(VARIANTS)
            or set(formal) != {'original', 'ignore-operation'} or formal['original'] == formal['ignore-operation']):
        raise ValueError('incomplete local-binding native/formal pair')
    for label in VARIANTS:
        expected = formal['original' if label == 'restored' else label]
        if (rows[label]['rust'] != expected or rows[label]['exit_code'] != (101 if label == 'ignore-operation' else 0)
                or len(bytes.fromhex(rows[label]['binary'])) != 32):
            raise ValueError('incorrect native/formal source or test outcome in ' + label)
    if rows['original']['binary'] == rows['ignore-operation']['binary']:
        raise ValueError('the tested local-binding executables are identical')


def read_logs(record, original_file):
    """Recheck the six sealed ning logs without resolving its paths on the proof host."""
    calls = record['commands']
    if len(calls) != 2 * len(VARIANTS):
        raise ValueError('missing a local-binding compile or test log')
    for i, label in enumerate(VARIANTS):
        compile_call, test_call = calls[2*i:2*i+2]
        outputs = []
        for name, call in [('compile', compile_call), ('test', test_call)]:
            path = original_file(label + '/' + name + '.log')
            if digest(path) != call['log_sha256']:
                raise ValueError('different sealed local-binding log in ' + label)
            outputs.append(path.read_text())
        binary = compiled_path(outputs[0], Path(compile_call['cwd']))
        if (compile_call['argv'] != COMPILE or compile_call['exit_code'] != 0
                or test_call['cwd'] != compile_call['cwd'] or test_call['argv'] != [str(binary), *ASSERTION]
                or test_call['exit_code'] != record['variants'][label]['exit_code']):
            raise ValueError('local-binding command differs from the compiled test in ' + label)
        check_assertion(outputs[1], label)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--archive-source', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    folder = args.output.resolve()
    folder.mkdir(mode=0o700)
    run(args.archive_source.resolve(strict=True), folder)
