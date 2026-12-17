"""Exercise production Restore/Fork on one supervisor-owned protected deployment."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import argparse
from copy import deepcopy
from http.client import HTTPException
import importlib.metadata
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
from urllib.error import URLError

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from _training_checkpoint_stores import Stores, fingerprint
from _training_checkpoint_routes import CheckpointRoutes, path_id
from _training_checkpoint_workload import CheckpointWorkload
from lifecycle_unload_runtime import checked_file, original_json, original_process, remaining
from lifecycle_unload_scenario import PREFIX, PublicStatusMismatch, PublicUnloadScenario, failure_details
from tools.system_acceptance import json_file, private_path, write_once
from training_checkpoint_acceptance import (
    CASES, SDK_COMMIT, Scenario, check_fault, content, integer, operation_key, process, require,
)
from training_checkpoint_gate_a import adoption

SUPERVISOR = Path('/var/lib/sandproof-ci/supervisor')
PREPARE_FAILURE = Scenario('B', ('b12', 'saved', 'c20', 'fault', 'operation', 'c21'),
                           'restore.prepare.definitive-unavailable', result='failed')
SCENARIOS = ('session-restore', 'branch-restore', 'selection-abort', 'selection-reply-loss', 'coexistence-budget',
             'historical-fork-1', 'historical-fork-2', 'historical-fork-4',
             'fork-client-cancel', 'fork-partial-start')


def checkpoint_view(client, checkpoint):
    return client.read_json('GET', PREFIX + '/checkpoints/' + path_id(checkpoint), key=client.owner_key)


def sdk_commit():
    sdk = importlib.metadata.distribution('e2b')
    require(sdk.version == '2.51.0' and
            json.loads(sdk.read_text('direct_url.json'))['vcs_info']['commit_id'] == SDK_COMMIT,
            'original pinned SDK required')


def lease(ident):
    require(type(ident) is str and re.fullmatch('[0-9a-f]{64}', ident), 'invalid original HostLease ID')
    for marker in ('paused', 'exclusive-host'):
        require(json_file(private_path(SUPERVISOR / marker)) == {'e2e': ident},
                'original live exclusive HostLease required')


def seal_profile(runtime, client, deadline, destination, *, candidate, redis_cli, redis_cli_sha256):
    """Project the owning supervisor's actual staged roles into a private input."""
    live = client.wait_running()
    incarnation = runtime.original_create(client, live, deadline)
    observed = runtime.record_running(client.session, deadline)
    host = runtime.services.host_configs[0]
    material = host['checkpoint_save']
    redis = runtime.services.center_config['redis']
    profile = dict(candidate=candidate, lease=runtime.lease.identity, api_url=runtime.services.sdk_url,
        owner_key=client.owner_key, create=client.create_acceptance, source=observed['source'],
        expected=dict(version=live['current_version'], execution=dict(
            target=dict(kind='original', session=client.session), session=client.session,
            incarnation=incarnation, generation=1)),
        node=host['inbox']['node'], database=runtime.services.native_pools[0]['database'],
        material_root=material['root'], workload=runtime.scope_profile['workload'],
        material_policy=dict(scope=material['scope'], template=material['template'], tool=material['tool'],
                             storage_bytes=runtime.scope_profile['storage_bytes']),
        redis=dict(address=redis['address'], password=redis['password'], max_block_bytes=redis['max_block_bytes'],
                   cli=str(redis_cli), cli_sha256=redis_cli_sha256))
    private_path(destination.parent, directory=True)
    write_once(destination, profile)
    return bytes(checked_file(destination, 65536)['sha256']).hex()


class FaultWitness:
    """The owning supervisor arms and reads back its original producer barrier."""
    def __init__(self, root, deadline, case):
        self.root = private_path(root, directory=True)
        self.deadline = deadline
        self.scenario = CASES[case] if isinstance(case, str) else case

    def read(self, name):
        path = self.root / name
        while True:
            try:
                return original_json(private_path(path), 65536)
            except FileNotFoundError:
                time.sleep(min(.05, remaining(self.deadline)))

    def arm(self, key):
        expected = dict(key=key, point=self.scenario.fault)
        write_once(self.root / 'intent.json', expected)
        require(self.read('armed.json') == expected, 'supervisor armed a different operation or barrier')

    def finish(self, key):
        value = self.read('hit.json')
        check_fault(value, self.scenario, key)
        raw = checked_file(private_path(self.root / 'producer.json'), 65536)
        require(bytes(raw['sha256']).hex() == value['raw_sha256'], 'original producer receipt changed')
        return value


def attach(profile, deadline):
    accepted, expected = profile['create'], profile['expected']
    key = accepted['key']
    operation_key(key)
    client = PublicUnloadScenario(profile['api_url'], profile['owner_key'], None,
                                  key['deployment'], deadline, owner=key['owner'])
    client.session, client.window, client.sequence = accepted['session'], key['window'], key['sequence']
    client.create_acceptance = client.current_acceptance = accepted
    live = client.query()
    client.check_view(live, accepted)
    require(live['phase'] == 'running' and expected['version'] == live['current_version']
            and expected['execution']['session'] == client.session
            and expected['execution']['target'] == dict(kind='original', session=client.session)
            and expected['execution']['generation'] == 1
            and original_process(profile['source']), 'original protected Create execution required')
    return client


def submit(routes, client, action, output, label, *, fault=None, status=202,
           on_accepted=None, reply_loss_writer=None, abandoned_fork_store=None):
    client.sequence += 1
    request = routes.request(client.sequence, action)
    key = routes.key(request)
    write_once(output / (label + '-request.json'), dict(key=key, request=request))
    detached = False
    if reply_loss_writer is not None:
        require(fault is not None and abandoned_fork_store is None and status == 202
                and fault.scenario == CASES['selection-reply-loss'],
                'old writer requires the original selection reply fault')
        intent = dict(key=key, source=action['expected']['execution'], process=reply_loss_writer)
        write_once(output/'effect-writer-intent.json', intent)
        write_once(fault.root/'writer-intent.json', intent)
    if fault:
        fault.arm(key)
    submission = dict(key=key, state='accepted', status=202)
    if abandoned_fork_store is not None:
        from training_checkpoint_fork_reply_loss import abandon_fork_reply

        require(fault is None and status == 202, 'isolated stock Fork required')
        loss = abandon_fork_reply(routes, request, abandoned_fork_store)
        submission.update(state='reply-abandoned', status=None, reply_loss=loss)
    elif status == 202:
        try:
            routes.submit(request)
        except PublicStatusMismatch as error:
            if error.actual != 500:
                raise
            detached = True
            submission.update(state='reply-unknown', status=error.actual)
        except (OSError, URLError, HTTPException) as error:
            detached = True
            submission.update(state='reply-unknown', status=None, error=type(error).__name__)
    else:
        require(client.call('POST', routes.path(request), key=client.owner_key, body=request)[0] == status,
                'unexpected original admission status')
        require(client.call('GET', routes.query_path(request), key=client.owner_key)[0] == 404,
                'refused request has a public operation')
        submission.update(state='rejected', status=status)
        write_once(output / (label + '-submission.json'), submission)
        return request, None
    write_once(output / (label + '-submission.json'), submission)
    if reply_loss_writer is not None:
        require(submission['state'] == 'reply-unknown',
                'selection reply-loss case received the original successful reply')
    if on_accepted:
        on_accepted(key)
    view = routes.wait(request, awaiting_acceptance=detached)
    write_once(output / (label + '-view.json'), view)
    return request, view


def replay(routes, client, request, view):
    require(routes.submit(request) == {'operation': routes.key(request)} and routes.wait(request) == view,
            'exact replay changed the original result')
    changed = deepcopy(request)
    if request['action']['kind'] == 'fork':
        changed['action']['count'] = 1 if changed['action']['count'] != 1 else 2
    else:
        changed['action']['expected']['version'] += 1
    require(client.call('POST', routes.path(changed), key=client.owner_key, body=changed)[0] == 409,
            'altered same-key replay was accepted')
    require(routes.wait(request) == view, 'altered replay changed original result')


def independent_branches(workload, client, branches, count, nonce):
    require(len(branches) == count, 'public result did not contain all children')
    ids = [item['execution']['target']['branch'] for item in branches]
    require(len(set(ids)) == count and all(item['execution']['target']['kind'] == 'branch'
                                         for item in branches), 'duplicate or invalid branch targets')
    connected = {ident: client.sdk_branch(ident) for ident in ids}
    witnesses = {}
    for ordinal, (ident, sdk) in enumerate(connected.items()):
        before, after = workload.observe(sdk), workload.observe(sdk, 1)
        require(content(before, 12, 'twelve') == content(after, 13, 'twelve')
                and before['nonce'] == nonce, 'branch is not the original saved B')
        marker = f'branch-{ordinal}'
        sdk.files.write(str(workload.root / 'marker'), marker, request_timeout=15)
        witnesses[ident] = dict(before=before, after=after, marker=marker)
    for ident, sdk in connected.items():
        row = witnesses[ident]
        require(content(workload.observe(sdk), 13, row['marker']) == content(row['after'], 13, 'twelve'),
                'another branch changed this branch state')
    return witnesses


def require_sdk_closed(client, ident):
    require(client.call('GET', '/sandboxes/' + path_id(ident), key=client.owner_key)[0] == 404,
            'retired or unpublished branch became reachable')


def require_unpublished_branches(client, branches):
    for ident in branches:
        require_sdk_closed(client, ident)
        client.confirm_sdk_branch_closed(ident)


def observe_hidden_batch(client, fault, checkpoint, count, key):
    during = fault.read('during.json')
    require(during['key'] == key and during['checkpoint'] == checkpoint
            and len(during['branches']) == count and len(set(during['branches'])) == count,
            'partial barrier names another original batch')
    require_unpublished_branches(client, during['branches'])
    write_once(fault.root/'observed-hidden.json', during)
    return during


def require_retired_token(client, workload, token):
    import httpx

    with httpx.Client(base_url=client.base_url, trust_env=False, timeout=min(10, client.remaining())) as http:
        response = http.get('/files', params={'path': str(workload.root / 'marker')},
                            headers={'X-Access-Token': token})
    require(response.status_code == 401, 'retired branch credential retained data access')


def close_branches(client, workload, branches, output, *, check_detail=True):
    for ordinal, branch in enumerate(branches):
        ident = branch['execution']['target']['branch']
        sdk = client.sdk_branch(ident)
        require(sdk.kill() is True, 'exact branch SDK revocation was not accepted')
        receipt = dict(branch=ident, old_token=401)
        if check_detail:
            require_sdk_closed(client, ident)
            receipt['sdk_hidden'] = 404
        client.confirm_sdk_branch_closed(ident)
        receipt['sdk_connect_after_kill'] = 404
        require_retired_token(client, workload, sdk._envd_access_token)
        for remaining_branch in branches[ordinal + 1:]:
            client.sdk_branch(remaining_branch['execution']['target']['branch'])
        write_once(output / f'close-{ordinal}.json', receipt)


def save_checkpoint(profile, client, routes, stores, expected, output, label):
    request, view = submit(routes, client, dict(kind='checkpoint', expected=expected, retention_ms=None),
                           output, label)
    key = routes.key(request)
    outcome = view['outcome']
    require(outcome['state'] == 'ready' and outcome['completion']['kind'] == 'saved',
            'Save did not publish a durable checkpoint')
    saved = outcome['completion']['checkpoint']
    require(saved['save_method'] == 'physical' and saved['captured'] == expected['execution']
            and checkpoint_view(client, saved['checkpoint']) == saved, 'Save published a different original source')
    record = stores.center(key, request, view)
    material = stores.host(lambda conn: adoption(conn, Path(profile['material_root']), key, request, saved,
                                                 profile['material_policy']))
    return saved, record, material


def exercise_branch_restore(profile, client, source, routes, stores, workload, parent_b, parent_material,
                            parent_c, output, *, packages=None):
    """Save a published branch, mutate it, and restore it beside an unchanged sibling."""
    cid = parent_b['checkpoint']
    require(stores.state()['limits']['max_executions_per_owner'] >= 3,
            'two historical executions and a replacement reservation are required')
    fork, fork_view = submit(routes, client, dict(kind='fork', source=dict(kind='checkpoint', checkpoint=cid),
                                                  count=2), output, 'source-fork')
    fork_key = routes.key(fork)
    fork_outcome = fork_view['outcome']
    require(fork_outcome['state'] == 'ready' and fork_outcome['completion']['kind'] == 'forked',
            'source fork did not publish its two branches')
    fork_record = stores.center(fork_key, fork, fork_view)
    fork_work = stores.read_work(cid, parent_material['manifest_sha256'], fork_key, 2)
    require(fork_work['completed'] == 2 and fork_work['evidence'] == fork_record['prepared'],
            'source fork differs from its original two host preparations')
    first, sibling = fork_outcome['completion']['branches']
    branch_id, sibling_id = (item['execution']['target']['branch'] for item in (first, sibling))
    require(branch_id != sibling_id and all(row['execution']['target'] == {'kind': 'branch', 'branch': ident}
                                            for row, ident in ((first, branch_id), (sibling, sibling_id))),
            'fork returned a different target or the same branch twice')
    original = client.sdk_branch(branch_id)
    other = client.sdk_branch(sibling_id)
    marker = str(workload.root / 'marker')
    original.files.write(marker, 'branch-twelve', request_timeout=15)
    other.files.write(marker, 'sibling-twelve', request_timeout=15)
    before = workload.observe(original)
    sibling_before = workload.observe(other)
    content(before, 12, 'branch-twelve')
    content(sibling_before, 12, 'sibling-twelve')

    saved, save_record, material = save_checkpoint(profile, client, routes, stores, first, output, 'branch-save')
    require(saved['checkpoint'] != cid, 'branch Save reused the parent checkpoint identity')
    system = {}
    if packages is None:
        branch_c = workload.advance_to_c(original)
    else:
        from training_checkpoint_whole_root import prepare_c, system_view

        system['saved'] = system_view(original, packages, tree=False, marker='twelve')
        advanced = prepare_c(original, packages, workload, {'worker': before})
        branch_c, system['advanced'] = advanced['worker'], advanced['system']
    require(content(branch_c, 20, 'twenty') == content(before, 12, 'branch-twelve'),
            'Save changed the live branch process')
    request, view = submit(routes, client, dict(kind='restore', expected=first, checkpoint=saved['checkpoint']),
                           output, 'branch-restore')
    key = routes.key(request)
    require(view['outcome']['state'] == 'ready' and view['outcome']['completion']['kind'] == 'restored',
            'branch Restore did not publish a replacement')
    current = view['outcome']['completion']['current']
    old, new = first['execution'], current['execution']
    require(new['session'] == old['session'] and new['target'] == old['target']
            and new['generation'] > old['generation'] and current['version'] > first['version'],
            'Restore changed the branch identity or reused its execution generation')
    center = stores.center(key, request, view)
    host = stores.read_work(saved['checkpoint'], material['manifest_sha256'], key, 1)
    require(host['completed'] == 1 and host['evidence'] == center['prepared'],
            'branch Restore published a different preparation than the original host')
    retirement = stores.finish_source(key, old)
    replacement = client.sdk_branch(branch_id)
    require(replacement._envd_access_token != original._envd_access_token, 'branch Restore reused the old token')
    require_retired_token(client, workload, original._envd_access_token)
    after, step = workload.observe(replacement), workload.observe(replacement, 1)
    require(content(after, 12, 'branch-twelve') == content(step, 13, 'branch-twelve')
            and after['nonce'] == before['nonce'], 'branch Restore lost saved memory, file or FD position')
    sibling_after, parent_after = workload.observe(other, 1), workload.observe(source, 1)
    require(original_process(profile['source']) and content(sibling_after, 13, 'sibling-twelve') == content(sibling_before, 12, 'sibling-twelve')
            and content(parent_after, 21, 'twenty') == content(parent_c, 20, 'twenty'),
            'branch Restore disturbed the original parent or sibling')
    if packages is not None:
        system['restored'] = system_view(replacement, packages, tree=False, marker='twelve')
        system['sibling'] = system_view(other, packages, tree=False, marker='twelve')
        system['parent'] = system_view(source, packages, tree=True, marker='twenty')
    replay(routes, client, request, view)
    close_branches(client, workload, [current, sibling], output, check_detail=False)
    settlement = stores.finish_branches(fork_key)
    require(checkpoint_view(client, cid) == parent_b and checkpoint_view(client, saved['checkpoint']) == saved,
            'closing branches changed a retained checkpoint')
    return dict(fork=fork_record, save=save_record, material=material, restore=center, host=host,
                retired=retirement, settlement=settlement, system=system, branch_before=before, branch_c=branch_c,
                restored=after, first_command=step, sibling_before=sibling_before, sibling_after=sibling_after,
                parent_before=parent_c, parent_after=parent_after)


def verify_session_restore(client, workload, stores, output, report, expected, view, key, b, *, writer_active=False):
    require(view['outcome']['state'] == 'ready' and view['outcome']['completion']['kind'] == 'restored',
            'restore did not publish the replacement')
    current = view['outcome']['completion']['current']
    old, new = expected['execution'], current['execution']
    require(new['session'] == old['session'] and new['target'] == old['target']
            and new['generation'] > old['generation'] and current['version'] > expected['version']
            and report['host']['completed'] == 1
            and report['host']['evidence'] == report['redis']['prepared'],
            'restore changed the logical target or lacked the same host preparation')
    report['source_retirement'] = stores.finish_source(key, old)
    old_token = client.data_token
    restored = client.sdk()
    require(client.data_token != old_token, 'original SDK credential was reused')
    client.assert_previous_tokens_closed()
    after = workload.observe(restored)
    identity = content(after, 12, 'twelve')
    require(after['nonce'] == b['nonce'] and (not writer_active or after['pid'] == b['pid']),
            'replacement did not restore B RAM/file/FD')
    first = workload.observe(restored, 1)
    require(content(first, 13, 'twelve') == identity, 'replacement did not continue the restored process')
    write_once(output/'restored.json', dict(after=after, first=first))

    report['old_sdk_http_status'] = 401
    return restored


def selection_reply_loss_proof(fault, hit, key, source, writer):
    raw = original_json(private_path(fault.root/'producer.json'), 65536,
                        expected_sha256=hit['raw_sha256'])
    require(raw['key'] == key and raw['point'] == hit['point'] and raw['source'] == source
            and raw['reply_dropped'] is True and integer(raw['candidate_builds'], 1, 1),
            'original committed selection did not lose its reply with one candidate')
    require(raw['writer_exit'] == dict(process=writer, gone=True)
            and raw['writer_exit']['gone'] is True,
            'original SDK writer exit was not observed')
    return dict(key=key, source=source, fault=hit, candidate_builds=1,
                writer_exit=raw['writer_exit'], reply_dropped=True)


def prove_restore_route(stores, key, request, view, manifest, prepared, source):
    """Bind the actual SQLite listener, Redis activation and same native carrier."""
    [row] = stores.matching(key)
    claim = row['restore_activation']
    permit, receipt = claim['permit'], claim['receipt']
    execution = view['outcome']['completion']['current']['execution']
    dispatch = permit['dispatch']
    require(row['plan']['request'] == dispatch['request'] == request
            and dispatch['operation'] == key and dispatch['candidate'] == execution
            and dispatch['carrier']['node'] == row['plan']['host'] == stores.node
            and bytes(dispatch['manifest']).hex() == manifest
            and receipt['permit'] == permit and bytes(permit['prepared']).hex() == prepared
            and receipt['activated'] == row['progress']['disposition']['activation']
            and all(any(bytes(receipt[field])) and len(receipt[field]) == 32
                    for field in ('activated', 'listener', 'source_revoked')),
            'original published Restore does not bind the selected B and physical listener')

    def original(conn):
        [saved] = [(op, route) for op, route in conn.execute(
            'SELECT operation, route FROM host_checkpoint_restore_sdk_route LIMIT 3')
            if json.loads(op) == key]
        return json.loads(saved[1])

    binding = stores.host(original)
    route = binding['route']
    require(route == dict(operation=key, execution=execution, port=permit['port'], listener=receipt['listener'])
            and binding['branch'] is None
            and all(binding['process'][field] == source[field]
                    for field in ('boot_id', 'pid', 'start_time_ticks')),
            'original host route does not bind the same Restore activation and VMM')
    return dict(activation_sha256=bytes(receipt['activated']).hex(),
                listener_sha256=bytes(receipt['listener']).hex(),
                original_source_revoked_sha256=bytes(receipt['source_revoked']).hex(),
                native_carrier=binding['process'], preparation_sha256=prepared)


def verify_prepare_failure(raw, key, source, c):
    """Read the actual protected 770 exchanges for one original physical failure."""
    require(raw['key'] == key, 'failure producer changed the original operation')
    cuts = (
        ('freeze', ('checkpoint_freeze_source', 'checkpoint_restore_observe'), 'source_frozen'),
        ('prepare', ('checkpoint_prepare', 'checkpoint_observe'), 'unavailable'),
        ('discard', ('checkpoint_discard', 'checkpoint_restore_observe_discarded'), 'discarded'),
        ('continue_source', ('checkpoint_continue_source', 'checkpoint_restore_observe'), 'source_continuing'),
    )
    plan = raw['freeze']['request']['plan']
    [freeze, prepare, discard, resume] = [raw[label] for label, _, _ in cuts]
    times = [item['observed_unix_ns'] for item in (freeze, prepare, discard, resume)]
    require(all(integer(at, 1) for at in times) and times == sorted(set(times)),
            'original physical Restore observations are out of order')
    for label, actions, state in cuts:
        request, reply = raw[label]['request'], raw[label]['reply']
        require(request['operation'] in actions and request['version'] == reply['version'] == 1
                and request['plan'] == reply['plan'] == plan and reply['status'] == state,
                'uncertain or different guest prepare/discard/continue effect')
    prior, after = freeze['reply'], resume['reply']
    process = prior['process']
    require(plan['runtime_id'] == source['resource_id']
            and process == freeze['request']['process'] == resume['request']['process'] == after['process']
            and process['pid'] == c['pid'] and process['start_ticks'] == c['start_ticks']
            and integer(process['pid_namespace'], 1)
            and prior['source'] == freeze['request']['source'] == resume['request']['source'] == after['source']
            and prior['receipt']['source_scope'] == after['receipt']['source_scope']
            and 'candidate' not in after['receipt'] and 'prepared' not in after['receipt'],
            'original C process or scope changed during definitive Restore failure')
    require(prepare['reply'].get('receipt') is None and discard['reply'].get('receipt') is None,
            'definitive Restore failure or discard claimed unexpected preparation evidence')
    # The Rust host hashes this canonical tuple, not the guest reply envelope.
    return dict(guest_plan_sha256=fingerprint(plan),
                refusal_sha256=fingerprint(['restore_prepare_unavailable', plan]),
                original_c_process=process, discarded=True, c_continuing=True, observed_unix_ns=times)


def verify_reopened_restore_fence(stores, key, physical, refusal_sha256):
    def read(conn):
        rows = conn.execute(
            """SELECT f.operation,f.sandbox,f.generation,f.reservation,f.source_open,r.finished,s.port,
                      b.evidence,b.issued
               FROM host_checkpoint_restore_fence f JOIN host_checkpoint_material_reader r
               ON r.operation=f.operation LEFT JOIN host_checkpoint_restore_sdk s
               ON s.operation=f.operation LEFT JOIN host_checkpoint_restore_rollback b
               ON b.operation=f.operation LIMIT 3""").fetchall()
        [original] = [row for row in rows if json.loads(row[0]) == key]
        return original[1:]

    sandbox, generation, reservation, opened, finished, port, refusal, issued = stores.host(read)
    binding = physical['context']['binding']
    require(int.from_bytes(sandbox, 'big') == binding['sandbox']
            and int.from_bytes(generation, 'big') == binding['generation']
            and len(reservation) == 32 and any(reservation) and opened == finished == 1 and port is None,
            'original C fence or B reader remains held, or a replacement SDK route was assigned')
    require(refusal == bytes.fromhex(refusal_sha256) and issued == 2,
            'SQLite rollback does not attest the same refusal and issued Continue')
    return dict(c_reopened=True, b_reader_finished=True, reservation_sha256=bytes(reservation).hex(),
                refusal_sha256=bytes(refusal).hex(), rollback_issued=issued)


def verify_failed_session_restore(client, sdk, workload, stores, output, report, expected, view, key, c,
                                  physical, fault):
    require(view['outcome'] == dict(state='failed', reason='restore_failed'),
            'physical preparation failure did not publish the original failed result')
    # Unknown POST response or an expired result never proves the physical fault.
    report['fault'] = fault.finish(key)
    raw = original_json(private_path(fault.root/'producer.json'), 65536,
                        expected_sha256=report['fault']['raw_sha256'])
    report['physical_failure'] = verify_prepare_failure(raw, key, physical['source'], c)
    require(report['host']['plans'] == [report['physical_failure']['guest_plan_sha256']],
            'physical failure refers to another original host preparation plan')
    report['source_reopened'] = verify_reopened_restore_fence(
        stores, key, physical, report['physical_failure']['refusal_sha256'])
    [row] = stores.matching(key)
    require(row.get('restore_activation') is None and not row.get('source_release')
            and report['host']['completed'] == 0,
            'definitive preparation failure left replacement activation or retired C')
    original_token = client.data_token
    original_view = client.check_view(client.query(), client.current_acceptance)
    require(original_view['phase'] == 'running' and original_view['current_version'] == expected['version'],
            'original C public session or version changed')
    continued = workload.observe(sdk, 1)
    require(content(continued, 21, 'twenty') == content(c, 20, 'twenty')
            and client.sdk()._envd_access_token == original_token
            and expected['execution']['session'] == client.session,
            'definitive failure did not preserve the original C worker, FD and credential')
    write_once(output/'source-c-continued.json', continued)
    report['original_sdk_steps'] = [20, 21]


def restore_saved_session(client, workload, stores, output, expected, checkpoint, manifest, baseline, physical,
                          report, *, fault_directory=None):
    """Continue one original, already adopted Save through the actual public Restore."""
    output.mkdir(mode=0o700)
    report['phase'] = 'source-c'
    write_once(output/'source-b.json', baseline)
    sdk = client.sdk()
    require(workload.observe(sdk) == baseline, 'Save changed the original B workload before C')
    c = workload.advance_to_c(sdk)
    require(content(c, 20, 'twenty') == content(baseline, 12, 'twelve'),
            'original C changed before Restore could accept it')
    write_once(output/'source-c.json', c)
    routes = CheckpointRoutes(client)
    cid = checkpoint['checkpoint']
    report['phase'] = 'original-effect'
    fault = FaultWitness(fault_directory, stores.deadline, PREPARE_FAILURE) if fault_directory else None
    request, view = submit(routes, client, dict(kind='restore', expected=expected, checkpoint=cid),
                           output, 'effect', fault=fault)
    key = routes.key(request)
    report.update(phase='activation', effect_key=key, redis=stores.center(key, request, view),
                  host=stores.read_work(cid, manifest, key, 1))
    if fault is None:
        verify_session_restore(client, workload, stores, output, report, expected, view, key, baseline)
        report['protected_route'] = prove_restore_route(stores, key, request, view, manifest,
                                                        report['host']['evidence'][0], physical['source'])
    else:
        verify_failed_session_restore(client, sdk, workload, stores, output, report, expected, view, key,
                                      c, physical, fault)
    replay(routes, client, request, view)
    require(checkpoint_view(client, cid) == checkpoint, 'the original B changed after Restore')
    report.update(phase='complete', complete=True)
    write_once(output/'gate-b-result.json', report)


def exercise(profile, case, deadline, output, report, fault_dir):
    client = attach(profile, deadline)
    stores = Stores(profile, deadline)
    tables = stores.host(lambda conn: {row[0] for row in conn.execute(
        "SELECT name FROM sqlite_master WHERE name IN ('host_checkpoint_material',"
        "'host_checkpoint_material_reader','host_checkpoint_preparation')")})
    require(len(tables) == 3, 'original host checkpoint preparation schema required')
    routes = CheckpointRoutes(client)
    workload = CheckpointWorkload('/work', name=profile['workload'])
    expected = profile['expected']
    fork = case.startswith(('historical-fork-', 'fork-'))
    count = int(case.rsplit('-', 1)[1]) if case.startswith('historical-fork-') else (4 if case == 'fork-partial-start' else 2)
    denied = case == 'coexistence-budget'
    limits = stores.state()['limits']
    capacity = limits['max_executions_per_owner']
    require(capacity == 1 if denied else capacity >= (count + 1 if fork else 2),
            'same-deployment execution budget does not match the selected case')
    report['execution_budget'] = capacity
    with_fault = case in ('selection-abort', 'selection-reply-loss', 'fork-partial-start', 'coexistence-budget')
    require(with_fault == (fault_dir is not None), 'exact scenario requires its original supervisor witness')
    fault = FaultWitness(fault_dir, deadline, case) if with_fault else None

    report['phase'] = 'original-save'
    source = client.sdk()
    b = workload.observe(source)
    content(b, 12, 'twelve')
    write_once(output/'source-b.json', b)
    saved, report['save'], report['material'] = save_checkpoint(
        profile, client, routes, stores, expected, output, 'save')
    c = workload.advance_to_c(source)
    require(content(c, 20, 'twenty') == content(b, 12, 'twelve'), 'original C was replaced before the scenario')
    write_once(output/'source-c.json', c)
    if case == 'branch-restore':
        report['phase'] = 'branch-restore'
        report['branch_restore'] = exercise_branch_restore(profile, client, source, routes, stores, workload,
                                                           saved, report['material'], c, output)
        report.update(phase='complete', complete=True)
        return
    cid = saved['checkpoint']
    action = (dict(kind='fork', source=dict(kind='checkpoint', checkpoint=cid), count=count) if fork
              else dict(kind='restore', expected=expected, checkpoint=cid))
    writer_handle, writer = None, None
    if case == 'selection-reply-loss':
        report['phase'] = 'old-writer-start'
        writer_handle, writer = workload.start_old_writer(source)
        process(writer)
        require(writer_handle is not None, 'original SDK writer handle is missing')
        require(content(workload.observe(source), 20, 'twenty') == content(c, 20, 'twenty'),
                'original SDK writer changed C before the selection')
    report['phase'] = 'original-effect'
    def observe_partial(key):
        report['partial_unpublished'] = observe_hidden_batch(client, fault, cid, count, key)

    abandoned_fork = case == 'fork-client-cancel'
    request, view = submit(routes, client, action, output, 'effect',
                           abandoned_fork_store=stores if abandoned_fork else None,
                           fault=fault, status=429 if denied else 202,
                           on_accepted=observe_partial if case == 'fork-partial-start' else None,
                           reply_loss_writer=writer)
    key = routes.key(request)
    report['effect_key'] = key
    report['redis'] = stores.center(key, request, view)
    report['host'] = stores.read_work(cid, report['material']['manifest_sha256'], key,
                                      0 if denied else (count if fork else 1))
    if fault:
        report['fault'] = fault.finish(key)
    if writer_handle is not None:
        report['selection_reply_loss'] = selection_reply_loss_proof(
            fault, report['fault'], key, expected['execution'], writer)
        write_once(output/'effect-selection-reply-loss.json', report['selection_reply_loss'])

    report['phase'] = 'original-result'
    if denied or case in ('selection-abort', 'fork-partial-start'):
        if not denied:
            require(view['outcome'] == dict(state='failed', reason='fork_failed' if fork else 'restore_failed'),
                    'terminal operation did not report the intended failure')
        if case == 'fork-partial-start':
            proof = fault.read('cleanup.json')
            require(proof['key'] == key and proof['checkpoint'] == cid
                    and proof['branches'] == report['partial_unpublished']['branches']
                    and integer(proof['started'], 1, count - 1)
                    and integer(proof['cleaned'], proof['started'], proof['started']),
                    'original partial launch and exact cleanup were not established')
            require_unpublished_branches(client, proof['branches'])
            report['partial'] = proof
        require(original_process(profile['source'])
                and content(workload.observe(source, 1), 21, 'twenty') == content(c, 20, 'twenty'),
                'failure did not preserve original C')
    elif fork:
        require(view['outcome']['state'] == 'ready' and view['outcome']['completion']['kind'] == 'forked',
                'fork did not publish its original ordered batch')
        branches = view['outcome']['completion']['branches']
        require(report['host']['completed'] == count and report['host']['evidence'] == report['redis']['prepared'],
                'public batch lacks the same ordered host preparations')
        children = independent_branches(workload, client, branches, count, b['nonce'])
        write_once(output/'children.json', children)
        require(original_process(profile['source'])
                and content(workload.observe(source, 1), 21, 'twenty') == content(c, 20, 'twenty'),
                'historical fork changed the live source')
        replay(routes, client, request, view)
        if abandoned_fork:
            from training_checkpoint_fork_reply_loss import verify_replay

            verified = verify_replay(stores, output, key, request, view, cid,
                                     report['material']['manifest_sha256'], count, report)
            write_once(output/'effect-replay.json', verified)
            report['fork_reply_loss'] = verified
        close_branches(client, workload, branches, output)
        report['branch_settlement'] = stores.finish_branches(key)
    else:
        restored = verify_session_restore(client, workload, stores, output, report, expected, view, key, b,
                                          writer_active=writer is not None)
        if writer_handle is not None:
            require(workload.release_old_writer(restored) == 'twelve',
                    'old SDK writer contaminated the restored marker')
            report['selection_reply_loss'].update(restored_marker='twelve', original_sdk_http_status=401)
    if view is not None and not (fork and view['outcome']['state'] == 'ready'):
        replay(routes, client, request, view)
    if writer_handle is not None:
        require(stores.center(key, request, view) == report['redis']
                and stores.read_work(cid, report['material']['manifest_sha256'], key, 1) == report['host'],
                'same-key replay changed the original selection or host preparation')
        report['selection_reply_loss']['same_key_replayed'] = True
        write_once(output/'effect-selection-reply-loss-settled.json', report['selection_reply_loss'])
    require(checkpoint_view(client, cid) == saved, 'original B became unreadable or changed')
    report.update(phase='complete', complete=True)


def main(argv=None, *, fork_reply_loss_only=False):
    parser = argparse.ArgumentParser(description=__doc__)
    destinations = ('profile', 'output')
    if fork_reply_loss_only:
        parser.set_defaults(case='fork-client-cancel', fault_directory=None)
    else:
        parser.add_argument('--case', choices=SCENARIOS, required=True)
        destinations += ('fault-directory',)
    parser.add_argument('--plan', action='store_true')
    for name in destinations:
        parser.add_argument('--' + name, type=Path)
    parser.add_argument('--profile-sha256')
    parser.add_argument('--timeout', type=int, default=600)
    args = parser.parse_args(argv)
    if args.plan:
        plan = dict(case=args.case, source='registered Create', source_state='12→Save→20',
                    redis=True, host_sqlite=True, sdk=SDK_COMMIT,
                    fault=CASES[args.case].fault if args.case in CASES else None)
        if args.case == 'fork-client-cancel':
            plan['reply_loss'] = 'confirm same-key admission while the original reply is unread, close, then query'
        print(json.dumps(plan, indent=2))
        return 0
    if not (args.profile and args.profile_sha256 and args.output and 0 < args.timeout <= 3600):
        parser.error('approved protected deployment profile, output and finite timeout required')
    require(os.geteuid() == 0, 'original protected deployment operator required')
    sdk_commit()
    profile = original_json(private_path(args.profile), 65536, expected_sha256=args.profile_sha256)
    git = ['git', '--no-optional-locks', '-c', f'safe.directory={Path(__file__).resolve().parents[2]}',
           '-C', str(Path(__file__).resolve().parents[2])]
    ids = subprocess.check_output([*git, 'rev-parse', 'HEAD', 'HEAD^{tree}'], text=True, timeout=10).splitlines()
    require(profile['candidate'] == dict(commit=ids[0], tree=ids[1])
            and not subprocess.check_output([*git, 'status', '--porcelain'], timeout=10),
            'original clean integrated candidate required')
    lease(profile['lease'])
    output = private_path(args.output, directory=True)
    require(not any(output.iterdir()), 'fresh evidence output required')
    report = dict(case=args.case, profile_sha256=args.profile_sha256, sdk_commit=SDK_COMMIT,
                  candidate=profile['candidate'], phase='admission', complete=False)
    try:
        exercise(profile, args.case, time.monotonic() + args.timeout, output, report, args.fault_directory)
        lease(profile['lease'])
    except Exception as error:
        report.update(complete=False, failure=dict(error=type(error).__name__,
                      **failure_details(error, None, report['phase'])))
    write_once(output/'gate-b-result.json', report)
    return 0 if report['complete'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
