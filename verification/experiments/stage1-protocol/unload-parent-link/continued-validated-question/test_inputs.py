import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import check_question as check


class ValidatedQuestionInputs(unittest.TestCase):
    def test_same_probe_and_parent_for_both_controls(self):
        original, probe, tests = check.native.inputs()
        changed = check.native.select(original, 'local-key')
        self.assertNotEqual(original, changed)
        self.assertEqual(changed, original.replace(check.native.work.ORIGINAL, check.native.work.LOCAL_KEY))
        self.assertEqual(original, check.native.select(original, 'restored'))
        self.assertEqual(tests.count(b'row.proof_validated_question(&world);'), 1)
        self.assertLess(probe.index(b'super::validate_record'), probe.index(b'let question = work'))
        self.assertLess(probe.index(b'question.file_policy()'), probe.index(check.native.MESSAGE.encode()))

    def test_rejects_unrelated_failure(self):
        failure = '\n    ' + check.native.replay.prior.READ + '\nFAILED. 0 passed; 1 failed;'
        check.native.check_output(check.native.MESSAGE + failure, 'local-key')
        for broken in (failure, 'could not compile', check.native.MESSAGE + ' timed out'):
            with self.assertRaises(ValueError):
                check.native.check_output(broken, 'local-key')

    def test_byte_identical_generated_definition_required(self):
        body = b'def\n  full.check\n  (x : A) := do\n  f x\n\n'
        self.assertEqual(check.definition(body, 'full.check'), body.rstrip())
        for broken in (body.replace(b'full.check', b'full.checked'), body * 2):
            with self.assertRaises(ValueError):
                check.definition(broken, 'full.check')

    def test_reservation_provider_and_compiler_inputs_are_pinned(self):
        pins = json.loads((check.HERE / 'inputs.json').read_bytes())
        self.assertEqual(len(pins['reservation']), 10)
        self.assertEqual(set(pins['validator']), {'translation.json'} | {
            check.validator.LIB + '/' + name + '.lean'
            for name in ('Funs', 'Types', 'TypesExternal_Template', 'FunsExternal_Template')})
        with TemporaryDirectory() as tmp:
            folder = Path(tmp)
            for name in pins['reservation']:
                (folder / name).write_text('changed input\n')
            with self.assertRaises(ValueError):
                check.reservations(folder, folder)


if __name__ == '__main__':
    unittest.main()
