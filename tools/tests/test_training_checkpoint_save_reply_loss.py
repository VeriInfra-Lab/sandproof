"""Finite Save gate regression using no host, VM, Redis or actual fault relay."""
from copy import deepcopy
import json
from pathlib import Path
import socket
import sys
import threading
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'tests/system'))
from _save_receipt_barrier import SAVE_PATH, SaveReceiptBarrier
from _internal_fault_relay import allowed_path


class Peer:
    def __init__(self, connection):
        self.connection = connection

    def pending(self):
        return 0

    def fileno(self):
        return self.connection.fileno()


class SaveReceiptGateTests(unittest.TestCase):
    def setUp(self):
        key = dict(deployment='dep', owner='1', window=1, sequence=2)
        node = dict(deployment_id='dep', node_id='host', node_generation=1)
        execution = dict(session='vm', incarnation=1, generation=1, target=dict(kind='original', session='vm'))
        request = dict(protocol_version=1, window=1, sequence=2, action=dict(kind='checkpoint',
            expected=dict(execution=execution, version=2), retention_ms=None))
        accepted = dict(session='vm', key=dict(key, sequence=1), accepted_version=2)
        parent = dict(node=node, session='vm', incarnation=1, operation=accepted['key'], accepted_version=2)
        intent = dict(operation=key, request=request, node=node, checkpoint='B', template_revision='v1',
                      scope='training-whole-root-v1', storage_bytes=32, lifecycle_version=2,
                      checkpoint_expires_at_ms=100000)
        self.call = dict(dispatch=dict(intent=intent, parent=parent), observe=False)
        self.reply = dict(intent=intent, manifest=[1]*32, adoption=[2]*32, reserved_bytes=32, physical_parents=[])
        self.gate = SaveReceiptBarrier(node)
        self.gate.arm(key, request, accepted, time.monotonic()+5)

    def test_original_host_receipt_is_held_then_dropped_and_same_observe_may_deliver(self):
        self.assertFalse(allowed_path(SAVE_PATH))
        outcome = []
        row = self.gate.begin(self.call)
        raw = json.dumps(self.reply).encode()
        first, other = socket.socketpair()
        with first, other:
            def client():
                try:
                    outcome.append(self.gate.adopted(row, self.reply, raw, Peer(first)))
                except Exception as error:
                    outcome.append(error)
            worker = threading.Thread(target=client)
            worker.start()
            try:
                self.assertTrue(self.gate.ready.wait(1))
                self.gate.discard(row['id'])
                self.assertTrue(self.gate.drained.wait(1))
                self.gate.recover()
                observed = self.gate.begin(dict(self.call, observe=True))
                self.assertTrue(self.gate.adopted(observed, self.reply, raw, Peer(first)))
                self.assertEqual(self.gate.snapshot()[0]['forwarded_header_bytes'], 0)
                self.assertEqual(self.gate.snapshot()[0]['forwarded_body_bytes'], 0)
            finally:
                self.gate.cancel()
                worker.join(1)
        self.assertEqual(outcome, [False])

    def test_wrong_key_parent_or_repeat_execute_cannot_arm_an_attempt(self):
        for field in ('operation', 'parent'):
            wrong = deepcopy(self.call)
            if field == 'operation':
                wrong['dispatch']['intent'][field]['sequence'] += 1
            else:
                wrong['dispatch'][field]['operation']['sequence'] += 1
            with self.assertRaises(ValueError):
                self.gate.begin(wrong)
        self.gate.begin(self.call)
        with self.assertRaises(ValueError):
            self.gate.begin(self.call)
        self.assertEqual(len(self.gate.snapshot()), 1)

    def test_closed_peer_and_wrong_adoption_never_signal_true_loss(self):
        row = self.gate.begin(self.call)
        first, other = socket.socketpair()
        other.close()
        with first:
            reply = dict(self.reply, reserved_bytes=33)
            with self.assertRaises(ValueError):
                self.gate.adopted(row, reply, json.dumps(reply).encode(), Peer(first))
            self.assertFalse(self.gate.adopted(row, self.reply, json.dumps(self.reply).encode(), Peer(first)))
        self.assertFalse(self.gate.ready.is_set())
        self.assertEqual(self.gate.snapshot()[0]['disposition'], 'peer_gone')
        with self.assertRaises(ValueError):
            self.gate.discard(row['id'])
