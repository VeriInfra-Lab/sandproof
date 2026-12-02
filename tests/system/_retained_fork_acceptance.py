"""Same-deployment selection and cold partial-Fork acceptance checks."""
from copy import deepcopy
import hashlib
from pathlib import Path

from _gate_a_saved_b import match_saved_b, verify_files
from _hot_fanout_config import descriptor_digest
from _training_checkpoint_routes import path_id
from lifecycle_unload_runtime import original_process
from lifecycle_unload_scenario import PREFIX
from training_checkpoint_gate_b import FaultWitness, replay, require_sdk_closed, submit
from training_checkpoint_whole_root import connect, require
from tools.system_acceptance import write_once


def carrier_map(config):
    """Check whole Create inputs against the actual catalog, not just version labels."""
    saves = config['checkpoint_save']
    history = saves['historical_fork']
    catalog = config['templates']['templates']
    registrations = config['template_registrations']
    registered = config['branching']['template_revisions']
    profiles = [history['cold_create'], *history.get('retained_cold_creates', [])]
    result = {}
    for profile in profiles:
        revision = profile['template_revision']
        require(revision not in result and registered.count(revision) == 1,
                'each eligible carrier needs one registered revision')
        candidates = [row for row in catalog if f"{row['template_id']}-{row['revision']}" == revision]
        require(len(candidates) == 1, 'eligible revision needs one actual template descriptor')
        [binding] = candidates
        shape = binding['resources']
        require(registrations.count(dict(revision=revision, template_id=binding['template_id'])) == 1
                and binding['owner'] == saves['isolated_validation']['tenant']
                and profile['template_digest'] == list(descriptor_digest(binding))
                and profile['resources'] == dict(instances=1, cpu=shape['cpu_count'],
                    memory_bytes=shape['host_memory_bytes'], disk_bytes=shape['disk_bytes']),
                'eligible carrier differs from its registered owner, digest or resources')
        result[revision] = profile
    saved = result.get(saves['revision'])
    require(saved is not None and saved['template_digest'] == saves['isolated_validation']['descriptor_digest'],
            'active Save writer has no exact cold carrier')
    return result


def selection_plan(original, upgraded):
    """Prior enrollment fixes the set of carrier Create parameters across restart."""
    before, after = carrier_map(original), carrier_map(upgraded)
    require(len(before) >= 2 and before == after, 'upgrade must preserve the admitted exact carrier set')
    old_save, next_save = (config['checkpoint_save'] for config in (original, upgraded))
    old_default, next_default = (save['historical_fork']['cold_create']['template_revision']
                                 for save in (old_save, next_save))
    require(old_default == old_save['revision'] and old_default != next_default,
            'original Save writer must move from the default to a retained carrier')
    for field in ('deployment_id', 'templates', 'template_registrations', 'nodes', 'redis',
                  'branching', 'bind', 'credentials', 'tenants', 'bounds'):
        require(original[field] == upgraded[field], f'original protected {field} changed across the upgrade')
    require(old_save['historical_fork']['trust_domain'] == next_save['historical_fork']['trust_domain'],
            'upgrade changed the historical Fork trust domain')
    return before[old_default]


def wrong_retained_descriptor(upgraded, retained):
    bad = deepcopy(upgraded)
    plans = bad['checkpoint_save']['historical_fork']['retained_cold_creates']
    [wrong] = [item for item in plans if item == retained]
    wrong['template_digest'][0] ^= 1
    return bad


def selected_create(audit, key, expected):
    """Read the real managed Create from the original center's offline audit."""
    [create] = [item['create'] for item in audit['sandboxes']
                if item['create']['binding']['key'] == key]
    require(all(create[field] == expected[field] for field in
                ('template_revision', 'template_digest', 'resources', 'timeout_ms', 'max_lifetime_ms'))
            and create['options_sha256'] == hashlib.sha256(bytes(expected['options'])).hexdigest(),
            'original managed Create used a different registered carrier')
    return {field: create[field] for field in ('binding', 'template_revision', 'template_digest',
                                                'resources', 'options_sha256')}


def original_saved(client, store, bundle):
    key = bundle['save']['acceptance']['operation']
    checkpoint = match_saved_b(bundle, key, bundle['source']['execution'], store.node)
    require(not original_process(bundle['source']['physical']['source']), 'original parent VMM still running')
    require(client.read_json('GET', PREFIX+'/checkpoints/'+path_id(checkpoint['checkpoint']),
                             key=client.owner_key) == checkpoint, 'original published B changed')
    verify_files(bundle, Path(bundle['adoption']['protected_path']), original=True)
    return checkpoint


def require_unpublished(client, branches):
    from e2b.exceptions import SandboxNotFoundException

    for ident in branches:
        require_sdk_closed(client, ident)
        try:
            connect(client, ident)
        except SandboxNotFoundException:
            continue
        raise ValueError('original SDK Connect could reach an unpublished branch')


def partial_cold(runtime, client, routes, store, bundle, output, deadline, fault_directory, *, ordinal, count, runtime_digest):
    """Only a real producer can arm this operation. No synthetic fault fallback."""
    require((ordinal, count) == (2, 4), 'current producer contract is first-start / second-failure, N=4')
    checkpoint = original_saved(client, store, bundle)
    cid, manifest = checkpoint['checkpoint'], bundle['adoption']['manifest_sha256']
    require(store.state()['limits']['max_executions_per_owner'] >= count,
            'protected execution budget must admit all four candidates')
    fault = FaultWitness(fault_directory, deadline, 'fork-partial-start')
    action = dict(kind='fork', source=dict(kind='checkpoint', checkpoint=cid), count=count)
    def hidden(key):
        during = fault.read('during.json')
        branches = during['branches']
        require(during['key'] == key and during['checkpoint'] == cid
                and len(branches) == count and len(set(branches)) == count,
                'partial barrier names a different original ordered batch')
        require_unpublished(client, branches)
        write_once(output/'partial-hidden.json', dict(during, sdk_connect_status=404))
        write_once(fault.root/'observed-hidden.json', during)
    request, view = submit(routes, client, action, output, 'partial', fault=fault, on_accepted=hidden)
    key = routes.key(request)
    require(view['outcome'] == dict(state='failed', reason='fork_failed'),
            'partial batch failed to reach original public failed result')
    hit = fault.finish(key)
    during = fault.read('during.json')
    clean = fault.read('cleanup.json')
    require(clean['key'] == key and clean['checkpoint'] == cid and clean['branches'] == during['branches']
            and type(clean['started']) is int and type(clean['cleaned']) is int
            and clean['started'] == clean['cleaned'] == ordinal - 1, 'wrong original ordinal or cleanup census')
    require_unpublished(client, during['branches'])
    redis = store.center(key, request, view)
    [row] = store.matching(key)
    plan = row['plan']
    require(plan['historical']['captured'] == bundle['source']['execution']
            and plan['historical']['managed_create'] is not None
            and bytes(plan['input_manifest']).hex() == manifest
            and plan['input_adoption'] == bundle['redis']['record']['progress']['disposition']['adoption']
            and [branch['target']['branch'] for branch in plan['allocation']['placement']['branches']]
            == during['branches']
            and row.get('historical_executions', 0) == 0, 'failed Fork did not settle the exact ordered adopted B')
    host = store.read_work(cid, manifest, key, count)
    require(host['readers'] == 1 and host['completed'] >= ordinal - 1
            and host['reader_runtime_sha256'] == runtime_digest, 'original reader or preparation was not settled')
    replay(routes, client, request, view)
    require(store.matching(key) == [row], 'same-key retry modified the original completed failure')
    settle = runtime.settlement_evidence(deadline)
    original_saved(client, store, bundle)
    write_once(output/'partial-result.json', dict(operation=key, hit=hit, cleanup=clean,
                                                   redis=redis, host=host, settlement=settle))
    return settle


def switch_managers(runtime, client, store, bundle, output, deadline, upgraded, host, retained):
    """Audit both protected configurations against the original stores before serving."""
    from _center_host_services import role_facts, write_role
    from lifecycle_unload_runtime import remaining
    from tools import service_cgroup
    import subprocess

    checkpoint = original_saved(client, store, bundle)
    processes = runtime.services.processes
    role = processes.bindings['center']
    host_role = processes.bindings['host-0']
    require(retained == selection_plan(runtime.services.center_config, upgraded)
            and runtime.role_configuration_facts() == runtime.configs,
            'original staged roles or approved transition changed')
    initial = processes.observe()
    redis = processes.children['redis']
    original = Path(role['config'])
    wrong = original.with_name('retained-fork-wrong.json')
    next_path = original.with_name('retained-fork-upgraded.json')
    write_role(wrong, wrong_retained_descriptor(upgraded, retained), uid=role['uid'], gid=role['gid'])
    write_role(next_path, upgraded, uid=role['uid'], gid=role['gid'])
    next_host = Path(host_role['config']).with_name('retained-fork-upgraded.json')
    write_role(next_host, host, uid=host_role['uid'], gid=host_role['gid'])
    expected = role_facts(next_path.parent, next_path, uid=role['uid'], gid=role['gid'])
    expected_host = role_facts(next_host.parent, next_host, uid=host_role['uid'], gid=host_role['gid'])
    write_once(output/'upgrade-intent.json', dict(save=bundle['save']['acceptance']['operation'],
                                                 retained=retained, configuration=expected, processes=initial))
    processes.stop('center')
    processes.stop('host-0')
    require(processes.children['host-0'].poll() is not None, 'original host still owns its writer lease')
    require(processes.children['center'].poll() is not None, 'original center still owns its writer lease')
    before = processes.audit('center')
    previous_host = processes.audit('host-0')
    prefix = service_cgroup.prefix(processes.record, uid=role['uid'], gid=role['gid'])
    result = subprocess.run([*prefix, str(role['binary']), 'audit', '--config', str(wrong)],
                            capture_output=True, env={'PATH':'/usr/bin:/bin', 'LANG':'C.UTF-8'},
                            timeout=min(20, remaining(deadline)), check=False)
    require(result.returncode == 1 and not result.stdout
            and result.stderr.strip() == b'invalid center deployment configuration',
            'real center did not reject the wrong retained descriptor at configuration admission')
    write_once(output/'wrong-registration.json', dict(exit=result.returncode, phase='config-admission',
               configuration=role_facts(wrong.parent, wrong, uid=role['uid'], gid=role['gid'])))
    processes.bindings['center'] = dict(role, config=next_path)
    processes.bindings['host-0'] = dict(host_role, config=next_host)
    after_audit = processes.audit('center')
    next_host_audit = processes.audit('host-0')
    require(previous_host['node'] == next_host_audit['node'] == store.node
            and previous_host['host_slots'] == next_host_audit['host_slots']
            and all(phase == 'Free' for _, phase in next_host_audit['host_slots']),
            'original host or retired physical slots differ across the switch')
    require(before == after_audit, 'configuration audit changed or selected different persisted authority')
    processes.start('host-0')
    processes.start('center')
    runtime.services.center_config = upgraded
    runtime.services.host_configs[0] = host
    runtime.services.wait_ready(timeout=min(remaining(deadline),900), for_admission=False)
    after = processes.observe()
    require(processes.children['redis'] is redis and after['redis'] == initial['redis']
            and after['host-0']['pid'] != initial['host-0']['pid']
            and after['center']['pid'] != initial['center']['pid']
            and runtime.role_configuration_facts() == dict(runtime.configs, center=expected, **{'host-0':expected_host})
            and original_saved(client, store, bundle) == checkpoint,
            'original Redis, host, config, or published B changed across the restart')
    runtime.configs = dict(runtime.configs, center=expected, **{'host-0':expected_host})
    write_once(output/'upgrade-readback.json', dict(before=initial, after=after,
               authority_revision=after_audit['revision'], checkpoint=checkpoint['checkpoint']))


def original_reader(host, bundle):
    plan = bundle['adoption']['plan']
    key = {name: plan[name] for name in ('template_revision', 'template', 'tool', 'scope')}
    preparation = host['checkpoint_preparation']
    [version] = [item for item in preparation['material_versions'] if item['key'] == key]
    [reader] = [item for item in preparation['readers'] if
                item['revision'] == key['template_revision'] and item['descriptor'] == key['template']]
    require(version['writer_runtime'] == reader['runtime'] and len(reader['runtime']) == 32
            and any(reader['runtime']), 'exact original self-reader required')
    return bytes(reader['runtime']).hex()


def run_combined(runtime, client, routes, store, bundle, workload, output, deadline, *,
                 upgraded_center, upgraded_host, fault_directory):
    """After original workspace Save and Destroy, fail then cold-read the same B."""
    from lifecycle_unload_runtime import remaining
    from training_checkpoint_whole_root import LEGACY_SCOPES, run_legacy_cold_slice

    retained = selection_plan(runtime.services.center_config, upgraded_center)
    require(retained['template_revision'] == bundle['adoption']['plan']['template_revision']
            and bundle['adoption']['plan']['scope'] in LEGACY_SCOPES
            and upgraded_center['checkpoint_save']['scope'] == 'training-whole-root-v1',
            'actual old workspace B and upgraded whole-root writer required')
    previous_host = runtime.services.host_configs[0]
    for field in ('root', 'readers', 'material_versions', 'stream_timeout_ms'):
        require(previous_host['checkpoint_preparation'][field] == upgraded_host['checkpoint_preparation'][field],
                'original registered reader or material root changed')
    runtime_digest = original_reader(upgraded_host, bundle)
    switch_managers(runtime, client, store, bundle, output, deadline, upgraded_center, upgraded_host, retained)
    partial, success = output/'partial', output/'success'
    partial.mkdir(mode=0o700)
    success.mkdir(mode=0o700)
    partial_cold(runtime, client, routes, store, bundle, partial, deadline, fault_directory,
                 ordinal=2, count=4, runtime_digest=runtime_digest)

    def selection(operation):
        [row] = store.matching(operation)
        managed = row['plan']['historical']['managed_create']
        processes = runtime.services.processes
        processes.stop('center')
        try:
            selected = selected_create(processes.audit('center'), managed, retained)
        finally:
            processes.start('center')
            runtime.services.wait_ready(timeout=min(remaining(deadline),900), for_admission=False)
        plan = bundle['adoption']['plan']
        manifest = bundle['adoption']['manifest_sha256']
        reader = store.read_work(plan['checkpoint'], manifest, operation, 1)
        require(reader['reader_runtime_sha256'] == runtime_digest and reader['completed'] == 1,
                'actual reader differs from the original retained runtime')
        write_once(success/'retained-carrier.json', dict(operation=operation, create=selected, reader=reader))
        return dict(operation=operation, scope=plan['scope'], manifest_sha256=manifest,
                    mode='retained-runtime', runtime_sha256=runtime_digest)

    run_legacy_cold_slice(runtime, client, routes, store, bundle, workload, success, deadline,
                          read_selection=selection)
    original_saved(client, store, bundle)
