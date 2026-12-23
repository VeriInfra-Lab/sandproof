"""Unit tests for VeriNest HTTP protocol, idempotency, retries, readyz, and Mode 2 branching."""

from __future__ import annotations

import base64
import contextlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
from pathlib import Path
import sys
import threading
import unittest
from urllib.parse import parse_qs, urlsplit

_SDK_ROOT = Path(__file__).resolve().parents[1]
if str(_SDK_ROOT) not in sys.path:
    sys.path.insert(0, str(_SDK_ROOT))

from verinest import (  # noqa: E402
    VeriNestAdmissionLimitError,
    VeriNestAuthError,
    VeriNestCapacityError,
    VeriNestClient,
    VeriNestConflictError,
    VeriNestExecError,
    VeriNestNotFoundError,
    VeriNestProtocolError,
    VeriNestRateLimitError,
    VeriNestUnavailableError,
    VeriNestUnsupportedError,
    RetryConfig,
)
from verinest.cli import main as cli_main  # noqa: E402
from verinest.protocol import (  # noqa: E402
    CONNECT_FLAG_DATA,
    CONNECT_FLAG_END_STREAM,
    decode_connect_frames,
    encode_connect_frame,
    encode_list_metadata,
)

TEST_API_KEY = "verinest-unit-test-api-key-000000000001"


class MockVeriNestState:
    """In-memory state machine faithfully mimicking sandproof-center + envd wire contracts."""

    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.window: int | None = 1
        self.requests: list[dict] = []
        self.sessions: dict[str, dict] = {}
        self.operations: dict[tuple[int, int], dict] = {}
        self.branch_batches: dict[tuple[str, int, int], dict] = {}
        self.branches: dict[str, dict] = {}
        self.checkpoints: dict[str, dict] = {}
        self.checkpoint_ops: dict[tuple[int, int], dict] = {}
        self.files: dict[tuple[str, str], bytes] = {}
        self.token_to_sandbox: dict[str, str] = {}

        # Fault injection queues: list of (status, body_dict_or_bytes) keyed by (method, path)
        self.injected_errors: dict[tuple[str, str], list[tuple[int, object]]] = {}
        self.enable_readyz = True
        self.readyz_templates: list[str] | None = ["base-r1"]
        self.readyz_template_countdown = 0
        self.enable_branching = True
        self.enable_checkpoint = True
        self.next_sb_num = 1
        self.next_branch_num = 1
        self.next_ckpt_num = 1
        self.next_token_num = 1
        self.poll_countdown: dict[str, int] = {}
        self.branch_poll_countdown: dict[tuple[str, int, int], int] = {}
        self.exec_exit_code = 0
        self.exec_stdout = b"hello from verinest\n"
        self.exec_stderr = b""
        self.truncate_exec = False
        self.omit_exec_end = False

    def new_token(self, sandbox_id: str) -> str:
        tok = f"tok-{sandbox_id}-{self.next_token_num}"
        self.next_token_num += 1
        self.token_to_sandbox[tok] = sandbox_id
        return tok


def make_handler(state: MockVeriNestState):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_args):
            pass

        def _send_json(self, status: int, payload: object, extra_headers: dict[str, str] | None = None):
            raw = b"" if status == 204 else json.dumps(payload).encode("utf-8")
            self.send_response(status)
            if status != 204:
                self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            for k, v in (extra_headers or {}).items():
                self.send_header(k, v)
            self.end_headers()
            if raw:
                self.wfile.write(raw)

        def _send_bytes(self, status: int, data: bytes, content_type: str = "application/octet-stream"):
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            if data:
                self.wfile.write(data)

        def _require_api_key(self) -> bool:
            if self.headers.get("X-API-Key") != TEST_API_KEY:
                self._send_json(401, {"code": 401, "message": "Unauthorized"})
                return False
            return True

        def _require_access_token(self) -> str | None:
            tok = self.headers.get("X-Access-Token")
            if not tok or tok not in state.token_to_sandbox:
                self._send_json(401, {"code": 401, "message": "Unauthorized"})
                return None
            return state.token_to_sandbox[tok]

        def _dispatch(self, method: str):
            length = int(self.headers.get("Content-Length") or 0)
            raw_body = self.rfile.read(length) if length else b""
            parsed_url = urlsplit(self.path)
            path = parsed_url.path
            query = parse_qs(parsed_url.query)

            with state.lock:
                state.requests.append(
                    {
                        "method": method,
                        "path": path,
                        "query": query,
                        "headers": {k.lower(): v for k, v in self.headers.items()},
                        "body": raw_body,
                    }
                )
                queue = state.injected_errors.get((method, path))
                if queue:
                    code, payload = queue.pop(0)
                    if isinstance(payload, bytes):
                        self._send_bytes(code, payload, "application/json")
                    else:
                        self._send_json(code, payload)
                    return

            # --- Data plane routes (X-Access-Token) ---
            if path == "/health" and method == "GET":
                if self._require_access_token() is None:
                    return
                self._send_json(204, None)
                return

            if path == "/files":
                sb_id = self._require_access_token()
                if sb_id is None:
                    return
                file_path = query.get("path", [""])[0]
                if method == "POST":
                    with state.lock:
                        state.files[(sb_id, file_path)] = raw_body
                    self._send_json(
                        200,
                        [{"name": file_path.rsplit("/", 1)[-1], "path": file_path, "type": "file"}],
                    )
                    return
                if method == "GET":
                    with state.lock:
                        content = state.files.get((sb_id, file_path))
                    if content is None:
                        self._send_json(404, {"code": 404, "message": "Not Found"})
                        return
                    self._send_bytes(200, content, "application/octet-stream")
                    return

            if path == "/process.Process/Start" and method == "POST":
                sb_id = self._require_access_token()
                if sb_id is None:
                    return
                frames = decode_connect_frames(raw_body)
                req_obj = frames[0][1]
                cmd_args = req_obj["process"]["args"]
                out = bytearray()
                out.extend(encode_connect_frame({"event": {"start": {"pid": 4242}}}, flags=CONNECT_FLAG_DATA))
                stdout_bytes = state.exec_stdout if state.exec_stdout is not None else f"{sb_id}:{cmd_args[-1]}\n".encode()
                if stdout_bytes:
                    out.extend(
                        encode_connect_frame(
                            {"event": {"data": {"stdout": base64.b64encode(stdout_bytes).decode("ascii")}}},
                            flags=CONNECT_FLAG_DATA,
                        )
                    )
                if state.exec_stderr:
                    out.extend(
                        encode_connect_frame(
                            {"event": {"data": {"stderr": base64.b64encode(state.exec_stderr).decode("ascii")}}},
                            flags=CONNECT_FLAG_DATA,
                        )
                    )
                if state.truncate_exec:
                    self._send_bytes(200, bytes(out[:-3]), "application/connect+json")
                    return
                if not state.omit_exec_end:
                    end_obj = {"exited": True}
                    if state.exec_exit_code != 0:
                        end_obj["exitCode"] = state.exec_exit_code
                    out.extend(encode_connect_frame({"event": {"end": end_obj}}, flags=CONNECT_FLAG_DATA))
                out.extend(encode_connect_frame({}, flags=CONNECT_FLAG_END_STREAM))
                self._send_bytes(200, bytes(out), "application/connect+json")
                return

            # --- Management routes (X-API-Key) ---
            if not self._require_api_key():
                return

            if path == "/sandproof/readyz" and method == "GET":
                if not state.enable_readyz:
                    self._send_json(404, {"code": 404, "message": "Not Found"})
                    return
                node_payload: dict[str, object] = {
                    "node_id": "host-1",
                    "node_generation": 1,
                    "role": "runtime",
                    "mode": "accepting",
                    "healthy": True,
                    "healthy_until_ms": 1700000010000,
                    "retention_slots": 16,
                    "free": {
                        "instances": 4,
                        "cpu": 8,
                        "memory_bytes": 8589934592,
                        "disk_bytes": 42949672960,
                    },
                    "free_execution_slots": 4,
                    "limit": {
                        "instances": 4,
                        "cpu": 8,
                        "memory_bytes": 8589934592,
                        "disk_bytes": 42949672960,
                    },
                }
                with state.lock:
                    if state.readyz_template_countdown > 0:
                        state.readyz_template_countdown -= 1
                        node_payload["templates"] = []
                    elif state.readyz_templates is not None:
                        node_payload["templates"] = list(state.readyz_templates)
                self._send_json(
                    200,
                    {
                        "ready": True,
                        "observed_at_ms": 1700000000000,
                        "nodes": [node_payload],
                        "sandboxes": {
                            "starting": 0,
                            "running": sum(1 for s in state.sessions.values() if s["phase"] == "running"),
                            "pausing": 0,
                            "paused": sum(1 for s in state.sessions.values() if s["phase"] == "unloaded"),
                            "terminating": 0,
                            "active": sum(1 for s in state.sessions.values() if s["phase"] == "running"),
                            "total_retained": len(state.sessions),
                        },
                    },
                )
                return

            if path == "/sandproof/lifecycle/request-window" and method == "GET":
                self._send_json(200, {"window": state.window})
                return

            if path == "/v2/sandboxes" and method == "POST":
                body = json.loads(raw_body.decode("utf-8"))
                with state.lock:
                    sb_id = f"sb-{state.next_sb_num}"
                    state.next_sb_num += 1
                    tok = state.new_token(sb_id)
                    state.sessions[sb_id] = {
                        "session": sb_id,
                        "templateID": body["templateID"],
                        "phase": "running",
                        "version": 1,
                        "operation": {
                            "deployment": "dep-1",
                            "owner": "1",
                            "window": 2,
                            "sequence": state.next_sb_num,
                        },
                        "token": tok,
                        "metadata": body.get("metadata") or {},
                    }
                self._send_json(
                    201,
                    {
                        "templateID": body["templateID"],
                        "sandboxID": sb_id,
                        "clientID": "tenant-1",
                        "envdVersion": "0.9.0",
                        "envdAccessToken": tok,
                        "domain": "verinest.local",
                    },
                )
                return

            if path == "/v2/sandboxes" and method == "GET":
                items = [
                    {
                        "templateID": s["templateID"],
                        "sandboxID": s["session"],
                        "clientID": "tenant-1",
                        "metadata": s["metadata"],
                        "startedAt": "2026-12-22T00:00:00Z",
                        "endAt": "2026-12-22T01:00:00Z",
                        "envdVersion": "0.9.0",
                        "cpuCount": 1,
                        "memoryMB": 128,
                        "diskSizeMB": 1024,
                        "state": "running" if s["phase"] == "running" else "paused",
                        "volumeMounts": [],
                    }
                    for s in state.sessions.values()
                    if s["phase"] in ("running", "unloaded")
                ]
                self._send_json(
                    200,
                    items,
                    extra_headers={
                        "x-total-running": str(len(items)),
                        "x-next-token": "next-cursor-token",
                    },
                )
                return

            if path == "/sandproof/lifecycle/create" and method == "POST":
                body = json.loads(raw_body.decode("utf-8"))
                op_key = (body["window"], body["sequence"])
                with state.lock:
                    existing = state.operations.get(op_key)
                    if existing is not None:
                        if existing["body"] != body:
                            self._send_json(409, {"code": 409, "message": "Conflict"})
                            return
                        self._send_json(202, existing["acceptance"])
                        return
                    sb_id = f"sb-{state.next_sb_num}"
                    state.next_sb_num += 1
                    tok = state.new_token(sb_id)
                    key_obj = {
                        "deployment": "dep-1",
                        "owner": "1",
                        "window": body["window"],
                        "sequence": body["sequence"],
                    }
                    acceptance = {"session": sb_id, "key": key_obj, "accepted_version": 1}
                    state.sessions[sb_id] = {
                        "session": sb_id,
                        "templateID": body["parameters"]["template_revision"],
                        "phase": "creating",
                        "target_phase": "running",
                        "version": 1,
                        "operation": key_obj,
                        "token": tok,
                        "metadata": {},
                    }
                    state.poll_countdown[sb_id] = 1
                    state.operations[op_key] = {"body": body, "acceptance": acceptance}
                self._send_json(202, acceptance)
                return

            if path.startswith("/v2/sandboxes/") and path.endswith("/connect") and method == "POST":
                sb_id = path[len("/v2/sandboxes/") : -len("/connect")]
                with state.lock:
                    if sb_id in state.branches and not state.branches[sb_id]["closed"]:
                        tok = state.branches[sb_id]["token"]
                        self._send_json(
                            200,
                            {
                                "templateID": "base",
                                "sandboxID": sb_id,
                                "clientID": "tenant-1",
                                "envdVersion": "0.9.0",
                                "envdAccessToken": tok,
                                "domain": "verinest.local",
                            },
                        )
                        return
                    sess = state.sessions.get(sb_id)
                    if not sess or sess["phase"] != "running":
                        self._send_json(404, {"code": 404, "message": "Not Found"})
                        return
                    self._send_json(
                        200,
                        {
                            "templateID": sess["templateID"],
                            "sandboxID": sb_id,
                            "clientID": "tenant-1",
                            "envdVersion": "0.9.0",
                            "envdAccessToken": sess["token"],
                            "domain": "verinest.local",
                        },
                    )
                return

            if path.startswith("/sandboxes/") and path.count("/") == 2:
                sb_id = path.split("/")[2]
                if method == "GET":
                    with state.lock:
                        sess = state.sessions.get(sb_id)
                        if not sess or sess["phase"] != "running":
                            self._send_json(404, {"code": 404, "message": "Not Found"})
                            return
                        self._send_json(
                            200,
                            {
                                "templateID": sess["templateID"],
                                "sandboxID": sb_id,
                                "clientID": "tenant-1",
                                "metadata": sess["metadata"],
                                "startedAt": "2026-12-22T00:00:00Z",
                                "endAt": "2026-12-22T01:00:00Z",
                                "envdVersion": "0.9.0",
                                "cpuCount": 1,
                                "memoryMB": 128,
                                "diskSizeMB": 1024,
                                "state": "running",
                                "volumeMounts": [],
                                "envdAccessToken": sess["token"],
                                "domain": "verinest.local",
                                "lifecycle": {"onTimeout": "kill", "autoResume": False},
                            },
                        )
                    return
                if method == "DELETE":
                    with state.lock:
                        if sb_id in state.branches:
                            state.branches[sb_id]["closed"] = True
                            self._send_json(204, None)
                            return
                        if sb_id in state.sessions:
                            state.sessions[sb_id]["phase"] = "cleaned"
                            self._send_json(204, None)
                            return
                    self._send_json(404, {"code": 404, "message": "Not Found"})
                    return

            if path.startswith("/sandproof/lifecycle/sessions/"):
                rest = path[len("/sandproof/lifecycle/sessions/") :]
                parts = rest.split("/")
                sb_id = parts[0]

                # GET /sandproof/lifecycle/sessions/{session}
                if len(parts) == 1 and method == "GET":
                    with state.lock:
                        sess = state.sessions.get(sb_id)
                        if not sess:
                            self._send_json(404, {"code": 404, "message": "Not Found"})
                            return
                        remaining = state.poll_countdown.get(sb_id, 0)
                        if remaining > 0:
                            state.poll_countdown[sb_id] = remaining - 1
                        elif "target_phase" in sess:
                            sess["phase"] = sess.pop("target_phase")
                        outcome = None
                        if sess["phase"] == "unloading":
                            outcome = {"state": "pending"}
                        elif sess["phase"] == "unloaded":
                            outcome = {
                                "state": "unloaded",
                                "facts": {
                                    "source_incarnation": 1,
                                    "capture": 1,
                                    "manifest_digest": [1] * 32,
                                    "material_bytes": 4096,
                                    "started_at_ms": 1000,
                                    "end_at_ms": 5000,
                                    "max_end_at_ms": 10000,
                                    "startup_deadline_ms": 2000,
                                },
                            }
                        self._send_json(
                            200,
                            {
                                "session": sb_id,
                                "operation": sess["operation"],
                                "current_version": sess["version"],
                                "phase": sess["phase"],
                                "unload_outcome": outcome,
                                "create_refusal": None,
                            },
                        )
                    return

                # POST /sandproof/lifecycle/sessions/{session}/{unload|resume|destroy}
                if len(parts) == 2 and parts[1] in ("unload", "resume", "destroy") and method == "POST":
                    action = parts[1]
                    body = json.loads(raw_body.decode("utf-8"))
                    op_key = (body["window"], body["sequence"])
                    with state.lock:
                        sess = state.sessions.get(sb_id)
                        if not sess:
                            self._send_json(404, {"code": 404, "message": "Not Found"})
                            return
                        existing = state.operations.get(op_key)
                        if existing is not None:
                            if existing["body"] != body or existing.get("action") != action:
                                self._send_json(409, {"code": 409, "message": "Conflict"})
                                return
                            self._send_json(202, existing["acceptance"])
                            return
                        if body["expected_version"] != sess["version"]:
                            self._send_json(409, {"code": 409, "message": "Conflict"})
                            return
                        if action == "unload" and sess["phase"] != "running":
                            self._send_json(409, {"code": 409, "message": "Conflict"})
                            return
                        if action == "resume" and sess["phase"] != "unloaded":
                            self._send_json(409, {"code": 409, "message": "Conflict"})
                            return

                        sess["version"] += 1
                        key_obj = {
                            "deployment": "dep-1",
                            "owner": "1",
                            "window": body["window"],
                            "sequence": body["sequence"],
                        }
                        sess["operation"] = key_obj
                        if action == "unload":
                            sess["phase"] = "unloading"
                            sess["target_phase"] = "unloaded"
                            old_tok = sess.get("token")
                            if old_tok:
                                state.token_to_sandbox.pop(old_tok, None)
                            sess["token"] = None
                        elif action == "resume":
                            sess["phase"] = "resuming"
                            sess["target_phase"] = "running"
                            sess["token"] = state.new_token(sb_id)
                        elif action == "destroy":
                            sess["phase"] = "terminating"
                            sess["target_phase"] = "cleaned"
                            old_tok = sess.get("token")
                            if old_tok:
                                state.token_to_sandbox.pop(old_tok, None)
                            sess["token"] = None
                        state.poll_countdown[sb_id] = 1
                        acceptance = {
                            "session": sb_id,
                            "key": key_obj,
                            "accepted_version": sess["version"],
                        }
                        state.operations[op_key] = {
                            "body": body,
                            "action": action,
                            "acceptance": acceptance,
                        }
                    self._send_json(202, acceptance)
                    return

                # POST /sandproof/lifecycle/sessions/{parent}/branch-batches
                if len(parts) == 2 and parts[1] == "branch-batches" and method == "POST":
                    if not state.enable_branching:
                        self._send_json(404, {"code": 404, "message": "Not Found"})
                        return
                    body = json.loads(raw_body.decode("utf-8"))
                    key = (sb_id, body["window"], body["sequence"])
                    with state.lock:
                        sess = state.sessions.get(sb_id)
                        if not sess:
                            self._send_json(404, {"code": 404, "message": "Not Found"})
                            return
                        if key in state.branch_batches:
                            rec = state.branch_batches[key]
                            if rec["request"] != body:
                                self._send_json(409, {"code": 409, "message": "Conflict"})
                                return
                            self._send_json(202, rec["response"])
                            return
                        if body["expected_version"] != sess["version"]:
                            self._send_json(409, {"code": 409, "message": "Conflict"})
                            return
                        b_ids = []
                        for _ in range(body["count"]):
                            b_id = f"branch-{state.next_branch_num}"
                            state.next_branch_num += 1
                            tok = state.new_token(b_id)
                            state.branches[b_id] = {"parent": sb_id, "token": tok, "closed": False}
                            b_ids.append(b_id)
                        op_obj = {
                            "deployment": "dep-1",
                            "owner": "1",
                            "window": body["window"],
                            "sequence": body["sequence"],
                        }
                        resp = {
                            "operation": op_obj,
                            "parent": sb_id,
                            "result": {"state": "pending"},
                        }
                        state.branch_batches[key] = {
                            "request": body,
                            "response": resp,
                            "branch_ids": b_ids,
                        }
                        state.branch_poll_countdown[key] = 1
                    self._send_json(202, resp)
                    return

                # GET /sandproof/lifecycle/sessions/{parent}/branch-batches/{window}/{sequence}
                if len(parts) == 4 and parts[1] == "branch-batches" and method == "GET":
                    key = (sb_id, int(parts[2]), int(parts[3]))
                    with state.lock:
                        rec = state.branch_batches.get(key)
                        if not rec:
                            self._send_json(404, {"code": 404, "message": "Not Found"})
                            return
                        rem = state.branch_poll_countdown.get(key, 0)
                        if rem > 0:
                            state.branch_poll_countdown[key] = rem - 1
                            payload = rec["response"]
                        else:
                            payload = {
                                "operation": rec["response"]["operation"],
                                "parent": sb_id,
                                "result": {"state": "ready", "branches": rec["branch_ids"]},
                            }
                    self._send_json(200, payload)
                    return

            # --- Checkpoint extension routes ---
            if path == "/sandproof/lifecycle/checkpoint-operations" and method == "POST":
                if not state.enable_checkpoint:
                    self._send_json(404, {"code": 404, "message": "Not Found"})
                    return
                body = json.loads(raw_body.decode("utf-8"))
                op_key = (body["window"], body["sequence"])
                action = body["action"]
                op_obj = {
                    "deployment": "dep-1",
                    "owner": "1",
                    "window": body["window"],
                    "sequence": body["sequence"],
                }
                with state.lock:
                    kind = action["kind"]
                    if kind == "checkpoint":
                        ckpt_id = f"ckpt-{state.next_ckpt_num}"
                        state.next_ckpt_num += 1
                        ckpt = {
                            "checkpoint": ckpt_id,
                            "captured": action["expected"]["execution"],
                            "template_revision": "training-v1",
                            "scope": "training-whole-root-v1",
                            "save_method": "physical",
                            "checkpoint_expires_at_ms": 9999999999,
                        }
                        state.checkpoints[ckpt_id] = ckpt
                        completion = {"kind": "saved", "checkpoint": ckpt}
                    elif kind == "restore":
                        prev = action["expected"]
                        new_exec = dict(prev["execution"], generation=prev["execution"]["generation"] + 1)
                        completion = {
                            "kind": "restored",
                            "current": {"execution": new_exec, "version": prev["version"] + 1},
                        }
                    elif kind == "close":
                        b_id = action["expected"]["execution"]["target"]["branch"]
                        if b_id in state.branches:
                            state.branches[b_id]["closed"] = True
                        completion = {"kind": "closed", "branch": b_id}
                    elif kind == "delete":
                        state.checkpoints.pop(action["checkpoint"], None)
                        completion = {"kind": "deleted", "checkpoint": action["checkpoint"]}
                    else:
                        self._send_json(400, {"code": 400, "message": "Bad Request"})
                        return
                    state.checkpoint_ops[op_key] = {
                        "operation": op_obj,
                        "outcome": {"state": "ready", "completion": completion},
                        "result_expires_at_ms": 9999999999,
                    }
                self._send_json(202, {"operation": op_obj})
                return

            if path.startswith("/sandproof/lifecycle/checkpoints/") and path.endswith("/branch-batches") and method == "POST":
                if not state.enable_checkpoint:
                    self._send_json(404, {"code": 404, "message": "Not Found"})
                    return
                body = json.loads(raw_body.decode("utf-8"))
                op_key = (body["window"], body["sequence"])
                ckpt_id = path[len("/sandproof/lifecycle/checkpoints/") : -len("/branch-batches")]
                op_obj = {
                    "deployment": "dep-1",
                    "owner": "1",
                    "window": body["window"],
                    "sequence": body["sequence"],
                }
                with state.lock:
                    ckpt = state.checkpoints.get(ckpt_id)
                    if not ckpt:
                        self._send_json(404, {"code": 404, "message": "Not Found"})
                        return
                    parent_sess = ckpt["captured"]["session"]
                    branches_out = []
                    for _ in range(body["action"]["count"]):
                        b_id = f"branch-{state.next_branch_num}"
                        state.next_branch_num += 1
                        tok = state.new_token(b_id)
                        state.branches[b_id] = {"parent": parent_sess, "token": tok, "closed": False}
                        branches_out.append(
                            {
                                "execution": {
                                    "target": {"kind": "branch", "branch": b_id},
                                    "session": parent_sess,
                                    "incarnation": ckpt["captured"]["incarnation"],
                                    "generation": 1,
                                },
                                "version": 1,
                            }
                        )
                    state.checkpoint_ops[op_key] = {
                        "operation": op_obj,
                        "outcome": {"state": "ready", "completion": {"kind": "forked", "branches": branches_out}},
                        "result_expires_at_ms": 9999999999,
                    }
                self._send_json(202, {"operation": op_obj})
                return

            if path.startswith("/sandproof/lifecycle/operations/") and method == "GET":
                parts = path[len("/sandproof/lifecycle/operations/") :].split("/")
                op_key = (int(parts[0]), int(parts[1]))
                with state.lock:
                    view = state.checkpoint_ops.get(op_key)
                if not view:
                    self._send_json(404, {"code": 404, "message": "Not Found"})
                    return
                self._send_json(200, view)
                return

            self._send_json(404, {"code": 404, "message": "Not Found"})

        def do_GET(self):
            self._dispatch("GET")

        def do_POST(self):
            self._dispatch("POST")

        def do_DELETE(self):
            self._dispatch("DELETE")

    return Handler


class ProtocolAndClientTests(unittest.TestCase):
    def setUp(self):
        self.state = MockVeriNestState()
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), make_handler(self.state))
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.addCleanup(self._stop_server)
        self.base_url = f"http://127.0.0.1:{self.server.server_port}"
        self.sleeps: list[float] = []
        self.client = VeriNestClient(
            self.base_url,
            TEST_API_KEY,
            retry_config=RetryConfig(max_retries=4, base_delay_s=0.001, max_delay_s=0.01, jitter=0.0),
            poll_interval=0.001,
            sleep=self.sleeps.append,
        )

    def _stop_server(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)

    def test_lifecycle_window_sequence_and_expected_version_tracking(self):
        params = {
            "template_revision": "base-r1",
            "template_digest": [0] * 32,
            "resources": {"instances": 1, "cpu": 1, "memory_bytes": 134217728, "disk_bytes": 1073741824},
            "options": list(b"{}"),
            "startup_timeout_ms": 30000,
            "timeout_ms": 300000,
            "max_lifetime_ms": 3600000,
        }
        sb = self.client.create_lifecycle(params)
        self.assertEqual(sb.sandbox_id, "sb-1")
        self.assertEqual(sb.current_version, 1)
        self.assertEqual(sb.phase, "running")
        old_token = sb.envd_access_token
        self.assertTrue(old_token)

        # Pause (unload): sequence=2, expected_version=1 -> version 2
        paused = sb.pause()
        self.assertEqual(paused.phase, "unloaded")
        self.assertEqual(paused.current_version, 2)
        self.assertEqual(sb.current_version, 2)
        self.assertIsNone(sb.envd_access_token)

        # Resume: sequence=3, expected_version=2 -> version 3 + fresh data token
        sb.resume()
        self.assertEqual(sb.phase, "running")
        self.assertEqual(sb.current_version, 3)
        self.assertTrue(sb.envd_access_token)
        self.assertNotEqual(sb.envd_access_token, old_token)

        # Destroy: sequence=4, expected_version=3 -> version 4
        cleaned = sb.destroy()
        self.assertIsNotNone(cleaned)
        assert cleaned is not None
        self.assertEqual(cleaned.phase, "cleaned")
        self.assertEqual(cleaned.current_version, 4)

        # Verify exact sequence progression sent on the wire
        mutation_posts = [
            json.loads(r["body"])
            for r in self.state.requests
            if r["method"] == "POST" and r["path"].startswith("/sandproof/lifecycle/")
        ]
        self.assertEqual([(p["window"], p["sequence"]) for p in mutation_posts], [(1, 1), (1, 2), (1, 3), (1, 4)])
        self.assertEqual([p.get("expected_version") for p in mutation_posts], [None, 1, 2, 3])

    def test_idempotent_retry_on_503_and_429_request_admission_limit_preserves_key(self):
        sb = self.client.create(template="base")
        unload_path = f"/sandproof/lifecycle/sessions/{sb.sandbox_id}/unload"
        # Inject transient 503 then 429(request_admission_limit) before accepting!
        self.state.injected_errors[("POST", unload_path)] = [
            (503, {"code": 503, "message": "Service Unavailable"}),
            (429, {"code": 429, "message": "Too Many Requests", "reason": "request_admission_limit"}),
        ]
        paused = sb.pause()
        self.assertEqual(paused.phase, "unloaded")
        self.assertEqual(paused.current_version, 2)

        unload_calls = [
            json.loads(r["body"])
            for r in self.state.requests
            if r["method"] == "POST" and r["path"] == unload_path
        ]
        # Must have retried 3 total attempts with the EXACT same (window, sequence, expected_version)!
        self.assertEqual(len(unload_calls), 3)
        self.assertEqual(unload_calls[0], unload_calls[1])
        self.assertEqual(unload_calls[1], unload_calls[2])
        self.assertEqual((unload_calls[0]["window"], unload_calls[0]["sequence"]), (1, 1))
        self.assertGreaterEqual(len(self.sleeps), 2)

    def test_429_capacity_exhausted_and_legacy_429_do_not_retry(self):
        self.state.injected_errors[("POST", "/v2/sandboxes")] = [
            (429, {"code": 429, "message": "Too Many Requests", "reason": "capacity_exhausted"}),
        ]
        with self.assertRaises(VeriNestCapacityError) as ctx:
            self.client.create(template="base")
        self.assertEqual(ctx.exception.status_code, 429)
        self.assertEqual(ctx.exception.reason, "capacity_exhausted")
        self.assertEqual(len(self.sleeps), 0)

        # Older server omitting `reason` field
        self.state.injected_errors[("POST", "/v2/sandboxes")] = [
            (429, {"code": 429, "message": "Too Many Requests"}),
        ]
        with self.assertRaises(VeriNestRateLimitError) as ctx2:
            self.client.create(template="base")
        self.assertNotIsInstance(ctx2.exception, VeriNestAdmissionLimitError)
        self.assertNotIsInstance(ctx2.exception, VeriNestCapacityError)
        self.assertIsNone(ctx2.exception.reason)
        self.assertEqual(len(self.sleeps), 0)

    def test_create_retries_429_admission_limit_but_never_retries_503(self):
        self.state.injected_errors[("POST", "/v2/sandboxes")] = [
            (429, {"code": 429, "message": "Too Many Requests", "reason": "request_admission_limit"}),
        ]
        sb = self.client.create(template="base")
        self.assertEqual(sb.sandbox_id, "sb-1")
        self.assertEqual(len(self.sleeps), 1)

        # Non-idempotent POST /v2/sandboxes must NOT retry 503
        self.state.injected_errors[("POST", "/v2/sandboxes")] = [
            (503, {"code": 503, "message": "Service Unavailable"}),
        ]
        with self.assertRaises(VeriNestUnavailableError):
            self.client.create(template="base")
        self.assertEqual(len(self.sleeps), 1)

    def test_error_classification_401_404_409_500_and_exhausted_window(self):
        bad_client = VeriNestClient(self.base_url, "wrong-secret", sleep=self.sleeps.append)
        with self.assertRaises(VeriNestAuthError) as auth_err:
            bad_client.readyz()
        self.assertEqual(auth_err.exception.status_code, 401)

        with self.assertRaises(VeriNestNotFoundError) as nf_err:
            self.client.status("nonexistent-session")
        self.assertEqual(nf_err.exception.status_code, 404)

        sb = self.client.create(template="base")
        with self.assertRaises(VeriNestConflictError) as conflict_err:
            self.client.pause(sb.sandbox_id, expected_version=99)
        self.assertEqual(conflict_err.exception.status_code, 409)

        self.state.injected_errors[("GET", f"/sandproof/lifecycle/sessions/{sb.sandbox_id}")] = [
            (500, {"code": 500, "message": "Internal Server Error"}),
        ]
        with self.assertRaises(VeriNestProtocolError) as proto_err:
            self.client.status(sb.sandbox_id)
        self.assertEqual(proto_err.exception.status_code, 500)

        self.state.window = None
        with self.assertRaises(VeriNestProtocolError):
            self.client.request_window()

    def test_readyz_parsing_and_unsupported_fallback(self):
        status = self.client.readyz()
        self.assertTrue(status.ready)
        self.assertEqual(status.observed_at_ms, 1700000000000)
        self.assertEqual(len(status.nodes), 1)
        node = status.nodes[0]
        self.assertEqual(node.node_id, "host-1")
        self.assertEqual(node.free_execution_slots, 4)
        self.assertEqual(node.free.memory_bytes, 8589934592)
        self.assertEqual(status.sandboxes.total_retained, 0)

        self.state.enable_readyz = False
        with self.assertRaises(VeriNestUnsupportedError):
            self.client.readyz()

    def test_data_plane_exec_files_and_list_metadata_encoding(self):
        self.assertEqual(
            encode_list_metadata({"a&+=": "雪 %+/=", "group": "red"}),
            "a%2526%252B%253D=%25E9%259B%25AA%2520%2525%252B%2F%253D&group=red",
        )
        sb = self.client.create(template="base", metadata={"env": "test"})
        self.assertTrue(sb.health())

        written = sb.write_file("/workspace/hello.txt", "hello world\n", user="user")
        self.assertEqual(written[0]["path"], "/workspace/hello.txt")
        self.assertEqual(sb.read_file("/workspace/hello.txt", user="user"), "hello world\n")

        res = sb.exec("echo hi", cwd="/workspace", envs={"A": "1"}, user="user")
        self.assertEqual(res.exit_code, 0)
        self.assertEqual(res.pid, 4242)
        self.assertEqual(res.stdout, "hello from verinest\n")

        # Verify X-API-Key was NOT leaked to envd data plane requests
        data_reqs = [r for r in self.state.requests if r["path"] in ("/files", "/process.Process/Start")]
        self.assertTrue(data_reqs)
        for req in data_reqs:
            self.assertNotIn("x-api-key", req["headers"])
            self.assertEqual(req["headers"].get("x-access-token"), sb.envd_access_token)

        # Non-zero exit with check=True
        self.state.exec_exit_code = 7
        self.state.exec_stderr = b"boom\n"
        with self.assertRaises(VeriNestExecError) as exec_err:
            sb.exec("false", check=True)
        self.assertEqual(exec_err.exception.exit_code, 7)
        self.assertEqual(exec_err.exception.stderr, "boom\n")

        # Truncated ConnectRPC frame raises protocol error
        self.state.truncate_exec = True
        with self.assertRaises(VeriNestProtocolError):
            sb.exec("echo truncated")
        self.state.truncate_exec = False

        # Missing EndEvent raises protocol error
        self.state.omit_exec_end = True
        with self.assertRaises(VeriNestProtocolError):
            sb.exec("echo no-end")
        self.state.omit_exec_end = False

        # List with headers
        items, next_token, total_running = self.client.list(limit=10, metadata={"env": "test"})
        self.assertEqual(len(items), 1)
        self.assertEqual(items[0].sandbox_id, sb.sandbox_id)
        self.assertEqual(next_token, "next-cursor-token")
        self.assertEqual(total_running, 1)

    def test_mode2_speculate_promote_and_unsupported_extensions(self):
        sb = self.client.create(template="base")
        self.state.exec_stdout = None  # Echo sandbox_id + cmd
        batch = sb.speculate(count=3, checkpoint="hot-1")
        self.assertEqual(len(batch), 3)
        self.assertEqual([b.sandbox_id for b in batch], ["branch-1", "branch-2", "branch-3"])

        out0 = batch[0].exec("try-a")
        out1 = batch[1].exec("try-b")
        self.assertIn("branch-1:try-a", out0.stdout)
        self.assertIn("branch-2:try-b", out1.stdout)

        promoted = batch.promote(batch[1])
        self.assertEqual(promoted.winner.sandbox_id, "branch-2")
        self.assertEqual(promoted.closed_branches, ["branch-1", "branch-3"])
        self.assertTrue(self.state.branches["branch-1"]["closed"])
        self.assertFalse(self.state.branches["branch-2"]["closed"])
        self.assertTrue(self.state.branches["branch-3"]["closed"])

        # Disabled branching extension -> VeriNestUnsupportedError
        self.state.enable_branching = False
        with self.assertRaises(VeriNestUnsupportedError):
            sb.speculate(count=2, checkpoint="hot-1")

    def test_mode2_checkpoint_save_fork_promote_restore_and_unsupported(self):
        sb = self.client.create(template="base")
        parent_target = {
            "execution": {
                "target": {"kind": "original", "session": sb.sandbox_id},
                "session": sb.sandbox_id,
                "incarnation": 1,
                "generation": 1,
            },
            "version": 1,
        }
        ckpt = self.client.save_checkpoint(parent_target["execution"], version=1)
        ckpt_id = ckpt["checkpoint"]
        self.assertTrue(ckpt_id.startswith("ckpt-"))

        batch = self.client.fork_checkpoint(ckpt_id, count=2)
        self.assertEqual(len(batch), 2)
        promoted = batch.promote(batch[0], restore_parent=True, parent_target=parent_target)
        self.assertIsNotNone(promoted.checkpoint)
        self.assertIsNotNone(promoted.restored_parent)
        self.assertEqual(promoted.restored_parent["execution"]["generation"], 2)
        self.assertEqual(promoted.closed_branches, [batch[1].sandbox_id])

        self.client.delete_checkpoint(ckpt_id)

        self.state.enable_checkpoint = False
        with self.assertRaises(VeriNestUnsupportedError):
            self.client.save_checkpoint(parent_target["execution"], version=2)

    def test_cli_end_to_end_sandbox_commands(self):
        base = ["--url", self.base_url, "--api-key", TEST_API_KEY]

        def run_cli(*args: str) -> tuple[int, str]:
            buf = io.StringIO()
            with contextlib.redirect_stdout(buf):
                code = cli_main([*base, *args])
            return code, buf.getvalue()

        code, out = run_cli("create", "--template", "base")
        self.assertEqual(code, 0)
        sb_id = out.strip()
        self.assertEqual(sb_id, "sb-1")
        create_req = next(
            json.loads(r["body"])
            for r in self.state.requests
            if r["method"] == "POST" and r["path"] == "/v2/sandboxes"
        )
        self.assertIs(create_req["allow_internet_access"], False)

        code, _ = run_cli("write", sb_id, "/tmp/cli.txt", "--data", "cli-data")
        self.assertEqual(code, 0)

        code, out = run_cli("read", sb_id, "/tmp/cli.txt")
        self.assertEqual(code, 0)
        self.assertEqual(out, "cli-data")

        code, out = run_cli("exec", sb_id, "--", "echo", "hi")
        self.assertEqual(code, 0)
        self.assertEqual(out, "hello from verinest\n")

        # Subcommand options placed after sandbox_id before `--` must be parsed as CLI flags, not shell args.
        code, out = run_cli("exec", sb_id, "--json", "--", "echo", "hi")
        self.assertEqual(code, 0)
        self.assertEqual(json.loads(out)["stdout"], "hello from verinest\n")

        code, out = run_cli("ls", "--json")
        self.assertEqual(code, 0)
        self.assertEqual(json.loads(out)["items"][0]["sandboxID"], sb_id)

        code, out = run_cli("pause", sb_id, "--json")
        self.assertEqual(code, 0)
        self.assertEqual(json.loads(out)["phase"], "unloaded")

        code, out = run_cli("status", sb_id, "--json")
        self.assertEqual(code, 0)
        self.assertEqual(json.loads(out)["phase"], "unloaded")

        code, out = run_cli("resume", sb_id, "--json")
        self.assertEqual(code, 0)
        self.assertEqual(json.loads(out)["phase"], "running")

        code, out = run_cli("destroy", sb_id, "--json")
        self.assertEqual(code, 0)
        self.assertEqual(json.loads(out)["phase"], "cleaned")

    def test_readyz_template_cache_readiness_and_legacy_fallback(self):
        # 1. Server exposes templates; wait_ready waits through empty-cache polls until revision appears.
        self.state.readyz_template_countdown = 2
        self.state.readyz_templates = ["base-r1"]
        status = self.client.wait_ready(timeout=2.0, required_templates=["base-r1"])
        self.assertTrue(status.ready)
        self.assertEqual(status.nodes[0].templates, ["base-r1"])
        self.assertTrue(status.has_templates(["base-r1"]))
        self.assertFalse(status.has_templates(["other-r1"]))
        readyz_calls = [r for r in self.state.requests if r["path"] == "/sandproof/readyz"]
        self.assertEqual(len(readyz_calls), 3)

        # 2. Legacy server omitting `templates` falls back cleanly to `status.ready`.
        self.state.readyz_templates = None
        legacy = self.client.readyz()
        self.assertTrue(legacy.ready)
        self.assertIsNone(legacy.nodes[0].templates)
        self.assertNotIn("templates", legacy.to_dict()["nodes"][0])
        self.assertTrue(legacy.has_templates(["base-r1"]))

        # 3. Draining or unhealthy node reporting a template must not satisfy readiness.
        draining_dict = status.to_dict()
        draining_dict["nodes"][0]["mode"] = "draining"
        draining_status = type(status).from_dict(draining_dict)
        self.assertFalse(draining_status.has_templates(["base-r1"]))


if __name__ == "__main__":
    unittest.main()
