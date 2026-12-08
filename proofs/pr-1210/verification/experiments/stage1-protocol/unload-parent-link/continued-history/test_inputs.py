"""Regression checks for the generated caller and the archived source-origin inputs."""
import unittest

import sources


class HistoryInputs(unittest.TestCase):
    def test_changed_caller(self):
        raw = (sources.READER/'extraction/Funs.lean').read_bytes()
        installed = sources.reader_files()['SandproofUnloadContinuedReady/Funs.lean']
        sources.check_reader(raw, installed)
        before, body = installed.split(sources.READY)
        call = b'controller.lifecycle_inbox.source_work.full.continuation.historical_identity'
        self.assertIn(call, sources.ready_body(installed))
        changed = before + sources.READY + body.replace(call, b'ignored_identity', 1)
        with self.assertRaisesRegex(ValueError, 'differs from the generated body'):
            sources.check_reader(raw, changed)

    def test_unrelated_rust_cannot_supply_history(self):
        inventory = sources.frozen(sources.ORIGIN/'inventory.json', sources.ORIGIN_INVENTORY)
        expected = inventory['inputs'][sources.CONTINUATION]
        sources.checked(sources.ROOT/sources.CONTINUATION, expected)
        wrong = sources.ROOT/'controller-service/src/controller/lifecycle_inbox/readiness.rs'
        with self.assertRaisesRegex(ValueError, 'changed captured input'):
            sources.checked(wrong, expected)


if __name__ == '__main__':
    unittest.main()
