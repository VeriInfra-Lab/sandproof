"""Original guest restore phases with real pidfds and controlled registrations."""

from contextlib import ExitStack
from dataclasses import asdict
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
from types import SimpleNamespace

from tools.hot_fanout.checkpoint import CheckpointGuest, Plan, Target
from tools.hot_fanout.checkpoint_linux import Process, _state, _wait
from tools.hot_fanout.checkpoint_restore import LinuxRestoreEffects, RestoreGuest, _signal_exact


_WORKER = """
import sys
with open(sys.argv[1], 'rb') as data:
    value = int(sys.argv[2])
    data.seek(value)
    print('ready', flush=True)
    for command in sys.stdin:
        value += 1
        data.read(1)
        print(f'{value}:{data.tell()}', flush=True)
"""


class KernelWitnesses(LinuxRestoreEffects):
    """Substitute protected discovery, while effects and observations use Linux."""

    def __init__(self, source, candidate, directory):
        self.source = source
        self.source_lookup = lambda _: SimpleNamespace(worker=source)
        self.candidate = candidate
        info = directory.stat()
        self.identity = {
            "cgroup": {"device": info.st_dev, "inode": info.st_ino},
            "workspace": {"device": info.st_dev, "inode": info.st_ino},
        }
        self.signals = []

    def source_binding(self, target, worker):
        if worker != self.source:
            raise ValueError("wrong original worker")
        return None, self.identity

    def source_state(self, target, worker, identity):
        self.source_binding(target, worker)
        if identity != self.identity:
            return None
        return _state(worker.pid) if worker.current() else "exited"

    def candidate_state(self, plan, receipt):
        if self.candidate is None or receipt["process"] != asdict(self.candidate):
            return None
        return _state(self.candidate.pid) if self.candidate.current() else None

    def source_signal(self, target, worker, identity, event, allowed):
        super().source_signal(target, worker, identity, event, allowed)
        self.signals.append((worker, event))

    def candidate_signal(self, plan, receipt):
        super().candidate_signal(plan, receipt)
        self.signals.append((self.candidate, signal.SIGCONT))


class PreparedBackend:
    def __init__(self, effects, prepared):
        self.effects = effects
        self.prepared = prepared

    def observe(self, plan):
        if self.prepared and self.effects.candidate_state(plan, self.prepared) == "T":
            return self.prepared
        return None

    def discard(self, plan):
        return self.effects.candidate is None


class CheckpointRestoreTest(unittest.TestCase):
    def setUp(self):
        if sys.platform != "linux" or not hasattr(os, "pidfd_open"):
            self.skipTest("requires the Linux pidfd API")
        self.resources = ExitStack()
        self.addCleanup(self.resources.close)
        self.root = Path(self.resources.enter_context(tempfile.TemporaryDirectory()))
        self.source = self.worker(20)
        self.source_target = Target("session", "session", "session", 4)
        self.plan = Plan("prepare", "restore", "runtime", 2, "save-b",
                         Target("session", "session", "session", 5),
                         "workspace", 1024, "candidate", "a" * 64)
        self.effects = KernelWitnesses(Process.read(self.source.pid), None, self.root)
        self.prepared = None
        self.open_owner()

    def worker(self, value):
        marker = self.root / f"worker-{value}"
        marker.write_bytes(b"x" * 80)
        worker = subprocess.Popen(
            [sys.executable, "-I", "-c", _WORKER, str(marker), str(value)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
        )

        def stop():
            if worker.poll() is None:
                worker.kill()
            worker.communicate(timeout=3)

        self.resources.callback(stop)
        self.assertEqual(self.read(worker), "ready")
        return worker

    @staticmethod
    def read(worker):
        ready = select.poll()
        ready.register(worker.stdout, select.POLLIN)
        if not ready.poll(3000):
            raise TimeoutError("worker response unavailable")
        return worker.stdout.readline().strip()

    def advance(self, worker):
        worker.stdin.write("advance\n")
        worker.stdin.flush()
        return self.read(worker)

    def open_owner(self):
        if hasattr(self, "owner"):
            self.owner.close()
        backend = PreparedBackend(self.effects, self.prepared)
        self.owner = self.resources.enter_context(
            CheckpointGuest(self.root / "journal", "runtime", 2, backend, max_plans=8)
        )
        self.restore = RestoreGuest(self.owner, lambda _: None, lambda _: None)
        self.restore.effects = self.effects

    def request(self, operation, **extra):
        return self.restore.dispatch({
            "operation": "checkpoint_" + operation, "version": 1, "plan": self.plan.wire(),
            "source": asdict(self.source_target), "process": asdict(self.effects.source), **extra,
        })

    def discard(self):
        return self.restore.dispatch({"operation": "checkpoint_discard", "version": 1,
                                      "plan": self.plan.wire()})

    def prepare(self):
        child = self.worker(12)
        self.effects.candidate = Process.read(child.pid)
        _signal_exact(self.effects.candidate, signal.SIGSTOP, lambda: True)
        _wait(lambda: _state(child.pid) == "T")
        # The original candidate backend normally records this after real CRIU
        # restoration. Only preparation and protected discovery are controlled.
        self.prepared = {"process": asdict(self.effects.candidate)}
        self.owner.backend.prepared = self.prepared
        self.owner._write(self.owner.state / "restore.json", {"plan": self.plan.wire(), "phase": "started"})
        return child

    def test_lost_freeze_receipt_reopens_original_c_and_preserves_fd_offset(self):
        real_store = self.restore._store

        def fail_terminal(plan, row):
            if row["phase"] == "source_frozen":
                raise OSError("lost final freeze receipt")
            real_store(plan, row)

        with patch.object(self.restore, "_store", side_effect=fail_terminal):
            self.assertEqual(self.request("freeze_source")["status"], "unknown")
        self.assertEqual(_state(self.source.pid), "T")
        self.open_owner()
        self.assertEqual(self.request("restore_observe")["status"], "source_frozen")
        with self.assertRaises(ValueError):
            self.request("continue_source")
        self.assertEqual(self.discard()["status"], "discarded")
        self.assertEqual(self.request("continue_source")["status"], "source_continuing")
        self.assertEqual(self.advance(self.source), "21:21")
        self.assertTrue(self.effects.source.current())
        self.assertEqual([event for _, event in self.effects.signals], [signal.SIGSTOP, signal.SIGCONT])

    def test_private_b_activation_and_old_writer_exit_are_real_and_replayed(self):
        self.assertEqual(self.request("freeze_source")["status"], "source_frozen")
        child = self.prepare()
        self.assertEqual(self.request("activate_candidate", prepared=self.prepared)["status"], "candidate_active")
        self.open_owner()
        self.assertEqual(self.request("restore_observe")["status"], "candidate_active")
        with self.assertRaises(ValueError):
            self.discard()
        with self.assertRaises(ValueError):
            self.request("continue_source")
        self.assertEqual(_state(self.source.pid), "T")
        self.assertEqual(self.advance(child), "13:13")
        self.assertEqual(self.request("retire_source")["status"], "source_exited")
        self.assertEqual(self.source.wait(timeout=3), -signal.SIGKILL)
        self.open_owner()
        self.assertEqual(self.request("restore_observe")["status"], "source_exited")
        self.assertEqual(self.request("retire_source")["status"], "source_exited")
        self.assertEqual(self.advance(child), "14:14")
        self.assertEqual([event for _, event in self.effects.signals],
                         [signal.SIGSTOP, signal.SIGCONT, signal.SIGKILL])

    def test_source_probe_uses_registered_process_and_rejects_changed_runtime(self):
        request = {
            "operation": "checkpoint_restore_probe_source", "version": 1,
            "plan": self.plan.wire(), "source": asdict(self.source_target),
        }
        reply = self.restore.dispatch(request)
        self.assertEqual(reply["status"], "source_observed")
        self.assertEqual(reply["process"], asdict(Process.read(self.source.pid)))
        self.assertEqual(self.effects.signals, [])
        request["plan"]["generation"] += 1
        with self.assertRaises(ValueError):
            self.restore.dispatch(request)

    def test_observe_does_not_dispatch_and_stale_process_is_not_signaled(self):
        self.assertEqual(self.request("restore_observe")["status"], "unknown")
        stale = Process(self.source.pid, self.effects.source.start_ticks + 1,
                        self.effects.source.pid_namespace)
        with self.assertRaises(ProcessLookupError):
            _signal_exact(stale, signal.SIGSTOP, lambda: True)
        self.assertEqual(self.advance(self.source), "21:21")
        self.assertEqual(self.effects.signals, [])

    def test_discard_fences_activation_even_while_discard_is_unknown(self):
        self.assertEqual(self.request("freeze_source")["status"], "source_frozen")
        child = self.prepare()
        self.assertEqual(self.discard()["status"], "unknown")
        with self.assertRaises(ValueError):
            self.request("activate_candidate", prepared=self.prepared)
        self.assertEqual(_state(child.pid), "T")
        self.assertEqual(_state(self.source.pid), "T")
