"""Regressions for the exact Rust mutation, generated guard dictionaries and native value input."""
import unittest

from check_receipt import OPTION_EQ, RECEIPT, VM_EQ, retained_prefix, row
from control_input import COMPARE, SHORT, work_source
from native_values import module


class ReceiptInputs(unittest.TestCase):
    def test_mutation_changes_only_the_vm_guard(self):
        source = (row.ROOT / row.PARENT).read_bytes()
        wrong = work_source(source, RECEIPT)
        self.assertEqual(source.count(COMPARE), 1)
        self.assertEqual(wrong.count(SHORT), 1)
        self.assertEqual(wrong.replace(SHORT, COMPARE), source)
        with self.assertRaises(ValueError):
            work_source(wrong, RECEIPT)

    def test_only_two_whole_dictionaries_can_disappear(self):
        def dictionary(name):
            return b'/-- Trait implementation: [example] -/\nimpl_def ' + name.removesuffix('.eq').encode() + b' : T := body\n\n'
        original = b'namespace example\n' + dictionary(OPTION_EQ) + dictionary(VM_EQ) + b'/-- untouched -/\ndef f := value\n'
        stripped = retained_prefix(original)
        self.assertEqual(stripped, b'namespace example\n/-- untouched -/\ndef f := value\n')
        for bad in (original.replace(dictionary(VM_EQ), b''), original + dictionary(OPTION_EQ)):
            with self.assertRaises(ValueError):
                retained_prefix(bad)
        self.assertNotEqual(retained_prefix(original.replace(b'f := value', b'f := changed')), stripped)

    def test_digest_and_native_scalar_domains(self):
        self.assertIn(b'0#u64', module({'savedVm': 0}))
        self.assertIn(b'255#u8', module({'endBinding': [255] * 32}))
        for invalid in ({'endBinding': [0] * 31}, {'workBinding': [256] * 32},
                        {'generation': 2**64}, {'savedVm': True}):
            with self.assertRaises(ValueError):
                module(invalid)


if __name__ == '__main__':
    unittest.main()
