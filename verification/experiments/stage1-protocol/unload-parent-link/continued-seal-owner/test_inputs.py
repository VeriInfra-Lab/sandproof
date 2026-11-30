import json
from pathlib import Path
import shutil
import tempfile
import unittest

import check_seal as seal


class CaptureReadback(unittest.TestCase):
    def test_whole_capture_and_frozen_view_are_required(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            receipt = directory/'result.json'
            receipt.write_text(json.dumps({'complete': False}))
            with self.assertRaisesRegex(ValueError, 'complete CaptureCaller'):
                seal.full_capture(directory)
            base = seal.fields.parent.capture_work.ROOT/seal.FROZEN
            view = directory/'caller/lean'
            shutil.copytree(base, view)
            files = seal.fields.parent.capture_work.selection.generated_files
            receipt.write_text(json.dumps(dict(complete=True, generated=files(view))))
            seal.full_capture(directory)
            with (view/seal.MODULE).open('ab') as output:
                output.write(b'\n-- changed\n')
            with self.assertRaisesRegex(ValueError, 'after generation'):
                seal.full_capture(directory)
            receipt.write_text(json.dumps(dict(complete=True, generated=files(view))))
            with self.assertRaisesRegex(ValueError, 'complete upstream capture'):
                seal.full_capture(directory)


if __name__ == '__main__':
    unittest.main()
