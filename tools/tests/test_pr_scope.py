import json
from pathlib import Path
import subprocess
import tempfile
import threading
from types import SimpleNamespace
import unittest
from unittest.mock import call, patch

from tools import ci_pr_scope
from tools import pr_scope_jobs as jobs
from tools.check_pr_policy import validate
from tools.pr_scope import checklist
from tools.tests.test_pr_policy import event


class NingStorageAdmissionTests(unittest.TestCase):
    GIB = 1024**3
    ROOT = '/data2/sandproof'
    EVIDENCE = ROOT + '/validation/evidence'
    DU = ['/usr/bin/du', '-sx', '-B1', '--']
    SUDO = ['/usr/bin/sudo', '-n', '--']

    def setUp(self):
        self.enterContext(patch.object(Path, 'is_mount', return_value=True))
        self.enterContext(patch.object(Path, 'read_text', return_value='2048\n'))
        self.disk = self.enterContext(patch.object(ci_pr_scope.shutil, 'disk_usage'))
        self.du = self.enterContext(patch.object(ci_pr_scope.subprocess, 'check_output'))

    def test_device_fast_path_still_checks_hot_evidence(self):
        self.disk.return_value = SimpleNamespace(used=2048*self.GIB - 1, free=48*self.GIB)
        self.du.return_value = f'{20*self.GIB - 1}\t{self.EVIDENCE}\n'
        ci_pr_scope.admit_space()
        self.du.assert_called_once_with([*self.DU, self.EVIDENCE], text=True)

    def test_managed_allocation_counts_private_paths_via_fixed_system_reader(self):
        self.disk.return_value = SimpleNamespace(used=2049*self.GIB, free=48*self.GIB)
        self.du.side_effect = [f'{2048*self.GIB - 1}\t{self.ROOT}\n', f'4096\t{self.EVIDENCE}\n']
        ci_pr_scope.admit_space()
        self.assertEqual(self.du.call_args_list, [
            call([*self.SUDO, *self.DU, self.ROOT], text=True),
            call([*self.DU, self.EVIDENCE], text=True),
        ])

    def test_all_three_budget_edges_remain_independent(self):
        readings = (
            (2047*self.GIB, 48*self.GIB - 1, [], 0),
            (2048*self.GIB, 48*self.GIB, [f'{2048*self.GIB}\t{self.ROOT}\n'], 1),
            (2047*self.GIB, 48*self.GIB, [f'{20*self.GIB}\t{self.EVIDENCE}\n'], 1),
        )
        for used, free, outputs, count in readings:
            with self.subTest(used=used, free=free):
                self.disk.return_value = SimpleNamespace(used=used, free=free)
                self.du.reset_mock()
                self.du.side_effect = outputs
                with self.assertRaisesRegex(ValueError, 'ning admission budget reached'):
                    ci_pr_scope.admit_space()
                self.assertEqual(self.du.call_count, count)

    def test_partial_or_malformed_workspace_readback_refuses_admission(self):
        self.disk.return_value = SimpleNamespace(used=2048*self.GIB, free=48*self.GIB)
        command = [*self.SUDO, *self.DU, self.ROOT]
        for result, error in (
            (subprocess.CalledProcessError(1, command, output=f'1\t{self.ROOT}\n'), 'unreadable'),
            (f'1\t{self.EVIDENCE}\n', 'invalid'),
            (f'-1\t{self.ROOT}\n', 'invalid'),
        ):
            with self.subTest(error=error, result=result):
                self.du.reset_mock()
                self.du.side_effect = [result]
                with self.assertRaisesRegex(ValueError, error):
                    ci_pr_scope.admit_space()
                self.du.assert_called_once_with(command, text=True)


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
