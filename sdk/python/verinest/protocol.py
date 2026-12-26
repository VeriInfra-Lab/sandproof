"""Wire protocol, HTTP transport, idempotent window/sequence tracking, and ConnectRPC framing."""

from __future__ import annotations

import base64
from dataclasses import dataclass, field
import hashlib
import json
import random
import struct
import threading
import time
from typing import Any, Callable, Iterable, TypeVar
import urllib.error
import urllib.parse
import urllib.request

T = TypeVar("T")

LIFECYCLE_PREFIX = "/sandproof/lifecycle"
READYZ_PATH = "/sandproof/readyz"
CHECKPOINT_PROTOCOL_VERSION = 1

PROMOTE_DIFF_FORMAT_VERSION = 1
MAX_PROMOTE_DIFF_BYTES = 4 * 1024 * 1024
MAX_PROMOTE_DIFF_ENTRIES = 4096
PROMOTE_DIFF_HASH_DOMAIN = b"VERINEST_PROMOTE_DIFF_V1\0"

# Connect streaming envelope flags
CONNECT_FLAG_DATA = 0x00
CONNECT_FLAG_COMPRESSED = 0x01
CONNECT_FLAG_END_STREAM = 0x02


class VeriNestError(Exception):
    """Base exception for all VeriNest SDK and transport errors."""

    def __init__(
        self,
        message: str,
        *,
        status_code: int | None = None,
        reason: str | None = None,
        body: Any = None,
    ) -> None:
        super().__init__(message)
        self.message = message
        self.status_code = status_code
        self.reason = reason
        self.body = body


class VeriNestAuthError(VeriNestError):
    """Authentication or authorization rejected (HTTP 401 / 403)."""


class VeriNestNotFoundError(VeriNestError):
    """Resource missing or owned by another tenant (HTTP 404)."""


class VeriNestConflictError(VeriNestError):
    """Stale expected_version, wrong lifecycle phase, or altered replay (HTTP 409)."""


class VeriNestRateLimitError(VeriNestError):
    """HTTP 429 Too Many Requests."""


class VeriNestAdmissionLimitError(VeriNestRateLimitError):
    """Transient HTTP 429 request_admission_limit (safe to retry)."""


class VeriNestCapacityError(VeriNestRateLimitError):
    """HTTP 429 capacity_exhausted: node/tenant quota or physical slots full."""


class VeriNestUnavailableError(VeriNestError):
    """Transient HTTP 503 Service Unavailable or connection failure."""


class VeriNestTimeoutError(VeriNestError):
    """HTTP request or lifecycle polling deadline exceeded."""


class VeriNestUnsupportedError(VeriNestError):
    """Target server does not expose an optional VeriNest extension."""


class VeriNestProtocolError(VeriNestError):
    """Malformed wire response, HTTP 500 outcome-unknown, or protocol violation."""


class VeriNestExecError(VeriNestError):
    """Guest command execution failure."""

    def __init__(
        self,
        message: str,
        *,
        exit_code: int | None = None,
        stdout: str = "",
        stderr: str = "",
        status_code: int | None = None,
        reason: str | None = None,
        body: Any = None,
    ) -> None:
        super().__init__(
            message,
            status_code=status_code,
            reason=reason,
            body=body,
        )
        self.exit_code = exit_code
        self.stdout = stdout
        self.stderr = stderr


@dataclass(frozen=True)
class RetryConfig:
    """Bounded exponential backoff parameters for idempotent retries."""

    max_retries: int = 5
    base_delay_s: float = 0.05
    max_delay_s: float = 2.0
    jitter: float = 0.1

    def delay_for_attempt(self, attempt: int, rand: Callable[[], float] = random.random) -> float:
        """Compute backoff delay for zero-based retry attempt."""
        raw = min(self.max_delay_s, self.base_delay_s * (2**attempt))
        if self.jitter <= 0:
            return raw
        factor = 1.0 + (rand() * 2.0 - 1.0) * self.jitter
        return max(0.0, raw * factor)


@dataclass(frozen=True)
class ResourceSnapshot:
    instances: int
    cpu: int
    memory_bytes: int
    disk_bytes: int

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> ResourceSnapshot:
        return cls(
            instances=int(data["instances"]),
            cpu=int(data["cpu"]),
            memory_bytes=int(data["memory_bytes"]),
            disk_bytes=int(data["disk_bytes"]),
        )

    def to_dict(self) -> dict[str, int]:
        return {
            "instances": self.instances,
            "cpu": self.cpu,
            "memory_bytes": self.memory_bytes,
            "disk_bytes": self.disk_bytes,
        }


@dataclass(frozen=True)
class NodeReadyStatus:
    node_id: str
    node_generation: int
    role: str
    mode: str
    healthy: bool
    healthy_until_ms: int
    retention_slots: int
    free: ResourceSnapshot
    free_execution_slots: int
    limit: ResourceSnapshot
    templates: list[str] | None = None

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> NodeReadyStatus:
        raw_templates = data.get("templates")
        templates: list[str] | None = None
        if raw_templates is not None:
            if not isinstance(raw_templates, list):
                raise TypeError("node.templates must be a list of strings")
            templates = [str(item) for item in raw_templates]
        return cls(
            node_id=str(data["node_id"]),
            node_generation=int(data["node_generation"]),
            role=str(data["role"]),
            mode=str(data["mode"]),
            healthy=bool(data["healthy"]),
            healthy_until_ms=int(data["healthy_until_ms"]),
            retention_slots=int(data["retention_slots"]),
            free=ResourceSnapshot.from_dict(data["free"]),
            free_execution_slots=int(data["free_execution_slots"]),
            limit=ResourceSnapshot.from_dict(data["limit"]),
            templates=templates,
        )

    def to_dict(self) -> dict[str, Any]:
        result: dict[str, Any] = {
            "node_id": self.node_id,
            "node_generation": self.node_generation,
            "role": self.role,
            "mode": self.mode,
            "healthy": self.healthy,
            "healthy_until_ms": self.healthy_until_ms,
            "retention_slots": self.retention_slots,
            "free": self.free.to_dict(),
            "free_execution_slots": self.free_execution_slots,
            "limit": self.limit.to_dict(),
        }
        if self.templates is not None:
            result["templates"] = list(self.templates)
        return result


@dataclass(frozen=True)
class SandboxCounts:
    starting: int
    running: int
    pausing: int
    paused: int
    terminating: int
    active: int
    total_retained: int

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> SandboxCounts:
        return cls(
            starting=int(data["starting"]),
            running=int(data["running"]),
            pausing=int(data["pausing"]),
            paused=int(data["paused"]),
            terminating=int(data["terminating"]),
            active=int(data["active"]),
            total_retained=int(data["total_retained"]),
        )

    def to_dict(self) -> dict[str, int]:
        return {
            "starting": self.starting,
            "running": self.running,
            "pausing": self.pausing,
            "paused": self.paused,
            "terminating": self.terminating,
            "active": self.active,
            "total_retained": self.total_retained,
        }


@dataclass(frozen=True)
class ReadyStatus:
    """Response from ``GET /sandproof/readyz``."""

    ready: bool
    observed_at_ms: int
    nodes: list[NodeReadyStatus]
    sandboxes: SandboxCounts

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> ReadyStatus:
        if not isinstance(data, dict):
            raise VeriNestProtocolError("readyz response must be a JSON object", body=data)
        try:
            return cls(
                ready=bool(data["ready"]),
                observed_at_ms=int(data["observed_at_ms"]),
                nodes=[NodeReadyStatus.from_dict(n) for n in data["nodes"]],
                sandboxes=SandboxCounts.from_dict(data["sandboxes"]),
            )
        except (KeyError, TypeError, ValueError) as exc:
            raise VeriNestProtocolError(f"malformed readyz payload: {exc}", body=data) from exc

    def to_dict(self) -> dict[str, Any]:
        return {
            "ready": self.ready,
            "observed_at_ms": self.observed_at_ms,
            "nodes": [n.to_dict() for n in self.nodes],
            "sandboxes": self.sandboxes.to_dict(),
        }

    def has_templates(self, required: Iterable[str]) -> bool:
        """Return True iff every required template revision is cached on a ready runtime node.

        If ``required`` is empty, returns ``self.ready``.
        For backwards compatibility with older servers that omit ``nodes[].templates``,
        returns ``self.ready`` when no node includes a ``templates`` list.
        """
        req = {str(r) for r in required if r}
        if not req:
            return self.ready
        if not self.ready:
            return False
        if not any(node.templates is not None for node in self.nodes):
            return True
        return any(
            node.healthy
            and node.role == "runtime"
            and node.mode == "accepting"
            and node.templates is not None
            and req.issubset(node.templates)
            for node in self.nodes
        )


@dataclass(frozen=True)
class OperationKey:
    deployment: str
    owner: str
    window: int
    sequence: int

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> OperationKey:
        return cls(
            deployment=str(data["deployment"]),
            owner=str(data["owner"]),
            window=int(data["window"]),
            sequence=int(data["sequence"]),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "deployment": self.deployment,
            "owner": self.owner,
            "window": self.window,
            "sequence": self.sequence,
        }


@dataclass(frozen=True)
class PublicAcceptance:
    session: str
    key: OperationKey
    accepted_version: int

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> PublicAcceptance:
        try:
            return cls(
                session=str(data["session"]),
                key=OperationKey.from_dict(data["key"]),
                accepted_version=int(data["accepted_version"]),
            )
        except (KeyError, TypeError, ValueError) as exc:
            raise VeriNestProtocolError(f"malformed PublicAcceptance: {exc}", body=data) from exc


@dataclass(frozen=True)
class SessionStatus:
    """Response from ``GET /sandproof/lifecycle/sessions/{session}``."""

    session: str
    operation: OperationKey
    current_version: int
    phase: str
    unload_outcome: dict[str, Any] | None = None
    create_refusal: str | None = None

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> SessionStatus:
        try:
            return cls(
                session=str(data["session"]),
                operation=OperationKey.from_dict(data["operation"]),
                current_version=int(data["current_version"]),
                phase=str(data["phase"]),
                unload_outcome=data.get("unload_outcome"),
                create_refusal=data.get("create_refusal"),
            )
        except (KeyError, TypeError, ValueError) as exc:
            raise VeriNestProtocolError(f"malformed PublicSessionView: {exc}", body=data) from exc

    def to_dict(self) -> dict[str, Any]:
        return {
            "session": self.session,
            "operation": self.operation.to_dict(),
            "current_version": self.current_version,
            "phase": self.phase,
            "unload_outcome": self.unload_outcome,
            "create_refusal": self.create_refusal,
        }


def _parse_u8_array(raw: Any, *, field_name: str, expected_len: int | None = None) -> bytes:
    if not isinstance(raw, list):
        raise ValueError(f"{field_name} must be a list of byte integers")
    if expected_len is not None and len(raw) != expected_len:
        raise ValueError(f"{field_name} must contain {expected_len} bytes, got {len(raw)}")
    out = bytearray()
    for item in raw:
        if isinstance(item, bool) or not isinstance(item, int) or not (0 <= item <= 255):
            raise ValueError(f"{field_name} element must be an integer in 0..=255")
        out.append(item)
    return bytes(out)


def _require_u32(raw: Any, *, field_name: str) -> int:
    if isinstance(raw, bool) or not isinstance(raw, int) or not (0 <= raw <= 0xFFFFFFFF):
        raise ValueError(f"{field_name} must be a 32-bit unsigned integer")
    return raw


def _require_nonneg_int(val: Any, name: str) -> int:
    if isinstance(val, bool) or not isinstance(val, int) or val < 0:
        raise ValueError(f"{name} must be a non-negative integer")
    return val


def _require_bool(val: Any, name: str) -> bool:
    if not isinstance(val, bool):
        raise ValueError(f"{name} must be a boolean")
    return val


@dataclass(frozen=True)
class PromoteDiffOp:
    """Single filesystem diff entry in a Mode 2 -> Mode 1 :class:`PromoteDiffManifest`."""

    op: str
    path: str
    mode: int | None = None
    sha256: bytes | None = None
    bytes: bytes = b""

    @classmethod
    def upsert_file(cls, path: str, content: bytes, *, mode: int = 0o644) -> PromoteDiffOp:
        if not isinstance(path, str):
            raise ValueError("path must be a string")
        raw = bytes(content)
        return cls(
            op="upsert_file",
            path=path,
            mode=_require_u32(mode, field_name="mode"),
            sha256=hashlib.sha256(raw).digest(),
            bytes=raw,
        )

    @classmethod
    def create_dir(cls, path: str, *, mode: int = 0o755) -> PromoteDiffOp:
        if not isinstance(path, str):
            raise ValueError("path must be a string")
        return cls(
            op="create_dir",
            path=path,
            mode=_require_u32(mode, field_name="mode"),
            sha256=None,
            bytes=b"",
        )

    @classmethod
    def delete_path(cls, path: str) -> PromoteDiffOp:
        if not isinstance(path, str):
            raise ValueError("path must be a string")
        return cls(
            op="delete_path",
            path=path,
            mode=None,
            sha256=None,
            bytes=b"",
        )

    def to_dict(self) -> dict[str, Any]:
        if self.op == "upsert_file":
            if self.mode is None or self.sha256 is None or len(self.sha256) != 32:
                raise ValueError("upsert_file requires mode and 32-byte sha256")
            return {
                "op": "upsert_file",
                "path": self.path,
                "mode": _require_u32(self.mode, field_name="mode"),
                "sha256": list(self.sha256),
                "bytes": list(self.bytes),
            }
        if self.op == "create_dir":
            if self.mode is None:
                raise ValueError("create_dir requires mode")
            return {
                "op": "create_dir",
                "path": self.path,
                "mode": _require_u32(self.mode, field_name="mode"),
            }
        if self.op == "delete_path":
            return {
                "op": "delete_path",
                "path": self.path,
            }
        raise ValueError(f"unknown PromoteDiffOp kind: {self.op!r}")

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> PromoteDiffOp:
        if not isinstance(data, dict):
            raise VeriNestProtocolError("PromoteDiffOp must be a JSON object", body=data)
        try:
            op = data["op"]
            path = data["path"]
            if not isinstance(path, str):
                raise ValueError("path must be a string")
            if op == "upsert_file":
                extra = set(data.keys()) - {"op", "path", "mode", "sha256", "bytes"}
                if extra:
                    raise ValueError(f"unexpected fields in upsert_file: {sorted(extra)}")
                return cls(
                    op="upsert_file",
                    path=path,
                    mode=_require_u32(data["mode"], field_name="mode"),
                    sha256=_parse_u8_array(data["sha256"], field_name="sha256", expected_len=32),
                    bytes=_parse_u8_array(data["bytes"], field_name="bytes"),
                )
            if op == "create_dir":
                extra = set(data.keys()) - {"op", "path", "mode"}
                if extra:
                    raise ValueError(f"unexpected fields in create_dir: {sorted(extra)}")
                return cls(
                    op="create_dir",
                    path=path,
                    mode=_require_u32(data["mode"], field_name="mode"),
                )
            if op == "delete_path":
                extra = set(data.keys()) - {"op", "path"}
                if extra:
                    raise ValueError(f"unexpected fields in delete_path: {sorted(extra)}")
                return cls(op="delete_path", path=path)
            raise ValueError(f"unknown PromoteDiffOp op {op!r}")
        except (KeyError, TypeError, ValueError) as exc:
            raise VeriNestProtocolError(f"malformed PromoteDiffOp: {exc}", body=data) from exc


@dataclass(frozen=True)
class PromoteDiffManifest:
    """Canonical workspace diff manifest matching ``sandproof_protocol::lifecycle::PromoteDiffManifest``."""

    format_version: int = PROMOTE_DIFF_FORMAT_VERSION
    ops: list[PromoteDiffOp] = field(default_factory=list)

    def canonical_bytes(self) -> bytes:
        out = bytearray(PROMOTE_DIFF_HASH_DOMAIN)
        out.extend(struct.pack(">Q", len(self.ops)))
        for op in self.ops:
            path_utf8 = op.path.encode("utf-8")
            if op.op == "upsert_file":
                if op.mode is None or op.sha256 is None or len(op.sha256) != 32:
                    raise ValueError("upsert_file requires mode and 32-byte sha256")
                out.append(0x01)
                out.extend(struct.pack(">Q", len(path_utf8)))
                out.extend(path_utf8)
                out.extend(struct.pack(">I", _require_u32(op.mode, field_name="mode")))
                out.extend(op.sha256)
                out.extend(struct.pack(">Q", len(op.bytes)))
                out.extend(op.bytes)
            elif op.op == "create_dir":
                if op.mode is None:
                    raise ValueError("create_dir requires mode")
                out.append(0x02)
                out.extend(struct.pack(">Q", len(path_utf8)))
                out.extend(path_utf8)
                out.extend(struct.pack(">I", _require_u32(op.mode, field_name="mode")))
            elif op.op == "delete_path":
                out.append(0x03)
                out.extend(struct.pack(">Q", len(path_utf8)))
                out.extend(path_utf8)
            else:
                raise ValueError(f"unknown PromoteDiffOp kind: {op.op!r}")
        return bytes(out)

    def diff_digest(self) -> list[int]:
        return list(hashlib.sha256(self.canonical_bytes()).digest())

    def diff_digest_hex(self) -> str:
        return hashlib.sha256(self.canonical_bytes()).hexdigest()

    def diff_bytes(self) -> int:
        return sum(len(op.bytes) for op in self.ops if op.op == "upsert_file")

    def to_dict(self) -> dict[str, Any]:
        return {
            "format_version": _require_nonneg_int(self.format_version, "format_version"),
            "ops": [op.to_dict() for op in self.ops],
        }

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> PromoteDiffManifest:
        if not isinstance(data, dict):
            raise VeriNestProtocolError("PromoteDiffManifest must be a JSON object", body=data)
        try:
            extra = set(data.keys()) - {"format_version", "ops"}
            if extra:
                raise ValueError(f"unexpected fields in PromoteDiffManifest: {sorted(extra)}")
            fmt = _require_nonneg_int(data["format_version"], "format_version")
            if fmt < 1 or fmt > 65535:
                raise ValueError("format_version must be in 1..=65535")
            raw_ops = data["ops"]
            if not isinstance(raw_ops, list):
                raise ValueError("ops must be a list")
            ops = [
                item if isinstance(item, PromoteDiffOp) else PromoteDiffOp.from_dict(item)
                for item in raw_ops
            ]
            return cls(format_version=fmt, ops=ops)
        except VeriNestProtocolError:
            raise
        except (KeyError, TypeError, ValueError) as exc:
            raise VeriNestProtocolError(f"malformed PromoteDiffManifest: {exc}", body=data) from exc


_PROMOTE_VIEW_ALLOWED_KEYS = frozenset(
    {
        "session",
        "promote_key",
        "key",
        "state",
        "winner_branch_id",
        "winner_snapshot_id",
        "mode1_commit_version",
        "winner_pinned_mode2",
        "mode1_durable",
        "diff_digest",
        "diff_bytes",
        "diff_applied",
    }
)


@dataclass(frozen=True)
class PromoteView:
    """Response matching Rust ``PublicPromoteView``."""

    session: str
    promote_key: str
    key: OperationKey
    state: str
    winner_branch_id: int
    winner_snapshot_id: int
    mode1_commit_version: int
    winner_pinned_mode2: bool
    mode1_durable: bool
    diff_digest: list[int] | None = None
    diff_bytes: int = 0
    diff_applied: bool = False

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> PromoteView:
        if not isinstance(data, dict):
            raise VeriNestProtocolError("PublicPromoteView must be a JSON object", body=data)
        try:
            extra = set(data.keys()) - _PROMOTE_VIEW_ALLOWED_KEYS
            if extra:
                raise ValueError(f"unexpected fields in PublicPromoteView: {sorted(extra)}")
            raw_key = data["key"]
            if not isinstance(raw_key, dict):
                raise ValueError("key must be a JSON object")
            key_extra = set(raw_key.keys()) - {"deployment", "owner", "window", "sequence"}
            if key_extra:
                raise ValueError(f"unexpected fields in key: {sorted(key_extra)}")
            key = OperationKey(
                deployment=str(raw_key["deployment"]),
                owner=str(raw_key["owner"]),
                window=_require_nonneg_int(raw_key["window"], "key.window"),
                sequence=_require_nonneg_int(raw_key["sequence"], "key.sequence"),
            )
            raw_digest = data.get("diff_digest")
            diff_digest = (
                None
                if raw_digest is None
                else list(_parse_u8_array(raw_digest, field_name="diff_digest", expected_len=32))
            )
            return cls(
                session=str(data["session"]),
                promote_key=str(data["promote_key"]),
                key=key,
                state=str(data["state"]),
                winner_branch_id=_require_nonneg_int(
                    data["winner_branch_id"], "winner_branch_id"
                ),
                winner_snapshot_id=_require_nonneg_int(
                    data["winner_snapshot_id"], "winner_snapshot_id"
                ),
                mode1_commit_version=_require_nonneg_int(
                    data["mode1_commit_version"], "mode1_commit_version"
                ),
                winner_pinned_mode2=_require_bool(
                    data["winner_pinned_mode2"], "winner_pinned_mode2"
                ),
                mode1_durable=_require_bool(data["mode1_durable"], "mode1_durable"),
                diff_digest=diff_digest,
                diff_bytes=_require_nonneg_int(data.get("diff_bytes", 0), "diff_bytes"),
                diff_applied=_require_bool(data.get("diff_applied", False), "diff_applied"),
            )
        except (KeyError, TypeError, ValueError) as exc:
            raise VeriNestProtocolError(f"malformed PublicPromoteView: {exc}", body=data) from exc

    def to_dict(self) -> dict[str, Any]:
        return {
            "session": self.session,
            "promote_key": self.promote_key,
            "key": self.key.to_dict(),
            "state": self.state,
            "winner_branch_id": self.winner_branch_id,
            "winner_snapshot_id": self.winner_snapshot_id,
            "mode1_commit_version": self.mode1_commit_version,
            "winner_pinned_mode2": self.winner_pinned_mode2,
            "mode1_durable": self.mode1_durable,
            "diff_digest": list(self.diff_digest) if self.diff_digest is not None else None,
            "diff_bytes": self.diff_bytes,
            "diff_applied": self.diff_applied,
        }


@dataclass(frozen=True)
class SandboxSummary:
    """Item returned by ``GET /v2/sandboxes``."""

    template_id: str
    sandbox_id: str
    client_id: str
    metadata: dict[str, str]
    started_at: str
    end_at: str
    envd_version: str
    cpu_count: int
    memory_mb: int
    disk_size_mb: int
    state: str
    volume_mounts: list[dict[str, str]] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> SandboxSummary:
        return cls(
            template_id=str(data["templateID"]),
            sandbox_id=str(data["sandboxID"]),
            client_id=str(data["clientID"]),
            metadata=dict(data.get("metadata") or {}),
            started_at=str(data["startedAt"]),
            end_at=str(data["endAt"]),
            envd_version=str(data["envdVersion"]),
            cpu_count=int(data["cpuCount"]),
            memory_mb=int(data["memoryMB"]),
            disk_size_mb=int(data["diskSizeMB"]),
            state=str(data["state"]),
            volume_mounts=list(data.get("volumeMounts") or []),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "templateID": self.template_id,
            "sandboxID": self.sandbox_id,
            "clientID": self.client_id,
            "metadata": self.metadata,
            "startedAt": self.started_at,
            "endAt": self.end_at,
            "envdVersion": self.envd_version,
            "cpuCount": self.cpu_count,
            "memoryMB": self.memory_mb,
            "diskSizeMB": self.disk_size_mb,
            "state": self.state,
            "volumeMounts": self.volume_mounts,
        }


@dataclass(frozen=True)
class ExecResult:
    """Completed command execution output from envd ``/process.Process/Start``."""

    stdout: str
    stderr: str
    exit_code: int
    pid: int | None = None
    exited: bool = True
    status: str = ""
    error: str | None = None

    def to_dict(self) -> dict[str, Any]:
        return {
            "stdout": self.stdout,
            "stderr": self.stderr,
            "exit_code": self.exit_code,
            "pid": self.pid,
            "exited": self.exited,
            "status": self.status,
            "error": self.error,
        }


def _decode_error_body(raw: bytes) -> tuple[Any, str | None, str | None]:
    """Extract parsed JSON body, message, and optional ``reason`` field."""
    if not raw:
        return None, None, None
    try:
        parsed = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        text = raw.decode("utf-8", errors="replace").strip()
        return text or None, text or None, None
    if isinstance(parsed, dict):
        message = parsed.get("message")
        reason = parsed.get("reason")
        return (
            parsed,
            str(message) if message is not None else None,
            str(reason) if isinstance(reason, str) and reason else None,
        )
    return parsed, None, None


def classify_http_error(
    status: int,
    raw_body: bytes,
    *,
    method: str,
    path: str,
) -> VeriNestError:
    """Map HTTP status and VeriNest/PR-1 JSON error payloads to typed exceptions."""
    parsed, server_message, reason = _decode_error_body(raw_body)
    suffix = f" ({server_message})" if server_message else ""
    reason_suffix = f" [reason={reason}]" if reason else ""
    prefix = f"HTTP {status} for {method} {path}{reason_suffix}{suffix}"

    if status in (401, 403):
        return VeriNestAuthError(
            f"{prefix}: check X-API-Key or sandbox X-Access-Token credentials",
            status_code=status,
            reason=reason,
            body=parsed,
        )
    if status == 404:
        return VeriNestNotFoundError(
            f"{prefix}: resource not found or belongs to another owner",
            status_code=status,
            reason=reason,
            body=parsed,
        )
    if status == 409:
        return VeriNestConflictError(
            f"{prefix}: version conflict, incompatible lifecycle phase, or altered replay",
            status_code=status,
            reason=reason,
            body=parsed,
        )
    if status == 429:
        if reason == "request_admission_limit":
            return VeriNestAdmissionLimitError(
                f"{prefix}: transient request admission concurrency limit reached",
                status_code=429,
                reason=reason,
                body=parsed,
            )
        if reason == "capacity_exhausted":
            return VeriNestCapacityError(
                f"{prefix}: cluster or tenant quota / physical slot capacity exhausted",
                status_code=429,
                reason=reason,
                body=parsed,
            )
        return VeriNestRateLimitError(
            f"{prefix}: rate or capacity limit reached (server did not specify reason)",
            status_code=429,
            reason=reason,
            body=parsed,
        )
    if status == 503:
        return VeriNestUnavailableError(
            f"{prefix}: service temporarily unavailable or busy",
            status_code=503,
            reason=reason,
            body=parsed,
        )
    if status == 400:
        return VeriNestProtocolError(
            f"{prefix}: invalid request parameters or schema rejection",
            status_code=400,
            reason=reason,
            body=parsed,
        )
    if status >= 500:
        return VeriNestProtocolError(
            f"{prefix}: server error or outcome unknown; query the original operation key before retrying",
            status_code=status,
            reason=reason,
            body=parsed,
        )
    return VeriNestError(prefix, status_code=status, reason=reason, body=parsed)


def encode_connect_frame(payload: dict[str, Any], *, flags: int = CONNECT_FLAG_DATA) -> bytes:
    """Encode one Connect streaming envelope (1-byte flags + 4-byte BE length + JSON)."""
    raw = json.dumps(payload, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    return struct.pack(">BI", flags, len(raw)) + raw


def decode_connect_frames(data: bytes) -> list[tuple[int, dict[str, Any]]]:
    """Decode a complete Connect streaming response body into ``(flags, json_obj)`` frames."""
    frames: list[tuple[int, dict[str, Any]]] = []
    offset = 0
    total = len(data)
    while offset < total:
        if total - offset < 5:
            raise VeriNestProtocolError(
                f"truncated ConnectRPC frame header ({total - offset} trailing bytes)"
            )
        flags, length = struct.unpack_from(">BI", data, offset)
        offset += 5
        if flags & CONNECT_FLAG_COMPRESSED:
            raise VeriNestProtocolError(
                f"unsupported compressed ConnectRPC frame (flags=0x{flags:02x})"
            )
        if offset + length > total:
            raise VeriNestProtocolError(
                f"truncated ConnectRPC frame payload: expected {length} bytes, got {total - offset}"
            )
        payload_bytes = data[offset : offset + length]
        offset += length
        if not payload_bytes:
            parsed: Any = {}
        else:
            try:
                parsed = json.loads(payload_bytes.decode("utf-8"))
            except (UnicodeDecodeError, json.JSONDecodeError) as exc:
                raise VeriNestProtocolError(f"invalid JSON in ConnectRPC frame: {exc}") from exc
        if not isinstance(parsed, dict):
            raise VeriNestProtocolError("ConnectRPC frame payload must be a JSON object")
        frames.append((flags, parsed))
    return frames


def parse_process_start_stream(data: bytes) -> ExecResult:
    """Parse ConnectRPC ``/process.Process/Start`` response frames into an ``ExecResult``."""
    frames = decode_connect_frames(data)
    pid: int | None = None
    stdout_parts: list[bytes] = []
    stderr_parts: list[bytes] = []
    end_event: dict[str, Any] | None = None

    for flags, message in frames:
        if flags & CONNECT_FLAG_END_STREAM:
            err = message.get("error")
            if isinstance(err, dict):
                code = err.get("code", "unknown")
                detail = err.get("message") or code
                raise VeriNestExecError(
                    f"envd process stream error ({code}): {detail}",
                    reason=str(code),
                    body=err,
                )
            continue

        event = message.get("event")
        if not isinstance(event, dict):
            continue
        if "start" in event and isinstance(event["start"], dict):
            raw_pid = event["start"].get("pid")
            if isinstance(raw_pid, int):
                pid = raw_pid
        elif "data" in event and isinstance(event["data"], dict):
            data_event = event["data"]
            if "stdout" in data_event and isinstance(data_event["stdout"], str):
                stdout_parts.append(base64.b64decode(data_event["stdout"]))
            if "stderr" in data_event and isinstance(data_event["stderr"], str):
                stderr_parts.append(base64.b64decode(data_event["stderr"]))
            if "pty" in data_event and isinstance(data_event["pty"], str):
                stdout_parts.append(base64.b64decode(data_event["pty"]))
        elif "end" in event and isinstance(event["end"], dict):
            end_event = event["end"]

    if end_event is None:
        raise VeriNestProtocolError("command stream ended without an end event")

    stdout = b"".join(stdout_parts).decode("utf-8", errors="replace")
    stderr = b"".join(stderr_parts).decode("utf-8", errors="replace")
    raw_code = end_event.get("exitCode", end_event.get("exit_code", 0))
    exit_code = int(raw_code) if raw_code is not None else 0
    exited = bool(end_event.get("exited", exit_code >= 0))
    status = str(end_event.get("status") or "")
    error = end_event.get("error")
    return ExecResult(
        stdout=stdout,
        stderr=stderr,
        exit_code=exit_code,
        pid=pid,
        exited=exited,
        status=status,
        error=str(error) if error is not None else None,
    )


def encode_list_metadata(metadata: dict[str, str]) -> str:
    """Encode list metadata filter matching ``crates/shared/api/src/list.rs``.

    ``list.rs`` unescapes the outer value once, splits on ``&`` and ``=``, and
    then unescapes each key and value. Inner ``quote(..., safe='/')`` followed
    by outer ``quote(..., safe='')`` matches the pinned E2B SDK wire encoding.
    """
    parts = [
        f"{urllib.parse.quote(urllib.parse.quote(k, safe='/'), safe='')}="
        f"{urllib.parse.quote(urllib.parse.quote(v, safe='/'), safe='')}"
        for k, v in sorted(metadata.items())
    ]
    return "&".join(parts)


class WindowSequenceManager:
    """Thread-safe manager for ``(window, sequence)`` idempotency keys.

    A fresh ``window`` is fetched from ``GET /sandproof/lifecycle/request-window``
    and sequences monotonically increase (1, 2, 3, ...). Retries of an in-flight
    request MUST reuse the exact allocated ``(window, sequence)`` rather than
    calling :meth:`allocate` again.
    """

    def __init__(self) -> None:
        self._lock = threading.RLock()
        self._window: int | None = None
        self._next_sequence: int = 1
        self._observed_max: dict[int, int] = {}

    @property
    def current_window(self) -> int | None:
        with self._lock:
            return self._window

    @property
    def next_sequence(self) -> int:
        with self._lock:
            return self._next_sequence

    def set_window(self, window: int) -> int:
        if window <= 0:
            raise VeriNestProtocolError(f"request window must be positive, got {window}")
        with self._lock:
            observed_floor = self._observed_max.get(window, 0) + 1
            if self._window != window:
                self._window = window
                self._next_sequence = max(1, observed_floor)
            elif self._next_sequence < observed_floor:
                self._next_sequence = observed_floor
            return self._window

    def observe_operation(self, window: int, sequence: int) -> None:
        """Advance local sequence past an observed operation in ``window``.

        Records the high-water mark even before the active window is fetched so
        stateless CLI invocations (e.g. ``verinest pause`` followed by
        ``verinest resume``) never collide with the sandbox's previous sequence.
        """
        if window <= 0 or sequence <= 0:
            return
        with self._lock:
            prev = self._observed_max.get(window, 0)
            if sequence > prev:
                self._observed_max[window] = sequence
            if self._window == window and sequence >= self._next_sequence:
                self._next_sequence = sequence + 1

    def allocate(self, fetch_window: Callable[[], int]) -> tuple[int, int]:
        """Return ``(window, sequence)`` and advance sequence for the next request."""
        with self._lock:
            needs_fetch = self._window is None
        if needs_fetch:
            fetched = fetch_window()
            if fetched <= 0:
                raise VeriNestProtocolError(f"invalid request window {fetched}")
            self.set_window(fetched)
        with self._lock:
            assert self._window is not None
            window = self._window
            seq = self._next_sequence
            self._next_sequence += 1
            return window, seq

    def refresh_window(self, fetch_window: Callable[[], int]) -> int:
        """Re-query server window (resets sequence to 1 if window advanced)."""
        fetched = fetch_window()
        return self.set_window(fetched)


class HttpTransport:
    """Stdlib-only HTTP/1.1 transport with safe idempotent retry classification."""

    def __init__(
        self,
        base_url: str,
        *,
        timeout: float = 30.0,
        retry_config: RetryConfig | None = None,
        sleep: Callable[[float], None] = time.sleep,
        rand: Callable[[], float] = random.random,
    ) -> None:
        normalized = base_url.rstrip("/")
        parsed = urllib.parse.urlsplit(normalized)
        if parsed.scheme not in ("http", "https") or not parsed.netloc:
            raise ValueError(f"invalid VeriNest base_url: {base_url!r}")
        self.base_url = normalized
        self.timeout = timeout
        self.retry_config = retry_config or RetryConfig()
        self._sleep = sleep
        self._rand = rand
        # Bypass ambient HTTP_PROXY/HTTPS_PROXY so local loopback deployments work cleanly.
        self._opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def request_raw(
        self,
        method: str,
        path: str,
        *,
        headers: dict[str, str] | None = None,
        body: bytes | None = None,
        idempotent: bool = False,
        timeout: float | None = None,
    ) -> tuple[int, dict[str, str], bytes]:
        """Execute an HTTP request with bounded retry on retryable rejections.

        Retry rules:
        - HTTP ``429`` with ``reason == "request_admission_limit"`` is always safe to
          retry because the server's pre-dispatch concurrency gate rejected the call
          before executing side effects.
        - HTTP ``503`` (``Service Unavailable``) is retried only when
          ``idempotent=True`` (all ``GET``/``HEAD`` calls and ``(window, sequence)``-keyed
          lifecycle/branch/checkpoint mutations replaying the exact same payload).
        - HTTP ``429`` with ``reason == "capacity_exhausted"``, ``409``, ``401``,
          ``404``, ``400``, and ``500`` are NEVER retried automatically.
        """
        url = self.base_url + (path if path.startswith("/") else "/" + path)
        req_headers = dict(headers or {})
        effective_timeout = self.timeout if timeout is None else timeout

        attempt = 0
        while True:
            request = urllib.request.Request(
                url,
                data=body,
                headers=req_headers,
                method=method,
            )
            try:
                with self._opener.open(request, timeout=effective_timeout) as response:
                    status = int(response.status)
                    resp_headers = {k.lower(): v for k, v in response.headers.items()}
                    data = response.read()
                    return status, resp_headers, data
            except urllib.error.HTTPError as exc:
                status = int(exc.code)
                raw = exc.read()
                error = classify_http_error(status, raw, method=method, path=path)
            except TimeoutError as exc:
                raise VeriNestTimeoutError(
                    f"HTTP timeout for {method} {path} after {effective_timeout}s"
                ) from exc
            except urllib.error.URLError as exc:
                if isinstance(exc.reason, TimeoutError):
                    raise VeriNestTimeoutError(
                        f"HTTP timeout for {method} {path} after {effective_timeout}s"
                    ) from exc
                error = VeriNestUnavailableError(
                    f"connection error for {method} {path}: {exc.reason}"
                )

            retryable = isinstance(error, VeriNestAdmissionLimitError) or (
                idempotent and isinstance(error, VeriNestUnavailableError)
            )
            if not retryable or attempt >= self.retry_config.max_retries:
                raise error

            delay = self.retry_config.delay_for_attempt(attempt, rand=self._rand)
            attempt += 1
            self._sleep(delay)

    def request_json(
        self,
        method: str,
        path: str,
        *,
        headers: dict[str, str] | None = None,
        json_body: Any = None,
        idempotent: bool = False,
        expected_statuses: tuple[int, ...] = (200,),
        timeout: float | None = None,
    ) -> tuple[int, dict[str, str], Any]:
        req_headers = dict(headers or {})
        raw_body: bytes | None = None
        if json_body is not None:
            raw_body = json.dumps(
                json_body, separators=(",", ":"), ensure_ascii=False
            ).encode("utf-8")
            req_headers.setdefault("Content-Type", "application/json")
        status, resp_headers, data = self.request_raw(
            method,
            path,
            headers=req_headers,
            body=raw_body,
            idempotent=idempotent,
            timeout=timeout,
        )
        if status not in expected_statuses:
            raise VeriNestProtocolError(
                f"unexpected HTTP {status} for {method} {path} (expected {expected_statuses})",
                status_code=status,
                body=data.decode("utf-8", errors="replace"),
            )
        if status == 204 or not data:
            return status, resp_headers, None
        try:
            decoded = json.loads(data.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise VeriNestProtocolError(
                f"invalid JSON response for {method} {path}: {exc}",
                status_code=status,
            ) from exc
        return status, resp_headers, decoded


def poll_until(
    step: Callable[[], tuple[bool, T | None]],
    *,
    timeout_s: float,
    interval_s: float = 0.1,
    max_interval_s: float = 1.0,
    description: str = "operation",
    clock: Callable[[], float] = time.monotonic,
    sleep: Callable[[float], None] = time.sleep,
) -> T:
    """Poll ``step()`` until ``(True, value)`` or ``timeout_s`` elapses."""
    if timeout_s <= 0:
        raise ValueError("timeout_s must be positive")
    deadline = clock() + timeout_s
    delay = max(0.001, interval_s)
    while True:
        try:
            done, value = step()
        except (VeriNestUnavailableError, VeriNestAdmissionLimitError):
            done, value = False, None
        if done:
            return value  # type: ignore[return-value]
        remaining = deadline - clock()
        if remaining <= 0:
            raise VeriNestTimeoutError(f"timed out waiting for {description} after {timeout_s}s")
        sleep(min(delay, remaining))
        delay = min(max_interval_s, delay * 1.5)
