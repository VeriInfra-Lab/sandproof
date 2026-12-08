"""Build and read back every physical input to one Unload completion proof."""
import contextlib
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[5]
STAGE = ROOT / 'verification/experiments/stage1-protocol'
sys.path.insert(0, str(ROOT))
from tools.acceptance_receipts import sha, write_json
from tools.pr_scope_jobs import check_packages
from tools.proof_batch import closure
from tools.proof_native_suite import load

ROOTS = {'correct': 'CompletionParent', 'ignore-status': 'CompletionWrongStatus'}


def check(project, variant, expected, output, *, root=None):
    registered = load('completion_registered', STAGE / 'registered.py')
    formal = load('completion_service', STAGE / 'formal.py')
    name = root or ROOTS[variant]
    output.mkdir(mode=0o700)
    commands = []

    def command(cwd, folder, label, argv):
        log = folder / (label + '.log')
        with log.open('xb') as stream:
            subprocess.run(argv, cwd=cwd, stdout=stream, stderr=subprocess.STDOUT, check=True)
        commands.append(dict(argv=argv, cwd=str(cwd), exit_code=0, log_sha256=sha(log)))

    with contextlib.chdir(project):
        check_packages()
        files = closure(project, [name + '.lean'], active_view='lakefile.toml')
        if files != expected:
            raise ValueError('missing, changed or extra input in ' + name)
        command(project, output, 'build', ['lake', 'build', name])
        actual = formal.actual_files(project, sorted(files), output, os.environ, command)
        registered._saved_physical_view(actual, project, output/'physical-files', commands)
        if closure(project, [name + '.lean'], active_view='lakefile.toml') != expected:
            raise ValueError('input closure changed during ' + name)
        check_packages()
    write_json(output/'checked.json', dict(variant=variant, actual=actual, commands=commands,
                                           ning_acceptance=False))
    return actual
