"""Gate A Save over the original center, Redis, registered host and E2B SDK."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import argparse
from contextlib import nullcontext
import hashlib
import importlib.metadata
import json
import os
import secrets
from pathlib import Path
import socket
import stat
import struct
import subprocess
import sys
import time
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from _center_host_services import role_facts
from _gate_a_guest_assets import verify_assets
from _gate_a_save_diagnostic import SaveDiagnostic
from _gate_c_history_retirement import GATE_C_MODES, HISTORY_MODES, consume_survivor
from _gate_a_saved_b import consume, match_saved_b, verify_material_version, workload_witness
from _gate_a_startup_evidence import CreateStartupFailure, failure_logs, ready_host_log, wait_running
from _gate_a_save_config import (
    ABC_A_RETENTION_MS, ABC_COPIES, ABC_OPERATIONS, ABC_RETAINED_MS, ABC_SESSIONS, WHOLE_ROOT_SCOPE,
    abc_material_budget, checkpoint_geometry, validate_delete_shared_selection, validate_gate_selection,
    validate_profile, value_or_error as need,
)
from _hot_fanout_config import descriptor_digest
from _runtime_services import RuntimeServices
from _training_checkpoint_routes import CheckpointRoutes, original_running, path_id
from _training_checkpoint_stores import Stores
from _training_checkpoint_workload import CheckpointWorkload
from hot_fanout_host import SDK_COMMIT
from lifecycle_unload_runtime import (
    UnloadRuntime, add_arguments, checked_file, original_json, original_process, prepare, remaining,
)
from lifecycle_unload_scenario import PREFIX, PublicUnloadScenario, failure_details
from server_process_crash import free_loopback_port
from tools.capture_acceptance import require_capacity
from tools.system_acceptance import private_path, write_once


class GateARuntime(UnloadRuntime):
    def _prepare(self):
        args, root = self.args, self.root
        matrix = getattr(args, 'whole_root_matrix_configure', None)
        gate_c = bool(getattr(args, 'gate_c', None))
        branch_restore = getattr(args, 'gate_b_branch_restore', False)
        revisions = None
        if matrix is not None:
            from _retained_fork_acceptance import matrix_revisions
            revisions = matrix_revisions(args.whole_root_matrix_normal_fork4)
        native, catalog = self.inputs['native'], self.inputs['catalog']
        self.scope_profile = original_json(private_path(args.save_profile), 65536,
                                           expected_sha256=args.save_profile_sha256)
        receipt = original_json(private_path(args.hot_receipt), 65536, expected_sha256=args.hot_receipt_sha256)
        tools = original_json(private_path(args.tools_manifest), 65536, expected_sha256=receipt['tool_sha256'])
        fault_directory = getattr(args, "whole_root_fork_fault_directory", None)
        if fault_directory is not None:
            from training_checkpoint_fork_fault_config import REVISION
            need(receipt['binding']['revision'] == REVISION, 'exact fault-only whole-root registration required')
        validate_gate_selection(gate_b=args.gate_b, cold_fork=args.cold_fork,
                                live_restore=args.gate_b_live_restore, revision=receipt['binding']['revision'],
                                gate_c=gate_c, branch_restore=branch_restore)
        verify_assets(receipt, tools, projected_root=root.parents[2] / 'donor',
                      gate_b=args.gate_b, gate_c=gate_c)
        scope, save_bytes, store_bytes = checkpoint_geometry(receipt)
        abc = getattr(args, 'whole_root_abc', None)
        abc_budget_mode = 'expiry' if abc == 'expiry-cold' else abc
        store_bytes = abc_material_budget(abc_budget_mode, scope, save_bytes, store_bytes, gate_b=args.gate_b,
                                          cold_fork=args.cold_fork, matrix=matrix is not None,
                                          fault=fault_directory is not None,
                                          other_slice=gate_c or branch_restore or args.gate_b_live_restore
                                          or getattr(args, 'gate_b_delete_shared', False)
                                          or getattr(args, 'gate_a_save_cleanup_exit', False)
                                          or getattr(args, 'gate_b_prepare_failure_directory', None))
        policy = validate_profile(self.scope_profile, expected_scope=scope)
        if abc:
            limits = policy['limits']
            need(policy['max_checkpoints'] == ABC_COPIES
                 and limits['max_storage_bytes_per_owner'] == store_bytes
                 and limits['max_operations'] == ABC_OPERATIONS
                 and limits['default_retention_ms'] == limits['result_retention_ms'] == ABC_RETAINED_MS
                 and limits['max_retention_ms'] >= ABC_RETAINED_MS,
                 'the approved A/B/C profile must hold three complete artifacts and all operations')
        need(scope != WHOLE_ROOT_SCOPE or (policy['storage_bytes'], policy['max_bytes']) == (save_bytes, store_bytes),
             'approved scope requires its exact donor material bounds')
        package_inputs = (args.whole_root_packages_manifest, args.whole_root_packages_sha256,
                          args.whole_root_packages_source)
        self.whole_root_packages = None
        if scope == WHOLE_ROOT_SCOPE:
            from training_checkpoint_whole_root import read_package_assets
            need((args.gate_b or gate_c) and all(package_inputs), 'whole-root trial requires the pinned offline payload')
            self.whole_root_packages = read_package_assets(*package_inputs)
        else:
            need(not any(package_inputs), 'offline whole-root payload requires the registered whole-root donor')
        material = private_path(self.scope_profile['root'], directory=True)
        shape = receipt['binding']['resources']
        if matrix is not None:
            need(callable(matrix) and args.gate_b and args.cold_fork and not args.gate_b_live_restore
                 and [f"{row['template_id']}-{row['revision']}" for row in catalog['templates']] == list(revisions)
                 and catalog['templates'][0] == receipt['binding']
                 and native['templates']['templates'] == [receipt['binding']]
                 and (args.whole_root_matrix_positive_only or
                      private_path(args.whole_root_matrix_fault_directory, directory=True)),
                 'matrix approval needs both staged descriptors, the original native catalog and the real fault supervisor')
        else:
            need(catalog['templates'] == [receipt['binding']], 'one approved Gate A/B catalog required')
        need('fault_case' not in receipt
             and receipt['tool_sha256'] == policy['tool_sha256']
             and receipt['native_hot_fanout']['template']['descriptor_digest']
                 == list(descriptor_digest(receipt['binding']))
             and shape['memory_mib'] == 2048 and shape['disk_bytes'] == 10 * 1024**3,
             'one approved, non-faulting 2 GiB/10 GiB template required')
        # Two public parents and three managed carriers can retain distinct histories.
        count = ABC_SESSIONS if abc else 5 if matrix is not None else (2 if args.cold_fork or args.gate_b_live_restore or branch_restore or gate_c else 1)
        cold = ({field: self.inputs[field] for field in ('startup_timeout_ms', 'timeout_ms', 'max_lifetime_ms')}
                if args.cold_fork or branch_restore or gate_c else None)
        slots = 2 if args.gate_b else 1
        execution_limit = 4 if matrix is not None or fault_directory is not None else (3 if args.gate_b or gate_c else 1)
        need(native['bounded_host']['maintenance']['max_host_slots'] == native['max_active_global']
             == native['max_active_per_tenant'] == slots
             and self.scope_profile['limits']['max_executions_per_owner'] == execution_limit,
             'protected checkpoint profile differs from the selected physical slot and execution bounds')
        capture = self.captures[0]
        project = capture['material_project']
        need(material == root / 'checkpoint-materials' and not any(material.iterdir())
             and root.stat().st_dev == material.stat().st_dev == self.quota['filesystem_device']
             and self.quota['projects'] == [{key: project[key] for key in ('project_id', 'hard_bytes', 'hard_inodes')}]
             and all(self.quota[key] is True for key in ('accounting', 'enforcement', 'actual_readback_verified'))
             and Path(native['bounded_host']['physical_storage']['coordination_file']).parent.stat().st_dev
                 == self.quota['filesystem_device']
             and Path(native['database']) == root / 'db/controller.db'
             and Path(native['node_state_dir']) == root / 'state'
             and Path(native['chroot_base']) == root / 'p/v'
             and self.scope_profile['max_bytes'] <= project['hard_bytes'] - require_capacity(capture, native, count),
             'exact trial material root and approved quota headroom required')
        lsattr = project['lsattr']
        tool = Path(lsattr['path'])
        with tool.open('rb') as source:
            need(list(hashlib.file_digest(source, 'sha256').digest()) == lsattr['sha256'],
                 'approved quota observation binary differs')
        fields = subprocess.check_output([str(tool), '-pd', str(material)], text=True, timeout=5).split()
        need(len(fields) == 3 and fields[0] == str(project['project_id'])
             and 'P' in fields[1] and fields[2] == str(material),
             'checkpoint material root does not inherit the approved project quota')
        self.services = RuntimeServices.prepare(args, root, [native], [catalog], self.owner_key,
            '127.0.0.1:' + str(free_loopback_port()), args.service_cgroup_record, count,
            registry_config=self.inputs['registry'], activation_ceiling_bytes=self.inputs['activation_ceiling_bytes'],
            hot_fanout=receipt if matrix is None else None,
            checkpoint_save=policy if matrix is None else None,
            checkpoint_cold=cold if matrix is None else None,
            checkpoint_restore=args.gate_b_live_restore or abc is not None,
            checkpoint_tools=tools if matrix is None and scope == WHOLE_ROOT_SCOPE else None,
            checkpoint_matrix=matrix, checkpoint_matrix_revisions=revisions,
            checkpoint_product_source=getattr(args, 'whole_root_matrix_product_source', None))
        if branch_restore:
            # The cold-fork setup installed the original host preparation role.
            # Opt the same fresh center into Restore before either role starts.
            self.services.center_config['checkpoint_save']['allow_restore'] = True
            self.services.seal_fresh_center_config()
        if gate_c:
            need(matrix is None, 'Gate C requires its own new isolated deployment')
            center = self.services.center_config
            save = center['checkpoint_save']
            material = save['whole_root_material']
            # verify_assets already bound the explicit whole-VM launcher flag
            # and tool manifest to the fixed sealed donor.
            save['registered_whole_roots'] = [dict(revision=save['revision'], material=material,
                                                  whole_machine_tool=material['tool'])]
            center['whole_machine_branch_lifecycle'] = True
            self.services.seal_fresh_center_config()
        if getattr(args, 'whole_root_matrix_carrier_maintenance', False):
            from _checkpoint_carrier_maintenance import stage_single_carrier
            self.carrier_expanded = self.services.center_config, self.services.host_configs[0]
            stage_single_carrier(self.services)
        self.material_binding = self.services.host_configs[0]['checkpoint_save']
        self.template_registration = descriptor_facts(self.services, receipt)
        self.configs = self.role_configuration_facts()

    def role_configuration_facts(self):
        return {name: role_facts(Path(role['config']).parent, role['config'], uid=role['uid'], gid=role['gid'])
                for name, role in self.services.processes.bindings.items()}

    def original_create(self, client, running, deadline):
        processes = self.services.processes
        processes.stop('center')
        try:
            audit = processes.audit('center')
            [row] = [entry for entry in audit['sandboxes']
                     if entry['create']['binding']['session'] == client.session]
            [create] = row['operations']
            need(create['binding']['key'] == client.create_acceptance['key']
                 and create['accepted_version'] == running['current_version']
                 and create['operation']['kind'] == 'create', 'original fresh Create authority changed')
            return create['operation']['target_incarnation']
        finally:
            processes.start('center')
            self.services.wait_ready(timeout=min(remaining(deadline), 900), for_admission=False)


def descriptor_facts(services, receipt):
    center = services.center_config
    revision = center['checkpoint_save']['revision']
    [staged] = [row for row in center['templates']['templates']
                if f"{row['template_id']}-{row['revision']}" == revision]
    host = services.host_configs[0]
    pin = host['native']['hot_fanout']['template']
    grant = center['checkpoint_save']['isolated_validation']
    global_digest = descriptor_digest(staged)
    cache = Path(host['template_cache']['root']) / 'artifacts'
    tree = cache / hashlib.sha256(revision.encode() + b'\0' + global_digest).hexdigest()
    projected = dict(staged, kernel=dict(staged['kernel'], path=str(tree / 'kernel')),
                     rootfs=dict(staged['rootfs'], path=str(tree / 'rootfs.ext4')))
    local_digest = descriptor_digest(projected)
    approved = receipt['native_hot_fanout']['template']
    need(pin['checkpoint_bootstrap'] is True and pin['checkpoint_scope'] == center['checkpoint_save']['scope']
         and pin['checkpoint_id'] == approved['checkpoint_id']
         and pin['descriptor_digest'] == list(local_digest)
         and list(global_digest) == grant['descriptor_digest'] == host['checkpoint_save']['template']
         and host['checkpoint_save']['isolated_validation'] == grant
         and host['checkpoint_save']['local_descriptor_digest'] == list(local_digest),
         'isolated bootstrap or original complete descriptor projection differs')
    return dict(revision=revision, native_pin=pin['checkpoint_id'], checkpoint_bootstrap=True,
                approved_sha256=descriptor_digest(receipt['binding']).hex(),
                staged_sha256=global_digest.hex(), host_local_sha256=local_digest.hex())


def same_vmm_probes(runtime, physical, create_key, deadline, *, initial_boot=True):
    from tools.hot_fanout.service import _firecracker_exchange

    native = runtime.services.native_pools[0]
    source = physical['source']
    slot = physical['context']['binding']
    resource = source['resource_id']
    need(resource == f"vm-{native['namespace']}-{slot['vm']}" and original_process(source),
         'live original VMM differs from the original native slot')
    path = Path(native['chroot_base']) / Path(native['firecracker']).name / resource / 'root/fanout.vsock'
    def socket_identity():
        meta = path.lstat()
        need(path.resolve(strict=True) == path and stat.S_ISSOCK(meta.st_mode),
             'original VMM management socket required')
        return meta.st_dev, meta.st_ino, meta.st_uid, meta.st_gid

    identity = socket_identity()
    binding = dict(runtime_id=resource, generation=slot['generation'])
    pin = runtime.services.host_configs[0]['native']['hot_fanout']['template']
    initial = dict(binding, checkpoint_id=pin['checkpoint_id'])
    session = physical['session']
    registration = dict(runtime=binding, scope=pin['checkpoint_scope'], slot='original',
        create=create_key, target=dict(session_id=session, kind='session', target_id=session, generation=1))
    checks = (
        ({'operation': 'probe'}, dict(status='checkpoint_ready', checkpoint_id=pin['checkpoint_id'],
                                    max_branches=pin['max_branches'])),
        (dict(operation='checkpoint_observe_initial_runtime', version=1, binding=initial),
         dict(version=1, status='bound', binding=initial)),
        (dict(operation='checkpoint_observe_workspace', version=1, registration=registration),
         dict(version=1, status='registered', registration=registration)),
        (dict(operation='checkpoint_probe', version=1, runtime=binding),
         dict(version=1, status='available', runtime=binding)),
    )
    if not initial_boot:
        checks = checks[-1:]
    for request, expected in checks:
        end = time.monotonic() + min(remaining(deadline), 10)
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
            conn.settimeout(remaining(end))
            conn.connect(str(path))
            pid, uid, gid = struct.unpack('3i', conn.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
            need((pid, uid, gid) == (source['pid'], *identity[2:])
                 and original_process(source) and socket_identity() == identity, 'original vsock peer changed')
            need(_firecracker_exchange(conn, request, end) == expected
                 and original_process(source) and socket_identity() == identity, 'same VMM 770 probe did not confirm')
    return [expected for _, expected in checks]


def adoption(conn, root, key, request, checkpoint, profile, *, export_plan=False):
    row = conn.execute('SELECT operation,plan,digest,reserved_bytes,seal,phase '
                       'FROM host_checkpoint_material WHERE checkpoint=?', (checkpoint['checkpoint'],)).fetchone()
    need(row is not None, 'published B has no original SQLite material registration')
    original, raw, digest, reserved, encoded, phase = row
    need(phase == 2 and json.loads(original) == key and hashlib.sha256(raw).digest() == digest,
         'host material was not durably adopted under the original operation')
    plan = json.loads(raw)
    intent = json.loads(bytes(plan['accepted_request']))
    source = plan['source']
    execution = request['action']['expected']['execution']
    target = execution['target']
    if target == {'kind': 'original', 'session': execution['session']}:
        material_target = {'kind': 'root'}
    else:
        need(target.keys() == {'kind', 'branch'} and target['kind'] == 'branch',
             'Save expected an original session or an exact branch')
        material_target = {'kind': 'branch', 'sandbox': path_id(target['branch'])}
    need(plan['operation'] == intent['operation'] == key and intent['request'] == request
         and plan['checkpoint'] == intent['checkpoint'] == checkpoint['checkpoint']
         and plan['scope'] == intent['scope'] == profile['scope']
         and plan['template_revision'] == intent['template_revision'] == checkpoint['template_revision']
         and intent['storage_bytes'] == profile['storage_bytes']
         and plan['template'] == profile['template'] and plan['tool'] == profile['tool']
         and source['node'] == intent['node']
         and source['target'] == material_target and source['capture'] == key['sequence']
         and source['writer'] == plan['checkpoint'] and plan['logical_parent'] is None
         and all(source[name] == execution[name] for name in ('session', 'incarnation', 'generation'))
         and plan['physical_parents'] == [],
         'adopted materials do not match the original Save and source')
    records = plan['files']
    need(2 <= len(records) <= 32 and sum(item['bytes'] for item in records) == reserved
         and 0 < reserved <= profile['storage_bytes'], 'actual material exceeds original acceptance bound')
    directory = private_path(root / ('adopted-' + digest.hex()), directory=True)
    end = 2 + int.from_bytes(encoded[:2], 'big')
    need(len(encoded) == 8192 and 2 < end <= len(encoded) and not any(encoded[end:]),
         'original material seal encoding differs')
    seal = json.loads(encoded[2:end])
    meta = directory.lstat()
    need(seal['directory'] == dict(device=meta.st_dev, inode=meta.st_ino)
         and len(seal['files']) == len(records), 'original sealed directory or file count differs')
    need({item.name for item in directory.iterdir()} == {str(index) for index in range(len(records))},
         'unexpected original adopted volume inventory')
    for index, item in enumerate(records):
        name, kind = ('process', 'process_image') if index == 0 else (f'layer-{index - 1:02d}', 'file_layer')
        seen = checked_file(directory / str(index), item['bytes'], mode=0o400)
        meta = (directory / str(index)).lstat()
        mtime, mtime_ns = divmod(meta.st_mtime_ns, 10**9)
        ctime, ctime_ns = divmod(meta.st_ctime_ns, 10**9)
        identity = dict(device=meta.st_dev, inode=meta.st_ino, len=meta.st_size, mtime=mtime,
                        mtime_ns=mtime_ns, ctime=ctime, ctime_ns=ctime_ns)
        need(item['name'] == name and item['kind'] == kind and seen['bytes'] == item['bytes']
             and (seen['device'], seen['inode']) == (meta.st_dev, meta.st_ino)
             and seen['sha256'] == item['sha256'] and seal['files'][index] == identity,
             'adopted bytes or inode differ from the original sealed manifest')
    evidence = dict(operation=key, checkpoint=checkpoint['checkpoint'], manifest_sha256=digest.hex(),
                    adopted_bytes=reserved, seal=seal, plan=plan)
    if export_plan:
        evidence.update(manifest_utf8=raw.decode(), protected_path=str(directory))
    return evidence


def save_parent(runtime, client, parameters, output, deadline, report, *, sequence=1, home_content=None,
                retention_ms=None):
    """Run one original public Create and Save in an already initialized deployment."""
    processes = runtime.services.processes
    write_once(output / 'gate-a-ready-processes.json', processes.observe())
    ready_log = ready_host_log(processes.logs)
    write_once(output / 'gate-a-ready-host-log.json', ready_log)
    report['phase'] = 'create'
    if runtime.args.cold_fork:
        need(runtime.services.center_config['checkpoint_save']['historical_fork']['cold_create'] == parameters,
             'cold carrier Create parameters differ from the original authenticated catalog')
    accepted = client.create(parameters, sequence=sequence)
    report['create'] = accepted
    write_once(output / 'gate-a-original-create.json',
               dict(acceptance=accepted, request=client.create_request))
    report['phase'] = 'create-startup'
    try:
        running = wait_running(client, output, accepted)
    except CreateStartupFailure as error:
        report['create_startup'] = dict(reason=error.reason)
        try:
            report['create_startup'].update(failure_logs(output, processes.logs,
                runtime.services.host_configs[0]['native']['bounded_host'].get('console_policy'), ready=ready_log))
        except (OSError, ValueError) as diagnostic_error:
            report['create_startup']['diagnostic_error'] = type(diagnostic_error).__name__
        raise
    incarnation = runtime.original_create(client, running, deadline)
    physical = runtime.record_running(client.session, deadline)
    report['source'] = physical['source']
    report['phase'] = 'original-vsock-probes'
    report['probes'] = same_vmm_probes(runtime, physical, client.create_acceptance['key'], deadline)

    report['phase'] = 'sdk-before'
    workload = CheckpointWorkload('/work', name=runtime.scope_profile['workload'])
    # The approved product template provides the registered single worker.
    # Launching a second SDK worker would not witness that registered Source.
    source_sdk = client.sdk()
    root_b = None
    if runtime.whole_root_packages is None:
        b = workload_witness(workload.observe(source_sdk), 12)
    else:
        from training_checkpoint_whole_root import connect, prepare_b, uses_sdk_defaults
        source_sdk = connect(client, client.session)
        need(source_sdk._envd_access_token == client.data_token,
             'original SDK Connect returned a different source credential')
        report['sdk_connected_running'] = original_running(client, after_sdk_connect=True)
        report['initial_sdk_checks'] = []
        root_b = prepare_b(source_sdk, runtime.whole_root_packages, workload, report['initial_sdk_checks'],
                           require_defaults=(home_content is not None or uses_sdk_defaults(runtime.material_binding['revision'])),
                           home_content=home_content)
        b = root_b['worker']
        write_once(output/'whole-root-b.json', root_b)
    source = SimpleNamespace(execution=dict(target=dict(kind='original', session=client.session),
                             session=client.session, incarnation=incarnation, generation=1),
                             physical=physical, sdk=source_sdk, workload=workload, root=root_b,
                             witness=b, home_content=home_content)
    return save_current(runtime, client, source, output, deadline, report, retention_ms=retention_ms)


def save_current(runtime, client, source, output, deadline, report, *, retention_ms=None):
    b, physical, workload, source_sdk = source.witness, source.physical, source.workload, source.sdk
    root_b, home_content = source.root, source.home_content
    write_once(output / 'gate-a-source-before.json', b)
    report['source_before'] = {name: b[name] for name in ('counter', 'offset', 'file', 'pid', 'start_ticks')}
    routes = CheckpointRoutes(client)
    report['phase'] = 'save-source-readback'
    current = original_running(client)
    report['save_source_running'] = current
    expected = dict(execution=source.execution, version=current['current_version'])
    client.sequence += 1
    request = routes.request(client.sequence, dict(kind='checkpoint', expected=expected, retention_ms=retention_ms))
    key = routes.key(request)
    write_once(output / 'gate-a-intent.json', dict(operation=key, request=request))
    report['save_key'] = key
    save_diagnostic = SaveDiagnostic(runtime, key, request, output=output)
    def first_reconciling(view):
        try:
            report['first_save_reconciling'] = save_diagnostic.snapshot('first-reconciling', view)
        except OSError as error:
            report['first_save_reconciling'] = dict(unavailable=type(error).__name__)

    reply_loss = runtime.save_reply_loss if getattr(runtime.args, 'gate_a_save_reply_loss', False) else None
    report['phase'] = 'save-accept'
    try:
        if reply_loss is not None:
            reply_loss.arm(client, request, key)
        report['acceptance'] = routes.submit(request)
        if reply_loss is not None:
            report['phase'] = 'save-adopted-reply-loss'
            reply_loss.lose(routes, request, key)
        report['phase'] = 'redis-visible'
        view = routes.wait(request, first_reconciling=first_reconciling)
        outcome = view['outcome']
        need(outcome['state'] == 'ready' and outcome['completion']['kind'] == 'saved',
             'original Save did not reach ready/saved')
    except Exception:
        try:
            report['save_failure_diagnostic'] = save_diagnostic.snapshot('failure-diagnostic')
        except OSError:
            pass
        raise
    checkpoint = outcome['completion']['checkpoint']
    cid = checkpoint['checkpoint']
    need(checkpoint['captured'] == expected['execution'] and checkpoint['save_method'] == 'physical'
         and checkpoint['scope'] == runtime.scope_profile['scope']
         and client.read_json('GET', PREFIX + '/checkpoints/' + path_id(cid), key=client.owner_key) == checkpoint,
         'publicly visible B does not match the original saved result')
    report['operation'] = view
    report['phase'] = 'sqlite-adoption'
    def read_adoption(conn):
        return adoption(conn, Path(runtime.scope_profile['root']), key, request, checkpoint,
                        dict(runtime.material_binding, storage_bytes=runtime.scope_profile['storage_bytes']),
                        export_plan=True)

    if reply_loss is None:
        adopted = runtime._host_snapshot(client.session, deadline,
            lambda _audit, _local, _lifetime, conn: read_adoption(conn))
    else:
        # The offline audit restarts host-0. This fault window requires the
        # original Host process through the final same-key SQLite readback.
        adopted = reply_loss.store.host(read_adoption)
    report['host_adoption'] = {name: value for name, value in adopted.items() if name != 'manifest_utf8'}
    report['phase'] = 'redis-original-query'
    processes = runtime.services.processes
    original_redis = processes.children['redis']
    redis_process = processes.observe()['redis']
    if reply_loss is None:
        processes.stop('center')
        processes.start('center')
        runtime.services.wait_ready(timeout=min(remaining(deadline), 900), for_admission=False)
    need(processes.children['redis'] is original_redis and original_redis.poll() is None
         and routes.wait(request) == view
         and client.read_json('GET', PREFIX + '/checkpoints/' + path_id(cid), key=client.owner_key) == checkpoint,
         'original Redis publication was not read back')
    need(processes.observe()['redis'] == redis_process, 'original Redis process identity changed')
    report['redis_original_query'] = dict(redis_pid=original_redis.pid, operation=key, checkpoint=cid)
    redis_observation = dict(pid=original_redis.pid, start_time_ticks=redis_process['start_time_ticks'],
                             operation=key, checkpoint=cid, result=view)
    host = runtime.services.host_configs[0]
    node = host['inbox']['node']
    if reply_loss is None:
        store = Stores(dict(create=client.create_acceptance, database=host['native']['database'], node=node,
                            redis=runtime.services.center_config['redis']), deadline)
    else:
        store = reply_loss.store
    [redis_observation['record']] = store.matching(key)
    redis_observation['authority'] = store.last_read
    bundle = dict(kind='gate-a-public-saved-b-v1', candidate=report['identity']['candidate']['candidate'],
        source=dict(execution=expected['execution'], sdk=b,
                    sdk_after_save=workload_witness(workload.observe(
                        source_sdk if runtime.whole_root_packages is not None else client.sdk()), 12), physical=physical),
        save=dict(request=request, acceptance=report['acceptance'], result=view),
        redis=redis_observation, adoption=adopted)
    if runtime.whole_root_packages is not None:
        material = runtime.services.center_config['checkpoint_save']['whole_root_material']
        if home_content is not None:
            from training_checkpoint_whole_root import home_view

            home_view(source_sdk, root_b['home_content'])
            bundle['source']['home_content'] = root_b['home_content']
        bundle['whole_root_material'] = material
        bundle['whole_root_version'] = store.host(
            lambda conn: verify_material_version(conn,adopted['plan'],material))
    match_saved_b(bundle, key, expected['execution'], node)
    saved_b = output / 'gate-a-saved-b.json'
    write_once(saved_b, bundle)
    pin = bytes(checked_file(saved_b, 2 * 1024**2)['sha256']).hex()
    report['saved_b_sha256'] = pin
    report['phase'] = 'replay'
    # Exercise idempotency only after the original accepted Save was verified.
    need(routes.submit(request) == report['acceptance'] and routes.wait(request) == view,
         'original exact Save replay differs')
    if (getattr(runtime.args, 'whole_root_matrix_normal_fork4', False)
            or getattr(runtime.args, 'whole_root_matrix_carrier_maintenance', False)):
        write_once(output/'original-save-replay.json', dict(request=request, acceptance=report['acceptance'], result=view))
    return SimpleNamespace(client=client, routes=routes, store=store, bundle=bundle, workload=workload,
                           source_sdk=source_sdk, b=b, root_b=root_b,
                           checkpoint=checkpoint, expected=expected, adopted=adopted,
                           physical=physical, saved_b=saved_b, pin=pin, key=key)


def retire_parent(runtime, saved, deadline, report, *, retry_unavailable=False):
    report['phase'] = 'destroy'
    client = saved.client
    running = original_running(client, retry_unavailable=retry_unavailable)
    if retry_unavailable:
        report['pre_destroy_running'] = running
    client.destroy(running)
    client.wait_cleaned()
    report['destroy'] = runtime.destroy_evidence(client.session, deadline)


def exercise(runtime, deadline, report):
    report['phase'] = 'readiness'
    if getattr(runtime.args, 'gate_a_save_reply_loss', False):
        from training_checkpoint_save_reply_loss import SaveReplyLoss

        runtime.save_reply_loss = SaveReplyLoss(runtime, deadline)
    runtime.start(deadline)
    if getattr(runtime.args, 'whole_root_abc', None):
        from training_checkpoint_abc import run_abc
        return run_abc(runtime, deadline, report)
    if runtime.services.checkpoint_matrix_next is not None:
        from _retained_fork_acceptance import run_combined
        center, host = runtime.services.checkpoint_matrix_next
        if getattr(runtime.args, 'whole_root_matrix_carrier_maintenance', False):
            from training_checkpoint_carrier_trial import run_carrier_maintenance
            report['scope'] = WHOLE_ROOT_SCOPE
            return run_carrier_maintenance(runtime, runtime.root, deadline, report,
                                           upgraded_center=center, upgraded_host=host)
        report.update(kind='production-whole-root-version-matrix', scope=WHOLE_ROOT_SCOPE)
        return run_combined(runtime, runtime.root, deadline, report, upgraded_center=center, upgraded_host=host,
                            fault_directory=runtime.args.whole_root_matrix_fault_directory,
                            normal_fork4=runtime.args.whole_root_matrix_normal_fork4)
    if getattr(runtime.args, 'gate_a_save_cleanup_exit', False):
        from training_checkpoint_save_cleanup import exercise_save_cleanup_exit
        return exercise_save_cleanup_exit(runtime, deadline, report, runtime.args.gate_a_save_cleanup_directory)
    fault_directory = getattr(runtime.args, "whole_root_fork_fault_directory", None)
    if fault_directory is not None:
        from training_checkpoint_fork_fault import exercise_whole_root_fault
        return exercise_whole_root_fault(runtime, runtime.root, deadline, report,
                                         fault_directory=fault_directory)
    report['identity'] = runtime.measurement_identity()
    report['identity']['workload'] = 'original registered B via E2B SDK'
    report['identity']['gate_a_profile_sha256'] = runtime.args.save_profile_sha256
    report['identity']['hot_receipt_sha256'] = runtime.args.hot_receipt_sha256
    report['template_registration'] = runtime.template_registration
    client = PublicUnloadScenario(runtime.services.sdk_url, runtime.owner_key, runtime.foreign_key,
                                  runtime.services.center_config['deployment_id'], deadline)
    gate_c = getattr(runtime.args, 'gate_c', None)
    saved = save_parent(runtime, client, runtime.create_parameters(), runtime.root, deadline, report,
                        home_content=f'gate-c-{secrets.token_hex(16)}' if gate_c else None)
    workload, store, routes, b, checkpoint, adopted, physical = (
        saved.workload, saved.store, saved.routes, saved.b, saved.checkpoint, saved.adopted, saved.physical)
    expected, bundle, source_sdk, root_b = saved.expected, saved.bundle, saved.source_sdk, saved.root_b
    if gate_c:
        from training_checkpoint_gate_c import exercise_gate_c
        report['phase'] = 'whole-machine-' + gate_c
        report['gate_c'] = exercise_gate_c(runtime, saved, gate_c, deadline, same_vmm_probes)
    if getattr(runtime.args, 'gate_b_branch_restore', False):
        from training_checkpoint_gate_b import exercise_branch_restore
        from training_checkpoint_whole_root import prepare_c
        report['phase'] = 'branch-restore'
        output = runtime.root / 'gate-b-branch-restore'
        output.mkdir(mode=0o700)
        c = prepare_c(source_sdk, runtime.whole_root_packages, workload, root_b)
        write_once(output / 'original-parent-c.json', c)
        profile = dict(source=physical['source'], material_root=runtime.scope_profile['root'],
                       material_policy=dict(runtime.material_binding, storage_bytes=runtime.scope_profile['storage_bytes']))
        facts = exercise_branch_restore(profile, client, source_sdk, routes, store, workload, checkpoint,
                                        adopted, c['worker'], output, packages=runtime.whole_root_packages)
        write_once(output / 'branch-restore-result.json', facts)
        report['branch_restore'] = dict(complete=True, evidence='gate-b-branch-restore/branch-restore-result.json')
    reply_loss = getattr(runtime, 'save_reply_loss', None)
    if reply_loss is not None:
        report['phase'] = 'save-adopted-reply-readback'
        report['save_reply_loss'] = reply_loss.finish(saved)
    if runtime.args.gate_b_live_restore and reply_loss is None:
        from training_checkpoint_gate_b import restore_saved_session
        report['phase'] = 'session-restore'
        report['session_restore'] = dict(complete=False)
        if runtime.whole_root_packages is None:
            restore_saved_session(client, workload, store, runtime.root/'gate-b-live-restore', expected,
                                  checkpoint, adopted['manifest_sha256'], b, physical,
                                  report['session_restore'], fault_directory=runtime.args.gate_b_prepare_failure_directory)
        else:
            from training_checkpoint_whole_root import prepare_c, run_restore_slice
            output = runtime.root/'gate-b-live-restore'
            output.mkdir(mode=0o700)
            c = prepare_c(source_sdk, runtime.whole_root_packages, workload, root_b)
            write_once(output/'whole-root-c.json', c)
            run_restore_slice(client, source_sdk, routes, store, bundle, runtime.whole_root_packages,
                              workload, c, expected, physical, output, whole_root_scope=WHOLE_ROOT_SCOPE,
                              fault_directory=runtime.args.gate_b_prepare_failure_directory, failure_report=report)
            report['session_restore'] = dict(complete=True, scope=WHOLE_ROOT_SCOPE,
                evidence='gate-b-live-restore/whole-root-restore-result.json')
        report['same_vmm_after_restore'] = runtime.confirm_running(client.session, physical, deadline)
        write_once(runtime.root/'gate-b-live-carrier.json', report['same_vmm_after_restore'])
    delete_shared = getattr(runtime.args, 'gate_b_delete_shared', False)
    if delete_shared:
        from training_checkpoint_delete_shared import exercise_delete_shared
        report['phase'] = 'delete-shared'
        output = runtime.root / 'gate-b-delete-shared'
        output.mkdir(mode=0o700)
        report['delete_shared'] = exercise_delete_shared(runtime, saved, output)
    retire_parent(runtime, saved, deadline, report, retry_unavailable=bool(gate_c))
    if gate_c in HISTORY_MODES:
        report['phase'] = 'history-survivor-cold-fork'
        survivor = consume_survivor(runtime, saved, deadline)
        write_once(runtime.root/'gate-c-history-survivor.json', survivor)
        report['gate_c_history_survivor'] = survivor
    cold = runtime.args.cold_fork and not delete_shared
    whole_root_cold = cold and runtime.whole_root_packages is not None
    if cold:
        report['phase'] = 'cold-public-fork'
        if whole_root_cold:
            from training_checkpoint_whole_root import run_cold_slice
            output = runtime.root/'gate-b-whole-root-cold'
            output.mkdir(mode=0o700)
            report['settlement'] = run_cold_slice(runtime, client, routes, store, bundle, runtime.whole_root_packages,
                                                  workload, output, deadline, whole_root_scope=WHOLE_ROOT_SCOPE,
                                                  reply_loss=getattr(runtime.args, 'gate_b_fork_reply_loss', False))
            report['cold'] = dict(scope=WHOLE_ROOT_SCOPE, branch_count=2,
                                  evidence='gate-b-whole-root-cold')
        else:
            report['cold'] = consume(runtime, client, routes, workload, saved.saved_b, saved.pin, saved.key, expected['execution'],
                                     physical, store, deadline)
    if not whole_root_cold:
        report['settlement'] = runtime.settlement_evidence(deadline)
    need(runtime.role_configuration_facts() == runtime.configs, 'protected role files changed')
    retained = Path(runtime.scope_profile['root']) / ('adopted-' + report['host_adoption']['manifest_sha256'])
    if delete_shared:
        need(not os.path.lexists(retained), 'deleted B reappeared after original runtime settlement')
    else:
        meta = private_path(retained, directory=True).lstat()
        need(report['host_adoption']['seal']['directory'] == dict(device=meta.st_dev, inode=meta.st_ino),
             'published B was not retained through original runtime settlement')
    runtime.physical_complete = True
    report['saved_material_retained'] = not delete_shared
    report['phase'] = 'complete'
    report['complete'] = True


def main(*, matrix_configure=None, matrix_fault_directory=None, matrix_positive_only=False,
         matrix_normal_fork4=False, matrix_product_source=None, matrix_carrier_maintenance=False):
    parser = argparse.ArgumentParser(description=__doc__)
    add_arguments(parser)
    for name in ('save-profile', 'hot-receipt'):
        parser.add_argument('--' + name, type=Path, required=True)
        parser.add_argument('--' + name + '-sha256', required=True)
    parser.add_argument('--fixture-sha256', required=True)
    parser.add_argument('--tools-manifest', type=Path, required=True)
    parser.add_argument('--scenario-timeout', type=int, default=600)
    parser.add_argument('--cold-fork', action='store_true', help='restore this public B via one cold historical Fork')
    parser.add_argument('--gate-c', choices=GATE_C_MODES)
    parser.add_argument('--gate-b', action='store_true', help='use the approved memcg donor and two physical slots')
    parser.add_argument('--gate-b-fork-reply-loss', action='store_true',
                        help='abandon the initial reply after admission of the original whole-root cold Fork')
    parser.add_argument('--gate-b-delete-shared', action='store_true',
                        help='logically delete B while its original historical reader is held')
    parser.add_argument('--gate-b-branch-restore', action='store_true', help='Save and Restore a published branch beside its sibling')
    parser.add_argument('--gate-b-live-restore', action='store_true', help='Restore the same saved B over the live C')
    parser.add_argument('--gate-b-prepare-failure-directory', type=Path,
                        help='original producer barrier and 770 receipts for a definitive failed preparation')
    parser.add_argument('--whole-root-fork-fault-directory', type=Path)
    parser.add_argument('--whole-root-fork-fault-seal', type=Path)
    parser.add_argument('--whole-root-fork-fault-seal-sha256')
    parser.add_argument('--gate-a-save-reply-loss', action='store_true',
                        help='stop after the original Save and Host mTLS reply-loss verification')
    parser.add_argument('--gate-a-save-cleanup-directory', type=Path)
    parser.add_argument('--gate-a-save-cleanup-exit', action='store_true',
                        help='Destroy the original VM after host-only failed Save cleanup')
    parser.add_argument('--whole-root-packages-manifest', type=Path)
    parser.add_argument('--whole-root-packages-sha256')
    parser.add_argument('--whole-root-packages-source', type=Path)
    parser.add_argument('--whole-root-abc', choices=('delete', 'expiry', 'expiry-cold'))
    args = parser.parse_args()
    if matrix_configure is None:
        if matrix_fault_directory is not None or matrix_positive_only or matrix_product_source is not None:
            parser.error('protected matrix role preparation is required')
    elif matrix_positive_only == (matrix_fault_directory is not None):
        parser.error('select separately approved matrix-positive or the real fault supervisor')
    if matrix_normal_fork4 and (matrix_configure is None or not matrix_positive_only):
        parser.error('ordinary Fork(4) requires its approved positive matrix configuration')
    if matrix_carrier_maintenance and (matrix_normal_fork4 or matrix_configure is None
                                       or not matrix_positive_only or matrix_product_source is None):
        parser.error('carrier maintenance requires its own protected ordinary two-revision matrix')
    args.whole_root_matrix_carrier_maintenance = matrix_carrier_maintenance
    args.whole_root_matrix_normal_fork4 = matrix_normal_fork4
    args.whole_root_matrix_positive_only = matrix_positive_only
    args.whole_root_matrix_configure = matrix_configure
    args.whole_root_matrix_product_source = matrix_product_source
    args.whole_root_matrix_fault_directory = matrix_fault_directory
    package_inputs = (args.whole_root_packages_manifest, args.whole_root_packages_sha256,
                      args.whole_root_packages_source)
    need(not any(package_inputs) or (args.gate_b or args.gate_c) and all(package_inputs),
         'whole-root package flags form one complete input set')
    validate_gate_selection(gate_b=args.gate_b, cold_fork=args.cold_fork, live_restore=args.gate_b_live_restore,
                            gate_c=bool(args.gate_c), branch_restore=args.gate_b_branch_restore)
    need(not args.gate_c or matrix_configure is None, 'Gate C is independent of the B matrix')
    need(not args.gate_b_branch_restore or (all(package_inputs) and matrix_configure is None),
         'branch Restore requires its original whole-root package inputs and a single protected deployment')
    need(args.whole_root_abc not in ('expiry', 'expiry-cold') or args.scenario_timeout > ABC_A_RETENTION_MS // 1000,
         'A/B/C expiry needs time beyond the original A retention interval')
    fault = (args.whole_root_fork_fault_directory, args.whole_root_fork_fault_seal,
             args.whole_root_fork_fault_seal_sha256)
    need(not args.gate_b_fork_reply_loss or
         (args.gate_b and args.cold_fork and all(package_inputs) and matrix_configure is None
          and not any(fault) and not any((args.gate_c, args.gate_b_branch_restore, args.gate_b_live_restore,
                                         args.gate_b_delete_shared, args.gate_b_prepare_failure_directory,
                                         args.gate_a_save_cleanup_exit, args.gate_a_save_reply_loss,
                                         args.whole_root_abc))),
         'Fork reply loss requires one ordinary whole-root cold deployment')
    need(args.whole_root_abc is None or
         (all(package_inputs) and args.gate_b and args.cold_fork and matrix_configure is None
          and not any((args.gate_c, args.gate_b_branch_restore, args.gate_b_live_restore,
                       args.gate_b_delete_shared, args.gate_a_save_cleanup_exit,
                       args.gate_b_prepare_failure_directory)) and not any(fault)),
         'A/B/C requires one ordinary whole-root Gate B and its sealed packages')
    need(not any(fault) or all(fault) and args.gate_b and args.cold_fork and all(package_inputs) and matrix_configure is None,
         'fault media is reserved for one explicitly selected whole-root cold trial')
    validate_delete_shared_selection(
        args.gate_b_delete_shared, gate_b=args.gate_b, cold_fork=args.cold_fork,
        package_inputs=package_inputs, matrix=matrix_configure, fault_inputs=fault)
    need(args.gate_a_save_cleanup_exit == (args.gate_a_save_cleanup_directory is not None)
         and (not args.gate_a_save_cleanup_exit or
              args.gate_b and args.cold_fork and all(package_inputs) and matrix_configure is None
              and not any(fault) and not any((args.gate_c, args.gate_b_delete_shared, args.gate_b_branch_restore,
                                             args.gate_b_live_restore, args.gate_b_prepare_failure_directory))),
         'TargetEnded requires a separate approved whole-root Save cleanup deployment')
    need(not args.gate_a_save_reply_loss or
         (args.gate_b and args.gate_b_live_restore and all(package_inputs) and matrix_configure is None
          and not any(fault) and not any((args.gate_c, args.gate_b_branch_restore, args.gate_b_delete_shared,
                                         args.gate_a_save_cleanup_exit, args.gate_b_prepare_failure_directory,
                                         args.whole_root_abc))),
         'Save reply loss requires one ordinary whole-root live deployment')
    admission = nullcontext()
    if all(fault):
        from training_checkpoint_fork_fault_config import admit_fault_media
        admission = admit_fault_media(args.whole_root_fork_fault_seal, args.whole_root_fork_fault_seal_sha256)
    need(args.gate_b_prepare_failure_directory is None or args.gate_b_live_restore,
         'prepare failure is only valid for the Gate B live Restore slice')
    need(0 < args.scenario_timeout <= 3600 and os.access('/dev/kvm', os.R_OK | os.W_OK),
         'approved finite Linux KVM invocation required')
    sdk = importlib.metadata.distribution('e2b')
    need(sdk.version == '2.51.0' and json.loads(sdk.read_text('direct_url.json'))['vcs_info']['commit_id'] == SDK_COMMIT,
         'fixed original SDK is required')
    original_json(private_path(args.fixture), 1024**2, expected_sha256=args.fixture_sha256)
    root = private_path(args.run_root, directory=True)
    scenario = ('whole-root-save-reply-loss' if args.gate_a_save_reply_loss else
                'whole-root-save-cleanup-exit' if args.gate_a_save_cleanup_exit else
                'whole-root-fork-partial-start' if all(fault) else
                'whole-root-fork-reply-loss' if args.gate_b_fork_reply_loss else
                'session-restore-prepare-failure' if args.gate_b_prepare_failure_directory else
                'delete-shared' if args.gate_b_delete_shared else
                'branch-restore' if args.gate_b_branch_restore else
                'session-restore' if args.gate_b_live_restore else 'cold-fork' if args.gate_b else None)
    report = dict(kind=f'production-gate-b-{scenario}' if scenario else 'production-gate-a-save',
                  scope=f'same-deployment-{scenario}' if scenario else 'isolated-single-save', sdk_commit=SDK_COMMIT,
                  complete=False, phase='admission')
    if args.gate_c:
        report.update(kind='production-gate-c', scope=WHOLE_ROOT_SCOPE, mode=args.gate_c)
    runtime = None
    try:
        with admission:
            runtime = prepare(args, runtime_factory=GateARuntime)
        exercise(runtime, time.monotonic() + args.scenario_timeout, report)
    except Exception as error:
        report['failure'] = dict(error=type(error).__name__, **failure_details(error, None, report['phase']))
    finally:
        try:
            if runtime is not None:
                try:
                    runtime.finish(report)
                finally:
                    reply_loss = getattr(runtime, 'save_reply_loss', None)
                    if reply_loss is not None:
                        reply_loss.close()
        except Exception as error:
            report.update(complete=False, finish_failure=type(error).__name__)
        finally:
            if runtime is not None:
                os.close(runtime.lock)
            write_once(root / ('gate-c-result.json' if args.gate_c else 'gate-a-save-result.json'), report)
    return 0 if report['complete'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
