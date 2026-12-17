"""Render the single existing #1030 assembly with a dedicated Gate A storage plan."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import argparse
from contextlib import nullcontext
import copy
import json
import os
import stat
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

from _center_host_services import identities
from _complete_runtime import complete_runtime
from _gate_a_save_config import (
    ABC_COPIES, ABC_OPERATIONS, ABC_RETAINED_MS, ABC_SESSIONS, WHOLE_ROOT_SCOPE,
    abc_material_budget, checkpoint_geometry, validate_gate_selection, value_or_error as need,
)
from _hot_fanout_config import (
    WHOLE_ROOT_B_ONLY_V7_REVISION, WHOLE_ROOT_CAPTURE_DIAG_V6_REVISION,
    WHOLE_ROOT_NORMAL_FORK4_REVISION, WHOLE_ROOT_TEMPLATE_ID,
    descriptor_digest,
)
from _gate_a_guest_assets import WORKLOAD, verify_assets
from lifecycle_unload_runtime import original_json
from tools.capture_acceptance import bind_settings, instantiate_copy_limits, require_capacity
from tools.check_kvm_host import trusted_path
from tools.ci_redis import check_material
from tools.runtime_acceptance_budget import profile_declaration, service_declarations
from tools.single_host_storage import deployment_directory, original_project, plan
from tools.system_acceptance import private_path, write_once
from tools.template_physical_storage import activation_budget

MIB = 1024**2


def read_original(path, digest, upper=65536):
    return original_json(private_path(path), upper, expected_sha256=digest)


def operator_seed(seed, *, namespace, uid, project_id, hard_bytes, hard_inodes, cgroup_parent=None):
    """Use the approved original seed and apply this trial's exact project and native identity."""
    seed = copy.deepcopy(seed)
    [row] = seed['capture_profile']['hosts']
    project = row['material_project']
    need(1000 <= uid < 2**32 - 2 and 0 < project_id < 2**32
         and 0 < hard_bytes < 2**63 and hard_bytes % 1024 == 0
         and project['hard_inodes'] <= hard_inodes < 2**63,
         'valid fresh UID, XFS project and hard limits required')
    project.update(project_id=project_id, hard_bytes=hard_bytes, hard_inodes=hard_inodes)
    seed['native'].update(namespace=namespace, uid_base=uid)
    if cgroup_parent is not None:
        seed['native']['host_resources']['cgroup_parent'] = cgroup_parent
    return seed


def retained_artifact_length(artifact):
    """Observe only the sealed source for preflight; runtime still requires its root projection."""
    path = Path(artifact['path'])
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, 'rb') as stream:
        info = os.fstat(stream.fileno())
        need(path.resolve(strict=True) == path and stat.S_ISREG(info.st_mode)
             and not info.st_mode & 0o222 and os.path.samestat(info, path.lstat()),
             'original retained donor path must be sealed during preflight')
        return info.st_size


def render(seed, donor, directory, binary_paths, redis, role_ids, host_reserve, *, cold_fork=False, gate_b=False, live_restore=False, planning_backing=None, matrix_peer=None, fork_fault=False, gate_c=False, branch_restore=False, normal_fork4=False, abc=None):
    validate_gate_selection(gate_b=gate_b, cold_fork=cold_fork, live_restore=live_restore,
                            revision=donor['binding']['revision'], gate_c=gate_c, branch_restore=branch_restore)
    if fork_fault:
        from training_checkpoint_fork_fault_config import REVISION
        need(gate_b and cold_fork and matrix_peer is None and donor['binding']['revision'] == REVISION,
             'exact independently sealed whole-root Fork fault capacity required')
    slots = 2 if gate_b else 1
    data = directory / 'data'
    run = data / 'r'
    native = copy.deepcopy(seed['native'])
    catalog = copy.deepcopy(seed['catalog'])
    registry = copy.deepcopy(seed['registry'])
    request = seed['request']
    binding = donor['binding']
    scope, save_bytes, store_bytes = checkpoint_geometry(donor)
    store_bytes = abc_material_budget(abc, scope, save_bytes, store_bytes, gate_b=gate_b,
                                      cold_fork=cold_fork, matrix=matrix_peer is not None, fault=fork_fault,
                                      other_slice=gate_c or branch_restore or live_restore)
    need(scope != WHOLE_ROOT_SCOPE or gate_b or gate_c, 'whole-root donor requires its isolated profile')
    shape = binding['resources']
    kernel, disk = (binding[key] for key in ('kernel', 'rootfs'))
    need(donor.get('workspace_profile_installed') is True and binding['owner'] == 1
         and 'fault_case' not in donor and shape['memory_mib'] == 2048
         and disk['size_bytes'] == shape['disk_bytes'] == 10 * 1024**3
         and donor['native_hot_fanout']['template']['descriptor_digest'] == list(descriptor_digest(binding))
         and len(bytes.fromhex(donor['tool_sha256'])) == 32,
         'exact new isolated donor bundle and complete approved descriptor required')
    need(not {'database', 'node_state_dir', 'chroot_base', 'templates'} & set(native)
         and native['memory_mib'] == 2048
         and set(request) == {'startup_timeout_ms', 'timeout_ms', 'max_lifetime_ms'}
         and all(type(value) is int and value > 0 for value in request.values()),
         'fresh original settings seed and explicit request deadlines required')
    bindings = [binding]
    need(not normal_fork4 or matrix_peer is not None, 'ordinary Fork(4) requires a separately approved peer')
    if matrix_peer is not None:
        matrix_revisions = ((WHOLE_ROOT_B_ONLY_V7_REVISION, WHOLE_ROOT_NORMAL_FORK4_REVISION)
                            if normal_fork4 else (WHOLE_ROOT_CAPTURE_DIAG_V6_REVISION, WHOLE_ROOT_B_ONLY_V7_REVISION))
        need(gate_b and cold_fork and not live_restore
             and (binding['revision'], matrix_peer['revision']) == matrix_revisions
             and matrix_peer['template_id'] == WHOLE_ROOT_TEMPLATE_ID
             and matrix_peer['owner'] == 1 and matrix_peer['resources'] == shape
             and matrix_peer['kernel']['sha256'] == kernel['sha256']
             and matrix_peer['rootfs']['sha256'] != disk['sha256']
             and matrix_peer['rootfs']['size_bytes'] == disk['size_bytes']
             and all(matrix_peer[kind]['path'] != binding[kind]['path'] for kind in ('kernel', 'rootfs')),
             'matrix capacity requires its independently reviewed and distinct original and peer descriptors')
        descriptor_digest(matrix_peer)
        bindings.append(matrix_peer)
    asset_bytes = 0
    for item in bindings:
        for kind in ('kernel', 'rootfs'):
            artifact = item[kind]
            observed = (trusted_path(Path(artifact['path'])).stat().st_size if planning_backing is None
                        else retained_artifact_length(artifact))
            need(observed == artifact['size_bytes'], 'original donor artifact length changed')
            asset_bytes += observed
    need(asset_bytes <= registry['max_artifact_bytes_global'],
         'staged donors exceed the approved original physical registry ceiling')
    registry.update(max_templates_global=len(bindings), max_templates_per_tenant=len(bindings),
                    max_artifact_bytes_global=asset_bytes, max_artifact_bytes_per_tenant=asset_bytes)
    catalog['templates'] = [binding]
    catalog['compute_limits'].update(
        max_vcpus_per_tenant=slots * shape['cpu_count'], max_vcpus_global=slots * shape['cpu_count'],
        max_memory_bytes_per_tenant=slots * shape['host_memory_bytes'],
        max_memory_bytes_global=slots * shape['host_memory_bytes'])
    original_cleanup = native['cleanup_reserve_bytes']
    native.update(database=str(run/'db/controller.db'), node_state_dir=str(run/'state'),
                  chroot_base=str(run/'p/v'), templates=copy.deepcopy(catalog),
                  kernel=kernel['path'], rootfs=disk['path'], max_active_global=slots, max_active_per_tenant=slots,
                  vcpu_count=shape['cpu_count'], max_disk_bytes_global=slots * disk['size_bytes'] + original_cleanup,
                  max_disk_bytes_per_tenant=slots * disk['size_bytes'])
    native['host_resources']['memory_max_bytes'] = shape['host_memory_bytes']
    for field in ('firecracker', 'jailer'):
        trusted_path(Path(native[field]))
    catalog['templates'] = bindings
    retained = ABC_SESSIONS if abc else 5 if matrix_peer is not None else (2 if cold_fork or live_restore or branch_restore or gate_c else 1)
    native = complete_runtime(native, slots=slots, inbox_sessions=retained)
    native['bounded_host']['physical_storage']['filesystem_overhead_bytes'] = 64 * MIB
    captures = [instantiate_copy_limits(capture, native, catalog)
                for capture in bind_settings(seed['capture_profile'], [run])]
    overlap = require_capacity(captures[0], native, retained)
    project_floor = ((overlap + store_bytes + 1023) // 1024) * 1024

    ids = identities(*role_ids, uid_base=native['uid_base'])
    common = data / 'sp292-00000000000000000000000000000000'
    center = common / 'center'
    layout = dict(hosts=[run], center_identity=ids['center'], center_control=center/'control',
                  assets=center/'assets', writer=center/'writer', registry=center/'registry',
                  redis=common/'redis', logs=run/'control-logs', host_controls=[run/'control'])
    peaks = service_declarations(layout, ids, binary_paths, asset_bytes, redis, None, captures)
    profile = profile_declaration([native], [catalog], layout, registry=registry, service_peaks=peaks,
                                  activation_ceiling_bytes=seed['activation_ceiling_bytes'],
                                  physical_inodes=None if gate_b or gate_c else 8192,
                                  derive_physical_inodes=gate_b or gate_c)
    project = original_project(profile, captures, data)
    need(project['hard_bytes'] >= project_floor, 'project does not cover the original overlap plus the Save store')
    fixture = dict(native=native, catalog=catalog, registry=registry,
                   activation_ceiling_bytes=seed['activation_ceiling_bytes'], **request)
    save = dict(scope=scope, workload=WORKLOAD,
                tool_sha256=donor['tool_sha256'], root=str(run/'checkpoint-materials'),
                storage_bytes=save_bytes, max_checkpoints=ABC_COPIES if abc else 2 if scope == WHOLE_ROOT_SCOPE else 1,
                max_bytes=store_bytes, stream_timeout_ms=90000,
                limits=dict(max_operations=ABC_OPERATIONS if abc else 10 if matrix_peer is not None else 4,
                            max_storage_bytes_per_owner=store_bytes,
                            max_executions_per_owner=4 if matrix_peer is not None or fork_fault else (3 if gate_b or gate_c else 1),
                            default_retention_ms=ABC_RETAINED_MS if abc or matrix_peer is not None else 600000,
                            max_retention_ms=1200000,
                            result_retention_ms=ABC_RETAINED_MS if abc or matrix_peer is not None else 600000))
    observed = plan(profile, directory if planning_backing is None else planning_backing,
                    image_bytes=None, host_reserve_bytes=host_reserve)
    summary = dict(project=project, physical_inodes=profile['filesystem_overhead_inodes'],
                   capture_overlap_floor_bytes=overlap,
                   project_size_floor_bytes=project_floor, activation=activation_budget(profile),
                   storage=observed, run_root=str(run))
    if matrix_peer is not None:
        [cache] = profile['host_template_caches']
        summary.update(slots=slots, retained_sessions=retained, branch_count=4,
                       center_asset_bytes=asset_bytes, host_cache_bytes=cache['artifact_bytes'])
    return dict(fixture=fixture, physical_profile=profile, capture_settings=captures,
                save_profile=save, build_summary=summary)


def capacity_contract(summary):
    """Path-independent preflight facts that must match the projected deployment."""
    return dict(project=summary['project'], physical_inodes=summary['physical_inodes'],
                required_inodes=summary['activation']['required_inodes'],
                required_bytes=summary['activation']['required_bytes'],
                capture_overlap_floor_bytes=summary['capture_overlap_floor_bytes'],
                project_size_floor_bytes=summary['project_size_floor_bytes'],
                image_bytes=summary['storage']['image_bytes'])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for field in ('seed', 'hot-receipt', 'tools-manifest', 'storage-parent', 'center', 'host', 'redis-material', 'output'):
        parser.add_argument('--'+field, type=Path, required=True)
    for field in ('candidate', 'tree', 'seed-sha256', 'hot-receipt-sha256'):
        parser.add_argument('--'+field, required=True)
    for field in ('center-uid', 'center-gid', 'redis-uid', 'redis-gid', 'host-reserve-bytes'):
        parser.add_argument('--'+field, type=int, required=True)
    parser.add_argument('--cold-fork', action='store_true', help='budget two retained sessions on one physical slot')
    parser.add_argument('--gate-b', action='store_true', help='use the approved memcg donor and two physical slots')
    parser.add_argument('--gate-b-branch-restore', action='store_true', help='budget two branches and one Restore candidate')
    parser.add_argument('--gate-b-live-restore', action='store_true', help='use the registered MEMCG SDK Restore donor')
    parser.add_argument('--gate-c', action='store_true', help='budget original whole-machine Gate C')
    parser.add_argument('--matrix-peer', type=Path, help='independently reviewed projected B-only v7 binding')
    parser.add_argument('--matrix-peer-sha256')
    parser.add_argument('--whole-root-fork-fault-seal', type=Path)
    parser.add_argument('--whole-root-fork-fault-seal-sha256')
    parser.add_argument('--whole-root-abc', choices=('delete', 'expiry'))
    a = parser.parse_args()
    fault = a.whole_root_fork_fault_seal, a.whole_root_fork_fault_seal_sha256
    need(not any(fault) or all(fault) and a.gate_b and a.cold_fork and a.matrix_peer is None,
         'fault seal is only accepted for a standalone whole-root cold Fork')
    admission = nullcontext()
    if all(fault):
        from training_checkpoint_fork_fault_config import admit_fault_media
        admission = admit_fault_media(*fault)
    need(bool(a.matrix_peer) == bool(a.matrix_peer_sha256), 'matrix peer binding and independent SHA required together')
    matrix_peer = read_original(a.matrix_peer, a.matrix_peer_sha256) if a.matrix_peer else None
    git = ['git', '-C', str(ROOT)]
    need(os.geteuid() == 0 and a.host_reserve_bytes > 0
         and subprocess.check_output([*git, 'rev-parse', 'HEAD', 'HEAD^{tree}'], text=True).splitlines()
            == [a.candidate, a.tree]
         and not subprocess.check_output([*git, 'status', '--porcelain']),
         'root-owned staging for the clean exact reviewed candidate required')
    output = private_path(a.output, directory=True)
    receipt = read_original(a.hot_receipt, a.hot_receipt_sha256)
    with admission:
        validate_gate_selection(gate_b=a.gate_b, cold_fork=a.cold_fork, live_restore=a.gate_b_live_restore,
                                revision=receipt['binding']['revision'], gate_c=a.gate_c, branch_restore=a.gate_b_branch_restore)
        storage = deployment_directory(a.storage_parent)
        verify_assets(receipt, read_original(a.tools_manifest, receipt['tool_sha256']),
                      projected_root=storage.parent / 'donor', gate_b=a.gate_b, gate_c=a.gate_c)
        results = render(read_original(a.seed, a.seed_sha256, 1024**2), receipt, storage,
                         dict(center=trusted_path(a.center), host=trusted_path(a.host)),
                         check_material(a.redis_material, protected=True),
                         (a.center_uid, a.center_gid, a.redis_uid, a.redis_gid), a.host_reserve_bytes, cold_fork=a.cold_fork,
                         gate_b=a.gate_b, live_restore=a.gate_b_live_restore, matrix_peer=matrix_peer, fork_fault=all(fault),
                         gate_c=a.gate_c, branch_restore=a.gate_b_branch_restore, abc=a.whole_root_abc)
    for name, value in results.items():
        write_once(output / (name.replace('_', '-') + '.json'), value)
    print(json.dumps(results['build_summary'], indent=2, sort_keys=True))
    return 0 if results['build_summary']['storage']['fits'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
