import importlib.util
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

PROBE = Path(__file__).resolve().parents[2] / "tests/system/hot_fanout_snapshot_boundary.py"
SPEC = importlib.util.spec_from_file_location("hot_fanout_snapshot_boundary", PROBE)
BOUNDARY = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(BOUNDARY)


class HotFanoutSnapshotBoundaryTests(unittest.TestCase):
    def exercise(self, boundary, reply):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            calls = []
            state = "Running"

            def api(_root, _process, method, route, body=None, **_kwargs):
                nonlocal state
                calls.append((method, route))
                if method == "GET":
                    return 200, {"id": "original", "state": state}
                if method == "PATCH":
                    state = "Paused" if body["state"] == "Paused" else "Running"
                if method == "PUT":
                    self.assertEqual(state, "Paused")
                    (root / body["snapshot_path"]).write_bytes(b"state")
                    (root / body["mem_file_path"]).write_bytes(b"memory")
                return 204, None

            original = {"listener_nonce": "original"}
            report = {}
            with (patch.object(BOUNDARY, "api", side_effect=api),
                  patch.object(BOUNDARY, "wait_for_listener", return_value=original),
                  patch.object(BOUNDARY, "probe", side_effect=reply)):
                continued = BOUNDARY.capture_boundary(root, object(), boundary, report)
            return continued, report, calls

    def test_running_without_listener_stays_unavailable_before_snapshot_create(self):
        continued, report, calls = self.exercise(
            "before-snapshot-create", TimeoutError("no guest frame"),
        )
        self.assertFalse(continued)
        self.assertTrue(report["original_vmm_running"])
        self.assertEqual(report["listener_after_resume"], "TimeoutError")
        self.assertIsNone(report["snapshot_create_http_status"])
        self.assertNotIn(("PUT", "/snapshot/create"), calls)

    def test_after_create_observes_the_same_listener_through_a_new_probe(self):
        continued, report, calls = self.exercise(
            "after-snapshot-create", lambda *_args: {"listener_nonce": "original"},
        )
        self.assertTrue(continued)
        self.assertEqual(report["snapshot_create_http_status"], 204)
        self.assertEqual(report["listener_after_resume"], "same_guest_listener")
        self.assertEqual(calls, [
            ("GET", "/"), ("PATCH", "/vm"), ("GET", "/"),
            ("PUT", "/snapshot/create"), ("PATCH", "/vm"), ("GET", "/"),
        ])
        with self.assertRaisesRegex(ValueError, "listener identity changed"):
            self.exercise("after-snapshot-create", lambda *_args: {"listener_nonce": "different"})
