"""Regressions for the shared Rust mutation and isolation of the generated parent."""
import unittest

from check_order import EARLY, SYMBOL, row, work_source, wrong_parent


class SavedOrderInputs(unittest.TestCase):
    def test_only_validation_moves(self):
        source = (row.ROOT / row.PARENT).read_bytes()
        early = work_source(source, EARLY)
        call = b'    super::validate_record(record, world)?;\n'
        saved = b'    let Some(saved) = plan\n'
        self.assertEqual(source.count(call), 1)
        self.assertEqual(early.count(call), 1)
        self.assertEqual(source.replace(call, b''), early.replace(call, b''))
        self.assertGreater(source.index(call), source.index(saved))
        self.assertLess(early.index(call), early.index(saved))

    def test_projection_keeps_the_complete_second_declaration(self):
        prefix = b'-- preceding dependencies\n'
        marker = ('/-- [' + row.work.ROOT_FN + ']: location -/\ndef ' + SYMBOL + '\n').encode()
        ending = b'\nend SandproofJointRow\n'
        normal = prefix + marker + b' original\n' + ending
        early = prefix + marker + b' early\n' + ending
        self.assertIn(marker + b' early\n', wrong_parent(normal, early))
        for bad in (normal, b'-- drift\n' + early, early + marker, early.replace(marker, marker + b'\ndef extra\n')):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                wrong_parent(normal, bad)


if __name__ == '__main__':
    unittest.main()
