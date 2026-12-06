"""Keep the exact Host log and project only the original Selection operation."""
import hashlib
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from tools import checkpoint_freeze_selection as selection
from tools.checkpoint_freeze_selection import archive, boundary_events, events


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
                    + self.line(self.operation, "worker-confirmation", "confirmed")
                    + (f"restore_freeze_boundary operation_sha256={self.operation} "
                       "stage=freeze-send result=written\n").encode())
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
            self.assertEqual(receipt["boundaries"], [dict(stage="freeze-send", result="written")])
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

    def test_embedded_launcher_and_reviewer_admit_exact_operator_environment(self):
        environment = dict(OPERATOR_MODE="normal", OPERATOR_MEDIA="/operator/media.json",
                           OPERATOR_MEDIA_SHA256="a" * 64)
        with (patch.dict(os.environ, environment, clear=True),
              patch.object(selection, "admit", autospec=True) as admit):
            self.assertIs(selection.from_env(), admit.return_value)
            admit.assert_called_once_with("normal", "/operator/media.json", "a" * 64)

    def test_archives_original_early_and_error_boundaries_and_rejects_other_labels(self):
        def boundary(key, stage, result):
            return f"restore_freeze_boundary operation_sha256={key} stage={stage} result={result}\n".encode()

        selected = ("response-pins:blocked", "host-drain:clear", "source-probe:unknown",
                    "freeze-send:written", "freeze-return:error", "guest-diagnostic:missing")
        values = [item.split(":") for item in selected]
        data = boundary("b" * 64, "other", "private") + b"".join(
            boundary(self.operation, stage, result) for stage, result in values)
        self.assertEqual(boundary_events(data, self.operation),
                         [dict(stage=stage, result=result) for stage, result in values])
        with self.assertRaisesRegex(ValueError, "invalid original Host freeze boundary"):
            boundary_events(boundary(self.operation, "freeze-send", "confirmed"), self.operation)
