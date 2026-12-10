"""Historical branch activation on the existing, authenticated guest listener."""

from contextlib import ExitStack
from dataclasses import asdict
import ctypes
import hashlib
import http.client
import json
import os
from pathlib import Path
import select
import shutil
import signal
import socket
import stat
import threading
import time

from . import whole_root
from .checkpoint import Plan, PrepareFailure, VERSION
from .checkpoint_linux import Process, _pids, _process_directory, _wait, _workspace_matches, candidate_leaves, candidate_members
from .checkpoint_restore import LinuxRestoreEffects, _process, _signal_exact
from .control import identifier, private_directory, sync_directory
from .linux import (WHOLE_ROOT_SCOPE, _enter_existing_root, _root, _spawn_member,
                    _status, _wait_exit, _whole_root_matches, _write_control, pin_envd)

# Same isolated SDK 0.9.0 bytes recorded in the workspace guest asset lock.
WORKSPACE_ENVD_SHA256 = "ba9241eb02f6eb7a540b32f30966635d23dab35535811ecadc6965eb365164ab"
ROUTE = "checkpoint_fork_route"
OBSERVE_PREPARE_FAILURE = "checkpoint_observe_fork_prepare_failure"
OBSERVE_RESTORE_DETAIL = "checkpoint_observe_fork_restore_detail"
OBSERVE_RESTORE_RAW = "checkpoint_observe_fork_restore_detail_raw"
_FAILURE_FIELDS = {OBSERVE_PREPARE_FAILURE: "failure", OBSERVE_RESTORE_DETAIL: "detail",
                   OBSERVE_RESTORE_RAW: "raw"}
ENV = {"PATH": "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin", "LANG": "C.UTF-8"}
_ROUTE_ACTIVATION_VALUE_ERRORS = {
    "original historical process is no longer stopped": "candidate-state",
    "whole-root keeper no longer owns its overlay": "whole-root-view",
    "whole-root seal view is ambiguous or has submounts": "whole-root-view",
    "whole-root mount is shadowed or external": "whole-root-view",
    "whole-root mount device changed": "whole-root-view",
    "whole-root sysfs is not read-only": "whole-root-view",
    "whole-root rebuilt mount policy does not match": "whole-root-view",
    "original whole-root worker changed": "candidate-identity",
    "candidate namespaces changed": "candidate-namespace",
    "restore requires a protected domain cgroup": "candidate-cgroup",
    "restore requires a protected leaf cgroup": "candidate-cgroup",
    "unexpected protected candidate cgroup": "candidate-source-leaves",
    "restore candidate source leaves are incomplete": "candidate-source-leaves",
    "candidate source leaves already exist or worker moved": "candidate-source-leaves",
    "selected source leaf layout changed": "candidate-source-leaves",
    "fan-out envd must be a regular executable image": "envd-image",
    "fan-out envd executable image too large": "envd-image",
    "fan-out envd grew while copying the executable": "envd-image",
    "fan-out envd does not match the pinned build": "envd-image",
    "branch SDK initialization failed": "envd-init",
    "initial branch has no protected candidate": "selected-source-ownership",
    "selected source has no protected logical branch slot": "selected-source-ownership",
    "unconfirmed selected source ownership": "selected-source-ownership",
    "selected source registration is already bound": "selected-source-ownership",
    "protected selected source registry is full": "selected-source-capacity",
}


def _close_extra(keep):
    for entry in Path("/proc/self/fd").iterdir():
        fd = int(entry.name)
        if fd > 2 and fd not in keep:
            try:
                os.close(fd)
            except OSError:
                pass


def _port(value):
    if type(value) is not int or not 31000 <= value < 31100:
        raise ValueError("invalid original branch port")
    return value


def _pump(first, second):
    other = {first: second, second: first}
    pending = {first: b"", second: b""}
    read_open = {first, second}
    write_open = {first, second}
    first.setblocking(False)
    second.setblocking(False)
    while read_open or any(pending.values()):
        read, write, _ = select.select(
            [source for source in read_open if not pending[other[source]]],
            [target for target, buffer in pending.items() if buffer], [], 300,
        )
        if not read and not write:
            return
        for source in read:
            try:
                block = source.recv(64 * 1024)
            except BlockingIOError:
                continue
            if block:
                pending[other[source]] = block
            else:
                read_open.discard(source)
        for target in write:
            try:
                sent = target.send(pending[target])
            except BlockingIOError:
                continue
            pending[target] = pending[target][sent:]
        for target in tuple(write_open):
            if other[target] not in read_open and not pending[target]:
                target.shutdown(socket.SHUT_WR)
                write_open.remove(target)


def _bridge(incoming, netns, port, slots):
    try:
        with incoming:
            # Socket creation (and therefore its network namespace) must be
            # done by the branch worker after entering the pinned namespace.
            os.setns(netns, 0)
            with socket.create_connection(("127.0.0.1", port), timeout=3) as inside:
                _pump(incoming, inside)
    except OSError:
        pass
    finally:
        slots.release()


def _relay(listener, netns, port):
    _close_extra({listener.fileno(), netns})
    slots = threading.BoundedSemaphore(16)
    while True:
        incoming, _ = listener.accept()
        if not slots.acquire(blocking=False):
            incoming.close()
            continue
        threading.Thread(target=_bridge, args=(incoming, netns, port, slots), daemon=True).start()


def _binary_digest(value):
    blob = json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()
    return list(hashlib.sha256(blob).digest())


def _port_rows(pid, port):
    found = []
    for table in ("tcp", "tcp6"):
        path = Path(f"/proc/{pid}/net/{table}")
        try:
            rows = path.read_text().splitlines()[1:]
        except FileNotFoundError:
            if table == "tcp6":
                continue
            raise
        for row in rows:
            fields = row.split()
            if fields[1].endswith(f":{port:04X}"):
                found.append(fields)
    return found


def _idle_port(pid, port):
    return all(row[4] == "00000000:00000000" and
               (row[3] == "0A" or row[3] == "06" and row[9] == "0")
               for row in _port_rows(pid, port))


def _owns_port(process, port):
    listeners = {f"socket:[{row[9]}]" for row in _port_rows(process.pid, port) if row[3] == "0A"}
    held = set()
    for entry in Path(f"/proc/{process.pid}/fd").iterdir():
        try:
            held.add(os.readlink(entry))
        except FileNotFoundError:
            continue
    return bool(listeners) and listeners <= held and process.current()


def _frozen(scope):
    return dict(line.split() for line in (scope / "cgroup.events").read_text().splitlines()).get("frozen") == "1"


def _legacy_sdk_slot(slot, lowers):
    # OverlayFS uses the upper directory's mode for the visible root.
    # Keep the enclosing slot private, including before and after the mount.
    root_mode = stat.S_IMODE(lowers[0].stat(follow_symlinks=False).st_mode)
    for path, mode in ((slot, 0o700), (slot / "root", 0o700),
                       (slot / "upper", root_mode), (slot / "work", 0o700)):
        path.mkdir(mode=0o700)
        path.chmod(mode)


class BranchListeners:
    def __init__(self, checkpoint, native, data, workspace_envd=None, *, reusable=False):
        self.checkpoint = checkpoint
        self.native = native
        self.reusable = reusable
        self.envd = native.envd if workspace_envd is None else Path(workspace_envd)
        self.envd_sha256 = native.envd_sha256 if workspace_envd is None else WORKSPACE_ENVD_SHA256
        self.data = Path(data)
        self.effects = LinuxRestoreEffects(None, checkpoint.candidate_lookup)
        private_directory(self.data)

    def launch(self, plan, receipt, port, token, *, frozen_leaves=None):
        candidate = self.checkpoint.candidate_lookup(plan)
        if candidate is None or self.effects.candidate_state(plan, receipt) != "T":
            raise ValueError("original historical process is no longer stopped")
        uses_whole_root = plan.scope == WHOLE_ROOT_SCOPE
        worker = _process(receipt["process"]) if uses_whole_root else candidate.init
        # Kernel namespace file descriptors pin the actual namespaces. Recheck
        # both the keeper and original stopped worker after opening them.
        with _process_directory(worker.pid) as proc, ExitStack() as leases:
            def pin(path, flags=os.O_RDONLY):
                descriptor = os.open(path, flags | os.O_CLOEXEC, dir_fd=proc)
                leases.callback(os.close, descriptor)
                return descriptor

            netns = pin("ns/net")
            pidns = pin("ns/pid")
            if not uses_whole_root:
                return self._start(plan, receipt, candidate, port, token, netns, pidns)
            whole_root.validate_view(worker, candidate.merged)
            mountns = pin("ns/mnt")
            root = pin("root", os.O_PATH | os.O_DIRECTORY)
            if (not os.path.samestat(os.fstat(root), candidate.merged.stat())
                    or not os.path.samestat(os.fstat(mountns), os.stat("ns/mnt", dir_fd=proc))
                    or worker != Process._read_directory(worker.pid, proc)
                    or not worker.current()):
                raise ValueError("original whole-root worker changed")
            return self._start(plan, receipt, candidate, port, token, netns, pidns,
                               whole_root_fds=(mountns, root), frozen_leaves=frozen_leaves)

    def _start(self, plan, receipt, candidate, port, token, netns, pidns, *,
               whole_root_fds=None, frozen_leaves=None):
        if (os.fstat(pidns).st_ino != candidate.init.pid_namespace
                or self.effects.candidate_state(plan, receipt) != "T"):
            raise ValueError("candidate namespaces changed")
        reusable = self.reusable and whole_root_fds is not None and plan.target.kind == "branch"
        if frozen_leaves is not None:
            if (not reusable or self._source_leaves(candidate.scope) != frozen_leaves
                    or _pids(candidate.scope / "worker") != {_process(receipt["process"]).pid}
                    or _pids(candidate.scope / "sdk")):
                raise ValueError("frozen branch source leaves changed")
        elif reusable:
            self._prepare_source_leaves(plan, receipt, candidate)
        slot = self.data / plan.candidate_id
        native = self.native
        if whole_root_fds is None:
            _legacy_sdk_slot(slot, native.lowers)
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
            # The old relay can leave TIME_WAIT sockets after exact shutdown.
            listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            listener.bind(("0.0.0.0", port))
            listener.listen(16)
            relay = _spawn_member(candidate.scope, lambda: _relay(listener, netns, port))
        envd = pin_envd(self.envd, self.envd_sha256)
        pinned_image = os.fstat(envd)
        read, write = os.pipe2(os.O_CLOEXEC | os.O_NONBLOCK)
        try:
            def launch():
                os.setns(netns, 0)
                os.setns(pidns, 0)
                child = os.fork()
                if child:
                    os.write(write, str(child).encode())
                    _close_extra(set())
                    os._exit(max(0, _wait_exit(child)))
                if whole_root_fds is None:
                    _close_extra({envd})
                    _root(ctypes.CDLL(None, use_errno=True), slot, native.lowers, native.last_cap,
                          workspace=candidate.merged)
                else:
                    _close_extra({envd, *whole_root_fds})
                    if reusable:
                        # Migrate only the child which will exec envd. The
                        # namespace keeper, launcher and relay stay outside
                        # the worker and SDK leaves.
                        _write_control(candidate.scope / "sdk" / "cgroup.procs", b"0")
                    _enter_existing_root(*whole_root_fds, native.last_cap)
                os.execve(envd, ["envd", "-isnotfc", "-no-cgroups", "-port", str(port)], ENV)

            launcher = _spawn_member(candidate.scope, launch)
            if not select.select([read], [], [], 2)[0]:
                raise TimeoutError("branch envd launch unconfirmed")
            envd_pid = int(os.read(read, 32))
        finally:
            os.close(read)
            os.close(write)
            os.close(envd)
        binding = {"envd": asdict(Process.read(envd_pid)), "relay": asdict(Process.read(relay)),
                   "launcher": asdict(Process.read(launcher)),
                   "image": [pinned_image.st_dev, pinned_image.st_ino]}
        if reusable:
            binding["source_leaves"] = self._source_leaves(candidate.scope)
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline:
            try:
                if (self._present(plan, receipt, candidate, port, binding)
                        and _status(port, "GET", "/health", 0.25) == 204):
                    break
            except (OSError, http.client.HTTPException):
                pass
            time.sleep(0.02)
        else:
            raise TimeoutError("branch listener unavailable")
        default_workdir = "/work" if whole_root_fds is None else native.default_workdir
        init = json.dumps({"accessToken": token, "defaultUser": native.default_user,
                           "defaultWorkdir": default_workdir})
        if (_status(port, "POST", "/init", 0.5, body=init) != 204
                or not self.ready(plan, receipt, port, token, binding, states={"T"})):
            raise ValueError("branch SDK initialization failed")
        self.effects.candidate_signal(plan, receipt)
        while time.monotonic() < deadline + 1:
            if self.ready(plan, receipt, port, token, binding, states={"R", "S"}):
                binding["members"] = [asdict(Process.read(pid)) for pid in sorted(candidate_members(candidate.scope))]
                return binding
            time.sleep(0.02)
        raise TimeoutError("historical process did not resume")

    def _prepare_source_leaves(self, plan, receipt, candidate):
        worker = _process(receipt["process"])
        if candidate_leaves(candidate.scope) or worker.pid not in _pids(candidate.scope):
            raise ValueError("candidate source leaves already exist or worker moved")
        fd = os.pidfd_open(worker.pid)
        try:
            poll = select.poll()
            poll.register(fd, select.POLLIN)
            if poll.poll(0) or self.effects.candidate_state(plan, receipt) != "T":
                raise OSError("candidate worker changed before source isolation")
            work = candidate.scope / "worker"
            work.mkdir()
            (candidate.scope / "sdk").mkdir()
            if poll.poll(0):
                raise OSError("candidate worker exited before source isolation")
            _write_control(work / "cgroup.procs", str(worker.pid).encode())
            if poll.poll(0) or self.effects.candidate_state(plan, receipt) != "T":
                raise OSError("candidate worker source isolation unconfirmed")
        finally:
            os.close(fd)

    @staticmethod
    def _source_leaves(scope):
        paths = {path.name: path for path in candidate_leaves(scope)}
        if paths.keys() != {"worker", "sdk"}:
            raise ValueError("selected source leaf layout changed")
        result = {}
        for name, path in paths.items():
            info = path.stat()
            result[name] = [info.st_dev, info.st_ino]
        return result

    @staticmethod
    def _present(plan, receipt, candidate, port, binding):
        envd, relay = (_process(binding[key]) for key in ("envd", "relay"))
        pids = candidate_members(candidate.scope)
        if (not envd.current() or not relay.current() or not {envd.pid, relay.pid} <= pids
                or envd.pid_namespace != candidate.init.pid_namespace):
            return False
        if "source_leaves" in binding:
            if (binding["source_leaves"] != BranchListeners._source_leaves(candidate.scope)
                    or _pids(candidate.scope / "sdk") != {envd.pid}
                    or _pids(candidate.scope / "worker") != {_process(receipt["process"]).pid}):
                return False
        process = Path("/proc") / str(envd.pid)
        image = (process / "exe").stat()
        if plan.scope == WHOLE_ROOT_SCOPE:
            worker = _process(receipt["process"])
            worker_ns = Path(f"/proc/{worker.pid}/ns")
            same_root = (_whole_root_matches(worker, candidate.merged)
                         and _whole_root_matches(envd, candidate.merged)
                         and os.path.samestat((process / "ns/mnt").stat(), (worker_ns / "mnt").stat())
                         and os.path.samestat((process / "ns/net").stat(), (worker_ns / "net").stat())
                         and worker.current())
        else:
            same_root = os.path.samestat((process / "root/work").stat(), candidate.merged.stat())
        return ([image.st_dev, image.st_ino] == binding["image"]
                and same_root
                and _owns_port(envd, port) and _owns_port(relay, port))

    def ready(self, plan, receipt, port, token, binding, *, states=None):
        candidate = self.checkpoint.candidate_lookup(plan)
        if candidate is None:
            return False
        if self.effects.candidate_state(plan, receipt) not in ({"R", "S"} if states is None else states):
            return False
        return (self._present(plan, receipt, candidate, port, binding)
                and _status(port, "GET", "/files?path=%2Fetc%2Fpasswd", 0.25, token=token) == 200)

    def _scope(self, plan, row):
        candidate = self.checkpoint.candidate_lookup(plan)
        receipt = row["prepared"]
        worker, keeper = (_process(receipt[key]) for key in ("process", "keeper"))
        if candidate is None or candidate.init != keeper:
            raise OSError("original branch keeper cannot be verified")
        scope = candidate.scope.stat()
        matches = _whole_root_matches if plan.scope == WHOLE_ROOT_SCOPE else _workspace_matches
        leaves = row["binding"].get("source_leaves")
        if leaves is None:
            worker_present = worker.pid in _pids(candidate.scope)
        else:
            worker_present = (plan.scope == WHOLE_ROOT_SCOPE
                              and leaves == self._source_leaves(candidate.scope)
                              and _pids(candidate.scope / "worker") == {worker.pid})
        if ({"device": scope.st_dev, "inode": scope.st_ino} != receipt["scope"]
                or not matches(keeper, candidate.merged)
                or not matches(worker, candidate.merged)
                or not worker_present):
            raise OSError("original branch worker or scope cannot be verified")
        return candidate, keeper, worker

    def evidence(self, plan, row, *, drained=False):
        candidate, keeper, worker = self._scope(plan, row)
        binding = row["binding"]
        envd, relay = (_process(binding[key]) for key in ("envd", "relay"))
        port = row["original"]["port"]
        if not self._present(plan, row["prepared"], candidate, port, binding):
            raise OSError("original branch listener cannot be verified")
        if drained and (not _idle_port(envd.pid, port) or not _idle_port(relay.pid, port)
                 or [asdict(Process.read(pid)) for pid in sorted(candidate_members(candidate.scope))] != binding["members"]):
            raise OSError("original branch ingress has not drained")
        mount_owner = worker if plan.scope == WHOLE_ROOT_SCOPE else keeper
        with Path(f"/proc/{mount_owner.pid}/mountinfo").open() as info:
            text = info.read(1024 * 1024 + 1)
        visible_root = candidate.workspace
        mounts = [row.split() for row in text.splitlines() if row.split()[4:5] == [visible_root]]
        if len(text) > 1024 * 1024 or len(mounts) != 1:
            raise OSError("original branch workspace mount is ambiguous")
        scope = candidate.scope.stat()
        return {"kind": "retained", "keeper_pid": keeper.pid, "keeper_start_ticks": keeper.start_ticks,
                "worker_pid": worker.pid, "worker_start_ticks": worker.start_ticks,
                "pid_namespace": keeper.pid_namespace, "cgroup_device": scope.st_dev,
                "cgroup_inode": scope.st_ino, "mount_id": int(mounts[0][0]), "listener_port": port,
                "listener_pid": envd.pid, "listener_start_ticks": envd.start_ticks,
                "listener_pid_namespace": envd.pid_namespace, "listener_cgroup_inode": scope.st_ino}

    def freeze(self, plan, row, expected, *, apply):
        candidate, _, _ = self._scope(plan, row)
        if self.evidence(plan, row, drained=True) != expected:
            raise OSError("original branch freeze evidence changed")
        if apply and not _frozen(candidate.scope):
            _write_control(candidate.scope / "cgroup.freeze", b"1")
            _wait(lambda: _frozen(candidate.scope))
        if not _frozen(candidate.scope) or self.evidence(plan, row, drained=True) != expected:
            raise OSError("original branch did not remain fenced")

    def replace(self, plan, row, token, expected):
        if token == row["token"]:
            raise ValueError("restored branch requires a distinct credential")
        self.freeze(plan, row, expected, apply=False)
        candidate, _, worker = self._scope(plan, row)
        # Queue a stop for the worker before thaw. Both old SDK ingress processes
        # must have exited while the original cgroup is still fenced.
        _signal_exact(worker, signal.SIGSTOP, lambda: _frozen(candidate.scope))
        for name in ("relay", "envd"):
            process = _process(row["binding"][name])
            _signal_exact(process, signal.SIGKILL,
                          lambda: _frozen(candidate.scope) and process.pid in candidate_members(candidate.scope))
        launcher = _process(row["binding"]["launcher"])
        if launcher.current():
            _signal_exact(launcher, signal.SIGKILL,
                          lambda: _frozen(candidate.scope) and launcher.pid in candidate_members(candidate.scope))
        for child in (_process(row["binding"]["relay"]), launcher):
            try:
                os.waitpid(child.pid, os.WNOHANG)
            except ChildProcessError:
                pass
        port = row["original"]["port"]
        if any(fields[3] == "0A" for pid in ("self", worker.pid) for fields in _port_rows(pid, port)):
            raise OSError("old branch listener is still open")
        path = self.data / plan.candidate_id
        if plan.scope != WHOLE_ROOT_SCOPE:
            shutil.rmtree(path)
            sync_directory(self.data)
        _write_control(candidate.scope / "cgroup.freeze", b"0")
        _wait(lambda: not _frozen(candidate.scope)
              and self.effects.candidate_state(plan, row["prepared"]) == "T")
        frozen_leaves = row["binding"].get("source_leaves")
        binding = (self.launch(plan, row["prepared"], port, token, frozen_leaves=frozen_leaves)
                   if frozen_leaves is not None else self.launch(plan, row["prepared"], port, token))
        old_status = _status(port, "GET", "/files?path=%2Fetc%2Fpasswd", 0.25, token=row["token"])
        if old_status not in (401, 403):
            raise OSError("old credential revocation is unconfirmed")
        return binding

    @staticmethod
    def exited(binding):
        return any(not _process(binding[key]).current() for key in ("envd", "relay"))

    def clean(self, plan):
        # CRIU cleanup kills the entire original cgroup, including relay and
        # envd. Prove its separately mounted root is now gone before removing it.
        path = self.data / plan.candidate_id
        if self.checkpoint.candidate_absent is None or not self.checkpoint.candidate_absent(plan):
            return False
        if path.exists():
            shutil.rmtree(path)
            sync_directory(self.data)
        return not path.exists()

    def discarded(self, plan):
        return (self.checkpoint.candidate_absent is not None and self.checkpoint.candidate_absent(plan)
                and not (self.data / plan.candidate_id).exists()
                and not (self.checkpoint.material_mounts.directory / plan.operation_id).exists()
                and not (self.checkpoint.materials.root / plan.operation_id).exists()
                and not (self.checkpoint.materials.root / (".retire-" + plan.operation_id)).exists())


class HistoricalForkGuest:
    def __init__(self, owner, listeners, *, wait_for_tools=None, registry=None, whole_vm_registrations=False):
        self.owner = owner
        self.listeners = listeners
        self.wait_for_tools = wait_for_tools
        if whole_vm_registrations and registry is None:
            raise ValueError("whole-VM registration requires a protected registry")
        self.registry = registry
        self.whole_vm_registrations = whole_vm_registrations
        self.directory = owner.state / "fork"
        self.prepare_failures = owner.state / "fork-prepare-failures"
        private_directory(self.directory)
        sync_directory(owner.state)

    def __getattr__(self, name):
        return getattr(self.owner, name)

    def _path(self, plan):
        return self.directory / (plan.operation_id + ".json")

    def _store(self, path, row):
        self.owner._write(path, row)
        sync_directory(self.directory)

    @staticmethod
    def _historical_plan(plan):
        return (plan.kind == "prepare" and plan.target.kind == "branch"
                and plan.target.target_id == plan.candidate_id
                and plan.target.generation == 1)

    def import_materials(self, plan, *args):
        with self.owner.requests:
            historical = self._historical_plan(plan)
            if historical:
                if self.owner.lock is None:
                    raise OSError("historical preparation owner is closed")
                self.owner._check_plan(plan)
                path = self.owner.state / (plan.operation_id + ".json")
                row = self.owner._row(path, plan)
                if row is not None and row["phase"] == "fork_prepare_failed":
                    raise ValueError("original historical preparation is fenced")
                need_probe = row is None or row["phase"] == "importing"
        if not historical:
            return self.owner.import_materials(plan, *args)
        if need_probe and self.wait_for_tools is not None and not self.wait_for_tools():
            raise TimeoutError("original historical tools probe is still running")
        with self.owner.requests:
            if self.owner.lock is None:
                raise OSError("historical preparation owner is closed")
            row = self.owner._row(path, plan)
            if row is not None and row["phase"] == "fork_prepare_failed":
                raise ValueError("original historical preparation is fenced")
            if row is None or row["phase"] == "importing":
                if not self.owner.backend.available():
                    self._record_prepare_failure(plan, PrepareFailure("import_capability"))
                    self._fence_preparation(path, plan, row)
                    raise ValueError("original historical import unavailable")
        try:
            return self.owner.import_materials(plan, *args)
        except (OSError, ValueError, RuntimeError) as error:
            with self.owner.requests:
                current = self.owner._row(path, plan)
                if current is not None and current["phase"] == "importing":
                    self._record_prepare_failure(plan, PrepareFailure("import_material", error))
                    self._fence_preparation(path, plan, current)
            raise

    def dispatch(self, request):
        with self.owner.requests:
            if self.owner.lock is None:
                raise OSError("historical preparation owner is closed")
            action = request.get("operation")
            if action == ROUTE:
                return self._route(request)
            if action not in ("checkpoint_prepare", "checkpoint_observe", "checkpoint_discard") and action not in _FAILURE_FIELDS:
                return self.owner.dispatch(request)
            if (request.keys() != {"operation", "version", "plan"}
                    or type(request["version"]) is not int or request["version"] != VERSION):
                raise ValueError("invalid historical preparation request")
            plan = Plan.parse(request["plan"])
            if action == "checkpoint_discard" and plan.target.kind == "branch":
                return self._discard(request, plan)
            if not self._historical_plan(plan):
                if action in _FAILURE_FIELDS:
                    raise ValueError("prepare failure observation requires a historical fork plan")
                return self.owner.dispatch(request)
            self.owner._check_plan(plan)
            if action in _FAILURE_FIELDS:
                failure = self.owner._row(self.prepare_failures / (plan.operation_id + ".json"), plan)
                field = _FAILURE_FIELDS[action]
                return {"version": VERSION, "plan": plan.wire(),
                        field: None if failure is None else failure.get(field)}
            path = self.owner.state / (plan.operation_id + ".json")
            original = self.owner._row(path, plan)
            if original is not None and original["phase"] == "fork_prepare_failed":
                return {"version": VERSION, "plan": plan.wire(), "status": "unavailable"}
            result = self.owner.dispatch(
                request, prepare_failure=lambda error: self._record_prepare_failure(plan, error))
            if result["status"] not in ("unknown", "unavailable"):
                return result
            current = self.owner._row(path, plan)
            if current is not None and current["phase"] in ("discarding", "discarded"):
                return result
            # There is no concurrent prepare while the original guest owner is
            # locked. Close the ordinal explicitly before reporting failure.
            # The failed result grants cleanup only; a stopped or partial
            # candidate remains owned until exact discard.
            if action == "checkpoint_prepare" and (result["status"] == "unavailable" or (
                    original is not None and original["phase"] == "imported")):
                self._record_prepare_failure(plan, PrepareFailure("prepare_candidate_observe"))
                self._fence_preparation(path, plan, current)
                return {"version": VERSION, "plan": plan.wire(), "status": "unavailable"}
            return result

    def _record_prepare_failure(self, plan, error):
        path = self.prepare_failures / (plan.operation_id + ".json")
        try:
            private_directory(self.prepare_failures)
            if self.owner._row(path, plan) is None:
                errno = error.errno
                status = error.exit_status
                row = {"plan": plan.wire(), "failure": {
                    "stage": error.stage,
                    "errno": errno if type(errno) is int and 0 < errno <= 4095 else None,
                    "exit_status": status if type(status) is int and -255 <= status <= 255 else None,
                }}
                if getattr(error, "restore_detail", None) is not None:
                    row["detail"] = error.restore_detail
                    row["raw"] = error.restore_raw
                self.owner._write(path, row)
                sync_directory(self.prepare_failures)
        except (OSError, ValueError):
            # Diagnostic persistence does not change outcome or cleanup authority.
            pass

    def _fence_preparation(self, path, plan, row):
        if row is None:
            self.owner._reserve(plan)
        self.owner._write(path, {"plan": plan.wire(), "phase": "fork_prepare_failed"})

    def _retire_whole_vm_registration(self, plan, row):
        if (self.whole_vm_registrations and "binding" in row
                and self.registry._selected(plan.target) is not None):
            self.registry.close_whole_vm_source(plan, row["binding"]["envd"])

    def _discard(self, request, plan):
        path = self._path(plan)
        row = self.owner._row(path, plan)
        if row is not None and "whole_vm_selected" in row and row["phase"] != "released":
            return {"version": VERSION, "plan": plan.wire(), "status": "unknown"}
        if row is not None and row.get("installed_runtime") == list(self.owner.runtime):
            return self.retire_frozen(plan)
        self.owner._check_plan(plan)
        if row is not None and row["phase"] != "released":
            row["phase"] = "closing"
            self._store(path, row)
        result = self.owner.dispatch(request)
        if result.get("status") == "discarded":
            if not self.listeners.clean(plan):
                return {**result, "status": "unknown"}
            if row is not None and row["phase"] != "released":
                self._retire_whole_vm_registration(plan, row)
                row["phase"] = "released"
                row.pop("token", None)
                self._store(path, row)
        return result

    def retire_frozen(self, plan):
        """Finish one original candidate under the frozen roster permit."""
        path = self._path(plan)
        row = self.owner._row(path, plan)
        operation = self.owner.state / (plan.operation_id + ".json")
        record = self.owner._row(operation, plan)
        reply = {"version": VERSION, "plan": plan.wire(), "status": "unknown"}
        if row is None or record is None or record["phase"] not in {"started", "discarding", "discarded"}:
            return reply
        if row["phase"] != "released":
            row["phase"] = "closing"
            row.pop("token", None)
            self._store(path, row)
            self.owner._write(operation, {"phase": "discarding", "plan": plan.wire()})
            if self.owner.backend.discard(plan) is not True or not self.listeners.clean(plan):
                return reply
            self._retire_whole_vm_registration(plan, row)
            self.owner._write(operation, {"phase": "discarded", "plan": plan.wire()})
            row["phase"] = "released"
            self._store(path, row)
        return dict(reply, status="discarded")

    def _route(self, request):
        fields = {"operation", "version", "original"}
        if (request.keys() not in (fields, fields | {"access_token"})
                or type(request["version"]) is not int or request["version"] != VERSION):
            raise ValueError("invalid historical activation")
        original = request["original"]
        if type(original) is not dict or original.keys() != {
                "batch_id", "ordinal", "count", "plan", "prepared", "port"}:
            raise ValueError("invalid original branch registration")
        identifier(original["batch_id"])
        ordinal, count, port = original["ordinal"], original["count"], _port(original["port"])
        if type(ordinal) is not int or type(count) is not int or not 0 <= ordinal < count <= 64:
            raise ValueError("invalid branch ordinal")
        plan = Plan.parse(original["plan"])
        self.owner._check_plan(plan)
        if not self._historical_plan(plan):
            raise ValueError("invalid exact branch plan")
        path = self._path(plan)
        row = self.owner._row(path, plan)
        reply = {"version": VERSION, "original": original}
        token = request.get("access_token")
        if row is not None:
            if (row["original"] != original
                    or (token is not None and row.get("token") not in (None, token))):
                raise ValueError("original branch registration changed")
            if row["phase"] == "ready":
                return self._observe_route(plan, path, row, reply, apply=token is not None)
            if row["phase"] == "launching":
                if token is None:
                    return dict(reply, status="unknown")
                # The original activation may already have started. Fence
                # further starts and let the host drive exact full cleanup.
                row["phase"] = "failed"
                self._store(path, row)
            return dict(reply, status="failed", fault=row.get("fault", "activation-unconfirmed"))
        if type(token) is not str or not 1 <= len(token) <= 128:
            return dict(reply, status="unknown")
        prepared = self.owner.dispatch({"operation": "checkpoint_observe", "version": VERSION,
                                        "plan": plan.wire()})
        if prepared.get("status") != "prepared" or _binary_digest(prepared) != original["prepared"]:
            return dict(reply, status="unknown")
        for old in self._batch(original["batch_id"]):
            if (old["original"]["ordinal"] == ordinal or old["original"]["count"] != count
                    or old["original"]["port"] == port):
                raise ValueError("duplicate original branch position")
        row = {"plan": plan.wire(), "original": original, "prepared": prepared["receipt"],
               "token": token, "phase": "launching"}
        self._store(path, row)
        try:
            row["binding"] = self.listeners.launch(plan, row["prepared"], port, token)
            if self.registry is not None and plan.scope == WHOLE_ROOT_SCOPE:
                candidate = self.owner.backend.candidate_lookup(plan)
                if candidate is None:
                    raise ValueError("initial branch has no protected candidate")
                self.registry.prepare_selected(plan, candidate, row["prepared"], row["binding"], port,
                                               historical=True)
        except (OSError, ValueError, RuntimeError, http.client.HTTPException) as error:
            row["phase"] = "failed"
            row["fault"] = {"stage": "listener-activation", "class": type(error).__name__,
                            "errno": getattr(error, "errno", None)}
            if type(error) is ValueError:
                boundary = _ROUTE_ACTIVATION_VALUE_ERRORS.get(str(error))
                if boundary is not None:
                    row["fault"]["boundary"] = boundary
            self._store(path, row)
            return dict(reply, status="failed", fault=row["fault"])
        row["phase"] = "ready"
        self._store(path, row)
        return self._observe_route(plan, path, row, reply, apply=True)

    def _observe_route(self, plan, path, row, reply, *, apply):
        observed = self._observe_ready(plan, row, reply)
        if observed["status"] == "routed":
            return observed
        try:
            if not self.listeners.exited(row["binding"]):
                return observed
        except OSError:
            return observed
        fault = {"stage": "listener-observation", "class": "OriginalProcessExited", "errno": None}
        if apply:
            row["phase"] = "failed"
            row["fault"] = fault
            self._store(path, row)
        return dict(reply, status="failed", fault=fault)

    def _observe_ready(self, plan, row, reply):
        try:
            if self.whole_vm_registrations:
                self.registry.require_whole_vm_source(
                    plan, row["prepared"], row["binding"], row["original"]["port"])
            if self.listeners.ready(plan, row["prepared"], row["original"]["port"],
                                    row["token"], row["binding"]):
                return dict(reply, status="routed", listener=row["binding"]["envd"])
        except (OSError, ValueError, RuntimeError, http.client.HTTPException):
            pass
        return dict(reply, status="unknown")

    def _batch(self, batch_id):
        identifier(batch_id)
        rows = [json.loads(path.read_bytes()) for path in self.directory.glob("*.json")]
        selected = [row for row in rows if row["original"]["batch_id"] == batch_id]
        return sorted(selected, key=lambda row: row["original"]["ordinal"])

    def branch_control(self, message, *, selected=None):
        """Use the original SDK route's Observe and Release on this guest."""
        with self.owner.requests:
            if message.get("operation") not in ("observe", "release"):
                return None
            batch_id = message.get("batch_id")
            rows = self._batch(batch_id)
            if not rows:
                return None
            if message["operation"] == "release":
                if message.keys() != {"operation", "batch_id", "branch_id"}:
                    raise ValueError("historical release requires one original ID")
                branch = identifier(message["branch_id"])
                matches = [row for row in rows if row["plan"]["candidate_id"] == branch]
                if len(matches) != 1:
                    raise ValueError("historical release changes the original branch")
                plan = Plan.parse(matches[0]["plan"])
                if "whole_vm_selected" in matches[0]:
                    if selected is None or selected(matches[0], release=True) is None:
                        return {"status": "pending", "batch_id": batch_id}
                else:
                    self._discard({"operation": "checkpoint_discard", "version": VERSION,
                                   "plan": plan.wire()}, plan)
                rows = self._batch(batch_id)
            elif message.keys() != {"operation", "batch_id"}:
                raise ValueError("invalid historical branch observation")
            active, released = [], []
            for row in rows:
                plan = Plan.parse(row["plan"])
                if row["phase"] == "released":
                    released.append(plan.candidate_id)
                elif "whole_vm_selected" in row:
                    port = None if selected is None else selected(row, release=False)
                    if port is not None:
                        active.append({"branch_id": plan.candidate_id, "port": port})
                elif row["phase"] == "ready" and self._observe_ready(plan, row, {})["status"] == "routed":
                    active.append({"branch_id": plan.candidate_id, "port": row["original"]["port"]})
            if len(active) + len(released) != rows[0]["original"]["count"]:
                return {"status": "pending", "batch_id": batch_id}
            if not active:
                return {"status": "released", "batch_id": batch_id}
            return {"status": "ready", "batch_id": batch_id, "branches": active, "released": released}
