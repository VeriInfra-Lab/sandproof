import unittest

import check_getter as check


class GetterInputs(unittest.TestCase):
    def test_requires_equal_common_sources_in_both_directions(self):
        common = {str(i): b'actual input' for i in range(271)}
        work = dict(common, parent=b'work')
        getter = dict(common, getter=b'getter')
        self.assertEqual(check.combine(work, getter), work | getter)
        for missing, altered in ((work | {'getter': b'getter'}, getter),
                                 (work, {k: v for k, v in getter.items() if k != '0'}),
                                 (work, getter | {'0': b'another type view'})):
            with self.assertRaisesRegex(ValueError, 'shared sources'):
                check.combine(missing, altered)


if __name__ == '__main__':
    unittest.main()
