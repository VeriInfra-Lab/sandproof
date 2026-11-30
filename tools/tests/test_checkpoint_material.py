import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
import unittest
from unittest.mock import patch

from tools.hot_fanout.checkpoint import CheckpointGuest, Plan
from tools.hot_fanout import checkpoint_linux as linux
from tools.hot_fanout.checkpoint_material import CheckpointMaterials, _mount_occupancy, write_ext4_volume
from tools.hot_fanout.service import _read_frame, _reply, _write_frame
from tools.tests.test_checkpoint_guest import SAMPLES

OP = {"deployment": "demo", "owner": "owner", "window": 1, "sequence": 2}
SOURCE = {"incarnation": 3, "session": "training", "target": {"kind": "root"},
          "generation": 3, "capture": 5, "writer": "capture-worker"}
BLOBS = (b"CRIU image", b"frozen upper", b"initial lower")


class MaterialTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.capture = Plan.parse(SAMPLES[1]["request"]["plan"])
        self.materials = CheckpointMaterials(
            self.root / "store", max_bytes=1024,
            volume_sizes=lambda plan, roots: [len(blob) for blob in roots],
            encode=lambda root, output, length: output.write_bytes(root),
        )
        self.records = self.materials.capture(self.capture, BLOBS)
        self.manifest = self.host_plan()
        self.prepare = self.prepare_for(self.manifest)

    def host_plan(self, **change):
        data = dict(operation=OP, source=SOURCE, checkpoint=self.capture.checkpoint_id,
                    scope=self.capture.scope, physical_parents=[], files=self.records)
        data.update(change)
        return json.dumps(data, separators=(",", ":")).encode()

    @staticmethod
    def prepare_for(manifest, **change):
        value = dict(SAMPLES[2]["request"]["plan"], material_sha256=hashlib.sha256(manifest).hexdigest())
        return Plan.parse(dict(value, **change))

    def stage(self, blobs=BLOBS):
        self.materials.import_adopted(self.prepare, self.manifest, OP, SOURCE,
                                      [io.BytesIO(blob) for blob in blobs])

    def test_export_and_import_bind_real_ordered_bytes(self):
        with self.materials.export(self.capture) as export:
            self.assertEqual(export.files, self.records)
            self.assertEqual([row["kind"] for row in export.files],
                             ["process_image", "file_layer", "file_layer"])
            self.materials.import_adopted(self.prepare, self.manifest, OP, SOURCE, export.readers)
        imported = self.materials.imported(self.prepare)
        self.assertEqual([path.read_bytes() for path in (imported.process, *imported.layers)], list(BLOBS))
        self.stage()
        self.materials.retire_import(self.prepare)
        self.materials.retire_import(self.prepare)
        self.assertFalse(imported.process.exists())

    def test_wrong_manifest_scope_operation_and_reservation(self):
        for manifest, operation, source, change in (
            (self.manifest, {**OP, "sequence": True}, SOURCE, {}),
            (self.manifest, OP, {**SOURCE, "generation": 4}, {}),
            (self.host_plan(scope="elsewhere"), OP, SOURCE, {}),
            (self.host_plan(files=list(reversed(self.records))), OP, SOURCE, {}),
            (self.manifest, OP, SOURCE, {"max_material_bytes": 12}),
        ):
            with self.subTest(change=change, manifest=manifest), self.assertRaises(ValueError):
                self.materials.import_adopted(self.prepare_for(manifest, **change), manifest,
                                              operation, source, [io.BytesIO(blob) for blob in BLOBS])
        self.assertFalse((self.materials.root / self.prepare.operation_id).exists())

    def test_bad_stream_can_retry_and_corruption_blocks_use(self):
        for bad in (b"", BLOBS[0] + b"z", b"x" * len(BLOBS[0])):
            with self.assertRaises(ValueError):
                self.stage((bad, *BLOBS[1:]))
            self.assertFalse((self.materials.root / self.prepare.operation_id).exists())
        self.stage()
        image = self.materials.imported(self.prepare).process
        image.chmod(0o600)
        image.write_bytes(b"changed")
        with self.assertRaises(ValueError):
            self.materials.imported(self.prepare)

    def test_transport_has_exact_file_boundaries_and_original_plans(self):
        class Backend:
            def available(self):
                return True

            def execute(self, plan):
                pass

            def observe(self, plan):
                return {"files": self.store._load(plan)[1]}

            def export_materials(self, plan):
                return self.store.export(plan)

            def import_materials(self, *args):
                self.store.import_adopted(*args)

            def observe_import(self, plan):
                return self.store.imported(plan).prepare == plan

        backend = Backend()
        backend.store = self.materials
        with CheckpointGuest(self.root / "journal", "vm-c", 9, backend, max_plans=8) as owner:
            owner.dispatch(SAMPLES[1]["request"])
            read = {"operation": "checkpoint_material_read", "version": 1,
                    "plan": self.capture.wire(), "ordinal": 1}
            write = {"operation": "checkpoint_material_import", "version": 1,
                     "plan": self.prepare.wire(), "original_operation": OP, "original_source": SOURCE}
            observe = {"operation": "checkpoint_material_observe", "version": 1,
                       "plan": self.prepare.wire()}
            with ThreadPoolExecutor(max_workers=1) as executor:
                def exchange(message, payload=b""):
                    client, server = socket.socketpair()

                    def serve():
                        with server:
                            _reply(None, server, _read_frame, _write_frame, owner)

                    result = executor.submit(serve)
                    with client:
                        client.settimeout(5)
                        _write_frame(client, message)
                        if payload:
                            client.sendall(payload)
                            client.shutdown(socket.SHUT_WR)
                        response = _read_frame(client)
                        body = client.makefile("rb")
                        with body:
                            data = body.read()
                    result.result(timeout=5)
                    return response, data

                response, data = exchange(read)
                self.assertEqual(response["file"], self.records[1])
                self.assertEqual(data, BLOBS[1])
                payload = len(self.manifest).to_bytes(4, "big") + self.manifest + b"".join(BLOBS)
                for broken in (payload + b"trailing", payload[:-1]):
                    with self.assertRaises(OSError):
                        exchange(write, broken)
                    self.assertFalse((self.materials.root / self.prepare.operation_id).exists())
                    journal = owner.state / (self.prepare.operation_id + ".json")
                    self.assertEqual(json.loads(journal.read_bytes())["phase"], "importing")
                response, _ = exchange(observe)
                self.assertEqual(response["status"], "unknown")
                response, data = exchange(write, payload)
                self.assertEqual(response, {"status": "imported", "plan": self.prepare.wire()})
                self.assertEqual(data, b"")
                response, _ = exchange(observe)
                self.assertEqual(response, {"status": "imported", "plan": self.prepare.wire()})
                response, _ = exchange(write, payload)
                self.assertEqual(response["status"], "imported")
                staged = self.materials.imported(self.prepare).process
                staged.chmod(0o600)
                staged.write_bytes(b"missing")
                response, _ = exchange(observe)
                self.assertEqual(response["status"], "unknown")


    def test_live_mount_requires_exact_readonly_root_backing_and_size(self):
        self.stage()
        imported = self.materials.imported(self.prepare)
        volume = imported.process
        mounted = self.root / "process"
        mounted.mkdir()
        dev = mounted.stat().st_dev
        device = f"{os.major(dev)}:{os.minor(dev)}"
        nodes = self.root / "devices"
        loop = nodes / device / "loop"
        loop.mkdir(parents=True)
        backing = loop / "backing_file"
        backing.write_text(str(volume) + "\n")
        row = f"81 22 {device} / {mounted} ro,nodev,nosuid,noexec - ext4 /dev/loop0 ro"
        fact = _mount_occupancy(mounted, volume, imported.sizes[0], row, nodes)
        self.assertEqual((fact.mount_id, fact.backing_inode, fact.bytes),
                         (81, volume.stat().st_ino, len(BLOBS[0])))
        for changed in ("", row + "\n" + row, row.replace("ro,nodev", "rw,nodev"),
                        row.replace(" - ext4 ", " - tmpfs ")):
            with self.subTest(changed=changed), self.assertRaises(OSError):
                _mount_occupancy(mounted, volume, imported.sizes[0], changed, nodes)
        backing.write_text(str(imported.layers[0]) + "\n")
        with self.assertRaises(OSError):
            _mount_occupancy(mounted, volume, imported.sizes[0], row, nodes)

    def test_prepared_receipt_binds_keeper_and_cgroup_identity(self):
        keeper = linux.Process(11, 100, 17)
        worker = linux.Process(12, 200, 17)
        cgroup = self.root / "candidate"
        cgroup.mkdir()
        (cgroup / "cgroup.procs").write_text("11\n12\n")
        candidate = linux.Candidate(keeper, cgroup, self.root)
        with (patch.object(linux.Process, "read", return_value=worker),
              patch.object(linux.Process, "current", return_value=True),
              patch.object(linux, "_workspace_matches", return_value=True),
              patch.object(linux, "_state", return_value="T")):
            receipt = linux.LinuxCheckpoint._candidate_receipt(self.prepare, candidate, ())
            self.assertEqual(receipt["keeper"]["pid"], keeper.pid)
            self.assertEqual(receipt["process"]["start_ticks"], worker.start_ticks)
            self.assertEqual(receipt["scope"]["inode"], cgroup.stat().st_ino)
            with patch.object(linux, "_pids", side_effect=({11, 12}, {11, 13})):
                self.assertIsNone(linux.LinuxCheckpoint._candidate_receipt(self.prepare, candidate, ()))


class Ext4MaterialTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("mke2fs") and shutil.which("debugfs"), "requires e2fsprogs")
    def test_ext4_volume_preserves_content_hardlinks_xattrs_and_owner(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "tree"
            root.mkdir()
            source = root / "source"
            source.write_bytes(b"test-checkpoint")
            (root / "alias").hardlink_to(source)
            os.setxattr(source, "user.checkpoint", b"material")
            image = Path(directory) / "volume"
            write_ext4_volume(root, image, 4 * 1024 * 1024)

            def inspect(command):
                return subprocess.check_output(["/usr/sbin/debugfs", "-R", command, str(image)],
                                               stderr=subprocess.DEVNULL)

            self.assertEqual(inspect("cat /source"), b"test-checkpoint")
            self.assertEqual(inspect("stat /source"), inspect("stat /alias"))
            self.assertIn(b"Links: 2", inspect("stat /source"))
            self.assertRegex(inspect("stat /source"), rb"User:\s+" + str(os.geteuid()).encode() + rb"\s")
            self.assertIn(b"material", inspect("ea_get /source user.checkpoint"))
