import unittest

import native
from control_input import CASES, COMPARE, EARLY, RECEIPT, SAVED, SHORT, VALIDATE, work_source


class ControlInputs(unittest.TestCase):
    def test_only_the_two_expected_rust_edits(self):
        original = (native.guard.ROOT / native.guard.CALLER).read_bytes()
        self.assertEqual(work_source(original, 'original'), original)
        self.assertEqual(work_source(original, 'restored'), original)
        early = work_source(original, EARLY)
        pair = VALIDATE + SAVED
        self.assertEqual(early.count(pair), 1)
        self.assertEqual(early.count(COMPARE), original.count(COMPARE))
        self.assertEqual(early.splitlines().count(VALIDATE.rstrip()), original.splitlines().count(VALIDATE.rstrip()))
        shortened = work_source(original, RECEIPT)
        self.assertEqual(shortened.replace(SHORT, COMPARE), original)
        for changed in (early, shortened):
            with self.assertRaises(ValueError):
                work_source(changed, 'original')

    def test_each_mutant_must_fail_at_its_own_observation(self):
        for case, (suite, marker, left, right) in native.FAILURES.items():
            test = native.SUITES[suite][1]
            log = f'{marker}\n  left: {left}\n right: {right}\n    {test}\nFAILED. 0 passed; 1 failed;'
            self.assertEqual(native.check_test(log, test, case, suite), 101)
            for bad in (log.replace(marker, 'elsewhere'), log.replace(left, right, 1),
                        log.replace(test, 'other test'), 'error: compilation failed'):
                with self.assertRaises(ValueError):
                    native.check_test(bad, test, case, suite)
            for other in set(CASES) - {case}:
                with self.assertRaises(ValueError):
                    native.check_test(log, test, other, suite)

    def test_unchanged_cross_control_must_run_the_exact_test(self):
        for suite, (_, test) in native.SUITES.items():
            passed = f'test {test} ... ok\ntest result: ok. 1 passed; 0 failed;'
            for case in CASES:
                if case in native.FAILURES and native.FAILURES[case][0] == suite:
                    with self.assertRaises(ValueError):
                        native.check_test(passed, test, case, suite)
                else:
                    self.assertEqual(native.check_test(passed, test, case, suite), 0)
                    with self.assertRaises(ValueError):
                        native.check_test(passed.replace(test, 'unrelated'), test, case, suite)


if __name__ == '__main__':
    unittest.main()
