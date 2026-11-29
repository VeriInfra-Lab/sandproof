"""Rebuild the independent Ready proof and SQLite test checkouts from public Git objects."""
import argparse
import os
from pathlib import Path
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
AREA = Path('verification/experiments/stage1-protocol')
BASE = 'e373bed48a1610903cb7787b1c6f92ff0b99104c'
READY = '02b54b1f6403ea750986ae87303ff4066f70f060'
COMMIT_GATE = '255ccb41b5ff5e31bfc9e2dc34ec05fd9b143a92'
REVISION = '8e446e50c642e1a8098ed5e1c336d2094897c5c3'
FORMAL_TREE = 'e5bb331f19e7c099b0540359241ff56bf851e4ff'
NATIVE_TREE = '3dc83c8453bdeb2752f71e97eae8c8a50064792b'


def git(root, *args, data=None, env=None):
    return subprocess.run(['git', *args], cwd=root, input=data, stdout=subprocess.PIPE,
                          check=True, env=env).stdout


def apply(root, patch):
    git(root, 'apply', '--index', '--check', '-', data=patch)
    git(root, 'apply', '--index', '-', data=patch)


def commit_view(root, expected, message):
    if git(root, 'write-tree').decode().strip() != expected:
        raise ValueError(f'candidate source tree differs from {expected}: {root}')
    stamp = git(root, 'show', '-s', '--format=%aI', READY).decode().strip()
    env = dict(os.environ)
    for key in ('GIT_AUTHOR', 'GIT_COMMITTER'):
        env.update({key+'_NAME': 'Sandproof candidate assembly',
                    key+'_EMAIL': 'assembly@sandproof.invalid', key+'_DATE': stamp})
    git(root, '-c', 'commit.gpgsign=false', 'commit', '--quiet', '-m', message, env=env)
    if git(root, 'rev-parse', 'HEAD^{tree}').decode().strip() != expected or git(root, 'status', '--porcelain'):
        raise ValueError(f'committed checkout differs from the reviewed tree: {root}')
    print(root, git(root, 'rev-parse', 'HEAD').decode().strip(), expected, flush=True)


def prepare(output):
    for head in (READY, COMMIT_GATE, REVISION):
        git(ROOT, 'merge-base', '--is-ancestor', BASE, head)
    output.mkdir(mode=0o700)
    formal = output/'formal'
    git(output, 'clone', '--quiet', '--no-hardlinks', '--no-checkout', str(ROOT), str(formal))
    git(formal, 'checkout', '--quiet', '--detach', READY)
    for head in (COMMIT_GATE, REVISION):
        apply(formal, git(ROOT, 'diff', '--binary', BASE, head, '--'))
    for patch in ('before-admission-origin/registration-candidate.patch',
                  'unload-parent-link/ready-origin/registration-candidate.patch'):
        apply(formal, (formal/AREA/patch).read_bytes())
    apply(formal, (HERE/'source-inputs.patch').read_bytes())
    commit_view(formal, FORMAL_TREE, 'Assemble the Ready proof candidate')

    native = output/'native'
    git(output, 'clone', '--quiet', '--no-hardlinks', '--no-checkout', str(formal), str(native))
    git(native, 'checkout', '--quiet', '--detach', git(formal, 'rev-parse', 'HEAD').decode().strip())
    for patch in ('before-admission-origin/native-candidate.patch',
                  'before-admission-origin/commit-gate-candidate.patch',
                  'unload-base-provenance/native-revision-candidate.patch'):
        apply(native, (native/AREA/patch).read_bytes())
    commit_view(native, NATIVE_TREE, 'Install the Ready SQLite fixtures on the test checkout')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path, help='new directory with an existing parent')
    prepare(parser.parse_args().output.resolve())
