"""CRIU 4.1.1 and DeltaFS execution for the protected single-workspace profile.

The DeltaFS ioctl layout and checkpoint mode follow DeltaBox at
1054de552758229f34daebd34f696da0d56e7919 (MIT, DELTABOX-LICENSE).
"""

from contextlib import contextmanager
import ctypes
from dataclasses import asdict, dataclass
import fcntl
import json
import os
from pathlib import Path
import select
import signal
import socket
import shutil
import stat
import subprocess
import sys
import tempfile
import time

from .control import private_directory, sync_directory
from .linux import MS_NODEV, MS_NOEXEC, MS_NOSUID, OVERLAY_PATH, _checked, _mount

CRIU = "/usr/lib/sandproof-checkpoint/criu"
NSENTER = "/usr/bin/nsenter"
ENV = {"LANG": "C", "PATH": "/usr/sbin:/usr/bin:/sbin:/bin"}
WORKSPACE = "/work"
DEADLINE = 5


@contextmanager
def _process_directory(pid):
    fd = os.open(f"/proc/{pid}", os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC)
    try:
        yield fd
    finally:
        os.close(fd)


@dataclass(frozen=True)
class Process:
    pid: int
    start_ticks: int
    pid_namespace: int

    @classmethod
    def read(cls, pid):
        with _process_directory(pid) as directory:
            return cls._read_directory(pid, directory)

    @classmethod
    def _read_directory(cls, pid, directory):
        values = cls._stat_fields(directory)
        if values[0] in ("Z", "X"):
            raise ProcessLookupError("checkpoint process is gone")
        namespace = os.stat("ns/pid", dir_fd=directory).st_ino
        return cls(pid, int(values[19]), namespace)

    @staticmethod
    def _stat_fields(directory):
        with os.fdopen(os.open("stat", os.O_RDONLY | os.O_CLOEXEC, dir_fd=directory)) as stream:
            _, _, fields = stream.read().rpartition(") ")
        values = fields.split()
        if len(values) <= 19:
            raise ProcessLookupError("checkpoint process is gone")
        return values

    def current(self):
        try:
            return self == self.read(self.pid)
        except FileNotFoundError:
            return False
        except ProcessLookupError:
            return False


@dataclass(frozen=True)
class Source:
    """Trusted template binding. The dedicated cgroup contains the workload only."""

    init: Process
    worker: Process
    scope: Path
    merged: Path
    lowers: tuple[Path, ...]
    upper: Path


@dataclass(frozen=True)
class Candidate:
    """A private, network-isolated namespace with only its keeper initially live."""

    init: Process
    scope: Path
    merged: Path


class _IoctlArgs(ctypes.Structure):
    _fields_ = [("options", ctypes.c_uint64), ("options_len", ctypes.c_uint32)]


def _delta_checkpoint(merged, lowers, upper, work):
    paths = (merged, *lowers, upper, work)
    if any(not OVERLAY_PATH.fullmatch(str(p)) or p.resolve(strict=True) != p for p in paths):
        raise ValueError("invalid DeltaFS layer path")
    options = os.fsencode(f"lowerdir={':'.join(map(str, lowers))},upperdir={upper},"
                          f"workdir={work},ovl_kind=ckpt")
    if not 0 < len(options) < os.sysconf("SC_PAGE_SIZE"):
        raise ValueError("DeltaFS option length exceeds kernel limit")
    buffer = ctypes.create_string_buffer(options)
    args = _IoctlArgs(ctypes.addressof(buffer), len(options))
    command = (1 << 30) | (ctypes.sizeof(args) << 16) | (ord("O") << 8) | 1
    directory = os.open(merged, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fcntl.ioctl(directory, command, args)
    finally:
        os.close(directory)


def _pids(scope):
    return {int(pid) for pid in (scope / "cgroup.procs").read_text().splitlines()}


def _state(pid):
    with (Path("/proc") / str(pid) / "status").open() as source:
        for line in source:
            if line.startswith("State:"):
                return line.split()[1]
    raise OSError("checkpoint process state unavailable")


def _wait(condition):
    until = time.monotonic() + DEADLINE
    while not condition():
        if time.monotonic() >= until:
            raise TimeoutError("checkpoint observation expired")
        time.sleep(0.02)


def _workspace_matches(init, merged):
    if not init.current():
        return False
    with_workspace = Path("/proc") / str(init.pid) / "root" / WORKSPACE.lstrip("/")
    try:
        return os.path.samestat(with_workspace.stat(), merged.stat()) and init.current()
    except FileNotFoundError:
        return False


def source_matches(source):
    worker = source.worker
    return (worker.pid_namespace == source.init.pid_namespace and worker.current()
            and _pids(source.scope) == {worker.pid}
            and _workspace_matches(source.init, source.merged)
            and _workspace_matches(worker, source.merged))


def _worker_observation(source, poll):
    worker = source.worker
    state = None
    namespace_verified = False
    try:
        with _process_directory(worker.pid) as directory:
            values = Process._stat_fields(directory)
            if int(values[19]) == worker.start_ticks:
                state = values[0]
                try:
                    namespace_verified = os.stat("ns/pid", dir_fd=directory).st_ino == worker.pid_namespace
                except FileNotFoundError:
                    pass
        current = namespace_verified and state not in ("Z", "X")
    except (FileNotFoundError, ProcessLookupError):
        current = False
    except OSError:
        current = None
    try:
        in_scope = _pids(source.scope) == {worker.pid}
    except OSError:
        in_scope = None
    return {"process": asdict(worker), "current": current, "state": state,
            "state_namespace_verified": namespace_verified, "exclusive_cgroup": in_scope,
            "pidfd_exit_ready": bool(poll.poll(0))}


def _require_workspace_tree(source):
    inventories = ((Path("/proc/self/mountinfo"), source.merged),
                   (Path(f"/proc/{source.worker.pid}/mountinfo"), Path(WORKSPACE)))
    for inventory, root in inventories:
        with inventory.open() as stream:
            data = stream.read(1024 * 1024 + 1)
        if (len(data) > 1024 * 1024 or any(
                line.split(" ", 5)[4].startswith(f"{root}/") for line in data.splitlines())):
            raise ValueError("nested mounts are outside the checkpoint workspace")


def _check_workload_files(process):
    root = process / "root"
    workspace = WORKSPACE + "/"
    for link in (process / "fd").iterdir():
        name = os.readlink(link)
        information = link.stat()
        if name == "/dev/null" and os.path.samestat(information, (root / "dev/null").stat()):
            continue
        if (not name.startswith(workspace) or not stat.S_ISREG(information.st_mode)
                or not os.path.samestat(information, (root / name.lstrip("/")).stat())):
            raise ValueError("open descriptor is outside the checkpoint file profile")
    with (process / "maps").open() as mappings:
        for line in mappings:
            protection = line.split(None, 2)[1]
            if protection[1] == "w" and protection[3] == "s":
                raise ValueError("shared writable mappings are outside the checkpoint profile")


class ToolExitUnknown(OSError):
    """The original tool group can still own namespace and scratch resources."""


def _run_tool(argv, *, fds=(), timeout=30, require_group_exit=False):
    child = subprocess.Popen(
        argv, env=ENV, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL, pass_fds=fds, start_new_session=True,
    )
    try:
        status = child.wait(timeout)
    except subprocess.TimeoutExpired as error:
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        except OSError as signal_error:
            raise ToolExitUnknown("checkpoint tool group termination is unconfirmed") from signal_error
        try:
            child.wait(timeout=DEADLINE)
            _require_tool_group_exit(child.pid)
        except subprocess.TimeoutExpired as wait_error:
            raise ToolExitUnknown("checkpoint tool group termination is unconfirmed") from wait_error
        raise OSError("checkpoint tool timed out") from error
    if require_group_exit:
        _require_tool_group_exit(child.pid)
    if status != 0:
        raise OSError("checkpoint tool exited unsuccessfully")


def _require_tool_group_exit(pid):
    try:
        os.killpg(pid, 0)
    except ProcessLookupError:
        return
    except OSError as error:
        raise ToolExitUnknown("checkpoint tool group exit is unconfirmed") from error
    raise ToolExitUnknown("checkpoint tool group still exists")


def _criu(init, action, images, work, *options, scope=None):
    if not init.current():
        raise ProcessLookupError("checkpoint namespace keeper exited")
    fds = []
    try:
        with _process_directory(init.pid) as directory:
            if init != Process._read_directory(init.pid, directory):
                raise ProcessLookupError("checkpoint namespace keeper changed")
            namespace_args = []
            for kind, option in (("mnt", "mount"), ("pid", "pid"), ("net", "net")):
                fd = os.open(f"ns/{kind}", os.O_RDONLY, dir_fd=directory)
                fds.append(fd)
                namespace_args.append(f"--{option}=/proc/self/fd/{fd}")
            if (init != Process._read_directory(init.pid, directory)
                    or os.fstat(fds[1]).st_ino != init.pid_namespace):
                raise ProcessLookupError("checkpoint namespace changed")
        argv = [NSENTER, *namespace_args, "--", CRIU, "--no-default-config", action,
                "-D", str(images), "-W", str(work), "--shell-job", "--file-locks",
                "--manage-cgroups=ignore", *map(str, options)]
        if scope is not None:
            # setns changes namespace membership, not cgroup ownership. Place
            # the launcher in the reserved scope before it can fork CRIU.
            membership = os.open(scope / "cgroup.procs", os.O_WRONLY | os.O_NOFOLLOW)
            fds.append(membership)
            argv = [sys.executable, "-I", "-c",
                    "import os,sys; os.write(int(sys.argv[1]), b'0'); "
                    "os.close(int(sys.argv[1])); os.execv(sys.argv[2], sys.argv[2:])",
                    str(membership), *argv]
        _run_tool(argv, fds=fds, require_group_exit=action == "dump")
    finally:
        for fd in fds:
            os.close(fd)


def _write_receipt(slot, receipt, name="complete"):
    with (slot / (name + ".new")).open("x", encoding="utf-8") as ready:
        json.dump(receipt, ready, separators=(",", ":"))
        ready.flush()
        os.fsync(ready.fileno())
    (slot / (name + ".new")).rename(slot / name)
    sync_directory(slot)
    sync_directory(slot.parent)


def _read_receipt(slot):
    try:
        return json.loads((slot / "complete").read_bytes())
    except FileNotFoundError:
        return None


def _sync_filesystem(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        libc = ctypes.CDLL(None, use_errno=True)
        if libc.syncfs(fd) != 0:
            raise OSError(ctypes.get_errno(), "sync checkpoint filesystem")
    finally:
        os.close(fd)


class LinuxCheckpoint:
    """Trusted template callbacks provide the protected resource bindings.

    capture_boundary(plan) is a context manager entered with SDK streams drained
    and new writers fenced. candidate_scope(plan, material) reserves and
    records the private mount/cgroup before launching the namespace keeper.
    candidate_lookup(plan) and candidate_retire(plan) use that same reservation.
    All callbacks are local to the protected template, never taken from JSON.
    """

    def __init__(self, paths, *, capability, capture_boundary, materials, material_mounts,
                 candidate_scope, candidate_lookup, candidate_retire, prove_continuity=None,
                 capture_mode="stable", candidate_absent=None, capture_source=None,
                 capture_scratch=None, cleanup_continuity=None):
        self.paths = Path(paths)
        private_directory(self.paths)
        self.capability = capability
        self.capture_boundary = capture_boundary
        self.materials = materials
        self.material_mounts = material_mounts
        self.candidate_scope = candidate_scope
        self.candidate_lookup = candidate_lookup
        self.candidate_retire = candidate_retire
        self.candidate_absent = candidate_absent
        self.capture_source = capture_source
        self.capture_scratch = capture_scratch
        self.cleanup_continuity = cleanup_continuity
        if capture_mode not in ("stable", "delta"):
            raise ValueError("invalid protected capture mode")
        self.capture_mode = capture_mode
        self.prove_continuity = prove_continuity

    def available(self):
        return self.materials is not None and self.material_mounts is not None and bool(self.capability())

    def capture_available(self, plan):
        if not self.available():
            return False
        if self.capture_scratch is not None and (self.paths / ".scratch").exists():
            return False
        if self.capture_mode == "stable" and self.capture_source is not None:
            try:
                source = self.capture_source(plan)
                self.materials.require_capacity(plan, (self.paths / plan.operation_id / "images", source.merged))
            except (OSError, ValueError):
                return False
        return True

    def execute(self, plan):
        if plan.kind == "capture":
            self._capture(plan)
        else:
            self._prepare(plan)

    def _capture(self, plan):
        # This profile has one original active upper. Its next upper must be
        # reconciled by the protected template before another capture.
        if self.capture_mode == "delta" and any((slot / "upper").is_dir() for slot in self.paths.iterdir()):
            raise ValueError("checkpoint source upper requires reconciliation")
        with self._capture_scratch() as scratch:
            receipt = self._capture_once(plan, scratch)
        _write_receipt(self.paths / plan.operation_id, receipt)

    @contextmanager
    def _capture_scratch(self):
        if self.capture_scratch is None:
            yield None
            return
        path = self.paths / ".scratch"
        path.mkdir(mode=0o700)
        libc = ctypes.CDLL(None, use_errno=True)
        size, inodes = self.capture_scratch
        try:
            _mount(libc, "tmpfs", path, "tmpfs", flags=MS_NODEV | MS_NOEXEC | MS_NOSUID,
                   options=f"mode=0700,size={size},nr_inodes={inodes}")
        except OSError:
            path.rmdir()
            raise
        try:
            yield path
        except ToolExitUnknown:
            # Preserve the bounded mount and stop new captures until original
            # runtime teardown can prove the tool and mount are both gone.
            raise
        except BaseException:
            self._unmount_capture_scratch(libc, path)
            raise
        else:
            self._unmount_capture_scratch(libc, path)

    @staticmethod
    def _unmount_capture_scratch(libc, path):
        _checked(libc.umount2(os.fsencode(path), 0), "unmount capture scratch")
        path.rmdir()

    def _capture_once(self, plan, scratch):
        slot = self.paths / plan.operation_id
        with self.capture_boundary(plan) as source:
            worker = source.worker
            if not source_matches(source):
                raise ValueError("unsupported workload scope")
            process = Path("/proc") / str(worker.pid)
            if (sum(1 for _ in (process / "task").iterdir()) != 1
                    or (process / "task" / str(worker.pid) / "children").read_text().strip()
                    or _state(worker.pid) not in ("R", "S")):
                raise ValueError("unsupported workload activity")
            slot.mkdir(mode=0o700)
            # Upper/work must share a filesystem with the old upper. The
            # protected template configures paths on the workspace backing disk.
            scratch = slot if scratch is None else scratch
            if scratch != slot and not os.path.samefile(scratch, process / "root" / scratch.relative_to("/")):
                raise ValueError("original source cannot see bounded capture scratch")
            images, logs = scratch / "images", scratch / "logs"
            images.mkdir(mode=0o700)
            logs.mkdir(mode=0o700)
            if self.capture_mode == "delta":
                for name in ("upper", "work"):
                    (slot / name).mkdir(mode=0o700)
            fd = os.pidfd_open(worker.pid)
            try:
                poll = select.poll()
                poll.register(fd, select.POLLIN)
            except BaseException:
                os.close(fd)
                raise
            observations = {}
            phase = "stop"
            try:
                if not worker.current():
                    raise ProcessLookupError("checkpoint workload changed")
                observations["before_stop"] = _worker_observation(source, poll)
                signal.pidfd_send_signal(fd, signal.SIGSTOP)
                try:
                    _wait(lambda: _state(worker.pid) == "T")
                    if (not worker.current() or _pids(source.scope) != {worker.pid}
                            or sum(1 for _ in (process / "task").iterdir()) != 1
                            or (process / "task" / str(worker.pid) / "children").read_text().strip()
                            or not _workspace_matches(worker, source.merged)):
                        raise ValueError("checkpoint workload scope changed")
                    _check_workload_files(process)
                    values = next(row.split()[1:] for row in (process / "status").read_text().splitlines()
                                  if row.startswith("NSpid:"))
                    phase = "criu-dump"
                    _criu(source.init, "dump", images, logs,
                          "-t", int(values[-1]), "--leave-stopped")
                    observations["after_dump"] = _worker_observation(source, poll)
                    _sync_filesystem(images)
                    if self.capture_mode == "delta":
                        phase = "delta-switch"
                        _delta_checkpoint(source.merged, source.lowers, slot / "upper", slot / "work")
                        _sync_filesystem(source.upper)
                        roots = (images, source.upper, *source.lowers)
                    else:
                        phase = "seal-stable-workspace"
                        _require_workspace_tree(source)
                        roots = (images, source.merged)
                        records = self.materials.capture(plan, roots)
                        observations["after_seal"] = _worker_observation(source, poll)
                finally:
                    if not isinstance(sys.exc_info()[1], ToolExitUnknown) and not poll.poll(0):
                        signal.pidfd_send_signal(fd, signal.SIGCONT)

                if self.capture_mode == "delta":
                    phase = "seal-delta-material"
                    records = self.materials.capture(plan, roots)
                    observations["after_seal"] = _worker_observation(source, poll)

                def ran_or_exited():
                    current = _worker_observation(source, poll)
                    return current["pidfd_exit_ready"] or current["state"] in ("R", "S")

                phase = "resume-source"
                _wait(ran_or_exited)
                if not source_matches(source) or poll.poll(0):
                    raise OSError("original checkpoint source did not continue")
                phase = "prove-source-continuity"
                if self.prove_continuity is not None and self.prove_continuity(plan, source) is not True:
                    raise OSError("original checkpoint source continuation unconfirmed")
                if not source_matches(source) or poll.poll(0):
                    raise OSError("original checkpoint source changed during continuation")
            except (OSError, ValueError, RuntimeError) as error:
                observations["failure"] = {"phase": phase, "error": type(error).__name__,
                                           "errno": getattr(error, "errno", None)}
                raise
            finally:
                try:
                    observations["after_resume"] = _worker_observation(source, poll)
                    _write_receipt(slot, observations, name="source-observation")
                except (OSError, ValueError, RuntimeError):
                    if "failure" not in observations:
                        raise
                finally:
                    os.close(fd)
        observed = observations["after_resume"]
        if (observed["current"] is not True or observed["exclusive_cgroup"] is not True
                or observed["pidfd_exit_ready"] or observed["state"] not in ("R", "S")):
            raise OSError("checkpoint source continuation is no longer confirmed")
        return {"workspace": WORKSPACE, "process": asdict(worker),
                "checkpoint_id": plan.checkpoint_id, "files": records,
                "source_observation": observed}

    def export_materials(self, plan):
        if self.observe(plan) is None:
            raise ValueError("capture has no completion receipt")
        return self.materials.export(plan)

    def retire_capture(self, plan):
        if plan.kind != "capture" or self.capture_mode != "stable":
            return False
        slot = self.paths / plan.operation_id
        # Neither a delta upper nor a foreign mount belongs to stable capture
        # staging, even if the original journal has a completion receipt.
        if slot.is_symlink() or any(os.path.lexists(slot / name) for name in ("upper", "work")):
            return False
        if slot.exists():
            with Path("/proc/self/mountinfo").open() as stream:
                mounts = stream.read(1024**2 + 1)
            if len(mounts) > 1024**2:
                return False
            for line in mounts.splitlines():
                target = line.split(None, 5)[4]
                if target == str(slot) or target.startswith(str(slot) + "/"):
                    return False
        self.materials.retire_capture(plan)
        if slot.exists():
            shutil.rmtree(slot)
        sync_directory(self.paths)
        return True

    def capture_cleanup_continuity(self, plan, receipt):
        if self.capture_mode != "stable" or self.capture_source is None or self.cleanup_continuity is None:
            return False
        try:
            source = self.capture_source(plan)
            return (asdict(source.worker) == receipt["process"] and source_matches(source)
                    and _state(source.worker.pid) in {"R", "S"}
                    and self.cleanup_continuity(plan, source) is True
                    and source_matches(source) and _state(source.worker.pid) in {"R", "S"})
        except (KeyError, OSError, ValueError, RuntimeError):
            return False

    def import_materials(self, plan, host_manifest, original_operation, original_source, readers):
        self.materials.import_adopted(plan, host_manifest, original_operation, original_source, readers)

    def observe_import(self, plan):
        return self.materials.imported(plan).prepare == plan

    def _prepare(self, plan):
        imported = self.materials.imported(plan)
        material = self.material_mounts.mount(plan, imported)
        if material.imported != imported or len(material.lowers) != len(imported.layers):
            raise ValueError("mounted material differs from the verified volumes")
        candidate = self.candidate_scope(plan, material)
        if not _workspace_matches(candidate.init, candidate.merged):
            raise ValueError("candidate workspace mismatch")
        slot = self.paths / plan.operation_id
        slot.mkdir(mode=0o700)
        _criu(candidate.init, "restore", material.images, slot, "--restore-detached",
              "--leave-stopped", scope=candidate.scope)
        occupancy = self.material_mounts.occupancy(imported)
        if occupancy != material.occupancy:
            raise OSError("checkpoint material occupancy changed while preparing")
        receipt = self._candidate_receipt(plan, candidate, occupancy)
        if receipt is None:
            raise OSError("CRIU candidate not present in its exact scope")
        _write_receipt(slot, receipt)

    def observe(self, plan):
        receipt = _read_receipt(self.paths / plan.operation_id)
        if receipt is None:
            return receipt
        if plan.kind == "capture":
            if "source_observation" not in receipt or not Process(**receipt["process"]).current():
                return None
            return receipt
        candidate = self.candidate_lookup(plan)
        imported = self.materials.imported(plan, verify=False)
        occupancy = self.material_mounts.occupancy(imported)
        observed = self._candidate_receipt(plan, candidate, occupancy)
        return observed if observed == receipt else None

    @staticmethod
    def _candidate_receipt(plan, candidate, occupancy):
        # A successful CRIU tool reply alone is insufficient. The retained
        # scope must contain just the namespace keeper and one stopped worker.
        if candidate is None or not _workspace_matches(candidate.init, candidate.merged):
            return None
        scope = candidate.scope.stat(follow_symlinks=False)
        if not stat.S_ISDIR(scope.st_mode):
            return None
        pids = _pids(candidate.scope)
        if candidate.init.pid not in pids:
            return None
        workers = [Process.read(pid) for pid in pids - {candidate.init.pid}]
        workers = [worker for worker in workers if worker.pid_namespace == candidate.init.pid_namespace]
        if len(workers) != 1:
            return None
        worker, = workers
        if (_state(worker.pid) != "T" or not _workspace_matches(worker, candidate.merged)
                or not candidate.init.current() or _pids(candidate.scope) != pids
                or not os.path.samestat(scope, candidate.scope.stat(follow_symlinks=False))):
            return None
        return {"workspace": WORKSPACE, "process": asdict(worker), "keeper": asdict(candidate.init),
                "scope": {"device": scope.st_dev, "inode": scope.st_ino},
                "material_sha256": plan.material_sha256,
                "material_occupancy": [asdict(volume) for volume in occupancy]}

    def discard(self, plan):
        # The template must kill the exact reserved cgroup, verify emptiness
        # and remove the private mount before reporting success.
        if not self.candidate_retire(plan) or not self.material_mounts.retire(plan):
            return False
        self.materials.retire_import(plan)
        return True


def probe_workspace_tools(scratch, *, require_deltafs=True):
    """Run once at protected startup on the actual checkpoint backing filesystem."""
    if os.uname().machine != "x86_64" or not hasattr(os, "pidfd_open"):
        raise ValueError("unsupported checkpoint guest tools")
    with socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM) as probe:
        probe.bind((socket.VMADDR_CID_ANY, socket.VMADDR_PORT_ANY))
    _run_tool([CRIU, "check", "--no-default-config"], timeout=DEADLINE)
    libc = ctypes.CDLL(None, use_errno=True)
    # Keep the exact probe tree on an inconclusive unmount. Automatic
    # recursive deletion would otherwise traverse a still-mounted overlay.
    scratch = Path(scratch)
    private_directory(scratch)
    slot = Path(tempfile.mkdtemp(prefix="delta-probe-", dir=scratch))
    base, upper, work = (slot / name for name in ("base", "upper", "work"))
    next_upper, next_work, root = (slot / name for name in ("next-upper", "next-work", "root"))
    for path in (base, upper, work, next_upper, next_work, root):
        path.mkdir(mode=0o700)
    options = (f"lowerdir={base},upperdir={upper},workdir={work},"
               "index=off,metacopy=off,redirect_dir=off")
    if not require_deltafs:
        (base / "marker").write_bytes(b"before")
    _mount(libc, "overlay", root, "overlay", options=options)
    try:
        marker = root / "marker"
        if require_deltafs:
            marker.write_bytes(b"before")
            _delta_checkpoint(root, (base,), next_upper, next_work)
        elif marker.read_bytes() != b"before":
            raise ValueError("stable overlay cannot read the original lower")
        marker.write_bytes(b"after")
        original = upper if require_deltafs else base
        if (original / "marker").read_bytes() != b"before" or marker.read_bytes() != b"after":
            raise ValueError("overlay did not preserve the previous file layer")
    finally:
        _checked(libc.umount2(os.fsencode(root), 0), "unmount DeltaFS probe")
        # Only these scratch directories belong to this probe.
        shutil.rmtree(slot)

def serve_workspace_checkpoint(*, journal, runtime_id, generation, backend,
                               max_plans, fanout=None):
    """Run on the protected template's manager, after the boot bindings exist."""
    from .checkpoint import CheckpointGuest
    from .service import serve_vsock

    with CheckpointGuest(journal, runtime_id, generation, backend, max_plans=max_plans) as owner:
        serve_vsock(fanout, checkpoint=owner)
