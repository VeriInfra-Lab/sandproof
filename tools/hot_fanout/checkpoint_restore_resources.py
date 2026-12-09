"""Guest-side physical evidence subordinate to the host's original Restore permit."""

from dataclasses import asdict
import hashlib
import json
import os
from pathlib import Path
import stat

from .checkpoint import Plan, Target, VERSION
from .checkpoint_linux import _pids
from .checkpoint_restore import _identity, _process
from .control import private_directory, sync_directory
from .linux import _write_control

RESERVE = "checkpoint_restore_reserve_coexistence"
OBSERVE = "checkpoint_restore_observe_coexistence"
OPERATIONS = {RESERVE, OBSERVE}


def digest(value):
    return list(hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":")).encode()).digest())


def original_pair(plan, source):
    if (plan.kind != "prepare" or plan.target.session_id != source.session_id
            or plan.target.kind != source.kind or plan.target.target_id != source.target_id
            or source.generation >= plan.target.generation):
        raise ValueError("restore does not advance the original logical target")


def _memory(path, control):
    value = (path / control).read_text().strip()
    if not value.isascii() or not value.isdecimal() or len(value) > 20:
        raise ValueError("restore memory pool requires a finite kernel limit")
    return int(value)


class RestoreCgroupBudget:
    """A finite cgroup v2 pool dedicated to the protected candidate launcher."""

    def __init__(self, pool, candidate_bytes):
        cgroups = Path("/sys/fs/cgroup")
        self.pool = Path(pool)
        if (not self.pool.is_relative_to(cgroups) or self.pool == cgroups
                or self.pool.resolve(strict=True) != self.pool
                or type(candidate_bytes) is not int or candidate_bytes <= 0):
            raise ValueError("invalid protected restore pool")
        self.memory_bytes = candidate_bytes
        self.identity = _identity(self.pool)
        info = self.pool.stat()
        if (info.st_uid != os.geteuid() or info.st_mode & 0o022
                or "memory" not in (self.pool / "cgroup.subtree_control").read_text().split()):
            raise ValueError("restore memory controller unavailable")

    def sample(self, source):
        if (_identity(self.pool) != self.identity
                or self.pool.is_relative_to(source.scope)
                or not (source.scope / "memory.current").is_file()):
            raise ValueError("candidate pool overlaps or lost the original source scope")
        # A selected whole-root worker is an exact isolated leaf beneath a
        # previously reserved candidate. Keep that candidate's full headroom
        # charged while both generations share the finite pool.
        source_headroom = 0
        if source.scope.is_relative_to(self.pool):
            parent = source.scope.parent
            if (source.workspace != "/" or source.scope.name != "worker"
                    or parent.parent != self.pool
                    or source.scope.resolve(strict=True) != source.scope
                    or _memory(parent, "memory.max") != self.memory_bytes):
                raise ValueError("candidate pool source is not a reserved worker leaf")
            source_headroom = max(0, self.memory_bytes - _memory(parent, "memory.current"))
        # The host owns physical VM admission. These bounds cover the guest.
        source_memory = _memory(source.scope, "memory.current")
        limit = _memory(self.pool, "memory.max")
        current = _memory(self.pool, "memory.current")
        if limit <= 0:
            raise ValueError("invalid candidate pool memory limit")
        return {"pool": self.identity, "limit": limit, "current": current,
                "source_current": source_memory, "source_headroom": source_headroom}

    def valid_scope(self, plan, scope, witness):
        return (_identity(self.pool) == self.identity == witness["pool"]
                and _memory(self.pool, "memory.max") == witness["limit"]
                and scope == self.pool / plan.candidate_id
                and scope.resolve(strict=True) == scope
                and (scope / "cgroup.type").read_text().strip() == "domain")

    def limit_candidate(self, plan, scope, witness):
        if not self.valid_scope(plan, scope, witness) or _pids(scope):
            raise ValueError("candidate kernel limit must be set before any candidate process")
        _write_control(scope / "memory.max", str(self.memory_bytes).encode())
        if _memory(scope, "memory.max") != self.memory_bytes:
            raise OSError("guest candidate kernel limit changed")

    def limit_initial_candidate(self, plan, scope):
        witness = {"pool": self.identity, "limit": _memory(self.pool, "memory.max")}
        self.limit_candidate(plan, scope, witness)

    def verify_candidate(self, plan, candidate, witness):
        return (self.valid_scope(plan, candidate.scope, witness)
                and _memory(candidate.scope, "memory.max") == self.memory_bytes)


class RestoreResources:
    """Durable one-key guest disk allocation and exclusive candidate-pool budget.

    The trusted owner serializes this with original import, preparation and
    cleanup. The allocation is auxiliary and does not replace the host lease.
    """

    def __init__(self, restore, disk_root, cgroups, max_disk_bytes):
        self.restore = restore
        self.owner = restore.owner
        self.disk_root = Path(disk_root)
        self.cgroups = cgroups
        self.max_disk_bytes = max_disk_bytes
        if type(max_disk_bytes) is not int or not 0 < max_disk_bytes < 1 << 63:
            raise ValueError("invalid guest restore disk budget")
        self.directory = self.owner.state / "restore-resources"
        private_directory(self.directory)
        private_directory(self.disk_root)
        if self.disk_root.resolve(strict=True) != self.disk_root:
            raise ValueError("restore allocation root is not canonical")
        self.disk_identity = _identity(self.disk_root)

    def _path(self, plan):
        return self.directory / (plan.operation_id + ".json")

    def _file(self, plan):
        if _identity(self.disk_root) != self.disk_identity:
            raise ValueError("restore allocation directory changed")
        return self.disk_root / (plan.operation_id + ".hold")

    def _store(self, plan, row):
        self.owner._write(self._path(plan), row)
        sync_directory(self.directory)

    @staticmethod
    def _disk(fd):
        info = os.fstat(fd)
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.geteuid()
                or info.st_mode & 0o077 or info.st_nlink != 1):
            raise ValueError("restore allocation is not a private regular file")
        return info

    def _material_imported(self, plan):
        backend = getattr(self.owner, "backend", None)
        materials = getattr(backend, "materials", None)
        if materials is None:
            return False
        try:
            return materials.imported(plan).prepare == plan
        except (OSError, ValueError):
            return False

    def _disk_ready(self, plan, row):
        if row["disk_root"] != self.disk_identity:
            return False
        with os.fdopen(os.open(self._file(plan), os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as stream:
            info = self._disk(stream.fileno())
            if [info.st_dev, info.st_ino] != row["disk"]:
                return False
            if info.st_size == row["disk_bytes"] and info.st_blocks * 512 >= row["disk_bytes"]:
                return True
            return info.st_size == 0 and self._material_imported(plan)

    def release_hold_for_import(self, plan):
        row = self.owner._row(self._path(plan), plan)
        if row is None or row["phase"] != "reserved" or row["disk_bytes"] <= 0:
            return
        with os.fdopen(os.open(self._file(plan), os.O_RDWR | os.O_NOFOLLOW | os.O_NONBLOCK), "r+b") as stream:
            info = self._disk(stream.fileno())
            if [info.st_dev, info.st_ino] == row["disk"] and info.st_size > 0:
                os.ftruncate(stream.fileno(), 0)
                os.fsync(stream.fileno())

    def restore_hold_if_needed(self, plan):
        row = self.owner._row(self._path(plan), plan)
        if row is None or row["phase"] != "reserved" or row["disk_bytes"] <= 0:
            return
        if self._material_imported(plan):
            return
        try:
            with os.fdopen(os.open(self._file(plan), os.O_RDWR | os.O_NOFOLLOW | os.O_NONBLOCK), "r+b") as stream:
                info = self._disk(stream.fileno())
                if [info.st_dev, info.st_ino] == row["disk"] and info.st_size == 0:
                    os.posix_fallocate(stream.fileno(), 0, row["disk_bytes"])
                    os.fsync(stream.fileno())
        except OSError:
            pass

    def _reserve(self, plan, source, original, scope):
        records = [json.loads(path.read_bytes()) for path in self.directory.glob("*.json")]
        active = [row for row in records if row["phase"] in {"allocating", "reserved", "releasing"}]
        if any(row["scope"] == scope or row["plan"]["candidate_id"] == plan.candidate_id for row in active):
            raise ValueError("original source or candidate already holds a restore allocation")
        if len(records) >= self.owner.max_plans:
            return None
        sample = self.cgroups.sample(source)
        if any(row["memory"]["pool"] != sample["pool"] or row["memory"]["limit"] != sample["limit"]
               for row in active):
            raise ValueError("guest candidate pool changed with active allocations")
        memory = self.cgroups.memory_bytes
        mem_held = sum(row["memory_bytes"] for row in active)
        disk_held = sum(row["disk_bytes"] for row in active)
        materials = getattr(getattr(self.owner, "backend", None), "materials", None)
        has_cas = getattr(materials, "has_verified_cas", None)
        disk = 0 if (has_cas is not None and has_cas(plan)) else plan.max_material_bytes
        if (disk > self.max_disk_bytes - disk_held
                or memory > sample["limit"] - sample["current"] - mem_held - sample.get("source_headroom", 0)):
            row = dict(original, scope=scope, phase="rejected")
            self._store(plan, row)
            return row
        row = dict(original, scope=scope, phase="allocating", disk_root=self.disk_identity,
                   disk_bytes=disk, memory_bytes=memory, memory=sample)
        self._store(plan, row)
        with os.fdopen(os.open(self._file(plan), os.O_RDWR | os.O_NOFOLLOW | os.O_CREAT | os.O_EXCL, 0o600),
                       "r+b") as stream:
            fd = stream.fileno()
            info = self._disk(fd)
            row["disk"] = [info.st_dev, info.st_ino]
            self._store(plan, row)
            if disk > 0:
                os.posix_fallocate(fd, 0, disk)
            os.fsync(fd)
        sync_directory(self.disk_root)
        if not self._disk_ready(plan, row):
            raise OSError("restore disk headroom was not allocated")
        row["phase"] = "reserved"
        self._store(plan, row)
        return row

    def dispatch(self, request):
        if (request.keys() != {"operation", "version", "plan", "source", "process"}
                or type(request["version"]) is not int or request["version"] != VERSION
                or request["operation"] not in OPERATIONS):
            raise ValueError("invalid restore allocation request")
        plan, source = Plan.parse(request["plan"]), Target.parse(request["source"])
        process = _process(request["process"])
        original_pair(plan, source)
        original = {"plan": plan.wire(), "source": asdict(source), "process": asdict(process)}
        reply = {"version": VERSION, **original, "status": "unknown", "reservation": None}
        with self.owner.requests:
            if self.owner.lock is None:
                raise OSError("checkpoint owner is closed")
            self.owner._check_plan(plan)
            row = self.owner._row(self._path(plan), plan)
            if row is not None and any(row[key] != value for key, value in original.items()):
                raise ValueError("restore resource allocation changed")
            if row is None and request["operation"] == OBSERVE:
                return reply
            try:
                actual, scope = self.restore.effects.source_binding(source, process)
                state = self.restore.effects.source_state(source, process, scope)
                if row is None and state in {"R", "S"}:
                    row = self._reserve(plan, actual, original, scope)
                if row is None or row["scope"] != scope:
                    return reply
                if row["phase"] == "rejected" and state in {"R", "S"}:
                    return dict(reply, status="rejected")
                if row["phase"] != "reserved" or state not in {"R", "S", "T"}:
                    return reply
                sample = self.cgroups.sample(actual)
                if (sample["pool"] == row["memory"]["pool"] and sample["limit"] == row["memory"]["limit"]
                        and self._disk_ready(plan, row)
                        and self.restore.effects.source_state(source, process, scope) == state):
                    return dict(reply, status="reserved", reservation=digest(row))
            except OSError:
                pass
            return reply

    def _allocation(self, plan):
        row = self.owner._row(self._path(plan), plan)
        if (row is None or row["phase"] != "reserved" or not self._disk_ready(plan, row)
                or row["memory_bytes"] != self.cgroups.memory_bytes):
            raise ValueError("candidate does not hold the original guest restore allocation")
        return row

    def limit_candidate(self, plan, scope):
        """Trusted CandidateScopes hook after mkdir, before creating the first task."""
        with self.owner.requests:
            self.owner._check_plan(plan)
            row = self._allocation(plan)
            restore_row = self.restore._load(plan)
            if restore_row is None or any(row[key] != restore_row[key] for key in ("source", "process", "scope")):
                raise ValueError("candidate launch has no exact original freeze")
            self.restore._require_frozen(restore_row)
            self.cgroups.limit_candidate(plan, scope, row["memory"])

    def require_candidate(self, plan, candidate):
        """Check the existing allocation before a selected B starts its listener."""
        row = self._allocation(plan)
        if not self.cgroups.verify_candidate(plan, candidate, row["memory"]):
            raise ValueError("candidate cgroup does not match the original restore allocation")

    def require_source(self, plan, original, scope):
        row = self._allocation(plan)
        if (row["source"] != original["source"] or row["process"] != original["process"]
                or row["scope"] != scope):
            raise ValueError("restore allocation belongs to another original source")

    def release(self, plan):
        """Release only after the original cleanup cut."""
        with self.owner.requests:
            if self.owner.lock is None:
                raise OSError("checkpoint owner is closed")
            self._release(plan)

    def released(self, plan):
        row = self.owner._row(self._path(plan), plan)
        return row is not None and row["phase"] == "released" and not self._file(plan).exists()

    def _release(self, plan):
        self.owner._check_plan(plan)
        row = self.owner._row(self._path(plan), plan)
        restore_row = self.restore._load(plan)
        if (row is None or restore_row is None
                or restore_row["phase"] not in {"source_continuing", "source_exited"}
                or any(row[key] != restore_row[key] for key in ("plan", "source", "process", "scope"))):
            raise ValueError("guest restore responsibility is still pending")
        if row["phase"] == "released":
            return
        path = self._file(plan)
        if row["phase"] == "reserved":
            self._store(plan, dict(row, phase="releasing"))
            row["phase"] = "releasing"
        if row["phase"] != "releasing" or row["disk_root"] != self.disk_identity:
            raise ValueError("guest restore does not have an exact releasable allocation")
        try:
            with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as stream:
                info = self._disk(stream.fileno())
                if [info.st_dev, info.st_ino] != row["disk"]:
                    raise ValueError("wrong restore allocation")
                path.unlink()
        except FileNotFoundError:
            pass
        sync_directory(self.disk_root)
        self._store(plan, dict(row, phase="released"))
