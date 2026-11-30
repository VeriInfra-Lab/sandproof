"""Original branch route registration and whole-batch cleanup on port 770."""

import copy
import socket
import threading
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock

from tools.hot_fanout.checkpoint import CheckpointGuest, Plan
from tools.hot_fanout.checkpoint_fork import HistoricalForkGuest, _binary_digest, _pump
from tools.hot_fanout.service import _dispatch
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

    def test_exited_registered_listener_settles_original_activation(self):
        first = self.original(0)
        self.assertEqual(self.fork.dispatch(first)["status"], "routed")
        self.listeners.ready.return_value = False
        self.assertEqual(self.fork.dispatch(first)["status"], "unknown")
        self.listeners.exited.side_effect = PermissionError("unreadable proc")
        self.assertEqual(self.fork.dispatch(first)["status"], "unknown")
        self.listeners.exited.side_effect = None
        self.listeners.exited.return_value = True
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


class HistoricalRelayTests(unittest.TestCase):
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
