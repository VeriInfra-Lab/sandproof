"""Same-deployment selection and cold partial-Fork acceptance checks."""
from copy import deepcopy
import hashlib
from pathlib import Path
from secrets import token_hex

from _gate_a_saved_b import match_saved_b, verify_files
from _hot_fanout_config import (
    WHOLE_ROOT_B_ONLY_V7_REVISION, WHOLE_ROOT_CAPTURE_DIAG_V6_REVISION, WHOLE_ROOT_SCOPE,
    WHOLE_ROOT_SDK_DEFAULTS, WHOLE_ROOT_TEMPLATE_ID, descriptor_digest,
)
from _training_checkpoint_routes import path_id
from lifecycle_unload_runtime import original_process
from lifecycle_unload_scenario import PREFIX
from training_checkpoint_gate_b import FaultWitness, replay, require_sdk_closed, submit
from training_checkpoint_whole_root import connect, require
from tools.system_acceptance import write_once


REVISIONS = tuple(f'{WHOLE_ROOT_TEMPLATE_ID}-{revision}'
                  for revision in (WHOLE_ROOT_CAPTURE_DIAG_V6_REVISION, WHOLE_ROOT_B_ONLY_V7_REVISION))


def exact_template(config, revision):
    [binding] = [row for row in config['templates']['templates']
                 if f"{row['template_id']}-{row['revision']}" == revision]
    return binding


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
    [current] = store.matching(key)
    recorded = bundle['redis']['record']
    require(current['plan'] == recorded['plan'] and current['progress'] == recorded['progress'],
            'original stored Save operation or completion changed')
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


def switch_managers(runtime, saved, output, deadline, upgraded, host, retained, *, phase):
    """Audit both protected configurations against the original stores before serving."""
    from _center_host_services import role_facts, write_role
    from lifecycle_unload_runtime import remaining
    from tools import service_cgroup
    import subprocess

    client, store, bundle = saved.client, saved.store, saved.bundle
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
    wrong = original.with_name(f'retained-fork-{phase}-wrong.json')
    next_path = original.with_name(f'retained-fork-{phase}.json')
    write_role(wrong, wrong_retained_descriptor(upgraded, retained), uid=role['uid'], gid=role['gid'])
    write_role(next_path, upgraded, uid=role['uid'], gid=role['gid'])
    next_host = Path(host_role['config']).with_name(f'retained-fork-{phase}.json')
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
    runtime.material_binding = host['checkpoint_save']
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


def matrix_plan(v6_center, v6_host, v7_center, v7_host):
    """Require the frozen dual registration and complementary exact host defaults."""
    retained = selection_plan(v6_center, v7_center)
    require(selection_plan(v7_center, v6_center)['template_revision'] == REVISIONS[1]
            and retained['template_revision'] == REVISIONS[0]
            and set(carrier_map(v6_center)) == set(REVISIONS),
            'the matrix requires exactly the v6 and B-only v7 carrier descriptors')
    require({k:v for k,v in v6_center.items() if k != 'checkpoint_save'}
            == {k:v for k,v in v7_center.items() if k != 'checkpoint_save'},
            'center settings outside Save changed across the transition')
    require({k:v for k,v in v6_host.items() if k not in ('checkpoint_save', 'native')}
            == {k:v for k,v in v7_host.items() if k not in ('checkpoint_save', 'native')}
            and {k:v for k,v in v6_host['native'].items() if k != 'hot_fanout'}
            == {k:v for k,v in v7_host['native'].items() if k != 'hot_fanout'},
            'transition changed original host, store, or resource envelope')
    v6_save, v7_save = (center['checkpoint_save'] for center in (v6_center, v7_center))
    registrations = v6_save['registered_whole_roots']
    require(registrations == v7_save['registered_whole_roots'] and len(registrations) == 2
            and {row['revision'] for row in registrations} == set(REVISIONS)
            and v6_save['limits'] == v7_save['limits']
            and v6_save['limits']['max_executions_per_owner'] >= 4,
            'the original center must preserve both whole-root materials and admit N=4')
    materials = {item['revision']:item['material'] for item in registrations}
    require(materials[REVISIONS[0]]['writer_runtime'] != materials[REVISIONS[1]]['writer_runtime'],
            'both revisions must retain different exact writer runtimes')
    for center, host, revision in zip((v6_center, v7_center), (v6_host, v7_host), REVISIONS, strict=True):
        save, host_save = center['checkpoint_save'], host['checkpoint_save']
        hot, prep = host['native']['hot_fanout'], host['checkpoint_preparation']
        require(len(hot['retained_templates']) == 1 and len(prep['readers']) == len(prep['material_versions']) == 2,
                'exactly two original native pins and material readers required')
        require(save['scope'] == host_save['scope'] == WHOLE_ROOT_SCOPE
                and save['revision'] == host_save['revision'] == revision
                and save['whole_root_material'] == materials[revision]
                and host_save['root'] == prep['root']
                and host_save['template'] == materials[revision]['template']
                and host_save['tool'] == materials[revision]['tool']
                and hot['template']['descriptor_digest'] == host_save['local_descriptor_digest']
                and hot['template']['checkpoint_id'] == host_save['native_pin']
                and hot['max_branches_per_vm'] >= 4
                and all(pin['checkpoint_bootstrap'] is True and pin['checkpoint_scope'] == WHOLE_ROOT_SCOPE
                        and pin['max_branches'] >= 4 for pin in (hot['template'], *hot['retained_templates'])),
                'active Save must match the exact retained host mount and native pin')
        for registered, material in materials.items():
            binding = exact_template(center, registered)
            digest = descriptor_digest(binding)
            require(binding['startup'] == WHOLE_ROOT_SDK_DEFAULTS
                    and material['template'] == list(digest)
                    and material['base'] == list(bytes.fromhex(binding['rootfs']['sha256'])),
                    'protected material differs from the exact descriptor and rootfs')
            key = dict(template_revision=registered, scope=WHOLE_ROOT_SCOPE,
                       template=material['template'], tool=material['tool'])
            require(prep['material_versions'].count(dict(key=key, format='whole_root_v1', verified_readers=[],
                            **{field:material[field] for field in ('writer_runtime','base','mount_rules','capture_policy')})) == 1
                    and prep['readers'].count(dict(revision=registered, descriptor=material['template'],
                                                  runtime=material['writer_runtime'])) == 1,
                    'whole-root material is missing its exact independently registered reader')
            local = deepcopy(binding)
            cache_key = hashlib.sha256(registered.encode() + b'\0' + digest).hexdigest()
            directory = Path(host['template_cache']['root'])/'artifacts'/cache_key
            local['kernel']['path'], local['rootfs']['path'] = str(directory/'kernel'), str(directory/'rootfs.ext4')
            pin = hot['template'] if registered == revision else hot['retained_templates'][0]
            require(pin['descriptor_digest'] == list(descriptor_digest(local)),
                    'local staged carrier pin differs from the exact cached descriptor')
    return carrier_map(v6_center)


def verify_selection(runtime, saved, operation, expected, output, deadline):
    from lifecycle_unload_runtime import remaining

    [row] = saved.store.matching(operation)
    managed = row['plan']['historical']['managed_create']
    processes = runtime.services.processes
    processes.stop('center')
    try:
        selected = selected_create(processes.audit('center'), managed, expected)
    finally:
        processes.start('center')
        runtime.services.wait_ready(timeout=min(remaining(deadline),900), for_admission=False)
    write_once(output/'retained-carrier.json', dict(operation=operation, create=selected))


def positive_cold(runtime, saved, output, deadline, expected, *, count):
    from lifecycle_unload_runtime import original_json
    from training_checkpoint_whole_root import open_cold_slice, settle_cold_slice, verify_cold_branches

    client, routes, store, bundle, workload = saved.client, saved.routes, saved.store, saved.bundle, saved.workload
    require(bundle['adoption']['plan']['template_revision'] == expected['template_revision'],
            'original B does not match the expected cold carrier')
    view, _branches, carrier, reader = open_cold_slice(runtime, client, routes, store, bundle, output, deadline,
                                                       count=count)
    require(reader['reader_runtime_sha256'] == original_reader(runtime.services.host_configs[0], bundle),
            'actual reader differs from the original retained runtime')
    original = original_json(output/'cold-fork-request.json', 65536)
    require(original['key'] == view['operation'], 'cold Fork replay does not name the observed Ready')
    [before] = store.matching(view['operation'])
    replay(routes, client, original['request'], view)
    require(store.matching(view['operation']) == [before],
            'known successful cold Fork replay changed the original allocation')
    verify_selection(runtime, saved, view['operation'], expected, output, deadline)
    sandboxes = verify_cold_branches(client, view, bundle, runtime.whole_root_packages, workload, output,
                    carrier=carrier, whole_root_scope=WHOLE_ROOT_SCOPE, count=count,
                    home_content=bundle['source']['home_content'])
    settle = settle_cold_slice(runtime, client, store, workload, output, deadline, view, carrier, sandboxes)
    original_saved(client, store, bundle)
    return settle


def run_combined(runtime, output, deadline, report, *, upgraded_center, upgraded_host, fault_directory):
    """Exercise v6 -> B-only v7 -> v6 on one already initialized original deployment."""
    from lifecycle_unload_scenario import PublicUnloadScenario
    from training_checkpoint_gate_a import retire_parent, save_parent
    from tools.system_acceptance import private_path

    output = private_path(output, directory=True)
    original_center, original_host = runtime.services.center_config, runtime.services.host_configs[0]
    carriers = matrix_plan(original_center, original_host, upgraded_center, upgraded_host)
    require(runtime.whole_root_packages is not None and runtime.args.cold_fork
            and not runtime.args.gate_b_live_restore,
            'the two-version cold Fork deployment needs the fixed offline package inputs')
    if fault_directory is not None:
        fault_directory = private_path(fault_directory, directory=True)
    report['fault_mode'] = 'physical-partial-start' if fault_directory is not None else 'separate-trial'
    report['identity'] = runtime.measurement_identity()
    report['identity']['workload'] = 'original v6 and B-only v7 via stock E2B SDK'
    steps = {}
    step_names = ['save-v6', 'to-v7', 'fork-v6-n1', 'save-v7', 'to-v6', 'fork-v7-n4']
    if fault_directory is not None:
        step_names.insert(2, 'fail-v6-n4')
    for name in step_names:
        steps[name] = output/name
        steps[name].mkdir(mode=0o700)

    def capture(version, revision, sequence):
        label = f'save-{version}'
        progress = report[label] = dict(identity=report['identity'])
        client = PublicUnloadScenario(runtime.services.sdk_url, runtime.owner_key, runtime.foreign_key,
                                      original_center['deployment_id'], deadline)
        saved = save_parent(runtime, client, carriers[revision], steps[label], deadline,
                            progress, sequence=sequence, home_content=f'{version}-{token_hex(16)}')
        retire_parent(runtime, saved, deadline, progress)
        original_saved(saved.client, saved.store, saved.bundle)
        return saved

    report['phase'] = 'save-v6'
    v6 = capture('v6', REVISIONS[0], 1)
    report['phase'] = 'to-v7'
    switch_managers(runtime, v6, steps['to-v7'], deadline, upgraded_center, upgraded_host,
                    carriers[REVISIONS[0]], phase='to-v7')
    if fault_directory is not None:
        report['phase'] = 'fail-v6-n4'
        partial_cold(runtime, v6.client, v6.routes, v6.store, v6.bundle, steps['fail-v6-n4'], deadline,
                     fault_directory, ordinal=2, count=4, runtime_digest=original_reader(upgraded_host, v6.bundle))
    report['phase'] = 'fork-v6-n1'
    positive_cold(runtime, v6, steps['fork-v6-n1'], deadline, carriers[REVISIONS[0]], count=1)
    report['phase'] = 'save-v7'
    v7 = capture('v7', REVISIONS[1], v6.client.sequence + 1)
    require(v6.client.session != v7.client.session
            and v6.checkpoint['checkpoint'] != v7.checkpoint['checkpoint']
            and v6.store.identity == v7.store.identity and v6.store.node == v7.store.node,
            'two independently captured Bs must share one original host and deployment')
    original_saved(v6.client, v6.store, v6.bundle)
    report['phase'] = 'to-v6'
    switch_managers(runtime, v7, steps['to-v6'], deadline, original_center, original_host,
                    carriers[REVISIONS[1]], phase='to-v6')
    report['phase'] = 'fork-v7-n4'
    report['settlement'] = positive_cold(runtime, v7, steps['fork-v7-n4'], deadline, carriers[REVISIONS[1]], count=4)
    original_saved(v6.client, v6.store, v6.bundle)
    original_saved(v7.client, v7.store, v7.bundle)
    runtime.physical_complete = True
    report.update(saved_material_retained=True, phase='complete', complete=True)
