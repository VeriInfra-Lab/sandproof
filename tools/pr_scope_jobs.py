"""Run exact tests and kernel checks in a reviewed checkout, with one build per input group."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import subprocess
import time
import tomllib

from tools.pr_scope import RUST
from tools.system_acceptance import digest, write_once

WORKERS = 8


def command(argv, log, *, env):
    with log.open('xb') as stream:
        process = subprocess.run(argv, env=env, stdin=subprocess.DEVNULL,
                                 stdout=stream, stderr=subprocess.STDOUT)
    if process.returncode:
        raise ValueError(f'{log.name}: command exited {process.returncode}')


def compile_tests(package, target, log, env):
    kind, _, name = target.partition(':')
    argv = ['cargo', 'test', '--locked', '--offline', '--no-run', '--message-format=json',
            '-p', package, '--' + kind]
    if name:
        argv.append(name)
    command(argv, log, env=env)
    programs = []
    with log.open() as stream:
        for line in stream:
            if line.startswith('{'):
                row = json.loads(line)
                if (row.get('reason') == 'compiler-artifact' and row.get('executable')
                        and row['target']['kind'] == [kind] and row['profile']['test']
                        and (not name or row['target']['name'] == name)):
                    programs.append(row['executable'])
    if len(programs) != 1:
        raise ValueError(f'expected one test executable for {package}/{target}')
    return programs[0]


def module_names(pages):
    libs = tomllib.loads(Path('lakefile.toml').read_text())['lean_lib']
    names = []
    for page in map(Path, pages):
        subprocess.run(['git', 'ls-files', '--error-unmatch', '--', str(page)],
                       stdout=subprocess.DEVNULL, check=True)
        if page.resolve(strict=True) != Path.cwd()/page:
            raise ValueError(f'expected a tracked regular Lean source at {page}')
        matches = []
        for lib in libs:
            root = Path(lib.get('srcDir', '.'))
            if page.is_relative_to(root):
                name = '.'.join(page.relative_to(root).with_suffix('').parts)
                if name == lib['name'] or name.startswith(lib['name']+'.'):
                    matches.append(name)
        if len(matches) != 1:
            raise ValueError(f'expected one Lake library for {page}; use the original driver for generated views')
        names.extend(matches)
    return names


def check_packages():
    packages = Path('.lake/packages')
    fixed = Path(os.environ['SANDPROOF_FORMAL_PACKAGES']).resolve(strict=True)
    if Path('.lake').is_symlink():
        raise ValueError('use a private .lake in the candidate checkout')
    packages.parent.mkdir(mode=0o700, exist_ok=True)
    if not os.path.lexists(packages):
        packages.symlink_to(fixed, target_is_directory=True)
    if packages.resolve(strict=True) != fixed:
        raise ValueError('unexpected Lake dependencies directory')
    for pkg in json.loads(Path('lake-manifest.json').read_text())['packages']:
        repo = packages/pkg['name']
        head = subprocess.check_output(['git', '-C', str(repo), 'rev-parse', 'HEAD'], text=True).strip()
        dirty = subprocess.check_output(['git', '-C', str(repo), 'status', '--porcelain'])
        if head != pkg['rev'] or dirty:
            raise ValueError(f'changed shared Lake dependency: {repo.name}')


def run_lane(kind, selections, run, env):
    if not selections:
        return []
    jobs = []
    if kind == 'rust':
        programs = {}
        for selection in selections:
            package, target, test = RUST.fullmatch(selection).groups()
            key = package, target
            if key not in programs:
                programs[key] = compile_tests(package, target, run/f'build-rust-{len(programs)}.log', env)
            jobs.append([programs[key], '--exact', test, '--include-ignored', '--test-threads=1'])
    else:
        check_packages()
        modules = module_names(selections)
        command(['bash', 'scripts/stage1-lean-build-dev.sh', *modules], run/'build-lean.log', env=env)
        jobs = [['lake', 'env', 'lean', '-DwarningAsError=true', page] for page in selections]

    def check(index):
        start = time.monotonic()
        log = run/f'{kind}-{index}.log'
        command(jobs[index], log, env=env)
        if kind == 'rust' and not re.search(r'^test result: ok\. 1 passed; 0 failed;', log.read_text(), re.M):
            raise ValueError(f'{selections[index]}: expected exactly one passing test')
        return dict(selection=selections[index], log=log.name, sha256=digest(log), seconds=time.monotonic()-start)

    with ThreadPoolExecutor(max_workers=WORKERS) as pool:
        return list(pool.map(check, range(len(jobs))))


def execute(run, invocation):
    plan = invocation['scope']
    target = run/'cargo-target'
    target.mkdir(mode=0o700)
    (run/'tmp').mkdir(mode=0o700)
    env = dict(os.environ, TMPDIR=str(run/'tmp'), CARGO_TARGET_DIR=str(target), CARGO_INCREMENTAL='0', CARGO_NET_OFFLINE='true',
               CARGO_BUILD_JOBS='8', LEAN_NUM_THREADS='1', LAKE_JOBS='8')
    result = dict(head=invocation['head'], scope_sha256=digest(run/'invocation.json'),
                  rust=[], lean=[], errors={}, other=plan['other'])
    with ThreadPoolExecutor(max_workers=2) as lanes:
        pending = {kind: lanes.submit(run_lane, kind, plan[kind], run, env) for kind in ('rust', 'lean')}
        for kind, future in pending.items():
            try:
                result[kind] = future.result()
            except (OSError, ValueError, subprocess.SubprocessError) as error:
                result['errors'][kind] = str(error)
    write_once(run/'result.json', result)
    return int(bool(result['errors']))
