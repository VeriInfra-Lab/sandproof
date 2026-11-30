"""Run both SQLite fixtures on the original work caller, each Rust mutant, and restored code."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from control_input import CASES, EARLY, HERE, RECEIPT, tests, work_source
sys.path.insert(0, str(HERE.parents[1]))
from unload_audit_driver import command, digest, load

guard = load(HERE.parent / 'continued-work-receipt/native.py')
prior = guard.prior
SUITES = {
    'prefix': (prior.SETUP, prior.READ),
    'vm': (prior.PREFIX + 'proof_prepare_unsealed_journal', prior.PREFIX + 'proof_read_unsealed_work_vm'),
}
FAILURES = {
    EARLY: ('prefix', 'the missing saved continuation precedes the corrupted retained row',
            '(("none", 0), ("CorruptStore", 0), ("CorruptStore", 0), ("question", 1))',
            '(("none", 0), ("CorruptStore", 0), ("none", 0), ("question", 1))'),
    RECEIPT: ('vm', 'equal end receipt must still check the retained current VM before construction',
              '(("question", 1), ("question", 1), ("question", 1))',
              '(("question", 1), ("CorruptStore", 0), ("CorruptStore", 0))'),
}


def check_test(text, test, case, suite):
    failure = FAILURES.get(case)
    if failure and suite == failure[0]:
        markers = [failure[1], 'left: ' + failure[2], 'right: ' + failure[3],
                   '\n    ' + test + '\n', 'FAILED. 0 passed; 1 failed;']
        code = 101
    else:
        markers = ['test ' + test + ' ... ok', 'test result: ok. 1 passed; 0 failed;']
        code = 0
    if not all(marker in text for marker in markers):
        raise ValueError('unexpected native observation for ' + case + '/' + suite)
    return code


def sha(data):
    return hashlib.sha256(data).hexdigest()


def inputs():
    files = {n: (guard.ROOT / n).read_bytes() for n in (guard.CALLER, guard.TESTS, guard.FULL, guard.END)}
    support = guard.TEST_ACCESS + (guard.HERE / 'site-observer.rs.in').read_bytes()
    return files, files[guard.FULL] + support, files[guard.TESTS] + b'\n' + tests()


def read_logs(receipt, folder):
    before, support, tested = inputs()
    if (receipt.get('complete') is not True or set(receipt['cases']) != set(CASES)
            or len(receipt['commands']) != 14 or receipt['support'] != sha(support)
            or receipt['tests'] != sha(tested) or receipt['getter'] != sha(before[guard.END])
            or set(receipt['databases']) != set(SUITES)):
        raise ValueError('missing inputs or commands in the two-fixture native run')
    calls = iter(receipt['commands'])

    def read(case, label):
        path = folder / case / (label + '.log')
        call = next(calls)
        if Path(call['log']).parts[-2:] != (case, path.name) or call['log_sha256'] != digest(path):
            raise ValueError('different native command log: ' + str(path))
        return call, path.read_text()

    for suite in SUITES:
        image = prior.inventory(folder / ('saved-' + suite))
        if not image or image != receipt['databases'][suite]:
            raise ValueError('changed starting database for ' + suite)
    for case in CASES:
        rust = work_source(before[guard.CALLER], case)
        row = receipt['cases'][case]
        build, text = read(case, 'compile')
        binary = prior.binding.compiled_path(text, Path(build['cwd']))
        if (build['argv'] != prior.binding.COMPILE or build['exit_code'] != 0
                or row['rust'] != sha(rust) or row['observed_rust'] != sha(guard.observe_site(rust))
                or len(bytes.fromhex(row['binary'])) != 32 or set(row['exit_codes']) != set(SUITES)):
            raise ValueError('invalid compiled recovered-work variant: ' + case)
        for suite, (setup, test) in SUITES.items():
            if case == 'original':
                call, text = read(case, 'setup-' + suite)
                if (call['argv'] != [str(binary), setup, '--exact', '--nocapture'] or call['exit_code'] != 0
                        or call['cwd'] != build['cwd'] or 'test ' + setup + ' ... ok' not in text):
                    raise ValueError('the original binary must create both fixtures')
            call, text = read(case, 'test-' + suite)
            code = check_test(text, test, case, suite)
            if (call['argv'] != [str(binary), test, '--exact', '--nocapture'] or call['cwd'] != build['cwd']
                    or call['exit_code'] != code or row['exit_codes'][suite] != code):
                raise ValueError('unexpected compiled reader or exit for ' + case + '/' + suite)
    if len({receipt['cases'][case]['binary'] for case in ('original', EARLY, RECEIPT)}) != 3:
        raise ValueError('expected three distinct original and mutated test executables')


def run(project, output):
    before, support, tested = inputs()
    if (project / '.git').exists() or any((project / n).read_bytes() != source for n,source in before.items()):
        raise ValueError('expected a fresh source archive')
    result = dict(complete=False, cases={}, commands=[], databases={}, tests=sha(tested),
                  support=sha(support), getter=sha(before[guard.END]))
    target = output / 'target'
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), CARGO_INCREMENTAL='0', CARGO_NET_OFFLINE='true')
    try:
        try:
            (project / guard.TESTS).write_bytes(tested)
            (project / guard.FULL).write_bytes(support)
            for case in CASES:
                out = output / case
                out.mkdir()
                rust = work_source(before[guard.CALLER], case)
                observed = guard.observe_site(rust)
                (project / guard.CALLER).write_bytes(observed)
                built = command(result, env, project, out, 'compile', prior.binding.COMPILE)
                binary = prior.binding.compiled_path(built, project).resolve(strict=True)
                if not binary.is_relative_to(target):
                    raise ValueError('expected build in the private target')
                program = digest(binary)
                codes = {}
                for suite, (setup, test) in SUITES.items():
                    db, saved = output / ('db-' + suite), output / ('saved-' + suite)
                    fixture_env = dict(env, SANDPROOF_RECORD_PLAN_DB=str(db))
                    if case == 'original':
                        db.mkdir()
                        command(result, fixture_env, project, out, 'setup-' + suite, [binary, setup, '--exact', '--nocapture'])
                        result['databases'][suite] = prior.inventory(db)
                        shutil.copytree(db, saved)
                    prior.restore_database(db, saved, result['databases'][suite], out / suite)
                    expected = 101 if case in FAILURES and suite == FAILURES[case][0] else 0
                    text = command(result, fixture_env, project, out, 'test-' + suite,
                                   [binary, test, '--exact', '--nocapture'], expected=expected)
                    codes[suite] = check_test(text, test, case, suite)
                if (program != digest(binary) or (project / guard.CALLER).read_bytes() != observed
                        or (project / guard.TESTS).read_bytes() != tested or (project / guard.FULL).read_bytes() != support
                        or (project / guard.END).read_bytes() != before[guard.END]):
                    raise ValueError('native inputs changed during ' + case)
                result['cases'][case] = dict(rust=sha(rust), observed_rust=sha(observed), binary=program, exit_codes=codes)
        finally:
            for name in (guard.CALLER, guard.TESTS, guard.FULL):
                (project / name).write_bytes(before[name])
        read_logs(dict(result, complete=True), output)
        result['complete'] = True
    finally:
        (output / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('archive-source', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    out = args.output.resolve()
    out.mkdir(mode=0o700)
    run(args.archive_source.resolve(strict=True), out)
