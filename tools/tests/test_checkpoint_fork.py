"""Original branch route registration and whole-batch cleanup on port 770."""

import base64
import copy
import errno
import hashlib
from copy import deepcopy
import os
import socket
import stat
import subprocess
import sys
import threading
import tempfile
import unittest
from contextlib import nullcontext
from dataclasses import asdict, replace
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import MagicMock, Mock, call, patch

from tools.hot_fanout import checkpoint_fork as fork_guest, linux as guest_linux, whole_root
from tools.hot_fanout.checkpoint import CheckpointGuest, Plan, PrepareFailure, Target
from tools.hot_fanout.checkpoint_fork import (
    OBSERVE_PREPARE_FAILURE, OBSERVE_RESTORE_DETAIL, OBSERVE_RESTORE_RAW, BranchListeners,
    HistoricalForkGuest, _binary_digest, _owns_port, _pump,
)
from tools.hot_fanout.checkpoint_linux import LinuxCheckpoint, Process, _criu, _run_tool
from tools.hot_fanout.checkpoint_restore import RestoreGuest
from tools.hot_fanout.checkpoint_restore_resources import digest
from tools.hot_fanout.checkpoint_restore_detail import RestoreDetail, wrap
from tools.hot_fanout import prepared as prepared_guest
from tools.hot_fanout.service import _dispatch
from tools.hot_fanout.checkpoint_restore_routes import RestoreRoutes
from tools.hot_fanout.whole_vm import WholeVmGuest, _installed_digest, _member, _successor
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

    def test_combined_guest_entry_registers_fork_before_branch_save(self):
        target = Target.parse(SAMPLES[1]["request"]["plan"]["target"])
        registered = {target: None}
        registry = Mock()

        def source_for(key):
            if key not in registered:
                raise ValueError("workspace target has no protected registration")
            return registered[key]

        def register(plan, candidate, receipt, binding, port, *, historical):
            self.assertTrue(historical)
            self.assertEqual(port, 31000)
            self.assertNotIn(plan.target, registered)
            registered[plan.target] = binding["envd"]

        registry.source_for.side_effect = source_for
        registry.prepare_selected.side_effect = register
        self.effects.candidate_lookup = Mock(return_value=object())
        self.effects.execute = Mock(side_effect=lambda plan: self.effects.effects.update(
            {plan.operation_id: SAMPLES[1]["reply"]["receipt"]}))
        restore = RestoreGuest(self.owner, source_for, self.effects.candidate_lookup, ingress=registry)
        restore.product = (object(), object(), object())
        first = self.original(0)
        self.owner.scope = whole_root.SCOPE
        first["original"]["plan"]["scope"] = whole_root.SCOPE
        branch = Plan.parse(first["original"]["plan"])
        self.owner._write(self.owner.state / f"{branch.operation_id}.json",
                          {"phase": "started", "plan": branch.wire()})
        observed = self.owner.dispatch({"version": 1, "operation": "checkpoint_observe", "plan": branch.wire()})
        first["original"]["prepared"] = _binary_digest(observed)
        capture = Plan.parse(dict(SAMPLES[1]["request"]["plan"], scope=whole_root.SCOPE))

        def save(guest, plan):
            return guest.dispatch({"version": 1, "operation": "checkpoint_capture", "plan": plan.wire()})

        def run(*_, checkpoint, whole_vm, **_unused):
            self.assertTrue(whole_vm)
            checkpoint = WholeVmGuest(checkpoint, None)
            self.assertEqual(save(checkpoint, capture)["status"], "captured")
            selected = replace(capture, operation_id="save-branch", checkpoint_id="new-checkpoint",
                               target=branch.target)
            with self.assertRaisesRegex(ValueError, "no protected registration"):
                save(checkpoint, selected)
            self.assertFalse((self.owner.state / "save-branch.json").exists())
            self.assertEqual(checkpoint.dispatch(first)["status"], "routed")
            self.assertEqual(checkpoint.dispatch(first)["status"], "routed")
            self.assertEqual(save(checkpoint, selected)["status"], "captured")
            registry.prepare_selected.assert_called_once()
            self.listeners.launch.assert_called_once()
            wrong = replace(selected, operation_id="wrong-generation", checkpoint_id="wrong",
                            target=replace(branch.target, generation=2))
            with self.assertRaisesRegex(ValueError, "no protected registration"):
                save(checkpoint, wrong)
            self.effects.execute.assert_has_calls([call(capture), call(selected)])
            self.assertEqual(self.effects.execute.call_count, 2)

        root = self.owner.state.parent
        with (patch.object(prepared_guest, "WORK", root / "work"),
              patch.object(prepared_guest, "CGROUP", root / "cgroup"),
              patch.object(prepared_guest, "LinuxGuest"),
              patch.object(prepared_guest, "validate_frozen_mounts"),
              patch.object(prepared_guest, "prepared_workspace",
                           return_value=nullcontext((restore, None, None))) as setup,
              patch.object(fork_guest, "BranchListeners", return_value=self.listeners) as listeners,
              patch.object(prepared_guest, "serve_from_checkpoint", side_effect=run)):
            prepared_guest.serve_prepared_checkpoint(
                "workspace-start", [root.resolve()], "/envd",
                max_branches=2, max_batches=8, workload=lambda: None,
                workspace={"scope": whole_root.SCOPE, "restore_resources": {"bounded": True}},
                whole_vm=True, whole_vm_branch_restore=True, historical_fork=True)
        self.assertTrue(setup.call_args.kwargs["reuse_historical"])
        self.assertTrue(listeners.call_args.kwargs["reusable"])

    def test_prepare_reports_exact_first_boundary_after_restart_and_discard(self):
        self.fork = HistoricalForkGuest(RestoreGuest(self.owner, None, None), self.listeners)
        first = self.original(0)["original"]["plan"]
        plan = Plan.parse(first)
        self.owner._write(self.owner.state / (plan.operation_id + ".json"),
                          {"plan": first, "phase": "imported"})
        self.effects.execute = Mock(wraps=LinuxCheckpoint._prepare.__get__(self.effects))
        self.effects.materials = Mock()
        self.effects.material_mounts = Mock()
        self.effects.material_mounts.mount.side_effect = OSError(errno.ENOSPC, "private-path")
        command = {"operation": "checkpoint_prepare", "version": 1, "plan": first}
        observe = dict(command, operation=OBSERVE_PREPARE_FAILURE)
        self.assertIsNone(_dispatch(None, observe, self.fork)["failure"])
        self.assertEqual(_dispatch(None, command, self.fork)["status"], "unavailable")
        expected = {"version": 1, "plan": first, "failure": {
            "stage": "prepare_material_mount", "errno": errno.ENOSPC, "exit_status": None,
        }}
        self.assertEqual(_dispatch(None, observe, self.fork), expected)
        self.assertEqual(self.fork.dispatch(dict(command, operation="checkpoint_discard"))["status"],
                         "discarded")
        self.owner.close()
        self.owner = CheckpointGuest(self.owner.state, "vm-c", 9, self.effects, max_plans=8)
        self.addCleanup(self.owner.close)
        self.fork = HistoricalForkGuest(RestoreGuest(self.owner, None, None), self.listeners)
        self.assertEqual(_dispatch(None, observe, self.fork), expected)
        changed = dict(first, material_sha256="b" * 64)
        with self.assertRaises(ValueError):
            _dispatch(None, dict(observe, plan=changed), self.fork)
        self.effects.execute.assert_called_once_with(plan)

    def test_prepare_tool_exit_retains_numeric_status(self):
        with self.assertRaises(OSError) as failure:
            _run_tool([sys.executable, "-c", "raise SystemExit(17)"])
        self.assertEqual(failure.exception.exit_status, 17)

    def test_restore_detail_keeps_first_error_separate_from_raw_and_old_abi(self):
        self.fork = HistoricalForkGuest(RestoreGuest(self.owner, None, None), self.listeners)
        original = self.original(0)["original"]["plan"]
        plan = Plan.parse(original)
        self.owner._write(self.owner.state / (plan.operation_id + ".json"),
                          {"plan": original, "phase": "imported"})
        observer = RestoreDetail()
        for event in ("cgroup_joined", "namespace_entered", "tool_invoked"):
            observer.feed(f"{observer.marker} {event}\n".encode())
        first = b"(00.010000) Error (criu/mount.c:321): cannot open /PRIVATE: Permission denied"
        observer.feed(first[:25])
        observer.feed(first[25:] + b"\nError (criu/cr-restore.c:15): later error\n")
        failure = PrepareFailure("prepare_criu_restore")
        failure.restore_detail = observer.detail
        failure.restore_raw = observer.raw
        self.effects.execute = Mock(side_effect=failure)
        command = {"operation": "checkpoint_prepare", "version": 1, "plan": original}
        with patch.object(fork_guest, "sync_directory", wraps=fork_guest.sync_directory) as sync:
            self.assertEqual(_dispatch(None, command, self.fork)["status"], "unavailable")
        sync.assert_any_call(self.fork.prepare_failures)
        self.assertEqual(self.fork.dispatch(dict(command, operation="checkpoint_discard"))["status"],
                         "discarded")
        detail = self.fork.dispatch(dict(command, operation=OBSERVE_RESTORE_DETAIL))["detail"]
        error = detail["first_criu_error"]
        self.assertEqual(error["summary"], "CRIU mount.c:321: cannot open <path> (EACCES=13)")
        self.assertEqual(error["line_sha256"], hashlib.sha256(first).hexdigest())
        self.assertNotIn("PRIVATE", str(detail))
        old = self.fork.dispatch(dict(command, operation=OBSERVE_PREPARE_FAILURE))
        self.assertEqual(set(old["failure"]), {"stage", "errno", "exit_status"})
        raw = self.fork.dispatch(dict(command, operation=OBSERVE_RESTORE_RAW))["raw"]
        self.assertEqual(base64.b64decode(raw["first_criu_error"]), first)
        with self.assertRaises(ValueError):
            self.fork.dispatch(dict(command, operation=OBSERVE_RESTORE_RAW,
                                    plan=dict(original, material_sha256="b" * 64)))
        self.effects.execute.assert_called_once_with(plan)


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

    def test_activation_failure_retains_only_registered_boundary_after_replay(self):
        first, second = self.original(0), self.original(1)
        self.listeners.launch.side_effect = [
            ValueError("branch SDK initialization failed"),
            ValueError("unexpected private /path credential"),
        ]
        first_reply = self.fork.dispatch(first)
        self.assertEqual(first_reply["fault"], {"stage": "listener-activation", "class": "ValueError",
                                               "errno": None, "boundary": "envd-init"})
        second_reply = self.fork.dispatch(second)
        self.assertEqual(second_reply["fault"], {"stage": "listener-activation", "class": "ValueError",
                                                "errno": None})
        self.fork = HistoricalForkGuest(self.owner, self.listeners)
        self.assertEqual(self.fork.dispatch(first), first_reply)
        self.assertEqual(self.fork.dispatch(second), second_reply)
        self.assertEqual(self.listeners.launch.call_count, 2)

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
        (cgroups / "cgroup.procs").touch()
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

    def test_reusable_whole_root_member_uses_its_registered_worker_leaf(self):
        plan = Plan.parse(dict(self.original(0)["original"]["plan"], scope=whole_root.SCOPE))
        keeper = Process(pid=11, start_ticks=12, pid_namespace=13)
        worker = Process(pid=21, start_ticks=22, pid_namespace=13)
        scope = self.owner.state / "candidate"
        for name in ("worker", "sdk"):
            leaf = scope / name
            leaf.mkdir(mode=0o700, parents=True)
            (leaf / "cgroup.type").write_text("domain\n")
        candidate = SimpleNamespace(scope=scope, init=keeper, merged=scope / "merged")
        info = scope.stat()
        leaves = BranchListeners._source_leaves(scope)
        row = {"prepared": {"process": asdict(worker), "keeper": asdict(keeper),
                            "scope": {"device": info.st_dev, "inode": info.st_ino}},
               "binding": {"source_leaves": leaves}}
        listeners = object.__new__(BranchListeners)
        listeners.checkpoint = SimpleNamespace(candidate_lookup=lambda original: candidate if original == plan else None)

        def members(path):
            return {worker.pid} if path == scope / "worker" else set()

        with (patch.object(fork_guest, "_whole_root_matches", return_value=True),
              patch.object(fork_guest, "_pids", side_effect=members)):
            self.assertEqual(listeners._scope(plan, row), (candidate, keeper, worker))
            row["binding"]["source_leaves"] = dict(leaves, worker=[0, 0])
            with self.assertRaises(OSError):
                listeners._scope(plan, row)

    def test_whole_root_credential_rotation_preserves_frozen_source_leaves(self):
        work = self.original(0)["original"]
        plan = Plan.parse(dict(work["plan"], scope=whole_root.SCOPE))
        worker = Process(pid=21, start_ticks=22, pid_namespace=13)
        sdk = Process(pid=31, start_ticks=32, pid_namespace=13)
        relay = Process(pid=41, start_ticks=42, pid_namespace=13)
        launcher = Process(pid=51, start_ticks=52, pid_namespace=13)
        leaves = {"worker": [4, 5], "sdk": [4, 6]}
        row = {"prepared": {"process": asdict(worker)}, "token": "original",
               "original": {"port": work["port"]},
               "binding": dict(envd=asdict(sdk), relay=asdict(relay),
                               launcher=asdict(launcher), source_leaves=leaves)}
        candidate = SimpleNamespace(scope=self.owner.state / "candidate")
        listeners = object.__new__(BranchListeners)
        listeners._scope = Mock(return_value=(candidate, None, worker))
        listeners.freeze = Mock()
        listeners.effects = SimpleNamespace(candidate_state=Mock(return_value="T"))
        listeners.data = self.owner.state
        listeners.launch = Mock(return_value={"envd": "new-sdk"})
        frozen = True

        def thaw(path, value):
            nonlocal frozen
            self.assertEqual((path, value), (candidate.scope / "cgroup.freeze", b"0"))
            frozen = False

        killed = []

        def signal(target, event, verify):
            self.assertTrue(verify())
            if event == fork_guest.signal.SIGKILL:
                killed.append(target)

        with (patch.object(Process, "current", return_value=False),
              patch.object(fork_guest, "_signal_exact", side_effect=signal),
              patch.object(fork_guest, "_frozen", side_effect=lambda _: frozen),
              patch.object(fork_guest, "_port_rows", return_value=[]),
              patch.object(fork_guest, "_write_control", side_effect=thaw),
              patch.object(fork_guest, "candidate_members", return_value={sdk.pid, relay.pid}),
              patch.object(fork_guest.os, "waitpid"),
              patch.object(fork_guest, "_status", return_value=401)):
            self.assertEqual(listeners.replace(plan, row, "new", {"proof": "original"}),
                             {"envd": "new-sdk"})
        self.assertEqual(killed, [relay, sdk])
        listeners.launch.assert_called_once_with(plan, row["prepared"], work["port"], "new", frozen_leaves=leaves)

    def test_selected_restore_wire_keeps_branch_identity_and_fences_full(self):
        guest, freeze, _ = self.frozen_pair()
        member, sibling = freeze["freeze"]["members"]
        selector = member["selector"]
        route = {"operation": dict(selector["operation"], sequence=5),
                 "execution": {"target": {"kind": "branch", "branch": selector["branch"]},
                               "session": selector["batch"]["parent"],
                               "incarnation": selector["batch"]["incarnation"], "generation": 2},
                 "port": 31002, "listener": [9] * 32}
        member["restored"] = route
        self.assertEqual(_member(member), (selector["branch"], 31002))
        self.assertEqual(guest.dispatch(freeze)["fault"]["code"], "selected-restore-member-not-confirmed")
        self.assertFalse(guest.path.exists())
        self.listeners.freeze.assert_not_called()
        route["port"] = sibling["target"]["port"]
        with self.assertRaisesRegex(ValueError, "noncanonical"):
            guest.dispatch(freeze)
        route["port"] = 31002
        route["execution"]["target"]["branch"] = sibling["selector"]["branch"]
        with self.assertRaisesRegex(ValueError, "does not identify"):
            guest.dispatch(freeze)
        self.assertFalse(guest.path.exists())
        self.listeners.freeze.assert_not_called()

    def test_selected_restore_refreezes_reopened_roster_and_closes_only_selected(self):
        guest, freeze, binding = self.frozen_pair()
        member, _ = freeze["freeze"]["members"]
        branch = member["selector"]["branch"]
        source = Plan.parse(guest._historical_rows()[branch]["plan"])
        plan = replace(source, operation_id="restore-selected", candidate_id="replacement",
                       target=replace(source.target, generation=2))
        restored = {"plan": plan.wire(), "source": asdict(source.target),
                    "process": {"pid": 13}, "scope": {"cgroup": 14},
                    "phase": "source_exited", "registered_retired": True,
                    "prepared": {"process": {"pid": 23}, "keeper": {"pid": 24}}}
        active = {name: restored[name] for name in ("plan", "source", "process", "scope", "prepared")}
        active.update(phase="ready", binding={"envd": {"pid": 25}, "members": []}, port=31002, token="0" * 64)
        listener = digest({name: active[name]
                           for name in ("plan", "source", "process", "scope", "prepared", "binding", "port")})
        member["restored"] = {"operation": dict(member["selector"]["operation"], sequence=5),
                              "execution": {"target": {"kind": "branch", "branch": branch},
                                            "session": plan.target.session_id,
                                            "incarnation": 1, "generation": 2},
                              "port": active["port"], "listener": listener}
        restore = RestoreGuest(self.owner, None, None)
        restore._store(plan, restored)
        selected_listeners = Mock()
        routes = RestoreRoutes(restore, None, None, selected_listeners, None, [active["port"]])
        routes._store(plan, active)
        restore.product = (None, routes, None)
        self.fork.owner = restore
        prior = {"phase": "retired", "plan": source.wire(), "retirement": plan.wire()}
        current = {"phase": "available", "plan": plan.wire(), "port": active["port"],
                   "worker": active["prepared"]["process"], "keeper": active["prepared"]["keeper"],
                   "sdk": active["binding"]["envd"]}
        rows = {source.target: prior, plan.target: current}
        def rebound(_plan, previous, new):
            self.assertEqual(current["sdk"], previous)
            current["sdk"] = new["envd"]

        self.fork.registry = SimpleNamespace(
            _selected=rows.get, rebind_whole_vm_sdk=Mock(side_effect=rebound),
            close_whole_vm_source=Mock(),
        )

        prior["phase"] = "retiring"
        self.assertEqual(guest.dispatch(freeze)["fault"]["code"], "selected-restore-member-not-confirmed")
        selected_listeners.evidence.assert_not_called()
        prior["phase"] = "retired"
        member["restored"]["listener"] = [1] * 32
        self.assertEqual(guest.dispatch(freeze)["fault"]["code"], "selected-restore-member-not-confirmed")
        selected_listeners.evidence.assert_not_called()
        self.listeners.freeze.assert_not_called()
        self.assertFalse(guest.path.exists())
        member["restored"]["listener"] = listener

        proof = dict(kind="retained", keeper_pid=11, keeper_start_ticks=12, worker_pid=13,
                     worker_start_ticks=14, pid_namespace=15, cgroup_device=16, cgroup_inode=17,
                     mount_id=18, listener_port=31002, listener_pid=25, listener_start_ticks=21,
                     listener_pid_namespace=15, listener_cgroup_inode=17)
        selected_listeners.evidence.side_effect = lambda _, row, **kwargs: dict(
            proof, listener_pid=row["binding"]["envd"]["pid"])
        selected_listeners.replace.side_effect = [
            {"envd": {"pid": pid}, "members": []} for pid in (75, 85)]
        selected_listeners.ready.return_value = True
        selected_listeners.clean.return_value = True
        selected_listeners.discarded.return_value = True
        self.listeners.replace.return_value = {"envd": {"pid": 77}, "members": []}
        self.effects.discard = Mock(return_value=True)

        def bind(guest, freeze, binding):
            self.assertEqual(guest.dispatch(freeze)["status"], "frozen")
            self.assertEqual(guest.dispatch({"version": 1, "operation": "checkpoint_bind_runtime",
                                             "binding": binding})["status"], "bound")

        def install(guest, freeze, binding, incarnation, token):
            members = freeze["freeze"]["members"]
            works = [{"binding": binding, "roster_sha256": freeze["freeze"]["roster_sha256"],
                      "decision_sha256": "f" * 64, "member": value,
                      "credential_sha256": hashlib.sha256(token.encode()).hexdigest()}
                     for value in members]
            works[0]["target_incarnation"] = incarnation
            replies = []
            for work in works:
                accept = {"version": 1, "operation": "checkpoint_restore_whole_vm_branch",
                          "restore": work, "token": token}
                reply = guest.dispatch(accept)
                self.assertEqual(reply["status"], "installed", reply)
                replies.append(reply)
            reopened = WholeVmGuest(self.fork, guest.fanout)
            for work, reply in zip(works, replies, strict=True):
                self.assertEqual(reopened.dispatch({
                    "version": 1, "operation": "checkpoint_observe_restored_whole_vm_branch",
                    "restore": work}), reply)
            self.assertFalse(reopened.blocks_fanout())
            return reopened, works, replies

        bind(guest, freeze, binding)
        guest, works, replies = install(guest, freeze, binding, 2, "9" * 64)
        self.assertEqual(selected_listeners.replace.call_args.args[1]["token"], "0" * 64)
        successor = _successor(works[0], replies[0]["proof"], 2)
        self.assertNotEqual(successor["listener"], listener)
        self.assertEqual(guest._historical_rows()[branch]["whole_vm_selected"]["route"], successor)

        again = deepcopy(freeze)
        again["freeze"].update(source_runtime_id="vm-d", source_generation=10, roster_sha256="1" * 64,
                               capture={"original": "next-capture"})
        for value in again["freeze"]["members"]:
            value["selector"]["batch"]["incarnation"] = 2
        again["freeze"]["members"][0]["restored"] = successor
        following = dict(binding, operation_id="restore-next", previous=binding["runtime"],
                         runtime={"runtime_id": "vm-e", "generation": 11})
        bind(guest, again, following)
        guest, works, replies = install(guest, again, following, 3, "8" * 64)
        self.assertEqual(selected_listeners.replace.call_args.args[1]["token"], "9" * 64)
        self.assertEqual(selected_listeners.replace.call_count, 2)

        cleanup = {"binding": following, "roster_sha256": "1" * 64, "original_decision_sha256": "f" * 64,
                   "member": works[0]["member"], "installed_outcome_sha256": _installed_digest(
                       works[0], replies[0]["proof"])}
        close = {"version": 1, "operation": "checkpoint_reconfirm_restored_whole_vm_branch",
                 "cleanup": cleanup}
        read = dict(close, operation="checkpoint_observe_reconfirmed_whole_vm_branch")
        with patch("tools.hot_fanout.whole_vm._port_rows", return_value=[]):
            self.assertEqual(guest.dispatch(read)["status"], "unknown")
            closed = guest.dispatch(close)
            self.assertEqual(closed["status"], "cleaned", closed)
            self.assertEqual(guest.dispatch(read), closed)
            self.assertEqual(guest.dispatch(close), closed)
        self.effects.discard.assert_called_once_with(plan)
        self.fork.registry.close_whole_vm_source.assert_called_once_with(plan, {"pid": 85})
        retired = self.owner._row(routes._path(plan), plan)
        self.assertEqual(retired["phase"], "retired")
        self.assertEqual(retired["port"], active["port"])
        self.assertNotIn("token", retired)
        self.assertEqual(guest.dispatch({"version": 1, "operation": "checkpoint_observe_restored_whole_vm_branch",
                                         "restore": works[0]})["status"], "unknown")
        self.assertEqual(guest.dispatch({"version": 1, "operation": "checkpoint_observe_restored_whole_vm_branch",
                                         "restore": works[1]}), replies[1])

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

    def test_appended_close_reopens_original_cleanup_without_removing_sibling(self):
        self.effects.discard = Mock(side_effect=[False, True])
        self.listeners.launch.return_value["members"] = []
        self.listeners.discarded.return_value = True
        guest, freeze, binding = self.frozen_pair()
        roster = freeze["freeze"]["members"]
        proof_fields = ("keeper_pid keeper_start_ticks worker_pid worker_start_ticks pid_namespace "
                        "cgroup_device cgroup_inode mount_id listener_port listener_pid "
                        "listener_start_ticks listener_pid_namespace listener_cgroup_inode").split()
        proofs = {member["target"]["sandbox"]: dict(
            zip(proof_fields, (11, 12, 13, 14, 15, 16, 17, 18, member["target"]["port"], 20, 21, 22, 23)),
            kind="retained") for member in roster}
        self.listeners.evidence.side_effect = lambda plan, _row, **_: proofs[plan.candidate_id]
        self.assertEqual(guest.dispatch(freeze)["status"], "frozen")
        self.assertEqual(guest.dispatch({"version": 1, "operation": "checkpoint_bind_runtime",
                                         "binding": binding})["status"], "bound")
        self.listeners.replace.return_value = {"envd": {"pid": 77}, "members": []}
        token = "9" * 64
        works = [{"binding": binding, "roster_sha256": "c" * 64, "decision_sha256": "f" * 64,
                  "member": member, "credential_sha256": hashlib.sha256(token.encode()).hexdigest()}
                 for member in roster]
        installs = [{"version": 1, "operation": "checkpoint_restore_whole_vm_branch",
                     "restore": work, "token": token} for work in works]
        replies = [guest.dispatch(request) for request in installs]
        self.assertEqual([reply["status"] for reply in replies], ["installed", "installed"])
        cleanup = {"binding": binding, "roster_sha256": "c" * 64,
                   "original_decision_sha256": "f" * 64, "member": roster[0],
                   "installed_outcome_sha256": _installed_digest(works[0], replies[0]["proof"])}
        call = {"version": 1, "operation": "checkpoint_reconfirm_restored_whole_vm_branch", "cleanup": cleanup}
        read = dict(call, operation="checkpoint_observe_reconfirmed_whole_vm_branch")
        wrong = dict(call, cleanup=dict(cleanup, installed_outcome_sha256="0" * 64))
        self.assertEqual(guest.dispatch(wrong)["status"], "unknown")
        self.assertEqual(guest.dispatch(read)["status"], "unknown")
        self.effects.discard.assert_not_called()
        self.assertEqual(guest.dispatch(call)["status"], "unknown")
        self.assertTrue(guest.blocks_fanout())
        self.assertEqual(guest.dispatch(installs[0])["status"], "unknown")
        reopened = WholeVmGuest(self.fork, guest.fanout)
        with patch("tools.hot_fanout.whole_vm._port_rows", return_value=[]):
            self.assertEqual(reopened.dispatch(read)["status"], "unknown")
            cleaned = reopened.dispatch(call)
            self.assertEqual(cleaned["proof"], {
                "kind": "discard", "processes_gone": True, "mounts_released": True,
                "listener_closed": True, "authorization_revoked": True,
            })
            self.assertEqual(reopened.dispatch(read), cleaned)
            self.assertEqual(reopened.dispatch(call), cleaned)
            self.assertFalse(reopened.blocks_fanout())
            self.assertEqual(reopened.dispatch(installs[0])["status"], "unknown")
            sibling_read = {"version": 1, "operation": "checkpoint_observe_restored_whole_vm_branch",
                            "restore": works[1]}
            self.assertEqual(reopened.dispatch(sibling_read), replies[1])
        self.assertEqual(self.effects.discard.call_count, 2)
        self.assertEqual(self.listeners.replace.call_count, 2)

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


class RestoreDetailCommandTests(unittest.TestCase):
    def test_whole_root_restore_passes_only_local_candidate_mount_sources(self):
        keeper = Process.read(os.getpid())
        with tempfile.TemporaryDirectory() as scratch, patch(
                "tools.hot_fanout.checkpoint_linux._run_tool") as run:
            work = Path(scratch)
            _criu(keeper, "restore", work / "images", work, "--restore-detached", root_view=Path("/"))
            argv, = run.call_args.args
            external = [argv[index + 1] for index, item in enumerate(argv) if item == "--external"]
            self.assertEqual(external, ["mnt[sandproof-root]:/", *(
                f"mnt[sandproof-{name}]:{work / 'restore-mounts' / name}"
                for name in ("proc", "sys", "dev", "dev-pts", "dev-shm", "run"))])
            self.assertEqual({path.name for path in (work / "restore-mounts").iterdir()},
                             {"proc", "sys", "dev", "dev-pts", "dev-shm", "run"})
            self.assertTrue(any("localize_restore_mounts" in entry for entry in argv))

    def test_whole_root_dump_enters_target_network_namespace(self):
        keeper = Process.read(os.getpid())
        with tempfile.TemporaryDirectory() as scratch, patch(
                "tools.hot_fanout.checkpoint_linux._run_tool") as run:
            work = Path(scratch)
            _criu(keeper, "dump", work / "images", work, "-t", keeper.pid, "--leave-stopped",
                  root_view=Path("/"))
            argv, = run.call_args.args
            fds = run.call_args.kwargs["fds"]
            self.assertEqual(len(fds), 1)
            self.assertEqual(argv[:3], ["/usr/bin/nsenter", f"--net=/proc/self/fd/{fds[0]}", "--"])
            self.assertFalse(any(item.startswith(("--mount=", "--pid=")) for item in argv))
            self.assertIn("dump", argv)

    def test_cgroup_exec_and_archive_error_stages_are_distinct(self):
        fake_nsenter = [sys.executable, "-c",
                        "import os,sys; args=sys.argv[2:]; os.execv(args[0], args)", "--"]
        fake_criu = [sys.executable, "-c",
                     "import os; os.write(2,b'Error (criu/mount.c:13): cannot open <x>\\n'); exit(1)"]
        with tempfile.TemporaryFile() as member:
            examples = (
                (member.fileno(), ["/nonexistent-sandproof-nsenter", "--", *fake_criu],
                 ("joined", "exec_error", "unknown")),
                (member.fileno(), [*fake_nsenter, "/nonexistent-sandproof-tool"],
                 ("joined", "entered", "exec_error")),
                (member.fileno(), [*fake_nsenter, *fake_criu], ("joined", "entered", "criu_started")),
            )
            for fd, argv, expected in examples:
                with self.subTest(expected=expected):
                    observer = RestoreDetail()
                    with self.assertRaises(OSError):
                        _run_tool(wrap(argv, fd, observer), fds=(fd,), observer=observer)
                    self.assertEqual(tuple(observer.detail[field] for field in
                                           ("cgroup", "namespace", "tool")), expected)
                    self.assertEqual(observer.detail["exit_status"], 1)
        with open(os.devnull, "rb") as member:
            observer = RestoreDetail()
            with self.assertRaises(OSError):
                _run_tool(wrap([*fake_nsenter, *fake_criu], member.fileno(), observer),
                          fds=(member.fileno(),), observer=observer)
            self.assertEqual((observer.detail["cgroup"], observer.detail["cgroup_errno"]),
                             ("write_error", errno.EBADF))
            self.assertEqual(observer.detail["namespace"], "unknown")
        with tempfile.TemporaryFile() as member:
            observer = RestoreDetail()
            setup = whole_root.restore_mount_launcher(-1, -1, "/unused", observer.marker)
            argv = wrap([*fake_nsenter, *fake_criu], member.fileno(), observer, setup)
            with self.assertRaises(OSError):
                _run_tool(argv, fds=(member.fileno(),), observer=observer)
            self.assertEqual(observer.detail["cgroup"], "joined")
            self.assertEqual(observer.detail["namespace"], "exec_error")
            self.assertIsNotNone(observer.detail["namespace_errno"])
            self.assertEqual(observer.detail["tool"], "unknown")

    def test_first_error_is_bounded_and_loader_has_its_own_evidence(self):
        observer = RestoreDetail()
        for event in ("cgroup_joined", "namespace_entered", "tool_invoked"):
            observer.feed(f"{observer.marker} {event}\n".encode())
        observer.feed(b"/usr/lib/sandproof-checkpoint/loader: error while loading shared libraries: "
                      + b"SECRET" * 1000 + b"\n")
        self.assertTrue(observer.detail["stderr_limited"])
        self.assertEqual(observer.detail["tool"], "loader_error")
        self.assertEqual(len(base64.b64decode(observer.raw["first_tool_error"])), 512)
        self.assertNotIn("SECRET", str(observer.detail))

    def test_fixed_criu_file_mode_error_retains_both_octal_modes_without_path(self):
        for prefix in (b"", b"(00.010000) ", b"   222: ", b"(00.010000)    222: "):
            with self.subTest(prefix=prefix):
                observer = RestoreDetail()
                for event in ("cgroup_joined", "namespace_entered", "tool_invoked"):
                    observer.feed(f"{observer.marker} {event}\n".encode())
                original = (prefix + b"Error (criu/files-reg.c:2294): "
                            b"File /PRIVATE has bad mode 040700 (expect 040755)")
                observer.feed(original + b"\nFile r/w/x checks can be skipped\n")
                observer.feed(b"Error (criu/cr-restore.c:404): Restore failed\n")
                first = observer.detail["first_criu_error"]
                self.assertEqual(first["code"], "invalid")
                self.assertEqual(first["summary"],
                                 "CRIU files-reg.c:2294: File <path> has bad mode 040700 (expect 040755)")
                self.assertEqual(base64.b64decode(observer.raw["first_criu_error"]), original)

    def test_criu_error_source_header_and_positive_entry_are_retained(self):
        observer = RestoreDetail()
        for event in ("cgroup_joined", "namespace_entered", "tool_invoked"):
            observer.feed(f"{observer.marker} {event}\n".encode())
        observer.feed(b"   222: Error (criu/include/namespaces.h:27): cannot open /private: No such file or directory\n")
        self.assertEqual(observer.detail["first_criu_error"]["summary"],
                         "CRIU namespaces.h:27: cannot open <path> (ENOENT=2)")

class HistoricalRelayTests(unittest.TestCase):
    def test_whole_root_bundle_is_pinned_from_the_exact_restored_worker(self):
        with tempfile.TemporaryDirectory() as scratch:
            worker = Process.read(os.getpid())
            keeper = SimpleNamespace(pid=-1, pid_namespace=worker.pid_namespace)
            candidate = SimpleNamespace(init=keeper, merged=Path("/"))
            checkpoint = SimpleNamespace(candidate_lookup=Mock(return_value=candidate))
            listeners = BranchListeners(checkpoint, SimpleNamespace(envd=Path(os.devnull), envd_sha256=""),
                                        Path(scratch) / "listeners")
            listeners.effects.candidate_state = Mock(return_value="T")
            plan = SimpleNamespace(scope=guest_linux.WHOLE_ROOT_SCOPE)

            def start(_plan, _receipt, _candidate, _port, _token, net, pid, *, whole_root_fds, frozen_leaves):
                self.assertIsNone(frozen_leaves)
                mount, root = whole_root_fds
                paths = ("/proc/self/ns/net", "/proc/self/ns/pid", "/proc/self/ns/mnt", "/")
                for descriptor, path in zip((net, pid, mount, root), paths, strict=True):
                    self.assertTrue(os.path.samestat(os.fstat(descriptor), os.stat(path)))
                return "started"

            with (patch.object(listeners, "_start", side_effect=start) as activate,
                  patch.object(fork_guest.whole_root, "validate_view") as validate_view):
                self.assertEqual(listeners.launch(plan, {"process": asdict(worker)}, 31000, "test"), "started")
                stale = Process(worker.pid, worker.start_ticks + 1, worker.pid_namespace)
                with self.assertRaisesRegex(ValueError, "worker changed"):
                    listeners.launch(plan, {"process": asdict(stale)}, 31000, "test")
            self.assertEqual(activate.call_count, 1)
            validate_view.assert_any_call(worker, candidate.merged)

    def test_whole_root_sdk_child_enters_candidate_mount_namespace_and_root(self):
        class BeforeExec(Exception):
            pass

        with tempfile.TemporaryDirectory() as scratch:
            base = Path(scratch)
            native = SimpleNamespace(last_cap=40)
            checkpoint = SimpleNamespace(candidate_lookup=Mock())
            listeners = BranchListeners(checkpoint, native, base / "listeners", workspace_envd=Path(os.devnull))
            listeners.effects.candidate_state = Mock(return_value="T")
            plan = SimpleNamespace(candidate_id="branch-sdk", scope=guest_linux.WHOLE_ROOT_SCOPE)
            pidns = os.open("/proc/self/ns/pid", os.O_RDONLY)
            candidate = SimpleNamespace(init=SimpleNamespace(pid_namespace=os.fstat(pidns).st_ino),
                                        scope=base / "scope", merged=base / "mounted")
            envd = os.open(os.devnull, os.O_RDONLY)
            root = Mock(side_effect=AssertionError("unexpected second SDK root"))
            join = Mock(side_effect=BeforeExec)
            relay_started = False

            def enter_sdk_child(_scope, launch):
                nonlocal relay_started
                if relay_started:
                    launch()
                relay_started = True
                return 1

            try:
                with (patch.object(fork_guest.socket, "socket", return_value=MagicMock()),
                      patch.object(fork_guest, "_spawn_member", side_effect=enter_sdk_child),
                      patch.object(fork_guest, "pin_envd", return_value=envd),
                      patch.object(fork_guest, "_close_extra"),
                      patch.object(fork_guest.os, "setns"),
                      patch.object(fork_guest.os, "fork", return_value=0),
                      patch.object(fork_guest, "_root", root),
                      patch.object(fork_guest, "_enter_existing_root", join)):
                    with self.assertRaises(BeforeExec):
                        listeners._start(plan, {}, candidate, 31000, "test-only", pidns, pidns,
                                         whole_root_fds=(71, 72))
            finally:
                os.close(pidns)
            join.assert_called_once_with(71, 72, 40)
            root.assert_not_called()
            self.assertFalse((listeners.data / plan.candidate_id).exists())

    def test_sdk_child_binds_the_original_candidate_workspace_before_pivot(self):
        class BeforePivot(Exception):
            pass

        with tempfile.TemporaryDirectory() as scratch:
            base = Path(scratch)
            workspace = base / "candidate-work"
            workspace.mkdir()
            native = SimpleNamespace(lowers=(base / "root-layer",), last_cap=40)
            native.lowers[0].mkdir()
            native.lowers[0].chmod(0o755)
            checkpoint = SimpleNamespace(candidate_lookup=Mock())
            listeners = BranchListeners(checkpoint, native, base / "listeners", workspace_envd=Path(os.devnull))
            listeners.effects.candidate_state = Mock(return_value="T")
            plan = SimpleNamespace(candidate_id="branch-sdk")
            pidns = os.open("/proc/self/ns/pid", os.O_RDONLY)
            candidate = SimpleNamespace(init=SimpleNamespace(pid_namespace=os.fstat(pidns).st_ino),
                                        scope=base / "scope", merged=workspace)
            envd = os.open(os.devnull, os.O_RDONLY)
            libc = Mock()
            libc.unshare.return_value = 0
            mounted = Mock()
            relay_started = False

            def enter_sdk_child(_scope, launch):
                nonlocal relay_started
                if relay_started:
                    launch()
                relay_started = True
                return 1

            try:
                original_umask = os.umask(0o777)
                with (patch.object(fork_guest.socket, "socket", return_value=MagicMock()),
                      patch.object(fork_guest, "_spawn_member", side_effect=enter_sdk_child),
                      patch.object(fork_guest, "pin_envd", return_value=envd),
                      patch.object(fork_guest, "_close_extra"),
                      patch.object(fork_guest.os, "setns"),
                      patch.object(fork_guest.os, "fork", return_value=0),
                      patch.object(fork_guest.ctypes, "CDLL", return_value=libc),
                      patch.object(guest_linux.os, "chdir"),
                      patch.object(guest_linux, "_mount", mounted),
                      patch.object(guest_linux, "_pivot", side_effect=BeforePivot)):
                    with self.assertRaises(BeforePivot):
                        listeners._start(plan, {}, candidate, 31000, "test-only", pidns, pidns)
            finally:
                os.umask(original_umask)
                os.close(pidns)
            work = listeners.data / plan.candidate_id / "root" / "work"
            self.assertTrue(work.is_dir())
            mounted.assert_called_with(libc, workspace, work, flags=4096)
            slot = listeners.data / plan.candidate_id
            modes = [stat.S_IMODE(path.stat().st_mode) for path in
                     (slot, slot / "root", slot / "upper", slot / "work")]
            self.assertEqual(modes, [0o700, 0o700, 0o755, 0o700])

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
