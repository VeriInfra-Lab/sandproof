"""Incarnation-scoped execution of private workspace checkpoint plans."""

from dataclasses import asdict, dataclass
import fcntl
import json
import os
from pathlib import Path
import re

from .control import identifier, private_directory, sync_directory

VERSION = 1
SHA256 = re.compile(r"[0-9a-f]{64}")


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
        session = identifier(value["session_id"])
        target = identifier(value["target_id"])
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
    candidate_id: str | None = None
    material_sha256: str | None = None

    @classmethod
    def parse(cls, value):
        common = {"kind", "operation_id", "runtime_id", "generation", "checkpoint_id", "target"}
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
        return cls(kind, identifier(value["operation_id"]), identifier(value["runtime_id"]),
                   _generation(value["generation"]), identifier(value["checkpoint_id"]),
                   Target.parse(value["target"]), candidate, digest)

    def wire(self):
        return {name: value for name, value in asdict(self).items() if value is not None}


def _runtime(value):
    if type(value) is not dict or value.keys() != {"runtime_id", "generation"}:
        raise ValueError("invalid checkpoint runtime")
    return identifier(value["runtime_id"]), _generation(value["generation"])


class CheckpointGuest:
    """One owner for a boot-scoped private journal.

    The backend is responsible for observing the exact effect after an
    interruption. It must fence any late effects before confirming discard.
    The host still owns the material handoff and any route decision.
    """

    def __init__(self, state, runtime_id, generation, backend, *, max_plans):
        self.runtime = _runtime({"runtime_id": runtime_id, "generation": generation})
        if type(max_plans) is not int or not 1 <= max_plans <= 4096:
            raise ValueError("invalid checkpoint history budget")
        self.state = Path(state)
        self.backend = backend
        self.max_plans = max_plans
        private_directory(self.state)
        self.lock = os.open(self.state / "owner.lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
        try:
            fcntl.flock(self.lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            identity = self.state / "runtime"
            if identity.exists():
                if json.loads(identity.read_bytes()) != list(self.runtime):
                    raise ValueError("checkpoint journal belongs to another runtime")
            else:
                if any(self.state.glob("*.json")):
                    raise ValueError("checkpoint journal has no runtime identity")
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

    def dispatch(self, request):
        if self.lock is None:
            raise OSError("checkpoint journal is closed")
        if type(request.get("version")) is not int or request["version"] != VERSION:
            raise ValueError("unsupported checkpoint protocol")
        operation = request["operation"]
        if operation == "checkpoint_probe":
            if request.keys() != {"operation", "version", "runtime"}:
                raise ValueError("invalid checkpoint probe")
            self._check_runtime(_runtime(request["runtime"]))
            return {"version": VERSION, "runtime": request["runtime"],
                    "status": "available" if self.backend.available() else "unavailable"}
        if request.keys() != {"operation", "version", "plan"}:
            raise ValueError("invalid checkpoint operation")
        plan = Plan.parse(request["plan"])
        self._check_runtime((plan.runtime_id, plan.generation))
        if operation == "checkpoint_discard":
            if plan.kind != "prepare":
                raise ValueError("discard requires a candidate plan")
        elif operation not in {"checkpoint_capture", "checkpoint_prepare", "checkpoint_observe"}:
            raise ValueError("invalid checkpoint operation")
        elif operation != "checkpoint_observe" and operation != "checkpoint_" + plan.kind:
            raise ValueError("operation does not match checkpoint plan")
        return self._apply(operation, plan)

    def _check_runtime(self, runtime):
        if self.runtime != runtime:
            raise ValueError("checkpoint runtime mismatch")

    def _apply(self, operation, plan):
        original = plan.wire()
        path = self.state / (plan.operation_id + ".json")
        try:
            row = json.loads(path.read_bytes())
        except FileNotFoundError:
            row = None
        if row is not None and row["plan"] != original:
            raise ValueError("checkpoint operation already binds another plan")
        reply = {"version": VERSION, "plan": original}
        if row is None:
            if operation == "checkpoint_observe":
                return dict(reply, status="unknown")
            # Distinct operations may not claim the same physical candidate or
            # captured material name, even after cleanup.
            key = "candidate_id" if plan.kind == "prepare" else "checkpoint_id"
            existing = [json.loads(p.read_bytes())["plan"] for p in self.state.glob("*.json")]
            if len(existing) >= self.max_plans or any(
                p["kind"] == plan.kind and p[key] == original[key] for p in existing
            ):
                raise ValueError("checkpoint scope already reserved or history full")
            phase = "discarding" if operation == "checkpoint_discard" else "started"
            if phase == "started" and not self.backend.available():
                return dict(reply, status="unavailable")
            self._write(path, {"plan": original, "phase": phase})
            if phase == "started":
                # A later request can only observe this exact attempt.
                try:
                    self.backend.execute(plan)
                except (OSError, ValueError, RuntimeError):
                    return dict(reply, status="unknown")
        else:
            phase = row["phase"]
            if operation == "checkpoint_discard" and phase == "started":
                phase = "discarding"
                self._write(path, {"plan": original, "phase": phase})
        if phase == "discarded":
            return dict(reply, status="discarded")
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
