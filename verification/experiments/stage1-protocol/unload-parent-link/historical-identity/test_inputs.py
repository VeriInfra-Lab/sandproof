"""Reject wrong-scope Rust inputs and mixing the two theorem roots."""
import unittest

import check
from preparation import ANCHOR, HERE, RESTRICTED, ROOT, SOURCE, restore, selected


class HistoricalInputs(unittest.TestCase):
    def test_guard_round_trip(self):
        normal = (ROOT/SOURCE).read_bytes()
        wrong = selected(normal, 'same-operation')
        self.assertEqual(wrong.count(RESTRICTED), 1)
        self.assertEqual(restore(wrong, normal), normal)
        for changed in (normal + ANCHOR, normal.replace(ANCHOR, b''), wrong):
            with self.assertRaises(ValueError):
                selected(changed, 'correct')
        with self.assertRaises(ValueError):
            restore(normal, normal)

    def test_same_contract_and_witness(self):
        files = check.capture.sources.origin_files()
        files.update({p.stem: p.read_bytes() for p in HERE.glob('*.lean.in')})
        wrong = check.history.select(files, check.ROOTS['same-operation'])
        self.assertIn('HistoricalCase.lean', wrong)
        self.assertIn('HistoricalSpec.lean', wrong)
        self.assertNotIn('HistoricalPlans.lean', wrong)
        normal = {leaf: check.capture.digest(check.capture.sources.ROOT /
                  'verification/aeneas/stage1-protocol/source-origin/correct/SandproofSourceOrigin' / leaf)
                  for leaf in ('Types.lean', 'Funs.lean')}
        check.capture.check_generated('correct', normal, normal)
        check.capture.check_generated('same-operation', dict(normal, **{'Funs.lean': 'changed'}), normal)
        for variant, hashes in [('same-operation', {'Types.lean': normal['Types.lean']}), ('same-operation', normal), ('correct', dict(normal, **{'Funs.lean': 'changed'})),
                                ('same-operation', dict(normal, **{'Types.lean': 'other types'}))]:
            with self.assertRaises(ValueError):
                check.capture.check_generated(variant, hashes, normal)


if __name__ == '__main__':
    unittest.main()
