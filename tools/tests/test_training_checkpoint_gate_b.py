"""Regression checks for the public Gate B transport and SQLite observer."""
from copy import deepcopy
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
from tempfile import TemporaryDirectory
from threading import Thread
import time
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tests/system'))

from _gate_a_save_config import validate_gate_selection
from _training_checkpoint_routes import CheckpointRoutes
from lifecycle_unload_scenario import PREFIX, PublicUnloadScenario
from training_checkpoint_fork_fault import verify_training_pause_refused
from training_checkpoint_gate_b import (
    Stores, prove_restore_route, verify_failed_session_restore, verify_prepare_failure, verify_reopened_restore_fence,
)
from training_checkpoint_whole_root import check_initial_root, install, read_package_assets


class GateBTests(unittest.TestCase):
    def test_training_pause_refusal_uses_one_request_and_checks_original_source(self):
        client = Mock(window=1, sequence=6, owner_key="isolated-owner")
        client.path.return_value = "/protected/sessions/original"
        running = {"phase": "running", "current_version": 2}
        physical = {"pid": 17}
        for status, after in ((409, running), (202, running), (409, dict(running, phase="unloading"))):
            with self.subTest(status=status, after=after), TemporaryDirectory() as tmp, patch(
                    "training_checkpoint_fork_fault.original_process", return_value=True):
                client.reset_mock()
                client.sequence = 6
                client.query.side_effect = [running, after]
                client.call.return_value = status, None
                path = Path(tmp) / "pause-refusal.json"
                if status == 409 and after == running:
                    self.assertEqual(verify_training_pause_refused(client, physical, path)["status"], 409)
                    self.assertTrue(path.is_file())
                else:
                    with self.assertRaisesRegex(ValueError, "ordinary Unload changed or accepted"):
                        verify_training_pause_refused(client, physical, path)
                    self.assertFalse(path.exists())
                client.call.assert_called_once_with(
                    "POST", "/protected/sessions/original/unload", key="isolated-owner",
                    body={"window": 1, "sequence": 7, "expected_version": 2})
                self.assertEqual(client.sequence, 7)

    def test_whole_root_apt_uses_only_checked_local_files_in_each_stage(self):
        sandbox = Mock()
        sandbox.commands.run.return_value = SimpleNamespace(stdout='', exit_code=0)
        plan = {
            'jq': [dict(package=name, file=f'{name}.deb', version='1', sha256='a' * 64)
                   for name in ('libonig5', 'libjq1', 'jq')],
            'tree': [dict(package='tree', file='tree.deb', version='2', sha256='b' * 64)],
        }
        for group in plan:
            install(sandbox, plan, group)
        for group, call in zip(plan, sandbox.commands.run.call_args_list, strict=True):
            command, = call.args
            self.assertEqual(call.kwargs, dict(user='root', timeout=120, request_timeout=120))
            self.assertIn('touch -- "$apt_local/sources.list"', command)
            self.assertIn('Dir::Etc::sourcelist="$apt_local/sources.list"', command)
            self.assertIn('Dir::Etc::sourceparts="$apt_local/sources"', command)
            self.assertIn('Dir::State::lists="$apt_local/lists"', command)
            self.assertIn('Dir::Bin::Methods="$apt_local/methods"', command)
            self.assertIn('for method in file copy store;', command)
            self.assertNotIn('--no-download', command)
            preflight, request = command.split(' apt-get ', 1)
            paths = [f'/opt/sandproof-acceptance/apt/{row["file"]}' for row in plan[group]]
            self.assertEqual(request.split(' install ')[1].split(), paths)
            for row, path in zip(plan[group], paths, strict=True):
                self.assertIn(f'{row["sha256"]}  {path}', preflight)
                self.assertIn(f'dpkg-deb -f {path} Package', preflight)
                self.assertIn(f'dpkg-deb -f {path} Version', preflight)

    def test_initial_whole_root_v3_retains_the_sealed_sdk_defaults(self):
        sandbox = Mock()
        sandbox.commands.run.side_effect = [
            SimpleNamespace(stdout='1000\nubuntu\n/home/ubuntu\n', exit_code=0),
            SimpleNamespace(stdout='', exit_code=0),
            SimpleNamespace(stdout='', exit_code=0),
        ]
        checks = []
        actual = check_initial_root(sandbox, checks, require_defaults=True)
        self.assertEqual(actual, dict(uid=1000, user='ubuntu', workdir='/home/ubuntu'))
        self.assertEqual(checks[0], dict(step='default-user', exit_code=0, **actual))
        self.assertEqual(sandbox.commands.run.call_count, 3)

        sandbox.commands.run.reset_mock()
        sandbox.commands.run.side_effect = [SimpleNamespace(stdout='1000\nubuntu\n/work\n', exit_code=0)]
        with self.assertRaisesRegex(ValueError, 'working directory differs'):
            check_initial_root(sandbox, [], require_defaults=True)
        self.assertEqual(sandbox.commands.run.call_count, 1)

    def test_initial_whole_root_uses_default_sdk_user_and_checks_packages_separately(self):
        sandbox = Mock()
        sandbox.commands.run.side_effect = [
            SimpleNamespace(stdout='1000\n', exit_code=0),
            SimpleNamespace(stdout='', exit_code=0),
            SimpleNamespace(stdout='', exit_code=0),
        ]
        checks = []
        check_initial_root(sandbox, checks)
        self.assertEqual(checks, [dict(step='default-user', exit_code=0, uid=1000),
                                  dict(step='jq-absent', exit_code=0),
                                  dict(step='tree-absent', exit_code=0)])
        uid, jq, tree = sandbox.commands.run.call_args_list
        self.assertEqual(uid.args, ('id -u',))
        for call, package in ((jq, 'jq'), (tree, 'tree')):
            self.assertIn(f'test ! -e /usr/bin/{package}', call.args[0])
            self.assertIn(f'dpkg-query -s {package}', call.args[0])
        for call in (uid, jq, tree):
            self.assertNotIn('user', call.kwargs)

    def test_initial_whole_root_reports_root_and_stops(self):
        sandbox = Mock()
        sandbox.commands.run.return_value = SimpleNamespace(stdout='0\n', exit_code=0)
        checks = []
        with self.assertRaisesRegex(ValueError, 'default-user is root'):
            check_initial_root(sandbox, checks)
        self.assertEqual(checks, [dict(step='default-user', exit_code=0, uid=0)])
        self.assertEqual(sandbox.commands.run.call_count, 1)

    def test_initial_whole_root_names_failed_package_without_sdk_output(self):
        sandbox = Mock()
        error = RuntimeError('untrusted output')
        error.exit_code = 4
        sandbox.commands.run.side_effect = [
            SimpleNamespace(stdout='1000\n', exit_code=0),
            SimpleNamespace(stdout='', exit_code=0),
            error,
        ]
        checks = []
        with self.assertRaisesRegex(ValueError, r'^initial whole-root SDK tree-absent failed$'):
            check_initial_root(sandbox, checks)
        self.assertEqual(checks[-1], dict(step='tree-absent', exit_code=4, error='RuntimeError'))

    def test_pinned_offline_package_inventory_rejects_changed_bytes(self):
        with TemporaryDirectory() as folder:
            root = Path(folder).resolve()
            assets = root/'debs'
            assets.mkdir(mode=0o700)
            plan = {}
            for name in ('jq','tree'):
                payload = name.encode()
                file = assets/f'{name}_amd64.deb'
                file.write_bytes(payload)
                file.chmod(0o400)
                plan[name] = [dict(package=name, version='1:2.3', file=file.name,
                                   sha256=hashlib.sha256(payload).hexdigest())]
            manifest = root/'manifest.json'
            manifest.write_text(json.dumps(plan))
            manifest.chmod(0o400)
            pin = hashlib.sha256(manifest.read_bytes()).hexdigest()
            self.assertEqual(read_package_assets(manifest,pin,assets),plan)
            file.chmod(0o600)
            file.write_bytes(b'changed')
            with self.assertRaisesRegex(ValueError,'package digest differs'):
                read_package_assets(manifest,pin,assets)

    def test_whole_root_revision_allows_each_exclusive_gate_b_slice(self):
        for cold in (True,False):
            validate_gate_selection(gate_b=True,cold_fork=cold,live_restore=not cold,
                                    revision='stable-memcg-v1')
        for alias in ('whole-root','whole-root-v1'):
            with self.assertRaisesRegex(ValueError,'different Gate B scenario'):
                validate_gate_selection(gate_b=True,cold_fork=True,live_restore=False,revision=alias)

    def test_detached_fork_is_sent_once_then_only_queries_original_key(self):
        seen = []
        key = dict(deployment='deployment', owner='1', window=4, sequence=2)
        final = dict(operation=key, outcome=dict(state='ready', completion=dict(kind='forked', branches=[])))

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                seen.append((self.command, self.path, self.headers['X-API-Key'], body))
                self.send_response(202)
                self.end_headers()

            def do_GET(self):
                seen.append((self.command, self.path, self.headers['X-API-Key']))
                self.send_response(200)
                self.end_headers()
                self.wfile.write(json.dumps(final).encode())

        with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
            thread = Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                client = PublicUnloadScenario(f'http://127.0.0.1:{server.server_port}', 'owner', 'other',
                                              key['deployment'], time.monotonic() + 5)
                client.window = key['window']
                routes = CheckpointRoutes(client)
                request = routes.request(key['sequence'], dict(kind='fork', source=dict(
                    kind='checkpoint', checkpoint='B'), count=2))
                routes.submit_without_reply(request)
                self.assertEqual(routes.wait(request, awaiting_acceptance=True), final)
            finally:
                server.shutdown()
                thread.join(timeout=5)
        self.assertEqual(seen, [
            ('POST', PREFIX + '/checkpoints/B/branch-batches', 'owner', request),
            ('GET', PREFIX + '/operations/4/2', 'owner'),
        ])

    def test_original_sqlite_reader_rejects_another_saved_manifest(self):
        key = dict(deployment='d', owner='1', window=1, sequence=3)
        node = dict(deployment_id='d', node_id='runtime')
        store = Stores.__new__(Stores)
        store.node, store.deadline = node, time.monotonic() + 5
        with TemporaryDirectory() as directory:
            store.database = Path(directory) / 'controller.db'
            with sqlite3.connect(store.database) as conn:
                conn.execute('CREATE TABLE host_checkpoint_material_reader (operation, binding, finished, checkpoint)')
                conn.execute('CREATE TABLE host_checkpoint_preparation (operation, binding, evidence)')
                raw = json.dumps(key).encode()
                reader = dict(operation=key, node=node, material=dict(checkpoint='B', manifest=[1]*32))
                conn.execute('INSERT INTO host_checkpoint_material_reader VALUES (?,?,?,?)',
                             (raw, json.dumps(reader).encode(), 1, 'B'))
                work = [dict(reader=reader, candidate_plans=[[2]*32])]
                conn.execute('INSERT INTO host_checkpoint_preparation VALUES (?,?,?)',
                             (raw, json.dumps(work).encode(), bytes([3]*32)))
            meta = store.database.stat()
            store.identity = meta.st_dev, meta.st_ino
            self.assertEqual(store.read_work('B', '01'*32, key, 1)['completed'], 1)
            with self.assertRaisesRegex(ValueError, 'different node'):
                store.read_work('B', '04'*32, key, 1)
            self.assertEqual(store.read_work('B', '01'*32, dict(key, sequence=4), 0)['readers'], 0)
            with sqlite3.connect(store.database) as conn:
                conn.execute('UPDATE host_checkpoint_material_reader SET binding=?',
                             (json.dumps(dict(work=reader,runtime=[9]*32)).encode(),))
            self.assertEqual(store.read_work('B','01'*32,key,1)['reader_runtime_sha256'],'09'*32)
            with sqlite3.connect(store.database) as conn:
                conn.execute('UPDATE host_checkpoint_material_reader SET binding=?',
                             (json.dumps(dict(work=reader,runtime=[0]*32)).encode(),))
            with self.assertRaisesRegex(ValueError,'invalid original persisted reader runtime'):
                store.read_work('B','01'*32,key,1)

    def test_gate_b_requires_distinct_reviewed_donors_for_restore_and_cold_fork(self):
        validate_gate_selection(gate_b=True, cold_fork=False, live_restore=True, revision='memcg-stable-sdk-v1')
        validate_gate_selection(gate_b=True, cold_fork=True, live_restore=False, revision='memcg-stable-v1')
        for cold in (False, True):
            validate_gate_selection(gate_b=True, cold_fork=cold, live_restore=not cold, revision='stable-memcg-v1')
            with self.assertRaisesRegex(ValueError, 'different Gate B scenario'):
                validate_gate_selection(gate_b=True, cold_fork=cold, live_restore=not cold, revision='whole-root-v1')
        for cold, live, revision in ((False, True, 'memcg-stable-v1'), (True, False, 'memcg-stable-sdk-v1')):
            with self.assertRaisesRegex(ValueError, 'different Gate B scenario'):
                validate_gate_selection(gate_b=True, cold_fork=cold, live_restore=live, revision=revision)
        with self.assertRaisesRegex(ValueError, 'exactly one'):
            validate_gate_selection(gate_b=True, cold_fork=True, live_restore=True)

    def test_original_restore_route_must_match_redis_preparation_and_native_carrier(self):
        key = dict(deployment='d', owner='1', window=1, sequence=3)
        node = dict(deployment_id='d', node_id='runtime')
        request = dict(action=dict(kind='restore', checkpoint='B'))
        execution = dict(session='session', incarnation=11, generation=2, target=dict(kind='original', session='session'))
        view = dict(outcome=dict(completion=dict(current=dict(execution=execution))))
        process = dict(pid=500, start_time_ticks=20, boot_id='same-boot')
        digest = [7]*32
        permit = dict(dispatch=dict(request=request, operation=key, candidate=execution,
                                    manifest=digest, carrier=dict(node=node)), prepared=[3]*32, port=31001)
        receipt = dict(permit=permit, activated=[4]*32, listener=[5]*32, source_revoked=[6]*32)
        row = dict(plan=dict(request=request, host=node), restore_activation=dict(permit=permit, receipt=receipt),
                   progress=dict(disposition=dict(activation=receipt['activated'])))
        store = Stores.__new__(Stores)
        store.node, store.deadline = node, time.monotonic() + 5
        store.matching = lambda operation: [row] if operation == key else []
        binding = dict(route=dict(operation=key, execution=execution, port=31001, listener=receipt['listener']),
                       branch=None, process=dict(process))
        with TemporaryDirectory() as directory:
            store.database = Path(directory) / 'controller.db'
            with sqlite3.connect(store.database) as conn:
                conn.execute('CREATE TABLE host_checkpoint_restore_sdk_route (operation, route)')
                conn.execute('INSERT INTO host_checkpoint_restore_sdk_route VALUES (?,?)',
                             (json.dumps(key).encode(), json.dumps(binding).encode()))
            meta = store.database.stat()
            store.identity = meta.st_dev, meta.st_ino
            proof = prove_restore_route(store, key, request, view, '07'*32, '03'*32, process)
            self.assertEqual(proof['listener_sha256'], '05'*32)
            self.assertEqual(proof['native_carrier'], process)
            for wrong_manifest, wrong_prepared in (('01'*32, '03'*32), ('07'*32, '01'*32)):
                with self.assertRaisesRegex(ValueError, 'selected B'):
                    prove_restore_route(store, key, request, view, wrong_manifest, wrong_prepared, process)
            with self.assertRaisesRegex(ValueError, 'same Restore activation and VMM'):
                prove_restore_route(store, key, request, view, '07'*32, '03'*32, dict(process, pid=501))

    def test_prepare_failure_requires_original_discard_and_continuation_not_unknown(self):
        key = dict(deployment='d', owner='1', window=1, sequence=3)
        native = dict(resource_id='vm-x-4')
        plan = dict(runtime_id=native['resource_id'], operation_id='original')
        source = dict(kind='session', target_id='s')
        process = dict(pid=11, start_ticks=12, pid_namespace=13)
        c = dict(pid=11, start_ticks=12)
        raw = dict(key=key)
        for index, (label, action, status) in enumerate((
            ('freeze', 'checkpoint_freeze_source', 'source_frozen'),
            ('prepare', 'checkpoint_prepare', 'unavailable'),
            ('discard', 'checkpoint_discard', 'discarded'),
            ('continue_source', 'checkpoint_continue_source', 'source_continuing'),
        ), 1):
            request = dict(operation=action, version=1, plan=plan)
            reply = dict(status=status, version=1, plan=plan)
            if label in ('freeze', 'continue_source'):
                request.update(source=source, process=process)
                reply.update(source=source, process=process, receipt=dict(source_scope=dict(inode=14)))
            raw[label] = dict(request=request, reply=reply, observed_unix_ns=index)
        verified = verify_prepare_failure(raw, key, native, c)
        self.assertTrue(verified['c_continuing'])
        exact = b'["restore_prepare_unavailable",{"operation_id":"original","runtime_id":"vm-x-4"}]'
        self.assertEqual(verified['refusal_sha256'], hashlib.sha256(exact).hexdigest())
        observed = deepcopy(raw)
        observed['prepare']['request']['operation'] = 'checkpoint_observe'
        observed['discard']['request']['operation'] = 'checkpoint_restore_observe_discarded'
        self.assertEqual(verify_prepare_failure(observed, key, native, c), verified)
        observed['discard']['request']['operation'] = 'checkpoint_observe'
        with self.assertRaisesRegex(ValueError, 'uncertain'):
            verify_prepare_failure(observed, key, native, c)
        bad = deepcopy(raw)
        bad['prepare']['reply']['receipt'] = {'candidate': 'not-a-refusal'}
        with self.assertRaisesRegex(ValueError, 'unexpected preparation evidence'):
            verify_prepare_failure(bad, key, native, c)
        for label in ('prepare', 'discard', 'continue_source'):
            uncertain = deepcopy(raw)
            uncertain[label]['reply']['status'] = 'unknown'
            with self.assertRaisesRegex(ValueError, 'uncertain'):
                verify_prepare_failure(uncertain, key, native, c)
        foreign = deepcopy(raw)
        foreign['continue_source']['reply']['receipt']['source_scope']['inode'] = 15
        with self.assertRaisesRegex(ValueError, 'process or scope changed'):
            verify_prepare_failure(foreign, key, native, c)

    def test_failed_restore_keeps_the_current_sdk_lifecycle_version(self):
        client = Mock(session='s', data_token='same', create_acceptance={'accepted_version': 1},
                      current_acceptance={'accepted_version': 2})
        client.sdk.return_value = SimpleNamespace(_envd_access_token='same')
        c = dict(pid=11, start_ticks=12, nonce='a' * 64, counter=20, offset=20, file='twenty')
        workload = Mock()
        workload.observe.return_value = dict(c, counter=21, offset=21)
        stores, fault = Mock(), Mock()
        stores.matching.return_value = [{}]
        fault.finish.return_value = {'raw_sha256': 'a' * 64}
        expected = dict(version=2, execution={'session': 's'})
        view = dict(outcome=dict(state='failed', reason='restore_failed'))
        with TemporaryDirectory() as tmp, patch('training_checkpoint_gate_b.private_path'), patch(
                'training_checkpoint_gate_b.original_json'), patch(
                'training_checkpoint_gate_b.verify_prepare_failure', return_value={'guest_plan_sha256': 'p', 'refusal_sha256': '01' * 32}), patch(
                'training_checkpoint_gate_b.verify_reopened_restore_fence'):
            fault.root = Path(tmp)
            for version in (3, 2):
                client.check_view.return_value = dict(phase='running', current_version=version)
                report = {'host': {'plans': ['p'], 'completed': 0}}
                args = (client, client.sdk.return_value, workload, stores, Path(tmp), report,
                        expected, view, {'sequence': 3}, c, {'source': {}}, fault)
                if version == 3:
                    with self.assertRaisesRegex(ValueError, 'session or version changed'):
                        verify_failed_session_restore(*args)
                else:
                    verify_failed_session_restore(*args)
                    self.assertEqual(report['original_sdk_steps'], [20, 21])
                client.check_view.assert_called_with(client.query.return_value, client.current_acceptance)
            workload.observe.assert_called_once()

    def test_failed_restore_requires_the_same_reopened_sqlite_fence(self):
        key = dict(deployment='d', owner='1', window=1, sequence=3)
        binding = dict(sandbox=31, generation=42)
        physical = dict(context=dict(binding=binding))
        store = Stores.__new__(Stores)
        store.deadline = time.monotonic() + 5
        with TemporaryDirectory() as directory:
            store.database = Path(directory) / 'controller.db'
            with sqlite3.connect(store.database) as conn:
                conn.execute('CREATE TABLE host_checkpoint_restore_fence (operation, sandbox, generation, reservation, source_open)')
                conn.execute('CREATE TABLE host_checkpoint_material_reader (operation, finished)')
                conn.execute('CREATE TABLE host_checkpoint_restore_sdk (operation, port)')
                conn.execute('CREATE TABLE host_checkpoint_restore_rollback (operation, evidence, issued)')
                operation = json.dumps(key).encode()
                conn.execute('INSERT INTO host_checkpoint_restore_fence VALUES (?,?,?,?,?)',
                             (operation, (31).to_bytes(8, 'big'), (42).to_bytes(8, 'big'), bytes([2]*32), 1))
                conn.execute('INSERT INTO host_checkpoint_material_reader VALUES (?,?)', (operation, 1))
            meta = store.database.stat()
            store.identity = meta.st_dev, meta.st_ino
            refusal = '09' * 32
            with self.assertRaisesRegex(ValueError, 'same refusal and issued Continue'):
                verify_reopened_restore_fence(store, key, physical, refusal)
            with sqlite3.connect(store.database) as conn:
                conn.execute('INSERT INTO host_checkpoint_restore_rollback VALUES (?,?,?)',
                             (operation, bytes.fromhex(refusal), 1))
            with self.assertRaisesRegex(ValueError, 'same refusal and issued Continue'):
                verify_reopened_restore_fence(store, key, physical, refusal)
            with sqlite3.connect(store.database) as conn:
                conn.execute('UPDATE host_checkpoint_restore_rollback SET issued=2')
            with self.assertRaisesRegex(ValueError, 'same refusal and issued Continue'):
                verify_reopened_restore_fence(store, key, physical, '08' * 32)
            confirmed = verify_reopened_restore_fence(store, key, physical, refusal)
            self.assertTrue(confirmed['c_reopened'])
            self.assertEqual((confirmed['refusal_sha256'], confirmed['rollback_issued']), (refusal, 2))
            with sqlite3.connect(store.database) as conn:
                conn.execute('INSERT INTO host_checkpoint_restore_sdk VALUES (?,?)', (operation, 31000))
            with self.assertRaisesRegex(ValueError, 'replacement SDK route'):
                verify_reopened_restore_fence(store, key, physical, refusal)
