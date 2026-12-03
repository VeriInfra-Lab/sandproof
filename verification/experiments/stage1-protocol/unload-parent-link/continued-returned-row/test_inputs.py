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


if __name__ == '__main__':
    unittest.main()
