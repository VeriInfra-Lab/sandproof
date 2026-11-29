"""Check the ready-origin slice against the original captures from this exact source."""
import argparse
import fcntl
import json
import os
from pathlib import Path
import sys

import prepare_ready as ready

sys.path.insert(0, str(ready.HERE.parent))
from check_revision_pair import check_pair, source_identity
from prepare import materialize_current
from prepare_revision_call import BASE, PARENT, prepare_call
from tools.acceptance_receipts import write_json
from tools.proof_native_suite import load


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('base', 'parent', 'lock', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    if os.environ.get('SANDPROOF_ACCEPTANCE_ROLE') != 'formal':
        parser.error('use the existing formal proof host')
    root = ready.ROOT
    checker = load('ready_origin_checker', ready.STAGE / 'before-admission-origin/formal.py')
    source = checker.revision()
    output = args.output.resolve()
    output.mkdir(mode=0o700)
    with args.lock.open('r+') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        identity = source_identity(source['commit'], source['commit'])
        cfg = json.loads((ready.STAGE / 'unload-startup-source/capture-profile.json').read_bytes())['parent']
        cfg.update(namespace=PARENT, subdir=PARENT)
        target = json.loads((root / 'verification/foundations-environment.json').read_bytes())['target']
        base, parent = args.base.resolve(strict=True), args.parent.resolve(strict=True)
        write_json(output / 'pair.json', check_pair(base, parent, identity, cfg, target))
        packages = Path(os.environ['SANDPROOF_FORMAL_PACKAGES']).resolve(strict=True)
        tools = Path(os.environ.get('SANDPROOF_PROOF_TOOL_ROOT', root / '.tools')).resolve(strict=True)
        revision = output / 'revision'
        prepare_call(base / 'generated' / BASE, parent / 'generated' / PARENT,
                     packages, tools / 'lean-mcp', revision, identity=identity)
        parent_view = output / 'parent-link'
        materialize_current(parent_view, revision, identity)
        project = output / 'project'
        ready.prepare(project, parent_view, identity, tools)
        files = json.loads((project / 'plan.json').read_bytes())['files']
        checker.check(output, project, files, source, module=ready.MODULE, kind='ready-origin-first-error')


if __name__ == '__main__':
    main()
