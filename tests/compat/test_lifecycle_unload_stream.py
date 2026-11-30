"""Resolve stream closure through the actual pinned SDK's exception mapping."""
from pathlib import Path
import sys
import unittest

from connectrpc.code import Code
from connectrpc.errors import ConnectError
from e2b.envd.rpc import handle_rpc_exception_with_health
from e2b.exceptions import TimeoutException

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT), str(ROOT / 'tests/system')]
from lifecycle_unload_connections import interrupted_stream


class UnloadStreamEndTests(unittest.TestCase):
    def mapped(self, raw, sandbox_running=True):
        try:
            raise raw
        except ConnectError as caught:
            try:
                raise handle_rpc_exception_with_health(caught, lambda: sandbox_running)
            except Exception as mapped:
                return mapped

    def test_server_interruption_and_client_deadline_share_sdk_type(self):
        for code, expected in ((Code.CANCELED, 'sdk-reported-interruption'),
                               (Code.UNAVAILABLE, 'sdk-reported-interruption'),
                               (Code.DEADLINE_EXCEEDED, None)):
            with self.subTest(code=code):
                error = self.mapped(ConnectError(code, 'test error'))
                self.assertIsInstance(error, TimeoutException)
                self.assertEqual(interrupted_stream(error), (expected,
                    {'sdk_error': 'TimeoutException', 'rpc_codes': [code.value]}))
        self.assertIsNone(interrupted_stream(TimeoutException('unknown'))[0])

    def test_transport_failure_survives_sdk_health_mapping(self):
        error = ConnectError(Code.UNKNOWN, 'body closed')
        error.__cause__ = ConnectionResetError('transport closed')
        mapped = self.mapped(error, sandbox_running=False)
        self.assertIsInstance(mapped, TimeoutException)
        self.assertEqual(interrupted_stream(mapped)[0], 'transport-closed')

    def test_client_deadline_cannot_be_accepted_through_transport_cause(self):
        error = ConnectError(Code.DEADLINE_EXCEEDED, 'local deadline')
        error.__cause__ = TimeoutError('local deadline')
        self.assertIsNone(interrupted_stream(self.mapped(error))[0])
