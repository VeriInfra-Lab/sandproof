import json
from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch

from tools import pr_scope_jobs as jobs
from tools.check_pr_policy import validate
from tools.pr_scope import checklist
from tools.tests.test_pr_policy import event


def scope():
    return {'change': 'Store update', 'impact': 'lookup callers', 'rust': ['unit/lib tests::matches'],
            'lean': ['Model/Lookup.lean'], 'other': ['original rejection driver']}


class ScopedAcceptanceTests(unittest.TestCase):
    def test_template_block_and_policy(self):
        pr = event()
        for raw in ('', 'null', '{}', '{"change":"a","change":"b"}'):
            pr['pull_request']['body'] = '```sandproof-scope\n'+raw+'\n```'
            self.assertIsNotNone(validate(pr))
        block = '```sandproof-scope\r\n'+json.dumps(scope())+'\r\n```'
        self.assertEqual(checklist(block), scope())
        with self.assertRaises(ValueError):
            checklist(block+'\n'+block)
        promotion = event(head='integration', base='main')
        promotion['pull_request'].pop('body')
        self.assertIsNone(validate(promotion))

    def test_only_exact_selectors(self):
        for name, items in [('rust', ['pkg/lib tests::*']), ('lean', ['../A.lean']),
                            ('lean', ['A.lean', 'A.lean']), ('rust', ['pkg/test:x --help'])]:
            manifest = dict(scope(), **{name: items})
            with self.subTest(name=name, items=items), self.assertRaises(ValueError):
                checklist('```sandproof-scope\n'+json.dumps(manifest)+'\n```')

    def test_zero_matches_fails_even_when_libtest_exits_zero(self):
        def empty(argv, log, *, env):
            log.write_text('test result: ok. 0 passed; 0 failed; 0 ignored; 3 filtered out\n')
        with tempfile.TemporaryDirectory() as tmp, patch.object(jobs, 'compile_tests', return_value='tests'), \
                patch.object(jobs, 'command', empty), self.assertRaisesRegex(ValueError, 'exactly one'):
            jobs.run_lane('rust', scope()['rust'], Path(tmp), {})

    def test_rust_binary_prepared_once_and_eight_cases_can_overlap(self):
        barrier = threading.Barrier(8, timeout=5)
        def check(argv, log, *, env):
            barrier.wait()
            log.write_text('test result: ok. 1 passed; 0 failed;\n')
        choices = [f'pkg/lib test_{i}' for i in range(8)]
        with tempfile.TemporaryDirectory() as tmp, patch.object(jobs, 'compile_tests', return_value='exe') as build, \
                patch.object(jobs, 'command', check):
            rows = jobs.run_lane('rust', choices, Path(tmp), {})
            self.assertEqual([r['selection'] for r in rows], choices)
            build.assert_called_once()

    def test_lanes_start_together_and_failure_is_retained(self):
        barrier = threading.Barrier(2, timeout=5)
        def lane(kind, selections, run, env):
            barrier.wait()
            if kind == 'lean':
                raise ValueError('kernel failed')
            return ['ran']
        with tempfile.TemporaryDirectory() as tmp, patch.object(jobs, 'run_lane', lane):
            run = Path(tmp)
            (run/'invocation.json').write_text('{}')
            self.assertEqual(jobs.execute(run, {'head':'abc', 'scope':scope()}), 1)
            result = json.loads((run/'result.json').read_text())
            self.assertEqual(result['errors'], {'lean':'kernel failed'})
            self.assertEqual(result['rust'], ['ran'])
