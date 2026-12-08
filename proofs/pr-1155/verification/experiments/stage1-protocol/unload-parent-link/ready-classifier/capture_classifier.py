"""Capture the current base reader, readiness classifier and execution origin in one unit."""
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'ready-transaction'))
from capture_outer import capture_view
from prepare_transaction_capture import checked_translation, method
from revision_capture import (
    BASE_ROOT, REVISION_SOURCE, REVISION_SOURCE_SHA256, SERVICE, configuration, declaration, regular_calls, revision_query,
)

MODULE = 'SandproofReadyClassifier'
CLASSIFIER = BASE_ROOT + '_readiness'
MODEL = SERVICE + '::model'
ORIGIN = 'current_execution_origin'
RETAIN = MODEL + '::*::' + ORIGIN
MODEL_SOURCE = 'controller-service/src/controller/lifecycle_inbox/model.rs'
SOURCES = {
    REVISION_SOURCE: REVISION_SOURCE_SHA256,
    MODEL_SOURCE: 'f67d17d3eb862d7466c486081fe509c47b06639bc524c6575b7884f026a3e3cb',
    'controller-service/src/controller/admission.rs': '53f465862c4544281d7971cde42194a4962990bcbdd2f6b01011f90798e1faf1',
}


def profile(parent):
    base = configuration(parent, 'base-revision')
    return dict(base, retained_roots=[RETAIN], namespace=MODULE, subdir=MODULE,
                include=[*base['include'], CLASSIFIER, RETAIN, 'sandproof_controller_service::controller::admission::Lifetime'])


def admit(raw, generated, cfg, target):
    ir = checked_translation(raw, cfg, target, BASE_ROOT, RETAIN)
    fns = ir['fun_decls']
    parent, classifier, origin = declaration(fns, BASE_ROOT), declaration(fns, CLASSIFIER), method(fns, MODEL, ORIGIN)
    page = MODULE + '/Funs.lean'
    mapping = json.loads((generated / 'translation.json').read_bytes())['functions']
    prefix = MODULE + '.controller.lifecycle_inbox.'
    for declaration_, suffix, path in (
            (parent, 'readiness.snapshot.base_snapshot', str(REVISION_SOURCE)),
            (classifier, 'readiness.snapshot.base_snapshot_readiness', str(REVISION_SOURCE)),
            (origin, 'model.Session.current_execution_origin', MODEL_SOURCE)):
        actual = prefix + suffix
        rows = [row for row in mapping if row['def_id'] == declaration_['def_id']]
        main, = [row for row in rows if 'loop' not in row and not row.get('parent_lean_name')]
        if (main['lean_name'] != actual or declaration_['item_meta']['opacity'] != 'Transparent'
                or set(declaration_['body']) != {'Structured'} or any(
                    r['is_opaque'] or not r['is_local'] or r['source']['file'] != path or r['lean_file'] != page
                    for r in rows)):
            raise ValueError('missing transparent original function: ' + actual)
        helpers = [r for r in rows if r is not main]
        expected = {actual + '_loop' + end: dict(id=0, pos=[0], is_body=body)
                    for end, body in [('', False), ('.body', True)]} if declaration_ is origin else {}
        if (len(helpers) != len(expected) or any(r.get('parent_lean_name') != actual for r in helpers)
                or {r['lean_name']: r.get('loop') for r in helpers} != expected):
            raise ValueError('unexpected original loop mapping: ' + actual)
    for caller, callee in ((parent, classifier), (classifier, origin)):
        if callee['def_id'] not in set(regular_calls(caller['body']['Structured']['body'])):
            raise ValueError('missing original caller-to-callee edge')
    revision_query(parent['body']['Structured']['body'], (generated / page).read_text())
    return dict(parent=parent['def_id'], classifier=classifier['def_id'], origin=origin['def_id'], page=page)


def capture(repo, out, identity, parent_cfg, fixed, tools):
    return capture_view(repo, out, identity, profile(parent_cfg), fixed, tools, SOURCES, admit)
