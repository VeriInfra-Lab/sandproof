"""Execute the Rust and Lean selections from a reviewed task PR on ning."""
import argparse
import fcntl
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile

from tools import formal_builds
from tools.check_pr_policy import validate
from tools.contract_pr_scope import require_scope
from tools.pr_scope import checklist
from tools.pr_scope_jobs import execute
from tools.system_acceptance import digest, json_file, private_path, write_once

HOST_ROOT = Path('/data2/sandproof')
OBSERVER = Path('/opt/sandproof-pr-scope/observe')
ROOT = Path(__file__).resolve().parents[1]


def git(*args):
    return subprocess.check_output(['git', *args], cwd=ROOT, text=True).strip()


def invocation(pr):
    error = validate({'pull_request': pr})
    if error or pr['base']['ref'] != 'integration' or pr['head']['ref'] == 'main':
        raise ValueError(error or 'expected a task PR targeting integration')
    head, base = pr['head']['sha'], pr['base']['sha']
    if (git('rev-parse', 'HEAD') != head or len(base) != 40 or not all(c in '0123456789abcdef' for c in base)
            or git('status', '--porcelain')):
        raise ValueError('expected the clean exact PR head and a full base SHA')
    changed = git('diff', '--name-only', '--no-renames', '-z', base+'...'+head).split('\0')[:-1]
    scope = checklist(pr['body'])
    contract_scope = require_scope(base, changed, scope['lean'], rust=scope['rust'])
    return dict(pr=pr['number'], head=head, base=base, tree=git('rev-parse', 'HEAD^{tree}'),
                changed=changed, scope=scope, contract_scope=contract_scope)


def closeout(run):
    info = json_file(private_path(run/'invocation.json'))
    def evidence(terminal):
        files = {str(run/'invocation.json'): digest(run/'invocation.json')}
        result = run/'result.json'
        if terminal['returncode'] == 0 or result.exists():
            row = json_file(private_path(result))
            if row['head'] != info['head'] or row['scope_sha256'] != files[str(run/'invocation.json')]:
                raise ValueError('result belongs to another head or scope')
            if terminal['returncode'] == 0 and row['errors']:
                raise ValueError('successful process reported failing selections')
            for kind in ('rust', 'lean'):
                if terminal['returncode'] == 0 and [r['selection'] for r in row[kind]] != info['scope'][kind]:
                    raise ValueError(f'missing {kind} results')
                for i, check in enumerate(row[kind]):
                    if check['log'] != f'{kind}-{i}.log':
                        raise ValueError('unexpected job log')
                    files[str(run/check['log'])] = check['sha256']
            files[str(result)] = digest(result)
        for log in run.glob('*.log'):
            files.setdefault(str(log), digest(private_path(log)))
        return files

    return formal_builds.retire(run, OBSERVER, evidence)


def admit_space():
    if not HOST_ROOT.is_relative_to('/data2') or not Path('/data2').is_mount():
        raise ValueError('ning data2 is not mounted')
    disk = shutil.disk_usage(HOST_ROOT)
    limit = int((HOST_ROOT/'bin/workspace-limit-gib').read_text()) * 1024**3

    def allocated(path):
        command = ['/usr/bin/du', '-sx', '-B1', '--', str(path)]
        if path == HOST_ROOT:
            # Root-private preserved runs still count toward the workspace.
            # Invoke only the installed metadata reader with the fixed root.
            command[:0] = ['/usr/bin/sudo', '-n', '--']
        try:
            output = subprocess.check_output(command, text=True)
        except (OSError, subprocess.CalledProcessError) as error:
            raise ValueError(f'ning storage allocation unreadable: {path}') from error
        size, separator, observed = output.removesuffix('\n').partition('\t')
        if not separator or observed != str(path) or not size.isascii() or not size.isdecimal():
            raise ValueError(f'invalid ning storage allocation: {path}')
        return int(size)

    # Used blocks on the entire device upper-bound a same-device du. Avoid a
    # full traversal before each PR when the cheaper observation suffices.
    if (disk.free < 48 * 1024**3 or disk.used >= limit and allocated(HOST_ROOT) >= limit
            or allocated(HOST_ROOT/'validation/evidence') >= 20 * 1024**3):
        raise ValueError('ning admission budget reached; review completed build retirement')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest='mode', required=True)
    modes.add_parser('run').add_argument('pr_json', type=Path, help='GitHub REST pull object')
    for name in ('closeout', '_worker'):
        modes.add_parser(name).add_argument('output', type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    if socket.gethostname().split('.')[0] != 'ning' or Path.cwd() != ROOT:
        raise ValueError('run from the reviewed checkout on ning')
    runs = HOST_ROOT/'runs'
    if args.mode != 'run':
        run = private_path(args.output, directory=True)
        if run.parent != runs or not run.name.startswith('pr-scope-'):
            raise ValueError('expected the original ning scoped run')
        if args.mode == '_worker':
            info = json_file(private_path(run/'invocation.json'))
            if git('rev-parse', 'HEAD') != info['head'] or git('status', '--porcelain'):
                raise ValueError('checkout changed after admission')
            code = execute(run, info)
            if git('rev-parse', 'HEAD') != info['head'] or git('status', '--porcelain'):
                raise ValueError('checkout changed during the scoped run')
            return code
    with (HOST_ROOT/'manual.lock').open('r+') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if args.mode == 'run':
            info = invocation(json.loads(args.pr_json.read_text()))
            if not info['scope']['rust'] and not info['scope']['lean']:
                print('No Rust or Lean checks selected. Complete the other checks in the PR.')
                return 2
            admit_space()
            run = Path(tempfile.mkdtemp(prefix='pr-scope-', dir=runs))
            print(run, flush=True)
            write_once(run/'invocation.json', info)
            formal_builds.enroll(run, candidate=info['head'], observer=OBSERVER, targets=['cargo-target'])
            formal_builds.execute(run, [sys.executable, '-m', 'tools.ci_pr_scope', '_worker', str(run)], cwd=ROOT,
                                  pass_fds=(lock.fileno(),))
        result = closeout(run)
        print(json.dumps(result))
        code = result['returncode']
        return code if code >= 0 else 128-code


if __name__ == '__main__':
    sys.exit(main())
