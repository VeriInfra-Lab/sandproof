"""End-to-end stdio JSON-RPC 2.0 tests for the VeriNest MCP server."""

from __future__ import annotations

from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import threading
import unittest

_SDK_ROOT = Path(__file__).resolve().parents[1]
if str(_SDK_ROOT) not in sys.path:
    sys.path.insert(0, str(_SDK_ROOT))
_TESTS_DIR = Path(__file__).resolve().parent
if str(_TESTS_DIR) not in sys.path:
    sys.path.insert(0, str(_TESTS_DIR))

from test_protocol_idempotency import (  # noqa: E402
    TEST_API_KEY,
    MockVeriNestState,
    make_handler,
)

EXPECTED_TOOLS = {
    "sandbox_create",
    "sandbox_exec",
    "sandbox_read_file",
    "sandbox_write_file",
    "sandbox_pause",
    "sandbox_resume",
    "sandbox_destroy",
    "sandbox_status",
    "sandbox_branch_speculate",
    "sandbox_promote",
    "verinest_promote",
}


class McpStdioEndToEndTests(unittest.TestCase):
    def setUp(self):
        self.state = MockVeriNestState()
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), make_handler(self.state))
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.addCleanup(self._stop_server)

        self.base_url = f"http://127.0.0.1:{self.server.server_port}"
        env = dict(os.environ)
        env["PYTHONPATH"] = str(_SDK_ROOT)
        self.proc = subprocess.Popen(
            [
                sys.executable,
                "-m",
                "verinest",
                "mcp",
                "--url",
                self.base_url,
                "--api-key",
                TEST_API_KEY,
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
        self.addCleanup(self._stop_proc)

    def _stop_proc(self):
        if self.proc.stdin and not self.proc.stdin.closed:
            self.proc.stdin.close()
        try:
            self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=5)
        for pipe in (self.proc.stdout, self.proc.stderr):
            if pipe and not pipe.closed:
                pipe.close()

    def _stop_server(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)

    def _send(self, payload: str | dict) -> None:
        assert self.proc.stdin is not None
        line = payload if isinstance(payload, str) else json.dumps(payload)
        self.proc.stdin.write(line + "\n")
        self.proc.stdin.flush()

    def _recv(self, timeout: float = 10.0) -> dict:
        assert self.proc.stdout is not None
        ready, _, _ = select.select([self.proc.stdout], [], [], timeout)
        if not ready:
            stderr_preview = ""
            if self.proc.poll() is not None and self.proc.stderr is not None:
                stderr_preview = self.proc.stderr.read()
            self.fail(
                f"MCP server did not reply within {timeout}s (poll={self.proc.poll()}, stderr={stderr_preview!r})"
            )
        line = self.proc.stdout.readline()
        self.assertTrue(line, "MCP server closed stdout unexpectedly")
        return json.loads(line)

    def _rpc(self, req_id: int, method: str, params: dict | None = None) -> dict:
        msg: dict = {"jsonrpc": "2.0", "id": req_id, "method": method}
        if params is not None:
            msg["params"] = params
        self._send(msg)
        resp = self._recv()
        self.assertEqual(resp["jsonrpc"], "2.0")
        self.assertEqual(resp["id"], req_id)
        return resp

    def test_full_mcp_stdio_lifecycle_and_mode2_tools(self):
        # 1. initialize + notifications/initialized + ping
        init = self._rpc(1, "initialize", {"protocolVersion": "2024-11-05", "clientInfo": {"name": "test"}})
        self.assertEqual(init["result"]["serverInfo"]["name"], "verinest")
        self.assertIn("tools", init["result"]["capabilities"])

        # Notification must NOT produce a response on stdout
        self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})

        ping = self._rpc(2, "ping")
        self.assertEqual(ping["result"], {})

        # 2. tools/list advertises all 10 required tools
        listed = self._rpc(3, "tools/list")
        tools = {t["name"]: t for t in listed["result"]["tools"]}
        self.assertEqual(set(tools.keys()), EXPECTED_TOOLS)

        # 3. Auto-create default sandbox on first sandbox_exec & reuse for write/read
        exec_resp = self._rpc(4, "tools/call", {"name": "sandbox_exec", "arguments": {"command": "echo ok"}})
        self.assertFalse(exec_resp["result"]["isError"])
        exec_data = exec_resp["result"]["structuredContent"]
        sb_id = exec_data["sandbox_id"]
        self.assertEqual(sb_id, "sb-1")
        self.assertEqual(exec_data["exit_code"], 0)
        self.assertEqual(exec_data["stdout"], "hello from verinest\n")

        write_resp = self._rpc(
            5,
            "tools/call",
            {"name": "sandbox_write_file", "arguments": {"path": "/tmp/a.txt", "content": "persisted!"}},
        )
        self.assertFalse(write_resp["result"]["isError"])
        self.assertEqual(write_resp["result"]["structuredContent"]["sandbox_id"], sb_id)

        read_resp = self._rpc(
            6,
            "tools/call",
            {"name": "sandbox_read_file", "arguments": {"path": "/tmp/a.txt"}},
        )
        self.assertFalse(read_resp["result"]["isError"])
        self.assertEqual(read_resp["result"]["structuredContent"]["content"], "persisted!")

        # 4. Status (cluster + default), pause, resume
        status_resp = self._rpc(7, "tools/call", {"name": "sandbox_status", "arguments": {}})
        self.assertFalse(status_resp["result"]["isError"])
        self.assertTrue(status_resp["result"]["structuredContent"]["readyz"]["ready"])
        self.assertEqual(status_resp["result"]["structuredContent"]["default_sandbox"]["phase"], "running")

        pause_resp = self._rpc(8, "tools/call", {"name": "sandbox_pause", "arguments": {}})
        self.assertFalse(pause_resp["result"]["isError"])
        self.assertEqual(pause_resp["result"]["structuredContent"]["phase"], "unloaded")

        resume_resp = self._rpc(9, "tools/call", {"name": "sandbox_resume", "arguments": {}})
        self.assertFalse(resume_resp["result"]["isError"])
        self.assertEqual(resume_resp["result"]["structuredContent"]["phase"], "running")

        # File still readable after resume with refreshed token
        read_after = self._rpc(
            10,
            "tools/call",
            {"name": "sandbox_read_file", "arguments": {"path": "/tmp/a.txt"}},
        )
        self.assertEqual(read_after["result"]["structuredContent"]["content"], "persisted!")

        # 5. Mode 2 branch speculate + exec on branch + promote
        spec_resp = self._rpc(
            11,
            "tools/call",
            {"name": "sandbox_branch_speculate", "arguments": {"count": 2, "batch_name": "try1"}},
        )
        self.assertFalse(spec_resp["result"]["isError"])
        branches = spec_resp["result"]["structuredContent"]["branches"]
        self.assertEqual(len(branches), 2)
        winner_id = branches[0]["sandbox_id"]
        loser_id = branches[1]["sandbox_id"]

        b_exec = self._rpc(
            12,
            "tools/call",
            {"name": "sandbox_exec", "arguments": {"sandbox_id": winner_id, "command": "pytest"}},
        )
        self.assertFalse(b_exec["result"]["isError"])
        self.assertEqual(b_exec["result"]["structuredContent"]["sandbox_id"], winner_id)

        promo_resp = self._rpc(
            13,
            "tools/call",
            {"name": "sandbox_promote", "arguments": {"winner_branch_id": winner_id, "batch_name": "try1"}},
        )
        self.assertFalse(promo_resp["result"]["isError"])
        self.assertEqual(promo_resp["result"]["structuredContent"]["winner_branch_id"], winner_id)
        self.assertEqual(promo_resp["result"]["structuredContent"]["closed_branches"], [loser_id])

        # 6. Destroy default sandbox cleanly
        destroy_resp = self._rpc(14, "tools/call", {"name": "sandbox_destroy", "arguments": {}})
        self.assertFalse(destroy_resp["result"]["isError"])
        self.assertEqual(destroy_resp["result"]["structuredContent"]["phase"], "cleaned")

    def test_error_handling_malformed_json_and_tool_errors(self):
        # Malformed JSON -> -32700 Parse error, server stays alive
        self._send("{not valid json")
        parse_err = self._recv()
        self.assertEqual(parse_err["error"]["code"], -32700)
        self.assertIsNone(parse_err["id"])

        # Invalid JSON-RPC request -> -32600
        self._send({"jsonrpc": "1.0", "id": 99, "method": "ping"})
        inv_err = self._recv()
        self.assertEqual(inv_err["error"]["code"], -32600)
        self.assertEqual(inv_err["id"], 99)

        # Unknown method -> -32601
        unknown_m = self._rpc(100, "does/not/exist")
        self.assertEqual(unknown_m["error"]["code"], -32601)

        # Unknown tool -> -32602
        unknown_t = self._rpc(101, "tools/call", {"name": "nonexistent_tool", "arguments": {}})
        self.assertEqual(unknown_t["error"]["code"], -32602)

        # Tool runtime error (capacity_exhausted) -> MCP result with isError=True
        self.state.injected_errors[("POST", "/v2/sandboxes")] = [
            (429, {"code": 429, "message": "Too Many Requests", "reason": "capacity_exhausted"}),
        ]
        cap_resp = self._rpc(102, "tools/call", {"name": "sandbox_create", "arguments": {}})
        self.assertTrue(cap_resp["result"]["isError"])
        err_info = cap_resp["result"]["structuredContent"]
        self.assertEqual(err_info["error"], "VeriNestCapacityError")
        self.assertEqual(err_info["reason"], "capacity_exhausted")

        # Server still healthy after all errors
        self.assertEqual(self._rpc(103, "ping")["result"], {})


if __name__ == "__main__":
    unittest.main()
