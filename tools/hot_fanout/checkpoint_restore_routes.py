"""Private SDK listener installation and exact in-place Restore observations."""

from dataclasses import asdict
import hashlib
import http.client
import json
import os
from pathlib import Path

from . import whole_root
from .checkpoint import Plan, Target, VERSION, _runtime
from .checkpoint_linux import Process, _pids, _workspace_matches
from .checkpoint_restore import _process
from .checkpoint_restore_resources import digest, original_pair
from .control import private_directory, sync_directory
from .linux import WHOLE_ROOT_SCOPE, _owns_tcp_listener, _status

OBSERVE = "checkpoint_restore_observe_route"
BIND_SOURCE = "checkpoint_restore_bind_source_credential"
_RUNNING = {"R", "S"}


def _probe(port, token):
    # No client URL or path participates in this private SDK check.
    return _status(port, "GET", "/files?path=%2Fetc%2Fpasswd", 0.5, token=token)


def _branch_source_port(value):
    return type(value) is int and 31000 <= value < 31100


def _credential(value):
    if (type(value) is not str or not 1 <= len(value) <= 128
            or any(not 33 <= ord(char) <= 126 for char in value)):
        raise ValueError("invalid protected SDK credential")
    return value


class RestoreRoutes:
    """Use the historical listener's real namespace, process and SDK proofs.

    source_credential is a protected registry lookup; callers do not supply
    either credential in an observation. Installation takes the already
    committed host allocation in the original activating cut.
    """

    def __init__(self, restore, resources, registry, listeners, source_credential, ports):
        self.restore = restore
        self.owner = restore.owner
        self.resources = resources
        self.registry = registry
        self.listeners = listeners
        self.source_credential = source_credential
        self.ports = frozenset(ports)
        if not self.ports or len(self.ports) > 100 or any(
                type(port) is not int or not 31000 <= port < 31100 for port in self.ports):
            raise ValueError("invalid protected Restore relay ports")
        self.directory = self.owner.state / "restore-routes"
        private_directory(self.directory)

    def _path(self, plan):
        return self.directory / (plan.operation_id + ".json")

    def _store(self, plan, row):
        self.owner._write(self._path(plan), row)
        sync_directory(self.directory)

    def selected_ready(self, plan, prepared, source):
        row = self.owner._row(self._path(plan), plan)
        return (row is not None and row["prepared"] == prepared and row["source"] == asdict(source)
                and self._candidate_ready(plan, row, _credential(self.source_credential(source))))

    def reuses_source(self, plan):
        return (plan.scope == WHOLE_ROOT_SCOPE and plan.target.kind == "branch"
                and getattr(self.listeners, "reusable", False))

    def require_assignment(self, assignment, source):
        if (type(assignment) is not dict or assignment.keys() != {"port", "access_token"}
                or type(assignment["port"]) is not int or assignment["port"] not in self.ports
                or _credential(assignment["access_token"]) == _credential(self.source_credential(source))):
            raise ValueError("invalid original Restore route assignment")

    def install_selected(self, plan, prepared, port, access_token):
        """Called in the original activating cut instead of a bare SIGCONT.

        The existing BranchListeners.launch resumes the exact worker after
        binding the credential. An ambiguous launch is never restarted.
        """
        token = _credential(access_token)
        with self.owner.requests:
            if self.owner.lock is None:
                raise OSError("checkpoint owner is closed")
            self.owner._check_plan(plan)
            restore = self.restore._load(plan)
            if (restore is None or restore["phase"] not in {"activating", "candidate_active"}
                    or restore.get("prepared") != prepared or type(port) is not int or port not in self.ports):
                raise ValueError("missing original selected candidate or port")
            source = Target.parse(restore["source"])
            original_pair(plan, source)
            process = _process(restore["process"])
            old_token = _credential(self.source_credential(source))
            if token == old_token:
                raise ValueError("replacement SDK credential reuses original credential")
            original = {"plan": plan.wire(), "source": restore["source"], "process": restore["process"],
                        "scope": restore["scope"], "prepared": prepared,
                        "port": port, "token": token}
            row = self.owner._row(self._path(plan), plan)
            if row is not None:
                if any(row[k] != v for k, v in original.items()):
                    raise ValueError("restore listener allocation changed")
                return self._candidate_ready(plan, row, old_token)
            if (restore["phase"] != "activating"
                    or self.restore.effects.source_state(source, process, restore["scope"]) != "T"
                    or not self.registry.fenced(plan, source)
                    or self.restore.effects.candidate_state(plan, prepared) != "T"):
                return False
            candidate = self.restore.effects.candidate_lookup(plan)
            if candidate is None:
                return False
            self.resources.require_candidate(plan, candidate)
            records = [json.loads(path.read_bytes()) for path in self.directory.glob("*.json")]
            if len(records) >= self.owner.max_plans or any(
                    row["port"] == port or row["token"] == token for row in records):
                raise ValueError("restore listener capacity or exact port is already held")
            self._store(plan, dict(original, phase="launching"))
            try:
                binding = self.listeners.launch(plan, prepared, port, token)
                row = dict(original, binding=binding, phase="ready")
                if self._candidate_ready(plan, row, old_token):
                    if self.reuses_source(plan):
                        self.registry.prepare_selected(plan, candidate, prepared, binding, port)
                    self._store(plan, row)
                    return True
            except (OSError, ValueError, http.client.HTTPException):
                pass
            return False

    def _candidate_ready(self, plan, row, old_token):
        return self._candidate_denial(plan, row, old_token) is not None

    def _candidate_denial(self, plan, row, old_token):
        if row["phase"] != "ready" or row["token"] == old_token:
            return None

        def same_listener():
            return self.listeners.ready(plan, row["prepared"], row["port"], row["token"], row["binding"])

        if not same_listener():
            return None
        denial = _probe(row["port"], old_token)
        # A timeout, missing listener, or answer from a changed socket supplies
        # no authentication fact about the original selected generation.
        return denial if denial in {401, 403} and same_listener() else None

    def _source_listener(self, plan, target, process, restore):
        source, scope = self.restore.effects.source_binding(target, process)
        if (restore["phase"] != "source_continuing" or scope != restore["scope"]
                or self.registry.held(target)
                or self.restore.effects.source_state(target, process, scope) not in _RUNNING):
            return None
        entry = self.registry._entry(target)
        if entry.source != source or not 0 < entry.port <= 65535:
            return None
        token = _credential(self.source_credential(target))

        def exact():
            return (entry.sdk.current() and _pids(entry.gate) == {entry.sdk.pid}
                    and (self.registry._sdk_matches(source, entry.sdk)
                         if plan.scope == WHOLE_ROOT_SCOPE else _workspace_matches(entry.sdk, source.merged))
                    and _owns_tcp_listener(entry.gate, entry.port, observe=True)
                    and self.restore.effects.source_state(target, process, scope) in _RUNNING
                    and not self.registry.held(target))

        if exact() and _probe(entry.port, token) == 200 and exact():
            facts = {"sdk": asdict(entry.sdk), "work": scope, "source": restore["source"]}
            return {"port": entry.port, "evidence": digest(facts)}
        return None

    def _candidate_listener(self, plan, process, restore):
        if (restore["phase"] not in {"candidate_active", "exiting", "source_exited"}
                or restore.get("prepared", {}).get("process") != asdict(process)):
            return None
        row = self.owner._row(self._path(plan), plan)
        if row is None or any(row[key] != restore[key] for key in ("source", "process", "scope", "prepared")):
            return None
        old = Target.parse(restore["source"])
        if restore["phase"] == "candidate_active" and (
                self.restore.effects.source_state(old, _process(restore["process"]), restore["scope"]) != "T"
                or not self.registry.fenced(plan, old)):
            return None
        if restore["phase"] == "exiting":
            state = self.restore._retirement_worker_state(plan, old, _process(restore["process"]), restore)
            if state not in {"T", "exited"} or (state == "T" and not self.registry.fenced(plan, old)):
                return None
        denial = self._candidate_denial(plan, row, _credential(self.source_credential(old)))
        if denial is not None:
            facts = {key: row[key] for key in ("plan", "source", "process", "scope", "prepared", "binding", "port")}
            listener = digest(facts)
            return {"port": row["port"], "evidence": listener,
                    "source_revoked": digest({"source": restore["source"], "listener": listener,
                                              "decision": "old_sdk_credential_rejected", "http_status": denial})}
        return None

    def dispatch(self, request):
        if (request.keys() != {"operation", "version", "plan", "target", "process"}
                or request["operation"] != OBSERVE
                or type(request["version"]) is not int or request["version"] != VERSION):
            raise ValueError("invalid restore route observation")
        plan, target = Plan.parse(request["plan"]), Target.parse(request["target"])
        process = _process(request["process"])
        reply = {"version": VERSION, "plan": plan.wire(), "target": asdict(target),
                 "process": asdict(process), "status": "unknown", "listener": None}
        with self.owner.requests:
            if self.owner.lock is None:
                raise OSError("checkpoint owner is closed")
            self.owner._check_plan(plan)
            restore = self.restore._load(plan)
            if restore is None:
                return reply
            source = Target.parse(restore["source"])
            original_pair(plan, source)
            if target != source and target != plan.target:
                raise ValueError("foreign Restore listener target")
            try:
                if target == source and restore["process"] == asdict(process):
                    listener = self._source_listener(plan, target, process, restore)
                elif target == plan.target:
                    listener = self._candidate_listener(plan, process, restore)
                else:
                    listener = None
                if listener is not None:
                    return dict(reply, status="ready", listener=listener)
            except (OSError, ValueError, http.client.HTTPException):
                pass
            return reply


class RestoreSourceCredentials:
    """Local mirror of the authenticated host slot's original SDK credential."""

    def __init__(self, owner, registry):
        self.owner = owner
        self.registry = registry
        self.directory = owner.state / "restore-source-credentials"
        private_directory(self.directory)

    def _path(self, target):
        identity = json.dumps(asdict(target), sort_keys=True, separators=(",", ":")).encode()
        return self.directory / (hashlib.sha256(identity).hexdigest() + ".json")

    def lookup(self, target):
        row = json.loads(self._path(target).read_bytes())
        if (row["target"] != asdict(target) or _runtime(row["runtime"]) != self.owner.runtime):
            raise ValueError("restore source credential belongs to another execution")
        if target.kind == "branch" and not _branch_source_port(row.get("source_port")):
            raise ValueError("restore source credential has no original branch port")
        return _credential(row["token"])

    @staticmethod
    def _running_session_listener(entry):
        # A running SDK leaf can contain commands before the host closes
        # ingress. The registered envd itself must own the listener.
        sdk = entry.sdk
        pids = _pids(entry.gate)
        if sdk.pid not in pids:
            return False
        try:
            members = tuple(Process.read(pid) for pid in pids - {sdk.pid})
            if any(member.pid_namespace != sdk.pid_namespace for member in members):
                return False
            cgroup_ns = Path(f"/proc/{sdk.pid}/ns/cgroup").stat()
            if any(not os.path.samestat(cgroup_ns, Path(f"/proc/{member.pid}/ns/cgroup").stat())
                   for member in members):
                return False
            return (whole_root.same_mount_namespace(sdk, *members)
                    and _owns_tcp_listener(entry.gate, entry.port, observe=True, listener_pid=sdk.pid)
                    and _pids(entry.gate) == pids
                    and all(process.current() for process in (sdk, *members)))
        except (FileNotFoundError, ProcessLookupError):
            return False

    def bind(self, request):
        fields = {"operation", "version", "runtime", "target", "access_token"}
        if (request.keys() not in (fields, fields | {"source_port"})
                or request["operation"] != BIND_SOURCE
                or type(request["version"]) is not int or request["version"] != VERSION):
            raise ValueError("invalid protected restore source credential")
        self.owner._check_runtime(_runtime(request["runtime"]))
        target = Target.parse(request["target"])
        token = _credential(request["access_token"])
        original = {"runtime": request["runtime"], "target": asdict(target)}
        if target.kind == "branch":
            port = request.get("source_port")
            if not _branch_source_port(port):
                raise ValueError("missing protected branch source port")
            original["source_port"] = port
        elif "source_port" in request:
            raise ValueError("original workspace has its template SDK port")
        row = dict(original, token=token)
        path = self._path(target)
        exists = path.exists()
        if exists and json.loads(path.read_bytes()) != row:
            raise ValueError("original restore source credential changed")
        if not exists or target.kind == "branch":
            entry = self.registry._entry(target)
            if target.kind == "branch" and entry.port != original["source_port"]:
                raise ValueError("registered branch SDK port changed")

            whole_sdk = getattr(self.owner, "scope", None) == WHOLE_ROOT_SCOPE

            def exact():
                if (self.registry._entry(target) != entry or self.registry.held(target)
                        or not entry.sdk.current()):
                    return False
                if whole_sdk and target.kind == "session":
                    return (self.registry._sdk_matches(entry.source, entry.sdk)
                            and self._running_session_listener(entry))
                return (_pids(entry.gate) == {entry.sdk.pid}
                        and _owns_tcp_listener(entry.gate, entry.port, observe=True)
                        and (self.registry._sdk_matches(entry.source, entry.sdk) if whole_sdk
                             else (target.kind == "session"
                                   or _workspace_matches(entry.sdk, entry.source.merged))))

            if not exact() or _probe(entry.port, token) != 200 or not exact():
                return dict(original, version=VERSION, status="unknown")
        if not exists:
            if len(list(self.directory.glob("*.json"))) >= self.owner.max_plans:
                raise ValueError("protected Restore source history full")
            self.owner._write(path, row)
            sync_directory(self.directory)
        return dict(original, version=VERSION, status="bound")
