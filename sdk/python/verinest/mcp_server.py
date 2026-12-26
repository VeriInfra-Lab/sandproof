"""Native JSON-RPC 2.0 stdio MCP server for VeriNest.

Exposes Mode 1 sandbox lifecycle/data operations and Mode 2 speculative
branching/promotion over newline-delimited JSON-RPC 2.0 on stdin/stdout.
All diagnostics go strictly to stderr so stdout remains valid JSON-RPC.
"""

from __future__ import annotations

import json
import sys
from typing import Any, TextIO

from .client import BranchHandle, VeriNestClient, Sandbox, SpeculativeBatch
from .protocol import PromoteDiffManifest, VeriNestError, VeriNestNotFoundError

MCP_PROTOCOL_VERSION = "2024-11-05"
SUPPORTED_PROTOCOL_VERSIONS = ("2025-03-26", "2024-11-05")
SERVER_INFO = {"name": "verinest", "version": "0.3.0"}

TOOL_DEFINITIONS: list[dict[str, Any]] = [
    {
        "name": "sandbox_create",
        "description": (
            "Create a new VeriNest microVM sandbox and optionally bind it to a "
            "logical name (defaults to 'default' when omitted)."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "template": {"type": "string", "default": "base"},
                "timeout": {"type": "integer", "minimum": 1},
                "allow_internet_access": {"type": "boolean"},
                "metadata": {
                    "type": "object",
                    "additionalProperties": {"type": "string"},
                },
                "env_vars": {
                    "type": "object",
                    "additionalProperties": {"type": "string"},
                },
                "name": {
                    "type": "string",
                    "description": "Optional logical alias to reuse across tool calls.",
                },
            },
            "additionalProperties": False,
        },
    },
    {
        "name": "sandbox_exec",
        "description": (
            "Execute a shell command inside a VeriNest sandbox (or branch). "
            "If sandbox_id is omitted, reuses the named/default sandbox or auto-creates one."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "command": {"type": "string"},
                "sandbox_id": {"type": "string"},
                "name": {"type": "string"},
                "cwd": {"type": "string"},
                "envs": {
                    "type": "object",
                    "additionalProperties": {"type": "string"},
                },
                "user": {"type": "string"},
                "timeout": {"type": "number", "minimum": 0.1},
            },
            "required": ["command"],
            "additionalProperties": False,
        },
    },
    {
        "name": "sandbox_read_file",
        "description": (
            "Read a UTF-8 text file from a VeriNest sandbox (or branch). "
            "Auto-creates or reuses the named/default sandbox when sandbox_id is omitted."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string"},
                "sandbox_id": {"type": "string"},
                "name": {"type": "string"},
                "user": {"type": "string"},
            },
            "required": ["path"],
            "additionalProperties": False,
        },
    },
    {
        "name": "sandbox_write_file",
        "description": (
            "Write UTF-8 text content to a file inside a VeriNest sandbox (or branch). "
            "Auto-creates or reuses the named/default sandbox when sandbox_id is omitted."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string"},
                "content": {"type": "string"},
                "sandbox_id": {"type": "string"},
                "name": {"type": "string"},
                "user": {"type": "string"},
            },
            "required": ["path", "content"],
            "additionalProperties": False,
        },
    },
    {
        "name": "sandbox_pause",
        "description": (
            "Persistently pause (unload) a sandbox, snapshotting full RAM and disk "
            "state so it survives host restarts and SIGKILL."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "sandbox_id": {"type": "string"},
                "name": {"type": "string"},
                "wait": {"type": "boolean", "default": True},
            },
            "additionalProperties": False,
        },
    },
    {
        "name": "sandbox_resume",
        "description": (
            "Resume a previously paused (unloaded) sandbox with full RAM/process "
            "and disk state intact and refresh its data access token."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "sandbox_id": {"type": "string"},
                "name": {"type": "string"},
                "wait": {"type": "boolean", "default": True},
            },
            "additionalProperties": False,
        },
    },
    {
        "name": "sandbox_destroy",
        "description": "Destroy a VeriNest sandbox (or close a branch) and release its resources.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sandbox_id": {"type": "string"},
                "name": {"type": "string"},
                "wait": {"type": "boolean", "default": True},
            },
            "additionalProperties": False,
        },
    },
    {
        "name": "sandbox_status",
        "description": (
            "Inspect authoritative lifecycle status for a sandbox, or return cluster "
            "readiness (/sandproof/readyz) and tracked sandboxes when no sandbox is specified."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "sandbox_id": {"type": "string"},
                "name": {"type": "string"},
            },
            "additionalProperties": False,
        },
    },
    {
        "name": "sandbox_branch_speculate",
        "description": (
            "Mode 2: spawn N speculative branches from a running parent sandbox "
            "using the server's branch-batches extension."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "count": {"type": "integer", "minimum": 1, "maximum": 64},
                "sandbox_id": {"type": "string"},
                "name": {"type": "string"},
                "checkpoint": {"type": "string", "default": "default"},
                "batch_name": {"type": "string"},
            },
            "required": ["count"],
            "additionalProperties": False,
        },
    },
    {
        "name": "sandbox_promote",
        "description": (
            "Mode 2: promote a winning branch from a speculative batch and cleanly "
            "close losing sibling branches."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "winner_branch_id": {"type": "string"},
                "batch_id": {"type": "string"},
                "batch_name": {"type": "string"},
                "close_losers": {"type": "boolean", "default": True},
                "restore_parent": {"type": "boolean", "default": False},
            },
            "required": ["winner_branch_id"],
            "additionalProperties": False,
        },
    },
    {
        "name": "verinest_promote",
        "description": (
            "Mode 2 -> Mode 1: durably promote a winning branch/snapshot into a "
            "Mode 1 sandbox with an optional canonical PromoteDiffManifest."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "sandbox_id": {"type": "string"},
                "name": {"type": "string"},
                "winner_branch_id": {"type": "integer", "minimum": 1},
                "winner_snapshot_id": {"type": "integer", "minimum": 1},
                "expected_accepted_version": {"type": "integer", "minimum": 1},
                "diff_manifest": {"type": "object"},
                "window": {"type": "integer", "minimum": 1},
                "sequence": {"type": "integer", "minimum": 1},
            },
            "required": ["winner_branch_id", "winner_snapshot_id"],
            "additionalProperties": False,
        },
    },
]


def _jsonrpc_result(req_id: Any, result: Any) -> dict[str, Any]:
    return {"jsonrpc": "2.0", "id": req_id, "result": result}


def _jsonrpc_error(req_id: Any, code: int, message: str, data: Any = None) -> dict[str, Any]:
    err: dict[str, Any] = {"code": code, "message": message}
    if data is not None:
        err["data"] = data
    return {"jsonrpc": "2.0", "id": req_id, "error": err}


class VeriNestMcpServer:
    """Stateful native stdio MCP server wrapping a :class:`VeriNestClient`."""

    def __init__(
        self,
        client: VeriNestClient,
        *,
        default_template: str = "base",
        default_name: str = "default",
        auto_create: bool = True,
        stdin: TextIO | None = None,
        stdout: TextIO | None = None,
        stderr: TextIO | None = None,
    ) -> None:
        self.client = client
        self.default_template = default_template
        self.default_name = default_name
        self.auto_create = auto_create
        self.stdin = stdin if stdin is not None else sys.stdin
        self.stdout = stdout if stdout is not None else sys.stdout
        self.stderr = stderr if stderr is not None else sys.stderr

        self._initialized = False
        self._named_sandboxes: dict[str, Sandbox] = {}
        self._sandboxes_by_id: dict[str, Sandbox] = {}
        self._batches: dict[str, SpeculativeBatch] = {}
        self._named_batches: dict[str, str] = {}
        self._last_batch_id: str | None = None

    def _register_sandbox(self, sandbox: Sandbox, *, name: str | None = None) -> None:
        self._sandboxes_by_id[sandbox.sandbox_id] = sandbox
        if name:
            self._named_sandboxes[name] = sandbox

    def _resolve_sandbox(
        self,
        *,
        sandbox_id: str | None,
        name: str | None,
        allow_auto_create: bool,
    ) -> Sandbox:
        if sandbox_id:
            cached = self._sandboxes_by_id.get(sandbox_id)
            if cached is not None:
                return cached
            sb = self.client.connect(sandbox_id)
            self._register_sandbox(sb)
            return sb

        alias = name or self.default_name
        existing = self._named_sandboxes.get(alias)
        if existing is not None and existing.phase not in ("cleaned", "terminating"):
            return existing

        if allow_auto_create and self.auto_create:
            sb = self.client.create(template=self.default_template)
            self._register_sandbox(sb, name=alias)
            return sb

        raise VeriNestNotFoundError(
            f"no active sandbox bound to name {alias!r}; call sandbox_create or pass sandbox_id"
        )

    def _resolve_batch(
        self,
        *,
        batch_id: str | None,
        batch_name: str | None,
        winner_branch_id: str,
    ) -> SpeculativeBatch:
        if batch_id and batch_id in self._batches:
            return self._batches[batch_id]
        if batch_name and batch_name in self._named_batches:
            resolved_id = self._named_batches[batch_name]
            if resolved_id in self._batches:
                return self._batches[resolved_id]
        for batch in self._batches.values():
            if any(b.sandbox_id == winner_branch_id for b in batch.branches):
                return batch
        if self._last_batch_id and self._last_batch_id in self._batches:
            return self._batches[self._last_batch_id]
        raise VeriNestNotFoundError(
            f"no speculative batch found containing branch {winner_branch_id!r}"
        )

    def _call_tool(self, name: str, args: dict[str, Any]) -> dict[str, Any]:
        if name == "sandbox_create":
            sb = self.client.create(
                template=str(args.get("template") or self.default_template),
                timeout=args.get("timeout"),
                allow_internet_access=bool(args.get("allow_internet_access", False)),
                metadata=args.get("metadata"),
                env_vars=args.get("env_vars"),
            )
            alias = str(args.get("name") or self.default_name)
            self._register_sandbox(sb, name=alias)
            return {"name": alias, **sb.to_dict()}

        if name == "sandbox_exec":
            command = args.get("command")
            if not isinstance(command, str) or not command:
                raise ValueError("sandbox_exec requires a non-empty string 'command'")
            sb = self._resolve_sandbox(
                sandbox_id=args.get("sandbox_id"),
                name=args.get("name"),
                allow_auto_create=True,
            )
            res = sb.exec(
                command,
                cwd=args.get("cwd"),
                envs=args.get("envs"),
                user=args.get("user"),
                timeout=args.get("timeout"),
            )
            return {"sandbox_id": sb.sandbox_id, **res.to_dict()}

        if name == "sandbox_read_file":
            path = args.get("path")
            if not isinstance(path, str) or not path:
                raise ValueError("sandbox_read_file requires a non-empty string 'path'")
            sb = self._resolve_sandbox(
                sandbox_id=args.get("sandbox_id"),
                name=args.get("name"),
                allow_auto_create=True,
            )
            content = sb.read_file(path, user=args.get("user"), binary=False)
            return {"sandbox_id": sb.sandbox_id, "path": path, "content": content}

        if name == "sandbox_write_file":
            path = args.get("path")
            content = args.get("content")
            if not isinstance(path, str) or not path:
                raise ValueError("sandbox_write_file requires a non-empty string 'path'")
            if not isinstance(content, str):
                raise ValueError("sandbox_write_file requires a string 'content'")
            sb = self._resolve_sandbox(
                sandbox_id=args.get("sandbox_id"),
                name=args.get("name"),
                allow_auto_create=True,
            )
            entries = sb.write_file(path, content, user=args.get("user"))
            return {"sandbox_id": sb.sandbox_id, "path": path, "written": entries}

        if name == "sandbox_pause":
            sb = self._resolve_sandbox(
                sandbox_id=args.get("sandbox_id"),
                name=args.get("name"),
                allow_auto_create=False,
            )
            view = sb.pause(wait=bool(args.get("wait", True)))
            return view.to_dict()

        if name == "sandbox_resume":
            sb = self._resolve_sandbox(
                sandbox_id=args.get("sandbox_id"),
                name=args.get("name"),
                allow_auto_create=False,
            )
            sb.resume(wait=bool(args.get("wait", True)))
            return sb.to_dict()

        if name == "sandbox_destroy":
            sb = self._resolve_sandbox(
                sandbox_id=args.get("sandbox_id"),
                name=args.get("name"),
                allow_auto_create=False,
            )
            result = sb.destroy(wait=bool(args.get("wait", True)))
            self._sandboxes_by_id.pop(sb.sandbox_id, None)
            for alias, handle in list(self._named_sandboxes.items()):
                if handle.sandbox_id == sb.sandbox_id:
                    self._named_sandboxes.pop(alias, None)
            return (
                result.to_dict()
                if result is not None
                else {"sandbox_id": sb.sandbox_id, "phase": "cleaned"}
            )

        if name == "sandbox_status":
            sandbox_id = args.get("sandbox_id")
            alias = args.get("name")
            if sandbox_id or alias:
                sb = self._resolve_sandbox(
                    sandbox_id=sandbox_id,
                    name=alias,
                    allow_auto_create=False,
                )
                return sb.status().to_dict()
            default_sb = self._named_sandboxes.get(self.default_name)
            payload: dict[str, Any] = {
                "tracked_sandboxes": {
                    k: v.sandbox_id for k, v in self._named_sandboxes.items()
                }
            }
            if default_sb is not None:
                payload["default_sandbox"] = default_sb.status().to_dict()
            try:
                payload["readyz"] = self.client.readyz().to_dict()
            except VeriNestError as exc:
                payload["readyz_error"] = str(exc)
            return payload

        if name == "sandbox_branch_speculate":
            count = args.get("count")
            if not isinstance(count, int) or count <= 0:
                raise ValueError("sandbox_branch_speculate requires positive integer 'count'")
            sb = self._resolve_sandbox(
                sandbox_id=args.get("sandbox_id"),
                name=args.get("name"),
                allow_auto_create=False,
            )
            checkpoint = str(args.get("checkpoint") or "default")
            batch = sb.speculate(count=count, checkpoint=checkpoint)
            self._batches[batch.batch_id] = batch
            self._last_batch_id = batch.batch_id
            batch_name = args.get("batch_name")
            if isinstance(batch_name, str) and batch_name:
                self._named_batches[batch_name] = batch.batch_id
            for branch in batch.branches:
                self._register_sandbox(branch)
            return batch.to_dict()

        if name == "sandbox_promote":
            winner_id = args.get("winner_branch_id")
            if not isinstance(winner_id, str) or not winner_id:
                raise ValueError("sandbox_promote requires non-empty 'winner_branch_id'")
            batch = self._resolve_batch(
                batch_id=args.get("batch_id"),
                batch_name=args.get("batch_name"),
                winner_branch_id=winner_id,
            )
            result = batch.promote(
                winner_id,
                close_losers=bool(args.get("close_losers", True)),
                restore_parent=bool(args.get("restore_parent", False)),
            )
            for closed_id in result.closed_branches:
                self._sandboxes_by_id.pop(closed_id, None)
            if isinstance(result.winner, BranchHandle):
                self._register_sandbox(result.winner)
            return result.to_dict()

        if name == "verinest_promote":
            winner_branch_id = args.get("winner_branch_id")
            winner_snapshot_id = args.get("winner_snapshot_id")
            if (
                isinstance(winner_branch_id, bool)
                or not isinstance(winner_branch_id, int)
                or winner_branch_id <= 0
            ):
                raise ValueError(
                    "verinest_promote requires positive integer 'winner_branch_id'"
                )
            if (
                isinstance(winner_snapshot_id, bool)
                or not isinstance(winner_snapshot_id, int)
                or winner_snapshot_id <= 0
            ):
                raise ValueError(
                    "verinest_promote requires positive integer 'winner_snapshot_id'"
                )
            expected_version = args.get("expected_accepted_version")
            if expected_version is not None and (
                isinstance(expected_version, bool)
                or not isinstance(expected_version, int)
                or expected_version <= 0
            ):
                raise ValueError(
                    "verinest_promote 'expected_accepted_version' must be a positive integer"
                )
            window = args.get("window")
            sequence = args.get("sequence")
            if (window is None) != (sequence is None):
                raise ValueError(
                    "verinest_promote 'window' and 'sequence' must both be provided or both omitted"
                )
            if window is not None and (
                isinstance(window, bool) or not isinstance(window, int) or window <= 0
            ):
                raise ValueError("verinest_promote 'window' must be a positive integer")
            if sequence is not None and (
                isinstance(sequence, bool) or not isinstance(sequence, int) or sequence <= 0
            ):
                raise ValueError("verinest_promote 'sequence' must be a positive integer")
            raw_manifest = args.get("diff_manifest")
            manifest = (
                PromoteDiffManifest.from_dict(raw_manifest)
                if raw_manifest is not None
                else None
            )
            sb = self._resolve_sandbox(
                sandbox_id=args.get("sandbox_id"),
                name=args.get("name"),
                allow_auto_create=False,
            )
            view = sb.promote(
                winner_branch_id=winner_branch_id,
                winner_snapshot_id=winner_snapshot_id,
                diff_manifest=manifest,
                expected_accepted_version=expected_version,
                window=window,
                sequence=sequence,
            )
            return view.to_dict()

        raise KeyError(f"unknown tool: {name}")

    def handle_message(self, raw_line: str) -> dict[str, Any] | None:
        """Process a single JSON-RPC 2.0 line and return the response dict (or None for notifications)."""
        try:
            message = json.loads(raw_line)
        except json.JSONDecodeError as exc:
            return _jsonrpc_error(None, -32700, f"Parse error: {exc}")

        if not isinstance(message, dict) or message.get("jsonrpc") != "2.0":
            req_id = message.get("id") if isinstance(message, dict) else None
            return _jsonrpc_error(req_id, -32600, "Invalid Request: expected JSON-RPC 2.0 object")

        method = message.get("method")
        if not isinstance(method, str) or not method:
            return _jsonrpc_error(message.get("id"), -32600, "Invalid Request: missing method")

        is_notification = "id" not in message
        req_id = message.get("id")
        params = message.get("params")
        if params is None:
            params = {}
        if not isinstance(params, dict):
            if is_notification:
                return None
            return _jsonrpc_error(req_id, -32602, "Invalid params: expected JSON object")

        if method == "notifications/initialized" or method.startswith("notifications/"):
            if method == "notifications/initialized":
                self._initialized = True
            return None

        if is_notification:
            return None

        if method == "initialize":
            client_version = params.get("protocolVersion")
            chosen = (
                client_version
                if isinstance(client_version, str) and client_version in SUPPORTED_PROTOCOL_VERSIONS
                else MCP_PROTOCOL_VERSION
            )
            self._initialized = True
            return _jsonrpc_result(
                req_id,
                {
                    "protocolVersion": chosen,
                    "capabilities": {
                        "tools": {"listChanged": False},
                    },
                    "serverInfo": dict(SERVER_INFO),
                },
            )

        if method == "ping":
            return _jsonrpc_result(req_id, {})

        if method == "tools/list":
            return _jsonrpc_result(req_id, {"tools": TOOL_DEFINITIONS})

        if method == "tools/call":
            tool_name = params.get("name")
            arguments = params.get("arguments")
            if not isinstance(tool_name, str) or not tool_name:
                return _jsonrpc_error(req_id, -32602, "Invalid params: tools/call requires 'name'")
            if arguments is None:
                arguments = {}
            if not isinstance(arguments, dict):
                return _jsonrpc_error(
                    req_id, -32602, "Invalid params: tools/call 'arguments' must be an object"
                )
            try:
                payload = self._call_tool(tool_name, arguments)
            except KeyError as exc:
                return _jsonrpc_error(req_id, -32602, str(exc))
            except (VeriNestError, ValueError) as exc:
                error_payload: dict[str, Any] = {
                    "error": type(exc).__name__,
                    "message": str(exc),
                }
                if isinstance(exc, VeriNestError):
                    if exc.status_code is not None:
                        error_payload["status_code"] = exc.status_code
                    if exc.reason is not None:
                        error_payload["reason"] = exc.reason
                return _jsonrpc_result(
                    req_id,
                    {
                        "content": [
                            {"type": "text", "text": json.dumps(error_payload, indent=2)}
                        ],
                        "structuredContent": error_payload,
                        "isError": True,
                    },
                )
            return _jsonrpc_result(
                req_id,
                {
                    "content": [{"type": "text", "text": json.dumps(payload, indent=2)}],
                    "structuredContent": payload,
                    "isError": False,
                },
            )

        return _jsonrpc_error(req_id, -32601, f"Method not found: {method}")

    def serve_forever(self) -> int:
        """Read newline-delimited JSON-RPC 2.0 requests from stdin until EOF."""
        for raw_line in self.stdin:
            stripped = raw_line.strip()
            if not stripped:
                continue
            response = self.handle_message(stripped)
            if response is not None:
                self.stdout.write(json.dumps(response, separators=(",", ":")) + "\n")
                self.stdout.flush()
        return 0
