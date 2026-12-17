"""Ordinary protected append, cold readers, cutoff and cache retirement."""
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
import time

from _checkpoint_carrier_maintenance import append_carrier, cutoff, old_cache_request, retire_cache
from _retained_fork_acceptance import matrix_plan, matrix_revisions, original_saved, positive_cold, switch_managers
from _training_checkpoint_routes import path_id
from lifecycle_unload_runtime import remaining
from lifecycle_unload_scenario import PREFIX, PublicUnloadScenario
from tools.system_acceptance import private_path, write_once
from training_checkpoint_acceptance import require


def deletion_permit(bundle, key):
    adopted = bundle['adoption']
    plan = adopted['plan']
    center = bundle['redis']['record']
    disposition = center['progress']['disposition']
    manifest = list(bytes.fromhex(adopted['manifest_sha256']))
    require(center['plan']['operation'] == adopted['operation'] == plan['operation']
            and center['plan']['host'] == plan['source']['node']
            and center['progress']['state'] == 'finished' and disposition['kind'] == 'adopted'
            and disposition['manifest'] == manifest and disposition['reserved_bytes'] == adopted['adopted_bytes']
            and disposition['adoption'] and adopted['checkpoint'] == plan['checkpoint'],
            'original Save bundle does not bind the adopted material and Redis disposition')
    require(key['deployment'] == adopted['operation']['deployment']
            and key['owner'] == adopted['operation']['owner'] and key != adopted['operation'],
            'Delete operation must reuse the original owner and authority with a distinct key')
    return dict(saving_operation=adopted['operation'], host=plan['source']['node'],
                checkpoint=adopted['checkpoint'], manifest=manifest, adoption=disposition['adoption'],
                cutoff=dict(kind='deleted', operation=key))


def retire_old_checkpoint(victim, requester, output, deadline):
    from _gate_a_saved_b import verify_files

    original = victim.bundle['adoption']
    checkpoint = original['checkpoint']
    deployed = Path(original['protected_path'])
    verify_files(victim.bundle, deployed, original=True)
    write_once(output/'old-material-before-delete.json', dict(
        operation=victim.key, checkpoint=checkpoint, manifest=original['manifest_sha256'],
        seal=original['seal'], bytes=original['adopted_bytes'], files=original['plan']['files']))
    requester.client.sequence += 1
    routes = requester.routes
    request = routes.request(requester.client.sequence, dict(kind='delete', checkpoint=checkpoint))
    key = routes.key(request)
    permit = deletion_permit(victim.bundle, key)
    write_once(output/'old-delete-intent.json', dict(operation=key, request=request))
    routes.submit(request)
    view = routes.wait(request)
    require(view['outcome'] == dict(state='ready', completion=dict(kind='deleted', checkpoint=checkpoint)),
            'the original old B Delete must reach its exact terminal operation')
    write_once(output/'old-delete-result.json', view)
    while True:
        [saved] = victim.store.matching(victim.key)
        retirement = saved.get('retirement')
        if retirement is not None and retirement.get('evidence') is not None:
            break
        time.sleep(min(.05, remaining(deadline)))
    require(saved['deletion']['operation'] == key and saved['deletion']['request'] == request
            and retirement['permit'] == permit and retirement['released_bytes'] == original['adopted_bytes']
            and any(retirement['evidence']) and not os.path.lexists(deployed),
            'old B references must settle before the separate cache cutoff')

    def physical(conn):
        [(binding, removed)] = conn.execute(
            'SELECT binding, removed FROM host_checkpoint_material_retirement WHERE checkpoint=?',
            (checkpoint,)).fetchall()
        require(json.loads(binding) == permit and removed == 1, 'original B physical retirement differs')
        return hashlib.sha256(binding).hexdigest()

    host_sha = victim.store.host(physical)
    require(requester.client.call('GET', PREFIX+'/checkpoints/'+path_id(checkpoint), key=requester.client.owner_key)[0] == 404
            and routes.wait(request) == view,
            'physical B retirement must retain the original Delete key and deny public reads')
    write_once(output/'old-b-retired.json', dict(delete=view, retirement=retirement, host_sha256=host_sha))


def run_carrier_maintenance(runtime, output, deadline, report, *, upgraded_center, upgraded_host):
    from training_checkpoint_gate_a import retire_parent, save_parent
    from training_checkpoint_whole_root import guest_space

    output = private_path(output, directory=True)
    expanded_center, expanded_host = runtime.carrier_expanded
    revisions = matrix_revisions(False)
    carriers = matrix_plan(expanded_center, expanded_host, upgraded_center, upgraded_host)
    require(runtime.whole_root_packages is not None and runtime.args.cold_fork,
            'ordinary protected carrier trial requires the fixed offline package inputs')
    report.update(kind='production-whole-root-carrier-maintenance', fault_mode='separate-trial',
                  carrier_revisions=list(revisions), identity=runtime.measurement_identity())
    report['identity']['workload'] = 'single registration, protected append, old and new cold B, exact cutoff and physical cache retirement'
    names = ('save-v6', 'append-carrier', 'to-v7', 'fork-v6-n1', 'save-v7', 'to-v6', 'fork-v7-n1',
             'back-to-v7', 'retire-original')
    steps = {name: output/name for name in names}
    for directory in steps.values():
        directory.mkdir(mode=0o700)

    def capture(label, index, sequence):
        name = f'save-{label}'
        report['phase'] = name
        progress = report[name] = dict(identity=report['identity'])
        client = PublicUnloadScenario(runtime.services.sdk_url, runtime.owner_key, runtime.foreign_key,
                                      expanded_center['deployment_id'], deadline)
        saved = save_parent(runtime, client, carriers[revisions[index]], steps[name], deadline, progress,
                            sequence=sequence, home_content=f'{label}-{token_hex(16)}')
        write_once(steps[name]/'source-root-space.json', guest_space(saved.source_sdk, 'saved-before-parent-exit'))
        retire_parent(runtime, saved, deadline, progress)
        return saved

    old = capture('v6', 0, 1)
    def old_readback():
        return original_saved(old.client, old.store, old.bundle)

    report['phase'] = 'append-carrier'
    append_carrier(runtime, expanded_center, expanded_host, steps['append-carrier'], deadline, old_readback)

    def switch(saved, name, center, host, index):
        report['phase'] = name
        switch_managers(runtime, saved, steps[name], deadline, center, host, carriers[revisions[index]], phase=name)

    switch(old, 'to-v7', upgraded_center, upgraded_host, 0)
    report['phase'] = 'fork-v6-n1'
    positive_cold(runtime, old, steps['fork-v6-n1'], deadline, carriers[revisions[0]], count=1, normal_fork4=True)
    new = capture('v7', 1, old.client.sequence + 1)
    require(old.client.session != new.client.session and old.store.node == new.store.node
            and old.store.identity == new.store.identity and old.checkpoint['checkpoint'] != new.checkpoint['checkpoint'],
            'two independently saved Bs and one original placement authority required')
    switch(new, 'to-v6', expanded_center, expanded_host, 1)
    report['phase'] = 'fork-v7-n1'
    positive_cold(runtime, new, steps['fork-v7-n1'], deadline, carriers[revisions[1]], count=1, normal_fork4=True)
    switch(new, 'back-to-v7', upgraded_center, upgraded_host, 0)
    report['phase'] = 'retire-original'
    directory = steps['retire-original']
    request = old_cache_request(runtime.services.host_configs[0], old)
    old_readback()
    cutoff(runtime, request, directory, deadline, referenced=True)
    old_readback()
    retire_old_checkpoint(old, new, directory, deadline)
    cutoff(runtime, request, directory, deadline, referenced=False)
    retire_cache(runtime, request, directory, deadline)
    retained = original_saved(new.client, new.store, new.bundle)
    report['settlement'] = runtime.settlement_evidence(deadline)
    write_once(directory/'retained-b-after-retirement.json', retained)
    runtime.physical_complete = True
    report.update(saved_material_retained=True, phase='complete', complete=True)
