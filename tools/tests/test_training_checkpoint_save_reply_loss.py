"""Finite Save gate regression using no host, VM, Redis or actual fault relay."""
from copy import deepcopy
from email.message import Message
import hashlib
import io
import json
from pathlib import Path
import socket
import sys
from tempfile import TemporaryDirectory
import threading
import time
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'tests/system'))
from _save_receipt_barrier import MATERIAL_FIELDS, SAVE_LIMIT, SAVE_PATH, SaveReceiptBarrier
from training_checkpoint_save_reply_loss_verify import validate_transport
from _internal_fault_relay import allowed_path
from _gate_a_save_config import WHOLE_ROOT_SCOPE
import training_checkpoint_gate_a as gate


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
        material = {field: [i] * 32 for i, field in enumerate(MATERIAL_FIELDS.split(), 3)}
        self.reply = dict(intent=intent, manifest=[1]*32, adoption=[2]*32, reserved_bytes=32,
                          physical_parents=[], whole_root_material=material)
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


    def test_non_product_material_shape_never_arms_loss(self):
        row = self.gate.begin(self.call)
        for bad in (None, {}, dict(self.reply['whole_root_material'], base=[0]*32),
                    dict(self.reply['whole_root_material'], base=[True]*32),
                    dict(self.reply['whole_root_material'], extra=[9]*32)):
            with self.subTest(material=bad), self.assertRaises(ValueError):
                reply = dict(self.reply, whole_root_material=bad)
                self.gate.adopted(row, reply, json.dumps(reply).encode(), None)
        with self.assertRaises(ValueError):
            old = {name: self.reply[name] for name in self.reply if name != 'whole_root_material'}
            self.gate.adopted(row, old, json.dumps(old).encode(), None)
        self.assertFalse(self.gate.ready.is_set())

    def test_forward_preserves_pending_and_bounds_bad_response_diagnostics(self):
        handler = Mock()
        handler._reply.return_value = (10, 4)
        backend = Mock()
        response = backend.getresponse.return_value

        def forward(call, status, raw):
            body = json.dumps(call).encode()
            handler.rfile = io.BytesIO(body)
            handler.headers = Message()
            handler.headers['Content-Length'] = str(len(body))
            response.status = status
            response.read.return_value = raw
            self.gate.forward(handler, lambda: backend)
            response.read.assert_called_with(SAVE_LIMIT + 1)

        forward(self.call, 200, b'null')
        handler._reply.assert_called_once_with(200, [], b'null')
        self.assertEqual(self.gate.snapshot()[0]['disposition'], 'pending')
        observe = dict(self.call, observe=True)
        for status, raw, stage in ((408, b'', 'status'), (200, b' '*(SAVE_LIMIT+1), 'decode'),
                                   (200, b'{}', 'adoption')):
            with self.subTest(stage=stage), self.assertRaises(ValueError):
                forward(observe, status, raw)
            row = self.gate.snapshot()[-1]
            self.assertEqual((row['backend_status'], row['backend_body_bytes'], row['response_failure']),
                             (status, len(raw), stage))
            self.assertNotIn('raw_reply_utf8', row)
        self.assertFalse(self.gate.ready.is_set())
        handler._reply.assert_called_once()

    def test_independent_verifier_binds_wire_material_to_phase2_manifest(self):
        reply = self.reply
        intent = reply['intent']
        material = reply['whole_root_material']
        one_digest = bytes(reply['manifest']).hex()
        identity = dict(device=1, inode=2)
        request = intent['request']
        key = intent['operation']
        acceptance = dict(operation=key)
        view = dict(operation=key)
        plan = dict(physical_parents=[], whole_root_material=material)
        bundle = dict(save=dict(result=view, acceptance=acceptance), whole_root_material=material,
                      adoption=dict(manifest_sha256=one_digest, plan=plan, adopted_bytes=32,
                                    seal=dict(directory=identity)),
                      redis=dict(record=dict(plan={}, progress=dict(disposition=dict(adoption=reply['adoption'])))))
        bound = dict(database_identity=identity, adopted_directory=identity, capture_sha256='3'*64)
        held = dict(bound, attempt_id=1, redis_record=dict(plan={}, progress=dict(state='claimed')),
                    phase=2, manifest_sha256=one_digest, public_ready=False, observed_ns=2)
        public = dict(bound, view=view, same_request=request, same_acceptance=acceptance,
                      same_view=view, different_request_status=409, observed_ns=6)

        def attempt(index, disposition, wire_reply):
            raw = json.dumps(wire_reply)
            return dict(id=index, path=SAVE_PATH, call=dict(self.call, observe=index > 1), backend_status=200,
                        disposition=disposition, reply=wire_reply, raw_reply_utf8=raw,
                        raw_reply_sha256=hashlib.sha256(raw.encode()).hexdigest(),
                        received_ns=index*3-2, resolved_ns=index*2+1, peer_open_at_discard=index == 1,
                        forwarded_header_bytes=0 if index == 1 else 100,
                        forwarded_body_bytes=0 if index == 1 else len(raw))

        first = attempt(1, 'discarded', reply)
        good = attempt(2, 'delivered', reply)
        evidence = dict(operation=key, held=held, public=public, attempts=[first, good])
        self.assertEqual(validate_transport(evidence, bundle, intent), (held, '02'*32, False))
        wrong_material = dict(material, base=[99]*32)
        wrong = attempt(2, 'delivered', dict(reply, whole_root_material=wrong_material))
        with self.assertRaisesRegex(ValueError, 'different original Host adoption reply'):
            validate_transport(dict(evidence, attempts=[first, wrong]), bundle, intent)
        with self.assertRaisesRegex(ValueError, 'differs from the adopted manifest'):
            validate_transport(evidence, dict(bundle, whole_root_material=wrong_material), intent)

    def test_save_current_reads_original_adoption_without_restarting_host(self):
        client = Mock(session='sandbox-1', owner_key='owner', sequence=1, create_acceptance={})
        execution = dict(session=client.session, generation=1)
        checkpoint = dict(checkpoint='saved-a', captured=execution, save_method='physical',
                          scope=WHOLE_ROOT_SCOPE)
        client.read_json.return_value = checkpoint
        view = dict(outcome=dict(state='ready', completion=dict(kind='saved', checkpoint=checkpoint)))
        key = dict(window=1, sequence=2)
        request = {'sequence': 2}
        routes = Mock()
        routes.key.return_value = key
        routes.request.return_value = request
        reconciling = dict(outcome=dict(state='reconciling'))

        def observe(_request, first_reconciling=None):
            if first_reconciling is not None:
                first_reconciling(reconciling)
            return view

        routes.wait.side_effect = observe
        routes.submit.return_value = {'operation': key}

        witness = dict(counter=12, offset=12, file='twelve', pid=100, start_ticks=200)
        source = SimpleNamespace(witness=witness, physical={}, workload=Mock(), sdk=Mock(),
                                 execution=execution, root={}, home_content=None)
        processes = Mock()
        redis = Mock(pid=123)
        redis.poll.return_value = None
        processes.children = {'redis': redis}
        processes.observe.return_value = {'redis': {'start_time_ticks': 42}}
        services = Mock(processes=processes, host_configs=[
            {'inbox': {'node': 'node'}, 'native': {'database': '/protected/host.db'}}],
            center_config={'redis': {}, 'checkpoint_save': {'whole_root_material': {}}})
        store = Mock(last_read={})
        store.matching.return_value = [{}]
        original_connection = object()
        material = {'plan': {}}
        store.host.side_effect = lambda read: read(original_connection)
        fault = Mock(store=store)
        runtime = Mock(services=services, args=SimpleNamespace(gate_a_save_reply_loss=True),
                       whole_root_packages={}, save_reply_loss=fault,
                       scope_profile={'scope': WHOLE_ROOT_SCOPE, 'root': '/protected/checkpoint-materials',
                                      'storage_bytes': 2048}, material_binding={'template': 'original'})
        runtime._host_snapshot.side_effect = AssertionError('offline audit would restart the original host')
        stores = Mock(return_value=store)
        read_adoption = Mock(return_value=material)
        diagnostic = Mock()
        report = {'identity': {'candidate': {'candidate': 'fixture'}}}

        with TemporaryDirectory() as tmp, patch.multiple(
                gate, CheckpointRoutes=Mock(return_value=routes), SaveDiagnostic=Mock(return_value=diagnostic),
                original_running=Mock(return_value={'current_version': 2}), Stores=stores,
                adoption=read_adoption, verify_material_version=Mock(return_value={'reader': 'sealed'}),
                workload_witness=Mock(return_value=witness), match_saved_b=Mock(),
                checked_file=Mock(return_value={'sha256': [4]*32})):
            saved = gate.save_current(runtime, client, source, Path(tmp).resolve(), time.monotonic()+30, report)
            self.assertEqual(json.loads(saved.saved_b.read_bytes())['adoption'], material)
            self.assertIs(saved.store, store)
        self.assertEqual(routes.submit.call_args_list[0], routes.submit.call_args_list[1])
        self.assertEqual(routes.submit.call_count, 2)
        diagnostic.snapshot.assert_called_once_with('first-reconciling', reconciling)
        runtime._host_snapshot.assert_not_called()
        stores.assert_not_called()
        processes.start.assert_not_called()
        processes.stop.assert_not_called()
        fault.arm.assert_called_once_with(client, request, key)
        fault.lose.assert_called_once_with(routes, request, key)
        read_adoption.assert_called_once_with(
            original_connection, Path('/protected/checkpoint-materials'), key, request, checkpoint,
            {'template': 'original', 'storage_bytes': 2048}, export_plan=True)
