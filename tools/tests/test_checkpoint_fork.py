"""Original branch route registration and whole-batch cleanup on port 770."""

import copy
import errno
import hashlib
import os
import socket
import subprocess
import sys
import threading
import tempfile
import unittest
from dataclasses import asdict
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

from tools.hot_fanout.checkpoint import CheckpointGuest, Plan
from tools.hot_fanout.checkpoint_fork import BranchListeners, HistoricalForkGuest, _binary_digest, _owns_port, _pump
from tools.hot_fanout.checkpoint_linux import Process
from tools.hot_fanout.service import _dispatch
from tools.hot_fanout.whole_vm import WholeVmGuest
from tools.tests.test_checkpoint_guest import Effects, SAMPLES


class HistoricalForkTests(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.effects = Effects()
        self.owner = CheckpointGuest(Path(root.name) / "state", "vm-c", 9, self.effects, max_plans=8)
        self.addCleanup(self.owner.close)
        self.listeners = Mock()
        self.listeners.launch.return_value = {"envd": {"pid": 7, "start_ticks": 8, "pid_namespace": 9}}
        self.listeners.ready.return_value = True
        self.listeners.exited.return_value = False
        self.listeners.clean.return_value = True
        self.fork = HistoricalForkGuest(self.owner, self.listeners)

    def original(self, ordinal, batch="history"):
        branch = f"branch-{batch}-{ordinal}"
        raw = copy.deepcopy(SAMPLES[2]["request"]["plan"])
        raw["operation_id"] = raw["candidate_id"] = branch
        raw["target"].update({"kind": "branch", "target_id": branch, "generation": 1})
        plan = Plan.parse(raw)
        self.owner._write(self.owner.state / f"{branch}.json", {"phase": "started", "plan": raw})
        self.effects.effects[branch] = SAMPLES[2]["reply"]["receipt"]
        prepared = self.owner.dispatch({"version": 1, "operation": "checkpoint_observe", "plan": raw})
        original = {"batch_id": batch, "ordinal": ordinal, "count": 2,
                    "port": 31000 + ordinal, "plan": plan.wire(),
                    "prepared": _binary_digest(prepared)}
        return {"version": 1, "operation": "checkpoint_fork_route",
                "original": original, "access_token": "credential-" + branch}

    def test_only_all_ready_routes_observed_and_replay_never_launches_twice(self):
        first, second = self.original(0), self.original(1)
        for message in [first, second]:
            self.assertEqual(_dispatch(None, message, self.fork)["status"], "routed")
            replay = dict(message)
            replay.pop("access_token")
            self.assertEqual(_dispatch(None, replay, self.fork)["status"], "routed")
        self.assertEqual(self.listeners.launch.call_count, 2)
        self.assertEqual(_dispatch(None, {"operation": "observe", "batch_id": "history"},
                                   self.fork)["status"], "ready")
        released = _dispatch(None, {"operation": "release", "batch_id": "history",
                                    "branch_id": "branch-history-0"}, self.fork)
        self.assertEqual(released["released"], ["branch-history-0"])
        self.assertEqual(released["branches"], [{"branch_id": "branch-history-1", "port": 31001}])

    def test_exited_registered_listener_settles_original_activation(self):
        first = self.original(0)
        self.assertEqual(self.fork.dispatch(first)["status"], "routed")
        self.listeners.ready.return_value = False
        self.assertEqual(self.fork.dispatch(first)["status"], "unknown")
        self.listeners.exited.side_effect = PermissionError("unreadable proc")
        self.assertEqual(self.fork.dispatch(first)["status"], "unknown")
        self.listeners.exited.side_effect = None
        self.listeners.exited.return_value = True
        observe = {key: value for key, value in first.items() if key != "access_token"}
        observed = self.fork.dispatch(observe)
        self.assertEqual(observed["status"], "failed")
        self.listeners.ready.return_value = True
        self.assertEqual(self.fork.dispatch(observe)["status"], "routed")
        self.listeners.ready.return_value = False
        reply = self.fork.dispatch(first)
        self.assertEqual(reply["original"], first["original"])
        self.assertEqual(reply["status"], "failed")
        self.fork = HistoricalForkGuest(self.owner, self.listeners)
        self.listeners.ready.return_value = True
        self.assertEqual(self.fork.dispatch(first), reply)
        self.listeners.launch.assert_called_once()
        self.assertEqual(self.fork.dispatch({
            "operation": "checkpoint_discard", "version": 1, "plan": first["original"]["plan"],
        })["status"], "discarded")

    def test_prepare_refusal_replays_from_original_journal_and_discards(self):
        first, second = self.original(0), self.original(1)
        plan = Plan.parse(second["original"]["plan"])
        path = self.owner.state / (plan.operation_id + ".json")
        self.owner._write(path, {"plan": plan.wire(), "phase": "imported"})
        self.effects.ready = False
        command = {"operation": "checkpoint_prepare", "version": 1, "plan": plan.wire()}
        refused = self.fork.dispatch(command)
        self.assertEqual(refused["status"], "unavailable")
        self.owner.close()
        self.owner = CheckpointGuest(self.owner.state, "vm-c", 9, self.effects, max_plans=8)
        self.addCleanup(self.owner.close)
        self.fork = HistoricalForkGuest(self.owner, self.listeners)
        self.effects.ready = True
        self.assertEqual(self.fork.dispatch({**command, "operation": "checkpoint_observe"}), refused)
        self.assertEqual(self.fork.dispatch(command), refused)
        self.assertEqual(self.effects.executions, [])
        for original in (first["original"], second["original"]):
            reply = self.fork.dispatch({"operation": "checkpoint_discard", "version": 1,
                                        "plan": original["plan"]})
            self.assertEqual(reply["status"], "discarded")

    def test_cold_import_probe_in_progress_keeps_original_plan_retryable(self):
        plan = Plan.parse(self.original(0)["original"]["plan"])
        path = self.owner.state / (plan.operation_id + ".json")
        path.unlink()
        wait = Mock(side_effect=[False, True])
        self.fork = HistoricalForkGuest(self.owner, self.listeners, wait_for_tools=wait)
        self.effects.ready = False
        self.effects.import_materials = Mock()
        with self.assertRaises(TimeoutError):
            self.fork.import_materials(plan, None, None, None, ())
        self.assertFalse(path.exists())
        self.effects.ready = True
        self.fork.import_materials(plan, None, None, None, ())
        self.assertEqual(self.owner._row(path, plan)["phase"], "imported")
        self.effects.import_materials.assert_called_once()

    @unittest.skipUnless(Path("/proc/self/ns/pid").exists(), "requires Linux PID identities")
    def test_confirmed_exit_checks_both_original_listener_processes(self):
        with subprocess.Popen([sys.executable, "-c", "input()"], stdin=subprocess.PIPE) as relay:
            binding = {"envd": asdict(Process.read(os.getpid())),
                       "relay": asdict(Process.read(relay.pid))}
            self.assertFalse(BranchListeners.exited(binding))
            relay.communicate(input=b"stop\n", timeout=3)
            self.assertTrue(BranchListeners.exited(binding))

    def test_wrong_prepared_and_second_launch_failure_are_fenced_for_cleanup(self):
        first, second = self.original(0), self.original(1)
        wrong = copy.deepcopy(first)
        wrong["original"]["prepared"] = [0] * 32
        self.assertEqual(self.fork.dispatch(wrong)["status"], "unknown")
        self.listeners.launch.assert_not_called()
        self.assertEqual(self.fork.dispatch(first)["status"], "routed")
        self.listeners.launch.side_effect = OSError("second listener refused")
        self.assertEqual(self.fork.dispatch(second)["status"], "failed")
        self.assertEqual(self.fork.dispatch(second)["status"], "failed")
        self.assertEqual(self.listeners.launch.call_count, 2)
        self.assertEqual(self.fork.branch_control({"operation": "observe", "batch_id": "history"}),
                         {"status": "pending", "batch_id": "history"})
        for message in [first, second]:
            self.assertEqual(self.fork.dispatch({
                "operation": "checkpoint_discard", "version": 1,
                "plan": message["original"]["plan"],
            })["status"], "discarded")
        self.assertEqual(self.effects.discards, ["branch-history-0", "branch-history-1"])

    def frozen_pair(self):
        original = [self.original(index) for index in range(2)]
        for request in original:
            self.assertEqual(self.fork.dispatch(request)["status"], "routed")
        roster = []
        for request in original:
            work = request["original"]
            plan = work["plan"]
            roster.append({
                "selector": {"batch": {"parent": plan["target"]["session_id"], "incarnation": 1,
                                       "checkpoint": plan["checkpoint_id"], "batch": work["batch_id"]},
                             "operation": {"deployment": "scope", "owner": "1", "window": 1, "sequence": 2},
                             "branch": plan["candidate_id"]},
                "target": {"sandbox": plan["candidate_id"], "port": work["port"]},
            })
        root = self.owner.state.parent
        journal, data, cgroups = (root / name for name in ("legacy", "legacy-data", "legacy-cgroups"))
        for path in (journal, data, cgroups):
            path.mkdir()
        fanout = SimpleNamespace(state=journal, backend=SimpleNamespace(data=data, cgroups=cgroups))
        self.owner.has_pending_effects = lambda: False
        guest = WholeVmGuest(self.fork, fanout)
        self.listeners.evidence.side_effect = lambda plan, _row, **_: {
            "kind": "retained", "listener_port": next(m["target"]["port"] for m in roster
                                                      if m["target"]["sandbox"] == plan.candidate_id)}
        freeze = {"source_runtime_id": "vm-c", "source_generation": 9, "capture": {"original": "capture"},
                  "source_work_sha256": "a" * 64, "full_work_sha256": "b" * 64,
                  "roster_sha256": "c" * 64, "members": roster}
        expose = {"version": 1, "operation": "checkpoint_freeze_whole_vm_branches", "freeze": freeze}
        binding = {"operation_id": "restore-original", "work_sha256": "d" * 64, "manifest_sha256": "e" * 64,
                   "previous": {"runtime_id": "vm-c", "generation": 9},
                   "runtime": {"runtime_id": "vm-d", "generation": 10}}
        return guest, expose, binding

    def test_frozen_roster_installs_one_retained_and_one_revoked_with_read_only_replay(self):
        self.effects.discard = Mock(return_value=True)
        self.listeners.launch.return_value["members"] = []
        self.listeners.discarded.return_value = True
        guest, freeze, binding = self.frozen_pair()
        self.assertEqual(guest.dispatch(freeze)["status"], "frozen")
        self.assertTrue(guest.blocks_fanout())
        self.assertEqual(guest.dispatch({"version": 1, "operation": "checkpoint_bind_runtime",
                                         "binding": binding})["status"], "bound")
        self.listeners.replace.return_value = {"envd": {"pid": 77}, "members": []}
        wire = "checkpoint_restore_whole_vm_branch"
        observe = "checkpoint_observe_restored_whole_vm_branch"
        roster = freeze["freeze"]["members"]
        retained = {"binding": binding, "roster_sha256": "c" * 64, "decision_sha256": "f" * 64,
                    "member": roster[0], "credential_sha256": hashlib.sha256(b"9" * 64).hexdigest()}
        self.assertEqual(guest.dispatch({"version": 1, "operation": observe, "restore": retained})["status"],
                         "unknown")
        reply = guest.dispatch({"version": 1, "operation": wire, "restore": retained, "token": "9" * 64})
        self.assertEqual(reply["status"], "installed")
        self.assertNotIn("9" * 64, repr(reply))
        self.assertTrue(guest.blocks_fanout())
        self.assertEqual(guest.dispatch({"version": 1, "operation": observe, "restore": retained}), reply)
        self.listeners.replace.assert_called_once()
        revoked = dict(retained, member=roster[1], credential_sha256=None)
        with patch("tools.hot_fanout.whole_vm._port_rows", return_value=[]):
            receipt = guest.dispatch({"version": 1, "operation": wire, "restore": revoked})
            self.assertEqual(receipt["proof"]["kind"], "discard")
            self.assertFalse(guest.blocks_fanout())
            self.assertEqual(guest.dispatch({"version": 1, "operation": observe, "restore": revoked}), receipt)
            changed = dict(revoked, decision_sha256="a" * 64)
            self.assertEqual(guest.dispatch({"version": 1, "operation": wire, "restore": changed})["status"],
                             "unknown")
        self.effects.discard.assert_called_once()

    def test_failed_credential_replacement_returns_original_errno_without_retrying(self):
        self.effects.discard = Mock(return_value=True)
        guest, freeze, binding = self.frozen_pair()
        self.assertEqual(guest.dispatch(freeze)["status"], "frozen")
        self.assertEqual(guest.dispatch({"version": 1, "operation": "checkpoint_bind_runtime",
                                         "binding": binding})["status"], "bound")
        self.listeners.replace.side_effect = OSError(errno.EADDRINUSE, "original listener unavailable")
        work = {"binding": binding, "roster_sha256": "c" * 64, "decision_sha256": "f" * 64,
                "member": freeze["freeze"]["members"][0],
                "credential_sha256": hashlib.sha256(b"9" * 64).hexdigest()}
        install = {"version": 1, "operation": "checkpoint_restore_whole_vm_branch",
                   "restore": work, "token": "9" * 64}
        fault = guest.dispatch(install)
        self.assertEqual(fault["fault"]["errno"], errno.EADDRINUSE)
        self.assertEqual(guest.dispatch(install), fault)
        self.assertEqual(guest.dispatch({"version": 1, "operation": "checkpoint_observe_restored_whole_vm_branch",
                                         "restore": work}), fault)
        self.assertTrue(guest.blocks_fanout())
        self.listeners.replace.assert_called_once()

    def test_frozen_roster_excludes_a_branch_closed_before_snapshot(self):
        guest, freeze, _ = self.frozen_pair()
        members = freeze["freeze"]["members"]
        original = {"operation": "release", "batch_id": "history", "branch_id": members[0]["target"]["sandbox"]}
        closed = _dispatch(None, original, self.fork)
        self.assertEqual(closed["released"], [original["branch_id"]])
        self.assertEqual(guest.dispatch(freeze)["fault"]["code"], "physical-roster-differs")
        current = dict(freeze, freeze=dict(freeze["freeze"], members=members[1:]))
        self.assertEqual(guest.dispatch(current)["status"], "frozen")
        self.assertEqual(self.listeners.freeze.call_count, 1)


class HistoricalRelayTests(unittest.TestCase):
    @unittest.skipUnless(Path("/proc/self/net/tcp").exists(), "requires Linux TCP observations")
    def test_listener_requires_the_exact_live_socket_owner(self):
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen()
            port = listener.getsockname()[1]
            owner = Process.read(os.getpid())
            stale = Process(owner.pid, owner.start_ticks + 1, owner.pid_namespace)
            self.assertTrue(_owns_port(owner, port))
            self.assertFalse(_owns_port(stale, port))
        self.assertFalse(_owns_port(owner, port))

    def test_sdk_relay_preserves_both_streams_and_write_half_close(self):
        sender, left = socket.socketpair()
        right, receiver = socket.socketpair()

        def copy_bytes(endpoint, sent, received):
            endpoint.sendall(sent)
            endpoint.shutdown(socket.SHUT_WR)
            read = bytearray()
            while block := endpoint.recv(8192):
                read.extend(block)
            received.append(bytes(read))

        with sender, left, right, receiver:
            for endpoint in (sender, receiver):
                endpoint.settimeout(2)
            first, second = b"a" * 200000, b"b" * 200000
            first_received, second_received, errors = [], [], []

            def run(callback, *args):
                try:
                    callback(*args)
                except BaseException as error:
                    errors.append(error)

            threads = [threading.Thread(target=run, args=args, daemon=True) for args in [
                (_pump, left, right), (copy_bytes, sender, first, first_received),
                (copy_bytes, receiver, second, second_received),
            ]]
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join(timeout=3)
            self.assertTrue(all(not thread.is_alive() for thread in threads))
            self.assertEqual(errors, [])
            self.assertEqual(first_received, [second])
            self.assertEqual(second_received, [first])
