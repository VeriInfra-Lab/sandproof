"""Regression checks for the public Gate B transport and SQLite observer."""
from contextlib import ExitStack
from copy import deepcopy
import hashlib
from http import HTTPStatus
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
from unittest.mock import Mock, call, patch
from urllib.error import URLError

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tests/system'))

from _gate_a_save_config import validate_gate_selection
from _training_checkpoint_routes import CheckpointRoutes
from lifecycle_unload_scenario import PREFIX, PublicUnloadScenario
from training_checkpoint_acceptance import CASES
from training_checkpoint_fork_fault import verify_training_pause_refused
from training_checkpoint_fork_reply_loss import abandon_fork_reply, verify_replay
from training_checkpoint_gate_b import (
    Stores, close_branches, observe_hidden_batch, prove_restore_route, verify_failed_session_restore, verify_prepare_failure,
    replay, selection_reply_loss_proof, submit, verify_reopened_restore_fence,
)
from training_checkpoint_whole_root import (
    WHOLE_ROOT_SCOPE, check_initial_root, connect_error_facts, install, open_cold_slice, read_package_assets,
    restored_b, run_restore_slice,
)


class GateBTests(unittest.TestCase):
    def test_selection_reply_loss_first_send_is_single_and_own_key_is_queried(self):
        writer = dict(pid=23, start_ticks=44)
        source = dict(session='sandbox-1', incarnation=1, generation=1)
        action = dict(kind='restore', expected=dict(execution=source, version=1))
        request = dict(window=1, sequence=2, action=action)
        key = dict(window=1, sequence=2)
        for lost in (False, True):
            with self.subTest(lost=lost), TemporaryDirectory() as tmp:
                output = Path(tmp).resolve()
                root = output/'fault'
                root.mkdir()
                routes = Mock()
                routes.key.return_value = key
                routes.request.return_value = request
                routes.wait.return_value = dict(operation=key, outcome=dict(state="ready"))
                accepted = dict(operation=key)
                routes.submit.side_effect = [URLError('synthetic reply disconnect'), accepted] if lost else None
                client = Mock(sequence=1)
                fault = Mock(root=root, scenario=CASES['selection-reply-loss'])
                if lost:
                    result = submit(routes, client, action, output, 'effect',
                                    fault=fault, reply_loss_writer=writer)
                    self.assertEqual(result, (routes.request.return_value, routes.wait.return_value))
                    routes.wait.assert_called_once_with(routes.request.return_value, awaiting_acceptance=True)
                else:
                    with self.assertRaisesRegex(ValueError, 'received the original successful reply'):
                        submit(routes, client, action, output, 'effect',
                               fault=fault, reply_loss_writer=writer)
                    routes.wait.assert_not_called()
                routes.submit.assert_called_once_with(routes.request.return_value)
                fault.arm.assert_called_once_with(key)
                for path in (root/'writer-intent.json', output/'effect-writer-intent.json'):
                    self.assertEqual(json.loads(path.read_text()), dict(key=key, source=source, process=writer))
                if lost:
                    client.call.return_value = (409, b'')
                    replay(routes, client, request, result[1])
                    self.assertEqual(routes.submit.call_args_list, [call(request), call(request)])
                    self.assertEqual(client.call.call_args.kwargs['body']['action']['expected']['version'], 2)

    def test_selection_reply_loss_producer_binds_writer_exit_and_unique_candidate(self):
        key = dict(window=1, sequence=2)
        writer = dict(pid=23, start_ticks=44)
        source = dict(session='sandbox-1', incarnation=1, generation=1)
        point = CASES['selection-reply-loss'].fault
        raw = dict(key=key, point=point, source=source, reply_dropped=True, candidate_builds=1,
                   writer_exit=dict(process=writer, gone=True))
        with TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            path = root/'producer.json'
            path.touch(mode=0o600)
            fault = SimpleNamespace(root=root)
            for changed in ({}, dict(reply_dropped=False), dict(candidate_builds=2),
                            dict(source=dict(source, generation=2)),
                            dict(writer_exit=dict(process=dict(writer, start_ticks=45), gone=True)),
                            dict(writer_exit=dict(process=writer, gone=False))):
                data = json.dumps(dict(raw, **changed)).encode()
                path.write_bytes(data)
                fingerprint = hashlib.sha256(data).digest()
                with (self.subTest(changed=changed),
                      patch('training_checkpoint_gate_b.private_path', side_effect=lambda file: file),
                      patch('lifecycle_unload_runtime.checked_file',
                            return_value=dict(bytes=len(data), sha256=list(fingerprint)))):
                    hit = dict(point=point, raw_sha256=fingerprint.hex())
                    if changed:
                        with self.assertRaises(ValueError):
                            selection_reply_loss_proof(fault, hit, key, source, writer)
                    else:
                        proof = selection_reply_loss_proof(fault, hit, key, source, writer)
                        self.assertEqual(proof['writer_exit'], raw['writer_exit'])
                        self.assertTrue(proof['reply_dropped'])
                        with self.assertRaises(ValueError):
                            selection_reply_loss_proof(fault, dict(hit, raw_sha256='f'*64),
                                                       key, source, writer)

    def test_connect_error_facts_only_preserve_standard_status_and_public_message(self):
        error = RuntimeError('409: Conflict')
        error.status_code = HTTPStatus.CONFLICT
        self.assertEqual(connect_error_facts(error), dict(http_status=409, public_message='Conflict'))
        error.args = ('409: Conflict with private-cookie',)
        self.assertEqual(connect_error_facts(error), dict(http_status=409))
        for status in (True, 200, 399, 499, 600, '409', None):
            error.status_code = status
            with self.subTest(status=status):
                self.assertEqual(connect_error_facts(error), {})

    def test_restore_ready_records_sdk_before_settlement(self):
        key = dict(window=1, sequence=3)
        old = dict(session='sandbox-1', target={'kind': 'session'}, incarnation=1, generation=1)
        new = dict(old, generation=2)
        expected = dict(execution=old, version=2)
        view = dict(outcome=dict(state='ready', completion=dict(
            kind='restored', current=dict(execution=new, version=3))))
        saved = dict(scope=WHOLE_ROOT_SCOPE, checkpoint='b', template_revision='test')
        bundle = dict(save=dict(result=dict(outcome=dict(completion=dict(checkpoint=saved)))),
                      adoption=dict(plan=dict(scope=WHOLE_ROOT_SCOPE), manifest_sha256='manifest',
                                    protected_path='/protected/b'),
                      whole_root_material=dict(writer_runtime=[1]*32), source=dict(sdk={}))
        witness = dict(before={'counter': 12}, after={'counter': 13})
        for blocked in ('target', 'qualification', 'route', 'connect', 'connect-receipt', 'reader', 'source', None):
            with self.subTest(blocked=blocked), TemporaryDirectory() as tmp, ExitStack() as stack:
                output = Path(tmp).resolve()
                client = Mock(spec=PublicUnloadScenario, owner_key='owner',
                              data_token='old-token', previous_tokens=[])
                client.read_json.return_value = saved
                replacement = SimpleNamespace(_envd_access_token='new-token')

                def refresh_token():
                    client.previous_tokens.append(client.data_token)
                    client.data_token = replacement._envd_access_token

                client.sdk.side_effect = refresh_token
                routes = Mock()
                routes.key.return_value = key
                store = Mock()
                store.center.return_value = dict(prepared=['prepared'])

                def read_work(*args, on_prepared):
                    host = dict(reader_runtime_sha256='01'*32, completed=1, evidence=['prepared'])
                    if blocked == 'qualification':
                        host['reader_runtime_sha256'] = '02'*32
                    on_prepared(host)
                    sdk_receipt = json.loads((output/'whole-root-restore-sdk.json').read_text())
                    self.assertEqual(sdk_receipt['operation'], key)
                    self.assertEqual(sdk_receipt['restored'], witness)
                    auth = (output/'whole-root-restore-authorization.json').read_text()
                    self.assertEqual(json.loads(auth)['original_credential_http'], 401)
                    self.assertNotIn('old-token', auth)
                    self.assertNotIn('new-token', auth)
                    if blocked == 'reader':
                        raise TimeoutError('reader')
                    return host

                store.read_work.side_effect = read_work
                store.finish_source.return_value = {'evidence_sha256': 'retired'}
                if blocked == 'source':
                    store.finish_source.side_effect = TimeoutError('source')
                mocked = {name: stack.enter_context(patch('training_checkpoint_whole_root.'+name))
                          for name in ('verify_files', 'submit', 'prove_restore_route', 'connect',
                                       'original_running', 'restored_b', 'replay')}
                selected = deepcopy(view)
                if blocked == 'target':
                    selected['outcome']['completion']['current']['execution']['incarnation'] = 2
                mocked['submit'].return_value = {'action': 'restore'}, selected
                mocked['prove_restore_route'].return_value = {'listener_sha256': 'listener'}
                if blocked == 'route':
                    mocked['prove_restore_route'].side_effect = TimeoutError('route')
                mocked['connect'].return_value = replacement
                original_error = RuntimeError('409: private-cookie')
                original_error.status_code = 409
                if blocked in ('connect', 'connect-receipt'):
                    mocked['connect'].side_effect = original_error
                if blocked == 'connect-receipt':
                    stack.enter_context(patch('training_checkpoint_whole_root.write_once',
                                              side_effect=OSError('receipt filesystem unavailable')))
                mocked['original_running'].return_value = {'phase': 'running'}
                mocked['restored_b'].return_value = witness
                error = {
                    'target': (ValueError, 'different target'),
                    'qualification': (ValueError, 'sealed whole-root self-reader'),
                    'route': (TimeoutError, 'route'),
                    'connect': (RuntimeError, '409'),
                    'connect-receipt': (RuntimeError, '409'),
                    'reader': (TimeoutError, 'reader'),
                    'source': (TimeoutError, 'source'),
                }.get(blocked)
                failure_report = {}
                with ExitStack() as outcome:
                    if error:
                        caught = outcome.enter_context(self.assertRaisesRegex(*error))
                    run_restore_slice(client,None,routes,store,bundle,None,None,None,expected,
                                      {'source': {}},output,whole_root_scope=WHOLE_ROOT_SCOPE,
                                      failure_report=failure_report)

                receipt = output/'whole-root-restore-connect-failure.json'
                if blocked in ('connect', 'connect-receipt'):
                    self.assertIs(caught.exception, original_error)
                    facts = failure_report['sdk_connect_failure']
                    self.assertEqual(facts['connect'], {'http_status': 409})
                    self.assertEqual(facts['operation'], key)
                    self.assertEqual(facts['execution'], new)
                    if blocked == 'connect':
                        self.assertEqual(json.loads(receipt.read_text()), facts)
                    else:
                        self.assertFalse(receipt.exists())
                    client.sdk.assert_not_called()
                else:
                    self.assertFalse(receipt.exists())
                    self.assertEqual(failure_report, {})
                mocked['submit'].assert_called_once()
                self.assertEqual(mocked['replay'].call_count, int(blocked is None))
                self.assertEqual((output/'whole-root-restore-source-settled.json').exists(), blocked is None)
                self.assertEqual((output/'whole-root-restore-result.json').exists(), blocked is None)
                self.assertEqual((output/'whole-root-restore-reader-settled.json').exists(),
                                 blocked in ('source', None))
                if blocked in ('target', 'qualification', 'route'):
                    mocked['connect'].assert_not_called()
                    mocked['restored_b'].assert_not_called()
                else:
                    mocked['connect'].assert_called_once_with(client, 'sandbox-1')
                    if blocked in ('connect', 'connect-receipt'):
                        client.assert_previous_tokens_closed.assert_not_called()
                        mocked['restored_b'].assert_not_called()
                    else:
                        client.assert_previous_tokens_closed.assert_called_once()
                        mocked['restored_b'].assert_called_once()
                self.assertEqual(store.read_work.call_count, int(blocked != 'target'))
                if blocked in ('source', None):
                    store.finish_source.assert_called_once_with(key, old)
                else:
                    store.finish_source.assert_not_called()

    def test_restored_b_validates_worker_before_advancing_once(self):
        before = dict(pid=225, start_ticks=42, nonce='ab'*32, counter=12, offset=12, file='twelve')
        after = dict(before, counter=13, offset=13)
        sdk = object()
        with patch('training_checkpoint_whole_root.system_view', return_value={}):
            workload = Mock()
            workload.observe.side_effect = [before, after]
            self.assertEqual(restored_b(sdk,None,workload,before)['after'], after)
            self.assertEqual(workload.observe.call_args_list, [call(sdk), call(sdk, 1)])
            for wrong in (dict(before,pid=226), dict(before,nonce='cd'*32)):
                with self.subTest(wrong=wrong):
                    workload.reset_mock()
                    workload.observe.side_effect = [wrong]
                    with self.assertRaisesRegex(ValueError, 'before advancing'):
                        restored_b(sdk,None,workload,before)
                    workload.observe.assert_called_once_with(sdk)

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
                observed = routes.submit_without_reply(request, before_close=lambda: routes.wait(
                    request, awaiting_acceptance=True, until_accepted=True))
                self.assertEqual(observed, final)
                self.assertEqual(routes.wait(request), final)
            finally:
                server.shutdown()
                thread.join(timeout=5)
        self.assertEqual(seen, [
            ('POST', PREFIX + '/checkpoints/B/branch-batches', 'owner', request),
            ('GET', PREFIX + '/operations/4/2', 'owner'),
            ('GET', PREFIX + '/operations/4/2', 'owner'),
        ])

    def test_abandoned_fork_confirms_redis_before_closing_without_reading_reply(self):
        key = dict(deployment='d', owner='1', window=4, sequence=2)
        client = Mock(base_url='http://127.0.0.1:8080', owner_key='owner', window=4)
        client.key.return_value = key
        client.remaining.return_value = 5
        routes = CheckpointRoutes(client)
        request = routes.request(2, dict(kind='fork', source=dict(kind='checkpoint', checkpoint='B'), count=2))
        view = dict(operation=key, outcome=dict(state='pending'))
        plan = dict(operation=key, request=request, host='node')
        calls = Mock()
        client.read_json = calls.get
        client.read_json.return_value = view
        stores = Mock(node='node', last_read=dict(revision=12))
        stores.matching = calls.redis
        stores.matching.side_effect = [[], [dict(plan=plan)]]
        connection = Mock()
        connection.request = calls.post
        connection.close = calls.close
        with patch('_training_checkpoint_routes.HTTPConnection', return_value=connection):
            proof = abandon_fork_reply(routes, request, stores)
        self.assertEqual(calls.mock_calls, [
            call.redis(key),
            call.post('POST', PREFIX + '/checkpoints/B/branch-batches',
                      body=json.dumps(request).encode(),
                      headers={'X-API-Key': 'owner', 'Content-Type': 'application/json',
                               'Connection': 'close'}),
            call.get('GET', PREFIX + '/operations/4/2', key='owner'),
            call.redis(key),
            call.close(),
        ])
        connection.getresponse.assert_not_called()
        self.assertEqual(proof['redis'], dict(revision=12))
        self.assertEqual(proof['public_state'], 'pending')
        self.assertFalse(proof['response_read'])

    def test_abandoned_fork_rejects_existing_or_foreign_redis_plan(self):
        key = dict(window=1, sequence=3)
        request = dict(action=dict(kind='fork', source=dict(kind='checkpoint')))
        routes = Mock()
        routes.key.return_value = key
        routes.wait.return_value = dict(outcome=dict(state='pending'))
        routes.submit_without_reply.side_effect = lambda _, before_close: before_close()
        stores = Mock(node='node', last_read=dict(revision=12))
        foreign = dict(plan=dict(operation=key, request=request, host='other'))
        stores.matching.return_value = [foreign]
        with self.assertRaisesRegex(ValueError, 'already exists'):
            abandon_fork_reply(routes, request, stores)
        routes.submit_without_reply.assert_not_called()
        stores.matching.side_effect = [[], [foreign]]
        with self.assertRaisesRegex(ValueError, 'original persisted Fork plan'):
            abandon_fork_reply(routes, request, stores)
        routes.submit_without_reply.assert_called_once()

    def test_abandoned_fork_replay_requires_same_preparation(self):
        key = dict(window=1, sequence=3)
        view = dict(outcome=dict(state='ready'))
        proof = dict(initial_posts=1, response_read=False, started_monotonic_ns=1,
                     observed_monotonic_ns=2, closed_monotonic_ns=3, plan_sha256='plan')
        submission = dict(key=key, state='reply-abandoned', status=None, reply_loss=proof)
        center, host = dict(plan_sha256='plan'), dict(plans=['first', 'second'])
        stores = Mock()
        stores.center.return_value = center
        stores.read_work.return_value = host
        original = dict(redis=center, host=host)
        with patch('training_checkpoint_fork_reply_loss.original_json', return_value=submission):
            self.assertTrue(verify_replay(stores, ROOT, key, {}, view, 'B', 'sha', 2, original)
                            ['same_request_replayed'])
            stores.read_work.return_value = dict(plans=['second', 'first'])
            with self.assertRaisesRegex(ValueError, 'changed the admitted Fork'):
                verify_replay(stores, ROOT, key, {}, view, 'B', 'sha', 2, original)

    def test_cold_reply_loss_uses_original_slot_and_only_replays_after_ready(self):
        source, execution = dict(pid=7), dict(session='parent')
        key = dict(deployment='d', owner='1', window=1, sequence=4)
        manifest = bytes(range(32))
        adoption = 'host-adoption'
        checkpoint = dict(checkpoint='B')
        bundle = dict(source=dict(execution=execution, physical=dict(source=source)),
                      save=dict(result=dict(operation=key, outcome=dict(completion=dict(checkpoint=checkpoint)))),
                      adoption=dict(manifest_sha256=manifest.hex(), protected_path='/original/B'),
                      redis=dict(record=dict(progress=dict(disposition=dict(adoption=adoption)))))
        branches = [dict(session='carrier', target=dict(kind='branch', branch=f'branch-{i}')) for i in range(2)]
        view = dict(operation=key, outcome=dict(state='ready', completion=dict(
            kind='forked', branches=[dict(execution=branch) for branch in branches])))
        client, routes, store, runtime = Mock(owner='1'), Mock(), Mock(node=dict(deployment_id='d')), Mock()
        client.read_json.return_value = checkpoint
        routes.key.return_value = key
        store.center.return_value = dict(prepared=['first', 'second'])
        store.read_work.return_value = dict(completed=2, evidence=['first', 'second'])
        store.matching.return_value = [dict(plan=dict(historical=dict(captured=execution, managed_create={}),
                                                    input_manifest=list(manifest), input_adoption=adoption))]
        with ExitStack() as stack:
            alive = stack.enter_context(patch('training_checkpoint_whole_root.original_process', return_value=True))
            write = stack.enter_context(patch('training_checkpoint_whole_root.write_once'))
            stack.enter_context(patch('training_checkpoint_whole_root.verify_files'))
            stack.enter_context(patch('training_checkpoint_whole_root.prove_new_carrier'))
            submitted = stack.enter_context(patch('training_checkpoint_whole_root.submit', return_value=({}, view)))
            replayed = stack.enter_context(patch('training_checkpoint_whole_root.replay'))
            verify = stack.enter_context(patch('training_checkpoint_fork_reply_loss.verify_replay'))
            with self.assertRaisesRegex(ValueError, 'retired B required'):
                open_cold_slice(runtime, client, routes, store, bundle, ROOT, 10, count=2, reply_loss=True)
            submitted.assert_not_called()
            alive.return_value = False
            open_cold_slice(runtime, client, routes, store, bundle, ROOT, 10, count=2, reply_loss=True)
            self.assertIs(submitted.call_args.kwargs['abandoned_fork_store'], store)
            replayed.assert_called_once_with(routes, client, {}, view)
            self.assertEqual(verify.call_args.kwargs['label'], 'cold-fork')
            self.assertEqual(write.call_args.args[0].name, 'cold-fork-replay.json')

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
                conn.execute('UPDATE host_checkpoint_material_reader SET finished=0')
            early = []
            def observe_prepared(value):
                with sqlite3.connect(store.database) as conn:
                    self.assertEqual(conn.execute(
                        'SELECT finished FROM host_checkpoint_material_reader').fetchone(), (0,))
                    conn.execute('UPDATE host_checkpoint_material_reader SET finished=1')
                early.append(value)
            settled = store.read_work('B','01'*32,key,1,on_prepared=observe_prepared)
            self.assertEqual(early, [settled])
            self.assertEqual(settled['reader_runtime_sha256'], '09'*32)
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

    def test_branch_restore_close_rechecks_sdk_connect(self):
        client, workload, sdk = Mock(), Mock(), Mock()
        client.sdk_branch.return_value = sdk
        sdk.kill.return_value = True
        branch = 'branch-restored'
        target = dict(execution=dict(target=dict(branch=branch)))
        with TemporaryDirectory() as directory, patch(
                "training_checkpoint_gate_b.require_retired_token") as token:
            output = Path(directory)
            close_branches(client, workload, [target], output, check_detail=False)
            client.sdk_branch.assert_called_once_with(branch)
            sdk.kill.assert_called_once_with()
            client.confirm_sdk_branch_closed.assert_called_once_with(branch)
            client.call.assert_not_called()
            token.assert_called_once_with(client, workload, sdk._envd_access_token)
            self.assertEqual(json.loads((output / 'close-0.json').read_bytes()),
                             dict(branch=branch, sdk_connect_after_kill=404, old_token=401))

        client.confirm_sdk_branch_closed.side_effect = ValueError('branch still reachable')
        with TemporaryDirectory() as directory:
            output = Path(directory)
            with self.assertRaisesRegex(ValueError, 'branch still reachable'):
                close_branches(client, workload, [target], output, check_detail=False)
            self.assertFalse((output / 'close-0.json').exists())

    def test_default_close_checks_sdk_connect_after_detail_disappears(self):
        client, workload = Mock(), Mock()
        ident = 'branch-closed'
        client.sdk_branch.return_value.kill.return_value = True
        client.call.return_value = (404, b'')
        client.confirm_sdk_branch_closed.side_effect = ValueError('Connect succeeded')
        branch = dict(execution=dict(target=dict(branch=ident)))
        with TemporaryDirectory() as directory:
            output = Path(directory)
            with self.assertRaisesRegex(ValueError, 'Connect succeeded'):
                close_branches(client, workload, [branch], output)
            client.confirm_sdk_branch_closed.assert_called_once_with(ident)
            self.assertFalse((output / 'close-0.json').exists())

    def test_detail_404_alone_does_not_confirm_an_unpublished_batch(self):
        client, fault = Mock(), Mock()
        client.call.return_value = (404, b'')
        row = dict(key={'sequence': 1}, checkpoint='B', branches=['branch-one', 'branch-two'])
        fault.read.return_value = row
        with TemporaryDirectory() as directory:
            fault.root = Path(directory)
            receipt = fault.root / 'observed-hidden.json'
            client.confirm_sdk_branch_closed.side_effect = [None, ValueError('Connect succeeded')]
            with self.assertRaisesRegex(ValueError, 'Connect succeeded'):
                observe_hidden_batch(client, fault, 'B', 2, row['key'])
            self.assertFalse(receipt.exists())
            self.assertEqual([call.args[0] for call in client.confirm_sdk_branch_closed.call_args_list],
                             row['branches'])

            client.confirm_sdk_branch_closed.side_effect = None
            self.assertEqual(observe_hidden_batch(client, fault, 'B', 2, row['key']), row)
            self.assertEqual(json.loads(receipt.read_bytes()), row)

    def test_branch_restore_selects_one_whole_root_deployment(self):
        opts = dict(gate_b=True, cold_fork=False, live_restore=False, branch_restore=True,
                    revision='stable-memcg-v1')
        validate_gate_selection(**opts)
        for other in (dict(live_restore=True), dict(cold_fork=True), dict(gate_c=True), dict(gate_b=False),
                      dict(revision='memcg-stable-v1')):
            with self.subTest(other=other), self.assertRaisesRegex(ValueError, 'branch Restore'):
                validate_gate_selection(**dict(opts, **other))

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
