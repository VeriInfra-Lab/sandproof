"""Run the same real journal tests on the candidate and compiled controls."""
import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tarfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[4]
sys.path.insert(0, str(HERE.parent))
from revision_capture import REVISION_SOURCE, REVISION_SOURCE_SHA256

TESTS = ('negative_clock_precedes_the_world_read', 'successful_read_returns_the_filled_candidate',
         'final_identity_error_precedes_commit', 'commit_error_discards_the_candidate',
         'historical_lookup_and_current_entry_are_distinct', 'equal_versions_select_the_first_full_entry')
CONTROLS = {
    'use-hit-entry': {TESTS[4]: 'the current entry must come from the version scan'},
    'use-last-version': {TESTS[5]: 'the first full entry at the requested version must win'},
    'return-base': {TESTS[1]: 'the reader must return the filled candidate'},
    'omit-final-identity': {TESTS[2]: 'final identity rejection must reach the reader',
                            TESTS[3]: 'assertion `left == right` failed'},
    'ignore-commit': {TESTS[3]: 'commit rejection must discard the candidate'},
}
PREFIX = 'controller::lifecycle_inbox::readiness::snapshot::proof_ready_transaction::'


def once(text, before, after):
    if text.count(before) != 1:
        raise ValueError('expected one exact source location: ' + before)
    return text.replace(before, after)


def variant(text, name):
    if name == 'use-last-version':
        return once(text, 'for entry in entries {\n        if entry.intent.accepted_version == version',
                    'for entry in entries.iter().rev() {\n        if entry.intent.accepted_version == version')
    if name == 'use-hit-entry':
        text = once(text, 'let (s, _) = inbox.find(intent)?.ok_or(JournalError::Conflict)?;',
                    'let (s, e) = inbox.find(intent)?.ok_or(JournalError::Conflict)?;')
        return once(text, 'let current_entry = first_entry_at_version(&session.entries, session.current_version)',
                    'let current_entry = session.entries.get(e)')
    first = text.index('    pub(crate) fn lifecycle_ready_candidate<')
    end = text.index('    pub(crate) fn finish_lifecycle_ready<', first)
    body = text[first:end]
    if name == 'return-base':
        body = once(body, '        fill_candidate::<E>', '        let original = candidate.clone();\n        fill_candidate::<E>')
        body = once(body, 'Ok(candidate)', 'Ok(original)')
    elif name == 'omit-final-identity':
        body = once(body, 'self.committed_world.check_identity(&tx)?;\n        tx.commit()?;', 'tx.commit()?;')
    elif name == 'ignore-commit':
        body = once(body, 'tx.commit()?;', 'let _ = tx.commit();')
    return text[:first] + body + text[end:]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path)
    parser.add_argument('variant', choices=['correct', *CONTROLS])
    args = parser.parse_args()
    run_variant(args.output, args.variant, Path(__file__).resolve(), 'native-transaction.rs.in',
                'proof_ready_transaction', PREFIX, TESTS, CONTROLS, variant)


def run_variant(output, choice, checker, fixture_name, module, prefix, tests_to_run, controls, mutate):
    out = output.resolve()
    out.mkdir(mode=0o700)
    src = out / 'source'
    src.mkdir()
    head, tree = subprocess.check_output(['git', 'rev-parse', 'HEAD', 'HEAD^{tree}'], cwd=ROOT, text=True).splitlines()
    (out / 'source-id').write_text(f'{head}\n{tree}\n')
    with subprocess.Popen(['git', 'archive', head], cwd=ROOT, stdout=subprocess.PIPE) as proc:
        with tarfile.open(fileobj=proc.stdout, mode='r|') as tar:
            tar.extractall(src, filter='data')
        if proc.wait():
            raise ValueError('failed to archive the candidate')
    area = checker.parent.relative_to(ROOT)
    if (src / area / checker.name).read_bytes() != checker.read_bytes():
        raise ValueError('run the committed checker')
    snapshot = src / REVISION_SOURCE
    original = snapshot.read_bytes()
    if hashlib.sha256(original).hexdigest() != REVISION_SOURCE_SHA256:
        raise ValueError('original readiness reader changed')
    body = mutate(original.decode(), choice)
    if (body != original.decode()) != (choice != 'correct'):
        raise ValueError('expected a change only for a control')
    tests = snapshot.parent / 'tests.rs'
    helpers = once(tests.read_text(), '\nfn running(path: &Path)', '\npub(super) fn running(path: &Path)')
    tests.write_text(once(helpers, '\nfn unload()', '\npub(super) fn unload()'))
    relative = os.path.relpath(src / area / fixture_name, snapshot.parent)
    snapshot.write_text(body + f'\n#[cfg(test)]\n#[path = "{relative}"]\nmod {module};\n')
    env = dict(os.environ, GIT_CEILING_DIRECTORIES=str(out), CARGO_BUILD_BUILD_DIR=str(out / 'build'))
    cmd = ['cargo', '--config', 'scripts/check-profiles.toml', 'test', '--locked', '--offline', '--target-dir',
           str(out / 'target'), '-p', 'sandproof-controller-service', '--features', 'rusqlite/hooks', '--lib',
           '--', '--exact', '--test-threads=1', *(prefix + n for n in tests_to_run)]
    with (out / 'cargo.log').open('xb') as err, (out / 'test.log').open('xb') as log:
        code = subprocess.run(cmd, cwd=src, env=env, stdout=log, stderr=err).returncode
    lines = (out / 'test.log').read_text().splitlines()
    failures = controls.get(choice, {})
    for name in tests_to_run:
        status = 'FAILED' if name in failures else 'ok'
        if lines.count(f'test {prefix}{name} ... {status}') != 1:
            raise ValueError('missing or incorrect test outcome: ' + name)
        if name in failures:
            block = lines.index(f'---- {prefix}{name} stdout ----')
            following = lines[block + 1:]
            end = next((i for i, line in enumerate(following) if line.startswith('---- ') or line == 'failures:'),
                       len(following))
            if failures[name] not in following[:end]:
                raise ValueError('control did not reach its own assertion: ' + name)
    summary = f'test result: {"FAILED" if failures else "ok"}. {len(tests_to_run)-len(failures)} passed; {len(failures)} failed; 0 ignored;'
    if code != (101 if failures else 0) or sum(line.startswith(summary) for line in lines) != 1:
        raise ValueError('incomplete native check')
    print(choice, 'checked', len(tests_to_run), 'tests')


if __name__ == '__main__':
    main()
