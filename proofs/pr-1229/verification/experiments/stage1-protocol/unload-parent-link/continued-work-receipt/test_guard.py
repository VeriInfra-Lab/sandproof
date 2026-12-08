"""Exercise the source and rejection boundaries of the recovered receipt probe."""
import hashlib
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import current_caller
import native
from guard_input import CALLER, END, ORIGINAL, ROOT, WRONG, observe_site, wrong_end


class GuardInputs(unittest.TestCase):
    def test_current_capture_runs_its_own_driver_even_in_a_v4_session(self):
        import caller_capture
        key = 'SANDPROOF_PAUSE_RECEIPT_CORRECT_CAPTURE'
        with patch.dict(os.environ, {key: '/pause-receipt/provider'}):
            env = caller_capture.environment(Path('/run/v3'), Path('/tools/aeneas'))
            self.assertNotIn(key, env)
            self.assertEqual(env['SANDPROOF_CAPTURE_OUTPUT'], '/run/v3/caller')
            self.assertEqual(os.environ[key], '/pause-receipt/provider')

    def test_all_generated_bytes_belong_to_one_capture(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            files = {'Funs.lean': b'current body', 'translation.json': b'current mapping'}
            expected = {n: hashlib.sha256(b).hexdigest() for n,b in files.items()}
            for n,b in files.items():
                (folder/n).write_bytes(b)
            self.assertEqual(current_caller.outputs(folder, expected), files)
            (folder/'translation.json').write_bytes(b'historical mapping')
            with self.assertRaisesRegex(ValueError, 'different current'):
                current_caller.outputs(folder, expected)
            (folder/'translation.json').unlink()
            with self.assertRaisesRegex(ValueError, 'incomplete or extra'):
                current_caller.outputs(folder, expected)
            (folder/'translation.json').write_bytes(files['translation.json'])
            (folder/'extra.lean').touch()
            with self.assertRaisesRegex(ValueError, 'incomplete or extra'):
                current_caller.outputs(folder, expected)

    def test_capture_options_and_all_workspace_sources_are_bound(self):
        inventory = json.loads(current_caller.INVENTORY.read_bytes())
        view = dict(crate_name='sandbox_controller_core',
                    options=dict(inventory['options'], dest_file='/tmp/caller.llbc'),
                    target_information=[{'key': 'x86_64-unknown-linux-gnu'}],
                    files=[dict(name={'Local': n}, contents='') for n in inventory['embedded']])
        data = dict(has_errors=False, translated=view)
        current_caller.source_view(data, inventory)
        view['options']['no_typecheck'] = True
        with self.assertRaisesRegex(ValueError, 'extraction profile'):
            current_caller.source_view(data, inventory)
        view['options']['no_typecheck'] = False
        view['files'].append(dict(name={'Local': '/another/core.rs'}, contents=''))
        with self.assertRaisesRegex(ValueError, 'local CaptureCaller source set'):
            current_caller.source_view(data, inventory)

    def test_changed_getter_is_only_no_request(self):
        original = (ROOT/END).read_bytes()
        self.assertEqual(wrong_end(original).replace(WRONG, ORIGINAL), original)
        for bad in (wrong_end(original), original + ORIGINAL):
            with self.assertRaises(ValueError):
                wrong_end(bad)

    def test_unique_completed_constructor_is_observed(self):
        original = (ROOT/CALLER).read_bytes()
        traced = observe_site(original)
        self.assertIn(b'super::proof_observe_work_question(OriginalContinueWorkRequest::from_ended_source(', traced)
        self.assertEqual(traced.count(b'super::proof_observe_work_question'), 1)
        with self.assertRaises(ValueError):
            observe_site(traced)
        with self.assertRaises(ValueError):
            observe_site(original + original)

    def test_wrong_variant_must_reach_both_rejections_without_a_construction(self):
        log = ('decoded receipt kinds=25; early reads=0; optional reads=2\n'
               'recovered work at unavailable outbox: work refused; constructions=0\n'
               'source process reads: [("refused", 0), ("refused", 0), ("refused", 0), ("refused", 0), ("refused", 0)]\n'
               'activation filter: ("work refused", 0) ("work refused", 0)\n'
               'filtered outbox by Pause and original operation: ("work refused", 0) ("work refused", 0)\n'
               'ordered outbox errors: (("CorruptStore", 0), ("CorruptStore", 0))\n'
               'the saved no-request receipt must reach the question unchanged\n'
               '  left: ("Returned", "CorruptStore", 0, "CorruptStore", 0)\n'
               ' right: ("NoRequest", "original question", 1, "original question", 2)\n'
               '    '+native.prior.READ+'\nFAILED. 0 passed; 1 failed;')
        native.assertion(log, native.MUTANT)
        with self.assertRaisesRegex(ValueError, 'complete question'):
            native.assertion(log + 'returned work copy: same original; six single-field differences', native.MUTANT)
        for bad in (log.replace('activation filter:', 'activation skipped:'), log.replace('source process reads:', 'changed source:'), log.replace('early reads=0', 'early reads=1'), log.replace('"CorruptStore", 0', '"CorruptStore", 1', 1),
                    log.replace('Returned', 'NoRequest'), log.replace('"CorruptStore"', '"Sql"'),
                    log.replace('work refused;', 'outbox prepare;'), log.replace('constructions=0', 'constructions=1'),
                    log.replace('original operation:', 'other operation:'), log.replace('ordered outbox errors:', 'late error:'), 'error: failed to compile'):
            with self.assertRaises(ValueError):
                native.assertion(bad, native.MUTANT)


if __name__ == '__main__':
    unittest.main()
