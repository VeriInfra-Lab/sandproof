"""Check the exact production change and the separation of the two proof roots."""
import unittest

import check
from preparation import ANCHOR, HERE, ROOT, SOURCE, restore, selected


class MetadataInputs(unittest.TestCase):
    def test_restore(self):
        original = (ROOT/SOURCE).read_bytes()
        wrong = selected(original, 'early-count-guard')
        self.assertNotEqual(original, wrong)
        self.assertEqual(restore(wrong, original), original)
        for changed in (wrong, original + ANCHOR, original.replace(ANCHOR, b'')):
            with self.assertRaises(ValueError):
                selected(changed, 'original')
        with self.assertRaises(ValueError):
            restore(original, original)

    def test_shared_contract(self):
        # Traverse imports of the new physical pages. The provider's generated
        # positive and negative source-load modules are checked by check.py.
        local = {path.stem: path.read_bytes() for path in HERE.glob('*.lean.in')}
        external = {module.replace('.', '/') + '.lean' for data in local.values()
                    for module in check.history.views.imports(data)} - set(local)
        files = {**dict.fromkeys(external, b''), **local}
        correct = check.history.select(files, check.ROOTS['original'])
        wrong = check.history.select(files, check.ROOTS['early-count-guard'])
        for name in ('HistorySqlCase', 'HistorySqlConnection', 'HistorySqlReader', 'HistorySqlParentPort'):
            page = name + '.lean'
            self.assertEqual(correct[page], wrong[page])
        self.assertNotIn('SourceLoadErrors.lean', wrong)
        self.assertNotIn('HistorySqlPrefix.lean', wrong)
        self.assertNotIn('SourceLoadErrorsNegative.lean', correct)
        self.assertNotEqual(check.PROFILE['codec']['original']['inventory'],
                            check.PROFILE['codec']['early-count-guard']['inventory'])


if __name__ == '__main__':
    unittest.main()
