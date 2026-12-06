"""No-KVM regression for the protected Save setup and material readback."""
import errno
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import sys
from tempfile import TemporaryDirectory
import time
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch
from urllib.error import URLError

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tests/system'))

from _gate_a_save_diagnostic import host_events, host_rows
from _gate_a_startup_evidence import ready_host_log
from _gate_a_save_config import LIMIT_FIELDS, WHOLE_ROOT_SCOPE, checkpoint_geometry, validate_profile
from _hot_fanout_config import protected_checkpoint_save
from _training_checkpoint_routes import CheckpointRoutes, original_running
from lifecycle_unload_scenario import PREFIX, PublicStatusMismatch, PublicUnloadScenario
import training_checkpoint_gate_a as gate


def profile(root):
    return dict(scope='training-workspace', workload='b' * 32, storage_bytes=2048,
                limits=dict.fromkeys(LIMIT_FIELDS, 4096), root=str(root),
                tool_sha256='02' * 32,
                max_checkpoints=1, max_bytes=2048, stream_timeout_ms=1000)


class GateATests(unittest.TestCase):
    def test_gate_c_retirement_retries_only_unavailable_original_read(self):
        client = PublicUnloadScenario("http://127.0.0.1:1234", "owner", "foreign", "deployment",
                                      time.monotonic() + 10)
        client.session, client.window, client.sequence = "sandbox-1", 1, 5
        acceptance = dict(session=client.session, key=dict(client.key(5), window=2), accepted_version=5)
        client.current_acceptance = acceptance
        view = dict(session=client.session, operation=acceptance['key'], current_version=5,
                    phase='running', unload_outcome=None, create_refusal=None)
        runtime = Mock()
        saved = SimpleNamespace(client=client)
        report = {}
        with patch.object(client, 'query', side_effect=[PublicStatusMismatch(503, 200), view]) as query, \
                patch.object(client, 'destroy') as destroy, patch.object(client, 'wait_cleaned'), \
                patch('_training_checkpoint_routes.time.sleep') as sleep:
            gate.retire_parent(runtime, saved, client.deadline, report, retry_unavailable=True)
            self.assertEqual(query.call_count, 2)
            sleep.assert_called_once_with(.1)
            destroy.assert_called_once_with(view)
        self.assertEqual(client.current_acceptance, acceptance)
        self.assertEqual(client.sequence, 5)
        self.assertEqual(report['pre_destroy_running'], view)
        self.assertEqual(report['destroy'], runtime.destroy_evidence.return_value)

        for status, retry in ((503, False), (409, True)):
            with self.subTest(status=status, retry=retry), \
                    patch.object(client, 'query', side_effect=PublicStatusMismatch(status, 200)) as query, \
                    patch.object(client, 'destroy') as destroy, self.assertRaises(PublicStatusMismatch):
                gate.retire_parent(runtime, saved, client.deadline, {}, retry_unavailable=retry)
                query.assert_called_once_with()
                destroy.assert_not_called()
        unrelated = dict(view, operation=dict(view['operation'], sequence=6))
        with patch.object(client, 'query', return_value=unrelated), \
                patch.object(client, 'destroy') as destroy, self.assertRaisesRegex(ValueError, 'lifecycle change'):
            gate.retire_parent(runtime, saved, client.deadline, {}, retry_unavailable=True)
            destroy.assert_not_called()
        with patch.object(client, 'query', side_effect=PublicStatusMismatch(503, 200)), \
                patch.object(client, 'remaining', side_effect=TimeoutError), \
                patch.object(client, 'destroy') as destroy, self.assertRaises(TimeoutError):
            gate.retire_parent(runtime, saved, client.deadline, {}, retry_unavailable=True)
            destroy.assert_not_called()

    def test_save_current_reads_and_persists_whole_root_home_content(self):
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
        routes.wait.return_value = view
        routes.submit.return_value = {'operation': key}

        content = 'ABC generation A'
        sdk = Mock()
        sdk.commands.run.return_value = SimpleNamespace(exit_code=0, stdout=content)
        sdk.files.read.return_value = content
        witness = dict(counter=12, offset=12, file='twelve', pid=100, start_ticks=200)
        source = SimpleNamespace(witness=witness, physical={}, workload=Mock(), sdk=sdk, execution=execution,
                                 root={'home_content': content}, home_content=content)
        processes = Mock()
        redis = Mock(pid=123)
        redis.poll.return_value = None
        processes.children = {'redis': redis}
        processes.observe.return_value = {'redis': {'start_time_ticks': 42}}
        services = Mock(processes=processes, host_configs=[
            {'inbox': {'node': 'node'}, 'native': {'database': '/protected/host.db'}}],
            center_config={'redis': {}, 'checkpoint_save': {'whole_root_material': {}}})
        runtime = Mock(services=services, args=SimpleNamespace(), whole_root_packages={},
                       scope_profile={'scope': WHOLE_ROOT_SCOPE})
        runtime._host_snapshot.return_value = {'plan': {}}
        store = Mock(last_read={})
        store.matching.return_value = [{}]
        store.host.return_value = {'reader': 'sealed'}
        report = {'identity': {'candidate': {'candidate': 'fixture'}}}

        # The formal launcher owns its receipts as root. Here the test owns the file.
        def receipt_digest(path, limit):
            raw = path.read_bytes()
            self.assertLessEqual(len(raw), limit)
            return {'sha256': list(hashlib.sha256(raw).digest())}

        with TemporaryDirectory() as tmp, patch.multiple(
                gate, CheckpointRoutes=Mock(return_value=routes), SaveDiagnostic=Mock(),
                original_running=Mock(return_value={'current_version': 2}), Stores=Mock(return_value=store),
                workload_witness=Mock(return_value=witness), match_saved_b=Mock(), checked_file=receipt_digest):
            output = Path(tmp).resolve()
            saved = gate.save_current(runtime, client, source, output, time.monotonic()+30, report)
            raw = saved.saved_b.read_bytes()
        durable = json.loads(raw)
        self.assertEqual(report['saved_b_sha256'], hashlib.sha256(raw).hexdigest())
        self.assertEqual(durable['source']['home_content'], content)
        self.assertEqual(durable['source']['sdk_after_save'], witness)
        self.assertEqual(durable['whole_root_version'], {'reader': 'sealed'})
        sdk.commands.run.assert_called_once()
        sdk.files.read.assert_called_once()
        self.assertEqual(routes.submit.call_args_list[0], routes.submit.call_args_list[1])
        self.assertEqual(routes.submit.call_count, 2)

    def test_first_save_reconciling_observes_only_the_original_read(self):
        client = PublicUnloadScenario('http://127.0.0.1:1234', 'owner', 'foreign', 'deployment',
                                      time.monotonic() + 10)
        client.window = 1
        routes = CheckpointRoutes(client)
        request = routes.request(2, dict(kind='checkpoint'))
        key = routes.key(request)
        states = [dict(operation=key, outcome=dict(state=state))
                  for state in ('pending', 'reconciling', 'reconciling', 'ready')]
        seen = []
        with patch.object(client, 'read_json', side_effect=states) as read:
            self.assertEqual(routes.wait(request, first_reconciling=seen.append), states[-1])
        self.assertEqual(seen, [states[1]])
        self.assertEqual([call.args for call in read.call_args_list], [('GET', routes.query_path(request))] * 4)

    def test_save_diagnostic_correlates_original_log_inode_and_capture_request(self):
        key = dict(deployment='deployment', owner='owner', window=1, sequence=2)
        request = dict(protocol_version=1, window=1, sequence=2, action=dict(kind='checkpoint'))
        with TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            log = root/'host-0.log'
            log.write_text('before Save\n')
            start = ready_host_log(root)
            event = dict(operation=key, stage='host-version-bind', status='error')
            with log.open('a') as output:
                output.write('checkpoint_save_diagnostic '+json.dumps(event)+'\n')
                output.write('checkpoint_save_diagnostic '+json.dumps(dict(event, operation=dict(key, sequence=9)))+'\n')
            self.assertEqual(host_events(log, start, key)['events'], [event])
            log.rename(root/'old.log')
            log.write_text('another process\n')
            self.assertEqual(host_events(log, start, key), dict(unavailable='original_log_replaced'))

            db = root/'controller.db'
            with sqlite3.connect(db) as conn:
                conn.executescript("""
                    CREATE TABLE host_checkpoint_capture (operation BLOB PRIMARY KEY,intent BLOB,budget INTEGER);
                    CREATE TABLE host_checkpoint_material (operation BLOB PRIMARY KEY,checkpoint TEXT,digest BLOB,
                                                          reserved_bytes INTEGER,phase INTEGER);
                    CREATE TABLE host_checkpoint_material_failed (operation BLOB PRIMARY KEY,checkpoint TEXT,digest BLOB);
                    CREATE TABLE host_checkpoint_capture_release (operation BLOB PRIMARY KEY);
                """)
                conn.execute('INSERT INTO host_checkpoint_capture VALUES (?,?,?)',
                             (json.dumps(key, separators=(',', ':')).encode(),
                              json.dumps(dict(operation=key, request=request)).encode(), 2048))
            db.chmod(0o600)
            rows = host_rows(db, key, request)
            self.assertEqual(rows['capture']['budget'], 2048)
            self.assertNotIn('material', rows)
            self.assertFalse(rows['released'])
            with self.assertRaisesRegex(ValueError, 'different Save'):
                host_rows(db, key, dict(request, sequence=3))

    def test_stock_renewal_updates_save_and_destroy_without_consuming_public_sequence(self):
        client = PublicUnloadScenario('http://127.0.0.1:1234', 'owner', 'foreign', 'deployment',
                                      time.monotonic() + 30)
        client.session, client.window, client.sequence = 'sandbox-1', 1, 1
        client.create_acceptance = dict(session=client.session, key=client.key(1), accepted_version=1)
        client.current_acceptance = client.create_acceptance
        view = dict(session=client.session, operation=dict(client.key(2), window=2), current_version=2,
                    phase='running', unload_outcome=None, create_refusal=None)
        accept_destroy = dict(session=client.session, key=client.key(3), accepted_version=3)
        with patch.object(client, 'read_json', side_effect=[view, view, accept_destroy]) as read:
            original_running(client, after_sdk_connect=True)
            current = original_running(client)
            routes = CheckpointRoutes(client)
            client.sequence += 1
            save = routes.request(client.sequence, dict(kind='checkpoint', expected=dict(
                execution=dict(session=client.session, generation=1), version=current['current_version'])))
            self.assertEqual(routes.key(save), client.key(2))
            self.assertEqual(save['action']['expected']['version'], 2)
            self.assertEqual(client.destroy(current), accept_destroy)
        self.assertEqual(client.create_acceptance['accepted_version'], 1)
        self.assertEqual(client.destroy_request, dict(window=1, sequence=3, expected_version=2))
        self.assertEqual(routes.request(client.sequence + 1, dict(kind='fork'))['sequence'], 4)
        self.assertEqual([call.args[:2] for call in read.call_args_list], [
            ('GET', client.path()), ('GET', client.path()), ('POST', client.path() + '/destroy')])
        for refusal in (PublicStatusMismatch(409, 202), PublicStatusMismatch(500, 202), URLError('lost reply')):
            with self.subTest(refusal=refusal):
                with patch.object(client, 'read_json', side_effect=refusal) as reject:
                    with self.assertRaises(type(refusal)):
                        routes.submit(save)
                    reject.assert_called_once_with('POST', PREFIX + '/checkpoint-operations', key='owner',
                                                   body=save, status=202)

    def test_sdk_renew_sequences_are_ordered_only_within_the_same_window(self):
        client = PublicUnloadScenario('http://127.0.0.1:1234', 'owner', 'foreign', 'deployment',
                                      time.monotonic() + 30)
        client.session, client.window, client.sequence = 'sandbox-1', 1, 8
        explicit = dict(session=client.session, key=client.key(8), accepted_version=4)
        renewed = dict(explicit, key=dict(client.key(5), window=2), accepted_version=5)
        view = dict(session=client.session, operation=renewed['key'], current_version=5,
                    phase='running', unload_outcome=None, create_refusal=None)
        client.current_acceptance = explicit
        with patch.object(client, 'query', return_value=view):
            self.assertEqual(original_running(client, after_sdk_connect=True), view)
        self.assertEqual(client.current_acceptance, renewed)
        self.assertEqual((client.window, client.sequence), (1, 8))

        second = dict(view, current_version=6, operation=dict(renewed['key'], sequence=6))
        for changed in (dict(second, operation=dict(renewed['key'], sequence=4)),
                        dict(second, operation=renewed['key']),
                        dict(second, operation=dict(second['operation'], window=3)),
                        dict(second, operation=dict(second['operation'], owner='other')),
                        dict(second, operation=dict(second['operation'], deployment='other')),
                        dict(second, operation=dict(second['operation'], sequence=False)),
                        dict(view, current_version=4, operation=explicit['key'])):
            with self.subTest(changed=changed), patch.object(client, 'query', return_value=changed):
                with self.assertRaises(ValueError):
                    original_running(client, after_sdk_connect=True)
                self.assertEqual(client.current_acceptance, renewed)
        with patch.object(client, 'query', return_value=second):
            self.assertEqual(original_running(client, after_sdk_connect=True), second)
            self.assertEqual(original_running(client), second)

    def test_pre_save_readback_refuses_unexpected_renewal_or_source_change(self):
        client = PublicUnloadScenario('http://127.0.0.1:1234', 'owner', 'foreign', 'deployment',
                                      time.monotonic() + 30)
        client.session, client.window, client.sequence = 'sandbox-1', 1, 1
        original = client.current_acceptance = dict(session=client.session, key=client.key(1), accepted_version=1)
        view = dict(session=client.session, operation=dict(client.key(2), window=2), current_version=2,
                    phase='running', unload_outcome=None, create_refusal=None)
        for changed, allow in ((view, False), (dict(view, current_version=3), True),
                               (dict(view, operation=client.key(2)), True),
                               (dict(view, operation=dict(view['operation'], owner='foreign')), True),
                               (dict(view, session='other'), True), (dict(view, phase='renewing'), True)):
            with self.subTest(changed=changed, allow=allow):
                with patch.object(client, 'query', return_value=changed):
                    with self.assertRaises(ValueError):
                        original_running(client, after_sdk_connect=allow)
                self.assertEqual(client.current_acceptance, original)
                self.assertEqual((client.window, client.sequence), (1, 1))

    def test_one_original_registration_preserves_distinct_descriptor_digests(self):
        descriptor = dict(template_id='training', revision='b', owner=1)
        center = dict(bind='127.0.0.1:1234', deployment_id='deployment',
                      templates={'templates': [descriptor]}, credentials=[{'tenant': 1}],
                      tenants=[{'tenant': '1'}], branching={'template_revisions': ['training-b']},
                      template_registrations=[dict(template_id='training', revision='training-b')])
        pin = dict(checkpoint_id='original-pin', descriptor_digest=[3] * 32)
        host = dict(native=dict(namespace='0123456789abcdef', hot_fanout=dict(template=pin)),
                    inbox=dict(node=dict(deployment_id='deployment')))
        approved = validate_profile(profile('/test/checkpoint-materials'))
        with patch('_hot_fanout_config.descriptor_digest', return_value=bytes([4] * 32)) as digest:
            with self.assertRaisesRegex(ValueError, 'fresh isolated'):
                protected_checkpoint_save(dict(center, deployment_id='foreign'), [host], approved)
            protected_checkpoint_save(center, [host], approved)
            digest.assert_called_once_with(descriptor)
        self.assertEqual(center['checkpoint_save']['isolated_validation'],
                         dict(deployment='deployment', tenant=1, descriptor_digest=[4] * 32))
        self.assertEqual(host['checkpoint_save']['isolated_validation'], center['checkpoint_save']['isolated_validation'])
        self.assertEqual(host['checkpoint_save']['local_descriptor_digest'], [3] * 32)
        self.assertEqual(host['checkpoint_save']['native_pin'], 'original-pin')
        self.assertEqual(host['checkpoint_save']['template'], [4] * 32)
        self.assertEqual(host['checkpoint_save']['tool'], [2] * 32)
        self.assertNotIn('runtime', host['checkpoint_save'])
        self.assertIs(pin['checkpoint_bootstrap'], True)
        self.assertEqual(pin['checkpoint_scope'], approved['scope'])

    def test_whole_root_quota_and_scope_are_derived_from_the_registered_donor(self):
        mib = 1024**2
        whole = dict(scope=WHOLE_ROOT_SCOPE, mount_policy=WHOLE_ROOT_SCOPE, workspace='/',
                     filesystem='ext4-overlayfs-full-v1', file_layer_bytes=1536 * mib, process_bytes=64 * mib)
        binding = dict(template_id='wholecheckpoint', revision='stable-memcg-v1')
        self.assertEqual(checkpoint_geometry(dict(binding=binding, whole_root=whole)),
                         (WHOLE_ROOT_SCOPE, 1600 * mib, 3200 * mib))
        legacy = dict(template_id='workcheckpoint', revision='memcg-work-mode-v1')
        self.assertEqual(checkpoint_geometry(dict(binding=legacy)), ('training-workspace', 128 * mib, 256 * mib))
        with self.assertRaisesRegex(ValueError, 'registered donor'):
            checkpoint_geometry(dict(binding=legacy, whole_root=whole))
        for scope in ('whole-root', 'whole-root-v1', 'training-workspace'):
            with self.subTest(scope=scope), self.assertRaisesRegex(ValueError, 'material geometry'):
                checkpoint_geometry(dict(binding=binding, whole_root=dict(whole, scope=scope)))
        with self.assertRaisesRegex(ValueError, 'material geometry'):
            checkpoint_geometry(dict(binding=binding, whole_root=dict(whole, file_layer_bytes=16384)))
        whole_profile = dict(profile('/test/checkpoint-materials'), scope=WHOLE_ROOT_SCOPE)
        validate_profile(whole_profile, expected_scope=WHOLE_ROOT_SCOPE)
        with self.assertRaisesRegex(ValueError, 'scope'):
            validate_profile(whole_profile)

    def test_publication_requires_exact_adopted_sql_original_and_sealed_files(self):
        self.check_publication_target({'kind': 'original', 'session': 'session'}, {'kind': 'root'})

    def test_branch_publication_requires_the_adopted_branch(self):
        self.check_publication_target({'kind': 'branch', 'branch': 'branch-a'},
                                      {'kind': 'branch', 'sandbox': 'branch-a'})

    def check_publication_target(self, target, material_target):
        with TemporaryDirectory() as temp, sqlite3.connect(':memory:') as conn:
            root = Path(temp)
            approved = dict(profile(root), template=[1] * 32, tool=[2] * 32)
            key = dict(deployment='deployment', owner='1', window=1, sequence=2)
            execution = dict(session='session', incarnation=3, generation=1, target=target)
            request = dict(action=dict(expected=dict(execution=execution)))
            checkpoint = dict(checkpoint='B', template_revision='training-b')
            node = dict(deployment_id='deployment', node_id='runtime')
            intent = dict(operation=key, request=request, checkpoint='B', node=node,
                          scope=approved['scope'], storage_bytes=approved['storage_bytes'], **{
                              'template_revision': checkpoint['template_revision']})
            files = []
            for name, kind in (('process', 'process_image'), ('layer-00', 'file_layer')):
                data = name.encode()
                files.append(dict(name=name, kind=kind, bytes=len(data),
                                  sha256=list(hashlib.sha256(data).digest())))
            plan = dict(operation=key, accepted_request=list(json.dumps(intent).encode()),
                        checkpoint='B', source=dict(execution, node=node, capture=2, writer='B', target=material_target), template=approved['template'],
                        tool=approved['tool'], scope=approved['scope'],
                        template_revision='training-b', logical_parent=None, physical_parents=[], files=files)
            raw = json.dumps(plan).encode()
            digest = hashlib.sha256(raw).digest()
            directory = root / ('adopted-' + digest.hex())
            directory.mkdir(mode=0o700)
            meta = directory.stat()
            seal = dict(directory=dict(device=meta.st_dev, inode=meta.st_ino), files=[])
            observations = []
            for ordinal, item in enumerate(files):
                path = directory / str(ordinal)
                path.write_text(item['name'])
                path.chmod(0o400)
                meta = path.stat()
                mtime, mtime_ns = divmod(meta.st_mtime_ns, 10**9)
                ctime, ctime_ns = divmod(meta.st_ctime_ns, 10**9)
                seal['files'].append(dict(device=meta.st_dev, inode=meta.st_ino, len=meta.st_size,
                    mtime=mtime, mtime_ns=mtime_ns, ctime=ctime, ctime_ns=ctime_ns))
                observations.append(dict(bytes=meta.st_size, sha256=item['sha256'],
                                         device=meta.st_dev, inode=meta.st_ino))
            encoded = json.dumps(seal).encode()
            conn.execute('CREATE TABLE host_checkpoint_material (checkpoint, operation, plan, digest, reserved_bytes, seal, phase)')
            conn.execute('INSERT INTO host_checkpoint_material VALUES (?,?,?,?,?,?,?)',
                         ('B', json.dumps(key), raw, digest, sum(item['bytes'] for item in files),
                          (len(encoded).to_bytes(2, 'big') + encoded).ljust(8192, b'\0'), 2))
            with patch.object(gate, 'checked_file', side_effect=observations):
                observed = gate.adoption(conn, root, key, request, checkpoint, approved)
            self.assertEqual(observed['seal'], seal)
            with self.assertRaisesRegex(ValueError, 'original operation'):
                gate.adoption(conn, root, dict(key, sequence=4), request, checkpoint, approved)
            with patch.object(gate, 'checked_file', side_effect=[dict(observations[0], inode=0)]):
                with self.assertRaisesRegex(ValueError, 'original sealed manifest'):
                    gate.adoption(conn, root, key, request, checkpoint, approved)
            wrong_plan = dict(plan, source=dict(plan['source'], target={'kind': 'branch', 'sandbox': 'branch-other'}))
            wrong_raw = json.dumps(wrong_plan).encode()
            conn.execute('UPDATE host_checkpoint_material SET plan=?,digest=?', (wrong_raw, hashlib.sha256(wrong_raw).digest()))
            with self.assertRaisesRegex(ValueError, 'original Save and source'):
                gate.adoption(conn, root, key, request, checkpoint, approved)
            conn.execute('UPDATE host_checkpoint_material SET phase=1')
            with self.assertRaisesRegex(ValueError, 'durably adopted'):
                gate.adoption(conn, root, key, request, checkpoint, approved)


class GateAStartupTests(unittest.TestCase):
    def setUp(self):
        self.key = dict(owner='1', deployment='fixture', window=1, sequence=1)
        self.accepted = dict(key=self.key, session='sandbox-1', accepted_version=1)

    def test_replacement_cleaned_persists_both_views_under_original_create(self):
        from unittest.mock import Mock

        creating = dict(session='sandbox-1', operation=self.key, current_version=1, phase='creating')
        cleaned = dict(creating, operation=dict(self.key, window=2, sequence=2),
                       current_version=2, phase='cleaned')
        client = Mock(owner_key='fixture-credential')
        client.call.side_effect = [(503, b''), (200, json.dumps(creating)), (200, json.dumps(cleaned))]
        client.check_view.return_value = creating
        client.remaining.return_value = .01
        with TemporaryDirectory() as temp, patch('_gate_a_startup_evidence.time.sleep'):
            root = Path(temp)
            with self.assertRaisesRegex(gate.CreateStartupFailure, 'original-create-superseded'):
                gate.wait_running(client, root, self.accepted)
            evidence = json.loads((root / 'gate-a-create-failure.json').read_bytes())
        self.assertEqual(evidence['original_create'], self.accepted)
        self.assertEqual(evidence['last_original_view'], creating)
        self.assertEqual(evidence['last_public_view'], cleaned)
        client.check_view.assert_called_once_with(creating, self.accepted)
        client.operation_completed.assert_not_called()

    def test_original_owner_is_canonical_and_uses_transport_credentials(self):
        from unittest.mock import Mock
        import training_checkpoint_gate_a_recover as recover

        config = dict(deployment_id='fixture', bind='127.0.0.1:80',
                      credentials=[dict(tenant=1, secret='fixture-credential')])
        current = dict(session='sandbox-1', operation=dict(self.key, window=2, sequence=2),
                       current_version=2, phase='cleaned')
        opener = Mock()
        opener.open.return_value.__enter__ = Mock()
        opener.open.return_value.__exit__ = Mock(return_value=False)
        opener.open.return_value.__enter__.return_value.read.return_value = json.dumps(current).encode()
        with patch.object(recover.urllib.request, 'build_opener', return_value=opener):
            self.assertEqual(recover.owner_lookup(config, self.accepted)['view'], current)
            sent = opener.open.call_args.args[0]
            self.assertEqual(sent.headers['X-api-key'], 'fixture-credential')
            self.assertEqual(sent.full_url, 'http://127.0.0.1:80/sandproof/lifecycle/sessions/sandbox-1')
            with self.assertRaisesRegex(ValueError, 'foreign original owner API'):
                recover.owner_lookup(dict(config, bind='127.0.1:80'), self.accepted)
            with self.assertRaisesRegex(ValueError, 'noncanonical'):
                recover.owner_lookup(config, dict(self.accepted, key=dict(self.key, owner='01')))
        self.assertEqual(opener.open.call_count, 1)

    def test_resume_rejects_a_manager_exit_without_its_stop_intent(self):
        import training_checkpoint_gate_a_recover as recover

        with TemporaryDirectory() as temp:
            output = Path(temp)
            original = dict(pid=42, start_time_ticks=15)
            with self.assertRaisesRegex(ValueError, 'without its recorded stop intent'):
                recover.stop_role('center', output, {}, dict(center=original), 'boot')
            self.assertFalse((output / 'center-exit.json').exists())
            recover.write_once(output / 'center-stop-intent.json', original | {'boot_id': 'boot'})
            local_record = recover.record
            with patch.object(recover, 'original_process', return_value=False), patch.object(
                    recover, 'record', side_effect=lambda path: local_record(path, uid=os.geteuid())):
                recover.stop_role('center', output, {}, dict(center=original), 'boot')
            self.assertEqual(json.loads((output / 'center-exit.json').read_text()),
                             original | {'boot_id': 'boot'})

    def test_aged_public_404_requires_exact_prior_200_and_actual_redis_retirement(self):
        import training_checkpoint_gate_a_recover as recover

        config = dict(deployment_id='fixture', bounds=dict(result_retention_ms=300000))
        key = dict(self.key, window=2, sequence=2)
        clean = dict(session=self.accepted['session'], operation=key, current_version=2, phase='cleaned')
        prior = dict(http_status=200, observed_at_unix_ns=10**9, view=clean)
        absent = dict(http_status=404, observed_at_unix_ns=301 * 10**9, view=None)
        with patch.object(recover, 'owner_lookup', return_value=absent):
            with self.assertRaisesRegex(ValueError, 'no protected prior 200'):
                recover.public_evidence(config, self.accepted, None)
            expired = recover.public_evidence(config, self.accepted, prior)
            with self.assertRaisesRegex(ValueError, 'predates'):
                recover.public_evidence(config, self.accepted, prior | {'observed_at_unix_ns': 2 * 10**9})
        node = dict(deployment_id='fixture', node_id='runtime', node_generation=1)
        host = dict(inbox=dict(node=node))
        terminal = dict(status='cleaned', request=dict(accepted_version=2,
            retention=dict(slot=1, window=1), request=dict(
                binding=dict(session=self.accepted['session'], key=key, node=node),
                operation=dict(kind='destroy'))))
        lane = dict(node=node, retention_slot=1, retired_through=1, last_retired=terminal)
        audit = dict(deployment='fixture', reserved_resources=recover.ZERO, sandboxes=[], retention_lanes=[lane])
        ret = recover.center_original_result(audit, config, host, self.accepted, expired)
        self.assertEqual(ret['state'], 'retired-original-window')
        self.assertEqual(ret['first_absence_observed_unix_ns'], absent['observed_at_unix_ns'])
        with self.assertRaisesRegex(ValueError, 'lacks exact terminal retirement'):
            recover.center_original_result(dict(audit, retention_lanes=[]), config, host, self.accepted, expired)
        with self.assertRaisesRegex(ValueError, 'charge remains'):
            recover.center_original_result(dict(audit, reserved_resources=dict(recover.ZERO, instances=1)),
                                           config, host, self.accepted, expired)

    def test_third_trial_cleaned_can_precede_instance_release_and_the_original_404(self):
        import training_checkpoint_gate_a_recover as recover

        node = dict(deployment_id='fixture', node_id='host-runtime', node_generation=1)
        limit = dict(instances=1, cpu=2, memory_bytes=3221225472, disk_bytes=10737418240)
        clean = dict(session=self.accepted['session'], operation=dict(self.key, window=2, sequence=2),
                     current_version=2, phase='cleaned')
        config = dict(deployment_id='fixture', bounds=dict(result_retention_ms=300000))
        t0 = 1796058107059847056
        original_200 = dict(http_status=200, observed_at_unix_ns=t0, view=clean)
        expired = dict(http_status=404, observed_at_unix_ns=t0 + 299_999 * 10**6, view=None)
        with patch.object(recover, 'owner_lookup', return_value=original_200):
            before = recover.public_evidence(config, self.accepted, None)
        readiness = dict(schema_version=1, node=dict(identity=node, mode='accepting', limit=limit,
                                                      free=dict(limit, instances=0)))
        self.assertEqual(before['latest']['http_status'], 200)
        self.assertFalse(recover.node_capacity(readiness, node))
        with self.assertRaisesRegex(ValueError, 'capacity differs beyond'):
            recover.node_capacity(dict(readiness, node=dict(readiness['node'], free=dict(limit, cpu=1))), node)
        with self.assertRaisesRegex(ValueError, 'foreign'):
            recover.node_capacity(readiness, dict(node, node_generation=2))
        with patch.object(recover, 'owner_lookup', return_value=expired):
            with self.assertRaisesRegex(ValueError, 'predates conservative retention'):
                recover.public_evidence(config, self.accepted, before['cleaned'])
        settled = dict(readiness, node=dict(readiness['node'], free=limit))
        self.assertTrue(recover.node_capacity(settled, node))
        absent = dict(expired, observed_at_unix_ns=1796058418529882072)
        with patch.object(recover, 'owner_lookup', return_value=absent):
            terminal = recover.public_evidence(config, self.accepted, before['cleaned'])
        self.assertEqual(terminal['cleaned'], original_200)
        self.assertEqual(terminal['latest']['http_status'], 404)
        later = dict(terminal, first_absence_observed_unix_ns=1796058419033420963)
        self.assertEqual(recover.retain_first_absence(terminal, later)['first_absence_observed_unix_ns'],
                         absent['observed_at_unix_ns'])
        with self.assertRaisesRegex(ValueError, 'charge remains'):
            recover.center_original_result(dict(deployment='fixture',
                reserved_resources=dict(recover.ZERO, instances=1)), config, {}, self.accepted, terminal)

    def test_archives_the_original_execute_and_later_observe_as_separate_checks(self):
        from _gate_a_startup_evidence import activation_fault_lines, activation_projection, ready_host_log

        context = ('sandbox=Some(1) operation=Some(1) generation=Some(1) attempt=Some(0) '
                   'vm=Some(0) epoch=Some(1) command=Some(ActivateVm)')
        execute = (f'controller_fault scope=Instance stage=Execute kind=Io code=None io_kind=Some(UnexpectedEof) '
                   f'{context} activation_check=DonorProbe guest_http_status=None')
        observe = (f'controller_fault scope=Instance stage=Observe kind=HostInvariant code=None io_kind=None '
                   f'{context} activation_check=InitialRuntime guest_http_status=None')
        unrelated = observe.replace('vm=Some(0)', 'vm=Some(8)')
        before = '\n'.join((unrelated, ''))  # Before the original public Create.
        after = '\n'.join((execute, observe, observe, ''))
        with TemporaryDirectory() as temp:
            root = Path(temp)
            logs = root / 'logs'
            logs.mkdir()
            original = logs / 'host-0.log'
            original.write_text(before)
            log_start = ready_host_log(logs)
            with original.open('a') as stream:
                stream.write(after)
            output = gate.failure_logs(root, logs, 'discard', ready=log_start)
            report = json.loads((root / 'gate-a-create-logs.json').read_bytes())
            self.assertEqual(report['activation_log']['text'], after)
            self.assertEqual(report['activation_log']['sha256'], hashlib.sha256(after.encode()).hexdigest())
            self.assertEqual(output['activation']['window']['start'], len(before.encode()))
            self.assertEqual(output['activation']['first_execute']['check'], 'DonorProbe')
            self.assertEqual(output['activation']['first_execute']['io_kind'], 'Some(UnexpectedEof)')
            self.assertEqual(output['activation']['last_observe']['check'], 'InitialRuntime')
            self.assertEqual(output['activation']['rows'], 3)
        matched = activation_fault_lines(before + after, dict(sandbox=1, generation=1, vm=0))
        result = activation_projection(matched, correlation='original-retired-slot')
        self.assertEqual(result['checks'], [dict(stage='Execute', check='DonorProbe', rows=1),
                                            dict(stage='Observe', check='InitialRuntime', rows=2)])
        self.assertEqual(result['native'], {'sandbox': 1, 'operation': 1, 'generation': 1, 'vm': 0})
        self.assertEqual(activation_projection(activation_fault_lines(before + after), correlation='same-host'),
                         {'correlation': 'ambiguous', 'rows': 4})

    def test_original_stat_esrch_needs_exact_exit_confirmation(self):
        import lifecycle_unload_runtime as runtime

        source = dict(pid=1234, start_time_ticks=987, boot_id='boot')
        esrch = ProcessLookupError(errno.ESRCH, 'original stat task gone')
        absent = FileNotFoundError(errno.ENOENT, 'original stat missing')
        forbidden = PermissionError(errno.EACCES, 'original stat unreadable')
        live = '1234 (original) S ' + '0 ' * 18 + '987'
        with patch.object(Path, 'read_text', side_effect=['boot', esrch]), patch.object(
                runtime, 'pidfd_exited', return_value=True) as exited:
            self.assertFalse(runtime.original_process(source, pidfd=8))
            exited.assert_called_once_with(8)
        with patch.object(Path, 'read_text', side_effect=['boot', esrch, absent]):
            self.assertFalse(runtime.original_process(source))
        with patch.object(Path, 'read_text', side_effect=['boot', esrch, live]):
            self.assertTrue(runtime.original_process(source))
        with patch.object(Path, 'read_text', side_effect=['boot', esrch, esrch]), patch.object(
                runtime, 'pidfd_exited', return_value=False):
            with self.assertRaises(ProcessLookupError):
                runtime.original_process(source, pidfd=8)
        with patch.object(Path, 'read_text', side_effect=['boot', forbidden]):
            with self.assertRaises(PermissionError):
                runtime.original_process(source)
        with patch.object(Path, 'read_text', side_effect=['old-boot', esrch]), patch.object(
                runtime, 'pidfd_exited', return_value=True) as exited:
            with self.assertRaisesRegex(ValueError, 'foreign original source boot'):
                runtime.original_process(source, pidfd=8)
            exited.assert_not_called()
