"""Regressions for installing the entire generated parent and limiting the real mutation."""
import unittest

import check_parent as check


class ParentInputs(unittest.TestCase):
    def test_only_the_final_operation_is_replaced(self):
        original = b'before\n' + check.KEEP + b'continued\n'
        wrong = original.replace(check.KEEP, check.LOCAL)
        check.changed_operation(original, wrong)
        for other in (original, wrong.replace(b'.operation', b'.sandbox'), wrong + b'-- changed another guard'):
            with self.assertRaisesRegex(ValueError, 'constructor identity'):
                check.changed_operation(original, other)
        with self.assertRaisesRegex(ValueError, 'constructor identity'):
            check.changed_operation(original + check.KEEP, wrong + check.LOCAL)

    def test_installs_the_complete_declaration(self):
        header = b'def ' + check.WORK.encode() + b'\n'
        block = header + b'  (record : Row) := do\n  read record\n'
        body = b'namespace Rust\n' + block + b'\nend Rust\n'
        template = b'namespace Actual\n' + check.MARK + b'\n\nend Actual\n'
        self.assertEqual(check.install(body, template), b'namespace Actual\n' + block + b'\nend Actual\n')
        for raw, view in ((body + body, template), (b'', template), (body, template + check.MARK)):
            with self.assertRaisesRegex(ValueError, 'one complete'):
                check.install(raw, view)
        with self.assertRaisesRegex(ValueError, 'differs'):
            check.install(body, template.replace(check.MARK, check.MARK + b'\n  extra_effect'))

    def test_correct_and_wrong_use_the_same_constructor_contract(self):
        spec = (check.HERE / 'WorkParentSpec.lean.in').read_text()
        original = (check.HERE / 'WorkParentConstruction.lean.in').read_text()
        wrong = (check.HERE / 'WorkParentLocalKeyCase.lean.in').read_text()
        self.assertIn('def ConstructorCall', spec)
        self.assertIn(': ConstructorCall base (actual base)', original)
        self.assertIn(': ¬ ConstructorCall base (wrong base)', wrong)
        self.assertNotIn('import WorkParentConstruction', wrong)
        self.assertNotIn('import WorkParentPrefix', wrong)


if __name__ == '__main__':
    unittest.main()
