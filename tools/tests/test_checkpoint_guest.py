import copy
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch

from tools.build_workspace_checkpoint_guest import LANE8_LOCK, LOCK, _manifest
from tools.hot_fanout.checkpoint import CheckpointGuest, Plan
from tools.hot_fanout.service import _dispatch, serve_from_checkpoint

SAMPLES = json.loads((Path(__file__).parent / "fixtures/checkpoint_guest_v1.json").read_bytes())


class Effects:
    def __init__(self):
        self.executions = []
        self.discards = []
        self.effects = {}
        self.lost_reply = False
        self.cleanup_ready = True
        self.ready = True

    def available(self):
        return self.ready

    def execute(self, plan):
        self.executions.append(plan.operation_id)
        sample = next(case["reply"] for case in SAMPLES if case["request"].get("plan") == plan.wire())
        self.effects[plan.operation_id] = sample["receipt"]
        if self.lost_reply:
            raise OSError("response lost after effect")

    def import_materials(self, *_):
        pass

    def observe(self, plan):
        return self.effects.get(plan.operation_id)

    def discard(self, plan):
        self.discards.append(plan.operation_id)
        if self.cleanup_ready:
            self.effects.pop(plan.operation_id, None)
        return self.cleanup_ready


class CheckpointGuestTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.state = Path(tmp.name) / "state"
        self.backend = Effects()

    def owner(self, generation=9, max_plans=8):
        return CheckpointGuest(self.state, "vm-c", generation, self.backend, max_plans=max_plans)

    @staticmethod
    def import_prepare(owner):
        owner.import_materials(Plan.parse(SAMPLES[2]["request"]["plan"]), b"", {}, {}, ())

    def test_wire_examples_and_legacy_dispatch(self):
        class Legacy:
            def probe(self):
                return {"status": "checkpoint_ready"}

        with self.owner() as owner:
            for case in SAMPLES:
                if case is SAMPLES[2]:
                    self.import_prepare(owner)
                self.assertEqual(_dispatch(Legacy(), case["request"], owner), case["reply"])
            self.assertEqual(_dispatch(Legacy(), {"operation": "probe"}, owner),
                             {"status": "checkpoint_ready"})
        self.assertEqual(self.backend.executions, ["op-save", "op-restore"])
        self.assertEqual(self.backend.discards, ["op-restore"])

    def test_capture_diagnostic_replays_only_for_the_exact_charged_operation(self):
        import errno
        from tools.hot_fanout.checkpoint import CaptureFailure

        request = SAMPLES[1]["request"]
        observe = dict(request, operation="checkpoint_capture_diagnostic")

        def fail(plan):
            self.backend.executions.append(plan.operation_id)
            raise CaptureFailure("fence-sdk", OSError(errno.EBUSY, "/secret/workload"))

        self.backend.execute = fail
        with self.owner() as owner:
            self.assertIsNone(owner.dispatch(observe)["failure"])
            self.assertEqual(owner.dispatch(request)["status"], "unknown")
            record = owner.dispatch(observe)
            self.assertEqual(record["failure"], {
                "stage": "fence-sdk", "error": "OSError", "errno": errno.EBUSY,
                "exit_status": None, "tool": None, "tool_exit_unconfirmed": False,
            })
            self.assertNotIn("/secret", json.dumps(record))
        with self.owner() as owner:
            self.assertEqual(owner.dispatch(request)["status"], "unknown")
            self.assertEqual(owner.dispatch(observe), record)
            with self.assertRaises(ValueError):
                owner.dispatch(dict(observe, plan=dict(observe["plan"], checkpoint_id="another")))
        self.assertEqual(self.backend.executions, [request["plan"]["operation_id"]])

    def test_capture_diagnostic_reports_preflight_and_later_receipt_without_reserving_on_refusal(self):
        import errno
        from tools.hot_fanout.checkpoint import CaptureFailure

        request = SAMPLES[1]["request"]
        diagnostic = dict(request, operation="checkpoint_capture_diagnostic")
        self.backend.capture_refusal = Mock(return_value=CaptureFailure(
            "capture-material-capacity", OSError(errno.ENOSPC, "/secret/staging")))
        self.backend.capture_receipt_written = Mock(return_value=True)
        with self.owner(max_plans=1) as owner:
            self.assertEqual(owner.dispatch(request)["status"], "unavailable")
            self.assertEqual(list(self.state.glob("*.json")), [])
            refused = owner.dispatch(diagnostic)
            self.assertIsNone(refused["journal_phase"])
            self.assertFalse(refused["receipt_written"])
            self.assertEqual(refused["failure"]["errno"], errno.ENOSPC)
            self.backend.capture_refusal.side_effect = PermissionError(errno.EACCES, "/secret/tool")
            with self.assertRaises(PermissionError):
                owner.dispatch(request)
            self.assertEqual(owner.dispatch(diagnostic), refused)
            self.backend.capture_refusal.side_effect = None
            self.backend.capture_refusal.return_value = None
            self.assertEqual(owner.dispatch(request), SAMPLES[1]["reply"])
            success = owner.dispatch(diagnostic)
            self.assertEqual(success["journal_phase"], "started")
            self.assertTrue(success["receipt_written"])
            self.assertEqual(success["failure"], refused["failure"])
            self.assertNotIn("/secret", json.dumps(success))
        self.assertEqual(self.backend.executions, [request["plan"]["operation_id"]])

    def test_same_plan_observes_lost_reply_after_reopen(self):
        self.backend.lost_reply = True
        prepare = SAMPLES[2]
        with self.owner() as owner:
            self.import_prepare(owner)
            self.assertEqual(owner.dispatch(prepare["request"])["status"], "unknown")
        with self.owner() as owner:
            self.assertEqual(owner.dispatch(SAMPLES[3]["request"]), prepare["reply"])
            self.assertEqual(owner.dispatch(prepare["request"]), prepare["reply"])
        self.assertEqual(self.backend.executions, ["op-restore"])

    def test_discard_fences_late_prepare_and_reports_unclean_scope(self):
        self.backend.cleanup_ready = False
        with self.owner() as owner:
            self.assertEqual(owner.dispatch(SAMPLES[4]["request"])["status"], "unknown")
            self.assertEqual(owner.dispatch(SAMPLES[2]["request"])["status"], "unknown")
        self.backend.cleanup_ready = True
        with self.owner() as owner:
            self.assertEqual(owner.dispatch(SAMPLES[3]["request"]), SAMPLES[4]["reply"])
            self.assertEqual(owner.dispatch(SAMPLES[2]["request"]), SAMPLES[4]["reply"])
        self.assertEqual(self.backend.executions, [])

    def test_wrong_runtime_version_target_and_changed_original_are_rejected(self):
        with self.owner() as owner:
            for field, value in (("runtime_id", "another-vm"), ("generation", True),
                                 ("operation_id", "../op-restore")):
                request = copy.deepcopy(SAMPLES[2]["request"])
                request["plan"][field] = value
                with self.subTest(field=field), self.assertRaises(ValueError):
                    owner.dispatch(request)
            request = copy.deepcopy(SAMPLES[2]["request"])
            request["version"] = 2
            with self.assertRaises(ValueError):
                owner.dispatch(request)
            self.assertEqual(self.backend.executions, [])
            self.import_prepare(owner)
            owner.dispatch(SAMPLES[2]["request"])
            request = copy.deepcopy(SAMPLES[2]["request"])
            request["plan"]["target"]["generation"] += 1
            with self.assertRaises(ValueError):
                owner.dispatch(request)
        with self.assertRaises(ValueError):
            self.owner(generation=10)

    def test_public_identifiers_are_data_and_private_ids_still_fence_paths(self):
        value = copy.deepcopy(SAMPLES[1]["request"]["plan"])
        value["checkpoint_id"] = "a" * 127 + "."
        value["scope"] = "workspace.v2"
        value["target"].update(session_id="session.v1", target_id="session.v1")
        self.assertEqual(Plan.parse(value).wire(), value)
        value["operation_id"] = "unsafe.name"
        with self.assertRaises(ValueError):
            Plan.parse(value)

    def test_absence_and_unavailable_are_distinct_from_success(self):
        with self.owner() as owner:
            self.assertEqual(owner.dispatch(SAMPLES[3]["request"])["status"], "unknown")
            self.assertEqual(owner.dispatch(SAMPLES[2]["request"])["status"], "unknown")
            self.backend.ready = False
            with self.assertRaises(ValueError):
                self.import_prepare(owner)
            self.backend.ready = True
            self.import_prepare(owner)
            self.backend.ready = False
            self.assertEqual(owner.dispatch(SAMPLES[0]["request"])["status"], "unavailable")
            self.assertEqual(owner.dispatch(SAMPLES[2]["request"])["status"], "unavailable")
            self.backend.ready = True
            self.assertEqual(owner.dispatch(SAMPLES[2]["request"]), SAMPLES[2]["reply"])

    def test_distinct_plan_cannot_reuse_candidate_and_cleanup_keeps_history_slot(self):
        request = copy.deepcopy(SAMPLES[2]["request"])
        request["plan"]["operation_id"] = "replacement"
        with self.owner(max_plans=1) as owner:
            owner.dispatch(SAMPLES[4]["request"])
            with self.assertRaises(ValueError):
                owner.import_materials(Plan.parse(request["plan"]), b"", {}, {}, ())
            request["plan"]["candidate_id"] = "other-candidate"
            with self.assertRaises(ValueError):
                owner.import_materials(Plan.parse(request["plan"]), b"", {}, {}, ())
        self.assertEqual(self.backend.executions, [])

    def test_runtime_bind_is_atomic_observable_and_never_reauthorizes_old_plan(self):
        binding = {"operation_id": "restore-original", "work_sha256": "b" * 64,
                   "manifest_sha256": "c" * 64,
                   "previous": {"runtime_id": "vm-c", "generation": 9},
                   "runtime": {"runtime_id": "vm-d", "generation": 10}}
        bind = {"version": 1, "operation": "checkpoint_bind_runtime", "binding": binding}
        observe = dict(bind, operation="checkpoint_observe_runtime_binding")
        bound = {"version": 1, "status": "bound", "binding": binding}
        with self.owner() as owner:
            with self.assertRaises(ValueError):
                owner.dispatch(observe)
            self.assertEqual(owner.dispatch(bind), bound)
            with self.assertRaises(ValueError):
                owner.dispatch(SAMPLES[1]["request"])
        with CheckpointGuest(self.state, "vm-d", 10, self.backend, max_plans=8) as owner:
            self.assertEqual(owner.dispatch(observe), bound)
            self.assertEqual(owner.dispatch(bind), bound)
            with self.assertRaises(ValueError):
                owner.dispatch(dict(bind, binding=dict(binding, work_sha256="d" * 64)))
            self.assertEqual(owner.dispatch(dict(SAMPLES[0]["request"], runtime=binding["runtime"]))["status"],
                             "available")

    def test_runtime_bind_refuses_unsettled_work_and_fences_failed_persistence(self):
        binding = {"operation_id": "restore-original", "work_sha256": "b" * 64,
                   "manifest_sha256": "c" * 64,
                   "previous": {"runtime_id": "vm-c", "generation": 9},
                   "runtime": {"runtime_id": "vm-d", "generation": 10}}
        request = {"version": 1, "operation": "checkpoint_bind_runtime", "binding": binding}
        with self.owner() as owner:
            with patch.object(owner, "_write", side_effect=OSError):
                with self.assertRaises(OSError):
                    owner.dispatch(request)
            self.assertIsNone(owner.lock)
        with self.owner() as owner:
            owner.dispatch(SAMPLES[1]["request"])
            with self.assertRaises(ValueError):
                owner.dispatch(request)
            self.assertEqual(owner.dispatch(SAMPLES[0]["request"]), SAMPLES[0]["reply"])

    def test_registered_workspace_scope_rejects_before_preparing_effects(self):
        with CheckpointGuest(self.state, "vm-c", 9, self.backend, max_plans=8,
                             scope="product.workspace") as owner:
            with self.assertRaises(ValueError):
                owner.dispatch(SAMPLES[1]["request"])
        self.assertEqual(self.backend.executions, [])

    def test_prepared_template_uses_one_host_listener_and_keeps_legacy_probe(self):
        class Donor:
            attach_prepared_donor = Mock()
            close = Mock()

            def checkpoint_available(self):
                return True

        donor = Donor()
        settings = dict(state=self.state.parent / "legacy", checkpoint_id="outer",
                        max_branches=4, max_batches=3, ports=range(31000, 31010))
        with self.owner() as workspace:
            def verify_listener(legacy, *, checkpoint, after_listen):
                self.assertIs(checkpoint, workspace)
                self.assertIsNone(after_listen)
                self.assertEqual(_dispatch(legacy, {"operation": "probe"}, checkpoint),
                                 {"status": "checkpoint_ready", "checkpoint_id": "outer",
                                  "max_branches": 4})
                self.assertEqual(_dispatch(legacy, SAMPLES[0]["request"], checkpoint), SAMPLES[0]["reply"])
                self.assertEqual(donor.attach_prepared_donor.call_args.kwargs["manager_fds"],
                                 (legacy._lock, workspace.lock))

            with patch("tools.hot_fanout.service.serve_vsock", side_effect=verify_listener) as listener:
                serve_from_checkpoint(donor, checkpoint=workspace, **settings)
            listener.assert_called_once()
            with self.assertRaises(ValueError):
                serve_from_checkpoint(donor, checkpoint=workspace, endpoint="local.sock", **settings)


class CheckpointGuestInventoryTests(unittest.TestCase):
    def test_inventory_requires_pinned_binary_and_exact_library_allowlist(self):
        lock = json.loads(LOCK.read_bytes())
        entries = {
            name: {"bytes": 1, "sha256": sha256}
            for name, sha256 in (
                ("rootfs.ext4", lock["envd"]["base_image_sha256"]),
                ("kernel", lock["deltafs"]["pilot_kernel_sha256"]),
                ("criu-real", lock["criu"]["pilot_binary_sha256"]),
                ("loader", "1" * 64),
                ("libnet.so.1", "2" * 64),
            )
        }
        with tempfile.TemporaryDirectory() as temporary:
            assets = Path(temporary)

            def digest():
                data = json.dumps(entries).encode()
                (assets / "inputs.json").write_bytes(data)
                return hashlib.sha256(data).hexdigest()

            self.assertEqual(_manifest(assets, digest(), lock), entries)
            with self.assertRaises(ValueError):
                _manifest(assets, "3" * 64, lock)
            entries["../libnet.so.1"] = entries.pop("libnet.so.1")
            with self.assertRaises(ValueError):
                _manifest(assets, digest(), lock)
            entries["libnet.so.1"] = entries.pop("../libnet.so.1")
            entries["criu-real"]["sha256"] = "4" * 64
            with self.assertRaises(ValueError):
                _manifest(assets, digest(), lock)


    def test_rebuilt_revision_requires_the_independently_sealed_closure(self):
        pilot = json.loads(LOCK.read_bytes())
        revision = json.loads(LANE8_LOCK.read_bytes())
        inventory = {
            "rootfs.ext4": {"bytes": 1073741824, "sha256": pilot["envd"]["base_image_sha256"]},
            "kernel": {"bytes": 45348080, "sha256": pilot["deltafs"]["pilot_kernel_sha256"]},
            **revision["runtime"],
        }
        self.assertNotEqual(inventory["criu-real"]["sha256"], pilot["criu"]["pilot_binary_sha256"])
        with tempfile.TemporaryDirectory() as temporary:
            assets = Path(temporary)

            def write():
                raw = (json.dumps(inventory, sort_keys=True, separators=(",", ":")) + "\n").encode()
                (assets / "inputs.json").write_bytes(raw)
                return hashlib.sha256(raw).hexdigest()

            digest = write()
            self.assertEqual(digest, revision["inventory_sha256"])
            self.assertEqual(_manifest(assets, digest, pilot, revision), inventory)
            with self.assertRaises(ValueError):
                _manifest(assets, digest, pilot)
            inventory["libnet.so.1"]["bytes"] += 1
            digest = write()
            with self.assertRaises(ValueError):
                _manifest(assets, digest, pilot, revision)
