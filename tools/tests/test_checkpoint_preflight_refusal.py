"""The installed capacity adapter must fit the original Gate B Restore operation."""
from hashlib import sha256
from http import HTTPStatus
import json
from pathlib import Path
import sqlite3
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tests/system"))

import _checkpoint_preflight_refusal as refusal
from lifecycle_unload_scenario import PublicUnloadScenario
from tools.system_acceptance import write_once


class CapacityRefusal(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        # The production reader requires root-owned bytes. Keep these Linux
        # component fixtures unprivileged while checking the same call shape.
        reader = patch.object(refusal, "original_json", autospec=True, side_effect=self.read_fixture)
        reader.start()
        self.addCleanup(reader.stop)
        self.revision = "refusal-fixture"
        self.readback = self.root / "readback.json"
        self.disk = dict(revision=self.revision, rootfs_sha256="a" * 64,
                         restore_disk_bytes=refusal.RESTORE_PLAN_LIMIT)
        write_once(self.readback, self.disk)
        self.digest = sha256(self.readback.read_bytes()).hexdigest()
        self.descriptor = dict(binding=dict(template_id="workcheckpoint", revision=self.revision,
                                           rootfs=dict(sha256=self.disk["rootfs_sha256"])))
        self.media = "workcheckpoint-" + self.revision
        self.key = dict(deployment="deployment", owner="owner", window=1, sequence=3)
        self.saved = dict(scope=refusal.WHOLE_ROOT_SCOPE, template_revision=self.media, checkpoint="b")
        self.bundle = dict(save=dict(result=dict(outcome=dict(completion=dict(checkpoint=self.saved)))),
                           adoption=dict(plan=dict(scope=refusal.WHOLE_ROOT_SCOPE, template_revision=self.media),
                                         protected_path=str(self.root), adopted_bytes=refusal.SAVED_BYTES,
                                         manifest_sha256="b" * 64))
        self.client = Mock(spec=PublicUnloadScenario)
        self.client.data_token = "original"
        self.client.owner_key = "fixture-owner"
        self.client.current_acceptance = object()
        self.client.sdk.return_value = SimpleNamespace(_envd_access_token=self.client.data_token)
        self.client.check_view.return_value = dict(phase="running", current_version=3)
        self.client.read_json.return_value = self.saved
        self.routes = Mock(spec=refusal.CheckpointRoutes)
        self.routes.key.return_value = self.key
        self.store = Mock(spec=refusal.Stores)
        self.store.center.return_value = {"matching": 1}
        self.store.matching.return_value = [dict(progress=dict(disposition=dict(evidence=[1])))]
        db = sqlite3.connect(":memory:")
        self.addCleanup(db.close)
        for table in refusal.EFFECT_TABLES:
            db.execute(f"CREATE TABLE {table}(operation BLOB)")
        self.store.host.side_effect = lambda observe: observe(db)
        self.sdk = object()
        self.c = {"worker": {"counter": 20}, "system": {"marker": "twenty"}}
        self.expected = dict(execution=dict(generation=1), version=3)
        self.physical = dict(context=dict(binding=dict(generation=1)))
        self.report = {}

    @staticmethod
    def read_fixture(path, limit, *, expected_sha256=None):
        text = path.read_bytes()
        if len(text) > limit or (expected_sha256 and sha256(text).hexdigest() != expected_sha256):
            raise ValueError("fixture digest or size differs")
        return json.loads(text)

    def callback(self):
        return refusal.bounded_driver(self.descriptor, self.readback, self.digest, self.revision)

    def run_callback(self, callback, *, fault_directory=None):
        return callback(self.client, self.sdk, self.routes, self.store, self.bundle, {}, None, self.c,
                        self.expected, self.physical, self.root, whole_root_scope=refusal.WHOLE_ROOT_SCOPE,
                        fault_directory=fault_directory, failure_report=self.report)

    def prepared_submit(self, routes, client, action, output, label):
        write_once(output / f"{label}-submission.json", dict(key=self.key, state="accepted", status=202))
        return dict(action=action), dict(outcome=dict(state="failed", reason="restore_failed"))

    def test_original_driver_keywords_reach_the_installed_callback_and_zero_effect_witness(self):
        callback = self.callback()
        continued = {"worker": {"counter": 21}, "system": self.c["system"]}
        with (patch.object(refusal, "verify_files", autospec=True) as material,
              patch.object(refusal, "submit", autospec=True, side_effect=self.prepared_submit) as submit,
              patch.object(refusal, "replay", autospec=True) as replay,
              patch.object(refusal, "preserved_c", autospec=True, return_value=continued) as preserved):
            self.run_callback(callback)
        submit.assert_called_once()
        replay.assert_called_once()
        preserved.assert_called_once_with(self.sdk, {}, None, self.c)
        self.client.sdk.assert_called_once_with()
        self.client.read_json.assert_called_once_with(
            "GET", refusal.PREFIX + "/checkpoints/b", key=self.client.owner_key)
        self.assertEqual(material.call_count, 2)
        self.assertEqual(self.store.host.call_count, 2)
        self.assertEqual(self.store.read_work.call_count, 2)
        receipt = json.loads((self.root / "whole-root-restore-result.json").read_text())
        self.assertEqual(receipt["host"], dict.fromkeys(refusal.EFFECT_TABLES, 0))
        self.assertEqual(receipt["operation"], self.key)
        self.assertEqual(receipt["original_sdk_steps"], [20, 21])
        self.assertEqual(self.report, {})

    def test_sdk_failure_keeps_original_exception_and_only_approved_error_facts(self):
        callback = self.callback()
        error = RuntimeError("private value")
        error.status_code = HTTPStatus.SERVICE_UNAVAILABLE
        self.client.sdk.side_effect = error
        with (patch.object(refusal, "verify_files", autospec=True),
              patch.object(refusal, "submit", autospec=True, side_effect=self.prepared_submit) as submit,
              patch.object(refusal, "replay", autospec=True) as replay,
              patch.object(refusal, "preserved_c", autospec=True) as preserved):
            with self.assertRaises(RuntimeError) as failure:
                self.run_callback(callback)
        self.assertIs(failure.exception, error)
        submit.assert_called_once()
        replay.assert_not_called()
        preserved.assert_not_called()
        evidence = json.loads((self.root / "whole-root-restore-connect-failure.json").read_text())
        self.assertEqual(evidence, self.report["sdk_connect_failure"])
        self.assertEqual(evidence["connect"], {"http_status": 503})
        self.assertEqual(evidence["operation"], self.key)
        self.assertFalse((self.root / "whole-root-restore-result.json").exists())

    def test_refuses_old_signature_wrong_media_and_fault_before_submit(self):
        callback = self.callback()

        def old(client, sdk, routes, store, bundle, plan, workload, c, expected, physical, output,
                *, whole_root_scope, fault_directory=None):
            pass

        with self.assertRaisesRegex(ValueError, "original Gate B Restore call"):
            refusal.check_call_contract(old)
        with patch.object(refusal, "submit", autospec=True) as submit:
            with self.assertRaisesRegex(ValueError, "requires physical guest capacity refusal"):
                self.run_callback(callback, fault_directory=self.root)
            submit.assert_not_called()
        self.descriptor["binding"]["rootfs"]["sha256"] = "c" * 64
        with self.assertRaisesRegex(ValueError, "disagrees with sealed guest-registry limit"):
            self.callback()
