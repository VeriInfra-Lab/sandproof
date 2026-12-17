"""Drive two public Restore operations on one derived whole-root branch."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from _gate_a_saved_b import verify_files, verify_material_version
from _training_repeat_restore_memory import capacity_configuration, host_memory_peak, original_create, sealed_workspace
from _training_checkpoint_routes import CheckpointRoutes
from _training_checkpoint_stores import Stores
from _training_checkpoint_workload import CheckpointWorkload
from lifecycle_unload_runtime import original_json, original_process
from lifecycle_unload_scenario import failure_details
from tools.system_acceptance import private_path, write_once
from training_checkpoint_acceptance import SDK_COMMIT, content, integer, require
from training_checkpoint_gate_b import (
    PREPARE_FAILURE, FaultWitness, attach, checkpoint_view, lease, replay, sdk_commit, submit,
    verify_prepare_failure,
)
from training_checkpoint_whole_root import (
    WHOLE_ROOT_SCOPE, install, prepare_b, read_package_assets, set_marker, system_view,
)

MIB = 1024**2
CASES = ('success', 'keep-generation-2')
FAULT_INPUT = 'second-restore-failure-input.json'


def capacity_plan(candidate, guest, sibling_peak, outside_peak, margin):
    """Choose a protected pool using same-profile guest cgroup observations."""
    require(all(integer(value, MIB) for value in (candidate, guest, sibling_peak, outside_peak, margin))
            and candidate % MIB == 0 and sibling_peak <= candidate,
            'finite same-profile measured memory and candidate limit required')
    quantum = 64 * MIB
    pool = ((2 * candidate + sibling_peak + margin + quantum - 1) // quantum) * quantum
    require(pool + outside_peak + margin <= guest, 'guest has insufficient measured non-pool headroom')
    return dict(candidate_memory_bytes=candidate, pool_memory_bytes=pool, guest_memory_bytes=guest,
                sibling_peak_bytes=sibling_peak, outside_peak_bytes=outside_peak, margin_bytes=margin)


def read_material(conn, profile, key, request, saved, redis):
    [row] = conn.execute('SELECT operation,plan,digest,reserved_bytes,seal,phase '
                         'FROM host_checkpoint_material WHERE checkpoint=?', (saved['checkpoint'],)).fetchall()
    operation, raw, digest, reserved, encoded, phase = row
    plan = json.loads(raw)
    intent = json.loads(bytes(plan['accepted_request']))
    expected = request['action']['expected']['execution']
    target = expected['target']
    material_target = {'kind': 'root'} if target['kind'] == 'original' else {
        'kind': 'branch', 'sandbox': target['branch']}
    source = plan['source']
    disposition = redis['progress']['disposition']
    policy = profile['material_policy']
    require(phase == 2 and json.loads(operation) == plan['operation'] == intent['operation'] == key
            and hashlib.sha256(raw).digest() == digest == bytes(disposition['manifest'])
            and disposition['reserved_bytes'] == reserved and 0 < reserved <= policy['storage_bytes']
            and intent['storage_bytes'] == policy['storage_bytes'] and intent['request'] == request
            and plan['checkpoint'] == intent['checkpoint'] == saved['checkpoint']
            and plan['scope'] == intent['scope'] == saved['scope'] == policy['scope'] == WHOLE_ROOT_SCOPE
            and plan['template_revision'] == intent['template_revision'] == saved['template_revision']
            and plan['template'] == policy['template'] and plan['tool'] == policy['tool']
            and source['node'] == intent['node'] == profile['node']
            and source['target'] == material_target and source['capture'] == key['sequence']
            and all(source[name] == expected[name] for name in ('session', 'incarnation', 'generation'))
            and source['writer'] == saved['checkpoint'] and plan['logical_parent'] is None
            and plan['physical_parents'] == disposition['physical_parents'] == [],
            'protected original Save, Redis and SQLite adoption differ')
    end = 2 + int.from_bytes(encoded[:2], 'big')
    require(len(encoded) == 8192 and 2 < end <= len(encoded) and not any(encoded[end:]),
            'original material seal encoding differs')
    version = verify_material_version(conn, plan, plan['whole_root_material'])
    return dict(operation=key, checkpoint=saved['checkpoint'], manifest_sha256=digest.hex(),
                adopted_bytes=reserved, seal=json.loads(encoded[2:end]), plan=plan, version=version,
                protected_path=str(Path(profile['material_root']) / ('adopted-' + digest.hex())))


def save(profile, client, routes, stores, expected, output, label):
    request, view = submit(routes, client, dict(kind='checkpoint', expected=expected, retention_ms=None), output, label)
    outcome = view['outcome']
    require(outcome['state'] == 'ready' and outcome['completion']['kind'] == 'saved', 'Save did not publish B')
    saved = outcome['completion']['checkpoint']
    require(saved['captured'] == expected['execution'] and saved['save_method'] == 'physical'
            and checkpoint_view(client, saved['checkpoint']) == saved, 'Save changed its generation or B identity')
    key = routes.key(request)
    center = stores.center(key, request, view)
    [redis] = stores.matching(key)
    material = stores.host(lambda conn: read_material(conn, profile, key, request, saved, redis))
    verify_files({'adoption': material}, Path(material['protected_path']), original=True)
    write_once(output / (label + '-adoption.json'), dict(center=center, material=material))
    return saved, material


def next_execution(expected, view):
    outcome = view['outcome']
    require(outcome['state'] == 'ready' and outcome['completion']['kind'] == 'restored', 'Restore did not publish B')
    current = outcome['completion']['current']
    require(current == dict(version=expected['version'] + 1,
                            execution=dict(expected['execution'], generation=expected['execution']['generation'] + 1)),
            'Restore changed branch/session/incarnation or skipped a generation/version')
    return current


def key_bytes(key):
    return json.dumps({name: key[name] for name in ('deployment', 'owner', 'window', 'sequence')},
                      separators=(',', ':')).encode()


def installed_route(stores, key, expected, current, manifest, center, previous):
    [row] = stores.matching(key)
    claim = row['restore_activation']
    permit, receipt = claim['permit'], claim['receipt']
    dispatch = permit['dispatch']
    prior = None if previous is None else previous['route']
    require(dispatch['operation'] == key and dispatch['candidate'] == current['execution']
            and dispatch['request']['action']['expected'] == expected
            and dispatch['carrier']['node'] == row['plan']['host'] == stores.node
            and dispatch.get('source_route') == row['plan'].get('source_route') == prior
            and bytes(dispatch['manifest']).hex() == manifest and receipt['permit'] == permit
            and [bytes(permit['prepared']).hex()] == center['prepared']
            and all(len(receipt[name]) == 32 and any(receipt[name])
                    for name in ('activated', 'listener', 'source_revoked')),
            'Redis published a different original route or prior source')

    def read(conn):
        row = conn.execute('SELECT route,evidence FROM host_checkpoint_restore_sdk_route '
                           'JOIN host_checkpoint_restore_source_retired USING(operation) WHERE operation=?',
                           (key_bytes(key),)).fetchone()
        require(row is not None, 'original SQLite route or retirement is absent')
        mapping, retired = row
        binding = json.loads(mapping)
        require(len(retired) == 32 and any(retired), 'missing physical retirement observation')
        return dict(binding, retirement_sha256=bytes(retired).hex())

    result = stores.host(read)
    expected_route = dict(operation=key, execution=current['execution'], port=permit['port'], listener=receipt['listener'])
    require(result['route'] == expected_route
            and result['branch']['branch'] == current['execution']['target']['branch'],
            'SQLite installed a different branch listener')
    if previous:
        require(all(result[name] == previous[name] for name in ('carrier', 'process', 'branch'))
                and result['route']['port'] != prior['port'], 'second Restore moved carrier or reused the old port')
    return result


def failed_second(stores, key, view, previous, expected, host, fault, before):
    require(view['outcome'] == dict(state='failed', reason='restore_failed'), 'second Prepare did not fail definitively')
    hit = fault.finish(key)
    raw = original_json(private_path(fault.root / 'producer.json'), 65536, expected_sha256=hit['raw_sha256'])

    def read(conn):
        [row] = conn.execute(
            '''SELECT p.binding,b.evidence,b.issued,f.source_open,r.finished,x.source,s.port,q.route
               FROM host_checkpoint_preparation p JOIN host_checkpoint_restore_rollback b USING(operation)
               JOIN host_checkpoint_restore_fence f USING(operation)
               JOIN host_checkpoint_material_reader r USING(operation)
               JOIN host_checkpoint_restore_successor_source x USING(operation)
               LEFT JOIN host_checkpoint_restore_sdk s USING(operation)
               LEFT JOIN host_checkpoint_restore_sdk_route q USING(operation)
               WHERE p.operation=?''', (key_bytes(key),)).fetchall()
        return row

    binding, evidence, issued, opened, finished, source, port, route = stores.host(read)
    work, carrier, process, selector = json.loads(binding)
    proof = verify_prepare_failure(raw, key, {'resource_id': work['runtime_id']}, before)
    target = raw['freeze']['request']['source']
    guest_plan = raw['freeze']['request']['plan']
    execution = expected['execution']
    require(target == dict(kind='branch', target_id=execution['target']['branch'],
                           session_id=execution['session'], generation=2)
            and guest_plan['target'] == dict(target, generation=3)
            and work['reader']['operation'] == key
            and work['source_route'] == previous['route'] and json.loads(source) == previous['route']['operation']
            and carrier == previous['carrier'] and process == previous['process']
            and selector['selector'] == previous['branch'] and selector['port'] == previous['route']['port']
            and host['completed'] == 0 and host['plans'] == [proof['guest_plan_sha256']]
            and bytes(evidence).hex() == proof['refusal_sha256']
            and issued == 2 and opened == finished == 1 and port is None and route is None,
            'failed second Restore did not reopen exactly generation 2 after original cleanup')
    [row] = stores.matching(key)
    require(row['plan']['source_route'] == previous['route'] and row.get('restore_activation') is None
            and not row.get('source_release'), 'failed operation assigned a successor or retired generation 2')
    return dict(fault=hit, physical=proof, source_reopened=True, reader_finished=True)


def retired_token(client, workload, token):
    import httpx

    with httpx.Client(base_url=client.base_url, trust_env=False, timeout=min(10, client.remaining())) as http:
        response = http.get('/files', params={'path': str(workload.root / 'marker')},
                            headers={'X-Access-Token': token})
    require(response.status_code == 401, 'a retired generation can still use its old data token')


def run_restore(client, routes, stores, workload, branch_id, sdk, expected, saved, material, baseline, before,
                output, label, *, previous=None, fault=None):
    request, view = submit(routes, client, dict(kind='restore', expected=expected, checkpoint=saved['checkpoint']),
                           output, label, fault=fault)
    key = routes.key(request)
    center = stores.center(key, request, view)
    manifest = material['manifest_sha256']
    host = stores.read_work(saved['checkpoint'], manifest, key, 1)
    require(host['reader_runtime_sha256'] == bytes(material['plan']['whole_root_material']['writer_runtime']).hex(),
            'Restore did not use the original whole-root reader')
    if fault:
        report = failed_second(stores, key, view, previous, expected, host, fault, before)
        current = expected
    else:
        require(host['completed'] == 1 and host['evidence'] == center['prepared'],
                'public Restore did not select the host preparation')
        current = next_execution(expected, view)
        retirement = stores.finish_source(key, expected['execution'])
        report = dict(source_retirement=retirement,
                      installed=installed_route(stores, key, expected, current, manifest, center, previous))
    latest = client.sdk_branch(branch_id)
    old_token = sdk._envd_access_token
    if fault:
        require(latest._envd_access_token == old_token, 'failed Restore changed the original SDK credential')
        continued = workload.observe(latest, 1)
        require(content(continued, 21, 'twenty') == content(before, 20, 'twenty'), 'original generation 2 did not continue')
        report['continued'] = continued
    else:
        require(latest._envd_access_token != old_token, 'new Restore generation reused the original SDK credential')
        retired_token(client, workload, old_token)
        n = baseline['counter']
        observed, continued = workload.observe(latest), workload.observe(latest, 1)
        require(content(observed, n, baseline['file']) == content(continued, n + 1, baseline['file'])
                and observed['nonce'] == baseline['nonce'] and observed['pid'] == baseline['pid'],
                'restored branch lost its saved RAM, process PID, file or FD position')
        report.update(restored=observed, continued=continued, old_token_http=401)
    replay(routes, client, request, view)
    require(checkpoint_view(client, saved['checkpoint']) == saved, 'original B changed across Restore')
    write_once(output / (label + '-result.json'), dict(key=key, center=center, host=host, current=current, **report))
    return latest, current, report


def exercise(profile, packages, case, deadline, output, report, fault_dir, *, media):
    report['phase'] = 'capacity-readback'
    binding, rootfs = media
    stores = Stores(profile, deadline)
    create = stores.host(lambda conn: original_create(
        conn, profile['create']['session'], profile['node'], profile['create']))
    workspace, observed_root = sealed_workspace(rootfs, binding['rootfs'], deadline)
    planned = report['memory']['planned']
    report['memory']['configured'] = capacity_configuration(
        planned, binding, workspace, observed_root, create, profile['material_policy'], case)
    report['memory']['configured']['workspace_sha256'] = observed_root['workspace_sha256']
    report['memory']['configured']['source_rootfs_inode'] = [observed_root['device'], observed_root['inode']]
    report['memory']['actual'] = dict(host_vmm={'status': 'not-observed'}, guest_pool={'status': 'not-observed'})
    write_once(output / 'repeat-restore-memory-admission.json', dict(report['memory'], carrier='initial-create'))
    client = attach(profile, deadline)
    routes = CheckpointRoutes(client)
    workload = CheckpointWorkload('/work', name=profile['workload'])
    limits = stores.state()['limits']
    require(limits['max_executions_per_owner'] >= 3
            and limits['max_storage_bytes_per_owner'] >= 3 * profile['material_policy']['storage_bytes'],
            'trial must provision two branches, candidate and three separate Saves')
    report['phase'] = 'parent-save'
    source = client.sdk()
    parent = prepare_b(source, packages, workload, [], require_defaults=True)['worker']
    saved, parent_material = save(profile, client, routes, stores, profile['expected'], output, 'parent-save')
    parent_c = workload.advance_to_c(source)
    require(content(parent_c, 20, 'twenty') == content(parent, 12, 'twelve'), 'parent changed across Save')
    report['phase'] = 'fork'
    request, view = submit(routes, client, dict(kind='fork', count=2,
                                               source=dict(kind='checkpoint', checkpoint=saved['checkpoint'])),
                           output, 'source-fork')
    key = routes.key(request)
    center = stores.center(key, request, view)
    host = stores.read_work(saved['checkpoint'], parent_material['manifest_sha256'], key, 2)
    require(view['outcome']['state'] == 'ready' and view['outcome']['completion']['kind'] == 'forked'
            and host['completed'] == 2 and center['prepared'] == host['evidence'], 'Fork lacks both original host preparations')
    first, sibling = view['outcome']['completion']['branches']
    branch_id, sibling_id = (row['execution']['target']['branch'] for row in (first, sibling))
    require(branch_id != sibling_id and all(item['execution']['generation'] == 1 for item in (first, sibling)),
            'expected two original generation 1 branches')
    sessions = {row['execution']['session'] for row in (first, sibling)}
    require(len(sessions) == 1, 'both branches must share the original Restore carrier')
    [branch_session] = sessions
    branch_create = stores.host(lambda conn: original_create(conn, branch_session, stores.node))
    require(capacity_configuration(planned, binding, workspace, observed_root, branch_create,
                                   profile['material_policy'], case)['descriptor_digest']
            == report['memory']['configured']['descriptor_digest'], 'Fork used another protected carrier media')
    report['memory']['configured']['restore_carrier_session'] = branch_session
    sdk1, other = client.sdk_branch(branch_id), client.sdk_branch(sibling_id)
    sibling_start = workload.observe(other)
    sibling_token = other._envd_access_token
    content(sibling_start, 12, 'twelve')
    start = workload.observe(sdk1)
    content(start, 12, 'twelve')
    require(start['nonce'] == sibling_start['nonce'] == parent['nonce'], 'forked workloads did not originate at parent B')
    report['phase'] = 'first-restore'
    first_b, first_material = save(profile, client, routes, stores, first, output, 'generation-1-save')
    install(sdk1, packages, 'tree')
    set_marker(sdk1, 'twenty')
    c1 = workload.advance_to_c(sdk1)
    require(content(c1, 20, 'twenty') == content(start, 12, 'twelve'), 'generation 1 changed before Restore')
    sdk2, second, one = run_restore(client, routes, stores, workload, branch_id, sdk1, first, first_b,
                                    first_material, start, c1, output, 'first-restore')
    report['first_root'] = system_view(sdk2, packages, tree=False, marker='twelve')
    report['phase'] = 'second-restore'
    second_b, second_material = save(profile, client, routes, stores, second, output, 'generation-2-save')
    require(len({saved['checkpoint'], first_b['checkpoint'], second_b['checkpoint']}) == 3,
            'generation 2 Save reused an existing material identity')
    install(sdk2, packages, 'tree')
    set_marker(sdk2, 'twenty')
    sdk2.files.write(str(workload.root / 'marker'), 'twenty', request_timeout=15)
    c2 = workload.observe(sdk2, 7)
    require(content(c2, 20, 'twenty') == content(one['continued'], 13, 'twelve'), 'generation 2 changed before Restore')
    fault = None
    if case == 'keep-generation-2':
        write_once(output / FAULT_INPUT, dict(first_route=one['installed'], generation_2=second,
                                             worker=dict(pid=c2['pid'], start_ticks=c2['start_ticks'])))
        fault = FaultWitness(fault_dir, deadline, PREPARE_FAILURE)
    latest, current, two = run_restore(client, routes, stores, workload, branch_id, sdk2, second, second_b,
                                       second_material, one['continued'], c2, output, 'second-restore',
                                       previous=one['installed'], fault=fault)
    report['second_root'] = system_view(latest, packages, tree=bool(fault), marker='twenty' if fault else 'twelve')
    require(client.sdk_branch(sibling_id)._envd_access_token == sibling_token
            and content(workload.observe(other, 1), 13, 'twelve') == content(sibling_start, 12, 'twelve')
            and original_process(profile['source'])
            and content(workload.observe(source, 1), 21, 'twenty') == content(parent_c, 20, 'twenty'),
            'Restore disturbed the original sibling or parent')
    retired_token(client, workload, sdk1._envd_access_token)
    try:
        report['memory']['actual']['host_vmm'] = host_memory_peak(one['installed']['process'])
    except (OSError, ValueError) as error:
        report['memory']['actual']['host_vmm'] = dict(status='unavailable', error=type(error).__name__)
    write_once(output / 'repeat-restore-memory-final.json', report['memory'])
    report['phase'] = 'branch-close'
    for branch in (latest, other):
        token = branch._envd_access_token
        require(branch.kill() is True, 'original public branch Close failed')
        client.confirm_sdk_branch_closed(branch.sandbox_id)
        retired_token(client, workload, token)
        if branch is latest:
            require(client.sdk_branch(sibling_id)._envd_access_token == sibling_token, 'closing target revoked sibling')
    report['branch_settlement'] = stores.finish_branches(key)
    for checkpoint in (saved, first_b, second_b):
        require(checkpoint_view(client, checkpoint['checkpoint']) == checkpoint, 'branch Close changed retained B')
    report.update(phase='complete', complete=True, branch=branch_id, generation=current['execution']['generation'],
                  failed_before_selection=fault is not None)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--case', choices=CASES, required=True)
    parser.add_argument('--plan', action='store_true')
    for name in ('profile', 'output', 'fault-directory', 'packages', 'package-directory', 'memory-observations', 'descriptor', 'sealed-rootfs'):
        parser.add_argument('--' + name, type=Path)
    for name in ('profile-sha256', 'packages-sha256', 'memory-observations-sha256', 'descriptor-sha256'):
        parser.add_argument('--' + name)
    parser.add_argument('--timeout', type=int, default=1200)
    args = parser.parse_args(argv)
    if bool(args.memory_observations) != bool(args.memory_observations_sha256):
        parser.error('memory observations and their independent SHA-256 are required together')
    memory = None
    if args.memory_observations:
        observations = original_json(private_path(args.memory_observations), 65536,
                                     expected_sha256=args.memory_observations_sha256)
        memory = capacity_plan(**observations)
    if args.plan:
        print(json.dumps(dict(case=args.case, generations=[1, 2, 3] if args.case == 'success' else [1, 2, 2],
                              physical_saves=3, sdk_commit=SDK_COMMIT, memory=memory,
                              fault=PREPARE_FAILURE.fault if args.case == 'keep-generation-2' else None)))
        return 0
    if not (args.profile and args.profile_sha256 and args.output and args.packages and args.packages_sha256
            and args.package_directory and memory and args.descriptor and args.descriptor_sha256
            and args.sealed_rootfs and 0 < args.timeout <= 3600
            and (args.fault_directory is not None) == (args.case == 'keep-generation-2')):
        parser.error('protected profile, pinned offline packages, fresh output and exact scenario inputs required')
    require(os.geteuid() == 0, 'original protected deployment operator required')
    sdk_commit()
    profile = original_json(private_path(args.profile), 65536, expected_sha256=args.profile_sha256)
    descriptor = original_json(private_path(args.descriptor), 65536, expected_sha256=args.descriptor_sha256)
    packages = read_package_assets(args.packages, args.packages_sha256, args.package_directory)
    checkout = Path(__file__).resolve().parents[2]
    git = ['git', '--no-optional-locks', '-c', f'safe.directory={checkout}', '-C', str(checkout)]
    commit, tree = subprocess.check_output([*git, 'rev-parse', 'HEAD', 'HEAD^{tree}'], text=True, timeout=10).splitlines()
    require(profile['candidate'] == dict(commit=commit, tree=tree)
            and not subprocess.check_output([*git, 'status', '--porcelain'], timeout=10), 'original clean candidate required')
    lease(profile['lease'])
    output = private_path(args.output, directory=True)
    require(not any(output.iterdir()), 'fresh evidence output required')
    report = dict(case=args.case, profile_sha256=args.profile_sha256, packages_sha256=args.packages_sha256,
                  sdk_commit=SDK_COMMIT, candidate=profile['candidate'], memory=dict(planned=memory),
                  descriptor_sha256=args.descriptor_sha256,
                  memory_observations_sha256=args.memory_observations_sha256, phase='admission', complete=False)
    try:
        exercise(profile, packages, args.case, time.monotonic() + args.timeout, output, report, args.fault_directory,
                 media=(descriptor, args.sealed_rootfs))
        lease(profile['lease'])
    except Exception as error:
        report.update(complete=False, failure=dict(error=type(error).__name__,
                      **failure_details(error, None, report['phase'])))
    write_once(output / 'repeat-restore-result.json', report)
    return 0 if report['complete'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
