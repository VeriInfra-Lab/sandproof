"""Public history retirement while the original whole-machine snapshot is Unloaded."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import hashlib
import json
import os
from pathlib import Path
import time

from _gate_c_inflight_upload import INFLIGHT_MODE
from _training_checkpoint_routes import original_running, path_id
from lifecycle_unload_runtime import remaining
from lifecycle_unload_scenario import PREFIX
from tools.system_acceptance import write_once
from training_checkpoint_acceptance import require

HISTORY_MODES = ('delete-history', 'expire-history')
GATE_C_MODES = ('idle', 'retain-both', 'revoke-one', INFLIGHT_MODE, *HISTORY_MODES)
EXPIRY_MS = 180_000


def history_keeps_active_members(mode):
    return mode in HISTORY_MODES


def new_request(saved, action):
    saved.client.sequence += 1
    return saved.routes.request(saved.client.sequence, action)


def history_path(checkpoint):
    return PREFIX + '/checkpoints/' + path_id(checkpoint)


def start_history_case(runtime, saved, mode):
    from training_checkpoint_gate_a import adoption

    client, routes, store = saved.client, saved.routes, saved.store
    expected = dict(execution=saved.expected['execution'],
                    version=original_running(client)['current_version'])
    retention = EXPIRY_MS if mode == 'expire-history' else None
    request = new_request(saved, dict(kind='checkpoint', expected=expected, retention_ms=retention))
    key = routes.key(request)
    write_once(runtime.root/'gate-c-history-save-intent.json', dict(operation=key, request=request))
    routes.submit(request)
    view = routes.wait(request)
    outcome = view['outcome']
    require(outcome['state'] == 'ready' and outcome['completion']['kind'] == 'saved',
            'second original B failed to save')
    checkpoint = outcome['completion']['checkpoint']
    cid = checkpoint['checkpoint']
    require(cid != saved.checkpoint['checkpoint'] and checkpoint['captured'] == expected['execution']
            and checkpoint['scope'] == saved.checkpoint['scope'] and checkpoint['save_method'] == 'physical'
            and client.read_json('GET', history_path(cid), key=client.owner_key) == checkpoint,
            'second B did not bind the original running source')
    scope = runtime.scope_profile
    material = store.host(lambda conn: adoption(conn, Path(scope['root']), key, request, checkpoint,
        dict(runtime.material_binding, storage_bytes=scope['storage_bytes']), export_plan=True))
    store.center(key, request, view)
    [row] = store.matching(key)
    immutable = row['progress']['disposition']
    require(material['manifest_sha256'] != saved.adopted['manifest_sha256'],
            'victim and survivor share a material registration')
    if retention is not None:
        require(row['plan']['checkpoint_expires_at_ms'] == checkpoint['checkpoint_expires_at_ms'],
                'public expiry differs from the accepted source expiry')
    record = dict(save=key, view=view, checkpoint=checkpoint, manifest=material['manifest_sha256'],
                  bytes=material['adopted_bytes'], host=store.node,
                  material_path=material['protected_path'], adoption=immutable['adoption'])
    write_once(runtime.root/'gate-c-history-victim.json', record)
    return record


def assert_history_visibility(saved, victim, *, visible):
    client = saved.client
    cid = victim['checkpoint']['checkpoint']
    if visible:
        require(client.read_json('GET', history_path(cid), key=client.owner_key) == victim['checkpoint'],
                'victim was already invisible before the confirmed Unloaded interval')
    else:
        require(client.call('GET', history_path(cid), key=client.owner_key)[0] == 404,
                'retired B is publicly visible')
    survivor = client.read_json('GET', history_path(saved.checkpoint['checkpoint']), key=client.owner_key)
    require(survivor == saved.checkpoint, 'unrelated original B was affected')


def check_retirement(conn, cid, permit):
    rows = conn.execute(
        'SELECT binding, removed FROM host_checkpoint_material_retirement WHERE checkpoint=?', (cid,)
    ).fetchall()
    require(len(rows) == 1 and rows[0][1] == 1 and json.loads(rows[0][0]) == permit,
            'SQLite did not record the original material retirement')
    return hashlib.sha256(rows[0][0]).hexdigest()


def reject_retired_fork(saved, victim, request=None):
    cid = victim['checkpoint']['checkpoint']
    client, routes, store = saved.client, saved.routes, saved.store
    if request is None:
        request = new_request(saved, dict(kind='fork', count=1, source=dict(kind='checkpoint', checkpoint=cid)))
    key = routes.key(request)
    require(client.call('POST', routes.path(request), key=client.owner_key, body=request)[0] == 404
            and client.call('GET', routes.query_path(request), key=client.owner_key)[0] == 404,
            'retired B acquired public Fork authority')
    center = store.center(key, request, None)
    reader = store.read_work(cid, victim['manifest'], key, 0)
    require(center == dict(matching=0) and reader == dict(readers=0, plans=[]),
            'refused Fork left center or host work')
    return dict(checkpoint=cid, operation=key, request=request, status=404, center=center, reader=reader)


def retire_while_unloaded(runtime, saved, victim, mode, unloaded):
    client, routes, store = saved.client, saved.routes, saved.store
    cid = victim['checkpoint']['checkpoint']
    require(unloaded['phase'] == 'unloaded' and client.query() == unloaded,
            'history retirement requires the original public Unloaded view')
    asserted_live_ms = time.time_ns() // 1_000_000
    assert_history_visibility(saved, victim, visible=True)
    write_once(runtime.root/'gate-c-history-unloaded-live.json', dict(
        checkpoint=cid, observed_ms=asserted_live_ms, unloaded=unloaded))
    delete = None
    if mode == 'delete-history':
        request = new_request(saved, dict(kind='delete', checkpoint=cid))
        key = routes.key(request)
        write_once(runtime.root/'gate-c-history-delete-intent.json', dict(operation=key, request=request))
        routes.submit(request)
        view = routes.wait(request)
        require(view['outcome'] == dict(state='ready', completion=dict(kind='deleted', checkpoint=cid)),
                'original Delete did not commit ready/deleted')
        delete = dict(operation=key, request=request, view=view)
        cutoff = dict(kind='deleted', operation=key)
    else:
        at_ms = victim['checkpoint']['checkpoint_expires_at_ms']
        require(asserted_live_ms < at_ms, 'expiry preceded the confirmed Unloaded interval')
        cutoff = dict(kind='expired', at_ms=at_ms)
    permit = dict(saving_operation=victim['save'], host=victim['host'], checkpoint=cid,
                  manifest=list(bytes.fromhex(victim['manifest'])), adoption=victim['adoption'], cutoff=cutoff)

    while True:
        [row] = store.matching(victim['save'])
        retirement = row.get('retirement')
        if retirement is not None and retirement.get('evidence') is not None:
            break
        time.sleep(min(.05, remaining(store.deadline)))
    expected_delete = None if delete is None else delete['operation']
    stored_delete = row.get('deletion')
    require(retirement['permit'] == permit and retirement['released_bytes'] == victim['bytes']
            and any(retirement['evidence'])
            and (stored_delete or {}).get('operation') == expected_delete
            and (delete is None or stored_delete['request'] == delete['request'])
            and not os.path.lexists(victim['material_path']),
            'logical cutoff did not retire the exact original material')
    authority = store.last_read
    host = store.host(lambda conn: check_retirement(conn, cid, permit))
    require(client.query() == unloaded, 'parent left Unloaded before B retirement was settled')
    assert_history_visibility(saved, victim, visible=False)
    evidence = dict(unloaded=unloaded, cutoff=cutoff, delete=delete, retirement=retirement,
                    host_retirement_sha256=host, authority=authority)
    if mode == 'expire-history':
        observed_ms = time.time_ns() // 1_000_000
        require(observed_ms >= cutoff['at_ms'], 'retirement was observed before the natural cutoff')
        evidence['observed_ms'] = observed_ms
    if history_keeps_active_members(mode):
        evidence['refused_fork'] = reject_retired_fork(saved, victim)
        require(client.query() == unloaded, 'parent left Unloaded during the refused Fork')
    write_once(runtime.root/'gate-c-history-retired-unloaded.json', evidence)
    return evidence


def confirm_after_resume(runtime, saved, victim, retirement):
    client, routes, store = saved.client, saved.routes, saved.store
    running = original_running(client)
    assert_history_visibility(saved, victim, visible=False)
    cid = victim['checkpoint']['checkpoint']
    old_refusal = retirement.get('refused_fork')
    if old_refusal is not None:
        require(reject_retired_fork(saved, victim, old_refusal['request']) == old_refusal,
                'the original refused Fork key changed after Resume')
    fresh_refusal = reject_retired_fork(saved, victim)
    permit = retirement['retirement']['permit']
    [row] = store.matching(victim['save'])
    require(row['retirement'] == retirement['retirement']
            and not os.path.lexists(victim['material_path'])
            and store.host(lambda conn: check_retirement(conn, cid, permit)) == retirement['host_retirement_sha256'],
            'Resume changed the original durable material retirement')
    delete = retirement['delete']
    if delete is not None:
        require(routes.submit(delete['request']) == {'operation': delete['operation']}
                and routes.wait(delete['request']) == delete['view'], 'original Delete replay changed after Resume')
    evidence = dict(fresh_refusal, running=running, survivor=saved.checkpoint)
    if old_refusal is not None:
        evidence['refused_fork_replay'] = old_refusal
    write_once(runtime.root/'gate-c-history-after-resume.json', evidence)
    return evidence


def consume_survivor(runtime, saved, deadline):
    from _retained_fork_acceptance import original_saved
    from training_checkpoint_whole_root import open_cold_slice, settle_cold_slice, verify_cold_branches
    from _gate_a_saved_b import prove_new_carrier

    output = runtime.root/'gate-c-history-survivor'
    output.mkdir(mode=0o700)
    client, routes, store, bundle, workload = saved.client, saved.routes, saved.store, saved.bundle, saved.workload
    view, [execution], carrier, reader = open_cold_slice(
        runtime, client, routes, store, bundle, output, deadline, count=1)
    prove_new_carrier(carrier, bundle, view, execution, slots=1)
    require(reader['reader_runtime_sha256'] == bytes(bundle['whole_root_material']['writer_runtime']).hex(),
            'surviving original B did not select its sealed reader')
    branches = verify_cold_branches(client, view, bundle, runtime.whole_root_packages, workload, output,
        carrier=carrier, whole_root_scope=saved.checkpoint['scope'], count=1, home_content=saved.root_b['home_content'])
    settlement = settle_cold_slice(runtime, client, store, workload, output, deadline, view, carrier, branches)
    original_saved(client, store, bundle)
    return dict(checkpoint=saved.checkpoint['checkpoint'], operation=view['operation'],
                branch=execution, reader=reader, settlement=settlement)


def verify_history(run, recovery, summary):
    """Bind the independent review to the original phase records and SQLite."""
    from contextlib import closing
    import sqlite3

    from tools.system_acceptance import json_file, private_path
    from training_checkpoint_acceptance import content

    names = ('victim', 'unloaded-live', 'retired-unloaded', 'after-resume', 'survivor')
    paths = [private_path(run/f'gate-c-history-{name}.json') for name in names]
    victim, live, retired, after, survivor = [json_file(path, limit=4*1024**2) for path in paths]
    checkpoint = victim['checkpoint']
    cid, old = checkpoint['checkpoint'], survivor['checkpoint']
    unloaded, running = live['unloaded'], after['running']
    save_key, resume_key = victim['save'], recovery['resume']['key']
    permit = retired['retirement']['permit']
    require(recovery['history'] == dict(victim=victim, retired=retired, resumed=after)
            and summary['gate_c_history_survivor'] == survivor
            and cid != old == after['survivor']['checkpoint'] == summary['host_adoption']['checkpoint']
            and live['checkpoint'] == after['checkpoint'] == permit['checkpoint'] == cid
            and unloaded == retired['unloaded']
            and unloaded['phase'] == 'unloaded' and unloaded['operation'] == recovery['unload']['key']
            and running['phase'] == 'running' and running['operation'] == recovery['parent']['sdk_execution']['operation']
            and save_key == permit['saving_operation'] and permit['host'] == victim['host']
            and victim['view']['operation'] == save_key
            and victim['view']['outcome'] == dict(state='ready', completion=dict(kind='saved', checkpoint=checkpoint))
            and bytes(permit['manifest']).hex() == victim['manifest']
            and permit['adoption'] == victim['adoption']
            and retired['retirement']['released_bytes'] == victim['bytes']
            and any(retired['retirement']['evidence'])
            and after['status'] == 404 and after['center'] == dict(matching=0)
            and after['reader'] == dict(readers=0, plans=[])
            and after['request']['action'] == dict(kind='fork', count=1, source=dict(kind='checkpoint', checkpoint=cid))
            and save_key['sequence'] < unloaded['operation']['sequence'] < resume_key['sequence']
                 < after['operation']['sequence'] < survivor['operation']['sequence'],
            'history cutoff or surviving Fork did not bind the original operation sequence')
    cutoff, deletion = retired['cutoff'], retired['delete']
    require(permit['cutoff'] == cutoff, 'retirement changed the original cutoff')
    refused = retired['refused_fork']
    require(refused == after['refused_fork_replay']
            and refused['checkpoint'] == cid and refused['status'] == 404
            and refused['center'] == dict(matching=0) and refused['reader'] == dict(readers=0, plans=[])
            and refused['request']['action'] == after['request']['action']
            and unloaded['operation']['sequence'] < refused['operation']['sequence'] < resume_key['sequence'],
            'retired B did not preserve the same failed Fork across Resume')
    if recovery['mode'] == 'delete-history':
        require(deletion is not None and cutoff == dict(kind='deleted', operation=deletion['operation'])
                and deletion['view']['operation'] == deletion['operation']
                and deletion['view']['outcome'] == dict(state='ready', completion=dict(kind='deleted', checkpoint=cid))
                and unloaded['operation']['sequence'] < deletion['operation']['sequence'] < refused['operation']['sequence'],
                'Delete did not settle during the original Unloaded interval')
        paths.append(private_path(run/'gate-c-history-delete-intent.json'))
    else:
        require(deletion is None and cutoff == dict(kind='expired', at_ms=checkpoint['checkpoint_expires_at_ms'])
                and live['observed_ms'] < cutoff['at_ms'] <= retired['observed_ms'],
                'expiry was not the original natural cutoff')
    db = private_path(run/'db/controller.db')
    with closing(sqlite3.connect(db.as_uri() + '?mode=ro', uri=True, timeout=2)) as conn:
        require(check_retirement(conn, cid, permit) == retired['host_retirement_sha256'],
                'independent SQLite retirement readback changed')
    material = run/'checkpoint-materials'/('adopted-' + victim['manifest'])
    require(not os.path.lexists(material), 'original retired material reappeared')
    directory = private_path(run/'gate-c-history-survivor', directory=True)
    paths.extend(private_path(directory/name) for name in (
        'cold-fork-request.json', 'cold-authority.json', 'branch-0.json', 'cold-resource-settlement.json'))
    request, authority, branch, settlement = [json_file(path, limit=4*1024**2) for path in paths[-4:]]
    require(request['key'] == survivor['operation'] == settlement['operation']
            and request['request']['action'] == dict(kind='fork', count=1, source=dict(kind='checkpoint', checkpoint=old))
            and authority['host'] == survivor['reader'] and survivor['reader']['completed'] == 1
            and settlement['branch_settlement']['historical_executions'] == 0
            and settlement['settlement'] == survivor['settlement']
            and branch['sdk_defaults']['uid'] > 0
            and content(branch['before'], 12, 'twelve') == content(branch['after'], 13, 'twelve'),
            'surviving B lacks the original default-SDK Fork and its physical settlement')
    return paths
