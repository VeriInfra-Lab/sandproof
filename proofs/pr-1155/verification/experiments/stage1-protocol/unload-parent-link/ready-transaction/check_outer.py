"""Check the original Ready transaction, the two original Ready providers and their full Lean closure."""
import argparse
import fcntl
import json
import os
from pathlib import Path
import sys

from capture_outer import HERE, MODULE, capture
sys.path.insert(0, str(HERE.parent / 'ready-origin'))
import prepare_ready as ready
from prepare_outer import ROOT_MODULE, extend
from check_revision_pair import check_pair, source_identity
from prepare import materialize_current
from prepare_revision_call import BASE, PARENT, prepare_call
from tools.acceptance_receipts import write_json
from tools.proof_native_suite import load


def main(*, extra_view=None, module=ROOT_MODULE, kind='ready-candidate-transaction'):
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('base', 'parent', 'lock', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    if os.environ.get('SANDPROOF_ACCEPTANCE_ROLE') != 'formal':
        parser.error('use the formal proof host')
    os.umask(0o077)
    os.sched_setaffinity(0, sorted(os.sched_getaffinity(0))[:4])
    os.environ['LEAN_NUM_THREADS'] = '4'
    checker = load('ready_outer_checker', ready.STAGE / 'before-admission-origin/formal.py')
    source = checker.revision()
    tools = Path(os.environ.get('SANDPROOF_PROOF_TOOL_ROOT', ready.ROOT / '.tools')).resolve(strict=True)
    packages = Path(os.environ['SANDPROOF_FORMAL_PACKAGES']).resolve(strict=True)
    base, parent = args.base.resolve(strict=True), args.parent.resolve(strict=True)
    out = args.output.resolve()
    out.mkdir(mode=0o700)
    with args.lock.open('r+') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        identity = source_identity(source['commit'], source['commit'])
        fixed = json.loads((ready.ROOT / 'verification/foundations-environment.json').read_bytes())
        cfg = json.loads((ready.STAGE / 'unload-startup-source/capture-profile.json').read_bytes())['parent']
        cfg.update(namespace=PARENT, subdir=PARENT)
        write_json(out / 'pair.json', check_pair(base, parent, identity, cfg, fixed['target']))
        outer = out / 'outer'
        write_json(out / 'outer.json', capture(ready.ROOT, outer, identity, cfg, fixed, tools / 'aeneas'))
        revision, linked, project = (out / name for name in ('revision', 'parent-link', 'project'))
        base_pages, parent_pages = base / 'generated' / BASE, parent / 'generated' / PARENT
        prepare_call(base_pages, parent_pages, packages, tools / 'lean-mcp', revision, identity=identity)
        materialize_current(linked, revision, identity)
        ready.prepare(project, linked, identity, tools)
        files = extend(project, base_pages, parent_pages, outer / 'generated' / MODULE)
        if extra_view is not None:
            files = extra_view(project, out, identity, cfg, fixed, tools / 'aeneas', base_pages)
        checker.check(out, project, files, source, module=module, kind=kind)


if __name__ == '__main__':
    main()
