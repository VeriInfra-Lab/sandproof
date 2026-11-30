from pathlib import Path
import tempfile
import unittest

from action_input import ATTEMPT, HERE, OWNER, SOURCE, WRONG, action_source, tests
import capture_action
from unload_audit_driver import load

native = load(HERE / 'native.py')


class SelectedAction(unittest.TestCase):
    def test_incomplete_action_capture_cannot_supply_a_closure(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            (folder / 'result.json').write_text('{"complete": false}')
            with self.assertRaisesRegex(ValueError, 'complete actual match capture'):
                capture_action.read(folder, WRONG, folder)

    def test_wrong_source_drops_only_the_current_attempt(self):
        original = (native.prior.ROOT / SOURCE).read_bytes()
        other = action_source(original, WRONG)
        self.assertEqual(other.replace(OWNER, OWNER + ATTEMPT, 1), original)
        self.assertEqual(action_source(original, 'restored'), original)
        with self.assertRaises(ValueError):
            action_source(other, WRONG)

    def test_probe_receives_the_selected_row_and_original_world(self):
        call = b'    full::proof_check_selected_action_attempt(row, &world);\n'
        self.assertEqual(tests().count(call), 1)
        self.assertEqual(tests().replace(call, b''), (HERE.parent / 'continued-work-question/native.rs.in').read_bytes())

    def test_wrong_program_must_reach_its_stale_attempt_assertion(self):
        text = native.MESSAGE + '\n    ' + native.prior.READ + '\nFAILED. 0 passed; 1 failed;'
        native.assertion(text, WRONG)
        for wrong in (text.replace(native.MESSAGE, 'different assertion'), text.replace(native.prior.READ, 'setup'),
                      'could not compile the test', 'timed out'):
            with self.assertRaises(ValueError):
                native.assertion(wrong, WRONG)


if __name__ == '__main__':
    unittest.main()
