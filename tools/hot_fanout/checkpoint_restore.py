"""In-place restore effects on the original Linux processes behind guest port 770."""

from collections import deque
from dataclasses import asdict
import hashlib
import json
import logging
import os
from pathlib import Path
import select
import signal
import stat

from .checkpoint import Plan, Target, VERSION
from .checkpoint_linux import (Process, _pids, _state, _wait, _workspace_matches,
                               candidate_leaves, candidate_members, source_matches)
from .control import private_directory, sync_directory
from .linux import WHOLE_ROOT_SCOPE, _whole_root_matches
from .workspace_registry import OBSERVE, REGISTER

LOGGER = logging.getLogger(__name__)

_FREEZE = "checkpoint_freeze_source"
_FREEZE_ONCE = "checkpoint_restore_freeze_if_unstarted_or_observe"
_CONTINUE = "checkpoint_continue_source"
_ACTIVATE = "checkpoint_activate_candidate"
_EXIT = "checkpoint_retire_source"
_OBSERVE = "checkpoint_restore_observe"
_OBSERVE_FREEZE_STAGE = "checkpoint_observe_restore_freeze_stage"
_OBSERVE_DISCARD = "checkpoint_restore_observe_discarded"
_PROBE_SOURCE = "checkpoint_restore_probe_source"
_PROBE_RETIREMENT = "checkpoint_restore_probe_retirement"
_RETIRE_REGISTERED = "checkpoint_restore_retire_registered_source"
_OBSERVE_RETIRED = "checkpoint_restore_observe_retired_source"
_OPERATIONS = {_FREEZE, _FREEZE_ONCE, _CONTINUE, _ACTIVATE, _EXIT, _OBSERVE, _PROBE_SOURCE,
               _PROBE_RETIREMENT, _RETIRE_REGISTERED, _OBSERVE_RETIRED}
_RUNNING = {"R", "S"}
_FINISHED = {
    "freezing": "source_frozen",
    "continuing": "source_continuing",
    "activating": "candidate_active",
    "exiting": "source_exited",
}


def _process(value):
    if (type(value) is not dict or value.keys() != {"pid", "start_ticks", "pid_namespace"}
            or any(type(n) is not int or not 0 < n < 1 << 64 for n in value.values())
            or value["pid"] >= 1 << 31):
        raise ValueError("invalid original process identity")
    return Process(**value)


def _identity(path):
    info = path.stat(follow_symlinks=False)
    if not stat.S_ISDIR(info.st_mode):
        raise ValueError("restore scope is not a directory")
    return {"device": info.st_dev, "inode": info.st_ino}


def _scope(scope, workspace, *, reusable_candidate=False):
    identity = _identity(scope)
    if (not (scope / "cgroup.events").is_file()
            or (scope / "cgroup.type").read_text().strip() != "domain"):
        raise ValueError("restore requires a protected domain cgroup")
    info = {"cgroup": identity, "workspace": _identity(workspace)}
    if reusable_candidate:
        leaves = candidate_leaves(scope)
        if leaves and {leaf.name for leaf in leaves} != {"worker", "sdk"}:
            raise ValueError("restore candidate source leaves are incomplete")
        info["leaves"] = {leaf.name: _identity(leaf) for leaf in leaves}
    elif any(child.is_dir() or child.is_symlink() for child in scope.iterdir()):
        raise ValueError("restore requires a protected leaf cgroup")
    return info


def _signal_exact(process, event, verify):
    """Send a signal only through a handle pinned to the verified process."""
    fd = os.pidfd_open(process.pid)
    try:
        if Process.read(process.pid) != process or not verify():
            raise ProcessLookupError("original restore process or scope changed")
        signal.pidfd_send_signal(fd, event)
        if event == signal.SIGKILL:
            ready = select.poll()
            ready.register(fd, select.POLLIN)
            _wait(lambda: bool(ready.poll(0)))
    finally:
        os.close(fd)


def _single_worker(process):
    task = Path("/proc") / str(process.pid) / "task"
    return ({entry.name for entry in task.iterdir()} == {str(process.pid)}
            and not (task / str(process.pid) / "children").read_text().strip())


class LinuxRestoreEffects:
    """Use protected source registration and the original candidate lookup."""

    def __init__(self, source_lookup, candidate_lookup):
        self.source_lookup = source_lookup
        self.candidate_lookup = candidate_lookup

    def source_binding(self, target, worker):
        source = self.source_lookup(target)
        if source is None or source.worker != worker:
            raise ValueError("source registration changed")
        return source, _scope(source.scope, source.merged)

    def source_state(self, target, worker, identity):
        source, actual = self.source_binding(target, worker)
        if actual != identity:
            raise ValueError("source scope changed")
        if not worker.current():
            events = dict(line.split() for line in (source.scope / "cgroup.events").read_text().splitlines())
            return "exited" if not _pids(source.scope) and events["populated"] == "0" else None
        if source_matches(source) and _single_worker(worker):
            return _state(worker.pid)
        return None

    def source_signal(self, target, worker, identity, event, allowed):
        _signal_exact(worker, event, lambda: self.source_state(target, worker, identity) in allowed)

    def candidate_state(self, plan, receipt):
        candidate = self.candidate_lookup(plan)
        if candidate is None:
            return None
        worker = _process(receipt["process"])
        keeper = _process(receipt["keeper"])
        whole = plan.scope == WHOLE_ROOT_SCOPE
        reusable = whole and plan.target.kind == "branch"
        info = _scope(candidate.scope, candidate.merged, reusable_candidate=reusable)
        pids = candidate_members(candidate.scope)
        workspace = "/" if whole else "/work"
        matches = _whole_root_matches if whole else _workspace_matches
        if (candidate.workspace != workspace or (whole and receipt.get("workspace") != workspace)
                or receipt["scope"] != info["cgroup"] or candidate.init != keeper
                or worker.pid_namespace != keeper.pid_namespace
                or keeper.pid not in _pids(candidate.scope)
                or not {keeper.pid, worker.pid} <= pids or not _single_worker(worker)
                or info.get("leaves") and _pids(candidate.scope / "worker") != {worker.pid}
                or not matches(keeper, candidate.merged)
                or not matches(worker, candidate.merged)
                or pids != candidate_members(candidate.scope)
                or info != _scope(candidate.scope, candidate.merged, reusable_candidate=reusable)):
            return None
        return _state(worker.pid)

    def candidate_signal(self, plan, receipt):
        _signal_exact(_process(receipt["process"]), signal.SIGCONT,
                      lambda: self.candidate_state(plan, receipt) == "T")


class RestoreGuest:
    """Compose with the original CheckpointGuest and its serialized owner lock.

    Only the authenticated host chooses a side. This journal binds that choice
    before signaling one of the two exactly registered executions.
    """

    def __init__(self, owner, source_lookup, candidate_lookup, *, ingress=None, freeze_evidence=False):
        self.owner = owner
        self.effects = LinuxRestoreEffects(source_lookup, candidate_lookup)
        self.ingress = ingress
        self.product = None
        self.product_required = False
        self.freeze_observations = deque(maxlen=64) if freeze_evidence else None
        self.directory = owner.state / "restore"
        private_directory(self.directory)
        sync_directory(owner.state)

    @property
    def lock(self):
        return self.owner.lock

    def __getattr__(self, name):
        return getattr(self.owner, name)

    def has_pending_effects(self):
        for path in self.directory.glob("*.json"):
            row = json.loads(path.read_bytes())
            if (row["phase"] not in {"source_continuing", "source_exited"}
                    or row.get("registered_retirement") and not row.get("registered_retired")):
                return True
        return False

    def export_materials(self, plan, *args, **kwargs):
        return self.owner.export_materials(plan, *args, **kwargs)

    def import_materials(self, plan, *args):
        resources = self.product[0] if self.product is not None else None
        with self.owner.requests:
            row = self._load(plan)
            if row is not None:
                self._require_frozen(row)
            if resources is not None:
                resources.release_hold_for_import(plan)
        try:
            return self.owner.import_materials(plan, *args)
        except BaseException:
            if resources is not None:
                with self.owner.requests:
                    resources.restore_hold_if_needed(plan)
            raise

    def dispatch(self, request, *, prepare_failure=None):
        from .checkpoint_restore_resources import OPERATIONS as RESOURCE_OPERATIONS
        from .checkpoint_restore_routes import BIND_SOURCE, OBSERVE as OBSERVE_ROUTE

        with self.owner.requests:
            if self.owner.lock is None:
                raise OSError("restore owner is closed")
            if type(request) is not dict or type(request.get("operation")) is not str:
                raise ValueError("invalid restore request")
            action = request["operation"]
            if action in RESOURCE_OPERATIONS | {OBSERVE_ROUTE, BIND_SOURCE}:
                if self.product is None:
                    raise ValueError("protected Restore resources are unavailable")
                resources, routes, credentials = self.product
                if action == BIND_SOURCE:
                    return credentials.bind(request)
                return (resources if action in RESOURCE_OPERATIONS else routes).dispatch(request)
            if action == _OBSERVE_FREEZE_STAGE:
                return self._observe_freeze_stage(request)
            if self.ingress is not None and action in {REGISTER, OBSERVE}:
                return self.ingress.dispatch(self.owner, request)
            if self.ingress is not None and action == "checkpoint_capture":
                plan = Plan.parse(request.get("plan"))
                self.owner._check_plan(plan)
                self.ingress.source_for(plan.target)
            if action == "checkpoint_bind_runtime" and self.has_pending_effects():
                raise ValueError("restore source has pending effects")
            if action in _OPERATIONS:
                if self.product_required and self.product is None:
                    raise ValueError("protected Restore resources are unavailable")
                return self._dispatch(action, request)
            if action in {"checkpoint_prepare", "checkpoint_discard", "checkpoint_observe", _OBSERVE_DISCARD}:
                if (request.keys() != {"operation", "version", "plan"}
                        or type(request["version"]) is not int or request["version"] != VERSION):
                    raise ValueError("invalid candidate request")
                plan = Plan.parse(request["plan"])
                self.owner._check_plan(plan)
                row = self._load(plan)
                if action == _OBSERVE_DISCARD:
                    if plan.kind != "prepare":
                        raise ValueError("discard observation requires the original candidate")
                    candidate = self.owner._row(self.owner.state / (plan.operation_id + ".json"), plan)
                    status = "unknown"
                    if (row is not None and row["phase"] in {
                            "discarding_candidate", "continuing", "source_continuing"}
                            and candidate is not None and candidate["phase"] == "discarded"):
                        sync_directory(self.owner.state)
                        status = "discarded"
                    return {"version": VERSION, "plan": plan.wire(), "status": status}
                if row is not None:
                    phase = row["phase"]
                    if action == "checkpoint_prepare":
                        self._require_frozen(row)
                        return self.owner._apply(action, plan, prepare_failure,
                                                 remember_prepare_refusal=True)
                    if action == "checkpoint_discard":
                        if phase == "source_frozen":
                            self._require_frozen(row)
                            row["phase"] = "discarding_candidate"
                            self._store(plan, row)
                        elif phase != "discarding_candidate":
                            raise ValueError("restore candidate is fenced against discard")
                        sync_directory(self.directory)
            return self.owner.dispatch(request, prepare_failure=prepare_failure)

    def _require_frozen(self, row):
        if (row["phase"] != "source_frozen" or self.effects.source_state(
                Target.parse(row["source"]), _process(row["process"]), row["scope"]) != "T"):
            raise ValueError("original source is not frozen")
        if self.ingress is not None and not self.ingress.fenced(Plan.parse(row["plan"]), Target.parse(row["source"])):
            raise ValueError("original source ingress is not fenced")

    def _load(self, plan):
        return self.owner._row(self.directory / (plan.operation_id + ".json"), plan)

    def _store(self, plan, row):
        self.owner._write(self.directory / (plan.operation_id + ".json"), row)
        sync_directory(self.directory)

    def _dispatch(self, action, request):
        fields = {"operation", "version", "plan", "source"}
        probing = action in {_PROBE_SOURCE, _PROBE_RETIREMENT}
        if not probing:
            fields.add("process")
        registered = action in {_PROBE_RETIREMENT, _RETIRE_REGISTERED, _OBSERVE_RETIRED}
        if registered and (self.product is None or self.ingress is None):
            raise ValueError("protected source retirement is unavailable")
        action = {_RETIRE_REGISTERED: _EXIT, _OBSERVE_RETIRED: _OBSERVE}.get(action, action)
        if action == _ACTIVATE:
            fields.add("prepared")
            if self.product is not None:
                fields.add("route")
        if request.keys() != fields or type(request["version"]) is not int or request["version"] != VERSION:
            raise ValueError("invalid restore request")
        plan = Plan.parse(request["plan"])
        self.owner._check_plan(plan)
        target = Target.parse(request["source"])
        if (plan.kind != "prepare" or target.session_id != plan.target.session_id
                or target.kind != plan.target.kind or target.target_id != plan.target.target_id
                or target.generation >= plan.target.generation):
            raise ValueError("restore source and candidate differ in logical target")
        if probing:
            return self._probe(plan, target, action == _PROBE_RETIREMENT)
        process = _process(request["process"])
        original = {"plan": plan.wire(), "source": asdict(target), "process": asdict(process)}
        reply = {"version": VERSION, **original}
        freeze_once = action == _FREEZE_ONCE or (action == _FREEZE and self.product is not None)
        if not freeze_once or self.freeze_observations is None:
            return self._dispatch_effect(action, request, plan, target, process, original, reply,
                                         registered, freeze_once=freeze_once)
        stages = ["fence-prerequisite"]
        result = "interrupted"
        try:
            response = self._dispatch_effect(action, request, plan, target, process, original, reply,
                                             registered, freeze_once=True, note=stages.append)
            result = "confirmed" if response["status"] == "source_frozen" else "unconfirmed"
            return response
        except (ValueError, RecursionError):
            result = "rejected"
            raise
        finally:
            self._log_freeze_stage(plan, stages[-1], result)

    def _observe_freeze_stage(self, request):
        if (self.freeze_observations is None or self.product is None or self.ingress is None
                or request.keys() != {"operation", "version", "plan"}
                or type(request["version"]) is not int or request["version"] != VERSION):
            raise ValueError("invalid Restore freeze diagnostic request")
        plan = Plan.parse(request["plan"])
        self.owner._check_plan(plan)
        if plan.kind != "prepare":
            raise ValueError("Restore freeze diagnostic requires the original candidate plan")
        for original, stage, result in reversed(self.freeze_observations):
            if original == plan:
                return {"version": VERSION, "diagnostic": {
                    "operation_sha256": self._freeze_operation_digest(plan),
                    "stage": stage, "result": result,
                }}
        return {"version": VERSION, "diagnostic": None}

    @staticmethod
    def _freeze_operation_digest(plan):
        return hashlib.sha256(plan.operation_id.encode("ascii")).hexdigest()

    def _log_freeze_stage(self, plan, stage, result):
        observation = (plan, stage, result)
        repeat = observation in self.freeze_observations
        if repeat:
            self.freeze_observations.remove(observation)
        self.freeze_observations.append(observation)
        if repeat:
            return
        try:
            LOGGER.warning("restore_freeze operation_sha256=%s stage=%s result=%s",
                           self._freeze_operation_digest(plan), stage, result)
        except OSError:
            return  # Diagnostics do not participate in the control reply.

    def _dispatch_effect(self, action, request, plan, target, process, original, reply,
                         registered, *, freeze_once, note=None):
        row = self._load(plan)
        if freeze_once:
            if row is not None and row["phase"] != "fencing_sdk":
                action = _OBSERVE
            else:
                candidate = self.owner._row(self.owner.state / (plan.operation_id + ".json"), plan)
                if candidate is not None:
                    return dict(reply, status="unknown")
                action = _FREEZE
        if row is not None and any(row[k] != v for k, v in original.items()):
            raise ValueError("restore operation already binds another source")
        try:
            route = request.get("route")
            if action == _ACTIVATE and self.product is not None:
                self.product[1].require_assignment(route, target)
                if row is not None and "route" in row and row["route"] != route:
                    raise ValueError("original Restore route assignment changed")
            if row is None:
                if action != _FREEZE:
                    return dict(reply, status="unknown")
                row = self._begin(plan, target, process, original,
                                  fence_first=freeze_once and self.ingress is not None)
            elif action != _OBSERVE and not (freeze_once and row["phase"] == "fencing_sdk"):
                row = self._advance(plan, target, process, row, action, request.get("prepared"), route)
            if row["phase"] == "fencing_sdk":
                if (not freeze_once or action != _FREEZE or self.ingress is None
                        or self.effects.source_state(target, process, row["scope"]) not in _RUNNING):
                    return dict(reply, status="unknown")
                self._require_original_source(plan, target, original, row["scope"])
                if note is None:
                    self.ingress.fence(plan, target)
                else:
                    self.ingress.fence(plan, target, observe_stage=note)
                    note("worker-intent-write")
                # Only the SDK fence can be resumed across this boundary.
                # Once this worker intent is durable, the same key observes.
                row["phase"] = "freezing"
                self._store(plan, row)
            elif self.ingress is not None and row["phase"] == "freezing" and action == _FREEZE:
                self.ingress.fence(plan, target)
            if registered and action == _EXIT and not row.get("registered_retirement"):
                row["registered_retirement"] = True
                self._store(plan, row)
            if note is not None:
                note("worker-fence-check")
            if self.ingress is not None and row["phase"] not in {"source_continuing", "source_exited"}:
                exited = (registered and row["phase"] == "exiting"
                          and self._retirement_worker_state(plan, target, process, row) == "exited")
                if not exited and not self.ingress.fenced(plan, target):
                    return dict(reply, status="unknown")
            if note is not None:
                note("worker-confirmation")
            status = self._observe(plan, target, process, row, action != _OBSERVE)
            if self.ingress is not None and status == "source_continuing":
                if action == _CONTINUE:
                    self.ingress.release_if_held(plan, target)
                if self.ingress.held(target):
                    return dict(reply, status="unknown")
            if status == "unknown":
                return dict(reply, status=status)
            if status == "source_exited" and registered:
                if not row.get("registered_retirement"):
                    return dict(reply, status="unknown")
                if action == _EXIT:
                    self.ingress.retire_fenced_sdk(plan, target)
                if not self.ingress.retired_fenced_sdk(plan, target):
                    return dict(reply, status="unknown")
                if self.product[1].reuses_source(plan):
                    if not self.ingress.retire_selected(plan, target, self.backend, apply=action == _EXIT):
                        return dict(reply, status="unknown")
            if self.product is not None and status in {"source_continuing", "source_exited"}:
                resources = self.product[0]
                if action in {_CONTINUE, _EXIT}:
                    resources.release(plan)
                if not resources.released(plan):
                    return dict(reply, status="unknown")
            if status == "source_exited" and registered and not row.get("registered_retired"):
                if self.product[1].reuses_source(plan):
                    self.ingress.promote_selected(plan)
                row["registered_retired"] = True
                self._store(plan, row)
            return dict(reply, status=status, receipt=self._receipt(row))
        except OSError:
            return dict(reply, status="unknown")

    def _probe(self, plan, target, retirement):
        reply = {"version": VERSION, "plan": plan.wire(), "source": asdict(target)}
        try:
            row = self._load(plan)
            if row is not None:
                if row["source"] != asdict(target):
                    raise ValueError("restore operation already binds another source")
                worker = _process(row["process"])
                scope = row["scope"]
            else:
                source = self.effects.source_lookup(target)
                if source is None:
                    return dict(reply, status="unknown")
                worker = source.worker
                _, scope = self.effects.source_binding(target, worker)
            state = (self._retirement_worker_state(plan, target, worker, row)
                     if retirement and row is not None else self.effects.source_state(target, worker, scope))
            if retirement:
                if (row is not None and row["phase"] in {"candidate_active", "exiting", "source_exited"}
                        and state in {"T", "exited"}
                        and self.effects.candidate_state(plan, row["prepared"]) in _RUNNING):
                    return dict(reply, status="retirement_observed", process=asdict(worker),
                                prepared=row["prepared"])
            elif state in _RUNNING or state == "T":
                return dict(reply, status="source_observed", process=asdict(worker), scope=scope)
        except OSError:
            pass
        return dict(reply, status="unknown")

    def _begin(self, plan, target, worker, original, *, fence_first):
        rows = list(self.directory.glob("*.json"))
        if len(rows) >= self.owner.max_plans:
            raise ValueError("restore history full")
        for path in rows:
            other = json.loads(path.read_bytes())
            if (other["source"] == original["source"]
                    and other["phase"] not in {"source_continuing", "source_exited"}):
                raise ValueError("original source is already held for restore")
        _, identity = self.effects.source_binding(target, worker)
        self._require_original_source(plan, target, original, identity)
        if self.effects.source_state(target, worker, identity) not in _RUNNING:
            raise ValueError("source cannot be reversibly frozen")
        row = dict(original, phase="fencing_sdk" if fence_first else "freezing", scope=identity)
        self._store(plan, row)
        return row

    def _require_original_source(self, plan, target, original, identity):
        if self.product is not None:
            self.product[0].require_source(plan, original, identity)
            self.product[2].lookup(target)

    def _advance(self, plan, target, process, row, action, prepared, route):
        phase = row["phase"]
        if action == _CONTINUE and phase == "discarding_candidate":
            original = self.owner._row(self.owner.state / (plan.operation_id + ".json"), plan)
            if original is None or original["phase"] != "discarded":
                raise ValueError("candidate discard is not confirmed")
            row["phase"] = "continuing"
        elif action == _ACTIVATE and phase == "source_frozen":
            original = self.owner._row(self.owner.state / (plan.operation_id + ".json"), plan)
            if (original is None or original["phase"] != "started" or not isinstance(prepared, dict)
                    or self.effects.source_state(target, process, row["scope"]) != "T"
                    or self.owner.backend.observe(plan) != prepared
                    or self.effects.candidate_state(plan, prepared) != "T"):
                raise ValueError("original candidate is not privately prepared")
            row.update(phase="activating", prepared=prepared)
            if route is not None:
                row["route"] = route
        elif action == _EXIT and phase == "candidate_active":
            if (self.effects.candidate_state(plan, row["prepared"]) not in _RUNNING
                    or (self.product is not None and not self.product[1].selected_ready(
                        plan, row["prepared"], target))):
                raise ValueError("original replacement is unavailable")
            row["phase"] = "exiting"
        elif not (
            (action == _FREEZE and phase in {"freezing", "source_frozen"})
            or (action == _CONTINUE and phase in {"continuing", "source_continuing"})
            or (action == _ACTIVATE and phase in {"activating", "candidate_active"}
                and row["prepared"] == prepared)
            or (action == _EXIT and phase in {"exiting", "source_exited"})
        ):
            raise ValueError("restore action contradicts original durable position")
        else:
            return row
        self._store(plan, row)
        return row

    @staticmethod
    def _receipt(row):
        proof = {"source_scope": row["scope"]}
        if "prepared" in row:
            proof["candidate"] = row["prepared"]["process"]
            proof["prepared"] = row["prepared"]
        return proof

    def _retirement_worker_state(self, plan, target, worker, row):
        try:
            return self.effects.source_state(target, worker, row["scope"])
        except (FileNotFoundError, ValueError):
            if (row.get("registered_retirement") and row["phase"] in {"exiting", "source_exited"}
                    and self.ingress.retired_worker(plan, target, worker, row["scope"])):
                return "exited"
            return None

    def _observe(self, plan, target, process, row, apply):
        phase = row["phase"]
        if phase in {"activating", "candidate_active"}:
            if self.effects.source_state(target, process, row["scope"]) != "T":
                return "unknown"
            def state():
                current = self.effects.candidate_state(plan, row["prepared"])
                if (self.product is not None and current in _RUNNING
                        and not self.product[1].selected_ready(plan, row["prepared"], target)):
                    return "unknown"
                return current
            done, initial = _RUNNING, {"T"}
            if self.product is None:
                dispatch = lambda: self.effects.candidate_signal(plan, row["prepared"])
            else:
                dispatch = lambda: self.product[1].install_selected(
                    plan, row["prepared"], row["route"]["port"], row["route"]["access_token"])
        else:
            state = lambda: self._retirement_worker_state(plan, target, process, row)
            done, initial, event = {
                "freezing": ({"T"}, _RUNNING, signal.SIGSTOP),
                "source_frozen": ({"T"}, set(), None),
                "discarding_candidate": ({"T"}, set(), None),
                "continuing": (_RUNNING, {"T"}, signal.SIGCONT),
                "source_continuing": (_RUNNING, set(), None),
                "exiting": ({"exited"}, {"T"}, signal.SIGKILL),
                "source_exited": ({"exited"}, set(), None),
            }[phase]
            dispatch = lambda: self.effects.source_signal(target, process, row["scope"], event, initial)
        current = state()
        if current not in done and apply and phase in _FINISHED and current in initial:
            sync_directory(self.directory)
            dispatch()
            _wait(lambda: state() in done)
            current = state()
        if current not in done:
            return "unknown"
        if phase in _FINISHED:
            row["phase"] = _FINISHED[phase]
            self._store(plan, row)
        else:
            sync_directory(self.directory)
        return "source_frozen" if row["phase"] == "discarding_candidate" else row["phase"]
