"""Unit tests for fail-closed E2E supervisor self-healing (safe_heal_blocked)."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from tools import ci_e2e_artifacts as service_artifacts
from tools import ci_e2e_supervisor as sup


def _write_private_json(path: Path, payload):
    path.write_text(json.dumps(payload), encoding='utf-8')
    path.chmod(0o600)


class SafeHealBlockedTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name).resolve()
        os.chmod(self.root, 0o700)

        self.state_root = self.root / 'state'
        self.ci_root = self.root / 'ci-supervisor'
        self.cg_runtime = self.root / 'cg-runtime'
        self.cg_builder = self.root / 'cg-builder'
        self.cg_control = self.root / 'cg-control'
        self.proc_root = self.root / 'proc'
        self.netns_root = self.root / 'netns'
        for d in (
            self.state_root,
            self.ci_root,
            self.cg_runtime,
            self.cg_builder,
            self.cg_control,
            self.proc_root,
            self.netns_root,
        ):
            d.mkdir(mode=0o700)

        for parent in (self.cg_runtime, self.cg_builder, self.cg_control):
            (parent / 'cgroup.procs').write_text('', encoding='utf-8')

        self.run_id = 'a' * 64
        self.candidate = '1' * 40
        self.base = '2' * 40
        self.config = dict(
            state_root=str(self.state_root),
            ci_state_root=str(self.ci_root),
            cgroup_parent=str(self.cg_runtime),
            build_cgroup_parent=str(self.cg_builder),
            service_cgroup_parent=str(self.cg_control),
        )

    def tearDown(self):
        self.tmp.cleanup()

    def _make_blocked_supervisor(self, *, publish_pending=False, lease_owner=None):
        owner = self.run_id if lease_owner is None else lease_owner
        _write_private_json(self.ci_root / 'paused', {'e2e': owner})
        _write_private_json(self.ci_root / 'exclusive-host', {'e2e': owner})
        state = dict(
            architecture=service_artifacts.ARCHITECTURE,
            id=self.run_id,
            candidate=self.candidate,
            base=self.base,
            phase='blocked',
            reason='mandatory_fault_group_failed_or_cleanup_unknown',
            check_publish_pending=publish_pending,
            configuration=dict(self.config),
            prepare_unit='sandproof-e2e-prepare-' + 'b' * 32 + '.service',
            dk=dict(phase='running', unit='sandproof-e2e-batch-' + 'c' * 32 + '.service'),
            batches=[dict(names=['polyglot-c-py'], phase='new')],
        )
        _write_private_json(self.state_root / 'state.json', state)
        return sup.Supervisor(self.config, checks=None)

    def test_heals_when_zero_live_processes_and_archives_evidence(self):
        supervisor = self._make_blocked_supervisor()
        empty_vm_cg = self.cg_runtime / 'vm-4c88fef591b4172e-6'
        empty_svc_cg = self.cg_control / 'svc-f3374ad44033c065652dd668827d21fa'
        for child in (empty_vm_cg, empty_svc_cg):
            child.mkdir(mode=0o700)
            (child / 'cgroup.procs').write_text('', encoding='utf-8')
        orphan_ns = self.netns_root / 'vm-4c88fef591b4172e-6'
        orphan_ns.write_text('', encoding='utf-8')
        unrelated_ns = self.netns_root / 'keep-me'
        unrelated_ns.write_text('', encoding='utf-8')

        deleted_ns = []

        def fake_run(cmd, **kwargs):
            if cmd[:3] == ['ip', 'netns', 'delete']:
                deleted_ns.append(cmd[3])
                (self.netns_root / cmd[3]).unlink(missing_ok=True)
            return subprocess.CompletedProcess(cmd, 0, '', '')

        real_rmdir = os.rmdir

        def fake_cgroup_rmdir(path):
            p = Path(path)
            procs = p / 'cgroup.procs'
            if procs.exists():
                procs.unlink()
            real_rmdir(p)

        with patch.object(sup, 'active_e2e_work_units', return_value=[]), \
             patch.object(sup.subprocess, 'run', side_effect=fake_run), \
             patch.object(sup.os, 'rmdir', side_effect=fake_cgroup_rmdir):
            outcome = sup.safe_heal_blocked(
                supervisor, proc_root=self.proc_root, netns_root=self.netns_root
            )

        self.assertTrue(outcome['healed'], outcome)
        self.assertIsNone(supervisor.state)
        self.assertFalse((self.state_root / 'state.json').exists())
        self.assertTrue(Path(outcome['archive']).exists())
        self.assertFalse(empty_vm_cg.exists())
        self.assertFalse(empty_svc_cg.exists())
        self.assertEqual(deleted_ns, ['vm-4c88fef591b4172e-6'])
        self.assertTrue(unrelated_ns.exists())
        self.assertFalse((self.ci_root / 'paused').exists())
        self.assertFalse((self.ci_root / 'exclusive-host').exists())
        self.assertTrue(sup.is_healed_failure(self.state_root, self.candidate, self.base))
        self.assertFalse(sup.is_healed_failure(self.state_root, '9' * 40, self.base))

    def test_refuses_to_heal_when_cgroup_has_live_pid(self):
        supervisor = self._make_blocked_supervisor()
        live_cg = self.cg_runtime / 'vm-deadbeef-1'
        live_cg.mkdir(mode=0o700)
        (live_cg / 'cgroup.procs').write_text('42424\n', encoding='utf-8')

        with patch.object(sup, 'active_e2e_work_units', return_value=[]):
            outcome = sup.safe_heal_blocked(
                supervisor, proc_root=self.proc_root, netns_root=self.netns_root
            )

        self.assertFalse(outcome['healed'])
        self.assertEqual(outcome['reason'], 'live_cgroup_processes_present')
        self.assertTrue((self.state_root / 'state.json').exists())
        self.assertTrue(live_cg.exists())
        self.assertTrue((self.ci_root / 'paused').exists())

    def test_refuses_to_heal_when_firecracker_process_is_alive(self):
        supervisor = self._make_blocked_supervisor()
        proc = self.proc_root / '9999'
        proc.mkdir(mode=0o700)
        (proc / 'comm').write_text('firecracker\n', encoding='utf-8')

        with patch.object(sup, 'active_e2e_work_units', return_value=[]):
            outcome = sup.safe_heal_blocked(
                supervisor, proc_root=self.proc_root, netns_root=self.netns_root
            )

        self.assertFalse(outcome['healed'])
        self.assertEqual(outcome['reason'], 'live_vm_or_service_processes_present')
        self.assertTrue((self.state_root / 'state.json').exists())

    def test_refuses_to_heal_when_check_publish_pending(self):
        supervisor = self._make_blocked_supervisor(publish_pending=True)
        outcome = sup.safe_heal_blocked(
            supervisor, proc_root=self.proc_root, netns_root=self.netns_root
        )
        self.assertFalse(outcome['healed'])
        self.assertEqual(outcome['reason'], 'terminal_check_publish_pending')
        self.assertTrue((self.state_root / 'state.json').exists())

    def test_refuses_to_heal_when_active_e2e_units_exist(self):
        supervisor = self._make_blocked_supervisor()
        with patch.object(
            sup, 'active_e2e_work_units', return_value=['sandproof-e2e-batch-' + 'd' * 32 + '.service']
        ):
            outcome = sup.safe_heal_blocked(
                supervisor, proc_root=self.proc_root, netns_root=self.netns_root
            )
        self.assertFalse(outcome['healed'])
        self.assertEqual(outcome['reason'], 'active_e2e_units_present')
        self.assertTrue((self.state_root / 'state.json').exists())

    def test_refuses_to_release_foreign_host_lease(self):
        supervisor = self._make_blocked_supervisor(lease_owner='f' * 64)
        with patch.object(sup, 'active_e2e_work_units', return_value=[]):
            outcome = sup.safe_heal_blocked(
                supervisor, proc_root=self.proc_root, netns_root=self.netns_root
            )
        self.assertFalse(outcome['healed'])
        self.assertEqual(outcome['reason'], 'host_lease_release_refused')
        self.assertTrue((self.state_root / 'state.json').exists())
        self.assertTrue((self.ci_root / 'paused').exists())


if __name__ == '__main__':
    unittest.main()
