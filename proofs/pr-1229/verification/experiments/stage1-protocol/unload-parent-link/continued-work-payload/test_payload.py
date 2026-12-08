"""Check the admitted getter, complete projection, and the two native rejection oracles."""
import unittest

import native
from payload_input import CALLER, FULL, ROOT, WORKER, POLICY, SWAP, GETTER, FILE_FIELD, variant
from payload_sources import declaration, mapping


class PayloadTests(unittest.TestCase):
    def test_mutate_only_the_declared_call(self):
        full = (ROOT / FULL).read_bytes()
        work = (ROOT / CALLER).read_bytes()
        changed_full, same_work = variant(full, work, WORKER)
        self.assertNotEqual(changed_full, full)
        self.assertEqual(work, same_work)
        same_full, changed_work = variant(full, work, POLICY)
        self.assertEqual(full, same_full)
        self.assertNotEqual(work, changed_work)
        self.assertEqual((full, work), variant(full, work, 'restored'))
        with self.assertRaises(ValueError):
            variant(full + GETTER, work, WORKER)
        with self.assertRaises(ValueError):
            variant(full, work.replace(FILE_FIELD, b''), POLICY)

    def test_distinct_failures_and_counts(self):
        ending = '\n    ' + native.READ + '\nFAILED. 0 passed; 1 failed;'
        worker = ('key and Full come from the same retained capture\n'
                  'left: (false, "CorruptStore", 0)\nright: (true, "question", 1)' + ending)
        policy = 'the recovered question must use the selected sandbox file policy\nleft: 8\nright: 9' + ending
        self.assertEqual(native.evidence(WORKER, worker), 101)
        self.assertEqual(native.evidence(POLICY, policy), 101)
        swapped = ('the recovered question must preserve both receipt bindings\n'
                   'left: (false, true, false, true)\nright: (true, false, true, false)' + ending)
        self.assertEqual(native.evidence(SWAP, swapped), 101)
        for case, report in ((POLICY, worker), (WORKER, policy), (POLICY, policy.replace('right: 9', 'right: 7')),
                             (WORKER, worker.replace('CorruptStore", 0', 'CorruptStore", 1')),
                             (SWAP, swapped.replace('false, true, false, true', 'true, true, false, true'))):
            with self.subTest(case=case), self.assertRaises(ValueError):
                native.evidence(case, report)

    def test_exact_method_and_opacity(self):
        text = b'def exact\n  (r : R) := r.full\n\ndef exact_other\n  (r : R) := r.worker\n\n'
        self.assertEqual(declaration(text, 'exact'), text.split(b'\n\n')[0])
        with self.assertRaises(ValueError):
            declaration(text + text, 'exact')
        row = dict(rust_name='r', lean_name='l', lean_file='f', source=dict(file='s'), is_local=True, is_opaque=False)
        self.assertEqual(mapping([row], 'r', 'l', 'f', 's'), row)
        for inputs in ([row, row], [dict(row, is_opaque=True)], [dict(row, is_local=False)], [dict(row, lean_name='other')]):
            with self.assertRaises(ValueError):
                mapping(inputs, 'r', 'l', 'f', 's')


if __name__ == '__main__':
    unittest.main()
