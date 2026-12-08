"""Compare the complete returned work with one reopened SQLite journal in the original, mutated and restored binaries."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from work_input import CTOR_SOURCE, HERE, ROOT, SOURCE, TESTS, local_key, swap_receipt

sys.path.insert(0, str(HERE.parents[1]))
from unload_audit_driver import command, digest, load

binding = load(HERE.parent/'continued-record-binding/native.py')
PREFIX = 'controller::lifecycle_inbox::source_work::tests::'
SETUP = PREFIX + 'proof_record_plan_prepare_journal'
READ = PREFIX + 'proof_record_plan_read_recovered_pause_question'
CASES = ('original', 'local-key', 'restored')
WITH_ACCESSOR = ('original', 'local-key', 'swap-receipt-bindings', 'restored')
IDENTITY = (r'Some\(OriginalContinueIdentity \{ key: OperationKey \{ sandbox: SandboxId\((\d+)\), '
            r'operation: OperationId\((\d+)\) \}, epoch: (\d+), generation: (\d+), vm: VmId\((\d+)\) \}\)')


def inventory(directory):
    return {p.relative_to(directory).as_posix(): digest(p) for p in directory.rglob('*') if p.is_file()}


def restore_database(directory, saved, files, evidence):
    # The store reopens at the same registered host path. Preserve the existing inode on copy.
    current = inventory(directory)
    for name in current.keys() - files.keys():
        path = evidence/'prior-sidecars'/name
        path.parent.mkdir(parents=True, exist_ok=True)
        (directory/name).rename(path)
    for name, checksum in files.items():
        if current.get(name) != checksum:
            shutil.copyfile(saved/name, directory/name)
    if inventory(directory) != files:
        raise ValueError('journal differs from the closed setup image before the probe')


def check_swapped(log):
    pattern = (r'(?m)^ *(left|right): CaptureWorkEndReceipt \{ work_binding: (\[[0-9, ]+\]), '
               r'end_binding: (\[[0-9, ]+\]), end: (.+) \}$')
    if '\n    ' + READ + '\n' not in log or 'FAILED. 0 passed; 1 failed;' not in log:
        raise ValueError('missing the recovered work assertion failure')
    matches = re.findall(pattern, log)
    if len(matches) != 2:
        raise ValueError('expected both complete end receipts from the same assertion')
    (left, w1, e1, end1), (right, w2, e2, end2) = matches
    digests = [json.loads(w2), json.loads(e2)]
    if (left != 'left' or right != 'right' or w1 != e2 or e1 != w2 or w2 == e2 or end1 != end2
            or any(len(v) != 32 or any(b < 0 or b > 255 for b in v) for v in digests)):
        raise ValueError('expected exactly the two distinct 32-byte receipt bindings to be exchanged')


def check_output(log, case):
    if case == 'swap-receipt-bindings':
        check_swapped(log)
        return
    if case != 'local-key':
        if 'test ' + READ + ' ... ok' not in log or '1 passed; 0 failed;' not in log:
            raise ValueError('missing the complete original work question')
        return
    if ('the question must retain the recovered Pause operation and plan' not in log
            or '\n    ' + READ + '\n' not in log or 'FAILED. 0 passed; 1 failed;' not in log):
        raise ValueError('wrong key did not reach the recovered identity assertion')
    fields = re.findall(r'(?m)^ *(left|right): ' + IDENTITY + '$', log)
    if len(fields) != 2:
        raise ValueError('expected two returned question identities')
    actual, expected = fields
    if (actual[0] != 'left' or expected[0] != 'right' or actual[1] != expected[1]
            or actual[2] == expected[2] or actual[3:] != expected[3:]):
        raise ValueError('expected the operation alone to differ in the returned question')


def run(project, output, *, include_accessor=False):
    source, tests = project/SOURCE, project/TESTS
    original, previous = source.read_bytes(), tests.read_bytes()
    fragment = (HERE/'native.rs.in').read_bytes()
    if ((project/'.git').exists() or original != (ROOT/SOURCE).read_bytes()
            or previous != (ROOT/TESTS).read_bytes() or fragment in previous):
        raise ValueError('expected a fresh source archive for the recovered work probe')
    target, db, saved = output/'target', output/'journal-input', output/'saved-journal'
    db.mkdir()
    env = dict(os.environ, CARGO_NET_OFFLINE='true', CARGO_INCREMENTAL='0', CARGO_TARGET_DIR=str(target),
               SANDPROOF_RECORD_PLAN_DB=str(db))
    constructor = project/CTOR_SOURCE
    ctor = constructor.read_bytes()
    if ctor != (ROOT/CTOR_SOURCE).read_bytes():
        raise ValueError('different work request constructor in native archive')
    wrong = local_key(original)
    cases = WITH_ACCESSOR if include_accessor else CASES
    result = dict(complete=False, setup=SETUP, test=READ, fragment=digest(HERE/'native.rs.in'), commands=[], cases={})
    try:
        tests.write_bytes(previous + b'\n' + fragment)
        for case in cases:
            folder = output/case
            folder.mkdir()
            data = wrong if case == 'local-key' else original
            ctor_data = swap_receipt(ctor) if case == 'swap-receipt-bindings' else ctor
            if case == 'restored':
                previous_case = cases[-2]
                if (digest(source) != result['cases'][previous_case]['rust']
                        or digest(constructor) != result['cases'][previous_case]['constructor']):
                    raise ValueError('restoration must start with the last tested wrong version')
            source.write_bytes(data)
            constructor.write_bytes(ctor_data)
            log = command(result, env, project, folder, 'compile', binding.COMPILE)
            binary = binding.compiled_path(log, project).resolve(strict=True)
            if not binary.is_relative_to(target):
                raise ValueError('work fixture did not compile in the private target')
            binary_hash = digest(binary)
            if case == 'original':
                log = command(result, env, project, folder, 'setup', [binary, SETUP, '--exact', '--nocapture'])
                if 'test ' + SETUP + ' ... ok' not in log or not (db/'request.json').is_file():
                    raise ValueError('the ordinary accepted Unload fixture was not created')
                result['database'] = inventory(db)
                shutil.copytree(db, saved)
            restore_database(db, saved, result['database'], folder)
            code = 0 if case in ('original', 'restored') else 101
            log = command(result, env, project, folder, 'test', [binary, READ, '--exact', '--nocapture'], expected=code)
            check_output(log, case)
            if (digest(binary) != binary_hash or source.read_bytes() != data or constructor.read_bytes() != ctor_data
                    or tests.read_bytes() != previous + b'\n' + fragment):
                raise ValueError('work fixture inputs changed during ' + case)
            result['cases'][case] = dict(rust=digest(source), constructor=digest(constructor),
                                         binary=binary_hash, exit_code=code)
        if inventory(saved) != result['database']:
            raise ValueError('the closed setup journal changed')
        result['complete'] = True
    finally:
        constructor.write_bytes(ctor)
        source.write_bytes(original)
        tests.write_bytes(previous)
        (output/'result.json').write_text(json.dumps(result, indent=2) + '\n')
    return result


def read_native(receipt, folder, *, include_accessor):
    cases = WITH_ACCESSOR if include_accessor else CASES
    commands = receipt['commands']
    rows = receipt['cases']
    if (receipt.get('complete') is not True or receipt.get('setup') != SETUP or receipt.get('test') != READ
            or receipt.get('fragment') != digest(HERE/'native.rs.in') or set(rows) != set(cases)
            or len(commands) != 2 * len(cases) + 1):
        raise ValueError('missing a compiled native variant or the common setup')
    calls = iter(commands)

    def read(case, name):
        call = next(calls)
        path = folder/case/(name + '.log')
        if digest(path) != call['log_sha256'] or Path(call['log']).parts[-2:] != (case, path.name):
            raise ValueError('different sealed native log: ' + str(path))
        return call, path.read_text()

    original = (ROOT/SOURCE).read_bytes()
    constructor = (ROOT/CTOR_SOURCE).read_bytes()
    for case in cases:
        row = rows[case]
        work = local_key(original) if case == 'local-key' else original
        ctor = swap_receipt(constructor) if case == 'swap-receipt-bindings' else constructor
        if (row['rust'] != hashlib.sha256(work).hexdigest()
                or (include_accessor and row['constructor'] != hashlib.sha256(ctor).hexdigest())):
            raise ValueError('native source differs from the selected Rust in ' + case)
        compile_call, log = read(case, 'compile')
        if compile_call['argv'] != binding.COMPILE or compile_call['exit_code'] != 0:
            raise ValueError('expected the actual Cargo test build for ' + case)
        binary = binding.compiled_path(log, Path(compile_call['cwd']))
        if case == 'original':
            setup, log = read(case, 'setup')
            if (setup['argv'] != [str(binary), SETUP, '--exact', '--nocapture'] or setup['exit_code'] != 0
                    or setup['cwd'] != compile_call['cwd'] or 'test ' + SETUP + ' ... ok' not in log):
                raise ValueError('expected the original accepted Unload journal setup')
        test, log = read(case, 'test')
        expected = 0 if case in ('original', 'restored') else 101
        if (test['argv'] != [str(binary), READ, '--exact', '--nocapture'] or test['cwd'] != compile_call['cwd']
                or test['exit_code'] != expected or row['exit_code'] != expected
                or len(bytes.fromhex(row['binary'])) != 32):
            raise ValueError('native work result differs from the compiled command in ' + case)
        if expected and row['binary'] == rows['original']['binary']:
            raise ValueError('the wrong binary is identical to the original')
        check_output(log, case)
    return rows


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--archive-source', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--include-accessor', action='store_true')
    args = parser.parse_args()
    folder = args.output.resolve()
    folder.mkdir(mode=0o700)
    run(args.archive_source.resolve(strict=True), folder, include_accessor=args.include_accessor)
