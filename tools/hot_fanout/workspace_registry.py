"""Protected registration of actual workspace workers and stock SDK ingress."""

from contextlib import contextmanager
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess

from .checkpoint import Target, _public_id, _runtime
from .checkpoint_linux import Process, Source, _pids, _wait, _workspace_matches, source_matches
from .control import private_directory, sync_directory
from .linux import _decode, _owns_tcp_listener, _write_control

CONFIG = Path("/etc/sandproof-checkpoint/workspace.json")
CGROUP = Path("/sys/fs/cgroup")
LIMIT = 32 * 1024
RUNTIME_KEYS = ("sandproof.checkpoint_runtime", "sandproof.checkpoint_generation")
SOURCE_ENVD_SHA256 = "ba9241eb02f6eb7a540b32f30966635d23dab35535811ecadc6965eb365164ab"


def boot_runtime(cmdline):
    fields = {}
    for word in cmdline.split():
        name, separator, value = word.partition("=")
        if name in RUNTIME_KEYS:
            if not separator or name in fields:
                raise ValueError("duplicate or empty checkpoint boot identity")
            fields[name] = value
    if not fields:
        return None
    runtime, generation = (fields.get(key, "") for key in RUNTIME_KEYS)
    if not generation.isascii() or not generation.isdecimal() or len(generation) > 20:
        raise ValueError("invalid checkpoint boot generation")
    return _runtime({"runtime_id": runtime, "generation": int(generation)})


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


def _sdk_cgroups_readonly(sdk):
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
    return roots.count(str(CGROUP)) == 1


@dataclass(frozen=True)
class Registration:
    source: Source
    sdk: Process
    gate: Path
    port: int
    health: Path
    identities: tuple


class WorkspaceRegistry:
    """The template, never a private request, establishes exact Source identities."""

    def __init__(self, state, profile):
        self.state = Path(state)
        private_directory(self.state)
        if (type(profile) is not dict
                or profile.keys() != {"scope", "max_plans", "max_bytes", "volume_bytes", "targets"}
                or type(profile["targets"]) is not list or not 1 <= len(profile["targets"]) <= 64):
            raise ValueError("invalid protected workspace profile")
        _public_id(profile["scope"])
        if (type(profile["max_plans"]) is not int or not 1 <= profile["max_plans"] <= 4096
                or type(profile["volume_bytes"]) is not int or type(profile["max_bytes"]) is not int
                or not 0 < 2 * profile["volume_bytes"] <= profile["max_bytes"] < 1 << 63):
            raise ValueError("invalid protected workspace budget")
        self.profile = profile
        self.entries = {}
        claimed = set()
        for row in profile["targets"]:
            if (type(row) is not dict or row.keys() != {"target", "work_cgroup", "sdk_cgroup",
                                                      "workspace", "port", "health"}):
                raise ValueError("invalid protected workspace registration")
            target = Target.parse(row["target"])
            work, gate = (_protected(row[key], cgroup=True) for key in ("work_cgroup", "sdk_cgroup"))
            merged = _protected(row["workspace"])
            work_key, gate_key, merged_key = map(_identity, (work, gate, merged))
            if len({work_key, gate_key, merged_key}) != 3 or claimed & {work_key, gate_key, merged_key}:
                raise ValueError("workspace or writers overlap another protected registration")
            claimed.update((work_key, gate_key, merged_key))
            health = _protected(row["health"])
            if not health.is_file() or not os.access(health, os.X_OK):
                raise ValueError("workspace has no protected continuity command")
            if type(row["port"]) is not int or not 1 <= row["port"] <= 65535 or target in self.entries:
                raise ValueError("duplicate or invalid workspace endpoint")
            worker_ids, sdk_ids = _pids(work), _pids(gate)
            if len(worker_ids) != 1 or len(sdk_ids) != 1:
                raise ValueError("workspace worker or SDK scope is ambiguous")
            worker, sdk = Process.read(next(iter(worker_ids))), Process.read(next(iter(sdk_ids)))
            with Path(f"/proc/{sdk.pid}/exe").open("rb") as binary:
                if (os.fstat(binary.fileno()).st_size > 64 * 1024**2
                        or hashlib.file_digest(binary, "sha256").hexdigest() != SOURCE_ENVD_SHA256
                        or not sdk.current()):
                    raise ValueError("unexpected stock SDK executable")
            source = Source(worker, worker, work, merged, (), merged)
            if (not source_matches(source) or not _workspace_matches(sdk, merged)
                    or not _sdk_cgroups_readonly(sdk)
                    or not _owns_tcp_listener(gate, row["port"], observe=True)):
                raise ValueError("workspace worker or SDK endpoint cannot be verified")
            self.entries[target] = Registration(source, sdk, gate, row["port"], health,
                                                (work_key, gate_key, merged_key))
        original = {"profile": profile, "members": [
            {"worker": vars(entry.source.worker), "sdk": vars(entry.sdk),
             "scope": [list(identity) for identity in entry.identities]}
            for entry in self.entries.values()
        ]}
        record = self.state / "registration"
        if record.exists():
            if _decode(record.read_bytes()) != original:
                raise ValueError("original workspace registration changed")
        else:
            with record.open("x", encoding="utf-8") as stream:
                json.dump(original, stream, separators=(",", ":"))
                stream.flush()
                os.fsync(stream.fileno())
            sync_directory(self.state)

    @classmethod
    def open(cls, state):
        return cls(state, _read_profile(CONFIG))

    def _entry(self, target):
        entry = self.entries.get(target)
        if entry is None:
            raise ValueError("workspace target has no protected registration")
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
        return [size] * len(roots)

    @staticmethod
    def _sdk_quiescent(entry):
        if (not entry.sdk.current() or not _workspace_matches(entry.sdk, entry.source.merged)
                or not _sdk_cgroups_readonly(entry.sdk)
                or _pids(entry.gate) != {entry.sdk.pid}
                or not _owns_tcp_listener(entry.gate, entry.port, observe=True)):
            return False
        for fd in Path(f"/proc/{entry.sdk.pid}/fd").iterdir():
            try:
                path = os.readlink(fd)
            except FileNotFoundError:
                return False
            if any(path == scope or path.startswith(scope + "/")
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

    def fence(self, plan, target):
        entry = self._entry(target)
        path = self._fence_path(entry)
        original = plan.wire()
        if path.exists():
            if _decode(path.read_bytes()) != original:
                raise ValueError("workspace ingress is already held for another plan")
        else:
            if self._frozen(entry) or not self._sdk_quiescent(entry):
                raise OSError("workspace SDK drain has not been confirmed")
            with path.open("x", encoding="utf-8") as stream:
                json.dump(original, stream, separators=(",", ":"))
                stream.flush()
                os.fsync(stream.fileno())
            sync_directory(path.parent)
        _write_control(entry.gate / "cgroup.freeze", b"1")
        _wait(lambda: self._frozen(entry))
        if not self.fenced(plan, target):
            raise OSError("workspace SDK drain changed while fencing")

    def fenced(self, plan, target):
        entry = self._entry(target)
        path = self._fence_path(entry)
        return (path.exists() and _decode(path.read_bytes()) == plan.wire()
                and self._frozen(entry) and self._sdk_quiescent(entry))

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
        self.fence(plan, plan.target)
        yield self.source_for(plan.target)
        self.release(plan, plan.target)

    def prove_continuity(self, plan, source):
        return self._prove(plan, source, plan.target)

    def _prove(self, plan, source, target):
        entry = self._entry(target)
        if source != entry.source or not self.fenced(plan, target) or not source_matches(source):
            return False
        try:
            subprocess.run([str(entry.health), str(source.worker.pid), str(source.worker.start_ticks),
                            str(source.worker.pid_namespace)], check=True, timeout=5,
                           stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                           cwd=source.merged, env={"PATH": "/usr/bin:/bin", "LANG": "C"})
        except subprocess.SubprocessError:
            return False
        return self.fenced(plan, target) and source_matches(source)
