"""Run the same recovered-work reader with the real Full getter and policy mutations."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from payload_input import HERE, ROOT, FULL, CALLER, TESTS, WORLD, KEY_ACCESS, WORLD_FIXTURE, CASES, WORKER, POLICY, SWAP, variant
sys.path.insert(0, str(HERE.parents[1]))
from unload_audit_driver import command, digest, load

parent = load(HERE.parent / 'continued-work-control/native.py')
guard = parent.guard
prior = parent.prior
SETUP = parent.SUITES['vm'][0]
READ = prior.PREFIX + 'proof_read_recovered_payload'


def evidence(case, log):
    if case in ('original', 'restored'):
        return parent.check_test(log, READ, 'original', 'vm')
    if 'FAILED. 0 passed; 1 failed;' not in log or '\n    ' + READ + '\n' not in log:
        raise ValueError('expected the compiled SQLite reader to reach its assertion')
    if case == WORKER:
        markers = ['key and Full come from the same retained capture', 'left: (false, "CorruptStore", 0)',
                   'right: (true, "question", 1)']
        if not all(m in log for m in markers):
            raise ValueError('wrong worker-dependent Full result or construction count')
    elif case == POLICY:
        pair = re.search(r'(?m)^\s*left: (\d+)\n\s*right: (\d+)\s*$', log)
        if ('the recovered question must use the selected sandbox file policy' not in log
                or not pair or int(pair[1]) != (int(pair[2]) ^ 1)):
            raise ValueError('wrong file policy assertion or mismatched digest values')
    elif case == SWAP:
        markers = ['the recovered question must preserve both receipt bindings',
                   'left: (false, true, false, true)', 'right: (true, false, true, false)']
        if not all(m in log for m in markers):
            raise ValueError('the two complete receipt bindings must change places')
    else:
        raise ValueError('unknown recovered payload case')
    return 101


def inputs():
    return {name: (ROOT / name).read_bytes() for name in (FULL, CALLER, TESTS, WORLD, prior.CTOR_SOURCE)}


def installed(before, case):
    getter, work = variant(before[FULL], guard.observe_site(before[CALLER]), case)
    support = guard.TEST_ACCESS + (guard.HERE / 'site-observer.rs.in').read_bytes() + KEY_ACCESS
    fixture = (parent.HERE / 'vm.rs.in').read_bytes()
    test = before[TESTS] + b'\n' + fixture + b'\n' + (HERE / 'probe.rs.in').read_bytes()
    constructor = before[prior.CTOR_SOURCE]
    return {FULL: getter + support, CALLER: work, TESTS: test, WORLD: before[WORLD] + WORLD_FIXTURE,
            prior.CTOR_SOURCE: prior.swap_receipt(constructor) if case == SWAP else constructor}


def fingerprints(files):
    return {str(name): parent.sha(data) for name, data in files.items()}


def read_logs(record, out):
    before = inputs()
    if (record.get('complete') is not True or set(record['cases']) != set(CASES)
            or len(record['commands']) != 2 * len(CASES) + 1 or record['basis'] != fingerprints(before)
            or not record['database'] or prior.inventory(out / 'saved-db') != record['database']):
        raise ValueError('missing payload variants, fixture, or source evidence')
    calls = iter(record['commands'])

    def read(case, label):
        path = out / case / (label + '.log')
        call = next(calls)
        if Path(call['log']).parts[-2:] != (case, path.name) or call['log_sha256'] != digest(path):
            raise ValueError('changed command or native log: ' + str(path))
        return call, path.read_text()

    for case in CASES:
        row = record['cases'][case]
        build, log = read(case, 'compile')
        binary = prior.binding.compiled_path(log, Path(build['cwd']))
        if (build['argv'] != prior.binding.COMPILE or build['exit_code'] != 0
                or row['inputs'] != fingerprints(installed(before, case)) or len(bytes.fromhex(row['binary'])) != 32):
            raise ValueError('different compiled source or executable for ' + case)
        if case == 'original':
            setup, log = read(case, 'setup')
            if (setup['argv'] != [str(binary), SETUP, '--exact', '--nocapture'] or setup['exit_code'] != 0
                    or setup['cwd'] != build['cwd'] or 'test ' + SETUP + ' ... ok' not in log):
                raise ValueError('missing original database setup')
        test, log = read(case, 'test')
        code = evidence(case, log)
        if (test['argv'] != [str(binary), READ, '--exact', '--nocapture'] or test['cwd'] != build['cwd']
                or test['exit_code'] != code or row['exit_code'] != code):
            raise ValueError('different executable, test, or exit code for ' + case)
    if len({record['cases'][case]['binary'] for case in CASES if case != 'restored'}) != len(CASES) - 1:
        raise ValueError('expected a distinct build for each production mutation')


def run(project, out):
    before = inputs()
    if (project / '.git').exists() or any((project / n).read_bytes() != b for n, b in before.items()):
        raise ValueError('expected a clean candidate source archive')
    db, saved, target = out / 'db', out / 'saved-db', out / 'target'
    db.mkdir()
    env = dict(os.environ, CARGO_NET_OFFLINE='true', CARGO_INCREMENTAL='0', CARGO_TARGET_DIR=str(target),
               SANDPROOF_RECORD_PLAN_DB=str(db))
    record = dict(complete=False, basis=fingerprints(before), cases={}, commands=[])
    try:
        try:
            for case in CASES:
                folder = out / case
                folder.mkdir()
                files = installed(before, case)
                for name, data in files.items():
                    (project / name).write_bytes(data)
                log = command(record, env, project, folder, 'compile', prior.binding.COMPILE)
                binary = prior.binding.compiled_path(log, project).resolve(strict=True)
                if not binary.is_relative_to(target):
                    raise ValueError('expected an isolated compiled reader')
                binary_hash = digest(binary)
                if case == 'original':
                    command(record, env, project, folder, 'setup', [binary, SETUP, '--exact', '--nocapture'])
                    record['database'] = prior.inventory(db)
                    shutil.copytree(db, saved)
                prior.restore_database(db, saved, record['database'], folder)
                code = 101 if case in (WORKER, POLICY, SWAP) else 0
                log = command(record, env, project, folder, 'test', [binary, READ, '--exact', '--nocapture'], expected=code)
                if (evidence(case, log) != code or digest(binary) != binary_hash
                        or any((project / n).read_bytes() != b for n, b in files.items())):
                    raise ValueError('payload evidence changed during ' + case)
                record['cases'][case] = dict(inputs=fingerprints(files), binary=binary_hash, exit_code=code)
        finally:
            for name, data in before.items():
                (project / name).write_bytes(data)
        read_logs(dict(record, complete=True), out)
        record['complete'] = True
    finally:
        (out / 'result.json').write_text(json.dumps(record, indent=2) + '\n')
    return record


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('archive-source', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    out = args.output.resolve()
    out.mkdir(mode=0o700)
    run(args.archive_source.resolve(strict=True), out)
