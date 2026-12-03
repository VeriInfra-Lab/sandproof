"""Compare the real work caller and reader on the same persisted NoRequest."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from guard_input import CALLER, END, FULL, HERE, PARENT, ROOT, TESTS, observe_site, probe, wrong_end
sys.path.insert(0, str(HERE.parents[1]))
from unload_audit_driver import command, digest, load

prior = load(PARENT/'native.py')
PROTOCOL = Path('sandbox-protocol/src/lib.rs')
MUTANT = 'receipt-no-request-as-returned'
CASES = ('original', MUTANT, 'restored')
TEST_ACCESS = b'\n#[cfg(test)]\npub(super) use continuation::work as proof_recovered_work;\n'


def test_inputs():
    return {
        'protocol': digest(ROOT/PROTOCOL),
        'caller': digest(ROOT/CALLER),
        'observed_caller': hashlib.sha256(observe_site((ROOT/CALLER).read_bytes())).hexdigest(),
        'support': hashlib.sha256((ROOT/FULL).read_bytes() + TEST_ACCESS + (HERE/'site-observer.rs.in').read_bytes()).hexdigest(),
        'probe': hashlib.sha256(probe()).hexdigest(),
    }


def assertion(text, case):
    copies = text.count('returned work copy: same original; six single-field differences')
    if copies != (0 if case == MUTANT else 1):
        raise ValueError('different number of complete question comparisons')
    if text.count('decoded receipt kinds=25; early reads=0; optional reads=2') != 1:
        raise ValueError('missing five-kind and optional resource observations')
    expected_gate = 'work refused; constructions=0' if case == MUTANT else 'outbox prepare; constructions=1'
    if text.count('recovered work at unavailable outbox: ' + expected_gate) != 1:
        raise ValueError('missing exact work and outbox observation')
    process = ['("refused", 0)'] * 5 if case == MUTANT else ['("match", 1)'] + ['("refused", 1)'] * 4
    if text.count('source process reads: [' + ', '.join(process) + ']') != 1:
        raise ValueError('missing exact process result and dictionary calls')
    activation = '("work refused", 0) ("work refused", 0)' if case == MUTANT else '("no match", 0) ("original", 1)'
    if text.count('activation filter: ' + activation) != 1:
        raise ValueError('missing activation skips before and after the match')
    filtered = '("work refused", 0) ("work refused", 0)' if case == MUTANT else '("evidence", 2) ("no receipt", 1)'
    if text.count('filtered outbox by Pause and original operation: ' + filtered) != 1:
        raise ValueError('missing two operation-filtered outbox observations')
    ordered = '(("CorruptStore", 0), ("CorruptStore", 0))' if case == MUTANT else '(("Json", 2), ("CorruptStore", 3))'
    if text.count('ordered outbox errors: ' + ordered) != 1:
        raise ValueError('missing first row error with the real construction counts')
    if case != MUTANT:
        prior.check_output(text, 'original')
        return
    required = ('the saved no-request receipt must reach the question unchanged',
                'left: ("Returned", "CorruptStore", 0, "CorruptStore", 0)',
                'right: ("NoRequest", "original question", 1, "original question", 2)',
                '\n    ' + prior.READ + '\n', 'FAILED. 0 passed; 1 failed;')
    if not all(marker in text for marker in required):
        raise ValueError('the changed getter must reach the End assertion with both actual caller rejections')


def read_logs(receipt, folder, getter_hashes):
    cases = receipt['cases']
    if (receipt.get('complete') is not True or set(cases) != set(CASES)
            or receipt['inputs'] != test_inputs() or len(receipt['commands']) != 7):
        raise ValueError('incomplete compiled End discriminator controls')
    calls = iter(receipt['commands'])

    def read(case, name):
        call, path = next(calls), folder/case/(name + '.log')
        if Path(call['log']).parts[-2:] != (case, path.name) or call['log_sha256'] != digest(path):
            raise ValueError('changed sealed End test log')
        return call, path.read_text()

    for case in CASES:
        row = cases[case]
        code = 101 if case == MUTANT else 0
        if (row['getter'] != getter_hashes[MUTANT if case == MUTANT else 'original'] or row['exit_code'] != code
                or len(bytes.fromhex(row['binary'])) != 32 or (case == MUTANT and row['binary'] == cases['original']['binary'])):
            raise ValueError('tested getter differs from the admitted getter')
        build, text = read(case, 'compile')
        binary = prior.binding.compiled_path(text, Path(build['cwd']))
        if build['argv'] != prior.binding.COMPILE or build['exit_code'] != 0:
            raise ValueError('expected the real Cargo build')
        if case == 'original':
            setup, text = read(case, 'setup')
            if (setup['argv'] != [str(binary), prior.SETUP, '--exact', '--nocapture'] or setup['exit_code'] != 0
                    or setup['cwd'] != build['cwd'] or 'test ' + prior.SETUP + ' ... ok' not in text):
                raise ValueError('the original binary must create the journal')
        test, text = read(case, 'test')
        if (test['argv'] != [str(binary), prior.READ, '--exact', '--nocapture'] or test['cwd'] != build['cwd']
                or test['exit_code'] != code):
            raise ValueError('expected the same compiled reader')
        assertion(text, case)


def run(project, output):
    paths = (TESTS, FULL, END, CALLER)
    support = TEST_ACCESS + (HERE/'site-observer.rs.in').read_bytes()
    before = {name: (ROOT/name).read_bytes() for name in paths}
    fragment = probe()
    if ((project/'.git').exists() or digest(project/PROTOCOL) != digest(ROOT/PROTOCOL)
            or any((project/n).read_bytes() != before[n] for n in paths)
            or TEST_ACCESS in before[FULL] or fragment in before[TESTS]):
        raise ValueError('expected a fresh source archive')
    correct, wrong = before[END], wrong_end(before[END])
    target, db, saved = output/'target', output/'journal-input', output/'saved-journal'
    db.mkdir()
    env = dict(os.environ, CARGO_NET_OFFLINE='true', CARGO_INCREMENTAL='0', CARGO_TARGET_DIR=str(target),
               SANDPROOF_RECORD_PLAN_DB=str(db))
    data = dict(complete=False, inputs=test_inputs(), cases={}, commands=[])
    try:
        (project/FULL).write_bytes(before[FULL] + support)
        (project/CALLER).write_bytes(observe_site(before[CALLER]))
        (project/TESTS).write_bytes(before[TESTS] + b'\n' + fragment)
        for case in CASES:
            source = wrong if case == MUTANT else correct
            folder = output/case
            folder.mkdir()
            if case == 'restored' and (project/END).read_bytes() != wrong:
                raise ValueError('restoration must start with the actual wrong getter')
            (project/END).write_bytes(source)
            text = command(data, env, project, folder, 'compile', prior.binding.COMPILE)
            binary = prior.binding.compiled_path(text, project).resolve(strict=True)
            if not binary.is_relative_to(target):
                raise ValueError('expected a privately built test executable')
            binary_hash = digest(binary)
            if case == 'original':
                command(data, env, project, folder, 'setup', [binary, prior.SETUP, '--exact', '--nocapture'])
                data['database'] = prior.inventory(db)
                shutil.copytree(db, saved)
            prior.restore_database(db, saved, data['database'], folder)
            code = 101 if case == MUTANT else 0
            text = command(data, env, project, folder, 'test', [binary, prior.READ, '--exact', '--nocapture'], expected=code)
            assertion(text, case)
            if ((project/END).read_bytes() != source or digest(binary) != binary_hash
                    or (project/FULL).read_bytes() != before[FULL] + support
                    or (project/CALLER).read_bytes() != observe_site(before[CALLER])
                    or (project/TESTS).read_bytes() != before[TESTS] + b'\n' + fragment):
                raise ValueError('the tested sources or program changed during execution')
            data['cases'][case] = dict(getter=digest(project/END), binary=binary_hash, exit_code=code)
        if prior.inventory(saved) != data['database']:
            raise ValueError('the saved journal was modified')
        read_logs(dict(data, complete=True), output, {'original': hashlib.sha256(correct).hexdigest(),
                                                       MUTANT: hashlib.sha256(wrong).hexdigest()})
        data['complete'] = True
    finally:
        for n in paths:
            (project/n).write_bytes(before[n])
        (output/'result.json').write_text(json.dumps(data, indent=2) + '\n')
    return data


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('archive-source', 'output'):
        parser.add_argument('--'+name, type=Path, required=True)
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(mode=0o700)
    run(args.archive_source.resolve(strict=True), output)
