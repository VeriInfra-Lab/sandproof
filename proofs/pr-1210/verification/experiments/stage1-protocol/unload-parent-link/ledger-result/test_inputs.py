"""Check source and physical-input substitutions against the public ledger original."""
from pathlib import Path
import tempfile
import unittest

import source


class LedgerInputs(unittest.TestCase):
    def test_domain_rejection_drift(self):
        rust = (source.ROOT/source.SOURCE).read_bytes()
        source.check_rust(rust)
        before, reader = rust.split(b'fn original_result(', 1)
        old = b'core::Reject::ResultExpired'
        self.assertIn(old, reader.split(b'\n}', 1)[0])
        changed = before + b'fn original_result(' + reader.replace(old, b'core::Reject::Unauthorized', 1)
        with self.assertRaisesRegex(ValueError, 'Rust function changed'):
            source.check_rust(changed)

    def test_changed_installed_reader(self):
        with tempfile.TemporaryDirectory() as directory:
            project = Path(directory)
            target = project/source.NAMESPACE
            target.mkdir()
            raw = source.STAGE/'unload-base-provenance/extraction/ledger'/source.NAMESPACE
            for name in ('Types', 'Funs'):
                path = raw/(name + '.lean')
                (target/path.name).write_bytes(source.ledger_view(name, path.read_bytes()))
            source.ledger_source(project)
            path = target/'Funs.lean'
            data = path.read_bytes()
            expected = 'actor := (sandbox_controller_core.model.Actor.Tenant «local».owner)'.encode()
            self.assertEqual(data.count(expected), 1)
            path.write_bytes(data.replace(expected, b'actor := sandbox_controller_core.model.Actor.SystemController'))
            with self.assertRaisesRegex(ValueError, 'changed installed ledger reader: Funs'):
                source.ledger_source(project)


if __name__ == '__main__':
    unittest.main()
