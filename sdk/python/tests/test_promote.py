"""Unit and mock-server integration tests for Mode 2 -> Mode 1 Promote SDK, CLI, and MCP."""

from __future__ import annotations

import contextlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
from pathlib import Path
import sys
import tempfile
import threading
import unittest
from urllib.parse import unquote, urlsplit

_SDK_ROOT = Path(__file__).resolve().parents[1]
if str(_SDK_ROOT) not in sys.path:
    sys.path.insert(0, str(_SDK_ROOT))

from verinest.cli import main as cli_main  # noqa: E402
from verinest.client import VeriNestClient  # noqa: E402
from verinest.mcp_server import VeriNestMcpServer  # noqa: E402
from verinest.protocol import (  # noqa: E402
    MAX_PROMOTE_DIFF_BYTES,
    MAX_PROMOTE_DIFF_ENTRIES,
    PROMOTE_DIFF_FORMAT_VERSION,
    PROMOTE_DIFF_HASH_DOMAIN,
    PromoteDiffManifest,
    PromoteDiffOp,
    PromoteView,
    RetryConfig,
    VeriNestConflictError,
    VeriNestProtocolError,
)

TEST_API_KEY = "verinest-promote-test-key-00000001"
GOLDEN_SHA256 = "dd40f3e5819b97d6828eabf3b0f129683b2be5a9239a2d00dc87607ac21afdc0"


class _MockPromoteState:
    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.window = 7
        self.sessions: dict[str, dict] = {
            "sb-1": {
                "session": "sb-1",
                "operation": {
                    "deployment": "dep-test",
                    "owner": "tenant-test",
                    "window": 7,
                    "sequence": 1,
                },
                "current_version": 3,
                "phase": "running",
            }
        }
        self.promotes: dict[str, tuple[dict, dict]] = {}
        self.promote_post_calls: list[dict] = []
        self.inject_503_once = False


def _make_promote_handler(state: _MockPromoteState):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_args) -> None:
            pass

        def _send_json(self, status: int, payload: object) -> None:
            raw = json.dumps(payload).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def _read_json(self) -> dict:
            length = int(self.headers.get("Content-Length", "0"))
            raw = self.rfile.read(length) if length > 0 else b"{}"
            return json.loads(raw.decode("utf-8"))

        def _check_auth(self) -> bool:
            if self.headers.get("X-API-Key") != TEST_API_KEY:
                self._send_json(401, {"code": 401, "message": "Unauthorized"})
                return False
            return True

        def do_GET(self) -> None:
            if not self._check_auth():
                return
            path = urlsplit(self.path).path
            if path == "/sandproof/lifecycle/request-window":
                with state.lock:
                    self._send_json(200, {"window": state.window})
                return

            prefix = "/sandproof/lifecycle/sessions/"
            if path.startswith(prefix):
                rest = path[len(prefix) :]
                parts = rest.split("/")
                if len(parts) == 1:
                    sid = parts[0]
                    with state.lock:
                        sess = state.sessions.get(sid)
                        if sess is None:
                            self._send_json(404, {"code": 404, "message": "not found"})
                            return
                        self._send_json(200, sess)
                    return
                if len(parts) == 3 and parts[1] == "promote":
                    sid, promote_key = unquote(parts[0]), unquote(parts[2])
                    with state.lock:
                        entry = state.promotes.get(promote_key)
                        if entry is None or entry[1]["session"] != sid:
                            self._send_json(404, {"code": 404, "message": "promote not found"})
                            return
                        self._send_json(200, entry[1])
                    return

            self._send_json(404, {"code": 404, "message": f"unknown GET {path}"})

        def do_POST(self) -> None:
            if not self._check_auth():
                return
            path = urlsplit(self.path).path
            body = self._read_json()
            prefix = "/sandproof/lifecycle/sessions/"
            if path.startswith(prefix) and path.endswith("/promote"):
                sid = path[len(prefix) : -len("/promote")]
                with state.lock:
                    state.promote_post_calls.append(body)
                    if state.inject_503_once:
                        state.inject_503_once = False
                        self._send_json(503, {"code": 503, "message": "transient unavailable"})
                        return
                    sess = state.sessions.get(sid)
                    if sess is None:
                        self._send_json(404, {"code": 404, "message": "session not found"})
                        return
                    key = body["key"]
                    promote_key = f"{sid}:{key['window']}:{key['sequence']}"
                    existing = state.promotes.get(promote_key)
                    if existing is not None:
                        prev_req, prev_view = existing
                        if prev_req != body:
                            self._send_json(
                                409,
                                {"code": 409, "message": "altered promote replay"},
                            )
                            return
                        self._send_json(202, prev_view)
                        return

                    if body["winner_branch_id"] <= 0 or body["winner_snapshot_id"] <= 0:
                        self._send_json(400, {"code": 400, "message": "invalid winner"})
                        return
                    if body["expected_accepted_version"] != sess["current_version"]:
                        self._send_json(
                            409,
                            {"code": 409, "message": "expected_accepted_version mismatch"},
                        )
                        return

                    next_version = sess["current_version"] + 1
                    sess["current_version"] = next_version
                    sess["phase"] = "unloaded"
                    view = {
                        "session": sid,
                        "promote_key": promote_key,
                        "key": key,
                        "state": "settled",
                        "winner_branch_id": body["winner_branch_id"],
                        "winner_snapshot_id": body["winner_snapshot_id"],
                        "mode1_commit_version": next_version,
                        "winner_pinned_mode2": False,
                        "mode1_durable": True,
                        "diff_digest": body["diff_digest"],
                        "diff_bytes": body["diff_bytes"],
                        "diff_applied": True,
                    }
                    state.promotes[promote_key] = (body, view)
                    self._send_json(202, view)
                return

            self._send_json(404, {"code": 404, "message": f"unknown POST {path}"})

    return Handler


class PromoteGoldenAndSerializationTests(unittest.TestCase):
    def test_golden_canonical_bytes_and_sha256(self) -> None:
        self.assertEqual(PROMOTE_DIFF_FORMAT_VERSION, 1)
        self.assertEqual(MAX_PROMOTE_DIFF_BYTES, 4 * 1024 * 1024)
        self.assertEqual(MAX_PROMOTE_DIFF_ENTRIES, 4096)
        self.assertEqual(PROMOTE_DIFF_HASH_DOMAIN, b"VERINEST_PROMOTE_DIFF_V1\0")

        manifest = PromoteDiffManifest(
            ops=[
                PromoteDiffOp.create_dir("app", mode=0o755),
                PromoteDiffOp.upsert_file("app/hello.txt", b"hello\n", mode=0o644),
                PromoteDiffOp.delete_path("app/old.txt"),
            ]
        )
        canonical = manifest.canonical_bytes()
        self.assertEqual(len(canonical), 141)
        self.assertEqual(manifest.diff_digest_hex(), GOLDEN_SHA256)
        self.assertEqual(manifest.diff_digest(), list(bytes.fromhex(GOLDEN_SHA256)))
        self.assertEqual(manifest.diff_bytes(), 6)

    def test_manifest_and_view_roundtrip_and_rejections(self) -> None:
        manifest = PromoteDiffManifest(
            ops=[
                PromoteDiffOp.create_dir("app", mode=0o755),
                PromoteDiffOp.upsert_file("app/hello.txt", b"hello\n", mode=0o644),
                PromoteDiffOp.delete_path("app/old.txt"),
            ]
        )
        raw = manifest.to_dict()
        parsed = PromoteDiffManifest.from_dict(raw)
        self.assertEqual(parsed, manifest)
        self.assertEqual(parsed.canonical_bytes(), manifest.canonical_bytes())

        with self.assertRaises(VeriNestProtocolError):
            PromoteDiffManifest.from_dict({"format_version": 1, "ops": [], "extra": 1})
        with self.assertRaises(VeriNestProtocolError):
            PromoteDiffManifest.from_dict({"format_version": 0, "ops": []})
        with self.assertRaises(VeriNestProtocolError):
            PromoteDiffManifest.from_dict({"format_version": 65536, "ops": []})
        for bad_bool in (True, False):
            with self.assertRaises(VeriNestProtocolError):
                PromoteDiffManifest.from_dict({"format_version": bad_bool, "ops": []})

        for op_payload in (
            {"op": "delete_path", "path": "a", "extra": 1},
            {"op": "create_dir", "path": "a", "mode": 493, "extra": 1},
            {
                "op": "upsert_file",
                "path": "a",
                "mode": 420,
                "sha256": [0] * 32,
                "bytes": [],
                "extra": 1,
            },
            {"op": "create_dir", "path": "a", "mode": True},
            {"op": "create_dir", "path": "a", "mode": False},
            {
                "op": "upsert_file",
                "path": "a",
                "mode": True,
                "sha256": [0] * 32,
                "bytes": [],
            },
            {
                "op": "upsert_file",
                "path": "a",
                "mode": 420,
                "sha256": [True] * 32,
                "bytes": [],
            },
            {
                "op": "upsert_file",
                "path": "a",
                "mode": 420,
                "sha256": [0] * 32,
                "bytes": [False],
            },
            {"op": "upsert_file", "path": "a", "mode": 420, "sha256": [1, 2], "bytes": []},
        ):
            with self.assertRaises(VeriNestProtocolError):
                PromoteDiffOp.from_dict(op_payload)

        digest_bytes = list(bytes.fromhex(GOLDEN_SHA256))
        view_raw = {
            "session": "sb-1",
            "promote_key": "sb-1:7:2",
            "key": {"deployment": "dep", "owner": "own", "window": 7, "sequence": 2},
            "state": "settled",
            "winner_branch_id": 101,
            "winner_snapshot_id": 202,
            "mode1_commit_version": 4,
            "winner_pinned_mode2": False,
            "mode1_durable": True,
            "diff_digest": digest_bytes,
            "diff_bytes": 6,
            "diff_applied": True,
        }
        view = PromoteView.from_dict(view_raw)
        self.assertEqual(view.diff_digest, digest_bytes)
        self.assertEqual(view.diff_bytes, 6)
        self.assertTrue(view.diff_applied)
        self.assertEqual(view.to_dict(), view_raw)

        # Backwards-compatible defaults when optional diff fields are omitted
        minimal_view_raw = {
            "session": "sb-1",
            "promote_key": "sb-1:7:2",
            "key": {"deployment": "dep", "owner": "own", "window": 7, "sequence": 2},
            "state": "settled",
            "winner_branch_id": 101,
            "winner_snapshot_id": 202,
            "mode1_commit_version": 4,
            "winner_pinned_mode2": False,
            "mode1_durable": True,
        }
        minimal_view = PromoteView.from_dict(minimal_view_raw)
        self.assertIsNone(minimal_view.diff_digest)
        self.assertEqual(minimal_view.diff_bytes, 0)
        self.assertFalse(minimal_view.diff_applied)
        self.assertEqual(
            minimal_view.to_dict(),
            {
                **minimal_view_raw,
                "diff_digest": None,
                "diff_bytes": 0,
                "diff_applied": False,
            },
        )

        # Unknown keys in PromoteView and nested key
        with self.assertRaises(VeriNestProtocolError):
            PromoteView.from_dict({**view_raw, "unknown_field": 123})
        with self.assertRaises(VeriNestProtocolError):
            PromoteView.from_dict({**view_raw, "key": {**view_raw["key"], "extra": 1}})

        # Reject bool passed as int on all PromoteView integer fields
        for int_field in (
            "winner_branch_id",
            "winner_snapshot_id",
            "mode1_commit_version",
            "diff_bytes",
        ):
            for bad_bool in (True, False):
                with self.assertRaises(VeriNestProtocolError):
                    PromoteView.from_dict({**view_raw, int_field: bad_bool})
        for key_int_field in ("window", "sequence"):
            for bad_bool in (True, False):
                with self.assertRaises(VeriNestProtocolError):
                    PromoteView.from_dict(
                        {**view_raw, "key": {**view_raw["key"], key_int_field: bad_bool}}
                    )

        # Reject malformed diff_digest values
        for bad_digest in (
            [0] * 31,
            [0] * 33,
            [256] + [0] * 31,
            [-1] + [0] * 31,
            [True] * 32,
            "not-a-list",
        ):
            with self.assertRaises(VeriNestProtocolError):
                PromoteView.from_dict({**view_raw, "diff_digest": bad_digest})

        with self.assertRaises(VeriNestProtocolError):
            PromoteView.from_dict({"session": "sb-1"})


class PromoteClientCliMcpTests(unittest.TestCase):
    def setUp(self) -> None:
        self.state = _MockPromoteState()
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), _make_promote_handler(self.state))
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.addCleanup(self._stop_server)
        self.base_url = f"http://127.0.0.1:{self.server.server_port}"
        self.client = VeriNestClient(
            base_url=self.base_url,
            api_key=TEST_API_KEY,
            retry_config=RetryConfig(max_retries=3, base_delay_s=0.001, max_delay_s=0.01),
        )

    def _stop_server(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)

    def test_client_promote_query_and_idempotent_retry(self) -> None:
        manifest = PromoteDiffManifest(
            ops=[
                PromoteDiffOp.create_dir("app", mode=0o755),
                PromoteDiffOp.upsert_file("app/hello.txt", b"hello\n", mode=0o644),
                PromoteDiffOp.delete_path("app/old.txt"),
            ]
        )

        # Inject one 503 to verify idempotent retry reuses the exact (window, sequence)
        self.state.inject_503_once = True
        view = self.client.promote(
            "sb-1",
            winner_branch_id=101,
            winner_snapshot_id=202,
            expected_accepted_version=3,
            diff_manifest=manifest,
            window=7,
            sequence=10,
        )
        self.assertEqual(len(self.state.promote_post_calls), 2)
        self.assertEqual(self.state.promote_post_calls[0], self.state.promote_post_calls[1])
        self.assertEqual(view.session, "sb-1")
        self.assertEqual(view.promote_key, "sb-1:7:10")
        self.assertEqual(view.state, "settled")
        self.assertEqual(view.mode1_commit_version, 4)
        self.assertTrue(view.mode1_durable)
        self.assertFalse(view.winner_pinned_mode2)

        # Explicit idempotent replay with same fixed (window, sequence) returns identical view
        replay = self.client.promote(
            "sb-1",
            winner_branch_id=101,
            winner_snapshot_id=202,
            expected_accepted_version=3,
            diff_manifest=manifest,
            window=7,
            sequence=10,
        )
        self.assertEqual(replay, view)

        # Altered replay with same key raises 409 conflict
        with self.assertRaises(VeriNestConflictError):
            self.client.promote(
                "sb-1",
                winner_branch_id=999,
                winner_snapshot_id=202,
                expected_accepted_version=3,
                diff_manifest=manifest,
                window=7,
                sequence=10,
            )

        queried = self.client.query_promote("sb-1", "sb-1:7:10")
        self.assertEqual(queried, view)

    def test_sandbox_promote_updates_version_and_handles_empty_manifest(self) -> None:
        sb = self.client.connect("sb-1")
        sb.envd_access_token = "old-incarnation-token"
        view = sb.promote(winner_branch_id=11, winner_snapshot_id=22)
        self.assertEqual(view.state, "settled")
        self.assertEqual(view.mode1_commit_version, 4)
        self.assertEqual(view.diff_digest, PromoteDiffManifest().diff_digest())
        self.assertEqual(view.diff_bytes, 0)
        self.assertTrue(view.diff_applied)
        self.assertEqual(sb.current_version, 4)
        self.assertEqual(sb.phase, "unloaded")
        self.assertIsNone(sb.envd_access_token)

        # Verify empty manifest digest was sent automatically when diff_manifest=None
        last_body = self.state.promote_post_calls[-1]
        self.assertEqual(last_body["diff_bytes"], 0)
        self.assertEqual(last_body["diff_digest"], PromoteDiffManifest().diff_digest())
        self.assertNotIn("diff_manifest", last_body)

    def test_cli_promote_json_with_diff_file(self) -> None:
        manifest = PromoteDiffManifest(
            ops=[
                PromoteDiffOp.create_dir("app", mode=0o755),
                PromoteDiffOp.upsert_file("app/hello.txt", b"hello\n", mode=0o644),
                PromoteDiffOp.delete_path("app/old.txt"),
            ]
        )
        with tempfile.TemporaryDirectory() as tmpdir:
            diff_path = Path(tmpdir) / "diff.json"
            diff_path.write_text(json.dumps(manifest.to_dict()), encoding="utf-8")

            stdout = io.StringIO()
            with contextlib.redirect_stdout(stdout):
                rc = cli_main(
                    [
                        "--url",
                        self.base_url,
                        "--api-key",
                        TEST_API_KEY,
                        "promote",
                        "sb-1",
                        "--winner-branch-id",
                        "101",
                        "--winner-snapshot-id",
                        "202",
                        "--diff-file",
                        str(diff_path),
                        "--window",
                        "7",
                        "--sequence",
                        "21",
                        "--json",
                    ]
                )
            self.assertEqual(rc, 0)
            out = json.loads(stdout.getvalue())
            self.assertEqual(out["promote_key"], "sb-1:7:21")
            self.assertEqual(out["state"], "settled")
            self.assertEqual(out["mode1_commit_version"], 4)
            sent = self.state.promote_post_calls[-1]
            self.assertEqual(sent["diff_digest"], list(bytes.fromhex(GOLDEN_SHA256)))
            self.assertEqual(sent["diff_bytes"], 6)

    def test_mcp_verinest_promote_success_and_validation_errors(self) -> None:
        mcp = VeriNestMcpServer(self.client)
        manifest = PromoteDiffManifest(
            ops=[PromoteDiffOp.upsert_file("app/hello.txt", b"hello\n", mode=0o644)]
        )

        # Success call
        resp = mcp.handle_message(
            json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": "verinest_promote",
                        "arguments": {
                            "sandbox_id": "sb-1",
                            "winner_branch_id": 55,
                            "winner_snapshot_id": 66,
                            "expected_accepted_version": 3,
                            "diff_manifest": manifest.to_dict(),
                            "window": 7,
                            "sequence": 30,
                        },
                    },
                }
            )
        )
        assert resp is not None
        self.assertFalse(resp["result"]["isError"])
        content = resp["result"]["structuredContent"]
        self.assertEqual(content["promote_key"], "sb-1:7:30")
        self.assertEqual(content["state"], "settled")
        self.assertEqual(content["mode1_commit_version"], 4)

        # Validation error: non-positive winner_branch_id
        bad_winner = mcp.handle_message(
            json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {
                        "name": "verinest_promote",
                        "arguments": {
                            "sandbox_id": "sb-1",
                            "winner_branch_id": 0,
                            "winner_snapshot_id": 66,
                        },
                    },
                }
            )
        )
        assert bad_winner is not None
        self.assertTrue(bad_winner["result"]["isError"])
        self.assertEqual(bad_winner["result"]["structuredContent"]["error"], "ValueError")

        # Validation error: boolean winner_branch_id
        bool_winner = mcp.handle_message(
            json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": {
                        "name": "verinest_promote",
                        "arguments": {
                            "sandbox_id": "sb-1",
                            "winner_branch_id": True,
                            "winner_snapshot_id": 66,
                        },
                    },
                }
            )
        )
        assert bool_winner is not None
        self.assertTrue(bool_winner["result"]["isError"])

        # Validation error: malformed diff_manifest
        bad_manifest = mcp.handle_message(
            json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": 4,
                    "method": "tools/call",
                    "params": {
                        "name": "verinest_promote",
                        "arguments": {
                            "sandbox_id": "sb-1",
                            "winner_branch_id": 55,
                            "winner_snapshot_id": 66,
                            "diff_manifest": {"format_version": 1, "ops": [], "extra": True},
                        },
                    },
                }
            )
        )
        assert bad_manifest is not None
        self.assertTrue(bad_manifest["result"]["isError"])
        self.assertEqual(
            bad_manifest["result"]["structuredContent"]["error"],
            "VeriNestProtocolError",
        )


if __name__ == "__main__":
    unittest.main()
