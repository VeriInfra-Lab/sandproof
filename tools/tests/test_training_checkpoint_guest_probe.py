"""No-KVM regression for the minimal B fixture's result and transport boundaries."""
import hashlib
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tests/system'))

import training_checkpoint_guest_probe as probe
import training_checkpoint_guest_fixture as fixture


class ProbeTests(unittest.TestCase):
    def test_console_distinguishes_early_rejection_from_no_observation(self):
        self.assertFalse(probe.startup_event(b'Kernel panic\n'))
        self.assertTrue(probe.startup_event(b'boot\r\nSP_CHECKPOINT_B_READY\r\n'))
        for reason in ('no-vsock', 'module-abi-mismatch'):
            with self.subTest(reason=reason), self.assertRaisesRegex(probe.Rejected, reason):
                probe.startup_event(f'SP_CHECKPOINT_B_REJECT {reason}\r\n'.encode())
        with self.assertRaisesRegex(probe.Rejected, 'criu-restore-unavailable'):
            probe.guest_reply(dict(status='rejected', reason='criu-restore-unavailable'))
        with self.assertRaisesRegex(ValueError, 'unavailable'):
            probe.guest_reply(dict(status='unknown'))

    def test_content_requires_original_memory_open_offset_and_same_live_process(self):
        def observe(counter, marker, pid):
            return dict(counter=counter, offset=counter, file=marker, pid=pid,
                        start_ticks=10, nonce='a' * 64)
        b, c = observe(12, 'twelve', 13), observe(20, 'twenty', 13)
        cold, resumed = observe(12, 'twelve', 20), observe(13, 'twelve', 20)
        probe.check_content(b, c, cold, resumed)
        with self.assertRaisesRegex(ValueError, 'file content mismatch'):
            probe.check_content(b, c, dict(cold, offset=20), resumed)
        with self.assertRaisesRegex(ValueError, 'same process'):
            probe.check_content(b, c, cold, dict(resumed, pid=21))

    def test_lane_two_material_allocator_receives_the_original_plan_and_roots(self):
        self.assertEqual(sum(fixture.volume_sizes(probe.CAPTURE, ('images', 'upper', 'base'))),
                         probe.BUDGET)

    def test_manifest_binds_source_budget_and_original_material_order(self):
        source = dict(pid=14, start_ticks=5, pid_namespace=100)
        records = [dict(name='process'), dict(name='layer-00')]
        plan, raw = probe.material_plan(records, source)
        value = json.loads(raw)
        self.assertEqual(value['source'], source)
        self.assertEqual(value['files'], records)
        self.assertEqual(value['physical_parents'], [])
        self.assertEqual(plan['material_sha256'], hashlib.sha256(raw).hexdigest())
        self.assertEqual(plan['max_material_bytes'], probe.BUDGET)

    def test_export_checks_byte_count_digest_and_exact_eof_before_fsync(self):
        client = probe.Vsock.__new__(probe.Vsock)
        client.service = Mock()
        payload = b'volume'
        record = dict(bytes=len(payload), sha256=list(hashlib.sha256(payload).digest()))
        sock = Mock()
        sock.recv.return_value = b''
        client.open = Mock()
        client.open.return_value.__enter__ = Mock(return_value=(sock, 3))
        client.open.return_value.__exit__ = Mock(return_value=False)
        client.service._read_frame.return_value = dict(status='stream', ordinal=0,
                                                      plan=probe.CAPTURE, file=record)
        client.service._read_exact.return_value = payload
        with TemporaryDirectory() as root:
            path = Path(root) / 'material.ext4'
            client.export(0, record, path)
            self.assertEqual(path.read_bytes(), payload)
            sock.recv.return_value = b'extra'
            with self.assertRaisesRegex(ValueError, 'end-of-stream'):
                client.export(0, record, path.with_name('extra.ext4'))

    def test_generic_module_load_error_is_not_an_abi_rejection(self):
        with patch.object(Path, 'is_file', return_value=True):
            with patch.object(fixture.subprocess, 'run',
                              return_value=Mock(returncode=1, stderr=b'Invalid module format')):
                with self.assertRaisesRegex(probe.Rejected, 'module-abi-mismatch'):
                    fixture.module_intake(True)
            with patch.object(fixture.subprocess, 'run',
                              return_value=Mock(returncode=1, stderr=b'Permission denied')):
                with self.assertRaises(OSError):
                    fixture.module_intake(True)


class LeaseBoundaryTests(unittest.TestCase):
    def test_observer_uses_fixed_privileged_command_for_non_root_fixture(self):
        import os

        lease = 'a' * 64
        marker = [1, 2, 0o100600, 0, 0, 1, 75, 11, 11]
        value = dict(scope='original-root-supervisor', lease=lease, boot_id='test-boot',
                     directory=[1, 2, 0o40700, 0, 0], admission_lock=[1, 7, 0o100600, 0, 0],
                     markers={'paused': marker, 'exclusive-host': list(marker)})
        with patch.object(os, 'geteuid', return_value=1000), \
                patch.object(Path, 'read_text', return_value='test-boot\n'), \
                patch.object(probe.subprocess, 'run', return_value=Mock(
                    returncode=0, stdout=json.dumps(value).encode())) as run:
            self.assertEqual(probe.lease_observation(probe.SUPERVISOR, lease), value)
            run.assert_called_once_with(
                ['/usr/bin/sudo', '-n', '--', '/opt/sandproof-checkpoint-observer/observe', lease],
                capture_output=True, timeout=8)
            with self.assertRaisesRegex(ValueError, 'fixed root supervisor'):
                probe.lease_observation(Path('/tmp/independent'), lease)

    def test_root_probe_cannot_request_kvm_test_admission(self):
        with patch.object(probe.os, 'geteuid', return_value=0), \
                patch.object(probe.subprocess, 'run') as run:
            with self.assertRaisesRegex(ValueError, 'non-root fixture user'):
                probe.lease_observation(probe.SUPERVISOR, 'a' * 64)
            run.assert_not_called()


class CriuDiagnosticTests(unittest.TestCase):
    def test_same_check_is_reported_once_and_nonzero_prevents_delta_probe(self):
        original = Mock()
        linux = Mock(CRIU='/fixture/criu', ENV={'LANG': 'C'}, _run_tool=original)
        after = Mock()

        def backend(scratch):
            linux._run_tool(['/fixture/criu', 'check', '--no-default-config'], timeout=5)
            after(scratch)

        linux.probe_workspace_tools = backend
        run = Mock(return_value=dict(exit_code=19, timed_out=False, diagnostic='tty missing',
                                     truncated=False))
        record = Mock()
        with patch.object(fixture, 'bounded_check', run), \
                patch.object(fixture, 'check_environment', return_value={'tty': False}):
            with self.assertRaisesRegex(probe.Rejected, 'criu-check-failed'):
                fixture.probe_with_diagnostic(linux, Path('/unused'), record)
            after.assert_not_called()
            self.assertIs(linux._run_tool, original)
            record.assert_called_once_with(dict(exit_code=19, timed_out=False, diagnostic='tty missing',
                                                truncated=False, environment={'tty': False}))
            run.assert_called_once_with(['/fixture/criu', 'check', '--no-default-config'],
                                        env={'LANG': 'C'}, timeout=5)
            run.return_value['exit_code'] = 0
            fixture.probe_with_diagnostic(linux, Path('/unused'), record)
            after.assert_called_once_with(Path('/unused'))

    def test_captures_real_subprocess_exit_and_caps_diagnostic(self):
        result = fixture.bounded_check(
            [sys.executable, '-c', "import sys; print('detail:' + 'x'*8192, file=sys.stderr); sys.exit(23)"],
            env={}, timeout=5)
        self.assertEqual(result['exit_code'], 23)
        self.assertFalse(result['timed_out'])
        self.assertTrue(result['truncated'])
        self.assertTrue(result['diagnostic'].startswith('detail:'))
        self.assertEqual(len(result['diagnostic']), fixture.CHECK_OUTPUT_LIMIT)

    def test_single_console_check_record_preserves_failure_when_vsock_is_lost(self):
        marker = b'SP_CHECKPOINT_B_CRIU_CHECK {"exit_code":1,"diagnostic":"tty"}\r\n'
        self.assertEqual(probe.serial_check(marker), {'exit_code': 1, 'diagnostic': 'tty'})
        self.assertIsNone(probe.serial_check(marker * 2))
