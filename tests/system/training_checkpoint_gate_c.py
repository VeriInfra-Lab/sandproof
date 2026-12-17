"""Exercise one whole-root Gate C mode through the original deployed roles."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
from contextlib import ExitStack
from copy import deepcopy

from pathlib import Path

from _gate_c_history_retirement import (
    GATE_C_MODES, HISTORY_MODES, confirm_after_resume, history_keeps_active_members,
    retire_while_unloaded, start_history_case,
)
from _gate_c_inflight_upload import INFLIGHT_MODE, confirm_drained, finish_upload, hold_upload
from _training_checkpoint_routes import original_running, path_id, sdk_renewal_advances
from lifecycle_unload_runtime import checked_source_records, original_process
from lifecycle_unload_scenario import PREFIX
from tools.system_acceptance import write_once
from training_checkpoint_acceptance import checkpoint_process, content, digest, require
from training_checkpoint_whole_root import (
    TIMEOUT, WHOLE_ROOT_SDK_DEFAULTS, connect, home_view, prepare_c, run_command,
    sdk_defaults, system_view,
)


def closed_token(client, workload, token):
    import httpx

    with httpx.Client(base_url=client.base_url, trust_env=False,
                      timeout=min(10, client.remaining())) as http:
        result = http.get('/files', params={'path': str(workload.root / 'marker')},
                          headers={'X-Access-Token': token})
    require(result.status_code == 401, 'old Gate C credential retained access')


def branch_witness(sdk, workload, home, value, counter=12):
    before = workload.observe(sdk)
    content(before, counter, 'twelve')
    home_view(sdk, home)
    require(sdk.files.read(branch_path(), request_timeout=TIMEOUT) == value,
            'retained branch lost its original whole-root home contents')
    require(run_command(sdk, f'cat {branch_path()}').strip() == value,
            'retained branch home differs between the default SDK command and file APIs')
    return before


def branch_path():
    return WHOLE_ROOT_SDK_DEFAULTS['workdir'] + '/.sandproof-gate-c-member'


def fork_members(saved, packages, *, distinct=False):
    client, routes, stores = saved.client, saved.routes, saved.store
    client.sequence += 1
    request = routes.request(client.sequence, dict(
        kind='fork', source=dict(kind='checkpoint', checkpoint=saved.checkpoint['checkpoint']), count=2))
    key = routes.key(request)
    require(routes.submit(request) == {'operation': key}, 'different historical Fork accepted')
    result = routes.wait(request)
    outcome = result['outcome']
    require(outcome['state'] == 'ready' and outcome['completion']['kind'] == 'forked',
            'two-branch product Fork did not publish')
    branches = [row['execution']['target']['branch'] for row in outcome['completion']['branches']]
    require(len(branches) == len(set(branches)) == 2, 'two original distinct branches required')
    prepared = stores.read_work(saved.checkpoint['checkpoint'], saved.adopted['manifest_sha256'], key, 2)
    require(prepared['completed'] == 2, 'original reader did not finish both preparations')
    members = {}
    for ordinal, branch in enumerate(branches):
        sdk = client.sdk_branch(branch)
        value = 'gate-c-original-' + str(ordinal)
        require(not sdk.files.exists(branch_path(), request_timeout=TIMEOUT), 'initial branch home is polluted')
        sdk.files.write(branch_path(), value, request_timeout=TIMEOUT)
        if distinct and ordinal:
            saved.workload.observe(sdk, 2)
        counter = 12 + 2 * ordinal if distinct else 12
        before = branch_witness(sdk, saved.workload, saved.root_b['home_content'], value, counter)
        require(before['pid'] == saved.b['pid'] and before['nonce'] == saved.b['nonce'],
                'branch did not recover the original B')
        members[branch] = dict(sdk=sdk, value=value, before=before,
                               defaults=sdk_defaults(sdk),
                               system=system_view(sdk, packages, tree=False, marker='twelve'))
    return key, members


def resume_members(saved, packages, members, revoked, evidence, upload):
    client, workload = saved.client, saved.workload
    retained = [branch for branch in members if branch not in revoked]
    home = saved.root_b['home_content']
    witnesses, clients = {}, {}
    for branch in revoked:
        client.confirm_sdk_branch_closed(branch)
    for branch in retained:
        original = members[branch]
        fresh = client.sdk_branch(branch)
        require(fresh._envd_access_token != original['sdk']._envd_access_token,
                'restored branch kept old data authority')
        counter = original['before']['counter']
        before = branch_witness(fresh, workload, home, original['value'], counter)
        after = workload.observe(fresh, 1)
        require(content(before, counter, 'twelve') == content(original['before'], counter, 'twelve')
                == content(after, counter + 1, 'twelve'), 'retained member lost its RAM nonce, PID, FD or files')
        defaults = sdk_defaults(fresh)
        system = system_view(fresh, packages, tree=False, marker='twelve')
        require(defaults == original['defaults'] and system == original['system'],
                'restored sibling changed its whole-root package or SDK-view state')
        clients[branch] = fresh
        witnesses[branch] = dict(before=before, after=after, value=original['value'], defaults=defaults,
                                 system=system, home=home)
    if upload is not None:
        for branch, witness in witnesses.items():
            witness['pre_freeze'] = members[branch]['before']
        writer, sibling = retained
        evidence['inflight_upload'] = dict(branch=writer, sibling=sibling,
            **finish_upload(client, upload, clients[writer], clients[sibling]))
    for index, branch in enumerate(retained):
        fresh = clients[branch]
        run_command(fresh, f'mv -- {branch_path()} {branch_path()}.moved && rm -- {branch_path()}.moved')
        require(not fresh.files.exists(branch_path(), request_timeout=TIMEOUT), 'member home removal failed')
        for sibling in retained[index + 1:]:
            other = clients[sibling]
            proof = witnesses[sibling]
            counter = proof['after']['counter']
            require(other.files.read(branch_path(), request_timeout=TIMEOUT) == proof['value']
                    and content(workload.observe(other), counter, 'twelve')
                    == content(proof['after'], counter, 'twelve'), 'closing one member affected its sibling')
        require(fresh.kill() is True, 'retained member did not accept its original Close')
        client.confirm_sdk_branch_closed(branch)
        closed_token(client, workload, fresh._envd_access_token)
    return retained, witnesses


def connect_resumed_parent(client, old_token, last_sdk_key=None):
    parent = connect(client, client.session)
    require(parent._envd_access_token != old_token, 'resumed parent reused captured authority')
    # Stock session Connect may renew. Read the original successor before
    # another lifecycle request uses its version.
    current = original_running(client, after_sdk_connect=True, last_sdk_key=last_sdk_key)
    return parent, dict(operation=current['operation'], current_version=current['current_version'])


def verify_sdk_resume_ack(sdk, resume, resume_version, prior, ack):
    if sdk['operation'] == resume['key']:
        require(sdk['current_version'] == resume_version and ack is None,
                'unchanged SDK connection differs from the original Resume')
        return
    last_sdk_key = None if prior is None else prior['key']
    require((prior is None or prior['session'] == resume['session'])
            and sdk['current_version'] == resume_version + 1
            and sdk_renewal_advances(resume['key'], sdk['operation'], last_sdk_key)
            and type(ack) is dict and digest(ack['authority']['sha256']),
            'SDK successor is not the next original renewal')
    original, renew = ack['resume'], ack['renew']
    for row, key, version in ((original, resume['key'], resume_version),
                              (renew, sdk['operation'], sdk['current_version'])):
        intent = row['intent']
        require(intent['request']['binding']['session'] == resume['session']
                and intent['request']['binding']['key'] == key
                and intent['accepted_version'] == version and bool(row['running']),
                'Redis running acknowledgement differs from its original operation key')
    resumed = original['intent']['request']['operation']
    renewal = renew['intent']['request']
    renewed = renewal['operation']
    require(resumed['kind'] == 'resume' and renewed['kind'] == 'renew'
            and renewed['extend_only'] is True
            and renewed['incarnation'] == resumed['target_incarnation']
            and renewal['binding']['expected'] == dict(state='version', version=resume_version)
            and renew['running']['end_at_ms'] >= renewed['end_at_ms'],
            'Redis acknowledgement is not an extension of the resumed execution')


def sdk_resume_ack(stores, resume, resume_version, sdk):
    if sdk['operation'] == resume['key']:
        return None
    [operations] = [row['operations'] for row in stores.authority()['center']['sandboxes']
                    if any(op['intent']['request']['binding']['session'] == resume['session']
                           for op in row['operations'])]
    [original] = [row for row in operations if row['intent']['accepted_version'] == resume_version]
    [renew] = [row for row in operations if row['intent']['accepted_version'] == sdk['current_version']]
    require(operations[-1] == renew, 'Redis successor is not the final running operation')
    return dict(authority=stores.last_read,
                resume=dict(intent=original['intent'], running=original['running']),
                renew=dict(intent=renew['intent'], running=renew['running']))


def resumed_execution(runtime, saved, resume, recovered, deadline):
    session = saved.client.session
    def read(conn):
        config = runtime.services.host_configs[0]
        [original] = [record['restore']['intent'] for record in checked_source_records(conn, config, deadline)
                      if record['restore'] is not None
                      and record['restore']['intent']['request']['binding']['key'] == resume['key']]
        binding, command = original['request']['binding'], original['request']['operation']
        require(binding['session'] == session and command['kind'] == 'resume'
                and command['target_incarnation'] > command['source_incarnation']
                == saved.expected['execution']['incarnation']
                and recovered['material_use_pin'] is True, 'different original Resume source or target')
        # A lifecycle Resume creates a fresh incarnation. The checkpoint
        # replacement generation is local to that incarnation and starts at one.
        return dict(target=dict(kind='original', session=session), session=session,
                    incarnation=command['target_incarnation'], generation=1)
    return saved.store.host(read)


def idle_new_checkpoint(runtime, saved, parent, parent_before, expected, packages, recovered):
    from training_checkpoint_gate_a import adoption
    from _gate_a_saved_b import verify_material_version

    client, routes, stores, workload = saved.client, saved.routes, saved.store, saved.workload
    output = runtime.root
    current = original_running(client)
    target = dict(execution=expected, version=current['current_version'])
    client.sequence += 1
    save = routes.request(client.sequence, dict(kind='checkpoint', expected=target, retention_ms=None))
    save_key = routes.key(save)
    write_once(output/'gate-c-new-save-intent.json', dict(operation=save_key, request=save))
    require(routes.submit(save) == {'operation': save_key}, 'new Save accepted a different key')
    save_view = routes.wait(save)
    terminal = save_view['outcome']
    require(terminal['state'] == 'ready' and terminal['completion']['kind'] == 'saved',
            'new Save on the resumed parent did not publish')
    checkpoint = terminal['completion']['checkpoint']
    cid = checkpoint['checkpoint']
    require(cid != saved.checkpoint['checkpoint'] and checkpoint['captured'] == expected
            and checkpoint['scope'] == saved.checkpoint['scope'] and checkpoint['save_method'] == 'physical'
            and client.read_json('GET', PREFIX + '/checkpoints/' + path_id(cid), key=client.owner_key) == checkpoint,
            'new B does not bind the resumed parent')
    save_redis = stores.center(save_key, save, save_view)
    scope = runtime.scope_profile
    material = stores.host(lambda conn: adoption(conn, Path(scope['root']), save_key, save, checkpoint,
        dict(runtime.material_binding, storage_bytes=scope['storage_bytes']), export_plan=True))
    require(material['manifest_sha256'] != saved.adopted['manifest_sha256'],
            'resumed Save reused the old B registration')
    version = stores.host(lambda conn: verify_material_version(conn, material['plan'],
        runtime.services.center_config['checkpoint_save']['whole_root_material']))
    before = workload.observe(parent)
    require(content(before, 21, 'twenty') == content(parent_before, 21, 'twenty'),
            'new Save changed the resumed parent')
    write_once(output/'gate-c-new-saved-b.json', dict(request=save, result=save_view, adoption=material,
                                                     redis=save_redis, version=version, parent=before))

    client.sequence += 1
    fork = routes.request(client.sequence, dict(kind='fork', source=dict(kind='checkpoint', checkpoint=cid), count=1))
    fork_key = routes.key(fork)
    write_once(output/'gate-c-new-fork-intent.json', dict(operation=fork_key, request=fork))
    require(routes.submit(fork) == {'operation': fork_key}, 'new Fork accepted a different key')
    view = routes.wait(fork)
    terminal = view['outcome']
    require(terminal['state'] == 'ready' and terminal['completion']['kind'] == 'forked',
            'new B Fork did not publish')
    [entry] = terminal['completion']['branches']
    branch = entry['execution']['target']['branch']
    fork_redis = stores.center(fork_key, fork, view)
    reader = stores.read_work(cid, material['manifest_sha256'], fork_key, 1)
    require(reader['completed'] == 1 and entry['execution']['target']['kind'] == 'branch'
            and entry['execution']['session'] == expected['session']
            and entry['execution']['incarnation'] == expected['incarnation']
            and original_process(recovered['source']),
            'new Fork lacks the original resumed carrier or its finished reader')
    write_once(output/'gate-c-new-fork-ready.json', dict(operation=fork_key, result=view, reader=reader))

    sdk = client.sdk_branch(branch)
    defaults = sdk_defaults(sdk)
    home = saved.root_b['home_content']
    home_view(sdk, home)
    system = system_view(sdk, packages, tree=True, marker='twenty')
    b = workload.observe(sdk)
    require(checkpoint_process(b, 21, 'twenty') == checkpoint_process(before, 21, 'twenty'),
            'new branch did not start from the new B')
    advanced = workload.observe(sdk, 1)
    require(content(advanced, 22, 'twenty') == content(b, 21, 'twenty')
            and content(workload.observe(parent), 21, 'twenty') == content(before, 21, 'twenty'),
            'new branch failed to advance independently of the resumed parent')
    require(sdk.kill() is True, 'new branch did not accept its original Close')
    client.confirm_sdk_branch_closed(branch)
    closed_token(client, workload, sdk._envd_access_token)
    settlement = stores.finish_branches(fork_key)
    return dict(save=save_key, checkpoint=cid, manifest=material['manifest_sha256'], fork=fork_key,
                reader=reader, fork_redis=fork_redis, execution=expected, branch=branch,
                before=b, after=advanced, defaults=defaults, home=home, system=system,
                closed=True, settlement=settlement)


def exercise_gate_c(runtime, saved, mode, deadline, probe):
    with ExitStack() as stack:
        return _exercise_gate_c(runtime, saved, mode, deadline, probe, stack)


def _exercise_gate_c(runtime, saved, mode, deadline, probe, stack):
    client, workload, stores = saved.client, saved.workload, saved.store
    packages = runtime.whole_root_packages
    require(mode in GATE_C_MODES and packages is not None
            and runtime.services.center_config['whole_machine_branch_lifecycle'] is True
            and stores.state()['limits']['max_executions_per_owner'] == 3,
            'original isolated whole-root Gate C assembly required')
    victim = start_history_case(runtime, saved, mode) if mode in HISTORY_MODES else None
    source = saved.source_sdk
    c = prepare_c(source, packages, workload, saved.root_b)
    home = saved.root_b['home_content']
    home_view(source, home)
    keep_members = mode != 'idle' and (victim is None or history_keeps_active_members(mode))
    fork, members = fork_members(saved, packages, distinct=mode == INFLIGHT_MODE) if keep_members else (None, {})
    before = deepcopy(runtime.runs[client.session])
    require(original_process(before['source']), 'original source VMM was not live before Unload')
    sdk_renewal = (None if client.current_acceptance == client.create_acceptance
                   else deepcopy(client.current_acceptance))
    upload = None
    if mode == INFLIGHT_MODE:
        limits = runtime.services.center_config['branching']['limits']
        first = limits['first_port']
        ports = range(first, first + limits['max_branches_per_vm'])
        writer = next(iter(members.values()))
        upload = hold_upload(stack, client, writer['sdk'], runtime.services.native_pools[0],
                             before, ports, workload.root)
    unload = client.unload(client.query(), concurrent_duplicate=True)
    unloaded = client.wait_unloaded()
    if upload is not None:
        confirm_drained(client, upload)
    physical = runtime.unload_evidence(client.session, deadline, unload['key'])
    client.assert_unloaded_facts(unloaded, physical['facts'])
    require(not original_process(before['source']), 'old VMM still consumes the original position')
    closed_token(client, workload, source._envd_access_token)
    for branch, member in members.items():
        client.confirm_sdk_branch_closed(branch)
        closed_token(client, workload, member['sdk']._envd_access_token)
    if mode == 'idle':
        require(not any(row['plan']['request']['action']['kind'] == 'fork'
                        for row in stores.state()['records']), 'idle Unload accepted a Fork')
        write_once(runtime.root/'gate-c-idle-unloaded.json', dict(unload=unload['key'], branch_operations=0, authority=stores.last_read))

    revoked = list(members)[:1] if mode == 'revoke-one' else []
    for branch in revoked:
        require(members[branch]['sdk'].kill() is True, 'suspended member Close did not commit')
    retired = None if victim is None else retire_while_unloaded(runtime, saved, victim, mode, unloaded)
    restart = runtime.restart_managers(deadline, original_unload=(unload, unloaded), sdk_renewal=sdk_renewal)
    require(client.query() == unloaded and client.read_json(
            'POST', client.path() + '/unload', key=client.owner_key, body=client.unload_request, status=202) == unload,
            'rolling manager restart changed original Unload')
    resume = client.resume(unloaded)
    resumed = client.wait_running()
    recovered = runtime.record_running(client.session, deadline, resume_acceptance=resume)
    require(recovered['context']['binding']['generation'] > before['context']['binding']['generation']
            and original_process(recovered['source']) and not original_process(before['source']),
            'original and destination physical identities do not confirm a new runtime')
    [management] = probe(runtime, recovered, client.create_acceptance['key'], deadline, initial_boot=False)
    client.assert_resume_replay(client.resume_request, resume, resumed)

    prior_renewal = restart['original_unload_operation']['sdk_renewal']
    last_sdk_key = None if prior_renewal is None else prior_renewal['key']
    parent, sdk_execution = connect_resumed_parent(client, source._envd_access_token, last_sdk_key)
    sdk_ack = sdk_resume_ack(stores, resume, resumed['current_version'], sdk_execution)
    verify_sdk_resume_ack(sdk_execution, resume, resumed['current_version'], prior_renewal, sdk_ack)
    defaults = sdk_defaults(parent)
    parent_home = home_view(parent, home)
    parent_before = workload.observe(parent)
    parent_after = workload.observe(parent, 1)
    require(content(parent_before, 20, 'twenty') == content(c['worker'], 20, 'twenty')
            == content(parent_after, 21, 'twenty'), 'resumed parent did not continue the original C worker')
    system = system_view(parent, packages, tree=True, marker='twenty')
    require(system == c['system'], 'resumed parent package/file state differs from C')
    closed_token(client, workload, source._envd_access_token)
    for member in members.values():
        closed_token(client, workload, member['sdk']._envd_access_token)

    evidence = dict(mode=mode, unload=unload, unload_facts=physical, manager_restart=restart,
                    resume=resume, resumed_version=resumed['current_version'], running=recovered,
                    parent=dict(management=management, original_source_exited=True, old_credential_closed=True,
                                before=parent_before, after=parent_after, defaults=defaults,
                                system=system, home=home, home_path=parent_home, sdk_execution=sdk_execution, sdk_ack=sdk_ack))
    if victim is not None:
        evidence['history'] = dict(victim=victim, retired=retired,
                                  resumed=confirm_after_resume(runtime, saved, victim, retired))
        if members:
            evidence['member_source'] = saved.checkpoint['checkpoint']
    elif mode == 'idle':
        expected = resumed_execution(runtime, saved, resume, recovered, deadline)
        evidence['unloaded_branch_operations'] = 0
        evidence['new_branch'] = idle_new_checkpoint(runtime, saved, parent, parent_after, expected, packages, recovered)
    if members:
        retained, witnesses = resume_members(saved, packages, members, revoked, evidence, upload)
        evidence.update(fork=fork, retained_members=retained, revoked_members=revoked,
                        old_credentials_closed=True, member_witnesses=witnesses,
                        branch_settlement=stores.finish_branches(fork))
    name = 'history' if victim is not None else ('idle' if mode == 'idle' else 'branch')
    write_once(runtime.root / f'gate-c-{name}-recovery.json', evidence)
    return evidence
