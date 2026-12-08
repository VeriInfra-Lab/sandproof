import json
from pathlib import Path
import tempfile
import unittest

import check_seal as seal


class CaptureReadback(unittest.TestCase):
    def test_incomplete_or_historical_capture_is_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            receipt = Path(tmp)/'result.json'
            for previous in ({'complete': False}, {'complete': True, 'generated': {}}):
                receipt.write_text(json.dumps(previous))
                with self.assertRaisesRegex(ValueError, 'complete current CaptureCaller receipt'):
                    seal.current_caller.read(Path(tmp))

    def test_method_requires_current_body_provider_and_mapped_span(self):
        source = {'file': seal.SOURCE, 'begin_line': 788, 'end_line': 790}
        entry = dict(def_id=2, rust_name=seal.RUST, lean_name='CaptureCallerRust.sandbox_controller_core.' + seal.NAME,
                     lean_file=seal.MODULE, is_local=True, is_opaque=False, source=source)
        body = b'def model.World.logical_effect\n  original\n\n'
        captured = {seal.MODULE: body, 'translation.json': json.dumps({'functions': [entry]}).encode()}
        span = dict(file_id=0, beg={'line': 788}, end={'line': 790})
        traits = dict(files=[{'name': {'Local': seal.SOURCE}}],
                      fun_decls=[dict(def_id=2, body={'Structured': {}},
                                      item_meta={'opacity': 'Transparent', 'span': {'Untagged': {'data': span}}})])
        self.assertEqual(seal.lookup_body(captured, traits, {seal.MODULE: body}), body.rstrip())
        with self.assertRaisesRegex(ValueError, 'different complete'):
            seal.lookup_body(captured, traits, {seal.MODULE: body + b'-- stale'})
        span['beg']['line'] = 787
        with self.assertRaisesRegex(ValueError, 'mapped transparent'):
            seal.lookup_body(captured, traits, {seal.MODULE: body})


if __name__ == '__main__':
    unittest.main()
