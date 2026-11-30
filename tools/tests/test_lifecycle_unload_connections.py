"""Controlled stream and pidfd observations for the Unload replay witness."""
from pathlib import Path
import sys
import time
from types import SimpleNamespace as NS
import unittest
from unittest.mock import Mock, call, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'tests/system'))
import lifecycle_unload_connections as connections


class StreamTests(unittest.TestCase):
    def setUp(self):
        witness = dict(pid=1, start_time_ticks=2, counter=3, metadata_generation=1,
                       nonce='a' * 64, activation_nonce='b' * 64)
        client = NS(deadline=time.monotonic() + 60, witness=witness,
                    witness_command=Mock(return_value=witness))
        runtime = NS(services=NS(native_pools=[{}]))
        self.stream = connections.OriginalCommandStream(runtime, client, {}, client.deadline, {})
        self.stream.pidfd = 11
        self.stream.marker = 'original-marker'
        self.stream.route = {'process': {'pid': 12}}
        self.nonce = 'c' * 32
        self.marker = 'sandproof-stream:' + self.nonce + '\n'

    def test_fresh_challenge_is_read_on_existing_iterator_even_if_split(self):
        self.stream.events = iter([(self.marker[:20], None, None), (self.marker[20:], None, None)])
        with (patch.object(connections, 'pidfd_exited', return_value=False) as exited,
              patch.object(connections, 'original_json', return_value=self.stream.route),
              patch.object(connections.secrets, 'token_hex', return_value=self.nonce)):
            self.stream.progress('after-replay')
        self.stream.client.witness_command.assert_called_once_with(None, 'emit:' + self.nonce)
        self.assertEqual(exited.call_count, 2)
        self.assertEqual(self.stream.report['progress'][0]['stage'], 'after-replay')

    def test_correct_payload_does_not_hide_original_relay_replaced_by_reconnect(self):
        for fault in ('pidfd-exit', 'reused-marker'):
            with self.subTest(fault=fault):
                self.stream.events = iter([(self.marker, None, None)])
                live = [False, fault == 'pidfd-exit']
                routes = [self.stream.route, {'process': {'pid': 13}}]
                with (patch.object(connections, 'pidfd_exited', side_effect=live),
                      patch.object(connections, 'original_json', side_effect=routes),
                      patch.object(connections.secrets, 'token_hex', return_value=self.nonce)):
                    with self.assertRaisesRegex(ValueError, 'original command relay exited or changed'):
                        self.stream.progress('after-replay')
                self.assertNotIn('progress', self.stream.report)

    def test_old_buffered_output_cannot_substitute_for_post_replay_challenge(self):
        self.stream.events = iter([('sandproof-stream:' + 'a' * 32 + '\n', None, None)])
        with (patch.object(connections, 'pidfd_exited', return_value=False),
              patch.object(connections, 'original_json', return_value=self.stream.route),
              patch.object(connections.secrets, 'token_hex', return_value=self.nonce)):
            with self.assertRaisesRegex(ValueError, 'fresh challenge in order'):
                self.stream.progress('after-replay')
        self.assertNotIn('progress', self.stream.report)

    def test_expired_scenario_does_not_attribute_termination_to_unload(self):
        self.stream.deadline = time.monotonic() - 1
        with patch.object(connections, 'pidfd_exited') as exited:
            with self.assertRaises(TimeoutError):
                self.stream.observe_revoked()
        exited.assert_not_called()


class UnloadSequenceTests(unittest.TestCase):
    def test_keeps_both_original_streams_until_after_replay_then_closes_only_target(self):
        events = Mock()
        running = {'current_version': 3}
        peer_running = {'current_version': 1}
        request = {'window': 1, 'sequence': 2, 'expected_version': 1}
        old_reply = {'key': {'sequence': 2}, 'accepted_version': 2}
        new_reply = {'key': {'sequence': 4}, 'accepted_version': 4}
        deadline = time.monotonic() + 60
        future_ms = time.time_ns() // 1_000_000 + 60_000
        client = NS(session='target', deadline=deadline, unload_request=request,
                    unload_acceptance=old_reply, owner_key='private-test', step=Mock(),
                    path=lambda: '/target', query=lambda: running, read_json=events.replay,
                    call=events.altered, unload=events.unload)
        control = NS(session='peer', query=lambda: peer_running)
        events.replay.return_value = old_reply
        events.altered.return_value = (409, b'')
        events.unload.return_value = new_reply
        streams = [
            NS(client=owner, route={'process': index}, marker=f'marker-{index}',
               report={'owner': index}, running={'lifetime': {'end_at_ms': future_ms}},
               open=getattr(events, name + '_open'), progress=getattr(events, name + '_progress'),
               observe_revoked=getattr(events, name + '_observe_revoked'))
            for index, (name, owner) in enumerate((('target', client), ('peer', control)))
        ]
        process = NS(pid=1, poll=lambda: None)
        services = NS(native_pools=[{}], host_configs=[{}], processes=NS(
            children={name: process for name in ('host-0', 'center', 'redis')}))
        runtime = NS(services=services, arm_data_drain=events.arm, lease=NS(identity='test-only'))
        drain = NS(_hold_original_route=events.hold, wait_held=events.wait_held,
                   _release_relay=events.release, _relay_control={}, report={})
        with (patch.object(connections, 'OriginalCommandStream', side_effect=streams),
              patch.object(connections, 'InflightDataDrain', return_value=drain)):
            probe = connections.UnloadConnections(runtime, client, streams[0].running,
                control, streams[1].running, {})
            probe.observe(running, peer_running)
        self.assertEqual(events.mock_calls, [
            call.arm(deadline), call.target_open(), call.peer_open(),
            call.target_progress('before-replay'), call.peer_progress('before-replay'),
            call.replay('POST', '/target/unload', key='private-test', body=request, status=202),
            call.target_progress('after-replay'), call.peer_progress('after-replay'),
            call.altered('POST', '/target/unload', key='private-test',
                         body=dict(request, expected_version=3)),
            call.target_progress('after-altered-replay'), call.peer_progress('after-altered-replay'),
            call.hold(), call.unload(running), call.wait_held(new_reply), call.release(),
            call.peer_progress('after-current-unload'), call.target_observe_revoked(),
        ])
        self.assertEqual(drain.marker, 'marker-0')
        self.assertEqual(drain.route, streams[0].route)
        self.assertTrue(drain.report['completed'])


if __name__ == '__main__':
    unittest.main()
