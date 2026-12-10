"""Restore resources and route evidence through the original guest owner."""

from dataclasses import asdict, replace
import errno
import json
import os
import shutil
import socket
import subprocess
import sys
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

from tools.hot_fanout.checkpoint import CheckpointGuest, Plan, Target
from tools.hot_fanout.linux import WHOLE_ROOT_SCOPE
from tools.hot_fanout.checkpoint_linux import Candidate, Process
from tools.hot_fanout.checkpoint_restore import RestoreGuest
from tools.hot_fanout.checkpoint_restore_resources import OBSERVE, RESERVE, RestoreCgroupBudget, RestoreResources
from tools.hot_fanout.checkpoint_restore_routes import (
    BIND_SOURCE, OBSERVE as OBSERVE_ROUTE, RestoreRoutes, RestoreSourceCredentials,
)
from tools.hot_fanout.prepared import _configure_restore
from tools.hot_fanout.service import _dispatch
from tools.hot_fanout.workspace_registry import Registration, WorkspaceRegistry, _identity


class ScopeBudget:
    memory_bytes = 1024

    def __init__(self):
        self.limit = 4096
        self.used = 1024
        self.identity = {"device": 7, "inode": 1}

    def sample(self, _):
        return {"pool": self.identity, "current": self.used, "limit": self.limit, "source_current": 512}

    def verify_candidate(self, plan, candidate, witness):
        return candidate.name == plan.candidate_id and witness["pool"] == self.identity


class Witnesses:
    def __init__(self):
        self.source = SimpleNamespace(merged=Path("/work"))
        self.scope = {"cgroup": {"device": 1, "inode": 2}, "workspace": {"device": 1, "inode": 3}}
        self.c_state = "R"
        self.b_state = "T"
        self.candidate = SimpleNamespace(name="b-slot")

    def source_binding(self, _target, process):
        if process != Process(21, 31, 41):
            raise ValueError("foreign worker")
        return self.source, self.scope

    def source_state(self, _target, process, scope):
        return self.c_state if process == Process(21, 31, 41) and scope == self.scope else None

    def candidate_lookup(self, _plan):
        return self.candidate

    def candidate_state(self, _plan, _prepared):
        return self.b_state


class HistoricalListener:
    def __init__(self, witnesses):
        self.witnesses = witnesses
        self.healthy = True
        self.launches = 0

    def launch(self, _plan, _prepared, _port, _token):
        self.launches += 1
        self.witnesses.b_state = "S"
        return {"listener_inode": 123}

    def ready(self, _plan, _prepared, _port, _token, binding):
        return (binding == {"listener_inode": 123} and self.healthy
                and self.witnesses.b_state == "S")


class ProductRestore(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.owner = CheckpointGuest(self.root / "owner", "runtime", 1, None, max_plans=5, scope="scope")
        self.addCleanup(self.owner.close)
        self.restore = RestoreGuest(self.owner, None, None)
        self.witnesses = Witnesses()
        self.restore.effects = self.witnesses
        self.budget = ScopeBudget()
        self.resources = RestoreResources(self.restore, self.root / "disk", self.budget, 1048576)
        self.source = Target("session", "session", "session", 1)
        self.target = Target("session", "session", "session", 2)
        self.c = Process(21, 31, 41)
        self.b = Process(22, 32, 42)
        self.plan = Plan.parse({"kind": "prepare", "operation_id": "restore", "runtime_id": "runtime",
                               "generation": 1, "checkpoint_id": "saved", "target": asdict(self.target),
                               "scope": "scope", "max_material_bytes": 65536,
                               "candidate_id": "b-slot", "material_sha256": "a" * 64})
        self.prepared = {"process": asdict(self.b)}
        self.listeners = HistoricalListener(self.witnesses)
        self.registry = SimpleNamespace(fenced=lambda *_: True, held=lambda _: False)
        self.routes = RestoreRoutes(self.restore, self.resources, self.registry, self.listeners,
                                    lambda _: "old-token", [31007])

    def allocation(self, operation):
        return {"operation": operation, "version": 1, "plan": self.plan.wire(),
                "source": asdict(self.source), "process": asdict(self.c)}

    def route(self, target, process):
        return {"operation": OBSERVE_ROUTE, "version": 1, "plan": self.plan.wire(),
                "target": asdict(target), "process": asdict(process)}

    def phase(self, phase):
        original = self.allocation(RESERVE)
        self.restore._store(self.plan, dict(phase=phase, scope=self.witnesses.scope, prepared=self.prepared,
                                          **{k: original[k] for k in ("plan", "source", "process")}))

    def test_same_service_routes_resources_and_requires_the_selected_listener(self):
        credentials = Mock()
        credentials.lookup.return_value = "old-token"
        self.restore.product = self.resources, self.routes, credentials
        self.restore.product_required = True
        self.assertEqual(_dispatch(None, self.allocation(RESERVE), self.restore)["status"], "reserved")
        self.assertEqual(_dispatch(None, self.allocation(OBSERVE), self.restore)["status"], "reserved")
        self.assertEqual(_dispatch(None, self.route(self.target, self.b), self.restore)["status"], "unknown")
        self.witnesses.c_state = "T"
        self.phase("source_frozen")
        path = self.owner.state / (self.plan.operation_id + ".json")
        self.owner._write(path, {"phase": "started", "plan": self.plan.wire()})
        self.owner.backend = Mock()
        self.owner.backend.observe.return_value = self.prepared
        self.witnesses.candidate_signal = Mock(side_effect=AssertionError("must launch selected listener"))
        activate = dict(self.allocation("checkpoint_activate_candidate"), prepared=self.prepared)
        with self.assertRaises(ValueError):
            _dispatch(None, activate, self.restore)
        self.assertEqual(self.restore._load(self.plan)["phase"], "source_frozen")
        activate["route"] = {"port": 31007, "access_token": "new-token"}
        with patch("tools.hot_fanout.checkpoint_restore_routes._probe", return_value=401):
            reply = _dispatch(None, activate, self.restore)
            self.assertEqual(reply["status"], "candidate_active")
            self.assertEqual(reply, _dispatch(None, activate, self.restore))
            self.assertNotIn("new-token", str(reply))
            self.assertEqual(self.listeners.launches, 1)
            self.assertEqual(_dispatch(None, self.route(self.target, self.b), self.restore)["status"], "ready")
            with self.assertRaises(ValueError):
                _dispatch(None, dict(activate, route={"port": 31007, "access_token": "changed"}), self.restore)

    def test_configured_pool_without_memory_controller_refuses_restore_only(self):
        pool = self.root / "guest-cgroup" / "pool"
        pool.mkdir(parents=True)
        (pool.parent / "cgroup.controllers").write_text("cpu pids")
        candidates = SimpleNamespace(cgroups=pool, limit_candidate=None)
        with self.assertLogs("tools.hot_fanout.prepared", "WARNING"):
            _configure_restore(self.restore, candidates, {}, object(), None)
        self.assertTrue(self.restore.product_required)
        self.assertIsNone(self.restore.product)
        self.assertIsNone(candidates.limit_candidate)
        with self.assertRaisesRegex(ValueError, "resources are unavailable"):
            _dispatch(None, self.allocation(RESERVE), self.restore)
        with self.assertRaisesRegex(ValueError, "resources are unavailable"):
            _dispatch(None, self.allocation("checkpoint_freeze_source"), self.restore)
        self.assertFalse(list(self.restore.directory.glob("*.json")))
        self.owner.backend = SimpleNamespace(available=lambda: True)
        probe = {"operation": "checkpoint_probe", "version": 1,
                 "runtime": {"runtime_id": "runtime", "generation": 1}}
        self.assertEqual(_dispatch(None, probe, self.restore)["status"], "available")

    def test_actual_reserved_blocks_read_only_replay_and_changed_pool(self):
        request = self.allocation(OBSERVE)
        self.assertEqual(self.resources.dispatch(request)["status"], "unknown")
        self.assertFalse(list(self.resources.disk_root.iterdir()))
        held = self.resources.dispatch(self.allocation(RESERVE))
        self.assertEqual(held["status"], "reserved")
        self.assertGreaterEqual(self.resources._file(self.plan).stat().st_blocks * 512, 65536)
        with patch("os.posix_fallocate", side_effect=AssertionError("replayed allocation")):
            self.assertEqual(self.resources.dispatch(request), held)
            self.assertEqual(self.resources.dispatch(self.allocation(RESERVE)), held)
        changed = dict(request, process=asdict(Process(21, 99, 41)))
        with self.assertRaises(ValueError):
            self.resources.dispatch(changed)
        self.budget.limit += 1
        self.assertEqual(self.resources.dispatch(request)["status"], "unknown")

    def test_capacity_refusal_does_not_touch_c_or_allocate_disk(self):
        self.budget.used = self.budget.limit
        self.assertEqual(self.resources.dispatch(self.allocation(RESERVE))["status"], "rejected")
        self.assertEqual(self.resources.dispatch(self.allocation(OBSERVE))["status"], "rejected")
        self.assertFalse(list(self.resources.disk_root.iterdir()))
        self.assertEqual(self.witnesses.c_state, "R")
        self.assertIsNone(self.restore._load(self.plan))

    def test_selected_source_and_live_sibling_reject_restore_in_two_leaf_pool(self):
        mib = 1024**2
        pool = self.root / "pool"
        source_scope = pool / "old-candidate" / "worker"
        sibling = pool / "sibling"
        source_scope.mkdir(parents=True)
        sibling.mkdir()
        for path, value in ((pool / "memory.max", 512 * mib),
                            (pool / "memory.current", 96 * mib),
                            (source_scope.parent / "memory.max", 256 * mib),
                            (source_scope.parent / "memory.current", 48 * mib),
                            (source_scope / "memory.current", 48 * mib),
                            (sibling / "memory.current", 48 * mib)):
            path.write_text(str(value))
        budget = object.__new__(RestoreCgroupBudget)
        budget.pool = pool
        info = pool.stat()
        budget.identity = {"device": info.st_dev, "inode": info.st_ino}
        budget.memory_bytes = 256 * mib
        self.resources.cgroups = budget
        self.witnesses.source.scope = source_scope
        self.witnesses.source.workspace = "/"
        self.source = Target("session", "branch", "first", 1)
        self.plan = replace(self.plan, target=replace(self.source, generation=2))
        self.assertEqual(self.resources.dispatch(self.allocation(RESERVE))["status"], "rejected")
        self.assertEqual(self.resources.dispatch(self.allocation(OBSERVE))["status"], "rejected")
        self.assertFalse(list(self.resources.disk_root.iterdir()))
        self.assertEqual(self.witnesses.c_state, "R")
        self.assertIsNone(self.restore._load(self.plan))

    def test_partial_allocate_unknown_does_not_qualify_or_retry(self):
        with patch("os.posix_fallocate", side_effect=OSError(errno.ENOSPC, "injected")) as allocate:
            self.assertEqual(self.resources.dispatch(self.allocation(RESERVE))["status"], "unknown")
            self.assertEqual(self.resources.dispatch(self.allocation(OBSERVE))["status"], "unknown")
            self.assertEqual(self.resources.dispatch(self.allocation(RESERVE))["status"], "unknown")
            self.assertEqual(allocate.call_count, 1)
        self.assertEqual(self.witnesses.c_state, "R")
        with self.assertRaises(ValueError):
            self.resources.release(self.plan)

    def test_selected_listener_is_once_only_and_old_sdk_token_is_rejected(self):
        self.assertEqual(self.resources.dispatch(self.allocation(RESERVE))["status"], "reserved")
        self.witnesses.c_state = "T"
        self.phase("activating")
        request = self.route(self.target, self.b)
        with patch("tools.hot_fanout.checkpoint_restore_routes._probe", return_value=401) as probe:
            with self.assertRaises(ValueError):
                self.routes.install_selected(self.plan, self.prepared, 31007, "old-token")
            self.assertTrue(self.routes.install_selected(self.plan, self.prepared, 31007, "new-token"))
            self.assertEqual(self.routes.dispatch(request)["status"], "unknown")
            self.phase("candidate_active")
            self.assertTrue(self.routes.install_selected(self.plan, self.prepared, 31007, "new-token"))
            ready = self.routes.dispatch(request)
            self.assertEqual(ready["status"], "ready")
            self.assertEqual(ready["listener"]["port"], 31007)
            self.assertEqual(len(ready["listener"]["source_revoked"]), 32)
            self.assertNotEqual(ready["listener"]["source_revoked"], ready["listener"]["evidence"])
            self.assertNotIn("token", str(ready))
            self.assertEqual(probe.call_args.args, (31007, "old-token"))
            self.assertEqual(self.routes.dispatch(self.route(self.target, self.c))["status"], "unknown")
            self.registry.fenced = lambda *_: False
            self.assertEqual(self.routes.dispatch(request)["status"], "unknown")
            self.registry.fenced = lambda *_: True
            probe.return_value = 200
            self.assertEqual(self.routes.dispatch(request)["status"], "unknown")
            probe.side_effect = TimeoutError
            self.assertEqual(self.routes.dispatch(request)["status"], "unknown")
            probe.side_effect = None
            probe.return_value = 401
            with patch.object(self.listeners, "ready", side_effect=[True, False]):
                self.assertEqual(self.routes.dispatch(request)["status"], "unknown")
        self.assertEqual(self.listeners.launches, 1)

    def test_candidate_route_loss_cannot_launch_from_observation(self):
        self.assertEqual(self.resources.dispatch(self.allocation(RESERVE))["status"], "reserved")
        self.witnesses.c_state = "T"
        self.phase("activating")
        with patch.object(self.listeners, "launch", side_effect=TimeoutError) as launch:
            self.assertFalse(self.routes.install_selected(self.plan, self.prepared, 31007, "new-token"))
            self.assertFalse(self.routes.install_selected(self.plan, self.prepared, 31007, "new-token"))
            self.assertEqual(self.routes.dispatch(self.route(self.target, self.b))["status"], "unknown")
            self.assertEqual(launch.call_count, 1)
        self.assertEqual(self.witnesses.c_state, "T")

    def test_release_requires_original_cleanup_and_never_recreates_disk(self):
        self.assertEqual(self.resources.dispatch(self.allocation(RESERVE))["status"], "reserved")
        with self.assertRaises(ValueError):
            self.resources.release(self.plan)
        self.phase("source_continuing")
        self.resources.release(self.plan)
        self.resources.release(self.plan)
        self.assertFalse(list(self.resources.disk_root.iterdir()))
        self.assertEqual(self.resources.dispatch(self.allocation(RESERVE))["status"], "unknown")

    def test_l2_2_import_releases_hold_blocks_and_cas_hit_skips_duplicate_fallocate(self):
        import hashlib
        import io
        from tools.hot_fanout.checkpoint_material import CheckpointMaterials

        blobs = (b"process-image-bytes", b"layer-00-bytes")
        records = [
            {"name": "process", "kind": "process_image", "bytes": len(blobs[0]),
             "sha256": list(hashlib.sha256(blobs[0]).digest())},
            {"name": "layer-00", "kind": "file_layer", "bytes": len(blobs[1]),
             "sha256": list(hashlib.sha256(blobs[1]).digest())},
        ]
        op = {"deployment": "demo", "owner": "owner", "window": 1, "sequence": 2}
        src = {"incarnation": 3, "session": "training", "target": {"kind": "root"},
               "generation": 3, "capture": 5, "writer": "capture-worker"}
        manifest = json.dumps({
            "operation": op, "source": src, "checkpoint": "saved", "scope": "scope",
            "physical_parents": [], "files": records,
        }, separators=(",", ":")).encode()
        plan = Plan.parse({
            **self.plan.wire(),
            "material_sha256": hashlib.sha256(manifest).hexdigest(),
        })
        materials = CheckpointMaterials(
            self.root / "materials", max_bytes=1048576,
            volume_sizes=lambda _p, roots: [len(b) for b in roots],
            encode=lambda blob, out, _n: out.write_bytes(blob),
        )
        self.owner.backend = SimpleNamespace(
            available=lambda: True,
            materials=materials,
            import_materials=materials.import_adopted,
        )
        self.restore.product = self.resources, self.routes, None
        reserve_req = {"operation": RESERVE, "version": 1, "plan": plan.wire(),
                       "source": asdict(self.source), "process": asdict(self.c)}
        observe_req = dict(reserve_req, operation=OBSERVE)
        held = self.resources.dispatch(reserve_req)
        self.assertEqual(held["status"], "reserved")
        hold_file = self.resources._file(plan)
        self.assertGreaterEqual(hold_file.stat().st_blocks * 512, plan.max_material_bytes)

        # Importing materials truncates the .hold file to 0 so peak disk is not doubled.
        self.restore.import_materials(plan, manifest, op, src, [io.BytesIO(b) for b in blobs])
        self.assertEqual(hold_file.stat().st_size, 0)
        self.assertEqual(self.resources.dispatch(observe_req), held)

        # Release original plan cleans up its hold while CAS material remains on disk.
        self.restore._store(plan, dict(
            phase="source_continuing", scope=self.witnesses.scope, prepared=self.prepared,
            plan=plan.wire(), source=asdict(self.source), process=asdict(self.c),
        ))
        self.resources.release(plan)
        self.assertFalse(hold_file.exists())

        # A subsequent plan with the same (checkpoint_id, material_sha256) skips fallocate.
        sibling = Plan.parse({
            **plan.wire(),
            "operation_id": "restore-sibling",
            "candidate_id": "b-sibling",
            "target": asdict(Target("session", "session", "session", 3)),
        })
        sibling_req = {"operation": RESERVE, "version": 1, "plan": sibling.wire(),
                       "source": asdict(self.source), "process": asdict(self.c)}
        with patch("os.posix_fallocate", side_effect=AssertionError("CAS hit must not fallocate")):
            sib_held = self.resources.dispatch(sibling_req)
        self.assertEqual(sib_held["status"], "reserved")
        self.assertEqual(self.resources._file(sibling).stat().st_size, 0)

    def test_c_route_checks_original_process_and_real_http_auth_after_continue(self):
        import http.server
        import threading

        class Endpoint(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                authenticated = (self.path == "/files?path=%2Fetc%2Fpasswd"
                                 and self.headers.get("X-Access-Token") == "old-token")
                self.send_response(200 if authenticated else 401)
                self.end_headers()

        self.phase("continuing")
        with http.server.HTTPServer(("127.0.0.1", 0), Endpoint) as endpoint:
            server = threading.Thread(target=endpoint.serve_forever, daemon=True)
            server.start()
            try:
                port = endpoint.server_port
                entry = SimpleNamespace(source=self.witnesses.source, port=port, sdk=Process(23, 33, 43),
                                        gate=Path("/fake/registered/sdk"))
                self.registry._entry = lambda _: entry
                request = self.route(self.source, self.c)
                with (patch.object(Process, "current", return_value=True),
                      patch("tools.hot_fanout.checkpoint_restore_routes._pids", return_value={23}),
                      patch("tools.hot_fanout.checkpoint_restore_routes._workspace_matches", return_value=True),
                      patch("tools.hot_fanout.workspace_registry.WorkspaceRegistry._sdk_listener", return_value=True)):
                    self.assertEqual(self.routes.dispatch(request)["status"], "unknown")
                    self.phase("source_continuing")
                    self.assertEqual(self.routes.dispatch(request)["listener"]["port"], port)
                    self.routes.source_credential = lambda _: "changed-token"
                    self.assertEqual(self.routes.dispatch(request)["status"], "unknown")
            finally:
                endpoint.shutdown()
                server.join()


    @unittest.skipUnless(sys.platform == "linux", "requires Linux process namespaces and TCP fd ownership")
    def test_running_session_credential_binds_only_the_registered_listener(self):
        from http.server import BaseHTTPRequestHandler, HTTPServer
        from threading import Thread

        class Endpoint(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                authenticated = (self.path == "/files?path=%2Fetc%2Fpasswd"
                                 and self.headers.get("X-Access-Token") == "old-token")
                self.send_response(200 if authenticated else 401)
                self.end_headers()

        self.owner.scope = WHOLE_ROOT_SCOPE
        credentials = RestoreSourceCredentials(self.owner, self.registry)
        self.restore.product = self.resources, self.routes, credentials
        request = dict(operation=BIND_SOURCE, version=1, target=asdict(self.source),
                       runtime=dict(runtime_id="runtime", generation=1), access_token="old-token")
        gate = self.root / "sdk"
        gate.mkdir()
        members = gate / "cgroup.procs"
        envd = Process.read(os.getpid())

        with HTTPServer(("127.0.0.1", 0), Endpoint) as endpoint, subprocess.Popen(
            [sys.executable, "-c", "import sys; sys.stdin.buffer.read()"], stdin=subprocess.PIPE,
        ) as writer:
            server = Thread(target=endpoint.serve_forever, daemon=True)
            server.start()
            child = Process.read(writer.pid)
            work, merged = self.root / "work", self.root / "merged"
            work.mkdir()
            merged.mkdir()
            source = SimpleNamespace(scope=work, merged=merged)
            entry = Registration(source, envd, gate, endpoint.server_port, self.root / "health",
                                 tuple(map(_identity, (work, gate, merged))))
            self.registry.entries = {self.source: entry}
            self.registry._entry = lambda target: WorkspaceRegistry._entry(self.registry, target)
            self.registry._sdk_matches = lambda *_: True

            def bind(*pids):
                credentials._path(self.source).unlink(missing_ok=True)
                members.write_text("".join(f"{pid}\n" for pid in pids))
                return _dispatch(None, request, self.restore)["status"]

            try:
                self.assertEqual(bind(envd.pid), "bound")
                self.assertEqual(bind(envd.pid, child.pid), "bound")
                self.assertEqual(bind(child.pid), "unknown")
                self.registry.entries[self.source] = replace(entry, sdk=replace(envd, start_ticks=envd.start_ticks + 1))
                self.assertEqual(bind(envd.pid, child.pid), "unknown")
                self.registry.entries[self.source] = replace(entry, sdk=child)
                # The leaf has a listener, but the PID registered as envd does
                # not hold its listening fd. Another member cannot prove it.
                with self.assertRaisesRegex(OSError, "listener ownership"):
                    bind(envd.pid, child.pid)
                self.assertFalse(credentials._path(self.source).exists())
                self.registry.entries[self.source] = entry
                gate.rename(gate.with_name("old-sdk"))
                gate.mkdir()
                with self.assertRaisesRegex(ValueError, "registered workspace scope changed"):
                    bind(envd.pid, child.pid)
                self.assertFalse(credentials._path(self.source).exists())
            finally:
                endpoint.shutdown()
                server.join()
                writer.communicate(timeout=5)

    def test_branch_credential_binds_exact_770_port_and_rechecks_after_ack_loss(self):
        branch = Target("session", "branch", "branch-c", 1)
        sibling = Target("session", "branch", "sibling", 1)
        branch_sdk, sibling_sdk = Process(23, 33, 43), Process(24, 34, 44)
        self.registry._entry = {
            branch: SimpleNamespace(port=31007, sdk=branch_sdk, gate="branch-c", source=self.witnesses.source),
            sibling: SimpleNamespace(port=31008, sdk=sibling_sdk, gate="sibling", source=self.witnesses.source),
        }.__getitem__
        request = {"operation": BIND_SOURCE, "version": 1, "target": asdict(branch),
                   "runtime": {"runtime_id": "runtime", "generation": 1},
                   "source_port": 31007, "access_token": "branch-secret"}
        credentials = RestoreSourceCredentials(self.owner, self.registry)
        self.restore.product = self.resources, self.routes, credentials

        def bind(message):
            return _dispatch(None, message, self.restore)

        expected = {"version": 1, "runtime": request["runtime"], "target": asdict(branch),
                    "source_port": 31007, "status": "bound"}
        listeners = {(31007, "branch-secret"): 200, (31008, "sibling-secret"): 200}
        with (patch.object(Process, "current", return_value=True),
              patch("tools.hot_fanout.checkpoint_restore_routes._pids",
                    side_effect=lambda gate: {23} if gate == "branch-c" else {24}),
              patch("tools.hot_fanout.checkpoint_restore_routes._workspace_matches", return_value=True),
              patch("tools.hot_fanout.workspace_registry.WorkspaceRegistry._sdk_listener", return_value=True),
              patch("tools.hot_fanout.checkpoint_restore_routes._probe",
                    side_effect=lambda port, token: listeners.get((port, token), 401)) as probe):
            self.assertEqual(bind(dict(request, access_token="sibling-secret"))["status"], "unknown")
            with self.assertRaises(ValueError):
                bind(dict(request, target=asdict(sibling)))
            self.assertEqual(bind(request), expected)
            reopened = RestoreSourceCredentials(self.owner, self.registry)
            self.restore.product = self.resources, self.routes, reopened
            self.assertEqual(bind(request), expected)
            with self.assertRaises(ValueError):
                bind(dict(request, source_port=31008))
            del listeners[(31007, "branch-secret")]
            self.assertEqual(bind(request)["status"], "unknown")
            self.assertTrue(all(call.args[0] == 31007 for call in probe.call_args_list))

    def test_framed_retirement_keeps_original_until_both_writers_are_gone(self):
        import socket
        import threading
        import time

        from tools.hot_fanout.service import _firecracker_exchange, _read_frame, _reply, _write_frame

        def exchange(message, *, drop_reply=False):
            device, host = socket.socketpair()

            def handle():
                with device:
                    line = device.makefile("rb", buffering=0).readline()
                    if line != b"CONNECT 770\n":
                        return
                    device.sendall(b"OK 5252\n")
                    send = (lambda *_: None) if drop_reply else _write_frame
                    _reply(None, device, _read_frame, send, self.restore)

            thread = threading.Thread(target=handle)
            thread.start()
            try:
                with host:
                    host.settimeout(2)
                    return _firecracker_exchange(host, message, time.monotonic() + 2)
            finally:
                thread.join(timeout=3)
                self.assertFalse(thread.is_alive())

        self.assertEqual(self.resources.dispatch(self.allocation(RESERVE))["status"], "reserved")
        self.restore.ingress = self.registry
        self.restore.product = self.resources, self.routes, None
        self.witnesses.c_state = "T"
        self.phase("activating")
        sdk = {"gone": False}
        self.registry.retired_fenced_sdk = lambda *_: sdk["gone"]
        self.registry.retire_fenced_sdk = Mock(side_effect=[
            OSError("SDK gate is still populated"), None
        ])

        self.witnesses.source_signal = Mock(side_effect=lambda *_: setattr(self.witnesses, "c_state", "exited"))
        context = {"version": 1, "plan": self.plan.wire(), "source": asdict(self.source)}
        probe = dict(context, operation="checkpoint_restore_probe_retirement")
        apply = dict(context, operation="checkpoint_restore_retire_registered_source", process=asdict(self.c))
        observe = dict(apply, operation="checkpoint_restore_observe_retired_source")
        route = self.route(self.target, self.b)
        with patch("tools.hot_fanout.checkpoint_restore_routes._probe", return_value=401):
            self.assertTrue(self.routes.install_selected(self.plan, self.prepared, 31007, "new-token"))
            self.phase("candidate_active")
            before = exchange(route)["listener"]
            self.assertEqual(exchange(probe)["process"], asdict(self.c))
            self.assertEqual(exchange(observe)["status"], "candidate_active")
            self.assertEqual(exchange(apply)["status"], "unknown")
            self.assertEqual(exchange(observe)["status"], "unknown")
            self.assertTrue(self.restore.has_pending_effects())
            self.assertFalse(self.resources.released(self.plan))
            original_retire = self.registry.retire_fenced_sdk

            def finish(*args):
                original_retire(*args)
                sdk["gone"] = True

            self.registry.retire_fenced_sdk = finish
            with self.assertRaises(OSError):
                exchange(apply, drop_reply=True)
            retired = exchange(observe)
            self.assertEqual(retired["status"], "source_exited")
            self.assertEqual(retired["receipt"]["candidate"], asdict(self.b))
            self.assertEqual(exchange(probe)["process"], asdict(self.c))
            self.assertEqual(exchange(route)["listener"], before)
            self.assertEqual(exchange(dict(observe, process=asdict(self.b))), {"status": "rejected"})
            self.assertNotIn("token", str(retired))
        self.assertFalse(self.restore.has_pending_effects())
        self.assertTrue(self.resources.released(self.plan))
        self.witnesses.source_signal.assert_called_once()
        self.assertEqual(original_retire.call_count, 2)

    def test_retired_source_requires_original_managed_sdk_unit_stopped(self):
        from tools.hot_fanout.workspace_registry import CGROUP, WorkspaceRegistry

        registry = object.__new__(WorkspaceRegistry)
        registry.state = self.root / "registry-state"
        registry.state.mkdir()
        entry = SimpleNamespace(gate=CGROUP / "system.slice/sandproof-envd.service",
                                source=SimpleNamespace(workspace="/work"),
                                sdk=SimpleNamespace(current=lambda: False), identities=[None, (1, 2)])
        registry._retirement_entry = lambda *_: entry
        registry._retirement_gate = lambda *_: None
        state = {"stopped": False}

        def systemctl(args, **_):
            self.assertEqual(args[-1], "sandproof-envd.service")
            if "stop" in args:
                state["stopped"] = True
                return SimpleNamespace(returncode=0, stdout="")
            output = ("ActiveState=inactive\nSubState=dead\n" if state["stopped"] else
                      "ActiveState=activating\nSubState=auto-restart\n")
            return SimpleNamespace(returncode=0, stdout=output)

        with (patch("tools.hot_fanout.workspace_registry.subprocess.run", side_effect=systemctl) as service,
              patch("tools.hot_fanout.workspace_registry._write_control") as kill):
            self.assertFalse(registry.retired_fenced_sdk(self.plan, self.source))
            registry.retire_fenced_sdk(self.plan, self.source)
            self.assertTrue(registry.retired_fenced_sdk(self.plan, self.source))
            registry.retire_fenced_sdk(self.plan, self.source)
            self.assertEqual(sum("stop" in call.args[0] for call in service.call_args_list), 1)
            kill.assert_not_called()

    @unittest.skipUnless(Path("/proc/self/ns/mnt").exists(), "Linux process namespaces required")
    def test_whole_root_retirement_after_original_worker_exits(self):
        from tools.hot_fanout.workspace_registry import Registration, WorkspaceRegistry, _identity

        def process():
            child = subprocess.Popen(
                ["/usr/bin/sleep", "30"], stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )
            self.addCleanup(child.wait, timeout=3)
            self.addCleanup(child.kill)
            return child

        worker, sdk = process(), process()
        work, gate, state = (self.root / name for name in ("work-leaf", "sdk-leaf", "registry-state"))
        for path in (work, gate, state):
            path.mkdir()
        (work / "cgroup.procs").write_text(f"{worker.pid}\n")
        (work / "cgroup.events").write_text("populated 1\n")
        members = gate / "cgroup.procs"
        members.write_text(f"{sdk.pid}\n")
        (gate / "cgroup.events").write_text("populated 1\nfrozen 1\n")
        merged = Path("/")
        source = SimpleNamespace(
            workspace="/", merged=merged, scope=work,
            init=Process.read(os.getpid()), worker=Process.read(worker.pid),
        )
        registry = object.__new__(WorkspaceRegistry)
        registry.state = state
        # Reserve an otherwise unused TCP port throughout the drain check.
        with socket.socket() as port_pin:
            port_pin.bind(("127.0.0.1", 0))
            entry = Registration(source, Process.read(sdk.pid), gate, port_pin.getsockname()[1],
                                 self.root / "health", tuple(map(_identity, (work, gate, merged))))
            registry.entries = {self.source: entry}
            registry._fence_path(entry).write_text(json.dumps(self.plan.wire()))
            stopped = False

            def systemctl(args, **_):
                nonlocal stopped
                if "stop" in args:
                    stopped = True
                return SimpleNamespace(returncode=0, stdout=(
                    "ActiveState=inactive\nSubState=dead\n" if stopped else "ActiveState=active\nSubState=running\n"
                ))

            def kill_original(path, content):
                self.assertEqual((path, content), (gate / "cgroup.kill", b"1"))
                sdk.kill()
                sdk.wait(timeout=3)
                members.write_text("")
                (gate / "cgroup.events").write_text("populated 0\nfrozen 1\n")

            module = "tools.hot_fanout.workspace_registry"
            with (patch(module + "._protected", side_effect=lambda path, **_: path),
                  patch(module + "._sdk_cgroups_readonly", return_value=True),
                  patch(module + "._owns_tcp_listener", return_value=True),
                  patch.object(registry, "_managed_sdk_unit", return_value="sandproof-envd.service"),
                  patch(module + ".subprocess.run", side_effect=systemctl) as service,
                  patch(module + "._write_control", side_effect=kill_original) as control):
                self.assertTrue(registry._sdk_quiescent(entry))
                selected_source = SimpleNamespace(**vars(source))
                selected_source.init = source.worker
                selected = replace(entry, source=selected_source, retirement_keeper=source.init)
                selected_fence = registry._new_fence(self.plan, selected)
                self.assertGreater(selected_fence["retirement"]["mount_namespace"], 0)
                worker.terminate()
                worker.wait(timeout=3)
                (work / "cgroup.procs").write_text("")
                (work / "cgroup.events").write_text("populated 0\n")
                self.assertFalse(registry._sdk_quiescent(entry))
                self.assertTrue(entry.sdk.current())
                registry.entries[self.source] = selected
                self.assertFalse(registry._retiring_sdk_quiescent(self.plan, self.source, selected))
                fence = registry._fence_path(selected)
                fence.write_text(json.dumps(selected_fence))
                self.assertTrue(registry._retiring_sdk_quiescent(self.plan, self.source, selected))
                wrong_sdk = replace(selected, sdk=replace(selected.sdk, start_ticks=selected.sdk.start_ticks + 1))
                self.assertIsNone(registry._read_fence(self.plan, wrong_sdk))
                with patch(module + ".whole_root.mount_namespace",
                           return_value=selected_fence["retirement"]["mount_namespace"] + 1):
                    with self.assertRaisesRegex(OSError, "writers are still uncertain"):
                        registry.retire_fenced_sdk(self.plan, self.source)
                with patch(module + "._sdk_cgroups_readonly", return_value=False):
                    with self.assertRaisesRegex(OSError, "writers are still uncertain"):
                        registry.retire_fenced_sdk(self.plan, self.source)
                registry.entries[self.source] = entry
                fence.write_text(json.dumps(self.plan.wire()))
                members.write_text(f"{sdk.pid}\n{os.getpid()}\n")
                with self.assertRaisesRegex(OSError, "writers are still uncertain"):
                    registry.retire_fenced_sdk(self.plan, self.source)
                service.assert_not_called()
                control.assert_not_called()
                members.write_text(f"{sdk.pid}\n")
                registry.retire_fenced_sdk(self.plan, self.source)
                self.assertTrue(registry.retired_fenced_sdk(self.plan, self.source))
                registry.retire_fenced_sdk(self.plan, self.source)
                self.assertEqual(sum("stop" in call.args[0] for call in service.call_args_list), 1)
                control.assert_called_once()

    def test_whole_root_sdk_retirement_requires_its_protected_leaf(self):
        from tools.hot_fanout import whole_root
        from tools.hot_fanout.workspace_registry import WorkspaceRegistry

        whole = SimpleNamespace(gate=whole_root.SDK, source=SimpleNamespace(workspace="/"))
        self.assertEqual(WorkspaceRegistry._managed_sdk_unit(whole), "sandproof-envd.service")
        whole.source.workspace = "/work"
        self.assertIsNone(WorkspaceRegistry._managed_sdk_unit(whole))

    def test_selected_socket_reports_actual_old_sdk_http_denial(self):
        import http.server
        import threading

        from tools.hot_fanout.linux import _status

        calls = []
        state = {"old_status": 401}

        class Endpoint(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                credential = self.headers.get("X-Access-Token")
                calls.append(credential)
                status = 200 if credential == "new-token" else state["old_status"]
                self.send_response(status)
                self.end_headers()

        endpoint = http.server.HTTPServer(("127.0.0.1", 0), Endpoint)
        with endpoint:
            worker = threading.Thread(target=endpoint.serve_forever, daemon=True)
            worker.start()
            try:
                port = endpoint.server_port
                self.routes.ports = frozenset({port})
                self.assertEqual(self.resources.dispatch(self.allocation(RESERVE))["status"], "reserved")
                self.witnesses.c_state = "T"
                self.phase("activating")

                def ready(_plan, _prepared, port, token, binding):
                    return (binding == {"listener_inode": 123}
                            and _status(port, "GET", "/files?path=%2Fetc%2Fpasswd", 0.5, token=token) == 200)

                with patch.object(self.listeners, "ready", side_effect=ready):
                    self.assertTrue(self.routes.install_selected(self.plan, self.prepared, port, "new-token"))
                    self.phase("candidate_active")
                    request = self.route(self.target, self.b)
                    calls.clear()
                    first = self.routes.dispatch(request)["listener"]
                    self.assertEqual(calls, ["new-token", "old-token", "new-token"])
                    self.assertEqual(first["port"], port)
                    state["old_status"] = 503
                    self.assertEqual(self.routes.dispatch(request)["status"], "unknown")
                    state["old_status"] = 403
                    second = self.routes.dispatch(request)["listener"]
                    self.assertEqual(second["evidence"], first["evidence"])
                    self.assertNotEqual(second["source_revoked"], first["source_revoked"])
            finally:
                endpoint.shutdown()
                worker.join()


class RepeatedRestoreRegistration(unittest.TestCase):
    def test_promoted_source_is_exact_after_restart_and_only_original_can_retire(self):
        from tools.hot_fanout import whole_root
        from tools.hot_fanout import workspace_registry as implementation

        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch).resolve()
            state = root / "registrations"
            scope, merged = root / "cgroup", root / "root"
            work, gate = scope / "worker", scope / "sdk"
            for path in (scope, work, gate, merged):
                path.mkdir()
            keeper, worker, sdk = Process(21, 31, 41), Process(22, 32, 41), Process(23, 33, 41)
            candidate = Candidate(keeper, scope, merged, "/")
            target = Target("session", "branch", "same-branch", 2)
            original = Plan("prepare", "first-restore", "runtime", 1, "saved", target,
                            whole_root.SCOPE, 65536, "first-candidate", "a" * 64)
            replacement = Plan("prepare", "second-restore", "runtime", 1, "saved",
                               Target("session", "branch", "same-branch", 3),
                               whole_root.SCOPE, 65536, "second-candidate", "a" * 64)
            prepared = {"keeper": asdict(keeper), "process": asdict(worker),
                        "scope": dict(zip(("device", "inode"), implementation._identity(scope)))}
            binding = {"envd": asdict(sdk), "source_leaves": {
                "worker": list(implementation._identity(work)), "sdk": list(implementation._identity(gate)),
            }}
            profile = {"scope": whole_root.SCOPE, "max_plans": 10, "max_bytes": 8 * 1024**2,
                       "volume_bytes": 1024**2, "root_volume_bytes": 1024**2,
                       "slots": [{"slot": "initial", "kind": "session", "work_cgroup": str(whole_root.WORKERS),
                                  "sdk_cgroup": str(whole_root.SDK), "workspace": str(whole_root.MERGED),
                                  "port": 49983, "health": str(root / "health"),
                                  "worker_unit": "sandproof-checkpoint-worker.service"}]}
            registry_class = implementation.WorkspaceRegistry
            with (patch.object(implementation, "_protected", side_effect=lambda path, **_: path),
                  patch.object(implementation, "source_matches", return_value=True),
                  patch.object(implementation, "_pids", return_value={sdk.pid}),
                  patch.object(implementation, "_sdk_cgroups_readonly", return_value=True),
                  patch.object(implementation, "_owns_tcp_listener", return_value=True) as listener,
                  patch.object(registry_class, "_sdk_matches", return_value=True),
                  patch.object(Process, "current", return_value=True)):
                registry = registry_class(state, profile)
                registry.prepare_selected(original, candidate, prepared, binding, 31007)
                listener.assert_called_once_with(gate, 31007, observe=True, network_pid=sdk.pid)
                with self.assertRaises(ValueError):
                    registry.source_for(target)
                registry.promote_selected(original)
                registry = registry_class(state, profile)
                self.assertEqual(registry.source_for(target).worker, worker)
                with self.assertRaises(ValueError):
                    registry.source_for(Target("session", "branch", "sibling", 2))
                with self.assertRaises(ValueError):
                    registry.source_for(Target("session", "branch", "same-branch", 1))
                with self.assertRaises(ValueError):
                    registry.prepare_selected(original, candidate, prepared, binding, 31008)
                entry = registry._entry(target)
                registry._fence_path(entry).write_text(json.dumps(replacement.wire()))

            cleanup = SimpleNamespace(discard=Mock(side_effect=lambda _: shutil.rmtree(scope) is None),
                                      discarded=Mock(side_effect=lambda _: not scope.exists()))
            with (patch.object(registry, "retired_fenced_sdk", return_value=True),
                  patch.object(registry, "retired_worker", return_value=True),
                  patch.object(implementation, "_protected", side_effect=lambda path, **_: path),
                  patch.object(Process, "current", return_value=False)):
                self.assertFalse(registry.retire_selected(replacement, target, cleanup, apply=False))
                self.assertTrue(registry.retire_selected(replacement, target, cleanup, apply=True))
                self.assertTrue(registry.retire_selected(replacement, target, cleanup, apply=False))
                foreign = Plan(**{**vars(replacement), "operation_id": "other-operation"})
                with self.assertRaises(ValueError):
                    registry.retire_selected(foreign, target, cleanup, apply=False)
                cleanup.discard.assert_called_once_with(original)

    def test_selected_source_headroom_is_charged_in_the_same_finite_pool(self):
        with tempfile.TemporaryDirectory() as scratch:
            pool = Path(scratch).resolve()
            scope = pool / "old-candidate"
            leaf = scope / "worker"
            leaf.mkdir(parents=True)
            for path, value in ((pool / "memory.max", 4096), (pool / "memory.current", 1600),
                                (scope / "memory.max", 1024), (scope / "memory.current", 600),
                                (leaf / "memory.current", 400)):
                path.write_text(str(value))
            budget = object.__new__(RestoreCgroupBudget)
            budget.pool = pool
            info = pool.stat()
            budget.identity = {"device": info.st_dev, "inode": info.st_ino}
            budget.memory_bytes = 1024
            source = SimpleNamespace(scope=leaf, workspace="/")
            self.assertEqual(budget.sample(source)["source_headroom"], 424)
            with self.assertRaises(ValueError):
                budget.sample(SimpleNamespace(scope=scope, workspace="/"))
