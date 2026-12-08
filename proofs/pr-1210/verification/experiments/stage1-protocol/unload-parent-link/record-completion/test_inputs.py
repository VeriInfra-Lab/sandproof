"""Exercise provenance and overlap rejections using the original producer files."""
import hashlib
import tempfile
from pathlib import Path
import unittest

import check


class RecordInputTests(unittest.TestCase):
    def test_changed_native_generated_body(self):
        with tempfile.TemporaryDirectory() as directory:
            project = Path(directory)
            target = project/check.NATIVE
            target.mkdir()
            original = check.STAGE/'unload-base-provenance/extraction/native'/check.NATIVE
            for name in ('Types', 'Funs'):
                (target/(name + '.lean')).write_bytes(check.producer_view(name, (original/(name + '.lean')).read_bytes()))
            check.check_producer(project)
            body = target/'Funs.lean'
            data = body.read_bytes()
            field = b'generation := record.generation'
            self.assertEqual(data.count(field), 1)
            body.write_bytes(data.replace(field, b'generation := record.epoch'))
            with self.assertRaisesRegex(ValueError, 'changed original native snapshot view: Funs'):
                check.check_producer(project)

    def test_incompatible_shared_input_with_matching_digest(self):
        name = 'SandproofUnloadNativeSnapshot/Funs.lean'
        original = (check.STAGE/'unload-base-provenance/extraction/native'/name).read_bytes()
        with tempfile.TemporaryDirectory() as directory:
            p = Path(directory)/name
            p.parent.mkdir()
            p.write_bytes(original)
            files = {name: original}
            check.merge_inputs(files, Path(directory), {name: hashlib.sha256(original).hexdigest()})
            data = original.replace(b'generation := record.generation', b'generation := record.epoch')
            self.assertNotEqual(data, original)
            p.write_bytes(data)
            with self.assertRaisesRegex(ValueError, 'incompatible record and completion input'):
                check.merge_inputs(files, Path(directory), {name: hashlib.sha256(data).hexdigest()})


if __name__ == '__main__':
    unittest.main()
