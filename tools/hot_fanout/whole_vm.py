"""Freeze and reconcile the original historical branch roster on protected port 770."""

import hashlib
import http.client
import json
import stat

from .checkpoint import Plan, SHA256, Target, VERSION, _binding, _generation, _runtime
from .checkpoint_fork import HistoricalForkGuest, _port_rows
from .checkpoint_restore import _process
from .checkpoint_restore_resources import digest, original_pair
from .control import identifier

_FREEZE = "checkpoint_freeze_whole_vm_branches"
_OBSERVE = "checkpoint_observe_whole_vm_branches"
_INSTALL = "checkpoint_restore_whole_vm_branch"
_READ_INSTALL = "checkpoint_observe_restored_whole_vm_branch"
_CLEAN = "checkpoint_reconfirm_restored_whole_vm_branch"
_READ_CLEAN = "checkpoint_observe_reconfirmed_whole_vm_branch"


def _sha(value):
    return type(value) is str and SHA256.fullmatch(value) is not None


def _member(value):
    fields = {"selector", "target"}
    if type(value) is not dict or value.keys() not in (fields, fields | {"restored"}):
        raise ValueError("invalid frozen branch member")
    selector, target = value["selector"], value["target"]
    if (type(selector) is not dict or selector.keys() != {"batch", "operation", "branch"}
            or type(target) is not dict or target.keys() != {"sandbox", "port"}
            or selector["branch"] != target["sandbox"]
            or type(target["port"]) is not int or not 31000 <= target["port"] < 31100):
        raise ValueError("invalid frozen branch selector")
    batch, operation = selector["batch"], selector["operation"]
    if (type(batch) is not dict or batch.keys() != {"parent", "incarnation", "checkpoint", "batch"}
            or type(operation) is not dict or operation.keys() != {"deployment", "owner", "window", "sequence"}):
        raise ValueError("invalid frozen branch ownership")
    branch = identifier(target["sandbox"])
    identifier(batch["batch"])
    if "restored" not in value:
        return branch, target["port"]
    restored = value["restored"]
    if type(restored) is not dict or restored.keys() != {"operation", "execution", "port", "listener"}:
        raise ValueError("invalid frozen Restore route")
    key, execution, port, listener = (restored[name] for name in ("operation", "execution", "port", "listener"))
    if (type(key) is not dict or key.keys() != operation.keys() or key == operation
            or any(key[name] != operation[name] for name in ("deployment", "owner"))
            or type(execution) is not dict or execution.keys() != {"target", "session", "incarnation", "generation"}
            or execution["target"] != {"kind": "branch", "branch": branch}
            or execution["session"] != batch["parent"]
            or _generation(execution["incarnation"]) != batch["incarnation"]
            or _generation(execution["generation"]) <= 1
            or type(port) is not int or not 31000 <= port < 31100 or port == target["port"]
            or type(listener) is not list or len(listener) != 32
            or any(type(byte) is not int or not 0 <= byte <= 255 for byte in listener)
            or not any(listener)):
        raise ValueError("frozen Restore route does not identify the selected branch")
    _generation(key["window"])
    _generation(key["sequence"])
    return branch, port


def _installed_wire(restore, proof):
    # Match the field order of the Rust MemberReply serialization. Incoming
    # 770 JSON object order is independent of that typed host serialization.
    def fields(value, order):
        return {key: value[key] for key in order.split()}

    work = fields(restore, "binding roster_sha256 decision_sha256 member credential_sha256")
    binding = fields(work["binding"], "operation_id work_sha256 manifest_sha256 previous runtime")
    for name in ("previous", "runtime"):
        binding[name] = fields(binding[name], "runtime_id generation")
    work["binding"] = binding
    member = fields(work["member"], "selector target")
    selector = fields(member["selector"], "batch operation branch")
    selector["batch"] = fields(selector["batch"], "parent incarnation checkpoint batch")
    selector["operation"] = fields(selector["operation"], "deployment owner window sequence")
    member["selector"] = selector
    member["target"] = fields(member["target"], "sandbox port")
    if "restored" in work["member"]:
        route = fields(work["member"]["restored"], "operation execution port listener")
        route["operation"] = fields(route["operation"], "deployment owner window sequence")
        execution = fields(route["execution"], "target session incarnation generation")
        execution["target"] = fields(execution["target"], "kind branch")
        route["execution"] = execution
        member["restored"] = route
    work["member"] = member
    if "target_incarnation" in restore:
        work["target_incarnation"] = restore["target_incarnation"]
    retained = fields(proof, "kind keeper_pid keeper_start_ticks worker_pid worker_start_ticks "
                      "pid_namespace cgroup_device cgroup_inode mount_id listener_port listener_pid "
                      "listener_start_ticks listener_pid_namespace listener_cgroup_inode")
    value = {"version": VERSION, "status": "installed", "restore": work, "proof": retained}
    return json.dumps(value, separators=(",", ":"), ensure_ascii=False).encode()


def _installed_digest(restore, proof):
    return hashlib.sha256(_installed_wire(restore, proof)).hexdigest()


def _successor(restore, proof, incarnation):
    old = restore["member"]["restored"]
    listener = hashlib.sha256(b"whole-machine-selected-listener-v1\0" + _installed_wire(restore, proof))
    return dict(old, execution=dict(old["execution"], incarnation=incarnation),
                listener=list(listener.digest()))


class WholeVmGuest:
    def __init__(self, checkpoint, fanout):
        self.checkpoint = checkpoint
        self.historical = checkpoint if isinstance(checkpoint, HistoricalForkGuest) else None
        self.owner = getattr(checkpoint.owner, "owner", checkpoint.owner) if self.historical is not None else checkpoint.owner
        self.fanout = fanout
        self.path = self.owner.state / "whole-vm-freeze"

    def _saved(self):
        if not self.path.exists():
            return None
        row = json.loads(self.path.read_bytes())
        if "freeze" not in row and row.get("members") == []:
            return {"freeze": row, "members": {}, "installed": {}, "decision": None}
        return row

    def blocks_fanout(self):
        with self.owner.requests:
            row = self._saved()
            if row is None:
                return False
            if not row["members"]:
                return self.owner.runtime == self._runtime(row["freeze"])
            return (len(row["installed"]) != len(row["members"])
                    or any(item["proof"] is None for item in row["installed"].values())
                    or any(item["proof"] is None for item in row.get("cleanup", {}).values()))

    def branch_control(self, message):
        if self.historical is None:
            return None
        return self.historical.branch_control(message, selected=self._control_selected)

    def _control_selected(self, row, *, release):
        current = row["whole_vm_selected"]
        record = current["record"]
        port = current["route"]["port"]
        if record["phase"] == "released":
            return port if release else None
        if record.get("installed_runtime") != list(self.owner.runtime) or self.blocks_fanout():
            return None
        try:
            plan = Plan.parse(record["plan"])
            listeners = self.historical.owner.product[1].listeners
            if release:
                saved = {"plan": row["plan"], "member": {"restored": current["route"]},
                         "selected": record, "retired": current["retired"]}
                return port if self._retire_member(saved, plan, record, listeners) else None
            if record["phase"] == "ready" and listeners.ready(
                    plan, record["prepared"], port, record["token"], record["binding"]):
                return port
        except (KeyError, OSError, ValueError, http.client.HTTPException):
            pass
        return None

    def import_materials(self, *args, **kwargs):
        if self.blocks_fanout():
            raise ValueError("workspace is held for a whole-VM freeze")
        return self.checkpoint.import_materials(*args, **kwargs)

    def export_materials(self, *args, **kwargs):
        if self.blocks_fanout():
            raise ValueError("workspace is held for a whole-VM freeze")
        return self.checkpoint.export_materials(*args, **kwargs)

    def dispatch(self, request):
        action = request.get("operation")
        if action in (_FREEZE, _OBSERVE, _INSTALL, _READ_INSTALL, _CLEAN, _READ_CLEAN, "checkpoint_bind_runtime"):
            with self.owner.requests:
                if action in (_FREEZE, _OBSERVE):
                    return self._freeze(action, request)
                if action in (_INSTALL, _READ_INSTALL):
                    return self._install(action, request)
                if action in (_CLEAN, _READ_CLEAN):
                    return self._cleanup(action, request)
                row = self._saved()
                if row is not None and self.owner.runtime == self._runtime(row["freeze"]):
                    if _binding(request.get("binding"))[0] != self._runtime(row["freeze"]):
                        raise ValueError("whole-VM restore uses a different frozen runtime")
                    fault = self._verify_frozen(row, apply=False)
                    if fault is not None:
                        return self._fault("binding", fault)
                    return self.owner.dispatch(request, frozen_roster=self._settled(row))
                if row is not None and request.get("binding") not in self.owner.bindings:
                    return self._fault("binding", "no-fresh-frozen-roster")
                return self.checkpoint.dispatch(request)
        if action in {"checkpoint_restore_whole_vm_branches", "checkpoint_observe_restored_whole_vm_branches"}:
            return self._fault("protocol", "requires-per-member-request")
        if self.blocks_fanout() and action not in {
            "checkpoint_probe", "checkpoint_observe_runtime_binding", "checkpoint_capture_diagnostic",
        }:
            return self._fault("frozen-roster", "managed-ingress-fenced")
        return self.checkpoint.dispatch(request)

    @staticmethod
    def _runtime(freeze):
        return _runtime({"runtime_id": freeze["source_runtime_id"], "generation": freeze["source_generation"]})

    @staticmethod
    def _fault(stage, reason, *, branch=None, error=None):
        fault = {"stage": stage, "code": reason}
        if branch is not None:
            fault["branch"] = branch
        if error is not None:
            fault.update(error=type(error).__name__, errno=getattr(error, "errno", None))
        return {"version": VERSION, "status": "unknown", "fault": fault}

    def _historical_rows(self):
        if self.historical is None:
            return {}
        live = {}
        for path in self.historical.directory.glob("*.json"):
            row = json.loads(path.read_bytes())
            if row["phase"] != "released":
                plan = Plan.parse(row["plan"])
                if plan.candidate_id in live:
                    raise ValueError("duplicate original historical branch")
                live[plan.candidate_id] = row
        return live

    def _selected_restore_source(self, member, original):
        """Read the already published replacement from the existing Restore journals."""
        route = member["restored"]
        inherited = original.get("whole_vm_selected")
        if inherited is not None and inherited["route"] == route:
            if inherited["record"]["installed_runtime"] != list(self.owner.runtime):
                raise ValueError("selected member was installed in another runtime")
            record = inherited["record"]
            plan = Plan.parse(record["plan"])
            if self.historical.whole_vm_registrations:
                self.historical.registry.require_whole_vm_source(
                    plan, record["prepared"], record["binding"], route["port"])
            return plan, record, self.historical.owner.product[1].listeners, inherited["retired"]
        execution = route["execution"]
        target = Target(execution["session"], "branch", member["target"]["sandbox"], execution["generation"])
        registry = self.historical.registry
        restore = self.historical.owner
        if registry is None or getattr(restore, "product", None) is None:
            raise ValueError("original Restore registry unavailable")
        selected = registry._selected(target)
        if selected is None or selected["phase"] != "available" or selected["port"] != route["port"]:
            raise ValueError("selected branch has no settled current registration")
        plan = Plan.parse(selected["plan"])
        if plan.target != target or (plan.runtime_id, plan.generation) != self.owner.runtime:
            raise ValueError("selected branch plan belongs to another runtime")
        restored = restore._load(plan)
        if (restored is None or restored["phase"] != "source_exited"
                or not restored.get("registered_retired")):
            raise ValueError("selected branch source retirement is unconfirmed")
        source = Target.parse(restored["source"])
        original_pair(plan, source)
        predecessor = registry._selected(source)
        if (predecessor is None or predecessor["phase"] != "retired"
                or predecessor.get("retirement") != plan.wire()):
            raise ValueError("selected branch did not retire its exact predecessor")
        historical = Plan.parse(original["plan"])
        if (historical.target.kind != "branch" or historical.target.target_id != target.target_id
                or historical.target.session_id != target.session_id
                or historical.target.generation > source.generation):
            raise ValueError("selected branch does not replace the original Fork member")
        routes = restore.product[1]
        active = self.owner._row(routes._path(plan), plan)
        if (active is None or active["phase"] != "ready" or active["port"] != route["port"]
                or any(active[key] != restored[key] for key in ("source", "process", "scope", "prepared"))):
            raise ValueError("selected branch listener was not committed")
        facts = {key: active[key] for key in ("plan", "source", "process", "scope", "prepared", "binding", "port")}
        if digest(facts) != route["listener"]:
            raise ValueError("selected branch listener does not match the published Restore")
        if (selected["worker"], selected["keeper"], selected["sdk"]) != (
                active["prepared"]["process"], active["prepared"]["keeper"], active["binding"]["envd"]):
            raise ValueError("selected workspace and Restore listener identify different processes")
        record = dict(active, original={"port": active["port"]})
        retired = Plan.parse(predecessor["plan"])
        if retired.target != source or (source == historical.target and retired != historical):
            raise ValueError("selected branch retired a different historical plan")
        return plan, record, routes.listeners, [retired.operation_id]

    def _effect_member(self, saved):
        logical, original = self._historical_row(saved)
        if "selected" not in saved:
            if self.historical.whole_vm_registrations and original["phase"] == "ready":
                self.historical.registry.require_whole_vm_source(
                    logical, original["prepared"], original["binding"], original["original"]["port"])
            return logical, original, self.historical.listeners
        current = original.get("whole_vm_selected")
        record = saved["selected"] if current is None else current["record"]
        if record["plan"] != saved["selected"]["plan"]:
            raise ValueError("selected member plan changed")
        return Plan.parse(record["plan"]), record, self.historical.owner.product[1].listeners

    def _save_selected(self, saved, record, route=None):
        logical, original = self._historical_row(saved)
        current = original.get("whole_vm_selected")
        if route is None:
            route = saved["member"]["restored"] if current is None else current["route"]
        original["whole_vm_selected"] = {"route": route, "record": record, "retired": saved["retired"]}
        if record["phase"] == "released":
            original["phase"] = "released"
            original.pop("token", None)
        self.historical._store(self.historical._path(logical), original)

    def _retire_member(self, saved, plan, record, listeners):
        if "selected" not in saved:
            return self.historical.retire_frozen(plan).get("status") == "discarded"
        if record["phase"] == "released":
            return True
        pending = dict(record, phase="closing")
        pending.pop("token", None)
        self._save_selected(saved, pending)
        operation = self.owner.state / (plan.operation_id + ".json")
        self.owner._write(operation, {"phase": "discarding", "plan": plan.wire()})
        if self.owner.backend.discard(plan) is not True or not listeners.clean(plan):
            return False
        self.historical.registry.close_whole_vm_source(plan, record["binding"]["envd"])
        self.historical.owner.product[1].retire_whole_vm_route(plan, record)
        self.owner._write(operation, {"phase": "discarded", "plan": plan.wire()})
        self._save_selected(saved, dict(pending, phase="released"))
        return True

    def _historical_row(self, original):
        plan = Plan.parse(original["plan"])
        row = self.historical.owner._row(self.historical._path(plan), plan)
        if row is None:
            raise OSError("frozen historical branch row disappeared")
        return plan, row

    def _legacy_empty(self):
        for path in self.fanout.state.glob("*.json"):
            if json.loads(path.read_bytes()).get("phase") not in {"released", "failed_clean"}:
                return False
        # In a kernel cgroup v2 directory, regular entries are controller
        # files. Child cgroups are directories. Any unexpected entry or
        # legacy work directory still makes the roster unknown.
        cgroups = self.fanout.backend.cgroups
        if any(not stat.S_ISREG(path.lstat().st_mode) for path in cgroups.iterdir()):
            return False
        if any(self.fanout.backend.data.iterdir()):
            return False
        with (cgroups / "cgroup.procs").open("rb") as members:
            return not members.read(1)

    def _settled(self, row):
        settled = {value["plan"]["operation_id"] for value in row["members"].values()}
        for value in row["members"].values():
            if "selected" in value:
                settled.add(value["selected"]["plan"]["operation_id"])
                settled.update(value["retired"])
        for path in self.owner.state.glob("*.json"):
            operation = json.loads(path.read_bytes())
            plan = Plan.parse(operation["plan"])
            if operation["phase"] in {"discarded", "retired_capture", "failed_capture"} or plan.operation_id in settled:
                settled.add(plan.operation_id)
            elif plan.kind == "capture" and operation["phase"] == "started" and self.owner.backend.observe(plan):
                settled.add(plan.operation_id)
            else:
                raise ValueError("workspace has pending capture or candidate work")
        return settled

    def _verify_frozen(self, row, apply):
        if not self._legacy_empty():
            return "legacy-roster-not-attributed"
        if self.checkpoint.has_pending_effects():
            return "workspace-has-pending-effects"
        try:
            self._settled(row)
        except (OSError, ValueError):
            return "workspace-has-pending-effects"
        if set(self._historical_rows()) != row["members"].keys():
            return "physical-roster-changed"
        for branch, saved in row["members"].items():
            try:
                plan, current, listeners = self._effect_member(saved)
                if current["phase"] != "ready":
                    return f"branch-{branch}-not-ready"
                listeners.freeze(plan, current, saved["proof"], apply=apply)
            except (KeyError, OSError, ValueError):
                return f"branch-{branch}-ingress-unconfirmed"
        return None

    def _freeze(self, action, request):
        if (self.owner.lock is None or request.keys() != {"operation", "version", "freeze"}
                or type(request["version"]) is not int or request["version"] != VERSION):
            raise ValueError("invalid whole-VM branch freeze request")
        freeze = request["freeze"]
        if (type(freeze) is not dict or freeze.keys() != {
                "source_runtime_id", "source_generation", "capture", "source_work_sha256",
                "full_work_sha256", "roster_sha256", "members"}
                or type(freeze["capture"]) is not dict or not freeze["capture"]
                or type(freeze["members"]) is not list or len(freeze["members"]) > 64
                or not all(_sha(freeze[key]) for key in ("source_work_sha256", "full_work_sha256", "roster_sha256"))):
            raise ValueError("invalid whole-VM branch roster")
        self.owner._check_runtime(self._runtime(freeze))
        identities = [_member(value) for value in freeze["members"]]
        branches = [branch for branch, _ in identities]
        ports = [member["target"]["port"] for member in freeze["members"]]
        ports.extend(port for member, (_, port) in zip(freeze["members"], identities, strict=True)
                     if "restored" in member)
        if branches != sorted(set(branches)) or len(set(ports)) != len(ports):
            raise ValueError("noncanonical frozen branch roster")
        row = self._saved()
        if (row is not None and row["freeze"] != freeze and action == _FREEZE
                and self.owner.runtime != self._runtime(row["freeze"]) and not self.blocks_fanout()):
            row = None
        if row is None:
            if action == _OBSERVE:
                return self._fault("freeze-observe", "original-roster-not-recorded")
            if not self._legacy_empty():
                return self._fault("freeze-intake", "legacy-roster-not-attributed")
            live = self._historical_rows()
            if set(branches) != live.keys():
                return self._fault("freeze-intake", "physical-roster-differs")
            saved = {}
            for value, (branch, port) in zip(freeze["members"], identities, strict=True):
                record = live[branch]
                plan = Plan.parse(record["plan"])
                batch = value["selector"]["batch"]
                if (record["phase"] != "ready" or batch["batch"] != record["original"]["batch_id"]
                        or batch["parent"] != plan.target.session_id
                        or batch["checkpoint"] != plan.checkpoint_id
                        or record["original"]["port"] != value["target"]["port"]):
                    return self._fault("freeze-member", "original-branch-differs", branch=branch)
                saved[branch] = {"member": value, "plan": plan.wire()}
                try:
                    if "restored" in value:
                        effect, selected, listeners, retired = self._selected_restore_source(value, record)
                        saved[branch].update(selected=selected, retired=retired)
                        proof = listeners.evidence(effect, selected, drained=True)
                    else:
                        if "whole_vm_selected" in record:
                            raise ValueError("selected branch cannot use its old Fork listener")
                        _, _, listeners = self._effect_member(saved[branch])
                        proof = listeners.evidence(plan, record, drained=True)
                    if proof["listener_port"] != port:
                        raise ValueError("frozen listener uses the wrong port")
                    saved[branch]["proof"] = proof
                except (KeyError, OSError, ValueError) as error:
                    reason = ("selected-restore-member-not-confirmed" if "restored" in value
                              else "original-ingress-unconfirmed")
                    return self._fault("freeze-member", reason, branch=branch, error=error)
            row = {"freeze": freeze, "members": saved, "installed": {}, "decision": None}
            try:
                self._settled(row)
            except (OSError, ValueError) as error:
                return self._fault("freeze-intake", "workspace-has-pending-effects", error=error)
            if self.checkpoint.has_pending_effects():
                return self._fault("freeze-intake", "workspace-has-pending-effects")
            self.owner._write(self.path, row)
        elif row["freeze"] != freeze:
            raise ValueError("another whole-VM branch roster is already held")
        fault = self._verify_frozen(row, apply=action == _FREEZE)
        if fault is not None:
            return self._fault("freeze-observe", fault)
        return {"version": VERSION, "status": "frozen", "freeze": freeze}

    def _check_install(self, action, request):
        if (self.owner.lock is None or type(request.get("version")) is not int or request["version"] != VERSION
                or request.keys() not in ({"operation", "version", "restore"},
                                          {"operation", "version", "restore", "token"})):
            raise ValueError("invalid frozen branch installation")
        work = request["restore"]
        fields = {"binding", "roster_sha256", "decision_sha256", "member", "credential_sha256"}
        if (type(work) is not dict or work.keys() not in (fields, fields | {"target_incarnation"})
                or not all(_sha(work[key]) for key in ("roster_sha256", "decision_sha256"))):
            raise ValueError("invalid original branch restoration")
        branch, port = _member(work["member"])
        selected = work["member"].get("restored")
        if (("target_incarnation" in work) != (selected is not None)
                or selected is not None
                and _generation(work["target_incarnation"]) <= selected["execution"]["incarnation"]):
            raise ValueError("selected branch installation requires its exact destination incarnation")
        token = request.get("token")
        digest = work["credential_sha256"]
        provided = "token" in request
        if (provided != (action == _INSTALL and digest is not None)
                or digest is not None and not _sha(digest)
                or provided and (not _sha(token) or hashlib.sha256(token.encode()).hexdigest() != digest)):
            raise ValueError("original branch credential does not match")
        return work, branch, port, token

    def _install(self, action, request):
        work, branch, port, token = self._check_install(action, request)
        row = self._saved()
        old, current = _binding(work["binding"])
        self.owner._check_runtime(current)
        if (row is None or old != self._runtime(row["freeze"]) or not self.owner.bindings
                or self.owner.bindings[-1] != work["binding"]
                or row["freeze"]["roster_sha256"] != work["roster_sha256"] or branch not in row["members"]
                or row["members"][branch]["member"] != work["member"]):
            return self._fault("install-intake", "original-binding-not-confirmed", branch=branch)
        if row["decision"] not in (None, work["decision_sha256"]):
            return self._fault("install-intake", "original-decision-differs", branch=branch)
        if branch in row.get("cleanup", {}):
            return self._fault("install-intake", "original-member-revoked", branch=branch)
        original = row["installed"].get(branch)
        saved = row["members"][branch]
        try:
            plan, record, listeners = self._effect_member(saved)
        except (KeyError, OSError, ValueError) as error:
            return self._fault("install-intake", "original-member-unconfirmed", branch=branch, error=error)
        if original is not None and original["restore"] != work:
            return self._fault("install-intake", "original-member-changed", branch=branch)
        if original is None and action == _READ_INSTALL:
            return self._fault("install-observe", "original-effect-not-recorded", branch=branch)
        if original is None:
            row["decision"] = work["decision_sha256"]
            original = {"restore": work, "proof": None}
            row["installed"][branch] = original
            self.owner._write(self.path, row)
            try:
                if token is None:
                    listeners.freeze(plan, record, saved["proof"], apply=False)
                else:
                    binding = listeners.replace(plan, record, token, saved["proof"])
                    updated = dict(record, binding=binding, token=token, installed_runtime=list(current))
                    if "selected" in saved or self.historical.whole_vm_registrations:
                        self.historical.registry.rebind_whole_vm_sdk(plan, record["binding"]["envd"], binding)
                    if "selected" in saved:
                        self._save_selected(saved, updated, saved["member"]["restored"])
                    else:
                        self.historical._store(self.historical._path(plan), updated)
                    record = updated
            except (OSError, ValueError, RuntimeError, http.client.HTTPException) as error:
                reply = self._fault("install-effect", "original-member-unconfirmed", branch=branch, error=error)
                original["fault"] = reply["fault"]
                self.owner._write(self.path, row)
                return reply
        try:
            if work["credential_sha256"] is None:
                if action == _INSTALL and original["proof"] is None:
                    if record["phase"] == "ready":
                        listeners.freeze(plan, record, saved["proof"], apply=False)
                    if not self._retire_member(saved, plan, record, listeners):
                        return self._fault("install-effect", "original-member-unconfirmed", branch=branch)
                    plan, record, listeners = self._effect_member(saved)
                proof = self._discard_proof(plan, record, port, listeners)
            else:
                if (record.get("installed_runtime") != list(current)
                        or record["phase"] != "ready"
                        or hashlib.sha256(record["token"].encode()).hexdigest() != work["credential_sha256"]
                        or not listeners.ready(plan, record["prepared"], port,
                                                               record["token"], record["binding"])):
                    if "fault" in original:
                        return {"version": VERSION, "status": "unknown", "fault": original["fault"]}
                    return self._fault("install-observe", "original-listener-unconfirmed", branch=branch)
                proof = listeners.evidence(plan, record)
        except (OSError, ValueError, RuntimeError, http.client.HTTPException) as error:
            return self._fault("install-observe", "original-effect-unconfirmed", branch=branch, error=error)
        if proof is None or (original["proof"] is not None and original["proof"] != proof):
            return self._fault("install-observe", "original-proof-changed", branch=branch)
        if original["proof"] is None:
            if action == _READ_INSTALL:
                return self._fault("install-observe", "original-proof-not-recorded", branch=branch)
            if token is not None and "selected" in saved:
                successor = _successor(work, proof, work["target_incarnation"])
                self._save_selected(saved, record, successor)
            original["proof"] = proof
            original.pop("fault", None)
            self.owner._write(self.path, row)
        return {"version": VERSION, "status": "installed", "restore": work, "proof": proof}

    def _cleanup(self, action, request):
        fields = {"binding", "roster_sha256", "original_decision_sha256", "member", "installed_outcome_sha256"}
        work = request.get("cleanup")
        if (self.owner.lock is None or request.keys() != {"operation", "version", "cleanup"}
                or type(request["version"]) is not int or request["version"] != VERSION
                or type(work) is not dict or work.keys() != fields
                or not all(_sha(work[key]) for key in fields - {"binding", "member"})):
            raise ValueError("invalid original branch cleanup")
        branch, port = _member(work["member"])
        old, current = _binding(work["binding"])
        self.owner._check_runtime(current)
        row = self._saved()
        if (row is None or old != self._runtime(row["freeze"]) or not self.owner.bindings
                or self.owner.bindings[-1] != work["binding"]
                or row["freeze"]["roster_sha256"] != work["roster_sha256"]
                or row["decision"] != work["original_decision_sha256"]
                or branch not in row["members"] or row["members"][branch]["member"] != work["member"]):
            return self._fault("cleanup-intake", "original-binding-not-confirmed", branch=branch)
        original = row["installed"].get(branch)
        if (original is None or original["proof"] is None or original["proof"]["kind"] != "retained"
                or original["restore"]["binding"] != work["binding"]
                or _installed_digest(original["restore"], original["proof"]) != work["installed_outcome_sha256"]):
            return self._fault("cleanup-intake", "original-install-not-confirmed", branch=branch)
        cleanup = row.setdefault("cleanup", {})
        pending = cleanup.get(branch)
        if pending is not None and pending["request"] != work:
            return self._fault("cleanup-intake", "original-cleanup-differs", branch=branch)
        if action == _READ_CLEAN and (pending is None or pending["proof"] is None):
            return self._fault("cleanup-observe", "original-cleanup-not-recorded", branch=branch)
        try:
            saved = row["members"][branch]
            plan, record, listeners = self._effect_member(saved)
            if record.get("installed_runtime") != list(current):
                return self._fault("cleanup-intake", "original-target-changed", branch=branch)
            if pending is None:
                if (record["phase"] == "ready"
                        and listeners.evidence(plan, record) != original["proof"]):
                    return self._fault("cleanup-intake", "original-member-changed", branch=branch)
                pending = {"request": work, "proof": None}
                cleanup[branch] = pending
                self.owner._write(self.path, row)
            if action == _CLEAN and pending["proof"] is None:
                if not self._retire_member(saved, plan, record, listeners):
                    return self._fault("cleanup-effect", "original-member-unconfirmed", branch=branch)
                plan, record, listeners = self._effect_member(saved)
            proof = self._discard_proof(plan, record, port, listeners)
            if proof is None or pending["proof"] not in (None, proof):
                return self._fault("cleanup-observe", "original-proof-unconfirmed", branch=branch)
            if pending["proof"] is None:
                pending["proof"] = proof
                self.owner._write(self.path, row)
        except (OSError, ValueError, RuntimeError, http.client.HTTPException) as error:
            return self._fault("cleanup-effect", "original-effect-unconfirmed", branch=branch, error=error)
        return {"version": VERSION, "status": "cleaned", "cleanup": work, "proof": proof}

    def _discard_proof(self, plan, record, port, listeners):
        if (record["phase"] != "released" or "token" in record
                or not listeners.discarded(plan)):
            return None
        if any(_process(value).current() for value in record["binding"]["members"]):
            return None
        if any(fields[3] == "0A" for fields in _port_rows("self", port)):
            return None
        return {"kind": "discard", "processes_gone": True, "mounts_released": True,
                "listener_closed": True, "authorization_revoked": True}
