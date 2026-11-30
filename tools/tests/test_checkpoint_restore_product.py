"""Restore resources and route evidence through the original guest owner."""

from dataclasses import asdict
import errno
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

from tools.hot_fanout.checkpoint import CheckpointGuest, Plan, Target
from tools.hot_fanout.checkpoint_linux import Process
from tools.hot_fanout.checkpoint_restore import RestoreGuest
from tools.hot_fanout.checkpoint_restore_resources import OBSERVE, RESERVE, RestoreResources
from tools.hot_fanout.checkpoint_restore_routes import OBSERVE as OBSERVE_ROUTE, RestoreRoutes
from tools.hot_fanout.prepared import _configure_restore
from tools.hot_fanout.service import _dispatch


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
            self.assertNotIn("token", str(ready))
            self.assertEqual(probe.call_args.args, (31007, "old-token"))
            self.assertEqual(self.routes.dispatch(self.route(self.target, self.c))["status"], "unknown")
            self.registry.fenced = lambda *_: False
            self.assertEqual(self.routes.dispatch(request)["status"], "unknown")
            self.registry.fenced = lambda *_: True
            probe.return_value = 200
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
                      patch("tools.hot_fanout.checkpoint_restore_routes._owns_tcp_listener", return_value=True)):
                    self.assertEqual(self.routes.dispatch(request)["status"], "unknown")
                    self.phase("source_continuing")
                    self.assertEqual(self.routes.dispatch(request)["listener"]["port"], port)
                    self.routes.source_credential = lambda _: "changed-token"
                    self.assertEqual(self.routes.dispatch(request)["status"], "unknown")
            finally:
                endpoint.shutdown()
                server.join()
