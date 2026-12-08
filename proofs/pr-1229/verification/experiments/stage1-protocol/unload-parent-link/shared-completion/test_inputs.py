"""Reject a changed Rust provider even after updating its candidate digest."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import check


class SharedInputTests(unittest.TestCase):
    def test_changed_startup_body_with_matching_file_digest(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            reviewed = check.check_provider_sources()
            for name in reviewed:
                (root/name).parent.mkdir(parents=True, exist_ok=True)
                (root/name).write_bytes((check.ROOT/name).read_bytes())
            name = 'controller-service/src/controller/lifecycle_inbox/readiness/snapshot.rs'
            path = root/name
            source = path.read_bytes()
            at = source.index(b' fn startup_records<')
            old = b'.ok_or(JournalError::CorruptStore)?'
            self.assertIn(old, source[at:])
            changed = source[:at] + source[at:].replace(old, b'.ok_or(JournalError::UnsupportedInput)?', 1)
            path.write_bytes(changed)
            reviewed[name]['current'] = check.sha(changed)
            (root/'provider-sources.json').write_text(json.dumps(reviewed))
            with patch.object(check, 'ROOT', root), patch.object(check, 'HERE', root):
                with self.assertRaisesRegex(ValueError, 'changed provider Rust function: startup_records'):
                    check.check_provider_sources()

    def test_vec_provider_must_have_same_body(self):
        name = 'SandproofStage1Request/SharedValueBindings.lean'
        original, _ = check.original_inputs()
        shared = original[name]
        safe = b'.ok (decide (values.val.length = 0))'
        self.assertEqual(shared.count(safe), 1)
        native = (check.ROOT/'verification/aeneas/foundations/SandproofFoundations/FunsExternal.lean').read_bytes()
        with self.assertRaisesRegex(ValueError, 'Vec.is_empty declarations differ'):
            check.connect_native({name: shared.replace(safe, b'.ok false')},
                                 {'SandproofFoundations/FunsExternal.lean': native})


if __name__ == '__main__':
    unittest.main()
