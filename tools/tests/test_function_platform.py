import subprocess
import contextlib
import io
import os
import tempfile
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

from tools import check_function_tests as entry


class SelectionTests(unittest.TestCase):
    def test_parallel_module_must_match_full_discovery(self):
        with self.assertRaisesRegex(ValueError, 'differs from discovered tests'):
            entry.light_module(('test_task_contract', []))

    @unittest.skipUnless(sys.platform == 'linux', 'Linux parallel tool entry')
    def test_parallel_linux_includes_serial_skips_and_failures(self):
        loader = unittest.TestLoader()
        for method in ('test_success', 'test_skip', 'test_failure'):
            class SerialCase(unittest.TestCase):
                def test_success(self):
                    pass

                def test_skip(self):
                    self.skipTest('required fixture')

                def test_failure(self):
                    self.fail('expected fixture failure')

            suite = unittest.TestSuite([loader.loadTestsFromName('test_task_contract'),
                                       SerialCase(method)])
            with self.subTest(method=method), contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(entry.run_parallel_linux(suite, 2), int(method != 'test_success'))

    def case(self, identity):
        result = unittest.FunctionTestCase(lambda: None)
        result.id = lambda: identity
        return result

    def test_linux_executes_all_cases_and_portable_reports_only_explicit_groups(self):
        ids = ['test_docs.DocTests.test_links',
               'test_template_build_windows.WindowBridgeTests.test_boundary',
               'test_new_module.Tests.test_new_case']
        for mode, expected in (('linux', ids), ('portable', [ids[0], ids[2]])):
            suite = unittest.TestSuite([self.case(name) for name in ids])
            selected, excluded = entry.partition(suite, mode)
            self.assertEqual([test.id() for test in selected], expected)
            self.assertEqual(sum(excluded.values()), 0 if mode == 'linux' else 1)

    def test_full_mode_requires_linux_and_supported_interpreter(self):
        for version in ((3, 9), (3, 11), (3, 14)):
            with patch.object(entry.sys, 'version_info', version), self.assertRaisesRegex(ValueError, 'Python'):
                entry.preflight('portable')
        for version in ((3, 12), (3, 13)):
            with patch.object(entry.sys, 'version_info', version), patch.object(entry.sys, 'platform', 'darwin'):
                entry.preflight('portable')
                with self.assertRaisesRegex(ValueError, 'require Linux'):
                    entry.preflight('linux')

    def test_declared_groups_exist_in_the_real_suite(self):
        suite = unittest.TestLoader().discover(str(entry.ROOT / 'tools/tests'))
        ids = {test.id() for test in entry.leaves(suite)}
        groups = {'.'.join(test_id.split('.')[:2]) for test_id in ids}
        self.assertEqual(set(entry.LINUX_GROUPS) - groups, set())
        self.assertEqual(set(entry.PRIVILEGED_GROUPS) - groups, set())
        self.assertEqual(set(entry.FROZEN_STAGE1_PROTOCOL_TESTS) - ids, set())

    def test_privileged_groups_are_reported_not_run_unless_host_has_root_and_tools(self):
        group = 'test_btrfs_delta.BtrfsDeltaRealLoopbackTests'
        ids = ['test_docs.DocTests.test_links', f'{group}.test_real_btrfs']
        for available, expected_selected in ((False, [ids[0]]), (True, ids)):
            suite = unittest.TestSuite([self.case(name) for name in ids])
            with patch.object(entry, 'privileged_group_available', return_value=available):
                selected, excluded = entry.partition(suite, 'linux')
            self.assertEqual([test.id() for test in selected], expected_selected)
            self.assertEqual(excluded, {} if available else {group: 1})

    def test_explicit_supported_interpreter_is_respected(self):
        root = Path(__file__).resolve().parents[2]
        result = subprocess.run(['bash', str(root / 'scripts/python-entry.sh'), '-c', 'print("chosen")'],
            env=os.environ | {'SANDPROOF_PYTHON': sys.executable},
            capture_output=True, text=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, 'chosen\n')

    def test_interpreter_rejection_stops_before_any_cargo_action(self):
        root = Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory() as temporary:
            stage = Path(temporary)
            rejected = stage / 'rejected-python'
            rejected.write_text('#!/bin/sh\necho "Python version rejected" >&2\nexit 17\n')
            rejected.chmod(0o700)
            cargo = stage / 'cargo'
            cargo.write_text('#!/bin/sh\ntouch "' + str(stage / 'cargo-ran') + '"\nexit 91\n')
            cargo.chmod(0o700)
            result = subprocess.run(['bash', str(root / 'scripts/check-function.sh')],
                env=os.environ | {'SANDPROOF_PYTHON': str(rejected),
                                  'PATH': str(stage) + os.pathsep + os.environ['PATH']},
                capture_output=True, text=True, timeout=10)
            self.assertEqual(result.returncode, 17, result.stderr)
            self.assertFalse((stage / 'cargo-ran').exists())
            self.assertNotIn('Functional checks passed', result.stdout)


if __name__ == '__main__':
    unittest.main()
