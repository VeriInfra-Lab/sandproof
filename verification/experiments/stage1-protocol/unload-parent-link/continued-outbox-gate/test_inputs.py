"""The wider extraction must retain the normal work body and the caller as a transparent root."""
import tempfile
import unittest
from pathlib import Path

import check_gate
from capture_row import READY, profile
from reader_view import CALL, SOME, bind_in_name, ready_functions


class GateInputs(unittest.TestCase):
    def test_profile_keeps_original_row_and_validator(self):
        before, joined = profile(), profile(ready=True)
        self.assertEqual(joined['roots'], [READY, *before['roots']])
        self.assertEqual(joined['charon_options']['start_from'], [READY])
        self.assertTrue(set(before['charon_options']['include']) <= set(joined['charon_options']['include']))
        self.assertEqual(joined['aeneas_options'], before['aeneas_options'])

    def test_call_site_cannot_replace_the_shared_validator(self):
        with tempfile.TemporaryDirectory() as tmp:
            folders = [Path(tmp) / name for name in ('normal', 'joined')]
            source = ''.join('def ' + name + ' := original\n/-- source -/\n' for name in check_gate.DECLARATIONS)
            for folder in folders:
                target = folder / 'generated' / check_gate.LIB
                target.mkdir(parents=True)
                (target / 'Funs.lean').write_text(source)
            check_gate.shared_work(*folders)
            target = folders[1] / 'generated' / check_gate.LIB / 'Funs.lean'
            target.write_text(source.replace('full.validate.validate_record := original',
                                             'full.validate.validate_record := changed'))
            with self.assertRaisesRegex(ValueError, 'different generated work'):
                check_gate.shared_work(*folders)

    def test_binder_spelling_only_changes_the_qualified_name_once(self):
        old = b'ArrayT1.Insts.RusqliteParamsParams.__bind_in'
        new = b'ArrayT1.Insts.RusqliteParamsParams.bindIn'
        source = b'__bind_in := ' + old
        changed = bind_in_name(source)
        self.assertEqual(changed, b'__bind_in := ' + new)
        self.assertEqual(changed.replace(new, old), source)
        for invalid in (changed, source + old, source + new):
            with self.assertRaises(ValueError):
                bind_in_name(invalid)

    def test_rejects_unrecognized_option_adapter(self):
        with self.assertRaisesRegex(ValueError, 'different compiler inventory'):
            ready_functions({SOME: '{T : Type} : T → Result (Option T)', CALL: 'String → Result Bool'})


if __name__ == '__main__':
    unittest.main()
