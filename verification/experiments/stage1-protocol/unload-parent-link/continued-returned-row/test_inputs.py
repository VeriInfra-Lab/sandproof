from pathlib import Path
import tempfile
import unittest

from check_rows import compare
from capture_row import READY, profile


class ReturnedRowInputs(unittest.TestCase):
    def test_scan_extends_the_existing_ready_profile(self):
        before, after = [profile(ready=True, rows=r)['charon_options'] for r in (False, True)]
        self.assertEqual([READY], after['start_from'])
        self.assertEqual(before['opaque'], after['opaque'])
        self.assertLess(set(before['include']), set(after['include']))
        for name in ('scan_continued_rows', 'continued_row'):
            self.assertIn(READY.rsplit('::', 1)[0] + '::' + name, after['include'])
        with self.assertRaises(ValueError):
            profile(rows=True)

    def test_receipt_profile_retains_the_same_root_and_enables_every_identity_comparison(self):
        before, after = [profile(ready=True, rows=True, receipt=r)['charon_options'] for r in (False, True)]
        self.assertEqual(before['start_from'], after['start_from'])
        self.assertEqual(before['opaque'], after['opaque'])
        self.assertLess(set(before['include']), set(after['include']))
        for name in ('ActionIdentity', 'TenantId', 'SandboxId', 'OperationId', 'LogicalActionId',
                     'ResourceRef', 'ResourceKind', 'ResourceId'):
            ty = 'sandproof_protocol::' + name
            self.assertIn('sandproof_protocol::{core::cmp::PartialEq<' + ty + ',' + ty + '>}::eq', after['include'])
        with self.assertRaises(ValueError):
            profile(ready=True, receipt=True)

    def test_process_extends_the_same_validated_receipt(self):
        before, after = [profile(ready=True, rows=True, receipt=True, process=v)['charon_options'] for v in (False, True)]
        self.assertEqual(before['start_from'], after['start_from'])
        self.assertEqual(before['opaque'], after['opaque'])
        self.assertEqual(len(set(after['include']) - set(before['include'])), 5)
        with self.assertRaises(ValueError):
            profile(ready=True, rows=True, process=True)

    def test_activation_profile_extends_the_checked_process_view(self):
        opts = dict(ready=True, rows=True, receipt=True, process=True)
        before, after = [profile(**opts, activation=v)['charon_options'] for v in (False, True)]
        self.assertEqual(before['start_from'], after['start_from'])
        self.assertEqual(before['opaque'], after['opaque'])
        self.assertLess(set(before['include']), set(after['include']))
        self.assertIn('sandbox_controller_core::capture::continuation::*::activation_command', after['include'])
        with self.assertRaises(ValueError):
            profile(ready=True, rows=True, receipt=True, activation=True)

    def test_callback_drift_is_detected(self):
        with tempfile.TemporaryDirectory() as directory:
            a, b = [Path(directory) / name for name in ('a', 'b')]
            name = 'controller.lifecycle_inbox.source_work.full.continuation.continued_row'
            text = 'def ' + name + ' := ok input\n/-- callback -/\ndef\n  ' + name + '.closure := ok row\nend V\n'
            a.write_text(text)
            b.write_text(text)
            compare(a, b, 'continued_row', 2)
            for altered in (text.replace('ok row', 'ok input'), text.replace(name + '.closure', 'different')):
                b.write_text(altered)
                with self.assertRaisesRegex(ValueError, 'different generated'):
                    compare(a, b, 'continued_row', 2)

    def test_question_expands_only_owned_types_and_clone_methods(self):
        from clone_profile import GROUPS, extend_question
        opts = dict(ready=True, rows=True, receipt=True, process=True, activation=True)
        parent = profile(**opts)['charon_options']
        child = profile(**opts, question=True)['charon_options']
        self.assertEqual(child['start_from'], parent['start_from'])
        self.assertEqual(child['opaque'], parent['opaque'])
        fixed = {'include': []}
        extend_question(fixed)
        methods = [n for n in fixed['include'] if n.endswith('::clone')]
        self.assertEqual((35, 81), (len(methods), len(fixed['include'])))
        self.assertEqual(set(child['include']), set(parent['include']) | set(fixed['include']))
        for module, _, names, carried in GROUPS:
            for name in (names + ' ' + carried).split():
                self.assertIn(module + '::' + name, child['include'])
        with self.assertRaisesRegex(ValueError, 'historical command'):
            profile(ready=True, rows=True, receipt=True, process=True, question=True)


if __name__ == '__main__':
    unittest.main()
