"""No-KVM regression for the minimal B fixture's result and transport boundaries."""
import errno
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
import _training_checkpoint_worker as worker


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

    def test_import_counts_actual_short_write_and_keeps_errno(self):
        sock = Mock()
        sock.send.side_effect = [3, BrokenPipeError(errno.EPIPE, 'private')]
        client = probe.Vsock.__new__(probe.Vsock)
        client.open = Mock()
        client.open.return_value.__enter__ = Mock(return_value=(sock, 3))
        client.open.return_value.__exit__ = Mock(return_value=False)
        with self.assertRaises(probe.ImportWireError) as failure:
            client.import_b({}, b'abc', {}, [])
        self.assertEqual(failure.exception.detail, dict(step='manifest', framed_manifest_bytes=3,
            materials=[], error='BrokenPipeError', errno=errno.EPIPE))

    def test_v2_waits_for_bound_ack_without_shutting_down_the_stream(self):
        client = probe.Vsock.__new__(probe.Vsock)
        client.service = Mock()
        manifest = b'original'
        plan = dict(material_sha256=hashlib.sha256(manifest).hexdigest())
        trailer = b'SPC-END\0' + bytes.fromhex(plan['material_sha256'])
        client.service.import_trailer.return_value = trailer
        client.service._read_frame.return_value = dict(status='imported', plan=plan)
        sock = Mock()
        sent = bytearray()
        def write(chunk):
            sent.extend(chunk)
            return len(chunk)
        sock.send.side_effect = write
        client.open = Mock()
        client.open.return_value.__enter__ = Mock(return_value=(sock, 3))
        client.open.return_value.__exit__ = Mock(return_value=False)
        with TemporaryDirectory() as directory:
            path = Path(directory) / 'volume'
            path.write_bytes(b'one')
            client.import_b(plan, manifest, {}, [path])
        self.assertEqual(client.open.call_args.args[1]['version'], 2)
        self.assertEqual(sent, len(manifest).to_bytes(4, 'big') + manifest + b'one' + trailer)
        sock.shutdown.assert_not_called()
        client.service._read_frame.assert_called_once_with(sock, 3)

    def test_guest_meter_observes_fragmented_header_material_and_eof(self):
        conn = Mock()
        chunks = [b'\0\0', b'\0\x03', b'abc', b'volume', b'']
        conn.recv.side_effect = chunks
        meter = fixture.MeteredImport(conn)
        self.assertEqual([meter.recv(16) for _ in chunks], chunks)
        meter.sendall(b'ack')
        self.assertEqual(meter.evidence(), dict(received_after_control_bytes=13, ack_bytes=3,
            eof=True, declared_manifest_bytes=3, material_bytes=6))

    def test_worker_rethrows_estale_and_opens_console_only_for_the_exception(self):
        fault = OSError(errno.ESTALE, 'private path')
        with TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'cursor').write_bytes(b'a' * 20)
            with patch.object(worker.Path, 'read_text', side_effect=[FileNotFoundError(), fault]), \
                    patch.object(worker, 'identity', return_value={'pid': 7, 'start_ticks': 22}), \
                    patch.object(worker.time, 'sleep') as sleep, \
                    patch.object(worker.os, 'open', return_value=333) as opened, \
                    patch.object(worker.os, 'close') as closed, patch.object(worker.os, 'write') as write:
                def idle(_):
                    opened.assert_not_called()
                sleep.side_effect = idle
                with self.assertRaises(OSError) as actual:
                    worker.run(root, 0)
                self.assertIs(actual.exception, fault)
                self.assertEqual(opened.call_args.args[0], '/dev/console')
                closed.assert_called_once_with(333)
                line = write.call_args.args[1].split(b' ', 1)[1]
                self.assertEqual(json.loads(line), dict(pid=7, start_ticks=22, operation='request-read',
                    error='OSError', errno=errno.ESTALE, errno_name='ESTALE'))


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


class RetireWitnessTests(unittest.TestCase):
    def test_retire_stage_distinguishes_original_source_and_sdk_exit(self):
        harness = fixture.Fixture.__new__(fixture.Fixture)
        harness.mode = 'delta'
        harness.source = Mock()
        harness.source.worker.current.return_value = False
        facts = dict(expected_pid=75, expected_start_ticks=19, present=True, zombie=True, pidfd='exited')
        with patch.object(fixture, 'original_worker_state', return_value=facts) as observation, \
                self.assertRaises(fixture.RetireFailure) as failed:
            harness.retire_source()
        observation.assert_called_once_with(harness.source)
        self.assertEqual(failed.exception.detail, {
            'step': 'source-identity', 'code': 'source-worker-no-longer-current',
            'error': 'ValueError', 'completed': [], 'worker': facts,
        })
        harness.source.worker.current.return_value = True
        harness.source_token = 'private'
        harness.sdk = Mock(side_effect=fixture.subprocess.CalledProcessError(
            23, ['private'], stderr=b'not for the evidence'))
        with self.assertRaises(fixture.RetireFailure) as failed:
            harness.retire_source()
        self.assertEqual(failed.exception.detail, {
            'step': 'sdk-advance', 'code': 'source-sdk-advance-failed',
            'error': 'CalledProcessError', 'exit_code': 23,
            'completed': ['source-identity', 'source-namespace'],
        })

    def test_retire_does_not_turn_unexpected_second_refusal_into_success(self):
        harness = fixture.Fixture.__new__(fixture.Fixture)
        harness.mode = 'delta'
        harness.source = Mock()
        harness.source_token = 'private'
        harness.sdk = Mock()
        harness.Plan = Mock()
        harness.backend = Mock()
        harness.backend._capture.side_effect = ValueError('another protected constraint')
        with self.assertRaises(fixture.RetireFailure) as failed:
            harness.retire_source()
        self.assertEqual(failed.exception.detail['code'], 'unexpected-capture-refusal')
        self.assertEqual(failed.exception.detail['completed'][-1], 'sdk-advance')

    def test_host_b_witnesses_survive_rejected_retire_source(self):
        client = Mock()
        process = {'pid': 19, 'start_ticks': 123, 'pid_namespace': 8}
        before = {'counter': 12, 'offset': 12, 'file': 'twelve'}
        receipt = {'checkpoint_id': probe.CAPTURE['checkpoint_id'], 'process': process,
                   'workspace': '/work', 'files': [dict(name=name) for name in ('process', 'layer-00', 'layer-01')]}
        captured = dict(status='captured', plan=probe.CAPTURE, receipt=receipt)
        error = dict(step='envd-exit', code='source-envd-exit-unconfirmed',
                     error='TimeoutExpired', completed=['source-scope-exit'])
        client.call.side_effect = [
            dict(status='ok', before=before, process=process),
            dict(version=1, status='available', runtime=probe.RUNTIME),
            captured,
            dict(status='unknown', retire_failure=error),
        ]
        module = Mock()
        module._size.return_value = probe.BUDGET
        report = {}
        with TemporaryDirectory() as directory, patch.dict(sys.modules, {
            'tools.hot_fanout.checkpoint_material': module,
        }):
            root = Path(directory)
            with self.assertRaisesRegex(ValueError, 'response unavailable'):
                probe.exercise(client, root, report)
            self.assertEqual(report['retire_failure'], error)
            self.assertEqual(report['phase'], 'retire-source')
            for key, expected in (
                ('source_before', dict(plan=probe.CAPTURE, process=process, before=before)),
                ('capture_receipt', captured),
            ):
                evidence = report[key]
                raw = (root / evidence['file']).read_bytes()
                self.assertEqual(json.loads(raw), expected)
                self.assertEqual(evidence['sha256'], hashlib.sha256(raw).hexdigest())

    def test_original_stable_worker_observes_zero_before_advancing_without_a_delta_capture(self):
        harness = fixture.Fixture.__new__(fixture.Fixture)
        harness.mode = 'stable'
        harness.source = Mock()
        harness.source_token = 'private'
        harness.source_before = dict(pid=7, start_ticks=22, nonce='a' * 64, counter=12, offset=12, file='twelve')
        harness.source_after = None
        c = dict(harness.source_before, counter=20, offset=20, file='twenty')
        harness.sdk = Mock(side_effect=[harness.source_before, c])
        harness.linux = Mock()
        harness.delta_reconciliation = Mock()
        plan = Mock()
        plan.wire.return_value = probe.CAPTURE
        self.assertTrue(harness.prove_continuity(plan, harness.source))
        self.assertEqual(harness.advance_stable(), dict(after=c, zero_step=harness.source_before))
        self.assertEqual([call.args[1] for call in harness.sdk.call_args_list], ['observe', 'advance'])
        with patch.object(fixture, 'retire_step') as step:
            step.side_effect = RuntimeError('stop before resource teardown')
            with self.assertRaises(RuntimeError):
                harness.retire_source()
        harness.delta_reconciliation.assert_not_called()


class ColdOnlyTests(unittest.TestCase):
    def test_cold_only_uses_new_runtime_then_import_observe_prepare_and_discard(self):
        from types import SimpleNamespace
        import training_checkpoint_cold_input as cold

        client = Mock()
        runtime = probe.cold_runtime('a' * 32)
        manifest = b'original manifest bytes'
        original = {'pid': 12, 'start_ticks': 22, 'pid_namespace': 33}
        before = dict(pid=4, start_ticks=5, counter=12, offset=12, nonce='d' * 64, file='twelve')
        after = dict(before, counter=13, offset=13)
        paths = [Path('/original/volume.ext4')]
        args = SimpleNamespace(source_manifest_sha256='c' * 64, source_readback_sha256='d' * 64,
                               source_results_sha256='e' * 64)
        calls = []

        def reply(port, request, **_):
            operation = request.get('operation') or request['action']
            calls.append((port, operation))
            if operation == 'cold-ready':
                return dict(status='ok', runtime=runtime)
            if operation == 'checkpoint_probe':
                self.assertEqual(request['runtime'], runtime)
                return dict(version=1, status='available', runtime=runtime)
            plan = request['plan']
            self.assertEqual({key: plan[key] for key in runtime}, runtime)
            self.assertNotEqual(plan['operation_id'], probe.CAPTURE['operation_id'])
            if operation == 'checkpoint_material_observe':
                return dict(status='imported', plan=plan)
            if operation == 'checkpoint_prepare':
                return dict(status='prepared', plan=plan, receipt={
                    'material_sha256': args.source_manifest_sha256, 'process': original})
            if operation == 'observe-restored':
                return dict(status='ok', before=before, after=after)
            self.assertEqual(operation, 'checkpoint_discard')
            return dict(version=1, status='discarded', plan=plan)

        client.call.side_effect = reply
        client.import_b.side_effect = lambda *args: calls.append((770, 'import'))
        report = {}
        with patch.object(cold, 'load', return_value=(runtime, manifest, original, paths, before)):
            probe.exercise_cold(client, args, report)
        self.assertEqual(calls, [(771, 'cold-ready'), (770, 'checkpoint_probe'), (770, 'import'),
                                 (770, 'checkpoint_material_observe'), (770, 'checkpoint_prepare'),
                                 (771, 'observe-restored'), (770, 'checkpoint_discard')])
        self.assertEqual(client.import_b.call_args.args[1:], (manifest, original, paths))
        self.assertNotIn('nonce', json.dumps(report))
        self.assertNotIn('c', report['content'])
        self.assertEqual(report['candidate_cleanup'], 'confirmed')

    def test_wrong_nonce_or_counter_does_not_sign_cold_witness(self):
        b = dict(pid=4, start_ticks=5, counter=12, offset=12, nonce='d' * 64, file='twelve')
        after = dict(b, counter=13, offset=13)
        probe.check_cold_content(b, b, after)
        for changed in (dict(after, nonce='e' * 64), dict(after, offset=20)):
            with self.assertRaisesRegex(ValueError, 'independent B witness'):
                probe.check_cold_content(b, b, changed)

    def test_disk_swap_is_refused_before_reading_guest_contents(self):
        import training_checkpoint_cold_input as cold

        with TemporaryDirectory() as root:
            disk = Path(root) / 'root.ext4'
            disk.touch(mode=0o600)
            files = {'source.path': cold.GUEST_SOURCE.encode(), 'source.stat': b'1:2 0'}
            with patch.object(cold.subprocess, 'run') as run:
                with self.assertRaisesRegex(ValueError, 'device, inode or size'):
                    cold.verify_disk(disk, files)
                run.assert_not_called()
