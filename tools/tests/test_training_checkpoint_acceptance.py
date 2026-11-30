"""Test the acceptance reader and public boundary using synthetic transcripts."""
import copy
import errno
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import Mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tests/system'))

import training_checkpoint_acceptance as acceptance
from _training_checkpoint_routes import CheckpointRoutes
from lifecycle_unload_scenario import PublicStatusMismatch


SHA = 'a' * 64
KEY = {'deployment': 'deployment-1', 'owner': 'tenant-1', 'window': 1, 'sequence': 3}


def evidence(name):
    scenario = acceptance.CASES[name]
    observed = lambda n, file: dict(pid=8, start_ticks=9, counter=n, offset=n, file=file, nonce=SHA)
    operation = dict(key=KEY, state=scenario.result, result_sha256=SHA, decisions=1, candidate_builds=1)
    if scenario.result == 'rejected':
        operation = dict(key=KEY, state='rejected', http_status=429, query_status=404,
                         decisions=0, candidate_builds=0)
    writer = dict(pid=10, start_ticks=11)
    values = {
        'b12': observed(12, 'twelve'),
        'saved': dict(checkpoint='checkpoint-B', key=dict(KEY, sequence=2), state='ready'),
        'c20': observed(20, 'twenty'),
        'operation': operation,
        'fault': dict(point=scenario.fault, key=KEY, hits=1, durable_before=False,
                      durable_after='.after-commit' in scenario.fault,
                      errno=errno.ENOSPC if name == 'save-enospc' else None, raw_sha256=SHA),
        'replay': operation.copy(),
        'writer-started': writer,
        'writer-exit': dict(process=writer.copy(), gone=True),
        'old-authority-denied': 401,
        'after': observed(20, 'twenty') if scenario.batch == 'C' else observed(12, 'twelve'),
        'first-command': observed(21, 'twenty') if scenario.batch == 'C' else observed(13, 'twelve'),
        'c21': observed(21, 'twenty'),
        'prior-save-readable': 'checkpoint-B',
        'unloaded': dict(vmm=writer, gone=True),
    }
    rows = [dict(event=step, monotonic_ns=i, value=values[step])
            for i, step in enumerate(scenario.steps)]
    empty = {kind: [] if kind in ('processes', 'vmms') else {} for kind in acceptance.RESOURCES}
    active = {kind: [writer] if kind in ('processes', 'vmms') else {'owned': 1}
              for kind in acceptance.RESOURCES}
    material = dict(checkpoint='checkpoint-B', manifest_sha256=SHA, base_image_sha256=SHA,
                    objects=[dict(role=role, id=role, sha256=SHA, bytes=8192)
                             for role in ('frozen-layer', 'criu-image')])
    return dict(steps=rows, resources=dict(before=empty, active=active, after=copy.deepcopy(empty)),
                timing_ns=dict.fromkeys(acceptance.TIMINGS, 1),
                resource_samples=[dict(monotonic_ns=ticks, memory_bytes=100, disk_bytes=100,
                                       written_bytes=100) for ticks in (0, len(rows))],
                material=material, workset_mib=512 if name == 'coexistence-budget' else 0)


class ReceiptTests(unittest.TestCase):
    def test_reply_loss_rejects_wrong_key_duplicate_candidate_and_unconfirmed_old_writer(self):
        name = 'selection-reply-loss'
        scenario = acceptance.CASES[name]
        acceptance.check_case(evidence(name), scenario, SHA)
        mutations = (
            ('fault', 'key', dict(KEY, sequence=8), 'match the original operation'),
            ('replay', 'candidate_builds', 2, 'did not replay uniquely'),
            ('writer-exit', 'gone', False, 'writer still present'),
            ('after', 'nonce', 'b' * 64, 'lost the original RAM-only nonce'),
        )
        for event, field, value, message in mutations:
            with self.subTest(event=event):
                report = evidence(name)
                row = next(row for row in report['steps'] if row['event'] == event)
                row['value'][field] = value
                with self.assertRaisesRegex(ValueError, message):
                    acceptance.check_case(report, scenario, SHA)

    def test_redis_and_sqlite_commit_sides_are_independent(self):
        for name in ('redis-before-commit', 'redis-after-commit',
                     'sqlite-before-commit', 'sqlite-after-commit'):
            scenario = acceptance.CASES[name]
            with self.subTest(case=name):
                report = evidence(name)
                acceptance.check_case(report, scenario, SHA)
                sqlite = evidence('sqlite-after-commit')
                wrong_side = evidence('sqlite-before-commit') if name == 'sqlite-after-commit' else sqlite
                report['steps'][4] = wrong_side['steps'][4]
                with self.assertRaisesRegex(ValueError, 'match the original operation'):
                    acceptance.check_case(report, scenario, SHA)

    def test_enospc_must_preserve_c_and_material_and_settle_resources(self):
        name = 'save-enospc'
        scenario = acceptance.CASES[name]
        acceptance.check_case(evidence(name), scenario, SHA)
        report = evidence(name)
        report['steps'][3]['value']['errno'] = None
        with self.assertRaisesRegex(ValueError, 'native errno'):
            acceptance.check_case(report, scenario, SHA)
        report = evidence(name)
        report['resources']['after']['volumes']['leaked'] = 1
        with self.assertRaisesRegex(ValueError, 'resource leak'):
            acceptance.check_case(report, scenario, SHA)
        report = evidence(name)
        report['material']['objects'].pop()
        with self.assertRaisesRegex(ValueError, 'frozen layers and process images'):
            acceptance.check_case(report, scenario, SHA)

    def test_coexistence_denial_does_not_accept_an_operation(self):
        name = 'coexistence-budget'
        scenario = acceptance.CASES[name]
        report = evidence(name)
        acceptance.check_case(report, scenario, SHA)
        for row in report['steps']:
            if row['event'] == 'operation':
                row['value']['query_status'] = 200
        with self.assertRaisesRegex(ValueError, 'rejection created original work'):
            acceptance.check_case(report, scenario, SHA)

    def test_json_refuses_duplicate_fields(self):
        with self.assertRaisesRegex(ValueError, 'duplicate JSON key'):
            json.loads('{"batch":"B","batch":"C"}', object_pairs_hook=acceptance.unique_keys)


class RouteTests(unittest.TestCase):
    def test_replay_queries_the_original_window_after_unknown_commit(self):
        lifecycle = Mock(window=1)
        lifecycle.key.side_effect = lambda sequence: dict(KEY, window=lifecycle.window, sequence=sequence)
        routes = CheckpointRoutes(lifecycle)
        request = routes.request(3, dict(kind='delete', checkpoint='checkpoint-B'))
        lifecycle.window = 2
        lifecycle.remaining.return_value = 0
        lifecycle.read_json.side_effect = [
            PublicStatusMismatch(500, 200),
            dict(operation=KEY, outcome=dict(state='reconciling')),
            dict(operation=KEY, outcome=dict(state='ready', completion=dict(kind='deleted'))),
        ]
        self.assertEqual(routes.completion(request, 'deleted'), {'kind': 'deleted'})
        self.assertEqual([call.args for call in lifecycle.read_json.call_args_list],
                         [('GET', '/sandproof/lifecycle/operations/1/3')] * 3)

    def test_fork_is_sent_once_to_the_checkpoint_branch_batch_route(self):
        lifecycle = Mock(window=1)
        lifecycle.key.return_value = KEY
        routes = CheckpointRoutes(lifecycle)
        body = routes.request(3, dict(kind='fork', count=4,
                                      source=dict(kind='checkpoint', checkpoint='checkpoint-B')))
        lifecycle.read_json.return_value = {'operation': KEY}
        routes.submit(body)
        lifecycle.read_json.assert_called_once_with(
            'POST', '/sandproof/lifecycle/checkpoints/checkpoint-B/branch-batches',
            key=lifecycle.owner_key, body=body, status=202)
