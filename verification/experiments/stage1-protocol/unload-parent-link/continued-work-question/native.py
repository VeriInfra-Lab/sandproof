"""Compare the complete returned work with one reopened SQLite journal on all three binaries."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import sys

from work_input import HERE, ROOT, SOURCE, TESTS, local_key

sys.path.insert(0, str(HERE.parents[1]))
from unload_audit_driver import command, digest, load

binding = load(HERE.parent/'continued-record-binding/native.py')
PREFIX = 'controller::lifecycle_inbox::source_work::tests::'
SETUP = PREFIX + 'proof_record_plan_prepare_journal'
READ = PREFIX + 'proof_record_plan_read_recovered_pause_question'
CASES = ('original', 'local-key', 'restored')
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


def check_output(log, case):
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


def run(project, output):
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
    wrong = local_key(original)
    result = dict(complete=False, setup=SETUP, test=READ, fragment=digest(HERE/'native.rs.in'), commands=[], cases={})
    try:
        tests.write_bytes(previous + b'\n' + fragment)
        for case in CASES:
            folder = output/case
            folder.mkdir()
            data = wrong if case == 'local-key' else original
            if case == 'restored' and source.read_bytes() != wrong:
                raise ValueError('restoration must start with the tested wrong key')
            source.write_bytes(data)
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
            code = 101 if case == 'local-key' else 0
            log = command(result, env, project, folder, 'test', [binary, READ, '--exact', '--nocapture'], expected=code)
            check_output(log, case)
            if (digest(binary) != binary_hash or source.read_bytes() != data
                    or tests.read_bytes() != previous + b'\n' + fragment):
                raise ValueError('work fixture inputs changed during ' + case)
            result['cases'][case] = dict(rust=digest(source), binary=binary_hash, exit_code=code)
        if inventory(saved) != result['database']:
            raise ValueError('the closed setup journal changed')
        result['complete'] = True
    finally:
        source.write_bytes(original)
        tests.write_bytes(previous)
        (output/'result.json').write_text(json.dumps(result, indent=2) + '\n')
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--archive-source', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    folder = args.output.resolve()
    folder.mkdir(mode=0o700)
    run(args.archive_source.resolve(strict=True), folder)
