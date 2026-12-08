"""Original guest restore phases with real pidfds and controlled registrations."""

from contextlib import ExitStack
from dataclasses import asdict, replace
import hashlib
import os
from pathlib import Path
import select
import signal
import socket
import subprocess
import sys
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch

from tools.hot_fanout.checkpoint import CheckpointGuest, Plan, PreparationToolFailed, Target
from tools.hot_fanout.checkpoint_linux import Candidate, Process, _state, _wait
from tools.hot_fanout.checkpoint_restore import LinuxRestoreEffects, RestoreGuest, _identity, _scope, _signal_exact
from tools.hot_fanout.linux import WHOLE_ROOT_SCOPE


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

    def open_owner(self, *, freeze_evidence=False):
        if hasattr(self, "owner"):
            self.owner.close()
        backend = PreparedBackend(self.effects, self.prepared)
        self.owner = self.resources.enter_context(
            CheckpointGuest(self.root / "journal", "runtime", 2, backend, max_plans=8)
        )
        self.restore = RestoreGuest(self.owner, lambda _: None, lambda _: None, freeze_evidence=freeze_evidence)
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

    def test_first_freeze_is_observed_after_reopen_without_another_signal(self):
        operation = "restore_freeze_if_unstarted_or_observe"
        self.assertEqual(self.request(operation)["status"], "source_frozen")
        self.open_owner()
        self.assertEqual(self.request(operation)["status"], "source_frozen")
        self.assertEqual(self.effects.signals, [(self.effects.source, signal.SIGSTOP)])

    def test_unresolved_freeze_intent_cannot_send_another_signal(self):
        self.open_owner(freeze_evidence=True)
        operation = "restore_freeze_if_unstarted_or_observe"
        with (patch.object(self.effects, "source_signal", side_effect=OSError("unknown send")) as send,
              self.assertLogs("tools.hot_fanout.checkpoint_restore", level="WARNING") as observed):
            self.assertEqual(self.request(operation)["status"], "unknown")
            send.assert_called_once()
        self.assertEqual(len(observed.output), 1)
        self.assertTrue(observed.output[0].endswith("stage=worker-confirmation result=unconfirmed"))
        self.assertEqual(self.restore._load(self.plan)["phase"], "freezing")
        self.open_owner()
        diagnostic = {"version": 1, "operation": "checkpoint_observe_restore_freeze_stage",
                      "plan": self.plan.wire()}
        with self.assertNoLogs("tools.hot_fanout.checkpoint_restore", level="WARNING"):
            self.assertEqual(self.request(operation)["status"], "unknown")
        with self.assertRaisesRegex(ValueError, "invalid Restore freeze diagnostic request"):
            self.restore.dispatch(diagnostic)
        self.assertIsNone(self.restore.freeze_observations)
        self.assertEqual(self.effects.signals, [])
        with self.assertRaises(ValueError):
            self.request(operation, process=dict(asdict(self.effects.source), start_ticks=1))
        _signal_exact(self.effects.source, signal.SIGSTOP, lambda: True)
        _wait(lambda: _state(self.source.pid) == "T")
        self.assertEqual(self.request(operation)["status"], "source_frozen")
        self.assertEqual(self.effects.signals, [])

    def test_original_freeze_resumes_after_temporary_sdk_writer_drains(self):
        from tools.hot_fanout.service import _dispatch, _read_frame, _reply, _write_frame
        from tools.hot_fanout.workspace_registry import WorkspaceRegistry

        self.open_owner(freeze_evidence=True)
        writer = self.worker(40)
        gate, state = self.root / "sdk-leaf", self.root / "sdk-fence"
        gate.mkdir()
        state.mkdir()
        member = Process.read(writer.pid)
        entry = SimpleNamespace(gate=gate, source=SimpleNamespace(workspace="/work"),
                                identities=(None, (1, 2)))
        registry = object.__new__(WorkspaceRegistry)
        registry.state = state
        registry._entry = lambda target: {self.source_target: entry}[target]
        registry._sdk_quiescent = lambda original: original is entry and not member.current()
        (gate / "cgroup.events").write_text("populated 1\nfrozen 0\n")
        freeze = {
            "operation": "checkpoint_restore_freeze_if_unstarted_or_observe",
            "version": 1, "plan": self.plan.wire(), "source": asdict(self.source_target),
            "process": asdict(self.effects.source),
        }

        def freeze_gate(path, value):
            self.assertEqual((path, value), (gate / "cgroup.freeze", b"1"))
            self.assertFalse(member.current())
            (gate / "cgroup.events").write_text("populated 1\nfrozen 1\n")

        module = "tools.hot_fanout.workspace_registry"
        resources, credentials = Mock(), Mock()
        product = (resources, None, credentials)
        self.restore.ingress = registry
        self.restore.product = product
        logger = "tools.hot_fanout.checkpoint_restore"
        operation_sha = hashlib.sha256(self.plan.operation_id.encode("ascii")).hexdigest()

        def read_diagnostic(plan):
            # Exercise the same protected length framing and dispatch as 770
            # without a VMM. The observer must not re-enter the freeze effect.
            client, server = socket.socketpair()
            with client, server:
                client.settimeout(1)
                _write_frame(client, {"version": 1, "operation": "checkpoint_observe_restore_freeze_stage",
                                      "plan": plan})
                with patch.object(registry, "fence", side_effect=AssertionError("diagnostic fenced")):
                    _reply(None, server, _read_frame, _write_frame, self.restore)
                return _read_frame(client)

        def expect_stage(stage, status="unknown", *, reject_message=None):
            with self.assertLogs(logger, level="WARNING") as observed:
                if reject_message is not None:
                    with self.assertRaisesRegex(ValueError, reject_message):
                        _dispatch(None, freeze, self.restore)
                else:
                    reply = _dispatch(None, freeze, self.restore)
                    self.assertEqual(reply["status"], status)
                    self.assertEqual("receipt" in reply, status == "source_frozen")
            result = "rejected" if reject_message is not None else (
                "unconfirmed" if status == "unknown" else "confirmed"
            )
            self.assertEqual(observed.output, [
                f"WARNING:{logger}:restore_freeze operation_sha256={operation_sha} "
                f"stage={stage} result={result}",
            ])
            self.assertEqual(read_diagnostic(self.plan.wire()), {
                "version": 1, "diagnostic": {
                    "operation_sha256": operation_sha, "stage": stage, "result": result,
                },
            })

        self.assertEqual(read_diagnostic(self.plan.wire()), {"version": 1, "diagnostic": None})
        with patch(module + "._write_control", side_effect=freeze_gate) as control:
            expect_stage("fence-sdk-drain")
            other = dict(self.plan.wire(), max_material_bytes=2048)
            self.assertEqual(read_diagnostic(other), {"version": 1, "diagnostic": None})
            self.assertEqual(read_diagnostic(dict(self.plan.wire(), generation=1)), {"status": "rejected"})
            with self.assertNoLogs(logger, level="WARNING"):
                self.assertEqual(_dispatch(None, freeze, self.restore)["status"], "unknown")
            self.assertIsNone(registry._read_fence(self.plan, entry))
            self.assertEqual(self.effects.signals, [])
            self.assertEqual(self.advance(self.source), "21:21")
            self.assertTrue(member.current())
            writer.terminate()
            writer.wait(timeout=3)
            self.open_owner(freeze_evidence=True)
            self.restore.ingress = registry
            self.restore.product = product
            observe = dict(freeze, operation="checkpoint_restore_observe")
            self.assertEqual(_dispatch(None, observe, self.restore)["status"], "unknown")
            self.assertIsNone(registry._read_fence(self.plan, entry))
            resources.require_source.side_effect = ValueError("wrong original reservation")
            expect_stage("fence-prerequisite", reject_message="wrong original reservation")
            resources.require_source.side_effect = None
            credentials.lookup.side_effect = ValueError("wrong credential identity")
            with self.assertRaisesRegex(ValueError, "wrong credential identity"):
                _dispatch(None, freeze, self.restore)
            credentials.lookup.side_effect = None
            self.assertEqual(self.restore._load(self.plan)["phase"], "fencing_sdk")
            self.assertIsNone(registry._read_fence(self.plan, entry))
            self.assertEqual(self.effects.signals, [])
            control.assert_not_called()
            private_error = OSError("private path and credential must never enter the diagnostic")
            with patch.object(registry, "_publish_fence", side_effect=private_error):
                expect_stage("fence-sdk-write")
            self.assertIsNone(registry._read_fence(self.plan, entry))
            with patch(module + "._wait", side_effect=private_error):
                expect_stage("fence-sdk-freeze")
            self.assertIsNotNone(registry._read_fence(self.plan, entry))
            self.assertEqual(self.restore._load(self.plan)["phase"], "fencing_sdk")
            self.assertEqual(self.effects.signals, [])
            real_store = self.restore._store

            def fail_worker_intent(plan, row):
                if row["phase"] == "freezing":
                    raise private_error
                real_store(plan, row)

            with patch.object(self.restore, "_store", side_effect=fail_worker_intent):
                expect_stage("worker-intent-write")
            self.assertEqual(self.restore._load(self.plan)["phase"], "fencing_sdk")
            self.assertEqual(self.effects.signals, [])
            expect_stage("worker-confirmation", "source_frozen")
            self.assertEqual(self.effects.signals, [(self.effects.source, signal.SIGSTOP)])
            control.assert_called_once()
            with self.assertNoLogs(logger, level="WARNING"):
                self.assertEqual(_dispatch(None, freeze, self.restore)["status"], "source_frozen")
            control.assert_called_once()
            self.assertEqual(self.effects.signals, [(self.effects.source, signal.SIGSTOP)])

    def test_first_freeze_refuses_a_preexisting_candidate_intent(self):
        self.owner._write(self.owner.state / "restore.json", {"plan": self.plan.wire(), "phase": "imported"})
        self.assertEqual(self.request("restore_freeze_if_unstarted_or_observe")["status"], "unknown")
        self.assertIsNone(self.restore._load(self.plan))
        self.assertEqual(self.advance(self.source), "21:21")
        self.assertEqual(self.effects.signals, [])

    def test_private_b_activation_and_old_writer_exit_are_real_and_replayed(self):
        self.assertEqual(self.request("freeze_source")["status"], "source_frozen")
        child = self.prepare()
        active = self.request("activate_candidate", prepared=self.prepared)
        self.assertEqual(active["status"], "candidate_active")
        self.assertEqual(active["receipt"]["prepared"], self.prepared)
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
        self.assertEqual(set(reply), {"version", "plan", "source", "status", "process", "scope"})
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
        with patch.object(self.owner.backend, "discard", wraps=self.owner.backend.discard) as clean:
            self.assertEqual(self.discard()["status"], "unknown")
            read = {"operation": "checkpoint_restore_observe_discarded", "version": 1,
                    "plan": self.plan.wire()}
            self.assertEqual(self.restore.dispatch(read)["status"], "unknown")
            clean.assert_called_once()
        with self.assertRaises(ValueError):
            self.request("activate_candidate", prepared=self.prepared)
        self.assertEqual(_state(child.pid), "T")
        self.assertEqual(_state(self.source.pid), "T")

    def test_refused_prepare_and_lost_discard_ack_keep_original_worker_and_fd(self):
        first = {"version": 1, "plan": self.plan.wire(), "operation": "checkpoint_prepare"}
        self.assertEqual(self.request("freeze_source")["status"], "source_frozen")
        self.owner._write(self.owner.state / "restore.json", {"plan": self.plan.wire(), "phase": "imported"})
        with (patch.object(self.owner.backend, "available", return_value=False, create=True),
              patch.object(self.owner.backend, "execute", create=True) as execute):
            # Simulate loss after writing the guest result. The next call is Observe.
            self.restore.dispatch(first)
            execute.assert_not_called()
        self.open_owner()
        self.assertEqual(self.restore.dispatch(dict(first, operation="checkpoint_observe"))["status"], "unavailable")
        self.assertEqual(self.request("restore_observe")["status"], "source_frozen")
        with self.assertRaises(ValueError):
            self.request("continue_source")
        observe_discard = dict(first, operation="checkpoint_restore_observe_discarded")
        self.discard()  # Lose the successful discard response.
        with patch.object(self.owner.backend, "discard", side_effect=AssertionError("observer retried discard")):
            self.assertEqual(self.restore.dispatch(observe_discard)["status"], "discarded")
        self.assertEqual(_state(self.source.pid), "T")
        self.request("continue_source")  # Lose the successful response.
        self.assertEqual(self.request("restore_observe")["status"], "source_continuing")
        self.assertEqual(self.restore.dispatch(observe_discard)["status"], "discarded")
        self.assertEqual(self.effects.signals, [(self.effects.source, signal.SIGSTOP),
                                                (self.effects.source, signal.SIGCONT)])
        self.assertEqual(Process.read(self.source.pid), self.effects.source)
        self.assertEqual(self.advance(self.source), "21:21")

    def test_reaped_prepare_tool_failure_is_distinct_from_ambiguous_exit(self):
        from tools.hot_fanout.checkpoint_linux import ToolExitUnknown

        def reply(operation):
            return self.restore.dispatch({"version": 1, "plan": self.plan.wire(), "operation": operation})
        self.assertEqual(self.request("freeze_source")["status"], "source_frozen")
        journal = self.owner.state / "restore.json"
        for failure, status in ((ToolExitUnknown("tool group remains"), "unknown"),
                                (PreparationToolFailed("launcher exited"), "unavailable")):
            self.owner._write(journal, {"plan": self.plan.wire(), "phase": "imported"})
            with (patch.object(self.owner.backend, "available", return_value=True, create=True),
                  patch.object(self.owner.backend, "execute", side_effect=failure, create=True)):
                self.assertEqual(reply("checkpoint_prepare")["status"], status)
            self.assertEqual(reply("checkpoint_observe")["status"], status)
            self.assertEqual(_state(self.source.pid), "T")
        self.assertEqual(self.effects.signals, [(self.effects.source, signal.SIGSTOP)])

    def test_ingress_stays_closed_on_observe_and_reopens_only_on_continue(self):
        class Ingress:
            held_now = False

            def fence(self, *_):
                self.held_now = True

            def fenced(self, *_):
                return self.held_now

            def held(self, *_):
                return self.held_now

            def release_if_held(self, *_):
                self.held_now = False

        self.restore.ingress = ingress = Ingress()
        self.assertEqual(self.request("restore_observe")["status"], "unknown")
        self.assertFalse(ingress.held_now)
        self.assertEqual(self.request("freeze_source")["status"], "source_frozen")
        self.assertTrue(ingress.held_now)
        self.assertEqual(self.discard()["status"], "discarded")
        signals = list(self.effects.signals)
        self.assertEqual(self.request("restore_observe")["status"], "source_frozen")
        self.assertEqual(self.effects.signals, signals)
        self.assertTrue(ingress.held_now)
        self.assertEqual(self.request("continue_source")["status"], "source_continuing")
        self.assertFalse(ingress.held_now)
        self.assertEqual(self.advance(self.source), "21:21")

    def test_checkpoint_and_historical_selectors_share_the_original_listener(self):
        from tools.hot_fanout.checkpoint_fork import HistoricalForkGuest
        from tools.hot_fanout.service import _dispatch

        self.restore.owner = historical = HistoricalForkGuest(self.restore.owner, None)
        request = {"operation": "observe", "batch_id": "legacy"}
        with patch.object(historical, "branch_control", return_value={"status": "historical"}) as select_branch:
            self.assertEqual(_dispatch(None, request, self.restore), {"status": "historical"})
            select_branch.assert_called_once_with(request)
            reply = _dispatch(None, {"operation": "checkpoint_restore_probe_source", "version": 1,
                                    "plan": self.plan.wire(), "source": asdict(self.source_target)}, self.restore)
            self.assertEqual(reply["status"], "source_observed")
            select_branch.assert_called_once_with(request)
        self.assertEqual(self.effects.signals, [])


@unittest.skipUnless(sys.platform == "linux", "guest payload uses Linux memfd")
class ReusableCandidateScope(unittest.TestCase):
    def test_original_prepared_worker_survives_protected_leaf_creation_and_migration(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            scope, merged = root / "candidate", root / "merged"
            merged.mkdir()

            def group(path, members=""):
                path.mkdir()
                (path / "cgroup.type").write_text("domain\n")
                (path / "cgroup.events").write_text("populated 1\n")
                (path / "cgroup.procs").write_text(members)

            group(scope, "70\n71\n")
            keeper, worker = Process(70, 90, 1), Process(71, 91, 1)
            candidate = Candidate(keeper, scope, merged, "/")
            plan = Plan("prepare", "candidate", "runtime", 1, "saved",
                        Target("session", "branch", "candidate", 1),
                        WHOLE_ROOT_SCOPE, 65536, "candidate", "a" * 64)
            receipt = {"scope": _identity(scope), "workspace": "/",
                       "keeper": asdict(keeper), "process": asdict(worker)}
            effects = LinuxRestoreEffects(None, lambda _: candidate)
            implementation = "tools.hot_fanout.checkpoint_restore."
            with (patch(implementation + "_state", return_value="T"),
                  patch(implementation + "_whole_root_matches", return_value=True),
                  patch(implementation + "_single_worker", return_value=True)):
                self.assertEqual(effects.candidate_state(plan, receipt), "T")
                group(scope / "worker")
                group(scope / "sdk")
                self.assertIsNone(effects.candidate_state(plan, receipt))
                (scope / "cgroup.procs").write_text("70\n")
                (scope / "worker/cgroup.procs").write_text("72\n")
                (scope / "sdk/cgroup.procs").write_text("71\n")
                self.assertIsNone(effects.candidate_state(plan, receipt))
                (scope / "sdk/cgroup.procs").write_text("")
                (scope / "worker/cgroup.procs").write_text("71\n")
                self.assertEqual(effects.candidate_state(plan, receipt), "T")
                with self.assertRaisesRegex(ValueError, "protected leaf"):
                    effects.candidate_state(replace(plan, target=Target("session", "session", "session", 1)), receipt)
                with self.assertRaisesRegex(ValueError, "protected leaf"):
                    _scope(scope, merged)
                group(scope / "extra")
                with self.assertRaisesRegex(ValueError, "unexpected protected candidate"):
                    effects.candidate_state(plan, receipt)
                for leaf in ("extra", "sdk"):
                    for file in (scope / leaf).iterdir():
                        file.unlink()
                    (scope / leaf).rmdir()
                with self.assertRaisesRegex(ValueError, "leaves are incomplete"):
                    effects.candidate_state(plan, receipt)


class CompositionPayload(unittest.TestCase):
    def test_archive_keeps_product_entry_and_both_checkpoint_handlers(self):
        from zipfile import ZipFile
        from tools.build_workspace_checkpoint_guest import _payload

        with tempfile.TemporaryDirectory() as work:
            first = Path(work) / "first"
            second = Path(work) / "second"
            _payload(first, entrypoint=b"# protected entry\n")
            _payload(second, entrypoint=b"# protected entry\n")
            self.assertEqual(first.read_bytes(), second.read_bytes())
            with ZipFile(first) as archive:
                self.assertEqual(archive.read("__main__.py"), b"# protected entry\n")
                for module in ("checkpoint_restore", "checkpoint_fork", "workspace_registry",
                               "workspace_startup", "whole_vm", "service"):
                    self.assertIn(f"tools/hot_fanout/{module}.py", archive.namelist())

    def test_envd_memfd_uses_the_configured_product_digest(self):
        from tools.hot_fanout.linux import pin_envd

        image = b"isolated executable fixture"
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / "envd"
            path.write_bytes(image)
            fd = pin_envd(path, hashlib.sha256(image).hexdigest())
            try:
                self.assertEqual(os.pread(fd, len(image), 0), image)
                with self.assertRaises(OSError):
                    os.write(fd, b"wrong")
            finally:
                os.close(fd)
            with self.assertRaisesRegex(ValueError, "pinned build"):
                pin_envd(path)
