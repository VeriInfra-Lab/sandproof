"""Entry point for a protected template's cooperative preparation process."""

from contextlib import contextmanager, nullcontext
from functools import partial
import logging
import os
from pathlib import Path
from threading import Event, Thread

from .control import identifier
from .linux import ENVD_SHA256, WHOLE_ROOT_SCOPE, LinuxGuest, _write_control
from .service import serve_from_checkpoint

WORK = Path("/run/sandproof-hot-fanout")
CGROUP = Path("/sys/fs/cgroup/sandproof-hot-fanout")
PORTS = range(31000, 31100)
MOUNTINFO_LIMIT = 1024 * 1024
LOGGER = logging.getLogger(__name__)

def _configure_restore(restore, candidates, limits, native, envd, *, reuse_historical=True):
    from .checkpoint_fork import BranchListeners
    from .checkpoint_restore_resources import RestoreCgroupBudget, RestoreResources
    from .checkpoint_restore_routes import RestoreRoutes, RestoreSourceCredentials

    restore.product_required = True
    pool = candidates.cgroups
    try:
        if native is None or "memory" not in (pool.parent / "cgroup.controllers").read_text().split():
            raise ValueError("protected Restore memory controller unavailable")
        if "memory" not in (pool / "cgroup.controllers").read_text().split():
            _write_control(pool.parent / "cgroup.subtree_control", b"+memory")
        _write_control(pool / "memory.max", str(limits["pool_memory_bytes"]).encode())
        if int((pool / "memory.max").read_text()) != limits["pool_memory_bytes"]:
            raise OSError("protected Restore pool kernel limit changed")
        if "memory" not in (pool / "cgroup.subtree_control").read_text().split():
            _write_control(pool / "cgroup.subtree_control", b"+memory")
        budget = RestoreCgroupBudget(pool, limits["candidate_memory_bytes"])
        root = restore.owner.state.parent
        resources = RestoreResources(restore, root / "restore-allocations", budget, limits["disk_bytes"])
        credentials = RestoreSourceCredentials(restore.owner, restore.ingress)
        listeners = BranchListeners(restore.backend, native, root / "restore-listeners",
                                    workspace_envd=envd, reusable=True)
        routes = RestoreRoutes(restore, resources, restore.ingress, listeners, credentials.lookup, PORTS)
    except (OSError, ValueError) as error:
        LOGGER.warning("protected Restore resources unavailable (%s, errno=%s)",
                       type(error).__name__, getattr(error, "errno", None))
        return
    restore.product = resources, routes, credentials

    def limit(plan, scope):
        if restore._load(plan) is not None:
            resources.limit_candidate(plan, scope)
        elif (reuse_historical and plan.scope == restore.owner.scope == WHOLE_ROOT_SCOPE
              and plan.target.kind == "branch" and plan.target.generation == 1):
            budget.limit_initial_candidate(plan, scope)

    candidates.limit_candidate = limit


def _workspace_capability(scratch, probe):
    from .checkpoint import CaptureFailure

    ready = Event()
    failure = None

    def run():
        nonlocal failure
        try:
            probe(scratch)
        except (OSError, ValueError, RuntimeError) as error:
            failure = CaptureFailure("capture-tools-probe", error)
            LOGGER.warning("workspace tools probe failed (%s, errno=%s)",
                           type(error).__name__, getattr(error, "errno", None))
        else:
            ready.set()
            LOGGER.info("workspace tools probe ready")

    worker = Thread(target=run, name="workspace-tools", daemon=True)

    def start():
        LOGGER.info("protected 770 listener ready")
        worker.start()

    def available():
        # Workspace work can enter a CLONE_INTO_CGROUP path. Keep that
        # path closed until the background probe has fully exited.
        return ready.is_set() and not worker.is_alive()

    def capture_failure():
        if available():
            return None
        return failure or CaptureFailure("capture-tools-probe-pending", RuntimeError("probe not ready"))

    return start, available, worker, capture_failure


@contextmanager
def prepared_workspace(*, root, candidate_cgroups, runtime_id, incarnation, scope,
                       max_plans, max_bytes, volume_sizes, current_source, capture_boundary,
                       prove_continuity, registry=None, initial_checkpoint_id=None,
                       max_capture_history=None, capture_scratch=None, restore_resources=None,
                       staging_runtime_reserve_bytes=0,
                       native=None, historical_envd=None, require_deltafs=True, reuse_historical=True):
    """Bind workspace execution at the protected template preparation point.

    The caller owns the placement, the original runtime/incarnation and the
    workspace registry. The registry returns its actual Source and admits the
    exact capture plan only after fencing SDK writes and draining in-flight work.
    prove_continuity checks the same workload through the protected application
    boundary after resume, before normal SDK writes are admitted again.
    """
    from .checkpoint import CheckpointGuest
    from .checkpoint_candidate import CandidateScopes
    from .checkpoint_linux import DEADLINE, LinuxCheckpoint, Source, probe_workspace_tools, source_matches
    from .checkpoint_material import CheckpointMaterials, MaterialMounts, write_ext4_volume
    from .control import private_directory
    from . import whole_root

    root = Path(root)
    candidate_cgroups = Path(candidate_cgroups)
    if (not callable(prove_continuity) or root.resolve() != root
            or candidate_cgroups.resolve(strict=True) != candidate_cgroups
            or candidate_cgroups.parent != Path('/sys/fs/cgroup')):
        raise ValueError("workspace checkpoint paths must belong to protected guest startup")
    private_directory(root)
    start_probe, tools_available, probe_worker, capture_capability_failure = _workspace_capability(
        root / "capability", partial(probe_workspace_tools, require_deltafs=require_deltafs))
    whole = scope == whole_root.SCOPE
    if whole:
        if registry is None or not registry.whole_root:
            raise ValueError("whole-root checkpoint requires its protected boot registration")

    def wait_for_tools():
        # Only historical import waits. The boot identity listener and its old
        # donor probe keep their short deadlines.
        probe_worker.join(timeout=2 * DEADLINE)
        return not probe_worker.is_alive()

    if whole:
        registry.tools_available = lambda: wait_for_tools() and tools_available()

    def available():
        if not tools_available():
            return False
        if whole:
            # A historical VM can prepare from its adopted B before any
            # original source is admitted on that VM.
            return True
        try:
            source = current_source()
            return isinstance(source, Source) and source_matches(source)
        except (OSError, ValueError):
            return False

    @contextmanager
    def exact_capture(plan):
        with capture_boundary(plan) as source:
            registered = current_source() if registry is None else registry.source_for(plan.target)
            if not isinstance(source, Source) or source != registered:
                raise ValueError("capture is outside the registered workspace")
            yield source

    candidates = CandidateScopes(root / "candidates", candidate_cgroups)

    def encode(volume_root, volume, length):
        writer = whole_root.write_root_volume if whole and volume.name == "layer-00.ext4" else write_ext4_volume
        writer(volume_root, volume, length)

    backend = LinuxCheckpoint(root / "capture", capability=available, capture_boundary=exact_capture,
                              materials=CheckpointMaterials(root / "material", max_bytes=max_bytes,
                                                          volume_sizes=volume_sizes, encode=encode,
                                                          runtime_reserve_bytes=staging_runtime_reserve_bytes),
                              material_mounts=MaterialMounts(root / "mounts"),
                              candidate_scope=candidates.start, candidate_lookup=candidates.lookup,
                              candidate_retire=candidates.retire, prove_continuity=prove_continuity,
                              candidate_absent=candidates.absent,
                              capture_source=None if registry is None else lambda plan: registry.source_for(plan.target),
                              capture_scratch=capture_scratch,
                              capture_capability_failure=capture_capability_failure,
                              cleanup_continuity=None if registry is None else registry.prove_cleanup_continuity)
    with CheckpointGuest(root / "journal", runtime_id, incarnation, backend,
                         max_plans=max_plans, scope=scope, initial_checkpoint_id=initial_checkpoint_id,
                         max_capture_history=max_capture_history) as owner:
        if registry is None:
            yield owner, start_probe, wait_for_tools
        else:
            from .checkpoint_restore import RestoreGuest
            restore = RestoreGuest(
                owner, registry.source_for, candidates.lookup, ingress=registry,
                freeze_evidence=(restore_resources is not None
                                 and os.environ.get("SANDPROOF_RESTORE_FREEZE_EVIDENCE") == "1"),
            )
            if restore_resources is not None:
                _configure_restore(restore, candidates, restore_resources, native, historical_envd,
                                   reuse_historical=reuse_historical)
            yield restore, start_probe, wait_for_tools


def validate_frozen_mounts(lowers, mountinfo):
    """Require whole read-only filesystems with no visible writable alias."""
    mounts = []
    for row in mountinfo.splitlines():
        before, after = row.split(" - ", 1)
        _, _, device, root, target, options, *_ = before.split()
        _, _, super_options = after.split()
        mounts.append((target, device, root, "ro" in options.split(","),
                       "ro" in super_options.split(",")))
    for lower in lowers:
        matches = [mount for mount in mounts if mount[0] == os.fspath(lower)]
        if len(matches) != 1:
            raise ValueError("every frozen layer must be an exact mountpoint")
        _, device, root, readable_only, super_readonly = matches[0]
        if (root != "/" or not readable_only or not super_readonly
                or any(other_dev == device and not other_ro
                       for _, other_dev, _, other_ro, _ in mounts)):
            raise ValueError("frozen layer must have a read-only superblock and no writable alias")


def serve_prepared_checkpoint(
    checkpoint_id,
    frozen_lowers,
    envd,
    *,
    max_branches,
    max_batches,
    workload,
    default_user="ubuntu",
    default_workdir="/home/ubuntu",
    workspace=None,
    envd_sha256=ENVD_SHA256,
    whole_vm=False,
    whole_vm_branch_restore=False,
    historical_fork=False,
    historical_envd=None,
    require_deltafs=True,
    branchd_socket=None,
):
    """Called from the administrator-installed template at its first safe point.

    The template prepares the workload's memory in this process and supplies
    its sealed filesystem mounts. It leaves no other threads, children or
    inherited open descriptors at the boundary. This starts one donor in the
    current VM and binds control to its host-only vsock.
    """
    identifier(checkpoint_id)
    if (not callable(workload)
            or type(max_branches) is not int or not 1 <= max_branches <= 64
            or type(max_batches) is not int or not 1 <= max_batches <= 4096):
        raise ValueError("invalid prepared checkpoint configuration")
    if whole_vm_branch_restore and not (
        whole_vm and historical_fork and workspace is not None
        and workspace["scope"] == WHOLE_ROOT_SCOPE and workspace["restore_resources"] is not None
    ):
        raise ValueError("whole-VM branch Restore requires the protected whole-root product")
    lowers = tuple(Path(path) for path in frozen_lowers)
    if not lowers or any(not path.is_absolute() or path.resolve() != path for path in lowers):
        raise ValueError("frozen layer paths must be absolute and canonical")
    with Path("/proc/self/mountinfo").open("rb") as mountinfo:
        raw = mountinfo.read(MOUNTINFO_LIMIT + 1)
    if len(raw) > MOUNTINFO_LIMIT:
        raise ValueError("prepared checkpoint mount inventory exceeds its bound")
    validate_frozen_mounts(lowers, raw.decode())
    # Exclusive to the initial process. Restart can observe the existing
    # journal, but cannot create another donor with this checkpoint identity.
    WORK.mkdir(mode=0o700)
    CGROUP.mkdir()
    backend = LinuxGuest(WORK / "branches", CGROUP, lowers, envd,
                         default_user=default_user, default_workdir=default_workdir,
                         envd_sha256=envd_sha256, branchd_socket=branchd_socket)
    context = (nullcontext((None, None, None)) if workspace is None else
               prepared_workspace(**workspace, native=backend, historical_envd=historical_envd,
                                  require_deltafs=require_deltafs,
                                  reuse_historical=not whole_vm or whole_vm_branch_restore))
    with context as (checkpoint, start_probe, wait_for_tools):
        if historical_fork and checkpoint is not None:
            from .checkpoint_fork import BranchListeners, HistoricalForkGuest
            product = getattr(checkpoint, "product", None)
            registry = (checkpoint.ingress
                        if product is not None and (not whole_vm or whole_vm_branch_restore) else None)
            if whole_vm_branch_restore and registry is None:
                raise ValueError("whole-VM branch Restore registration is unavailable")
            listeners = BranchListeners(checkpoint.backend, backend, WORK / "historical-listeners",
                                        workspace_envd=historical_envd, reusable=registry is not None)
            checkpoint = HistoricalForkGuest(checkpoint, listeners, wait_for_tools=wait_for_tools,
                                             registry=registry, whole_vm_registrations=whole_vm_branch_restore)
        serve_from_checkpoint(backend, state=WORK / "journal", checkpoint_id=checkpoint_id,
                              max_branches=max_branches, max_batches=max_batches, ports=PORTS,
                              workload=workload, checkpoint=checkpoint, whole_vm=whole_vm,
                              after_listen=start_probe)
