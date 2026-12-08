"""Replay the same SQLite reader on the original, stale-attempt mutant and restored Rust."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import sys
from typing import Callable, NamedTuple

sys.path.insert(0, str(Path(__file__).resolve().parent))
from action_input import HERE, SOURCE, WRONG, action_source, tests
sys.path.insert(0, str(HERE.parents[1]))
from unload_audit_driver import command, digest, load

prior = load(HERE.parent / 'continued-work-question/native.py')
MESSAGE = "the selected Seal must retain the logical record's current attempt"


def checksum(data):
    return hashlib.sha256(data).hexdigest()


def assertion(log, case):
    if case != WRONG:
        prior.check_output(log, 'original')
        return
    markers = (MESSAGE, '\n    ' + prior.READ + '\n', 'FAILED. 0 passed; 1 failed;')
    if not all(marker in log for marker in markers):
        raise ValueError('expected the stale-attempt assertion from the recovered reader')


def inputs():
    source = (prior.ROOT / SOURCE).read_bytes()
    support = b'\n' + (HERE / 'probe.rs.in').read_bytes()
    test = (prior.ROOT / prior.TESTS).read_bytes() + b'\n' + tests()
    return source, support, test


class ReaderCase(NamedTuple):
    source: Path
    wrong: str
    inputs: Callable
    select: Callable
    check_result: Callable

    @property
    def cases(self):
        return ('original', self.wrong, 'restored')


ACTION = ReaderCase(SOURCE, WRONG, inputs, action_source, assertion)


def read_logs(receipt, folder, fixture=ACTION):
    source, support, tests_rust = fixture.inputs()
    if (receipt.get('complete') is not True or set(receipt['cases']) != set(fixture.cases)
            or len(receipt['commands']) != 7 or receipt['tests'] != checksum(tests_rust)
            or not receipt['database'] or prior.inventory(folder / 'saved-journal') != receipt['database']):
        raise ValueError('incomplete selected reader controls or different journal input')
    calls = iter(receipt['commands'])

    def read(case, label):
        path = folder / case / (label + '.log')
        call = next(calls)
        if Path(call['log']).parts[-2:] != (case, path.name) or digest(path) != call['log_sha256']:
            raise ValueError('different selected reader command log: ' + label)
        return call, path.read_text()

    for case in fixture.cases:
        rust = fixture.select(source, case)
        row = receipt['cases'][case]
        code = 101 if case == fixture.wrong else 0
        build, log = read(case, 'compile')
        binary = prior.binding.compiled_path(log, Path(build['cwd']))
        if (build['argv'] != prior.binding.COMPILE or build['exit_code'] != 0
                or row['rust'] != checksum(rust) or row['compiled_source'] != checksum(rust + support)
                or len(bytes.fromhex(row['binary'])) != 32 or row['exit_code'] != code):
            raise ValueError('unexpected compiled source or result for ' + case)
        if case == 'original':
            setup, log = read(case, 'setup')
            if (setup['argv'] != [str(binary), prior.SETUP, '--exact', '--nocapture']
                    or setup['cwd'] != build['cwd'] or setup['exit_code'] != 0
                    or 'test ' + prior.SETUP + ' ... ok' not in log):
                raise ValueError('expected the original binary to prepare the saved journal')
        run, log = read(case, 'test')
        if (run['argv'] != [str(binary), prior.READ, '--exact', '--nocapture']
                or run['exit_code'] != code or run['cwd'] != build['cwd']):
            raise ValueError('expected the same reader to run from the compiled binary')
        fixture.check_result(log, case)
    other = receipt['cases'][fixture.wrong]['binary']
    if any(receipt['cases'][case]['binary'] == other for case in ('original', 'restored')):
        raise ValueError('expected the actual wrong binary to differ from both normal builds')


def run(project, out, fixture=ACTION):
    source, support, test = fixture.inputs()
    module, reader = project / fixture.source, project / prior.TESTS
    base_tests = (prior.ROOT / prior.TESTS).read_bytes()
    if (project / '.git').exists() or module.read_bytes() != source or reader.read_bytes() != base_tests:
        raise ValueError('expected the original module and reader in a fresh source archive')
    db, saved, target = out / 'journal-input', out / 'saved-journal', out / 'target'
    db.mkdir()
    env = dict(os.environ, CARGO_NET_OFFLINE='true', CARGO_INCREMENTAL='0', CARGO_TARGET_DIR=str(target),
               SANDPROOF_RECORD_PLAN_DB=str(db))
    receipt = dict(complete=False, cases={}, commands=[], tests=checksum(test))
    try:
        reader.write_bytes(test)
        for case in fixture.cases:
            logs = out / case
            logs.mkdir()
            rust = fixture.select(source, case)
            module.write_bytes(rust + support)
            build = command(receipt, env, project, logs, 'compile', prior.binding.COMPILE)
            binary = prior.binding.compiled_path(build, project).resolve(strict=True)
            if not binary.is_relative_to(target):
                raise ValueError('the compiled reader is outside its private target')
            program = digest(binary)
            if case == 'original':
                command(receipt, env, project, logs, 'setup', [binary, prior.SETUP, '--exact', '--nocapture'])
                receipt['database'] = prior.inventory(db)
                shutil.copytree(db, saved)
            prior.restore_database(db, saved, receipt['database'], logs)
            code = 101 if case == fixture.wrong else 0
            log = command(receipt, env, project, logs, 'test', [binary, prior.READ, '--exact', '--nocapture'],
                          expected=code)
            fixture.check_result(log, case)
            if module.read_bytes() != rust + support or reader.read_bytes() != test or digest(binary) != program:
                raise ValueError('the tested selected reader sources or binary changed')
            receipt['cases'][case] = dict(rust=checksum(rust), compiled_source=digest(module),
                                         binary=program, exit_code=code)
        read_logs(dict(receipt, complete=True), out, fixture)
        receipt['complete'] = True
    finally:
        module.write_bytes(source)
        reader.write_bytes(base_tests)
        (out / 'result.json').write_text(json.dumps(receipt, indent=2) + '\n')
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
