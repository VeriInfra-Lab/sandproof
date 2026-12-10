"""Protected registration of actual workspace workers and stock SDK ingress."""

from contextlib import contextmanager
from dataclasses import dataclass
import hashlib
import json
import logging
import os
import re
from pathlib import Path
import stat
import subprocess

from .checkpoint import CaptureFailure, Plan, Target, VERSION, _generation, _public_id, _runtime
from .checkpoint_linux import Process, Source, _pids, _wait, _workspace_matches, source_matches
from . import btrfs_delta, whole_root
from .control import identifier, private_directory, sync_directory
from .linux import _decode, _owns_tcp_listener, _write_control

CONFIG = Path("/etc/sandproof-checkpoint/workspace.json")
CGROUP = Path("/sys/fs/cgroup")
LIMIT = 32 * 1024
SOURCE_ENVD_SHA256 = "ba9241eb02f6eb7a540b32f30966635d23dab35535811ecadc6965eb365164ab"
REGISTER = "checkpoint_register_workspace"
OBSERVE = "checkpoint_observe_workspace"
LOGGER = logging.getLogger(__name__)


def _protected(path, *, cgroup=False):
    path = Path(path)
    if not path.is_absolute() or path.resolve(strict=True) != path:
        raise ValueError("workspace registration path is not canonical")
    for part in (path, *path.parents):
        info = part.stat(follow_symlinks=False)
        if info.st_uid != 0 or info.st_mode & 0o022:
            raise ValueError("workspace registration path is not protected")
    if cgroup and (not path.is_relative_to(CGROUP) or path == CGROUP
                   or (path / "cgroup.type").read_text().strip() != "domain"
                   or any(child.is_dir() for child in path.iterdir())):
        raise ValueError("workspace requires a protected leaf cgroup")
    return path


def _read_profile(path):
    _protected(path)
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as stream:
        meta = os.fstat(stream.fileno())
        if not stat.S_ISREG(meta.st_mode) or meta.st_uid != 0 or meta.st_mode & 0o077:
            raise ValueError("workspace registration must be root-only")
        data = stream.read(LIMIT + 1)
    if len(data) > LIMIT:
        raise ValueError("workspace registration exceeds its limit")
    return _decode(data)


def _identity(path):
    st = path.stat(follow_symlinks=False)
    if not stat.S_ISDIR(st.st_mode):
        raise ValueError("workspace identity has no directory")
    return st.st_dev, st.st_ino


def _sdk_cgroups_readonly(sdk, *, whole=False):
    with Path(f"/proc/{sdk.pid}/mountinfo").open() as stream:
        data = stream.read(1024 * 1024 + 1)
    if len(data) > 1024 * 1024:
        return False
    roots = []
    for row in data.splitlines():
        before, after = row.split(" - ", 1)
        if after.split()[0] in {"cgroup2", "cgroup"}:
            fields = before.split()
            if "ro" not in fields[5].split(","):
                return False
            roots.append(fields[4])
    return not roots if whole else roots.count(str(CGROUP)) == 1


@dataclass(frozen=True)
class Registration:
    source: Source
    sdk: Process
    gate: Path
    port: int
    health: Path
    identities: tuple
    retirement_keeper: Process | None = None


class WorkspaceRegistry:
    """The template, never a private request, establishes exact Source identities."""

    def __init__(self, state, profile):
        self.state = Path(state)
        private_directory(self.state)
        required = {"scope", "max_plans", "max_bytes", "volume_bytes", "slots"}
        if (type(profile) is not dict
                or not required <= profile.keys() <= required | {"max_capture_history", "capture_scratch",
                                                                 "restore_resources", "root_volume_bytes",
                                                                 "staging_runtime_reserve_bytes",
                                                                 "capture_mode", "btrfs_root"}
                or type(profile["slots"]) is not list or not 1 <= len(profile["slots"]) <= 64):
            raise ValueError("invalid protected workspace profile")
        capture_mode = profile.get("capture_mode", "stable")
        if capture_mode not in ("stable", "delta", "btrfs_delta"):
            raise ValueError("invalid protected workspace capture_mode")
        if "btrfs_root" in profile and (
            type(profile["btrfs_root"]) is not str
            or not Path(profile["btrfs_root"]).is_absolute()
        ):
            raise ValueError("invalid protected workspace btrfs_root")
        _public_id(profile["scope"])
        if (type(profile["max_plans"]) is not int or not 1 <= profile["max_plans"] <= 4096
                or type(profile["volume_bytes"]) is not int or type(profile["max_bytes"]) is not int
                or not 0 < 2 * profile["volume_bytes"] <= profile["max_bytes"] < 1 << 63):
            raise ValueError("invalid protected workspace budget")
        scratch = profile.get("capture_scratch")
        if ("capture_scratch" in profile and (type(scratch) is not dict or scratch.keys() != {"bytes", "inodes"}
                or type(scratch["bytes"]) is not int or not 1024**2 <= scratch["bytes"] <= profile["volume_bytes"]
                or type(scratch["inodes"]) is not int or not 1 <= scratch["inodes"] <= 65536)):
            raise ValueError("invalid protected capture scratch budget")
        restore = profile.get("restore_resources")
        if "restore_resources" in profile and (type(restore) is not dict
                or restore.keys() != {"pool_memory_bytes", "candidate_memory_bytes", "disk_bytes"}
                or any(type(value) is not int or not 0 < value < 1 << 63 for value in restore.values())
                or not restore["candidate_memory_bytes"] <= restore["pool_memory_bytes"]
                or not restore["disk_bytes"] <= profile["max_bytes"]):
            raise ValueError("invalid protected original Restore budget")
        self.profile = profile
        self.capture_mode = capture_mode
        self.whole_root = profile["scope"] == whole_root.SCOPE
        self.tools_available = None
        if self.whole_root:
            root_bytes = profile.get("root_volume_bytes")
            if (type(root_bytes) is not int
                    or not 1024**2 <= root_bytes <= profile["max_bytes"] - profile["volume_bytes"]
                    or root_bytes % 4096):
                raise ValueError("invalid whole-root volume geometry")
        elif "root_volume_bytes" in profile:
            raise ValueError("whole-root geometry cannot change the workspace format")
        if "staging_runtime_reserve_bytes" in profile:
            reserve = profile["staging_runtime_reserve_bytes"]
            if (not self.whole_root or type(reserve) is not int
                    or reserve != profile["root_volume_bytes"] + profile["volume_bytes"]
                    or profile["max_bytes"] not in (3 * reserve, 4 * reserve)):
                raise ValueError("invalid protected whole-root staging runtime reserve")
        self.slots = {}
        self.entries = {}
        self.reported_startup_failures = set()
        for slot in profile["slots"]:
            if (type(slot) is not dict or slot.keys() != {"slot", "kind", "work_cgroup", "sdk_cgroup",
                                                        "workspace", "port", "health", "worker_unit"}):
                raise ValueError("invalid protected workspace slot")
            key = identifier(slot["slot"])
            if (key in self.slots or slot["kind"] not in ("session", "branch")
                    or type(slot["port"]) is not int or not 1 <= slot["port"] <= 65535
                    or type(slot["worker_unit"]) is not str
                    or not re.fullmatch(r"sandproof-checkpoint-[a-z0-9-]+\.service", slot["worker_unit"])):
                raise ValueError("duplicate or invalid workspace slot")
            if self.whole_root and (len(profile["slots"]) != 1
                    or slot["kind"] != "session" or slot["workspace"] != str(whole_root.MERGED)
                    or slot["work_cgroup"] != str(whole_root.WORKERS)
                    or slot["sdk_cgroup"] != str(whole_root.SDK)):
                raise ValueError("whole-root source requires its dedicated boot protected slot")
            self.slots[key] = slot
            original = self._record(key)
            if original is not None:
                if original["slot"] != slot:
                    raise ValueError("original workspace template slot changed")
                if original["members"] is not None:
                    self._remember(slot, original)

    @classmethod
    def open(cls, state):
        return cls(state, _read_profile(CONFIG))

    def _record(self, key):
        try:
            return _decode((self.state / (key + ".registration")).read_bytes())
        except FileNotFoundError:
            return None

    def _save(self, key, row):
        stage = self.state / (key + ".new")
        stage.unlink(missing_ok=True)
        with stage.open("x", encoding="utf-8") as stream:
            json.dump(row, stream, separators=(",", ":"))
            stream.flush()
            os.fsync(stream.fileno())
        stage.replace(self.state / (key + ".registration"))
        sync_directory(self.state)

    def _remember(self, slot, row):
        physical = row["members"]
        target = Target.parse(row["registration"]["target"])
        work, gate, merged, health = (Path(slot[key]) for key in
                                     ("work_cgroup", "sdk_cgroup", "workspace", "health"))
        worker, sdk = Process(**physical["worker"]), Process(**physical["sdk"])
        init = Process(**physical["keeper"]) if self.whole_root else worker
        source = self._source(init, worker, work, merged)
        self.entries[target] = Registration(source, sdk, gate, slot["port"], health,
                                            tuple(tuple(value) for value in physical["scope"]))

    def _discover(self, slot):
        work, gate = (_protected(slot[key], cgroup=True) for key in ("work_cgroup", "sdk_cgroup"))
        merged, health = (_protected(slot[key]) for key in ("workspace", "health"))
        identities = tuple(map(_identity, (work, gate, merged)))
        if len(set(identities)) != 3 or any(set(identities) & set(entry.identities)
                                           for entry in self.entries.values()):
            raise ValueError("workspace or writers overlap another protected registration")
        if not health.is_file() or not os.access(health, os.X_OK):
            raise ValueError("workspace has no protected continuity command")
        worker_ids, sdk_ids = _pids(work), _pids(gate)
        if len(worker_ids) != 1 or len(sdk_ids) != 1:
            raise ValueError("workspace worker or SDK scope is ambiguous")
        worker, sdk = Process.read(next(iter(worker_ids))), Process.read(next(iter(sdk_ids)))
        with Path(f"/proc/{sdk.pid}/exe").open("rb") as binary:
            if (os.fstat(binary.fileno()).st_size > 64 * 1024**2
                    or hashlib.file_digest(binary, "sha256").hexdigest() != SOURCE_ENVD_SHA256
                    or not sdk.current()):
                raise ValueError("unexpected stock SDK executable")
        init = whole_root.keeper() if self.whole_root else worker
        source = self._source(init, worker, work, merged)
        if (not source_matches(source) or not self._sdk_matches(source, sdk)
                or not _sdk_cgroups_readonly(sdk, whole=self.whole_root)
                or not _owns_tcp_listener(gate, slot["port"], observe=True)
                or not self._application_health(health, source)):
            raise ValueError("workspace worker or SDK endpoint cannot be verified")
        physical = {"worker": vars(worker), "sdk": vars(sdk), "scope": identities}
        if self.whole_root:
            physical["keeper"] = vars(init)
        return physical

    def _source(self, init, worker, work, merged):
        if self.whole_root:
            return Source(init, worker, work, merged, (whole_root.LOWER,), whole_root.upper_dir(), "/")
        if self.capture_mode == "btrfs_delta" and "btrfs_root" in self.profile:
            branch_subvol = Path(self.profile["btrfs_root"]) / f"branch-{merged.name}"
            branch_upper = branch_subvol / "upper"
            if (branch_subvol / btrfs_delta.BRANCH_MARKER).exists() and branch_upper.is_dir():
                return Source(init, worker, work, merged, (), branch_upper)
        return Source(init, worker, work, merged, (), merged)

    @staticmethod
    def _sdk_matches(source, sdk):
        if source.workspace == "/":
            return (whole_root.matches(sdk, source.merged)
                    and sdk.pid_namespace == source.init.pid_namespace
                    and whole_root.same_mount_namespace(source.init, source.worker, sdk))
        return _workspace_matches(sdk, source.merged)

    @staticmethod
    def _sdk_listener(entry):
        if entry.retirement_keeper is None:
            return _owns_tcp_listener(entry.gate, entry.port, observe=True)
        sdk = entry.sdk
        return (sdk.current()
                and _owns_tcp_listener(entry.gate, entry.port, observe=True, network_pid=sdk.pid)
                and _pids(entry.gate) == {sdk.pid} and sdk.current())

    def _report_startup_failure(self, stage, error):
        if stage not in self.reported_startup_failures:
            self.reported_startup_failures.add(stage)
            LOGGER.warning("protected workspace registration failed at %s (%s, errno=%s)",
                           stage, type(error).__name__, getattr(error, "errno", None))

    def dispatch(self, owner, request):
        if (owner.lock is None or request.keys() != {"operation", "version", "registration"}
                or type(request["version"]) is not int or request["version"] != VERSION):
            raise ValueError("invalid workspace registration request")
        value = request["registration"]
        if (type(value) is not dict or value.keys() != {"runtime", "target", "scope", "slot", "create"}
                or value["scope"] != self.profile["scope"]):
            raise ValueError("invalid protected workspace registration")
        owner._check_runtime(_runtime(value["runtime"]))
        key = identifier(value["slot"])
        target = Target.parse(value["target"])
        create = value["create"]
        slot = self.slots.get(key)
        if (slot is None or target.kind != slot["kind"] or type(create) is not dict
                or create.keys() != {"deployment", "owner", "window", "sequence"}):
            raise ValueError("workspace slot or accepted Create does not match")
        _public_id(create["deployment"])
        _public_id(create["owner"])
        _generation(create["window"])
        _generation(create["sequence"])
        reply = {"version": VERSION, "registration": value}
        original = self._record(key)
        if original is not None and (original["registration"] != value or original["slot"] != slot):
            raise ValueError("workspace slot is already registered")
        observing = request["operation"] == OBSERVE
        if original is None:
            if observing or self.whole_root and (self.tools_available is None or not self.tools_available()):
                return dict(reply, status="unknown")
            for other in self.slots:
                recorded = self._record(other)
                if recorded is not None and (recorded["registration"]["target"] == value["target"]
                                              or recorded["registration"]["create"] == create):
                    raise ValueError("accepted Create or target is already registered")
            original = {"registration": value, "slot": slot, "members": None}
            self._save(key, original)
            try:
                subprocess.run(["/usr/bin/systemctl", "--no-ask-password", "start", slot["worker_unit"]],
                               check=True, timeout=7, stdin=subprocess.DEVNULL,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            except (OSError, subprocess.SubprocessError) as error:
                self._report_startup_failure("worker-start", error)
                return dict(reply, status="unknown")
        if original["members"] is None:
            if observing:
                return dict(reply, status="unknown")
            try:
                if self.whole_root:
                    _wait(lambda: len(_pids(whole_root.WORKERS)) == 1)
                original["members"] = self._discover(slot)
            except (OSError, ValueError) as error:
                self._report_startup_failure("writer-and-listener-observation", error)
                return dict(reply, status="unknown")
            self._save(key, original)
        if target not in self.entries and not observing:
            sync_directory(self.state)
            self._remember(slot, original)
        try:
            entry = self._entry(target)
            ready = (source_matches(entry.source) and entry.sdk.current()
                     and self._sdk_matches(entry.source, entry.sdk)
                     and self._sdk_listener(entry))
        except (OSError, ValueError):
            ready = False
        return dict(reply, status="registered" if ready else "unknown")

    @staticmethod
    def _selected_key(target):
        identity = json.dumps(vars(target), sort_keys=True, separators=(",", ":")).encode()
        return "selected-" + hashlib.sha256(identity).hexdigest()

    def _selected(self, target):
        row = self._record(self._selected_key(target))
        if row is None:
            return None
        if (row["target"] != vars(target) or Plan.parse(row["plan"]).target != target
                or row["phase"] not in {"pending", "available", "retiring", "retired"}):
            raise ValueError("original selected source registration changed")
        return row

    def _selected_entry(self, row):
        process, sdk = (Process(**row[key]) for key in ("worker", "sdk"))
        scope, root = Path(row["scope"]), Path(row["root"])
        health = Path(next(iter(self.slots.values()))["health"])
        # This registration is only for standard whole-root capture, which
        # copies the exact merged root. It never offers a DeltaFS lower set.
        # The restored worker provides the exact CRIU dump mount/PID view.
        # The separately recorded keeper proves the candidate lifetime even
        # if CRIU rebuilt the worker mount namespace within the candidate.
        source = Source(process, process, scope / "worker", root, (), root.parent / "upper", "/")
        return Registration(source, sdk, scope / "sdk", row["port"], health,
                            tuple(tuple(item) for item in row["identities"]), Process(**row["keeper"]))

    def prepare_selected(self, plan, candidate, prepared, binding, port, *, historical=False):
        target = plan.target
        if (not self.whole_root or plan.scope != whole_root.SCOPE or target.kind != "branch"
                or (target.generation == 1) != historical
                or historical and plan.candidate_id != target.target_id
                or target in self.entries):
            raise ValueError("selected source has no protected logical branch slot")
        scope = _protected(candidate.scope)
        gate = _protected(scope / "sdk", cgroup=True)
        work = _protected(scope / "worker", cgroup=True)
        merged = _protected(candidate.merged)
        worker, sdk = Process(**prepared["process"]), Process(**binding["envd"])
        keeper = Process(**prepared["keeper"])
        row = {"target": vars(target), "plan": plan.wire(),
               "worker": vars(worker), "keeper": vars(keeper), "sdk": vars(sdk),
               "scope": str(scope), "root": str(merged), "port": port,
               "candidate_scope": list(_identity(scope)),
               "identities": list(map(list, map(_identity, (work, gate, merged))))}
        entry = self._selected_entry(row)
        if (row["candidate_scope"] != [prepared["scope"]["device"], prepared["scope"]["inode"]]
                or binding.get("source_leaves") != dict(zip(("worker", "sdk"), row["identities"][:2]))
                or candidate.init != keeper or not keeper.current()
                or worker.pid_namespace != keeper.pid_namespace or not source_matches(entry.source)
                or not self._sdk_matches(entry.source, sdk) or not sdk.current()
                or _pids(gate) != {sdk.pid} or not _sdk_cgroups_readonly(sdk, whole=True)
                or not self._sdk_listener(entry)):
            raise ValueError("unconfirmed selected source ownership")
        saved = self._selected(target)
        if saved is not None:
            if any(saved[key] != value for key, value in row.items()):
                raise ValueError("selected source registration is already bound")
            return
        if len(list(self.state.glob("selected-*.registration"))) >= self.profile["max_plans"]:
            raise ValueError("protected selected source registry is full")
        self._save(self._selected_key(target), dict(row, phase="available" if historical else "pending"))

    def promote_selected(self, plan):
        row = self._selected(plan.target)
        if row is None or row["plan"] != plan.wire() or row["phase"] not in {"pending", "available"}:
            raise ValueError("selected source is not eligible for promotion")
        entry = self._selected_entry(row)
        if (not Process(**row["keeper"]).current() or not source_matches(entry.source) or not entry.sdk.current()
                or not self._sdk_matches(entry.source, entry.sdk)
                or _pids(entry.gate) != {entry.sdk.pid}
                or not self._sdk_listener(entry)):
            raise ValueError("selected source changed before promotion")
        if row["phase"] == "pending":
            self._save(self._selected_key(plan.target), dict(row, phase="available"))

    def require_whole_vm_source(self, plan, prepared, binding, port):
        self._entry(plan.target)
        row = self._selected(plan.target)
        if (row is None or row["phase"] != "available" or row["plan"] != plan.wire()
                or row["port"] != port or row["sdk"] != binding["envd"]
                or row["worker"] != prepared["process"] or row["keeper"] != prepared["keeper"]
                or binding.get("source_leaves") != dict(zip(("worker", "sdk"), row["identities"][:2]))):
            raise ValueError("whole-VM branch source registration changed")

    def rebind_whole_vm_sdk(self, plan, previous_sdk, binding):
        row = self._selected(plan.target)
        if row is None or row["phase"] != "available" or row["plan"] != plan.wire():
            raise ValueError("selected source changed during whole-VM rotation")
        if row["sdk"] not in (previous_sdk, binding["envd"]):
            raise ValueError("whole-VM rotation cannot replace an unrelated SDK process")
        updated = dict(row, sdk=binding["envd"])
        entry = self._selected_entry(updated)
        if (not Process(**row["keeper"]).current() or not source_matches(entry.source)
                or not self._sdk_matches(entry.source, entry.sdk) or not entry.sdk.current()
                or _pids(entry.gate) != {entry.sdk.pid}
                or not self._sdk_listener(entry)):
            raise ValueError("rotated selected source is not current")
        if updated != row:
            self._save(self._selected_key(plan.target), updated)

    def close_whole_vm_source(self, plan, sdk):
        row = self._selected(plan.target)
        if row is None or row["plan"] != plan.wire() or row["sdk"] != sdk:
            raise ValueError("selected source changed during whole-VM cleanup")
        if row["phase"] == "retired" and row.get("retirement") == plan.wire():
            return
        if (row["phase"] != "available" or Process(**sdk).current()
                or Process(**row["worker"]).current() or Path(row["root"]).exists()
                or Path(row["scope"]).exists()):
            raise ValueError("selected source is not physically retired")
        self._save(self._selected_key(plan.target), dict(row, phase="retired", retirement=plan.wire()))

    def _selected_retiring(self, plan, target):
        row = self._selected(target)
        if row is None or row["phase"] not in {"retiring", "retired"}:
            return None
        if row["retirement"] != plan.wire():
            raise ValueError("selected source retired under another operation")
        return row

    def retire_selected(self, plan, target, backend, *, apply):
        row = self._selected(target)
        if row is None:
            return True  # Static workspaces retain their existing cleanup.
        pending = self._selected_retiring(plan, target)
        entry = self._selected_entry(row)
        scope = Path(row["scope"])
        original = Plan.parse(row["plan"])
        if pending is None:
            if not apply or row["phase"] != "available":
                return False
            if (not self.retired_fenced_sdk(plan, target)
                    or not self.retired_worker(plan, target, entry.source.worker, {
                        "cgroup": dict(zip(("device", "inode"), entry.identities[0])),
                        "workspace": dict(zip(("device", "inode"), entry.identities[2])),
                    })):
                return False
            row = dict(row, phase="retiring", retirement=plan.wire())
            self._save(self._selected_key(target), row)
        if entry.source.worker.current() or entry.sdk.current():
            return False
        if scope.exists() or scope.is_symlink():
            if _identity(_protected(scope)) != tuple(row["candidate_scope"]):
                raise ValueError("retiring candidate scope changed")
            if not apply:
                return False
        if apply and row["phase"] == "retiring" and not backend.discard(original):
            return False
        if not backend.discarded(original):
            return False
        # Observe can publish the exact completed cleanup, without sending I/O.
        if row["phase"] == "retiring":
            self._save(self._selected_key(target), dict(row, phase="retired"))
        return True

    def _entry(self, target):
        entry = self.entries.get(target)
        if entry is None:
            row = self._selected(target)
            if (row is None or row["phase"] != "available"
                    or not Process(**row["keeper"]).current()):
                raise ValueError("workspace target has no protected registration")
            entry = self._selected_entry(row)
        paths = (entry.source.scope, entry.gate, entry.source.merged)
        if tuple(map(_identity, paths)) != entry.identities:
            raise ValueError("registered workspace scope changed")
        return entry

    def source_for(self, target):
        return self._entry(target).source

    def current_source(self):
        for target in self.entries:
            try:
                source = self.source_for(target)
                if source_matches(source):
                    return source
            except (OSError, ValueError):
                continue
        return None

    def volume_sizes(self, _plan, roots):
        size = self.profile["volume_bytes"]
        if type(size) is not int or size <= 0:
            raise ValueError("invalid workspace volume geometry")
        if self.whole_root:
            if getattr(self, "capture_mode", "stable") == "btrfs_delta":
                return [size] + [
                    max(4096, os.path.getsize(root) if Path(root).is_file() else size)
                    for root in roots[1:]
                ]
            if len(roots) != 2:
                raise ValueError("whole-root standard capture requires exactly two volumes")
            return [size, self.profile["root_volume_bytes"]]
        return [size] * len(roots)

    @staticmethod
    def _sdk_quiescent(entry):
        return (WorkspaceRegistry._sdk_matches(entry.source, entry.sdk)
                and WorkspaceRegistry._sdk_drained(entry))

    @staticmethod
    def _sdk_drained(entry):
        whole = entry.source.workspace == "/"
        if (not entry.sdk.current() or not _sdk_cgroups_readonly(entry.sdk, whole=whole)
                or _pids(entry.gate) != {entry.sdk.pid}
                or not WorkspaceRegistry._sdk_listener(entry)):
            return False
        for fd in Path(f"/proc/{entry.sdk.pid}/fd").iterdir():
            try:
                path = os.readlink(fd)
            except FileNotFoundError:
                return False
            if whole and path.startswith("/") and path != "/dev/null":
                return False
            if not whole and any(path == scope or path.startswith(scope + "/")
                                 for scope in ("/work", str(entry.source.merged))):
                return False
        port = f"{entry.port:04X}"
        for kind in ("tcp", "tcp6"):
            table = Path(f"/proc/{entry.sdk.pid}/net/{kind}")
            try:
                rows = table.read_text().splitlines()[1:]
            except FileNotFoundError:
                if kind == "tcp6":
                    continue
                raise
            for row in rows:
                fields = row.split()
                if not fields[1].endswith(":" + port):
                    continue
                if (fields[3] == "06" and fields[9] == "0"
                        and fields[4] == "00000000:00000000"):
                    continue  # TIME_WAIT with no socket owner or queued bytes.
                if fields[3] != "0A" or fields[4] != "00000000:00000000":
                    return False
        return entry.sdk.current() and _pids(entry.gate) == {entry.sdk.pid}

    @staticmethod
    def _frozen(entry):
        events = dict(row.split() for row in (entry.gate / "cgroup.events").read_text().splitlines())
        return events.get("frozen") == "1"

    def _fence_path(self, entry):
        device, inode = entry.identities[1]
        return self.state / f"{device}-{inode}"

    @staticmethod
    def _sdk_fence_identity(entry, namespace):
        keeper = entry.retirement_keeper or entry.source.init
        return dict(mount_namespace=namespace, keeper=vars(keeper), worker=vars(entry.source.worker),
                    sdk=vars(entry.sdk), scope=[list(value) for value in entry.identities])

    def _read_fence(self, plan, entry):
        try:
            row = _decode(self._fence_path(entry).read_bytes())
        except FileNotFoundError:
            return None
        if row == plan.wire():
            return row
        if (type(row) is not dict or row.keys() != {"plan", "retirement"}
                or row["plan"] != plan.wire() or type(row["retirement"]) is not dict):
            return None
        identity = row["retirement"]
        namespace = identity.get("mount_namespace")
        if type(namespace) is not int or namespace <= 0 or identity != self._sdk_fence_identity(entry, namespace):
            return None
        return row

    def _new_fence(self, plan, entry):
        if plan.kind != "prepare" or entry.source.workspace != "/":
            return plan.wire()
        namespace = whole_root.mount_namespace(entry.source.init, entry.source.worker, entry.sdk)
        if namespace is None:
            raise OSError("cannot bind original SDK mount namespace for retirement")
        return dict(plan=plan.wire(), retirement=self._sdk_fence_identity(entry, namespace))

    @staticmethod
    def _publish_fence(path, binding):
        stage = path.with_suffix(".fence-new")
        stage.unlink(missing_ok=True)
        try:
            with stage.open("x", encoding="utf-8") as stream:
                json.dump(binding, stream, separators=(",", ":"))
                stream.flush()
                os.fsync(stream.fileno())
            # Publish complete bytes without replacing an existing owner.
            os.link(stage, path, follow_symlinks=False)
        finally:
            stage.unlink(missing_ok=True)

    def fence(self, plan, target, *, diagnose_capture=False, observe_stage=None):
        stage = "fence-sdk-registration"
        try:
            entry = self._entry(target)
            path = self._fence_path(entry)
            stage = "fence-sdk-owner"
            if not path.exists():
                stage = "fence-sdk-drain"
                if self._frozen(entry) or not self._sdk_quiescent(entry):
                    raise OSError("workspace SDK drain has not been confirmed")
                stage = "fence-sdk-write"
                self._publish_fence(path, self._new_fence(plan, entry))
            # A crash after publication may have left the new name unsynced.
            if observe_stage is not None:
                stage = "fence-sdk-write"
            sync_directory(path.parent)
            stage = "fence-sdk-owner"
            if self._entry(target) != entry or self._read_fence(plan, entry) is None:
                raise ValueError("workspace ingress is already held for another plan")
            stage = "fence-sdk-freeze"
            if not self._sdk_quiescent(entry):
                raise OSError("workspace SDK drain has not been confirmed")
            if not self._frozen(entry):
                _write_control(entry.gate / "cgroup.freeze", b"1")
            _wait(lambda: self._frozen(entry))
            stage = "fence-sdk-recheck"
            if not self.fenced(plan, target):
                raise OSError("workspace SDK drain changed while fencing")
        except (OSError, ValueError, RuntimeError) as error:
            if observe_stage is not None:
                observe_stage(stage)
            if diagnose_capture:
                raise CaptureFailure(stage, error) from error
            raise

    def fenced(self, plan, target):
        entry = self._entry(target)
        fence = self._read_fence(plan, entry)
        if fence is None or not self._frozen(entry) or not self._sdk_quiescent(entry):
            return False
        identity = fence.get("retirement")
        return (identity is None
                or whole_root.mount_namespace(entry.source.init, entry.source.worker, entry.sdk)
                == identity["mount_namespace"])

    def _retirement_entry(self, plan, target):
        entry = self.entries.get(target)
        if entry is None:
            row = self._selected(target)
            if row is None or row["phase"] not in {"available", "retiring", "retired"}:
                raise ValueError("workspace target has no protected registration")
            if row["phase"] in {"retiring", "retired"}:
                self._selected_retiring(plan, target)
            entry = self._selected_entry(row)
        if (self._read_fence(plan, entry) is None
                or (not self._selected_retiring(plan, target)
                    and _identity(entry.source.merged) != entry.identities[2])):
            raise OSError("original SDK scope has no exact retirement fence")
        return entry

    @staticmethod
    def _retirement_gate(path, identity):
        # systemd can remove a service's empty cgroup after the process exits.
        # An absent leaf is evidence only under its original protected parent.
        _protected(path.parent)
        try:
            path.lstat()
        except FileNotFoundError:
            return None
        gate = _protected(path, cgroup=True)
        if _identity(gate) != identity:
            raise ValueError("retirement scope was replaced")
        return gate

    @staticmethod
    def _retirement_empty(gate, *, frozen=False):
        if gate is None:
            return True
        events = dict(row.split() for row in (gate / "cgroup.events").read_text().splitlines())
        return (not _pids(gate) and events.get("populated") == "0"
                and (not frozen or events.get("frozen") == "1"))

    def retired_worker(self, plan, target, worker, scope):
        entry = self._retirement_entry(plan, target)
        if (entry.source.worker != worker or worker.current()
                or scope != {
                    "cgroup": {"device": entry.identities[0][0], "inode": entry.identities[0][1]},
                    "workspace": {"device": entry.identities[2][0], "inode": entry.identities[2][1]},
                }):
            return False
        if self._selected_retiring(plan, target):
            parent = entry.source.scope.parent
            if not parent.exists() and not parent.is_symlink():
                return True
        gate = self._retirement_gate(entry.source.scope, entry.identities[0])
        return self._retirement_empty(gate)

    @staticmethod
    def _managed_sdk_unit(entry):
        if entry.gate == whole_root.SDK and entry.source.workspace == "/":
            return "sandproof-envd.service"
        if not entry.gate.is_relative_to(CGROUP / "system.slice"):
            return None
        unit = entry.gate.name
        if (entry.gate.parent != CGROUP / "system.slice" or
                (unit != "sandproof-envd.service"
                 and not re.fullmatch(r"sandproof-checkpoint-[a-z0-9-]+-sdk\.service", unit))):
            raise ValueError("unrecognized managed SDK retirement unit")
        return unit

    @staticmethod
    def _managed_sdk_stopped(unit):
        try:
            result = subprocess.run(
                ["/usr/bin/systemctl", "--no-ask-password", "show",
                 "--property=ActiveState", "--property=SubState", unit],
                check=False, timeout=2, stdin=subprocess.DEVNULL, capture_output=True, text=True,
            )
        except subprocess.TimeoutExpired:
            return False
        return (result.returncode == 0
                and set(result.stdout.splitlines()) == {"ActiveState=inactive", "SubState=dead"})

    def retired_fenced_sdk(self, plan, target):
        entry = self._retirement_entry(plan, target)
        if self._selected_retiring(plan, target):
            parent = entry.gate.parent
            if not parent.exists() and not parent.is_symlink():
                return not entry.sdk.current()
        gate = self._retirement_gate(entry.gate, entry.identities[1])
        unit = self._managed_sdk_unit(entry)
        return (not entry.sdk.current() and self._retirement_empty(gate, frozen=unit is None)
                and (unit is None or self._managed_sdk_stopped(unit)))

    def _retiring_sdk_quiescent(self, plan, target, entry):
        if not self._frozen(entry):
            return False
        source = entry.source
        if source.workspace != "/":
            return self._sdk_quiescent(entry)
        fence = self._read_fence(plan, entry)
        saved = fence.get("retirement") if fence is not None else None
        if fence is None or (saved is None and entry.retirement_keeper is not None):
            return False
        work, merged = entry.identities[0], entry.identities[2]
        scope = dict(cgroup=dict(zip(("device", "inode"), work)),
                     workspace=dict(zip(("device", "inode"), merged)))
        if not self.retired_worker(plan, target, source.worker, scope):
            return False
        keeper = entry.retirement_keeper or source.init
        if (not keeper.current() or entry.sdk.pid_namespace != keeper.pid_namespace
                or not whole_root.matches(entry.sdk, source.merged)):
            return False
        # CRIU can leave a branch keeper in a different mount namespace from
        # its restored worker. The original static keeper and SDK share one.
        static = entry.retirement_keeper is None
        if static and (keeper == source.worker or not whole_root.matches(keeper, source.merged)):
            return False
        live = (keeper, entry.sdk) if static else (entry.sdk,)
        namespace = whole_root.mount_namespace(*live)
        # A legacy static fence can use its original independent keeper as
        # the surviving witness. A selected branch requires the saved inode.
        return (namespace is not None and (saved is None or namespace == saved["mount_namespace"])
                and self._sdk_drained(entry) and keeper.current()
                and whole_root.mount_namespace(*live) == namespace)

    def retire_fenced_sdk(self, plan, target):
        if self.retired_fenced_sdk(plan, target):
            return
        entry = self._retirement_entry(plan, target)
        gate = self._retirement_gate(entry.gate, entry.identities[1])
        unit = self._managed_sdk_unit(entry)
        live = gate is not None and not self._retirement_empty(gate)
        # A replaced or shared leaf is never a cleanup target.
        if live and not self._retiring_sdk_quiescent(plan, target, entry):
            raise OSError("original SDK writers are still uncertain")
        if unit is not None:
            # Prevent Restart=on-failure from recreating C after cgroup.kill.
            try:
                subprocess.run(
                    ["/usr/bin/systemctl", "--no-ask-password", "--no-block", "stop", unit],
                    check=True, timeout=2, stdin=subprocess.DEVNULL, capture_output=True,
                )
            except subprocess.SubprocessError as error:
                raise OSError("cannot stop original SDK restart authority") from error
        if live:
            # systemd may have deleted the cgroup after accepting the stop.
            gate = self._retirement_gate(entry.gate, entry.identities[1])
            if gate is not None and not self._retirement_empty(gate):
                if not self._retiring_sdk_quiescent(plan, target, entry):
                    raise OSError("original SDK writers changed while stopping")
                _write_control(gate / "cgroup.kill", b"1")
        _wait(lambda: self.retired_fenced_sdk(plan, target))
        if not self.retired_fenced_sdk(plan, target):
            raise OSError("original SDK writers are not confirmed gone")

    def release(self, plan, target):
        entry = self._entry(target)
        if not self.fenced(plan, target):
            raise OSError("cannot verify original workspace ingress fence")
        _write_control(entry.gate / "cgroup.freeze", b"0")
        _wait(lambda: not self._frozen(entry))
        self._fence_path(entry).unlink()
        sync_directory(self.state)

    def held(self, target):
        entry = self._entry(target)
        return self._fence_path(entry).exists() or self._frozen(entry)

    def release_if_held(self, plan, target):
        if self.held(target):
            entry = self._entry(target)
            if not self._prove(plan, entry.source, target):
                raise OSError("original source application cannot be confirmed")
            self.release(plan, target)

    @contextmanager
    def capture_boundary(self, plan):
        self.fence(plan, plan.target, diagnose_capture=True)
        try:
            source = self.source_for(plan.target)
        except (OSError, ValueError, RuntimeError) as error:
            raise CaptureFailure("fence-sdk-source", error) from error
        yield source
        self.release(plan, plan.target)

    def prove_continuity(self, plan, source):
        return self._prove(plan, source, plan.target)

    def prove_cleanup_continuity(self, plan, source):
        target = plan.target
        entry = self._entry(target)

        def exact():
            return (entry.source == source and not self.held(target)
                    and source_matches(source) and entry.sdk.current()
                    and _pids(entry.gate) == {entry.sdk.pid}
                    and self._sdk_matches(source, entry.sdk)
                    and self._sdk_listener(entry))

        return exact() and self._application_health(entry.health, source) and exact()

    def _prove(self, plan, source, target):
        entry = self._entry(target)
        if source != entry.source or not self.fenced(plan, target) or not source_matches(source):
            return False
        if not self._application_health(entry.health, source):
            return False
        return self.fenced(plan, target) and source_matches(source)

    @staticmethod
    def _application_health(health, source):
        # The protected program queries this exact worker outside the SDK gateway.
        try:
            args = [str(health), str(source.worker.pid), str(source.worker.start_ticks),
                    str(source.worker.pid_namespace)]
            if source.workspace == "/":
                args.append("--whole-root")
            subprocess.run(args, check=True, timeout=5,
                           stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                           cwd=source.merged, env={"PATH": "/usr/bin:/bin", "LANG": "C"})
        except (OSError, subprocess.SubprocessError):
            return False
        return True
