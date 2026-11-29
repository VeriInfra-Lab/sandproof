"""Capture the unmodified Ready reader and its base read from one Git archive."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from check_revision_pair import checked_commands, digest, generated_inventory
from prepare_transaction_capture import checked_translation, method
from probe_prepare_iterators import run
from revision_capture import BASE_ROOT, REVISION_SOURCE, REVISION_SOURCE_SHA256, configuration, declaration, regular_calls, revision_query

CONTROLLER = 'sandproof_controller_service::controller'
SNAPSHOT = BASE_ROOT.rsplit('::', 1)[0]
MEMBER = 'lifecycle_ready_candidate'
ROOT = CONTROLLER + '::ControllerJournal::' + MEMBER
RETAIN = SNAPSHOT + '::*::' + MEMBER
MODULE = 'SandproofReadyTransaction'


def profile(parent):
    base = configuration(parent, 'base-revision')
    return dict(roots=[ROOT], retained_roots=[RETAIN], include=[
        RETAIN, CONTROLLER + '::ControllerJournal', 'sandproof_controller_service::journal::Journal',
        CONTROLLER + '::transaction::CommittedWorld', *base['include']],
        opaque=base['opaque'], namespace=MODULE, subdir=MODULE)


def admit(raw, generated, cfg, target):
    ir = checked_translation(raw, cfg, target, ROOT, RETAIN)
    parent = method(ir['fun_decls'], SNAPSHOT, MEMBER)
    base = declaration(ir['fun_decls'], BASE_ROOT)
    page = MODULE + '/Funs.lean'
    functions = json.loads((generated / 'translation.json').read_bytes())['functions']
    for actual in (parent, base):
        row, = [f for f in functions if f['def_id'] == actual['def_id']]
        if (actual['item_meta']['opacity'] != 'Transparent' or set(actual['body']) != {'Structured'}
                or row['is_opaque'] or row['source']['file'] != str(REVISION_SOURCE) or row['lean_file'] != page):
            raise ValueError('expected both original transparent methods in one generated file')
    if list(regular_calls(parent['body']['Structured']['body'])).count(base['def_id']) != 1:
        raise ValueError('outer reader must call the same base_snapshot exactly once')
    revision_query(base['body']['Structured']['body'], (generated / page).read_text())
    return dict(parent=parent['def_id'], base=base['def_id'], page=page)


def capture(repo, out, identity, parent_cfg, fixed, tools):
    return capture_view(repo, out, identity, profile(parent_cfg), fixed, tools,
                        {REVISION_SOURCE: REVISION_SOURCE_SHA256}, admit)


def capture_view(repo, out, identity, cfg, fixed, tools, source_inputs, admission):
    out.mkdir(mode=0o700)
    archive = out / 'source.tar'
    with archive.open('xb') as stream:
        subprocess.run(['git', 'archive', identity['head']], cwd=repo, stdout=stream, check=True)
    if digest(archive) != identity['source_archive_sha256']:
        raise ValueError('source archive differs from Git')
    source = out / 'source'
    with tarfile.open(archive) as tar:
        tar.extractall(source, filter='data')
    for path, expected in source_inputs.items():
        if digest(source / path) != expected:
            raise ValueError('original readiness source changed: ' + str(path))
    raw, generated = out / 'actual.llbc', out / 'generated'
    selectors = [token for flag, key in (('--start-from', 'roots'), ('--start-from-if-exists', 'retained_roots'),
                                        ('--include', 'include'), ('--opaque', 'opaque'))
                 for value in cfg[key] for token in (flag, value)]
    cmds = [
        ('charon', tools / 'charon/bin/charon', 240, ['cargo', '--preset=aeneas', '--error-on-warnings',
         '--sysroot', 'default', *selectors, '--dest-file', raw, '--', '--manifest-path',
         'controller-service/Cargo.toml', '--lib', '--locked', '--offline', '--target', fixed['target']]),
        ('aeneas', tools / 'bin/aeneas', 120, ['-backend', 'lean', '-abort-on-error', '-warnings-as-errors',
         '-split-files', '-emit-json', '-namespace', cfg['namespace'], '-subdir', cfg['subdir'], '-dest', generated, raw])]
    env = dict(os.environ, CARGO_NET_OFFLINE='true', CARGO_INCREMENTAL='0', CARGO_BUILD_JOBS='4',
               CARGO_TARGET_DIR=str(out / 'target'))
    for name in ('RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS'):
        env.pop(name, None)
    rows = []
    for label, binary, seconds, flags in cmds:
        if digest(binary) != fixed[label]['binary_sha256']:
            raise ValueError('fixed tool changed: ' + label)
        rows.append(run(label, [binary, *flags], seconds, source, out, env))
        (out / 'commands.json').write_text(json.dumps(rows, indent=2) + '\n')
        if rows[-1]['exit_code'] or rows[-1]['bounded_stop']:
            raise ValueError(label + ' did not complete')
        if label == 'charon':
            ir_digest = digest(raw)
    checked_commands(out, rows, cfg, fixed['target'])
    if digest(raw) != ir_digest or digest(archive) != identity['source_archive_sha256']:
        raise ValueError('original source/IR changed during translation')
    return dict(head=identity['head'], tree=identity['tree'], complete=True, commands=rows,
                source_archive_sha256=identity['source_archive_sha256'], ir_sha256=ir_digest,
                admission=admission(raw, generated, cfg, fixed['target']), generated=generated_inventory(generated))
