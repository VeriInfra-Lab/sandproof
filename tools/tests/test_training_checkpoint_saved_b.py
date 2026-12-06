"""No-KVM tests for binding a public B to the cold consumer and private export."""
from copy import deepcopy
from hashlib import sha256
import io
import json
from pathlib import Path
import sqlite3
import sys
import time
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import MagicMock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'tests/system'))

from _gate_a_saved_b import (
    match_saved_b, verify_cold_workload, verify_files, verify_material_version, workload_witness,
)
from _hot_fanout_config import protected_checkpoint_cold, protected_checkpoint_preparation
from _training_checkpoint_stores import original_redis_read
from training_checkpoint_saved_b_verify import verify_sql
from lifecycle_unload_scenario import PublicUnloadScenario


def evidence():
    operation = dict(deployment='deployment', owner='1', window=1, sequence=2)
    node = dict(deployment_id='deployment', node_id='runtime', node_generation=1)
    source = dict(target=dict(kind='original', session='sandbox-1'),
                  session='sandbox-1', incarnation=1, generation=1)
    action = dict(kind='checkpoint', expected=dict(execution=source, version=1), retention_ms=None)
    request = dict(protocol_version=1, window=1, sequence=2, action=action)
    checkpoint = dict(checkpoint='B', captured=source, save_method='physical',
                      scope='training-workspace', template_revision='workspace')
    view = dict(operation=operation, result_expires_at_ms=45,
                outcome=dict(state='ready', completion=dict(kind='saved', checkpoint=checkpoint)))
    intent = dict(operation=operation, request=request, node=node, checkpoint='B')
    files = [dict(name=name, kind=kind, bytes=len(data), sha256=list(sha256(data).digest()))
             for name, kind, data in [('process', 'process_image', b'process'),
                                      ('layer-00', 'file_layer', b'layer')]]
    plan = dict(operation=operation, checkpoint='B', template_revision='workspace',
                scope='training-workspace', physical_parents=[], files=files, logical_parent=None,
                accepted_request=list(json.dumps(intent).encode()),
                source=dict(node=node, session='sandbox-1', incarnation=1, generation=1,
                            target=dict(kind='root'), capture=2, writer='B'))
    raw = json.dumps(plan)
    digest = sha256(raw.encode()).hexdigest()
    seal = dict(directory=dict(device=2, inode=3), files=[{}, {}])
    adopted = dict(operation=operation, checkpoint='B', manifest_sha256=digest,
                   manifest_utf8=raw, plan=plan, seal=seal, adopted_bytes=12)
    redis_plan = dict(operation=operation, request=request, host=node)
    progress = dict(state='finished', result_expires_at_ms=45,
                    disposition=dict(kind='adopted', manifest=list(bytes.fromhex(digest)),
                                     reserved_bytes=12, physical_parents=[]))
    sdk = dict(pid=12, start_ticks=200, nonce='ab' * 32, counter=12, offset=12, file='twelve')
    bundle = dict(kind='gate-a-public-saved-b-v1', adoption=adopted,
        source=dict(execution=source, sdk=sdk, sdk_after_save=dict(sdk)),
        save=dict(acceptance=dict(operation=operation), request=request, result=view),
        redis=dict(operation=operation, checkpoint='B', result=view, pid=18, start_time_ticks=101,
                   record=dict(plan=redis_plan, progress=progress)))
    return bundle, operation, source, node


class PublicSavedBTests(unittest.TestCase):
    def test_whole_root_version_readback_rejects_other_writer_or_retirement(self):
        key = dict(template_revision='registered',template=[1]*32,scope='training-whole-root-v1',tool=[2]*32)
        material = dict(template=key['template'],tool=key['tool'],writer_runtime=[3]*32,base=[4]*32,
                        mount_rules=[5]*32,capture_policy=[6]*32)
        version = dict(key=key,format='whole_root_v1',verified_readers=[],
                       **{f:material[f] for f in ('writer_runtime','base','mount_rules','capture_policy')})
        with sqlite3.connect(':memory:') as conn:
            conn.execute('CREATE TABLE host_checkpoint_material_version (identity, version, retired)')
            conn.execute('INSERT INTO host_checkpoint_material_version VALUES (?,?,0)',
                         (json.dumps(key,separators=(',',':')).encode(),json.dumps(version).encode()))
            self.assertEqual(verify_material_version(conn,key,material),version)
            with self.assertRaisesRegex(ValueError,'original host whole-root version'):
                verify_material_version(conn,key,dict(material,writer_runtime=[7]*32))
            conn.execute('UPDATE host_checkpoint_material_version SET retired=1')
            with self.assertRaisesRegex(ValueError,'original host whole-root version'):
                verify_material_version(conn,key,material)

    def test_actual_sql_row_and_independent_public_source_are_bound(self):
        bundle, operation, source, node = evidence()
        self.assertEqual(match_saved_b(bundle, operation, source, node)['checkpoint'], 'B')
        adoption = bundle['adoption']
        with TemporaryDirectory() as temp:
            db = Path(temp) / 'controller.db'
            with sqlite3.connect(db) as conn:
                conn.execute('CREATE TABLE host_checkpoint_material '
                             '(checkpoint,operation,plan,digest,reserved_bytes,seal,phase)')
                seal = json.dumps(adoption['seal']).encode()
                conn.execute('INSERT INTO host_checkpoint_material VALUES (?,?,?,?,?,?,?)',
                    ('B', json.dumps(operation), adoption['manifest_utf8'].encode(),
                     bytes.fromhex(adoption['manifest_sha256']), adoption['adopted_bytes'],
                     (len(seal).to_bytes(2, 'big') + seal).ljust(8192, b'\0'), 2))
            db.chmod(0o600)
            verify_sql(db, adoption)
            with sqlite3.connect(db) as conn:
                conn.execute('UPDATE host_checkpoint_material SET operation=?',
                             (json.dumps(dict(operation, sequence=7)),))
            with self.assertRaisesRegex(ValueError, 'SQLite key'):
                verify_sql(db, adoption)

    def test_wrong_save_key_source_node_redis_and_manifest_are_rejected(self):
        bundle, operation, source, node = evidence()
        for reason, expected_key, expected_source, expected_node in (
                ('Save operation', dict(operation, sequence=7), source, node),
                ('Save source', operation, dict(source, incarnation=3), node),
                ('protected node', operation, source, dict(node, node_generation=2))):
            with self.subTest(reason=reason), self.assertRaisesRegex(ValueError, reason):
                match_saved_b(bundle, expected_key, expected_source, expected_node)
        altered = deepcopy(bundle)
        altered['adoption']['manifest_utf8'] += ' '
        with self.assertRaisesRegex(ValueError, 'manifest SHA-256'):
            match_saved_b(altered, operation, source, node)
        altered = deepcopy(bundle)
        altered['redis']['record']['progress']['disposition']['manifest'] = [1] * 32
        with self.assertRaisesRegex(ValueError, 'Redis adoption'):
            match_saved_b(altered, operation, source, node)

    def test_copied_bytes_and_private_sdk_witness(self):
        bundle, _, _, _ = evidence()

        def read_check(path, maximum, *, mode):
            data = path.read_bytes()
            self.assertEqual(path.stat().st_mode & 0o777, mode)
            self.assertLessEqual(len(data), maximum)
            return dict(bytes=len(data), sha256=list(sha256(data).digest()))

        with TemporaryDirectory() as temp, patch('_gate_a_saved_b.checked_file', side_effect=read_check):
            files = Path(temp)
            for i, data in enumerate((b'process', b'layer')):
                path = files / str(i)
                path.write_bytes(data)
                path.chmod(0o400)
            verify_files(bundle, files, original=False)
            (files / '1').chmod(0o600)
            (files / '1').write_bytes(b'other')
            (files / '1').chmod(0o400)
            with self.assertRaisesRegex(ValueError, 'material SHA-256'):
                verify_files(bundle, files, original=False)
        exact = bundle['source']['sdk']
        self.assertEqual(workload_witness(exact, 12), exact)
        for wrong in (dict(exact, offset=13), dict(exact, nonce='bad'), dict(exact, pid=True)):
            with self.assertRaisesRegex(ValueError, 'SDK worker'):
                workload_witness(wrong, 12)

    def test_scoped_cold_identity_continues_b_even_with_reused_guest_pid_and_initial_incarnation(self):
        bundle, operation, source, _ = evidence()
        operation = dict(operation, sequence=3)
        execution = dict(target=dict(kind='branch', branch='branch-1'),
                         session='sandbox-2', incarnation=1, generation=1)

        def carrier(session, vm, pid, owner):
            return dict(session=session, local=dict(sandbox=vm, owner=owner),
                        context=dict(position=0, binding=dict(vm=vm, sandbox=vm, owner=owner)),
                        source=dict(boot_id='host-boot', resource_id=f'vm-{vm}',
                                    pid=pid, start_time_ticks=101))

        parent = bundle['source']['physical'] = carrier(source['session'], 1, 11, 1)
        child = carrier(execution['session'], 2, 22, 2)
        before = bundle['source']['sdk']
        view = dict(operation=operation, outcome=dict(state='ready',
                    completion=dict(kind='forked', branches=[dict(execution=execution)])))
        witness = dict(operation=operation, execution=execution, carrier=child, old_data_http=401,
                       before=before, after=dict(before, counter=13, offset=13))
        verify_cold_workload(witness, bundle, view, slots=2)
        verify_cold_workload(dict(witness, carrier=carrier(execution['session'], 2, 22, 1)),
                             bundle, view, slots=2)
        for field, different in (('owner', '2'), ('deployment', 'foreign')):
            mistaken = dict(operation, **{field: different})
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, 'original public owner'):
                verify_cold_workload(dict(witness, operation=mistaken), bundle,
                                     dict(view, operation=mistaken), slots=2)
        for field in ('owner', 'sandbox'):
            invalid_parent = deepcopy(bundle)
            invalid_parent['source']['physical']['context']['binding'][field] += 1
            with self.subTest(older=field), self.assertRaisesRegex(ValueError, 'fresh VMM'):
                verify_cold_workload(witness, invalid_parent, view, slots=2)
            invalid_child = deepcopy(witness)
            invalid_child['carrier']['context']['binding'][field] += 1
            with self.subTest(newer=field), self.assertRaisesRegex(ValueError, 'fresh VMM'):
                verify_cold_workload(invalid_child, bundle, view, slots=2)
        stale = dict(child, source=dict(child['source'], pid=11))
        with self.assertRaisesRegex(ValueError, 'fresh VMM'):
            verify_cold_workload(dict(witness, carrier=stale), bundle, view, slots=2)
        for bad, reason in (
                (dict(witness, operation=dict(operation, sequence=8)), 'original branch'),
                (dict(witness, old_data_http=200), 'revoked parent credential'),
                (dict(witness, carrier=parent), 'fresh VMM'),
                (dict(witness, after=dict(witness['after'], nonce='cd' * 32)), 'original B process'),
                (dict(witness, after=dict(witness['after'], start_ticks=299)), 'original B process'),
                (dict(witness, before=dict(before, pid=23),
                      after=dict(witness['after'], pid=23)), 'original B process'),
                (dict(witness, after=dict(witness['after'], offset=12)), 'FD offset')):
            with self.subTest(reason=reason), self.assertRaisesRegex(ValueError, reason):
                verify_cold_workload(bad, bundle, view, slots=2)
        execution['session'] = source['session']
        with self.assertRaisesRegex(ValueError, 'fresh scoped branch'):
            verify_cold_workload(witness, bundle, view, slots=2)

    def test_stock_sdk_connect_is_used_for_branch_access_and_revocation(self):
        url = 'http://127.0.0.1:43210'
        client = PublicUnloadScenario(url, 'owner-key', 'foreign-key', 'deployment', time.monotonic() + 60)
        branch = 'branch-from-original-ready-0'
        sdk = SimpleNamespace(sandbox_id=branch, _envd_access_token='branch-credential')
        connect = MagicMock(return_value=sdk)

        class SandboxNotFoundException(Exception):
            pass

        modules = {'e2b': SimpleNamespace(Sandbox=SimpleNamespace(connect=connect)),
                   'e2b.exceptions': SimpleNamespace(SandboxNotFoundException=SandboxNotFoundException)}
        with (patch.dict(sys.modules, modules),
              patch('importlib.metadata.version', return_value='2.51.0'),
              patch.object(client, '_sdk_target', side_effect=AssertionError('ordinary SDK detail used'))):
            self.assertIs(client.sdk_branch(branch), sdk)
            connect.assert_called_once_with(branch, api_url=url, sandbox_url=url, api_key='owner-key',
                                            domain='example.invalid', retries=0, request_timeout=30)
            with self.assertRaisesRegex(ValueError, 'closed branch still accepts'):
                client.confirm_sdk_branch_closed(branch)
            connect.side_effect = SandboxNotFoundException
            client.confirm_sdk_branch_closed(branch)
            self.assertEqual(client.last_http_status, dict(expected=404, actual=404))
            connect.side_effect = TimeoutError
            with self.assertRaises(TimeoutError):
                client.confirm_sdk_branch_closed(branch)

    def test_cold_enables_registration_for_two_retained_sessions_and_explicit_slots(self):
        staged = dict(revision='workspace', resources=dict(cpu_count=2, host_memory_bytes=200, disk_bytes=300))
        center = dict(bounds=dict(max_sandboxes=2), templates=dict(templates=[staged]),
                      checkpoint_save=dict(revision=staged['revision']))
        host = dict(checkpoint_save=dict(template=[9] * 32, root='/private/material', stream_timeout_ms=90000),
                    inbox=dict(max_sessions=2), native=dict(bounded_host=dict(maintenance=dict(max_host_slots=1))))
        deadlines = dict(startup_timeout_ms=120000, timeout_ms=200000, max_lifetime_ms=240000)
        wrong = deepcopy(host)
        wrong['inbox']['max_sessions'] = 1
        with self.assertRaisesRegex(ValueError, 'matching retained session bounds'):
            protected_checkpoint_cold(center, [wrong], deadlines)
        gate_b_center, gate_b_host = deepcopy(center), deepcopy(host)
        gate_b_host['native']['bounded_host']['maintenance']['max_host_slots'] = 2
        protected_checkpoint_cold(gate_b_center, [gate_b_host], deadlines)
        self.assertEqual(gate_b_center['checkpoint_save']['historical_fork']['trust_domain'], 'gate-b-cold')
        gate_b_host['native']['bounded_host']['maintenance']['max_host_slots'] = 3
        with self.assertRaisesRegex(ValueError, 'one or two physical slots'):
            protected_checkpoint_cold(deepcopy(center), [gate_b_host], deadlines)
        restore_host = deepcopy(host)
        protected_checkpoint_preparation([restore_host])
        self.assertEqual(restore_host['checkpoint_preparation'], dict(root='/private/material', stream_timeout_ms=90000))
        self.assertNotIn('historical_fork', restore_host['checkpoint_save'])
        with self.assertRaisesRegex(ValueError, 'refusing to replace'):
            protected_checkpoint_preparation([restore_host])
        protected_checkpoint_cold(center, [host], deadlines)
        self.assertEqual(center['checkpoint_save']['historical_fork']['cold_create']['template_digest'], [9] * 32)
        self.assertEqual(host['checkpoint_preparation']['root'], host['checkpoint_save']['root'])
        self.assertIs(host['checkpoint_save']['historical_fork'], True)

    def test_direct_redis_uses_original_hash_read_and_bounded_payload(self):
        address = ('127.0.0.1', 1234)
        key = 'sandproof:authority:deployment'
        transport = MagicMock()
        connection = transport.__enter__.return_value
        input_stream = connection.makefile.return_value
        preface = b'+OK\r\n*3\r\n:0\r\n$2\r\n42\r\n'
        input_stream.__enter__.return_value = io.BytesIO(preface+b'$7\r\n{"b":1}\r\n')
        with patch('_training_checkpoint_stores.socket.create_connection', return_value=transport) as connect:
            parsed, observation = original_redis_read(address, 'fixture', key, 64, 1)
        self.assertEqual(parsed, {'b': 1})
        self.assertEqual(observation['format'], 11)
        self.assertEqual(observation['revision'], 42)
        self.assertEqual(observation['sha256'], sha256(b'{"b":1}').hexdigest())
        connect.assert_called_once_with(address, timeout=1)
        sent, = connection.sendall.call_args.args
        self.assertIn(b'$7\r\nEVAL_RO\r\n', sent)
        self.assertIn(b"redis.call('HGET', KEYS[1], 'payload')", sent)
        self.assertTrue(sent.endswith(b'$30\r\nsandproof:authority:deployment\r\n$10\r\ndeployment\r\n$2\r\n11\r\n$2\r\n64\r\n'))
        for frame, failure in ((b'-ERR\r\n', 'authentication'),
                               (b'+OK\r\n*1\r\n:3\r\n', 'hash rejected'),
                               (preface+b'$-1\r\n', 'bulk reply'),
                               (preface+b'$100\r\n', 'exceeds'),
                               (preface+b'$7\r\n{}', 'incomplete'),
                               (preface.replace(b'42', b'01')+b'$7\r\n{"b":1}\r\n', 'revision')):
            input_stream.__enter__.return_value = io.BytesIO(frame)
            with patch('_training_checkpoint_stores.socket.create_connection', return_value=transport):
                with self.assertRaisesRegex(ValueError, failure):
                    original_redis_read(address, 'fixture', key, 64, 1)
