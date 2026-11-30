from pathlib import Path
import json
import socket
import subprocess
import sys
import tempfile
from threading import Event
from types import SimpleNamespace
import unittest
from unittest.mock import MagicMock, Mock, patch

from tools.hot_fanout.checkpoint import CheckpointGuest, Plan
from tools.hot_fanout.checkpoint_linux import Process, Source
from tools.hot_fanout.prepared import _workspace_capability
from tools.hot_fanout.service import _read_frame, _write_frame, serve_from_checkpoint
from tools.hot_fanout.whole_vm import WholeVmGuest
from tools.hot_fanout import gate_a_health, gate_a_worker
from tools.hot_fanout.workspace_registry import OBSERVE, REGISTER, Registration, WorkspaceRegistry
from tools.tests.test_checkpoint_guest import SAMPLES


class WorkspaceStartupTests(unittest.TestCase):
    @unittest.skipUnless(hasattr(socket, "AF_VSOCK"), "requires the Linux vsock interface")
    def test_listener_and_initial_binding_respond_while_tools_probe_is_blocked(self):
        probing, release, finished = Event(), Event(), Event()

        def blocked_probe(_):
            probing.set()
            try:
                if not release.wait(5):
                    raise TimeoutError()
            finally:
                finished.set()

        start, available, _ = _workspace_capability(Path("/capability"), blocked_probe)
        donor, listener = Mock(), MagicMock()
        listener.__enter__.return_value = listener
        donor.checkpoint_available.return_value = True
        binding = {"runtime_id": "vm-c", "generation": 9, "checkpoint_id": "warm0"}
        observe = {"operation": "checkpoint_observe_initial_runtime", "version": 1, "binding": binding}
        bind = dict(observe, operation="checkpoint_bind_initial_runtime")
        requests = [{"operation": "probe"}, observe, bind, observe]
        with tempfile.TemporaryDirectory() as temp:
            pairs = [socket.socketpair() for _ in requests]
            for (client, server), request in zip(pairs, requests, strict=True):
                self.addCleanup(client.close)
                self.addCleanup(server.close)
                client.settimeout(1)
                _write_frame(client, request)
            listener.accept.side_effect = [*((server, (socket.VMADDR_CID_HOST, 1))
                                             for _, server in pairs), OSError("stop listener")]

            def after_listen():
                donor.attach_prepared_donor.assert_called_once()
                listener.bind.assert_called_once_with((socket.VMADDR_CID_ANY, 770))
                listener.listen.assert_called_once_with(16)
                start()
                self.assertTrue(probing.wait(2))

            def checkpoint_available():
                self.assertTrue(probing.is_set())
                self.assertFalse(available())
                return True

            donor.checkpoint_available.side_effect = checkpoint_available
            journal = Path(temp)
            try:
                with (CheckpointGuest(journal / "workspace", None, None, None, max_plans=4,
                                      initial_checkpoint_id="warm0") as workspace,
                      patch("tools.hot_fanout.service.socket.socket", return_value=listener),
                      self.assertRaisesRegex(OSError, "stop listener")):
                    serve_from_checkpoint(donor, state=journal / "donor", checkpoint_id="warm0",
                                          max_branches=4, max_batches=4, ports=range(31000, 31100),
                                          checkpoint=workspace, after_listen=after_listen)
                self.assertEqual([_read_frame(client)["status"] for client, _ in pairs],
                                 ["checkpoint_ready", "unbound", "bound", "bound"])
                self.assertFalse(available())
            finally:
                release.set()
                if probing.is_set():
                    self.assertTrue(finished.wait(2))

    def test_bootstrap_observation_is_read_only_and_initial_binding_is_exact(self):
        with tempfile.TemporaryDirectory() as temp:
            state = Path(temp) / "journal"
            binding = {"runtime_id": "vm-c", "generation": 9, "checkpoint_id": "warm0"}
            observe = {"operation": "checkpoint_observe_initial_runtime", "version": 1, "binding": binding}
            bind = dict(observe, operation="checkpoint_bind_initial_runtime")
            with CheckpointGuest(state, None, None, None, max_plans=4, initial_checkpoint_id="warm0") as owner:
                self.assertEqual(owner.dispatch(observe)["status"], "unbound")
                self.assertFalse((state / "runtime").exists())
                with self.assertRaises(ValueError):
                    owner.dispatch(SAMPLES[1]["request"])
                with self.assertRaises(ValueError):
                    owner.dispatch(dict(bind, binding=dict(binding, checkpoint_id="foreign")))
                self.assertEqual(owner.dispatch(bind)["status"], "bound")
            with CheckpointGuest(state, None, None, None, max_plans=4, initial_checkpoint_id="warm0") as owner:
                self.assertEqual(owner.dispatch(observe), owner.dispatch(bind))
                with self.assertRaises(ValueError):
                    owner.dispatch(dict(bind, binding=dict(binding, generation=10)))
            damaged = json.loads((state / "runtime").read_bytes())
            damaged["runtime"][1] += 1
            (state / "runtime").write_text(json.dumps(damaged))
            with self.assertRaises(ValueError):
                CheckpointGuest(state, None, None, None, max_plans=4, initial_checkpoint_id="warm0")

    def test_workspace_registration_uses_original_create_and_starts_only_once(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            slot = {"slot": "original", "kind": "session", "work_cgroup": "/original-worker",
                    "sdk_cgroup": "/original-sdk", "workspace": "/work", "port": 49983,
                    "health": "/health", "worker_unit": "sandproof-checkpoint-worker.service"}
            registry = WorkspaceRegistry(root / "registry", {"scope": "workspace", "max_plans": 4,
                "max_bytes": 8192, "volume_bytes": 4096, "slots": [slot]})
            value = {"runtime": {"runtime_id": "vm-c", "generation": 9}, "scope": "workspace",
                     "slot": "original", "target": SAMPLES[1]["request"]["plan"]["target"],
                     "create": {"deployment": "prod", "owner": "1", "window": 2, "sequence": 3}}
            register = {"operation": REGISTER, "version": 1, "registration": value}
            observe = dict(register, operation=OBSERVE)
            facts = {"worker": {"pid": 41, "start_ticks": 1, "pid_namespace": 2},
                     "sdk": {"pid": 42, "start_ticks": 1, "pid_namespace": 2},
                     "scope": [[1, 11], [1, 12], [1, 13]]}
            with (CheckpointGuest(root / "journal", "vm-c", 9, None, max_plans=4) as owner,
                  patch.object(registry, "_discover", side_effect=[ValueError(), facts]),
                  patch.object(registry, "_entry", side_effect=ValueError()),
                  patch("tools.hot_fanout.workspace_registry.subprocess.run") as activate):
                self.assertEqual(registry.dispatch(owner, observe)["status"], "unknown")
                self.assertFalse((registry.state / "original.registration").exists())
                self.assertEqual(registry.dispatch(owner, register)["status"], "unknown")
                self.assertEqual(registry.dispatch(owner, observe)["status"], "unknown")
                registry.dispatch(owner, register)
                activate.assert_called_once()
                self.assertEqual(registry._record("original")["members"], facts)
                with self.assertRaises(ValueError):
                    registry.dispatch(owner, dict(register, registration=dict(value, create=dict(value["create"], sequence=4))))

    @unittest.skipUnless(Path("/proc/self/ns/pid").exists(), "requires Linux worker identity")
    def test_gate_a_health_challenges_the_original_nested_workload(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp) / "nested"
            root.mkdir()
            (root / "cursor").write_bytes(b"abcdefghijklmnopqrstuvwxyz0123456789")
            with subprocess.Popen([sys.executable, gate_a_worker.__file__, str(root), "0"],
                                  stdin=subprocess.DEVNULL) as child:
                try:
                    with patch.object(gate_a_health, "NESTED", str(root)):
                        p = Process.read(child.pid)
                        self.assertTrue(gate_a_health.observe(p.pid, p.start_ticks, p.pid_namespace))
                        self.assertFalse(gate_a_health.observe(p.pid, p.start_ticks, p.pid_namespace + 1))
                finally:
                    if child.poll() is None:
                        child.terminate()

    @unittest.skipUnless(Path("/proc/self/net/tcp").is_file(), "requires Linux TCP observations")
    def test_sdk_drain_rejects_a_real_live_connection_with_the_original_listener(self):
        program = ("import sys,socket; s=socket.socket(); s.bind(('127.0.0.1',0)); "
                   "s.listen(); print(s.getsockname()[1],flush=True); sys.stdin.read(1)")
        with (tempfile.TemporaryDirectory() as temp, socket.socket() as client,
              subprocess.Popen([sys.executable, "-c", program], stdin=subprocess.PIPE,
                               stdout=subprocess.PIPE) as listener):
            root = Path(temp)
            try:
                port = int(listener.stdout.readline())
                pid = Process.read(listener.pid)
                (root / "cgroup.procs").write_text(f"{pid.pid}\n")
                entry = Registration(Source(pid, pid, root, root, (), root), pid, root, port, root, ())
                with (patch("tools.hot_fanout.workspace_registry._sdk_cgroups_readonly", return_value=True),
                      patch("tools.hot_fanout.workspace_registry._workspace_matches", return_value=True)):
                    self.assertTrue(WorkspaceRegistry._sdk_quiescent(entry))
                    client.connect(("127.0.0.1", port))
                    self.assertFalse(WorkspaceRegistry._sdk_quiescent(entry))
            finally:
                listener.stdin.close()

    def test_failed_capture_holds_the_original_fence(self):
        registry = WorkspaceRegistry.__new__(WorkspaceRegistry)
        registry.fence = Mock()
        registry.release = Mock()
        registry.source_for = Mock(return_value=object())
        plan = Plan.parse(SAMPLES[1]["request"]["plan"])
        with self.assertRaisesRegex(OSError, "unknown"):
            with registry.capture_boundary(plan):
                raise OSError("unknown")
        registry.fence.assert_called_once_with(plan, plan.target)
        registry.release.assert_not_called()

    def test_whole_vm_freeze_observes_exact_empty_roster_and_refuses_residual_scope(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            state, cgroups, data = tuple(root / name for name in ("legacy", "cgroup", "data"))
            for path in (state, cgroups, data):
                path.mkdir()
            backend = SimpleNamespace(cgroups=cgroups, data=data)
            fanout = SimpleNamespace(state=state, backend=backend)
            freeze = {"source_runtime_id": "vm-c", "source_generation": 9, "capture": {"original": "capture"},
                      "source_work_sha256": "a" * 64, "full_work_sha256": "b" * 64,
                      "roster_sha256": "c" * 64, "members": []}
            req = {"operation": "checkpoint_freeze_whole_vm_branches", "version": 1, "freeze": freeze}
            observed = dict(req, operation="checkpoint_observe_whole_vm_branches")
            with CheckpointGuest(root / "journal", "vm-c", 9, None, max_plans=8) as owner:
                checkpoint = SimpleNamespace(owner=owner, has_pending_effects=lambda: False)
                guest = WholeVmGuest(checkpoint, fanout)
                self.assertEqual(guest.dispatch(observed)["fault"]["code"], "original-roster-not-recorded")
                (data / "unattributed").mkdir()
                self.assertEqual(guest.dispatch(req)["fault"]["code"], "legacy-roster-not-attributed")
                self.assertFalse(guest.blocks_fanout())
                (data / "unattributed").rmdir()
                with self.assertRaises(ValueError):
                    guest.dispatch(dict(req, freeze=dict(freeze, members=[{"target": "branch"}])))
                self.assertEqual(guest.dispatch(req), guest.dispatch(observed))
                self.assertTrue(guest.blocks_fanout())
