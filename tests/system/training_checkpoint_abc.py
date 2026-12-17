"""Three standard whole-root Saves on one original execution and protected ledger."""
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
from secrets import token_hex
from types import SimpleNamespace
import time

from _gate_a_save_config import ABC_A_RETENTION_MS, ABC_RETAINED_MS, WHOLE_ROOT_SCOPE
from _gate_a_saved_b import verify_files, workload_witness
from _training_checkpoint_routes import original_running, path_id
from lifecycle_unload_runtime import remaining
from lifecycle_unload_scenario import PREFIX, PublicUnloadScenario, uint
from tools.system_acceptance import write_once
from training_checkpoint_acceptance import require
from training_checkpoint_gate_b import submit
from training_checkpoint_whole_root import (
    TIMEOUT, home_view, open_cold_slice, prepare_c, run_restore_slice,
    settle_cold_slice, verify_cold_branches,
)


def checkpoint_path(saved):
    return PREFIX + '/checkpoints/' + path_id(saved.checkpoint['checkpoint'])


def original_archive(saved):
    host = saved.bundle['adoption']
    plan = host['plan']
    redis = saved.bundle['redis']['record']['progress']['disposition']
    require(plan['scope'] == WHOLE_ROOT_SCOPE and plan['logical_parent'] is None
            and plan['physical_parents'] == redis['physical_parents'] == []
            and plan['source']['node'] == saved.store.node
            and bytes(redis['manifest']).hex() == host['manifest_sha256']
            and [row['kind'] for row in plan['files']] == ['process_image', 'file_layer'],
            'standard whole-root Save must publish its original independent material plan')
    return dict(operation=saved.key, checkpoint=host['checkpoint'], scope=plan['scope'],
                manifest=host['manifest_sha256'], adoption=bytes(redis['adoption']).hex(),
                logical_parent=plan['logical_parent'], physical_parents=plan['physical_parents'],
                files=plan['files'], source=saved.bundle['source']['execution'],
                home_content=saved.bundle['source']['home_content'])


def retirement_permit(saved, cutoff):
    archive = original_archive(saved)
    return dict(saving_operation=saved.key, host=saved.store.node, checkpoint=archive['checkpoint'],
                manifest=list(bytes.fromhex(archive['manifest'])),
                adoption=list(bytes.fromhex(archive['adoption'])), cutoff=cutoff)


def retirement_digest(binding, adopted_bytes):
    # SQLite stores exactly the Rust retirement struct JSON. Bind that original
    # serialization to the remaining field of CheckpointMaterialRetired.
    encoded = b'{"retirement":' + binding + b',"released_bytes":' + str(adopted_bytes).encode() + b'}'
    return hashlib.sha256(encoded).digest()


def verify_redis_retirement(row, permit, request, adopted_bytes):
    result = row.get('retirement')
    if result is None or result.get('evidence') is None:
        return None
    evidence = result['evidence']
    deletion = row.get('deletion')
    require(result['permit'] == permit and result['released_bytes'] == adopted_bytes
            and len(evidence) == 32 and any(evidence)
            and ((deletion is None) if request is None else (
                deletion is not None and deletion['request'] == request
                and deletion['operation'] == permit['cutoff']['operation'])),
            'Redis retirement differs from the original cutoff or charge')
    return result


def material_before_retirement(saved):
    host = saved.bundle['adoption']
    directory = verify_files(saved.bundle, Path(host['protected_path']), original=True)
    blocks = sum(path.stat().st_blocks * 512 for path in directory.iterdir())
    require(blocks > 0, 'original adopted files must occupy physical blocks')
    return directory, blocks


def retire_saved(saved, output, deadline, *, expiry_material=None):
    host = saved.bundle['adoption']
    checkpoint = host['checkpoint']
    directory, blocks = expiry_material if expiry_material is not None else material_before_retirement(saved)
    # Check the original adopted plan before sending a public Delete.
    original_archive(saved)
    request = None
    expire = expiry_material is not None
    if expire:
        cutoff = dict(kind='expired', at_ms=saved.checkpoint['checkpoint_expires_at_ms'])
    else:
        request, view = submit(saved.routes, saved.client, dict(kind='delete', checkpoint=checkpoint),
                               output, 'delete')
        require(view['outcome'] == dict(state='ready', completion=dict(kind='deleted', checkpoint=checkpoint)),
                'original public Delete did not reach its exact terminal result')
        cutoff = dict(kind='deleted', operation=view['operation'])
    permit = retirement_permit(saved, cutoff)
    write_once(output/'retirement-intent.json', dict(permit=permit, request=request, allocated_bytes=blocks))
    while True:
        [row] = saved.store.matching(saved.key)
        result = verify_redis_retirement(row, permit, request, host['adopted_bytes'])
        if result is not None:
            break
        time.sleep(min(.1, remaining(deadline)))

    def original_sql(connection):
        [(binding, removed)] = connection.execute(
            'SELECT binding, removed FROM host_checkpoint_material_retirement WHERE checkpoint=?',
            (checkpoint,)).fetchall()
        require(json.loads(binding) == permit and removed == 1,
                'SQLite has not retired the exact original material')
        require(bytes(result['evidence']) == retirement_digest(binding, host['adopted_bytes']),
                'Redis confirmation does not bind the original host retirement receipt')
        return hashlib.sha256(binding).hexdigest()

    host_sha = saved.store.host(original_sql)
    [reopened] = saved.store.matching(saved.key)
    require(verify_redis_retirement(reopened, permit, request, host['adopted_bytes']) == result
            and saved.store.host(original_sql) == host_sha and not os.path.lexists(directory),
            'the original retirement did not remain stable on independent readback')
    if expire:
        require(time.time_ns() // 1_000_000 >= cutoff['at_ms'], 'physical retirement preceded A expiry')
    status = saved.client.call('GET', checkpoint_path(saved), key=saved.client.owner_key)[0]
    require(status == 404, 'public read still accepted a retired material')
    receipt = dict(retirement=result, host_sha256=host_sha, directory_absent=True,
                   public_status=status, original_allocated_bytes=blocks,
                   observed_unix_ns=time.time_ns())
    write_once(output/'retired.json', receipt)
    return receipt


def refresh_request_window(client):
    """Read the owner's current window before building a new post-cutoff operation."""
    current = client.read_json('GET', PREFIX + '/request-window', key=client.owner_key)
    require(type(current) is dict and set(current) == {'window'}
            and uint(current['window'], positive=True), 'invalid public request window')
    client.window = current['window']


def cold_fork(runtime, saved, output, deadline):
    client, routes, store, bundle, workload = saved.client, saved.routes, saved.store, saved.bundle, saved.workload
    view, _branches, carrier, reader = open_cold_slice(
        runtime, client, routes, store, bundle, output, deadline, count=1)
    require(reader['reader_runtime_sha256'] == bytes(bundle['whole_root_material']['writer_runtime']).hex(),
            'cold Fork used a different whole-root reader')
    sandboxes = verify_cold_branches(client, view, bundle, runtime.whole_root_packages, workload, output,
                                    carrier=carrier, whole_root_scope=WHOLE_ROOT_SCOPE, count=1,
                                    home_content=bundle['source']['home_content'])
    return settle_cold_slice(runtime, client, store, workload, output, deadline, view, carrier, sandboxes)


def close_original_parent(runtime, saved, deadline, output):
    client = saved.client
    refresh_request_window(client)
    accepted = client.destroy(original_running(client))
    cleaned = client.wait_cleaned()
    physical = runtime.destroy_evidence(client.session, deadline)
    require(cleaned['phase'] == 'cleaned' and physical['original_source_exited'] is True
            and physical['position_released'] is True, 'cold-only expiry requires the exact original parent to exit')
    result = dict(source=saved.bundle['source']['execution'], request=client.destroy_request,
                  accepted=accepted, cleaned=cleaned, physical=physical, observed_unix_ns=time.time_ns())
    write_once(output/'parent-destroy.json', result)
    return result


def run_abc(runtime, deadline, report):
    from training_checkpoint_gate_a import retire_parent, save_current, save_parent

    root = runtime.root
    selection = runtime.args.whole_root_abc
    cold_only = selection == 'expiry-cold'
    mode = 'expiry' if cold_only else selection
    report.update(kind='production-standard-whole-root-abc', scope=WHOLE_ROOT_SCOPE,
                  cutoff=mode, identity=runtime.measurement_identity(), phase='save-a')
    if cold_only:
        report['parent_mode'] = 'destroy-before-cutoff'
    parent_phase = 'parent-exit' if cold_only else 'restore-b'
    directories = {name: root/name for name in ('save-a', 'save-b', 'save-c', 'retire-a', parent_phase,
                                                'fork-b', 'fork-c', 'retire-b', 'retire-c')}
    for directory in directories.values():
        directory.mkdir(mode=0o700)
    client = PublicUnloadScenario(runtime.services.sdk_url, runtime.owner_key, runtime.foreign_key,
                                  runtime.services.center_config['deployment_id'], deadline)
    a_content = 'abc-a-' + token_hex(16)
    a = save_parent(runtime, client, runtime.create_parameters(), directories['save-a'], deadline,
                    report.setdefault('save-a', dict(identity=report['identity'])), home_content=a_content,
                    retention_ms=ABC_A_RETENTION_MS if mode == 'expiry' else ABC_RETAINED_MS)
    home = home_view(a.source_sdk, a_content)
    saved = [a]
    for letter in ('b', 'c'):
        name = f'save-{letter}'
        report['phase'] = name
        content = f'abc-{letter}-' + token_hex(16)
        a.source_sdk.files.write(home, content, request_timeout=TIMEOUT)
        home_view(a.source_sdk, content)
        source = SimpleNamespace(execution=a.expected['execution'], physical=a.physical, sdk=a.source_sdk,
                                 workload=a.workload, root=dict(a.root_b, home_content=content),
                                 witness=workload_witness(a.workload.observe(a.source_sdk), 12),
                                 home_content=content)
        saved.append(save_current(runtime, client, source, directories[name], deadline,
                                  report.setdefault(name, dict(identity=report['identity'])),
                                  retention_ms=ABC_RETAINED_MS))
    _, b, c = saved
    archives = [original_archive(item) for item in saved]
    require(all(item['source'] == archives[0]['source'] for item in archives)
            and len({item['checkpoint'] for item in archives}) == 3
            and len({item['manifest'] for item in archives}) == 3
            and len({bytes(item['files'][1]['sha256']) for item in archives}) == 3
            and len({item['home_content'] for item in archives}) == 3,
            'three different complete Saves of the same original execution are required')
    for item in saved:
        require(client.read_json('GET', checkpoint_path(item), key=client.owner_key) == item.checkpoint,
                'all three original public Saves must coexist before A cutoff')
    write_once(root/'abc-original-archives.json', dict(archives=archives, cutoff=mode,
                 originally_coexistent=True, shared_checkpoint_file_layer=False))

    a_before_expiry = material_before_retirement(a) if mode == 'expiry' else None
    report['phase'] = parent_phase
    if cold_only:
        parent = close_original_parent(runtime, c, deadline, directories[parent_phase])
        require(parent['observed_unix_ns'] // 1_000_000 < a.checkpoint['checkpoint_expires_at_ms'],
                'original parent exit must precede the actual A deadline')
        report['original_source_destroy'] = parent
    else:
        live_c = prepare_c(c.source_sdk, runtime.whole_root_packages, c.workload, c.root_b)
        write_once(directories['restore-b']/'live-before-restore.json', dict(
            workload=live_c, home_content=c.bundle['source']['home_content']))
        home_view(c.source_sdk, c.bundle['source']['home_content'])
        caller = run_restore_slice(client, c.source_sdk, b.routes, b.store, b.bundle, runtime.whole_root_packages,
                                   b.workload, live_c, c.expected, c.physical, directories['restore-b'],
                                   whole_root_scope=WHOLE_ROOT_SCOPE, failure_report=report)
        content = b.bundle['source']['home_content']
        write_once(directories['restore-b']/'restored-home.json', dict(path=home_view(caller, content), content=content))
        report['same_vmm_after_restore'] = runtime.confirm_running(client.session, c.physical, deadline)
        report['original_source_destroy'] = {}
        retire_parent(runtime, c, deadline, report['original_source_destroy'])

    report['phase'] = 'retire-a'
    report['a_retirement'] = retire_saved(a, directories['retire-a'], deadline, expiry_material=a_before_expiry)
    for item in (b, c):
        require(client.read_json('GET', checkpoint_path(item), key=client.owner_key) == item.checkpoint,
                'A cutoff changed another complete archived Save')

    for letter, item in (('b', b), ('c', c)):
        name = f'fork-{letter}'
        report['phase'] = name
        refresh_request_window(client)
        report[name] = cold_fork(runtime, item, directories[name], deadline)

    require(client.call('GET', checkpoint_path(a), key=client.owner_key)[0] == 404
            and not os.path.lexists(a.bundle['adoption']['protected_path']),
            'A reappeared after cold recovery of its independent B and C peers')
    report['phase'] = 'retire-survivors'
    for letter, item in (('b', b), ('c', c)):
        refresh_request_window(client)
        report[f'{letter}_retirement'] = retire_saved(item, directories[f'retire-{letter}'], deadline)
    require(not any(Path(runtime.scope_profile['root']).iterdir()), 'A/B/C material root is not empty')
    report['settlement'] = runtime.settlement_evidence(deadline)
    runtime.physical_complete = True
    report.update(archives=archives, phase='complete', complete=True)
