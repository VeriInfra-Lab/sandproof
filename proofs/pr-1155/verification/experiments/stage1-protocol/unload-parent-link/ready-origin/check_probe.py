"""Run the four probe-boundary assertions against one frozen Git archive."""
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

TESTS = (
    'probe_needs_the_selected_row_revision',
    'probe_needs_the_observed_credential',
    'native_row_revision_precedes_the_filled_probe_inputs',
    'missing_and_recorded_unload_have_distinct_first_errors',
)
REJECTIONS = {
    'ignore-revision': (TESTS[0], 'missing native row revision must preclude probing'),
    'ignore-credential': (TESTS[1], 'missing credential must preclude probing'),
    'preseed-receipt': (TESTS[2], 'base snapshot contains probe receipts'),
    'early-operation': (TESTS[3], 'full lookup must reject the absent Unload first'),
    'allow-unload': (TESTS[3], 'a full Unload hit must still reject the operation'),
}
PREFIX = 'controller::lifecycle_inbox::readiness::snapshot::proof_probe_inputs::'


def replace_once(source, before, after):
    if source.count(before) != 1:
        raise ValueError('expected exactly one occurrence of ' + before)
    return source.replace(before, after)


def mutate(source, variant):
    if variant == 'correct':
        return source
    if variant in ('ignore-revision', 'ignore-credential'):
        field = 'native_revision' if variant == 'ignore-revision' else 'credential'
        return replace_once(source, f'&& self.{field}.is_some()', f'&& {{ let _ = self.{field}; true }}')
    if variant == 'preseed-receipt':
        return replace_once(source, '        receipts: vec![],', '        receipts: vec![vec![]],')
    kinds = 'LifecycleOperation::Create { .. } | LifecycleOperation::Resume { .. }'
    if variant == 'allow-unload':
        return replace_once(source, kinds + ' => {}', kinds + ' | LifecycleOperation::Unload { .. } => {}')
    lookup = '    let (s, _) = inbox.find(intent)?.ok_or(JournalError::Conflict)?;\n'
    guard = ('    match intent.request.operation {\n        ' + kinds + ' => {}\n'
             '        _ => return Err(JournalError::UnsupportedInput),\n    }\n')
    return replace_once(source, lookup + guard, guard + lookup)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path, help='new private output directory')
    parser.add_argument('variant', nargs='?', choices=['correct', *REJECTIONS], default='correct')
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(mode=0o700)
    src = output / 'source'
    src.mkdir()
    head, tree = subprocess.check_output(['git', 'rev-parse', 'HEAD', 'HEAD^{tree}'],
                                          cwd=ROOT, text=True).splitlines()
    (output / 'source-id').write_text(f'{head}\n{tree}\n')
    with subprocess.Popen(['git', 'archive', head], cwd=ROOT, stdout=subprocess.PIPE) as proc:
        with tarfile.open(fileobj=proc.stdout, mode='r|') as archive:
            archive.extractall(src, filter='data')
        if proc.wait():
            raise ValueError('failed to archive ' + head)
    area = src / HERE.relative_to(ROOT)
    if (area / 'check_probe.py').read_bytes() != Path(__file__).read_bytes():
        raise ValueError('run the committed checker')
    snapshot = src / REVISION_SOURCE
    original = snapshot.read_bytes()
    if hashlib.sha256(original).hexdigest() != REVISION_SOURCE_SHA256:
        raise ValueError('the captured snapshot.rs source changed')
    selected = mutate(original.decode(), args.variant).encode()
    snapshot.write_bytes(selected)
    (output / 'variant-sha256').write_text(hashlib.sha256(selected).hexdigest() + '\n')
    env = dict(os.environ, GIT_CEILING_DIRECTORIES=str(output), CARGO_BUILD_BUILD_DIR=str(output / 'build'))
    subprocess.run(['git', 'apply', str(area / 'native-probe-candidate.patch')], cwd=src, env=env, check=True)
    cases = [PREFIX + name for name in TESTS]
    cmd = ['cargo', '--config', 'scripts/check-profiles.toml', 'test', '--locked', '--offline',
           '--target-dir', str(output / 'target'), '-p', 'sandproof-controller-service', '--lib',
           '--', '--exact', '--test-threads=1', *cases]
    with (output / 'test.log').open('xb') as stdout, (output / 'cargo.log').open('xb') as stderr:
        code = subprocess.run(cmd, cwd=src, env=env, stdout=stdout, stderr=stderr).returncode
    lines = (output / 'test.log').read_text().splitlines()
    expected_failure, message = REJECTIONS.get(args.variant, (None, None))
    for name in TESTS:
        status = 'FAILED' if name == expected_failure else 'ok'
        if lines.count(f'test {PREFIX}{name} ... {status}') != 1:
            raise ValueError(f'{args.variant}: missing or unexpected test outcome for {name}')
    failures = int(expected_failure is not None)
    summary = f'test result: {"FAILED" if failures else "ok"}. {len(TESTS) - failures} passed; {failures} failed; 0 ignored;'
    if code != (101 if failures else 0) or sum(line.startswith(summary) for line in lines) != 1:
        raise ValueError('test runner did not report every expected outcome')
    if message and message not in lines:
        raise ValueError('wrong source did not reach the expected assertion')
    print(f'{args.variant}: {len(TESTS)} assertions checked')


if __name__ == '__main__':
    main()
