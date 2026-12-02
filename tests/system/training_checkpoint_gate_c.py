"""Exercise one whole-root Gate C mode through the original deployed roles."""
from copy import deepcopy

from _training_checkpoint_routes import original_running
from lifecycle_unload_runtime import original_process
from tools.system_acceptance import write_once
from training_checkpoint_acceptance import content, require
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


def branch_witness(sdk, workload, home, value):
    before = workload.observe(sdk)
    content(before, 12, 'twelve')
    home_view(sdk, home)
    require(sdk.files.read(branch_path(), request_timeout=TIMEOUT) == value,
            'retained branch lost its original whole-root home contents')
    require(run_command(sdk, f'cat {branch_path()}').strip() == value,
            'retained branch home differs between the default SDK command and file APIs')
    return before


def branch_path():
    return WHOLE_ROOT_SDK_DEFAULTS['workdir'] + '/.sandproof-gate-c-member'


def fork_members(saved, packages):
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
        before = branch_witness(sdk, saved.workload, saved.root_b['home_content'], value)
        require(before['pid'] == saved.b['pid'] and before['nonce'] == saved.b['nonce'],
                'branch did not recover the original B')
        members[branch] = dict(sdk=sdk, value=value, before=before,
                               defaults=sdk_defaults(sdk),
                               system=system_view(sdk, packages, tree=False, marker='twelve'))
    return key, members


def resume_members(saved, packages, members, revoked):
    client, workload = saved.client, saved.workload
    retained = [branch for branch in members if branch not in revoked]
    home = saved.root_b['home_content']
    evidence, clients = {}, {}
    for branch in revoked:
        client.confirm_sdk_branch_closed(branch)
    for branch in retained:
        original = members[branch]
        fresh = client.sdk_branch(branch)
        require(fresh._envd_access_token != original['sdk']._envd_access_token,
                'restored branch kept old data authority')
        before = branch_witness(fresh, workload, home, original['value'])
        after = workload.observe(fresh, 1)
        require(content(before, 12, 'twelve') == content(original['before'], 12, 'twelve')
                == content(after, 13, 'twelve'), 'retained member lost its RAM nonce, PID, FD or files')
        defaults = sdk_defaults(fresh)
        system = system_view(fresh, packages, tree=False, marker='twelve')
        require(defaults == original['defaults'] and system == original['system'],
                'restored sibling changed its whole-root package or SDK-view state')
        clients[branch] = fresh
        evidence[branch] = dict(before=before, after=after, value=original['value'], defaults=defaults,
                                system=system, home=home)
    for index, branch in enumerate(retained):
        fresh = clients[branch]
        run_command(fresh, f'mv -- {branch_path()} {branch_path()}.moved && rm -- {branch_path()}.moved')
        require(not fresh.files.exists(branch_path(), request_timeout=TIMEOUT), 'member home removal failed')
        for sibling in retained[index + 1:]:
            other = clients[sibling]
            proof = evidence[sibling]
            require(other.files.read(branch_path(), request_timeout=TIMEOUT) == proof['value']
                    and content(workload.observe(other), 13, 'twelve')
                    == content(proof['after'], 13, 'twelve'), 'closing one member affected its sibling')
        require(fresh.kill() is True, 'retained member did not accept its original Close')
        client.confirm_sdk_branch_closed(branch)
        closed_token(client, workload, fresh._envd_access_token)
    return retained, evidence


def connect_resumed_parent(client, old_token):
    parent = connect(client, client.session)
    require(parent._envd_access_token != old_token, 'resumed parent reused captured authority')
    # Stock session Connect may renew. Read the original successor before
    # another lifecycle request uses its version.
    current = original_running(client, after_sdk_connect=True)
    return parent, dict(operation=current['operation'], current_version=current['current_version'])


def exercise_gate_c(runtime, saved, mode, deadline, probe):
    client, workload, stores = saved.client, saved.workload, saved.store
    packages = runtime.whole_root_packages
    require(mode in ('idle', 'retain-both', 'revoke-one') and packages is not None
            and runtime.services.center_config['whole_machine_branch_lifecycle'] is True
            and stores.state()['limits']['max_executions_per_owner'] == 3,
            'original isolated whole-root Gate C assembly required')
    source = saved.source_sdk
    c = prepare_c(source, packages, workload, saved.root_b)
    home = saved.root_b['home_content']
    home_view(source, home)
    fork, members = (None, {}) if mode == 'idle' else fork_members(saved, packages)
    before = deepcopy(runtime.runs[client.session])
    require(original_process(before['source']), 'original source VMM was not live before Unload')
    unload = client.unload(client.query(), concurrent_duplicate=True)
    unloaded = client.wait_unloaded()
    physical = runtime.unload_evidence(client.session, deadline, unload['key'])
    client.assert_unloaded_facts(unloaded, physical['facts'])
    require(not original_process(before['source']), 'old VMM still consumes the original position')
    closed_token(client, workload, source._envd_access_token)
    for branch, member in members.items():
        client.confirm_sdk_branch_closed(branch)
        closed_token(client, workload, member['sdk']._envd_access_token)

    revoked = list(members)[:1] if mode == 'revoke-one' else []
    for branch in revoked:
        require(members[branch]['sdk'].kill() is True, 'suspended member Close did not commit')
    restart = runtime.restart_managers(deadline, original_unload=(unload, unloaded))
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

    parent, sdk_execution = connect_resumed_parent(client, source._envd_access_token)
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
                                system=system, home=home, home_path=parent_home, sdk_execution=sdk_execution))
    if mode == 'idle':
        require(not any(row['plan']['request']['action']['kind'] == 'fork'
                        for row in stores.state()['records']), 'idle recovery accepted a Fork')
        evidence['branch_operations'] = 0
    else:
        retained, witnesses = resume_members(saved, packages, members, revoked)
        evidence.update(fork=fork, retained_members=retained, revoked_members=revoked,
                        old_credentials_closed=True, member_witnesses=witnesses,
                        branch_settlement=stores.finish_branches(fork))
    name = 'idle' if mode == 'idle' else 'branch'
    write_once(runtime.root / f'gate-c-{name}-recovery.json', evidence)
    return evidence
