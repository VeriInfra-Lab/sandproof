"""Incarnation-scoped execution of private workspace checkpoint plans."""

from contextlib import contextmanager
from dataclasses import asdict, dataclass
import fcntl
import inspect
import json
import os
from pathlib import Path
import re
from threading import RLock

from .control import identifier, private_directory, sync_directory

VERSION = 1
SHA256 = re.compile(r"[0-9a-f]{64}")
PUBLIC_ID = re.compile(r"[A-Za-z0-9._-]{1,128}")


class PrepareFailure(ValueError):
    """A protected prepare boundary and a diagnostic without guest data."""

    def __init__(self, stage, error=None):
        super().__init__(stage)
        self.stage = stage
        self.errno = getattr(error, "errno", None)
        self.exit_status = getattr(error, "exit_status", None)


class PreparationToolFailed(PrepareFailure):
    """The private Restore tool was reaped with a failed exit status."""

    def __init__(self, error=None):
        super().__init__("prepare_criu_restore", error)


class CaptureFailure(OSError):
    """Bounded private diagnosis, with no authority to retire a capture."""

    def __init__(self, stage, error, *, tool=None, state_unknown=False):
        super().__init__(str(error))
        errno = getattr(error, "errno", None)
        status = getattr(error, "exit_status", getattr(error.__cause__, "returncode", None))
        kind = type(error).__name__
        if type(error.__cause__).__name__ == "TimeoutExpired":
            kind = "TimeoutError"
        classes = {"OSError", "TimeoutError", "PermissionError", "FileNotFoundError",
                   "ProcessLookupError", "CheckpointToolExit", "ToolExitUnknown", "ValueError",
                   "RuntimeError"}
        self.detail = {
            "stage": stage, "error": kind if kind in classes else "error",
            "errno": errno if type(errno) is int and 0 < errno <= 4095 else None,
            "exit_status": status if type(status) is int and -255 <= status <= 255 else None,
            "tool": tool, "tool_exit_unconfirmed": state_unknown,
        }


def _public_id(value):
    # Public ids are compared as data. Private operation and candidate ids
    # keep their separate constraints because they become path components.
    if type(value) is not str or not PUBLIC_ID.fullmatch(value):
        raise ValueError("invalid public checkpoint identity")
    return value


@dataclass(frozen=True)
class Target:
    session_id: str
    kind: str
    target_id: str
    generation: int

    @classmethod
    def parse(cls, value):
        if type(value) is not dict or value.keys() != {"session_id", "kind", "target_id", "generation"}:
            raise ValueError("invalid checkpoint target")
        session = _public_id(value["session_id"])
        target = _public_id(value["target_id"])
        kind = value["kind"]
        if kind not in ("session", "branch") or (kind == "session" and session != target):
            raise ValueError("invalid checkpoint target kind")
        return cls(session, kind, target, _generation(value["generation"]))


def _generation(value):
    if type(value) is not int or not 0 < value < 1 << 64:
        raise ValueError("invalid checkpoint generation")
    return value


@dataclass(frozen=True)
class Plan:
    kind: str
    operation_id: str
    runtime_id: str
    generation: int
    checkpoint_id: str
    target: Target
    scope: str
    max_material_bytes: int
    candidate_id: str | None = None
    material_sha256: str | None = None

    @classmethod
    def parse(cls, value):
        common = {"kind", "operation_id", "runtime_id", "generation", "checkpoint_id", "target", "scope", "max_material_bytes"}
        if type(value) is not dict:
            raise ValueError("checkpoint plan must be an object")
        kind = value.get("kind")
        if kind == "capture" and value.keys() == common:
            candidate = digest = None
        elif kind == "prepare" and value.keys() == common | {"candidate_id", "material_sha256"}:
            candidate = identifier(value["candidate_id"])
            digest = value["material_sha256"]
            if type(digest) is not str or not SHA256.fullmatch(digest):
                raise ValueError("invalid checkpoint material digest")
        else:
            raise ValueError("invalid checkpoint plan fields")
        budget = value["max_material_bytes"]
        if type(budget) is not int or not 0 < budget < 1 << 63:
            raise ValueError("invalid checkpoint material budget")
        return cls(kind, identifier(value["operation_id"]), identifier(value["runtime_id"]),
                   _generation(value["generation"]), _public_id(value["checkpoint_id"]),
                   Target.parse(value["target"]), _public_id(value["scope"]), budget, candidate, digest)

    def wire(self):
        return {name: value for name, value in asdict(self).items() if value is not None}


def _runtime(value):
    if type(value) is not dict or value.keys() != {"runtime_id", "generation"}:
        raise ValueError("invalid checkpoint runtime")
    return identifier(value["runtime_id"]), _generation(value["generation"])


def _binding(value):
    fields = {"operation_id", "work_sha256", "manifest_sha256", "previous", "runtime"}
    if type(value) is not dict or value.keys() != fields:
        raise ValueError("invalid checkpoint runtime binding")
    identifier(value["operation_id"])
    for name in ("work_sha256", "manifest_sha256"):
        if type(value[name]) is not str or not SHA256.fullmatch(value[name]):
            raise ValueError("invalid checkpoint runtime binding digest")
    previous, runtime = _runtime(value["previous"]), _runtime(value["runtime"])
    if runtime[0] == previous[0] or runtime[1] <= previous[1]:
        raise ValueError("checkpoint runtime did not advance")
    return previous, runtime


class CheckpointGuest:
    """One owner for a boot-scoped private journal.

    The backend is responsible for observing the exact effect after an
    interruption. It must fence any late effects before confirming discard.
    The host still owns the material handoff and any route decision.
    """

    def __init__(self, state, runtime_id, generation, backend, *, max_plans, scope=None,
                 initial_checkpoint_id=None, max_capture_history=None):
        self.initial_checkpoint_id = (None if initial_checkpoint_id is None
                                      else identifier(initial_checkpoint_id))
        self.initial_binding = None
        self.runtime = (None if self.initial_checkpoint_id is not None and runtime_id is None and generation is None
                        else _runtime({"runtime_id": runtime_id, "generation": generation}))
        if type(max_plans) is not int or not 1 <= max_plans <= 4096:
            raise ValueError("invalid checkpoint history budget")
        if max_capture_history is None:
            max_capture_history = max_plans
        if type(max_capture_history) is not int or not max_plans <= max_capture_history <= 4096:
            raise ValueError("invalid capture replay history budget")
        self.state = Path(state)
        self.backend = backend
        self.max_plans = max_plans
        self.max_capture_history = max_capture_history
        self.scope = None if scope is None else _public_id(scope)
        self.bindings = []
        self.requests = RLock()
        self._import_locks = {}
        private_directory(self.state)
        self.lock = os.open(self.state / "owner.lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
        try:
            fcntl.flock(self.lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            identity = self.state / "runtime"
            if identity.exists():
                saved = json.loads(identity.read_bytes())
                if type(saved) is dict:
                    if (saved.keys() not in ({"runtime", "bindings"}, {"runtime", "bindings", "initial"})
                            or type(saved["bindings"]) is not list or len(saved["bindings"]) > self.max_plans):
                        raise ValueError("invalid protected runtime journal")
                    self.bindings = saved["bindings"]
                    self.initial_binding = saved.get("initial")
                    saved = saved["runtime"]
                if type(saved) is not list or len(saved) != 2:
                    raise ValueError("invalid protected runtime identity")
                current = _runtime(dict(zip(("runtime_id", "generation"), saved, strict=True)))
                if self.runtime is None:
                    prior = self._read_initial(self.initial_binding)
                    seen = set()
                    for bound in self.bindings:
                        previous, advanced = _binding(bound)
                        if previous != prior or bound["operation_id"] in seen:
                            raise ValueError("protected checkpoint runtime chain changed")
                        seen.add(bound["operation_id"])
                        prior = advanced
                    if prior != current:
                        raise ValueError("current checkpoint runtime conflicts with its history")
                    self.runtime = current
                elif current != self.runtime:
                    raise ValueError("checkpoint journal belongs to another runtime")
            else:
                if (self.state / "runtime.new").exists() or any(self.state.glob("*.json")):
                    raise ValueError("checkpoint journal has no runtime identity")
                if self.runtime is not None:
                    self._write(identity, self.runtime)
        except BaseException:
            self.close()
            raise

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def close(self):
        if self.lock is not None:
            os.close(self.lock)
            self.lock = None

    def _write(self, path, row):
        stage = path.with_suffix(".new")
        stage.unlink(missing_ok=True)
        fd = os.open(stage, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as output:
            json.dump(row, output, separators=(",", ":"))
            output.flush()
            os.fsync(output.fileno())
        stage.replace(path)
        sync_directory(self.state)

    def dispatch(self, request, *, frozen_roster=(), prepare_failure=None):
        with self.requests:
            return self._dispatch(request, frozen_roster=frozen_roster, prepare_failure=prepare_failure)

    def _dispatch(self, request, *, frozen_roster=(), prepare_failure=None):
        if self.lock is None:
            raise OSError("checkpoint journal is closed")
        if type(request.get("version")) is not int or request["version"] != VERSION:
            raise ValueError("unsupported checkpoint protocol")
        operation = request["operation"]
        if operation in {"checkpoint_observe_initial_runtime", "checkpoint_bind_initial_runtime"}:
            return self._initial_runtime(operation, request)
        if operation in {"checkpoint_bind_runtime", "checkpoint_observe_runtime_binding"}:
            return self._runtime_binding(operation, request, frozen_roster)
        if operation == "checkpoint_probe":
            if request.keys() != {"operation", "version", "runtime"}:
                raise ValueError("invalid checkpoint probe")
            self._check_runtime(_runtime(request["runtime"]))
            return {"version": VERSION, "runtime": request["runtime"],
                    "status": "available" if self.backend.available() else "unavailable"}
        if operation == "checkpoint_capture_retire":
            return self._retire_capture(request)
        if operation in {"checkpoint_capture_failure_cleanup", "checkpoint_capture_failure_observe"}:
            return self._cleanup_failed_capture(request)
        if request.keys() != {"operation", "version", "plan"}:
            raise ValueError("invalid checkpoint operation")
        plan = Plan.parse(request["plan"])
        self._check_plan(plan)
        if operation == "checkpoint_material_observe":
            return self._observe_import(plan)
        if operation == "checkpoint_capture_diagnostic":
            if plan.kind != "capture":
                raise ValueError("diagnostic requires its original capture")
            row = self._row(self.state / (plan.operation_id + ".json"), plan)
            phase = None if row is None else row["phase"]
            failure = (None if row is None else row.get("capture_failure")) or self._capture_preflight_failure(plan)
            receipt_written = phase in {"retiring_capture", "retired_capture"}
            if phase == "started":
                probe = getattr(self.backend, "capture_receipt_written", None)
                try:
                    receipt_written = None if probe is None else probe(plan)
                except (OSError, ValueError, RuntimeError) as error:
                    receipt_written = None
                    failure = failure or CaptureFailure("read-capture-receipt", error).detail
            return {"version": VERSION, "plan": plan.wire(),
                    "journal_phase": phase, "receipt_written": receipt_written, "failure": failure}
        if operation == "checkpoint_discard":
            if plan.kind != "prepare":
                raise ValueError("discard requires a candidate plan")
        elif operation not in {"checkpoint_capture", "checkpoint_prepare", "checkpoint_observe"}:
            raise ValueError("invalid checkpoint operation")
        elif operation != "checkpoint_observe" and operation != "checkpoint_" + plan.kind:
            raise ValueError("operation does not match checkpoint plan")
        return self._apply(operation, plan, prepare_failure)

    def _initial_runtime(self, operation, request):
        if request.keys() != {"operation", "version", "binding"}:
            raise ValueError("invalid initial checkpoint request")
        binding = request["binding"]
        runtime = self._read_initial(binding)
        if self.runtime is not None:
            if self.bindings or self.initial_binding != binding or self.runtime != runtime:
                raise ValueError("initial checkpoint binding no longer matches")
        elif operation == "checkpoint_observe_initial_runtime":
            return {"version": VERSION, "status": "unbound", "binding": binding}
        else:
            self._persist_runtime(runtime, [], binding)
            self.runtime, self.initial_binding = runtime, binding
        return {"version": VERSION, "status": "bound", "binding": binding}

    def _read_initial(self, binding):
        if (not self.initial_checkpoint_id or type(binding) is not dict
                or binding.keys() != {"runtime_id", "generation", "checkpoint_id"}
                or binding["checkpoint_id"] != self.initial_checkpoint_id):
            raise ValueError("initial checkpoint donor does not match")
        return _runtime({"runtime_id": binding["runtime_id"], "generation": binding["generation"]})

    def _persist_runtime(self, runtime, bindings, initial):
        row = {"runtime": runtime, "bindings": bindings}
        if initial is not None:
            row["initial"] = initial
        try:
            self._write(self.state / "runtime", row)
        except OSError:
            # Rename may already have happened. Neither identity is safe to serve.
            self.close()
            raise

    def _runtime_binding(self, operation, request, frozen_roster):
        if request.keys() != {"operation", "version", "binding"}:
            raise ValueError("invalid checkpoint runtime binding request")
        binding = request["binding"]
        previous, runtime = _binding(binding)
        original = next((row for row in self.bindings if row["operation_id"] == binding["operation_id"]), None)
        if original is not None:
            if original != binding or runtime != self.runtime:
                raise ValueError("checkpoint runtime binding no longer matches")
        elif operation == "checkpoint_observe_runtime_binding":
            raise ValueError("checkpoint runtime binding has not been installed")
        else:
            self._check_runtime(previous)
            if len(self.bindings) >= self.max_plans or any(
                path.stem not in frozen_roster
                and json.loads(path.read_bytes())["phase"] not in {"discarded", "retired_capture", "failed_capture"}
                for path in self.state.glob("*.json")
            ):
                raise ValueError("checkpoint runtime has unsettled work or binding history is full")
            bindings = [*self.bindings, binding]
            self._persist_runtime(runtime, bindings, self.initial_binding)
            self.runtime, self.bindings = runtime, bindings
        return {"version": VERSION, "status": "bound", "binding": binding}

    @contextmanager
    def export_materials(self, plan, ordinal=None):
        with self.requests:
            manager = self._export_materials(plan, ordinal=ordinal)
            export = manager.__enter__()
        try:
            yield export
        except BaseException as exc:
            if not manager.__exit__(type(exc), exc, exc.__traceback__):
                raise
        else:
            manager.__exit__(None, None, None)

    def _export_materials(self, plan, ordinal=None):
        """Open the exact captured bytes under the authenticated guest owner."""
        self._check_plan(plan)
        if self.lock is None or plan.kind != "capture":
            raise ValueError("export requires the original capture owner")
        path = self.state / (plan.operation_id + ".json")
        row = json.loads(path.read_bytes())
        if row != {"plan": plan.wire(), "phase": "started"}:
            raise ValueError("export does not match the original capture")
        if ordinal is None:
            return self.backend.export_materials(plan)
        try:
            signature = inspect.signature(self.backend.export_materials)
        except (ValueError, TypeError):
            return self.backend.export_materials(plan, ordinal=ordinal)
        if ("ordinal" in signature.parameters
                or any(param.kind == inspect.Parameter.VAR_KEYWORD
                       for param in signature.parameters.values())):
            return self.backend.export_materials(plan, ordinal=ordinal)
        return self.backend.export_materials(plan)

    def _retire_capture(self, request):
        if request.keys() != {"operation", "version", "plan", "adoption"}:
            raise ValueError("invalid capture retirement")
        plan = Plan.parse(request["plan"])
        self._check_plan(plan)
        adoption = request["adoption"]
        if (plan.kind != "capture" or type(adoption) is not dict
                or adoption.keys() != {"manifest_sha256", "files"}
                or type(adoption["manifest_sha256"]) is not str
                or not SHA256.fullmatch(adoption["manifest_sha256"])):
            raise ValueError("invalid capture adoption identity")
        from .checkpoint_material import _size
        _size(adoption["files"], plan.max_material_bytes)

        path = self.state / (plan.operation_id + ".json")
        row = self._row(path, plan)
        reply = {"version": VERSION, "plan": plan.wire(), "adoption": adoption}
        if row is None:
            return dict(reply, status="unknown")
        phase = row["phase"]
        receipt = row.get("receipt") if phase in {"retiring_capture", "retired_capture"} else None
        try:
            if phase == "started":
                receipt = self.backend.observe(plan)
        except (OSError, ValueError, RuntimeError):
            return dict(reply, status="unknown")
        if receipt is None:
            return dict(reply, status="unknown")
        if (receipt["files"] != adoption["files"]
                or (phase != "started" and row["manifest_sha256"] != adoption["manifest_sha256"])):
            raise ValueError("adoption differs from the original capture")
        if phase == "retired_capture":
            return dict(reply, status="retired")

        # Attach the original receipt to the durable intent before any unlink.
        row = {"plan": plan.wire(), "phase": "retiring_capture", "receipt": receipt,
               "manifest_sha256": adoption["manifest_sha256"]}
        try:
            if phase == "started":
                self._write(path, row)
            if self.backend.retire_capture(plan) is not True:
                return dict(reply, status="unknown")
            self._write(path, dict(row, phase="retired_capture"))
        except (OSError, ValueError, RuntimeError):
            return dict(reply, status="unknown")
        return dict(reply, status="retired")

    def _cleanup_failed_capture(self, request):
        from .checkpoint_material import capture_failure_manifest

        if request.keys() != {"operation", "version", "plan", "manifest", "manifest_sha256"}:
            raise ValueError("invalid failed capture cleanup request")
        plan = Plan.parse(request["plan"])
        self._check_plan(plan)
        digest = request["manifest_sha256"]
        operation, files = capture_failure_manifest(plan, request["manifest"], digest)
        path = self.state / (plan.operation_id + ".json")
        row = self._row(path, plan)
        reply = {"version": VERSION, "plan": plan.wire(), "operation": operation,
                 "manifest_sha256": digest, "status": "unknown", "source": None}
        if row is None:
            return reply
        phase = row["phase"]
        if phase in {"retiring_capture", "retired_capture"}:
            raise ValueError("capture is owned by its successful adoption")
        if phase in {"cleaning_failed_capture", "failed_capture"}:
            if row["manifest_sha256"] != digest or row["operation"] != operation:
                raise ValueError("failed cleanup already binds another original manifest")
            if phase == "failed_capture":
                return dict(reply, status="cleaned", source=row["receipt"]["process"])
        if request["operation"] == "checkpoint_capture_failure_observe":
            return reply
        try:
            receipt = self.backend.observe(plan) if phase == "started" else row.get("receipt")
            if type(receipt) is not dict:
                return reply
            if receipt.get("files") != files or receipt.get("checkpoint_id") != plan.checkpoint_id:
                raise ValueError("failed manifest file set differs from captured bytes")
            if not self.backend.capture_cleanup_continuity(plan, receipt):
                return reply
            row = {"plan": plan.wire(), "phase": "cleaning_failed_capture", "receipt": receipt,
                   "operation": operation, "manifest_sha256": digest}
            if phase == "started":
                self._write(path, row)
            if (self.backend.retire_capture(plan) is not True
                    or not self.backend.capture_cleanup_continuity(plan, receipt)):
                return reply
            self._write(path, dict(row, phase="failed_capture"))
        except OSError:
            return reply
        return dict(reply, status="cleaned", source=receipt["process"])

    def import_materials(self, plan, host_manifest, original_operation, original_source, readers):
        with self.requests:
            self._check_plan(plan)
            if self.lock is None or plan.kind != "prepare":
                raise ValueError("import requires the original destination owner")
            op_lock = self._import_locks.setdefault(plan.operation_id, RLock())
        with op_lock:
            with self.requests:
                self._check_plan(plan)
                if self.lock is None or plan.kind != "prepare":
                    raise ValueError("import requires the original destination owner")
                path = self.state / (plan.operation_id + ".json")
                row = self._row(path, plan)
                if row is None or row["phase"] == "importing":
                    if not self.backend.available():
                        raise ValueError("checkpoint material import unavailable")
                if row is None:
                    self._reserve(plan)
                    row = {"plan": plan.wire(), "phase": "importing"}
                    self._write(path, row)
                if row["phase"] not in {"importing", "imported", "started"}:
                    raise ValueError("import differs from the original candidate or is fenced")
            self.backend.import_materials(plan, host_manifest, original_operation, original_source, readers)
            with self.requests:
                if self.lock is None:
                    raise OSError("checkpoint journal is closed")
                current = self._row(path, plan)
                if current is not None and current["phase"] == "importing":
                    self._write(path, {"plan": plan.wire(), "phase": "imported"})

    def _observe_import(self, plan):
        if plan.kind != "prepare":
            raise ValueError("material observation requires the original prepare")
        path = self.state / (plan.operation_id + ".json")
        row = self._row(path, plan)
        status = "unknown"
        if row is not None and row["phase"] in {"imported", "started"}:
            try:
                if self.backend.observe_import(plan):
                    status = "imported"
            except (OSError, ValueError, RuntimeError):
                pass
        return {"status": status, "plan": plan.wire()}

    def _check_runtime(self, runtime):
        if self.runtime != runtime:
            raise ValueError("checkpoint runtime mismatch")

    def _check_plan(self, plan):
        self._check_runtime((plan.runtime_id, plan.generation))
        if self.scope is not None and plan.scope != self.scope:
            raise ValueError("checkpoint plan is outside the registered workspace")

    @staticmethod
    def _row(path, plan):
        try:
            row = json.loads(path.read_bytes())
        except FileNotFoundError:
            return None
        if row["plan"] != plan.wire():
            raise ValueError("checkpoint operation already binds another plan")
        return row

    def _reserve(self, plan):
        key = "candidate_id" if plan.kind == "prepare" else "checkpoint_id"
        original = plan.wire()
        rows = [json.loads(path.read_bytes()) for path in self.state.glob("*.json")]
        existing = [row["plan"] for row in rows if row["plan"]["kind"] == plan.kind]
        if (sum(row["phase"] not in {"retired_capture", "failed_capture"} for row in rows) >= self.max_plans
                or (plan.kind == "capture" and len(existing) >= self.max_capture_history)
                or any(item[key] == original[key] for item in existing)):
            raise ValueError("checkpoint scope already reserved or history full")

    def _capture_preflight_failure(self, plan):
        try:
            row = json.loads((self.state / ".capture-preflight").read_bytes())
        except (OSError, ValueError):
            return None
        return row["capture_failure"] if row["plan"] == plan.wire() else None

    def _remember_capture_failure(self, path, row, failure):
        try:
            self._write(path, dict(row, capture_failure=failure))
        except OSError:
            pass  # Diagnostic failure never changes the charged outcome.

    def _apply(self, operation, plan, prepare_failure=None, *, remember_prepare_refusal=False):
        original = plan.wire()
        path = self.state / (plan.operation_id + ".json")
        row = self._row(path, plan)
        phase = row["phase"] if row is not None else None
        reply = {"version": VERSION, "plan": original}
        if phase in {"cleaning_failed_capture", "failed_capture"}:
            return dict(reply, status="capture_failed" if phase == "failed_capture" else "unknown")
        if phase in {"retiring_capture", "retired_capture"}:
            return dict(reply, status="captured", receipt=row["receipt"])
        if operation == "checkpoint_discard" and phase not in {"discarding", "discarded"}:
            if row is None:
                self._reserve(plan)
            phase = "discarding"
            self._write(path, {"plan": original, "phase": phase})
        elif ((phase is None and operation == "checkpoint_capture")
              or (phase == "imported" and operation == "checkpoint_prepare")):
            if operation == "checkpoint_capture":
                first_failure = self._capture_preflight_failure(plan)
                refusal = getattr(self.backend, "capture_refusal", None)
                stage = "capture-reservation"
                try:
                    self._reserve(plan)
                    stage = "capture-available"
                    if refusal is None:
                        ready = getattr(self.backend, "capture_available", None)
                        available = self.backend.available() if ready is None else ready(plan)
                        error = None if available else CaptureFailure(stage, RuntimeError("capture unavailable"))
                    else:
                        error = refusal(plan)
                except (OSError, ValueError, RuntimeError) as error:
                    self._remember_capture_failure(self.state / ".capture-preflight", {"plan": original},
                                                  first_failure or CaptureFailure(stage, error).detail)
                    if isinstance(error, RuntimeError):
                        return dict(reply, status="unknown")
                    raise
                if error is not None:
                    self._remember_capture_failure(self.state / ".capture-preflight", {"plan": original},
                                                  first_failure or error.detail)
                    return dict(reply, status="unavailable")
            elif not self.backend.available():
                if prepare_failure is not None and operation == "checkpoint_prepare":
                    prepare_failure(PrepareFailure("prepare_capability"))
                if remember_prepare_refusal:
                    self._write(path, {"plan": original, "phase": "prepare_unavailable"})
                return dict(reply, status="unavailable")
            phase = "started"
            started = {"plan": original, "phase": phase}
            if operation == "checkpoint_capture" and first_failure is not None:
                started["capture_failure"] = first_failure
            try:
                self._write(path, started)
            except (OSError, ValueError, RuntimeError) as error:
                if operation == "checkpoint_capture":
                    self._remember_capture_failure(self.state / ".capture-preflight", {"plan": original},
                                                  first_failure or CaptureFailure("write-capture-start", error).detail)
                raise
            try:
                self.backend.execute(plan)
            except (OSError, ValueError, RuntimeError) as error:
                if operation == "checkpoint_capture" and first_failure is None:
                    failure = error if isinstance(error, CaptureFailure) else CaptureFailure("capture-execution", error)
                    self._remember_capture_failure(path, started, failure.detail)
                if prepare_failure is not None and operation == "checkpoint_prepare":
                    prepare_failure(error if isinstance(error, PrepareFailure)
                                    else PrepareFailure("prepare_execution", error))
                if remember_prepare_refusal and isinstance(error, PreparationToolFailed):
                    self._write(path, {"plan": original, "phase": "prepare_unavailable"})
                    return dict(reply, status="unavailable")
                return dict(reply, status="unknown")
        elif phase in {None, "importing", "imported"}:
            return dict(reply, status="unknown")
        if phase == "discarded":
            return dict(reply, status="discarded")
        if phase == "prepare_unavailable":
            sync_directory(self.state)
            return dict(reply, status="unavailable")
        try:
            if phase == "discarding":
                if self.backend.discard(plan) is not True:
                    return dict(reply, status="unknown")
                self._write(path, {"plan": original, "phase": "discarded"})
                return dict(reply, status="discarded")
            receipt = self.backend.observe(plan)
        except (OSError, ValueError, RuntimeError):
            return dict(reply, status="unknown")
        return (dict(reply, status="captured" if plan.kind == "capture" else "prepared", receipt=receipt)
                if receipt is not None else dict(reply, status="unknown"))
