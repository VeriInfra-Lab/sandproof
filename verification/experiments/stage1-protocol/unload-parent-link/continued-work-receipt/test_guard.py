"""Exercise the source and rejection boundaries of the recovered receipt probe."""
import unittest

import native
from guard_input import CALLER, END, ORIGINAL, ROOT, WRONG, observe_site, wrong_end


class GuardInputs(unittest.TestCase):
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
        log = ('the saved no-request receipt must reach the question unchanged\n'
               '  left: ("Returned", "CorruptStore", 0, "CorruptStore", 0)\n'
               ' right: ("NoRequest", "original question", 1, "original question", 2)\n'
               '    '+native.prior.READ+'\nFAILED. 0 passed; 1 failed;')
        native.assertion(log, native.MUTANT)
        for bad in (log.replace('"CorruptStore", 0', '"CorruptStore", 1', 1),
                    log.replace('Returned', 'NoRequest'), log.replace('"CorruptStore"', '"Sql"'),
                    'error: failed to compile'):
            with self.assertRaises(ValueError):
                native.assertion(bad, native.MUTANT)


if __name__ == '__main__':
    unittest.main()
