import tempfile
import unittest
from pathlib import Path

import capture_row
import check_row
import joint_view
from row_input import CALL, DIRECT, HERE, ROOT, VALIDATOR, WRONG, reader, variant_source


class RecoveredRowInputs(unittest.TestCase):
    def test_mutant_only_removes_binding_error_conversion(self):
        source = (ROOT / VALIDATOR).read_bytes()
        changed = variant_source(source, WRONG)
        self.assertEqual(changed.replace(DIRECT, CALL), source)
        self.assertEqual(variant_source(source, 'restored'), source)
        with self.assertRaises(ValueError):
            variant_source(changed, 'original')

    def test_same_reader_passes_selected_row_and_world_to_probe(self):
        call = b'    row.proof_recovered_row_binding_error(&world);\n'
        self.assertEqual(reader().count(call), 1)
        self.assertEqual(reader().replace(call, b''), (HERE.parent / 'continued-work-question/native.rs.in').read_bytes())

    def test_rejects_other_panics_build_failure_and_partial_capture(self):
        native = check_row.native
        log = native.MESSAGE + '\n    ' + native.replay.prior.READ + '\nFAILED. 0 passed; 1 failed;'
        native.check_output(log, WRONG)
        for bad in (log.replace(native.MESSAGE, 'different assertion'), 'could not compile', 'timeout'):
            with self.assertRaises(ValueError):
                native.check_output(bad, WRONG)
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            (folder / 'result.json').write_text('{"complete": false}')
            with self.assertRaisesRegex(ValueError, 'incomplete joint validation capture'):
                capture_row.read(folder, WRONG, folder)

    def test_namespace_resolution_keeps_the_complete_binding_body(self):
        header = 'namespace ' + capture_row.LIB + '\n'
        start = '/-- [' + capture_row.BINDING + ']:'
        stop = '/-- [' + capture_row.VALIDATE + ']:'
        body = (start + ' example -/\ndef f :=\n  capture.work.FullCaptureWorkRequest.valid\n' +
                '  capture.SourceProcessIdentity.Insts.CoreCmpPartialEqSourceProcessIdentity\n\n')
        raw = (header + body + stop + ' example -/\n').encode()
        view = joint_view.parameterized(raw, 'Funs')
        self.assertEqual(view.count(body.encode()), 1)
        self.assertEqual(view.count(b'local notation'), 2)
        for change in (raw.replace(stop.encode(), b''), raw.replace(b'FullCaptureWorkRequest.valid', b'x')):
            with self.assertRaises(ValueError):
                joint_view.parameterized(change, 'Funs')


if __name__ == '__main__':
    unittest.main()
