"""Keep the exact Host log and project only the original Selection operation."""
import hashlib
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from tools.checkpoint_freeze_selection import archive, events


class FreezeSelectionArchive(unittest.TestCase):
    def setUp(self):
        self.key = dict(deployment="d", owner="o", window=1, sequence=3)
        wire = json.dumps(self.key, separators=(",", ":")).encode()
        self.operation = hashlib.sha256(wire).hexdigest()
        self.guest = "a" * 64

    def line(self, operation, stage, result):
        return (f"restore_freeze_evidence operation_sha256={operation} "
                f"guest_operation_sha256={self.guest} stage={stage} result={result}\n").encode()

    def test_archives_raw_log_and_reads_the_exact_key_after_original_disappears(self):
        with TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            raw = root / "host-0.log"
            request = root / "request.json"
            retained = root / "retained"
            retained.mkdir(mode=0o700)
            data = (self.line("b" * 64, "worker-confirmation", "confirmed")
                    + self.line(self.operation, "fence-sdk-drain", "unconfirmed")
                    + self.line(self.operation, "worker-confirmation", "confirmed"))
            raw.write_bytes(data)
            raw.chmod(0o600)
            request.write_text(json.dumps({"key": self.key}))
            request.chmod(0o600)
            archive(raw, request, retained)
            raw.unlink()
            receipt = json.loads((retained / "freeze-stages.json").read_text())
            self.assertEqual((retained / "host-0.log").read_bytes(), data)
            self.assertEqual(receipt["source"]["sha256"], hashlib.sha256(data).hexdigest())
            self.assertEqual(receipt["operation_sha256"], self.operation)
            self.assertEqual(receipt["observations"], [
                dict(stage="fence-sdk-drain", result="unconfirmed"),
                dict(stage="worker-confirmation", result="confirmed"),
            ])

    def test_rejects_conflicting_confirmation_and_does_not_sign_absent_request(self):
        wrong = self.line(self.operation, "fence-sdk-drain", "confirmed")
        with self.assertRaisesRegex(ValueError, "invalid diagnostic phase"):
            events(wrong, {"key": self.key})
        self.assertEqual(events(wrong, None), (None, []))
        partial = self.line(self.operation, "worker-confirmation", "confirmed").rstrip(b"\n")
        self.assertEqual(events(partial, {"key": self.key}), (self.operation, []))
