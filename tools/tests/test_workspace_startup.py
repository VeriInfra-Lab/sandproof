from pathlib import Path
import socket
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

from tools.hot_fanout.checkpoint import CheckpointGuest, Plan
from tools.hot_fanout.checkpoint_linux import Process, Source
from tools.hot_fanout.whole_vm import WholeVmGuest
from tools.hot_fanout.workspace_registry import Registration, WorkspaceRegistry, boot_runtime
from tools.tests.test_checkpoint_guest import SAMPLES


class WorkspaceStartupTests(unittest.TestCase):
    def test_boot_runtime_requires_the_exact_protected_pair(self):
        self.assertIsNone(boot_runtime("ro root=/dev/vda runtime_id=vm-c"))
        valid = "sandproof.checkpoint_runtime=vm-c sandproof.checkpoint_generation=9"
        self.assertEqual(boot_runtime("ro " + valid), ("vm-c", 9))
        for bad in (valid + " sandproof.checkpoint_generation=10",
                    valid.split()[0], valid.replace("=9", "=0")):
            with self.subTest(cmdline=bad), self.assertRaises(ValueError):
                boot_runtime(bad)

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
                with self.assertRaises(ValueError):
                    guest.dispatch(observed)
                (data / "unattributed").mkdir()
                with self.assertRaises(ValueError):
                    guest.dispatch(req)
                self.assertFalse(guest.blocks_fanout())
                (data / "unattributed").rmdir()
                with self.assertRaises(ValueError):
                    guest.dispatch(dict(req, freeze=dict(freeze, members=[{"target": "branch"}])))
                self.assertEqual(guest.dispatch(req), guest.dispatch(observed))
                self.assertTrue(guest.blocks_fanout())
