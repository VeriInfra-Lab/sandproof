"""Bind the original public Save to one cold consumer and an independently readable archive."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import hashlib
import json
from pathlib import Path
import re
import time

from _training_checkpoint_routes import path_id
from lifecycle_unload_runtime import checked_file, original_json, original_process, remaining
from lifecycle_unload_scenario import PREFIX
from tools.system_acceptance import private_path, write_once


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def workload_witness(value, step):
    require(set(value) == {'pid', 'start_ticks', 'nonce', 'counter', 'offset', 'file'}
            and all(type(value[field]) is int and value[field] > 0 for field in ('pid', 'start_ticks'))
            and type(value['nonce']) is str and re.fullmatch('[0-9a-f]{64}', value['nonce'])
            and type(value['counter']) is int and type(value['offset']) is int
            and value['counter'] == value['offset'] == step and value['file'] == 'twelve',
            'private SDK worker, RAM nonce, FD offset or marker differs')
    return value


def verify_material_version(conn, plan, material):
    """Read the original immutable version row used by a standard whole-root Save."""
    key = {field: plan[field] for field in ('template_revision','template','scope','tool')}
    identity = json.dumps(key,separators=(',',':')).encode()
    require(material['template']==key['template'] and material['tool']==key['tool'],
            'whole-root material does not name the original template and tools')
    expected = dict(key=key,format='whole_root_v1',verified_readers=[],
                    **{f:material[f] for f in ('writer_runtime','base','mount_rules','capture_policy')})
    row = conn.execute('SELECT version,retired FROM host_checkpoint_material_version WHERE identity=?',
                       (identity,)).fetchone()
    require(row is not None and row[1]==0 and json.loads(row[0])==expected,
            'original host whole-root version registration differs from the sealed writer')
    return expected



def match_saved_b(bundle, operation, source, expected_node):
    """Validate the saved evidence against the caller's separately bound original identities."""
    save, host, redis = (bundle[key] for key in ('save', 'adoption', 'redis'))
    request, view = save['request'], save['result']
    checkpoint = view['outcome']['completion']['checkpoint']
    require(bundle['kind'] == 'gate-a-public-saved-b-v1'
            and request['action']['kind'] == 'checkpoint'
            and save['acceptance'] == {'operation': operation} and view['operation'] == host['operation'] == operation
            and (request['window'], request['sequence']) == (operation['window'], operation['sequence'])
            and view['outcome']['state'] == 'ready' and view['outcome']['completion']['kind'] == 'saved',
            'original public Save operation differs')
    require(request['action']['expected']['execution'] == checkpoint['captured'] == source
            and checkpoint['save_method'] == 'physical' and host['checkpoint'] == checkpoint['checkpoint'],
            'original public Save source differs')
    raw = host['manifest_utf8'].encode()
    digest = hashlib.sha256(raw).hexdigest()
    require(digest == host['manifest_sha256'], 'adopted manifest SHA-256 differs')
    plan = json.loads(raw)
    intended = json.loads(bytes(plan['accepted_request']))
    require(plan == host['plan'] and plan['operation'] == intended['operation'] == operation
            and intended['request'] == request and intended['node'] == plan['source']['node'] == expected_node
            and intended['checkpoint'] == plan['checkpoint'] == checkpoint['checkpoint']
            and plan['scope'] == checkpoint['scope'] and plan['template_revision'] == checkpoint['template_revision']
            and all(plan['source'][field] == source[field] for field in ('session', 'incarnation', 'generation'))
            and plan['source']['capture'] == operation['sequence']
            and plan['source']['target'] == {'kind': 'root'} and plan['source']['writer'] == plan['checkpoint']
            and plan['logical_parent'] is None and plan['physical_parents'] == [],
            'original SQLite plan source, key or protected node differs')
    require(redis['operation'] == operation and redis['checkpoint'] == checkpoint['checkpoint']
            and redis['result'] == view and type(redis['pid']) is int and redis['pid'] > 0
            and type(redis['start_time_ticks']) is int and redis['start_time_ticks'] > 0,
            'original Redis query did not read the exact public Save')
    require('record' in redis, 'independent original Redis Save record required')
    record = redis['record']
    registered, progress = record['plan'], record['progress']
    adoption = progress['disposition']
    require(registered['operation'] == operation and registered['request'] == request
            and registered['host'] == expected_node and progress['state'] == 'finished'
            and progress['result_expires_at_ms'] == view['result_expires_at_ms']
            and adoption['kind'] == 'adopted' and bytes(adoption['manifest']).hex() == digest
            and adoption['reserved_bytes'] == host['adopted_bytes']
            and adoption['physical_parents'] == plan['physical_parents'],
            'independent Redis adoption differs from host bytes')
    if plan['scope']=='training-whole-root-v1':
        version = bundle['whole_root_version']
        material = bundle['whole_root_material']
        require(version['key']=={field:plan[field] for field in ('template_revision','template','scope','tool')}
                and version['format']=='whole_root_v1' and material==record['expected_whole_root']
                ==record['adopted_whole_root']
                and material['template']==plan['template'] and material['tool']==plan['tool']
                and all(material[f]==version[f] for f in ('writer_runtime','base','mount_rules','capture_policy')),
                'original Save lacks matching protected and adopted whole-root provenance')
    baseline = workload_witness(bundle['source']['sdk'], 12)
    require(bundle['source']['execution'] == source and bundle['source']['sdk_after_save'] == baseline,
            'original SDK source changed around Save')
    return checkpoint


def verify_files(bundle, directory, *, original):
    host = bundle['adoption']
    paths = private_path(directory, directory=True)
    files = host['plan']['files']
    require(2 <= len(files) <= 32 and len(host['seal']['files']) == len(files)
            and {p.name for p in paths.iterdir()} == {str(i) for i in range(len(files))}
            and sum(row['bytes'] for row in files) == host['adopted_bytes'], 'wrong adopted material inventory')
    if original:
        info = paths.stat()
        require(str(paths) == host['protected_path']
                and host['seal']['directory'] == dict(device=info.st_dev, inode=info.st_ino),
                'original protected adoption directory differs')
    for i, row in enumerate(files):
        name, kind = ('process', 'process_image') if i == 0 else (f'layer-{i - 1:02d}', 'file_layer')
        require(row['name'] == name and row['kind'] == kind, 'wrong adopted material ordinal')
        path = paths / str(i)
        observed = checked_file(path, row['bytes'], mode=0o400)
        require(observed['bytes'] == row['bytes'] and observed['sha256'] == row['sha256'],
                'adopted material SHA-256 or length differs')
        if original:
            seal = host['seal']['files'][i]
            info = path.lstat()
            require((observed['device'], observed['inode'], observed['bytes']) ==
                    (seal['device'], seal['inode'], seal['len'])
                    and divmod(info.st_mtime_ns, 10**9) == (seal['mtime'], seal['mtime_ns'])
                    and divmod(info.st_ctime_ns, 10**9) == (seal['ctime'], seal['ctime_ns']),
                    'original adopted file seal differs')
    return paths


def cold_execution(view, source):
    require(view['outcome']['state'] == 'ready'
            and view['outcome']['completion']['kind'] == 'forked',
            'formal historical Fork did not prepare and publish the cold candidate')
    [branch] = view['outcome']['completion']['branches']
    execution = branch['execution']
    require(execution['target']['kind'] == 'branch'
            and execution['session'] != source['session']
            and all(type(execution[field]) is int and execution[field] > 0
                    for field in ('incarnation', 'generation')),
            'public Fork did not publish a fresh scoped branch execution')
    # Incarnation starts at one for each new session.
    return execution


def distinct_carrier(carrier, bundle, view, execution, *, slots):
    saving, forking = bundle['save']['result']['operation'], view['operation']
    require(saving['owner'] == forking['owner'] and saving['deployment'] == forking['deployment'],
            'cold Fork changed the original public owner or deployment')
    original = bundle['source']['physical']
    old, new = original['source'], carrier['source']
    old_position, new_position = original['context']['position'], carrier['context']['position']
    old_binding, new_binding = original['context']['binding'], carrier['context']['binding']
    require(carrier['session'] == execution['session']
            and carrier['session'] != original['session']
            and old_binding['sandbox'] == original['local']['sandbox']
            and old_binding['owner'] == original['local']['owner']
            and new_binding['sandbox'] == carrier['local']['sandbox']
            and new_binding['owner'] == carrier['local']['owner']
            and carrier['local']['sandbox'] != original['local']['sandbox']
            and new['boot_id'] == old['boot_id']
            and new['resource_id'] != old['resource_id']
            and all(type(position) is int and 0 <= position < slots for position in (old_position, new_position))
            and carrier['context']['binding']['vm'] != original['context']['binding']['vm']
            and (new['pid'], new['start_time_ticks']) != (old['pid'], old['start_time_ticks']),
            'cold Fork did not use a fresh VMM in the original protected host pool')


def prove_new_carrier(carrier, bundle, view, execution, *, slots):
    distinct_carrier(carrier, bundle, view, execution, slots=slots)
    original = bundle['source']['physical']
    require(original_process(carrier['source']) and not original_process(original['source']),
            'cold Fork did not observe the new VMM live and the original parent exited')


def verify_cold_workload(witness, bundle, view, *, slots):
    execution = cold_execution(view, bundle['source']['execution'])
    require(witness['operation'] == view['operation'] and witness['execution'] == execution
            and witness['old_data_http'] == 401, 'cold SDK receipt did not bind the original branch and revoked parent credential')
    distinct_carrier(witness['carrier'], bundle, view, execution, slots=slots)
    before, after = workload_witness(witness['before'], 12), workload_witness(witness['after'], 13)
    require(before['nonce'] == after['nonce'] == bundle['source']['sdk']['nonce']
            and before['pid'] == after['pid'] == bundle['source']['sdk']['pid']
            and before['start_ticks'] == after['start_ticks'],
            'new SDK execution failed to continue the original B process state')


def consume(runtime, client, routes, workload, path, pin, key, source, original, store, deadline):
    bundle = original_json(path, 2 * 1024**2, expected_sha256=pin)
    node = runtime.services.host_configs[0]['inbox']['node']
    checkpoint = match_saved_b(bundle, key, source, node)
    require(bundle['source']['physical'] == original and not original_process(original['source']), 'original physical source retirement differs')
    verify_files(bundle, Path(bundle['adoption']['protected_path']), original=True)
    require(client.read_json('GET', PREFIX + '/checkpoints/' + path_id(checkpoint['checkpoint']),
                             key=client.owner_key) == checkpoint, 'source retirement changed the exact public B')
    require(client.call('GET', '/sandboxes/' + path_id(source['session']), key=client.owner_key)[0] == 404,
            'retired source still has a public SDK route')
    client.sequence += 1
    request = routes.request(client.sequence, dict(kind='fork', count=1,
        source=dict(kind='checkpoint', checkpoint=checkpoint['checkpoint'])))
    operation = routes.key(request)
    write_once(runtime.root / 'gate-a-cold-intent.json', dict(request=request, operation=operation,
               saved_b_sha256=pin, workload=str(workload.root)))
    write_once(runtime.root / 'gate-a-cold-acceptance.json', routes.submit(request))
    view = routes.wait(request)
    write_once(runtime.root / 'gate-a-cold-public.json', view)
    execution = cold_execution(view, source)
    redis = store.center(operation, request, view)
    [row] = store.matching(operation)
    plan = row['plan']
    require(plan['historical']['captured'] == source and plan['historical']['managed_create'] is not None
            and bytes(plan['input_manifest']).hex() == bundle['adoption']['manifest_sha256']
            and plan['input_adoption'] == bundle['redis']['record']['progress']['disposition']['adoption'],
            'Redis cold carrier did not select the exact original adopted B')
    host = store.read_work(checkpoint['checkpoint'], bundle['adoption']['manifest_sha256'], operation, 1)
    require(host['completed'] == 1 and host['evidence'] == redis['prepared'],
            'cold Fork lacks the original host preparation receipt')
    write_once(runtime.root / 'gate-a-cold-authority.json',
               dict(operation=operation, center=redis, row=row, authority=store.last_read, host=host))
    carrier = runtime.record_running(execution['session'], deadline)
    slots = runtime.services.native_pools[0]['bounded_host']['maintenance']['max_host_slots']
    prove_new_carrier(carrier, bundle, view, execution, slots=slots)
    require(client.call('GET', '/sandboxes/' + path_id(execution['session']), key=client.owner_key)[0] == 404,
            'managed cold carrier exposed an independent public SDK route')
    ident = execution['target']['branch']
    sandbox = client.sdk_branch(ident)
    require(sandbox._envd_access_token != client.data_token, 'cold candidate reused the original data credential')
    # Reload the old data authorization independently of the new SDK connection.
    import httpx

    with httpx.Client(base_url=client.base_url, trust_env=False, timeout=min(10, remaining(deadline))) as http:
        response = http.get('/files', params={'path': str(workload.root / 'marker')},
                            headers={'X-Access-Token': client.data_token})
    require(response.status_code == 401, 'revoked parent credential still reaches the data route')
    before = workload_witness(workload.observe(sandbox), 12)
    write_once(runtime.root / 'gate-a-cold-sdk-before.json',
               dict(operation=operation, execution=execution, carrier=carrier, before=before, old_data_http=401))
    def record_advance(token):
        write_once(runtime.root / 'gate-a-cold-advance-intent.json',
                   dict(operation=operation, delta=1, request_token=token))

    after = workload_witness(workload.observe(sandbox, 1, record_request=record_advance), 13)
    prove_new_carrier(carrier, bundle, view, execution, slots=slots)
    witness = dict(carrier=carrier, operation=operation, execution=execution, before=before, after=after,
                   old_data_http=response.status_code)
    verify_cold_workload(witness, bundle, view, slots=slots)
    witness_path = runtime.root / 'gate-a-cold-sdk.json'
    write_once(witness_path, witness)
    witness_sha256 = bytes(checked_file(witness_path, 2 * 1024**2)['sha256']).hex()
    close = dict(operation=operation, branch=ident)
    write_once(runtime.root / 'gate-a-cold-close-intent.json', close)
    require(sandbox.kill() is True, 'original cold branch SDK revocation was not accepted')
    write_once(runtime.root / 'gate-a-cold-close-acceptance.json', close)
    client.confirm_sdk_branch_closed(ident)
    settled = store.finish_branches(operation)
    while original_process(carrier['source']):
        time.sleep(min(.05, remaining(deadline)))
    released = runtime.destroy_evidence(execution['session'], deadline)
    verify_files(bundle, Path(bundle['adoption']['protected_path']), original=True)
    require(client.read_json('GET', PREFIX + '/checkpoints/' + path_id(checkpoint['checkpoint']),
                             key=client.owner_key) == checkpoint, 'cold read changed the exact public B')
    return dict(operation=operation, saved_operation=key, saved_manifest_sha256=bundle['adoption']['manifest_sha256'],
                saved_b_sha256=pin, carrier=carrier['source'], prepared=host['evidence'],
                sdk_steps=[12, 13], sdk_sha256=witness_sha256, branch_settlement=settled, carrier_release=released)
