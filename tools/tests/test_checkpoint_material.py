from contextlib import nullcontext
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import stat
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

from tools.hot_fanout.checkpoint import CheckpointGuest, Plan
from tools.hot_fanout import checkpoint_candidate, checkpoint_linux as linux
from tools.hot_fanout.checkpoint_material import CheckpointMaterials, _mount_occupancy, write_ext4_volume
from tools.hot_fanout.checkpoint_restore import RestoreGuest
from tools.hot_fanout.linux import WHOLE_ROOT_SCOPE
from tools.hot_fanout.service import _read_frame, _reply, _write_frame, import_trailer
from tools.hot_fanout.whole_vm import WholeVmGuest
from tools.tests.test_checkpoint_guest import SAMPLES

OP = {"deployment": "demo", "owner": "owner", "window": 1, "sequence": 2}
SOURCE = {"incarnation": 3, "session": "training", "target": {"kind": "root"},
          "generation": 3, "capture": 5, "writer": "capture-worker"}
BLOBS = (b"CRIU image", b"frozen upper", b"initial lower")


class CandidateRootModeTests(unittest.TestCase):
    def test_capture_criu_diagnostic_is_sanitized_and_uses_private_log(self):
        with tempfile.TemporaryDirectory() as directory:
            logs = Path(directory)
            log = logs / "dump.log"
            log.write_bytes(b"(00.005) Error (criu/mount.c:58): Cannot open /private/token: Permission denied\n")
            fact = linux._capture_criu_detail(logs)
            self.assertEqual((fact["source"], fact["line"], fact["code"]), ("mount.c", 58, "permission"))
            self.assertNotIn("/private/token", json.dumps(fact))
            log.rename(logs / "original")
            log.symlink_to(logs / "original")
            self.assertIsNone(linux._capture_criu_detail(logs))

    def test_upper_root_uses_leftmost_layer_mode_despite_restrictive_umask(self):
        for expected, covered in ((0o755, 0o700), (0o700, 0o755), (0o7755, 0o755)):
            with self.subTest(expected=oct(expected)), tempfile.TemporaryDirectory() as scratch:
                root = Path(scratch).resolve()
                cgroups = root / "cgroups"
                cgroups.mkdir()
                (cgroups / "cgroup.controllers").touch()
                top, bottom = root / "top", root / "bottom"
                scope = checkpoint_candidate.CandidateScopes(root / "candidates", cgroups)
                plan = SimpleNamespace(candidate_id="branch-mode", scope="training-workspace")
                candidate = SimpleNamespace(init=object())
                slot = scope.directory / plan.candidate_id
                simulated = {}
                orig_chmod = Path.chmod
                orig_stat = Path.stat
                for layer, mode in ((top, expected), (bottom, covered)):
                    layer.mkdir()
                    try:
                        layer.chmod(mode)
                    except PermissionError:
                        # Unprivileged overlayfs/nosuid mounts disallow setuid/setgid bits on chmod.
                        # Verify real sticky/rwx bits (mode & 0o1777) under umask(0o777) while
                        # tracking the exact mode forwarded to chmod for the special-bit case.
                        self.assertEqual(mode, 0o7755)
                        layer.chmod(mode & 0o1777)
                        simulated[layer] = mode

                def tracked_chmod(path, mode, *args, **kwargs):
                    if path in (top, slot / "upper"):
                        simulated[path] = mode
                        return orig_chmod(path, mode & 0o1777, *args, **kwargs)
                    return orig_chmod(path, mode, *args, **kwargs)

                def tracked_stat(path, *args, **kwargs):
                    result = orig_stat(path, *args, **kwargs)
                    if path in simulated:
                        fields = list(result)
                        fields[stat.ST_MODE] = (result.st_mode & ~0o7777) | simulated[path]
                        return os.stat_result(fields)
                    return result

                mode_patches = (
                    (patch.object(Path, "chmod", tracked_chmod), patch.object(Path, "stat", tracked_stat))
                    if simulated else (nullcontext(), nullcontext())
                )
                observed = {}

                def inspect_mount(_libc, source, target, kind, *, options):
                    self.assertEqual((source, target, kind), ("overlay", slot / "root", "overlay"))
                    self.assertIn(f"lowerdir={top}:{bottom},", options)
                    for path in (slot, slot / "root", slot / "upper", slot / "work"):
                        observed[path.name] = stat.S_IMODE(path.stat().st_mode)

                previous = os.umask(0o777)
                try:
                    with (mode_patches[0], mode_patches[1],
                          patch.object(checkpoint_candidate, "_mount", side_effect=inspect_mount),
                          patch.object(checkpoint_candidate, "_spawn_member"),
                          patch.object(checkpoint_candidate, "_workspace_matches", return_value=True),
                          patch.object(scope, "lookup", return_value=candidate)):
                        self.assertIs(scope.start(plan, SimpleNamespace(lowers=(top, bottom))), candidate)
                        self.assertEqual(stat.S_IMODE(top.stat().st_mode), expected)
                        self.assertEqual(stat.S_IMODE(bottom.stat().st_mode), covered)
                finally:
                    os.umask(previous)
                if simulated:
                    self.assertEqual(stat.S_IMODE((slot / "upper").stat().st_mode), expected & 0o1777)
                self.assertEqual(observed, {"branch-mode": 0o700, "root": 0o700,
                                            "upper": expected, "work": 0o700})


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

    @unittest.skipUnless(Path("/proc/self/ns/pid").exists(), "requires Linux process identity")
    def test_adoption_releases_guest_volumes_and_preserves_old_capture_replay(self):
        store = CheckpointMaterials(self.root / "repeat", max_bytes=12,
                                    volume_sizes=lambda _, roots: [4] * len(roots),
                                    encode=lambda blob, output, _: output.write_bytes(blob))
        paths = self.root / "captures"

        class Backend(linux.LinuxCheckpoint):
            def execute(self, plan):
                slot = paths / plan.operation_id
                slot.mkdir()
                (slot / "criu.scratch").write_bytes(b"temporary log")
                return linux._write_receipt(slot, {
                    "files": store.capture(plan, (b"CRIU", b"work")),
                    "process": asdict(linux.Process.read(os.getpid())), "source_observation": {},
                })

        backend = Backend(paths, capability=lambda: True, capture_boundary=None, materials=store,
                          material_mounts=object(), candidate_scope=None, candidate_lookup=None,
                          candidate_retire=None, capture_source=lambda _: SimpleNamespace(merged=self.root))
        journal = self.root / "journal"
        first = SAMPLES[1]["request"]
        second = {**first, "plan": dict(first["plan"], operation_id="save-next", checkpoint_id="save-next")}
        third = {**first, "plan": dict(first["plan"], operation_id="save-third", checkpoint_id="save-third")}

        def retire(request, receipt, digest):
            return {**request, "operation": "checkpoint_capture_retire",
                    "adoption": {"manifest_sha256": digest, "files": receipt["receipt"]["files"]}}

        with CheckpointGuest(journal, "vm-c", 9, backend, max_plans=2) as owner:
            original = owner.dispatch(first)
            self.assertEqual(owner.dispatch(second)["status"], "unavailable")
            self.assertFalse((paths / "save-next").exists())
            adoption = retire(first, original, "b" * 64)
            wrong = {**adoption, "adoption": dict(adoption["adoption"], files=self.records)}
            with self.assertRaises(ValueError):
                owner.dispatch(wrong)
            self.assertTrue((store.root / self.capture.operation_id).exists())
            cleanup = backend.retire_capture

            def lose_reply(plan):
                cleanup(plan)
                raise OSError("interruption after guest reclamation")

            with patch.object(backend, "retire_capture", side_effect=lose_reply):
                self.assertEqual(owner.dispatch(adoption)["status"], "unknown")
            self.assertEqual(owner.dispatch({**first, "operation": "checkpoint_observe"}), original)
            self.assertFalse((store.root / self.capture.operation_id).exists())
            self.assertFalse((paths / self.capture.operation_id).exists())
        with CheckpointGuest(journal, "vm-c", 9, backend, max_plans=2) as owner:
            self.assertEqual(owner.dispatch(adoption)["status"], "retired")
            self.assertEqual(owner.dispatch(adoption)["status"], "retired")
            self.assertEqual(owner.dispatch(first), original)
            with self.assertRaises(ValueError), owner.export_materials(self.capture):
                self.fail("retired capture cannot export")
            with self.assertRaises(ValueError):
                owner.dispatch(retire(first, original, "c" * 64))
            latest = owner.dispatch(second)
            self.assertEqual(latest["status"], "captured")
            self.assertEqual(owner.dispatch(retire(second, latest, "d" * 64))["status"], "retired")
            with self.assertRaises(ValueError):
                owner.dispatch(third)
            self.assertEqual(list(store.root.iterdir()), [])
            self.assertEqual(list(paths.iterdir()), [])

    def test_tool_group_exit_controls_bounded_scratch_reclamation(self):
        backend = linux.LinuxCheckpoint(
            self.root / "scratch-capture", capability=lambda: True, capture_boundary=None,
            materials=None, material_mounts=None, candidate_scope=None, candidate_lookup=None,
            candidate_retire=None, capture_scratch=(1024**2, 32))
        tool = Mock(pid=22)
        with (patch.object(linux.subprocess, "Popen", return_value=tool),
              patch.object(linux.os, "killpg") as signal_group,
              patch.object(linux, "_mount") as mount,
              patch.object(linux.ctypes, "CDLL") as libc):
            libc.return_value.umount2.return_value = 0
            tool.wait.side_effect = [subprocess.TimeoutExpired("criu", 30), 0]
            signal_group.side_effect = [None, ProcessLookupError()]
            with self.assertRaisesRegex(OSError, "timed out"), backend._capture_scratch() as scratch:
                linux._run_tool(["criu"])
            self.assertFalse(scratch.exists())
            self.assertIn("size=1048576,nr_inodes=32", mount.call_args.kwargs["options"])
            libc.return_value.umount2.assert_called_once()
            tool.wait.side_effect = [subprocess.TimeoutExpired("criu", 30), subprocess.TimeoutExpired("criu", 5)]
            signal_group.side_effect = None
            with self.assertRaises(linux.ToolExitUnknown), backend._capture_scratch():
                linux._run_tool(["criu"])
            self.assertTrue(scratch.is_dir())
            libc.return_value.umount2.assert_called_once()

    @unittest.skipUnless(Path("/proc/self/ns/pid").exists(), "requires Linux process identity")
    def test_failed_save_cleanup_is_bound_to_full_manifest_and_original_running_source(self):
        self.check_failed_save_cleanup(whole_root=False)

    @unittest.skipUnless(Path("/proc/self/ns/pid").exists(), "requires Linux process identity")
    def test_whole_root_failed_save_cleanup_preserves_the_original_material_version(self):
        self.check_failed_save_cleanup(whole_root=True)

    def check_failed_save_cleanup(self, *, whole_root):
        operation = dict(OP, owner="1")
        name = "cp-1-0000000000000001-0000000000000002"
        scope = WHOLE_ROOT_SCOPE if whole_root else self.capture.scope
        plan = Plan.parse(dict(self.capture.wire(), operation_id=name, checkpoint_id=name, scope=scope))
        record = self.materials.capture(plan, BLOBS[:2] if whole_root else BLOBS)
        worker = linux.Process.read(os.getpid())
        source = linux.Source(worker, worker, self.root, self.root, (), self.root)
        approved = Mock(return_value=False)
        backend = linux.LinuxCheckpoint(
            self.root / "capture", capability=lambda: True, capture_boundary=None, materials=self.materials,
            material_mounts=object(), candidate_scope=None, candidate_lookup=None, candidate_retire=None,
            capture_source=lambda _: source, cleanup_continuity=approved)
        slot = backend.paths / plan.operation_id
        slot.mkdir()
        (slot / "raw").write_bytes(b"temporary")
        running_work = self.root / "active-upper"
        running_work.write_bytes(b"unchanged original C")
        linux._write_receipt(slot, {"files": record, "process": asdict(worker),
                                   "source_observation": {}, "checkpoint_id": plan.checkpoint_id})
        node = {"deployment_id": operation["deployment"], "node_id": "ning", "node_generation": 1}
        public_target = {"kind": "original", "session": plan.target.session_id}
        intent = {"operation": operation, "checkpoint": name, "scope": plan.scope,
                  "template_revision": "original", "node": node, "storage_bytes": plan.max_material_bytes,
                  "request": {"protocol_version": 1, "window": 1, "sequence": 2,
                              "action": {"kind": "checkpoint", "expected": {"execution": {
                                  "session": plan.target.session_id, "target": public_target,
                                  "generation": plan.target.generation, "incarnation": 3,
                              }}}}}
        manifest = {"operation": operation, "accepted_request": list(json.dumps(intent).encode()),
                    "checkpoint": name, "source": {"node": node, "session": plan.target.session_id,
                        "target": {"kind": "root"}, "generation": plan.target.generation,
                        "incarnation": 3, "capture": operation["sequence"], "writer": name},
                    "template_revision": "original", "template": [0] * 32, "scope": plan.scope,
                    "tool": [1] * 32, "logical_parent": None, "physical_parents": [], "files": record}

        if whole_root:
            manifest["template"] = [2] * 32
            manifest["whole_root_material"] = {
                "template": manifest["template"], "base": [3] * 32, "tool": manifest["tool"],
                "writer_runtime": [4] * 32, "mount_rules": [5] * 32, "capture_policy": [6] * 32,
            }

        def cleanup_request(data):
            raw = json.dumps(data, separators=(",", ":"))
            return {"operation": "checkpoint_capture_failure_cleanup", "version": 1, "plan": plan.wire(),
                    "manifest": raw, "manifest_sha256": hashlib.sha256(raw.encode()).hexdigest()}

        # A whole-VM pause reads the same journal after failed Save cleanup.
        legacy = self.root / "fanout"
        cgroups = self.root / "fanout-cgroups"
        data = self.root / "fanout-data"
        for directory in (legacy, cgroups, data):
            directory.mkdir()
        (cgroups / "cgroup.procs").touch()
        fanout = SimpleNamespace(state=legacy, backend=SimpleNamespace(cgroups=cgroups, data=data))
        freeze = {"version": 1, "operation": "checkpoint_freeze_whole_vm_branches",
                  "freeze": {"source_runtime_id": plan.runtime_id, "source_generation": plan.generation,
                             "capture": {"original": "whole-vm-capture"}, "source_work_sha256": "a" * 64,
                             "full_work_sha256": "b" * 64, "roster_sha256": "c" * 64, "members": []}}
        observe_freeze = dict(freeze, operation="checkpoint_observe_whole_vm_branches")

        cleanup = cleanup_request(manifest)
        observe = dict(cleanup, operation="checkpoint_capture_failure_observe")
        journal = self.root / "journal"
        with (CheckpointGuest(journal, plan.runtime_id, plan.generation, backend, max_plans=8, scope=scope) as owner,
              patch.object(linux, "source_matches", return_value=True),
              patch.object(linux, "_state", return_value="S"),
              patch.object(linux.signal, "pidfd_send_signal") as signal_worker):
            owner._write(journal / (name + ".json"), {"phase": "started", "plan": plan.wire()})
            self.assertEqual(owner.dispatch(observe)["status"], "unknown")
            approved.assert_not_called()
            for wrong in (dict(cleanup, plan=dict(plan.wire(), generation=plan.generation + 1)),
                          cleanup_request(dict(manifest, operation=dict(operation, owner="2"))),
                          cleanup_request(dict(manifest, files=list(reversed(record))))):
                with self.assertRaises(ValueError):
                    owner.dispatch(wrong)
            if whole_root:
                material = manifest["whole_root_material"]
                missing = dict(manifest)
                del missing["whole_root_material"]
                for invalid in (missing, dict(manifest, extra=True),
                                dict(manifest, whole_root_material=dict(material, extra=[1] * 32)),
                                dict(manifest, whole_root_material=dict(material, template=[10] * 32)),
                                dict(manifest, whole_root_material=dict(material, base=[0] * 32)),
                                dict(manifest, whole_root_material=dict(material, tool=[True] * 32))):
                    with self.assertRaises(ValueError):
                        owner.dispatch(cleanup_request(invalid))
            self.assertEqual(owner.dispatch(cleanup)["status"], "unknown")
            self.assertTrue(slot.is_dir())
            approved.return_value = True
            retire = backend.retire_capture

            def interrupt_after_removal(original):
                retire(original)
                raise OSError("lost cleanup journal reply")

            with patch.object(backend, "retire_capture", side_effect=interrupt_after_removal):
                self.assertEqual(owner.dispatch(cleanup)["status"], "unknown")
            self.assertEqual(owner.dispatch(observe)["status"], "unknown")
            self.assertFalse(slot.exists())
            self.assertFalse((self.materials.root / name).exists())
            whole = WholeVmGuest(RestoreGuest(owner, None, None), fanout)
            self.assertEqual(whole.dispatch(freeze)["fault"]["code"], "workspace-has-pending-effects")
            self.assertEqual(whole.dispatch(observe_freeze)["fault"]["code"], "original-roster-not-recorded")
            client, server = socket.socketpair()
            with client, server:
                client.settimeout(2)
                data = cleanup["manifest"].encode()
                framed = {key: value for key, value in cleanup.items() if key != "manifest"}
                _write_frame(client, dict(framed, version=2))
                client.sendall(len(data).to_bytes(4, "big") + data)
                _reply(None, server, _read_frame, _write_frame, owner)
                reply = _read_frame(client)
            self.assertEqual(reply["status"], "cleaned")
            self.assertEqual(reply["source"], asdict(worker))
            self.assertEqual(reply["operation"], operation)
            self.assertEqual(running_work.read_bytes(), b"unchanged original C")
            signal_worker.assert_not_called()
        with CheckpointGuest(journal, plan.runtime_id, plan.generation, backend, max_plans=8, scope=scope) as owner:
            self.assertEqual(owner.dispatch(observe), reply)
            self.assertEqual(owner.dispatch(cleanup), reply)
            with self.assertRaises(ValueError):
                owner.dispatch(cleanup_request(dict(manifest, tool=[2] * 32)))
            self.assertEqual(owner.dispatch({"operation": "checkpoint_observe", "version": 1,
                                             "plan": plan.wire()})["status"], "capture_failed")
            whole = WholeVmGuest(RestoreGuest(owner, None, None), fanout)
            expected = {"version": 1, "status": "frozen", "freeze": freeze["freeze"]}
            self.assertEqual(whole.dispatch(freeze), expected)
            self.assertEqual(whole.dispatch(observe_freeze), expected)

    @unittest.skipUnless(Path("/proc/self/ns/pid").exists(), "requires Linux process identity")
    def test_pidfd_closed_when_poll_registration_fails(self):
        # Use a dedicated single-threaded, childless process so a parallel
        # test runner's ProcessPoolExecutor resource_tracker does not trigger
        # unsupported-workload-activity rejection on os.getpid().
        child = subprocess.Popen(
            [sys.executable, "-c", "import time; time.sleep(60)"],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        try:
            process = linux.Process.read(child.pid)
            source = linux.Source(process, process, self.root, self.root, (), self.root)
            backend = linux.LinuxCheckpoint(
                self.root / "pidfd-capture", capability=lambda: True, capture_boundary=lambda _: nullcontext(source),
                materials=None, material_mounts=None, candidate_scope=None, candidate_lookup=None,
                candidate_retire=None)
            with (patch.object(linux, "source_matches", return_value=True),
                  patch.object(linux, "_state", return_value="R"),
                  patch.object(linux.select, "poll") as poll,
                  patch.object(linux.signal, "pidfd_send_signal") as send):
                fd = os.open("/dev/null", os.O_RDONLY)
                try:
                    poll.return_value.register.side_effect = OSError("poll registration failed")
                    with patch.object(linux.os, "pidfd_open", return_value=fd):
                        with self.assertRaisesRegex(OSError, "poll registration failed"):
                            backend._capture(self.capture)
                    with self.assertRaises(OSError):
                        os.fstat(fd)
                    send.assert_not_called()
                finally:
                    try:
                        os.close(fd)
                    except OSError:
                        pass
        finally:
            child.terminate()
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=5)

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
                def exchange(message, payload=b"", *, close_write=True):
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
                            if close_write:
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
                framed = dict(write, version=2)
                trailer = import_trailer(self.prepare.material_sha256)
                with self.assertRaises(OSError):
                    exchange(framed, payload + trailer[:-1] + bytes([trailer[-1] ^ 1]), close_write=False)
                self.assertFalse((self.materials.root / self.prepare.operation_id).exists())
                response, data = exchange(framed, payload + trailer, close_write=False)
                self.assertEqual(response, {"status": "imported", "plan": self.prepare.wire()})
                self.assertEqual(data, b"")
                response, _ = exchange(observe)
                self.assertEqual(response, {"status": "imported", "plan": self.prepare.wire()})
                response, _ = exchange(framed, payload + trailer, close_write=False)
                self.assertEqual(response["status"], "imported")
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

    @unittest.skipUnless(hasattr(os, "pidfd_open") and hasattr(signal, "pidfd_send_signal"),
                         "requires Linux PIDFD")
    def test_capture_keeps_nested_workspace_and_fences_lost_original_process(self):
        merged = self.root / "merged"
        nested = merged / "first" / "second"
        nested.mkdir(parents=True)
        (nested / "marker").write_bytes(b"twelve")
        cgroup = self.root / "original-scope"
        cgroup.mkdir()
        for live in (True, False):
            with self.subTest(live=live), subprocess.Popen(
                [sys.executable, "-c", "import time; print('ready', flush=True); time.sleep(20)"],
                stdout=subprocess.PIPE,
            ) as child:
                try:
                    self.assertEqual(child.stdout.readline(), b"ready\n")
                    process = linux.Process.read(child.pid)
                    (cgroup / "cgroup.procs").write_text(f"{child.pid}\n")
                    source = linux.Source(process, process, cgroup, merged, (), merged)
                    plan = Plan.parse(dict(self.capture.wire(), operation_id=f"capture-{int(live)}"))
                    material = CheckpointMaterials(self.root / f"store-{live}", max_bytes=1024,
                        volume_sizes=lambda plan, roots: [1, 6],
                        encode=lambda root, path, length: path.write_bytes(b"i" if length == 1 else
                            (root / "first" / "second" / "marker").read_bytes()))

                    def prove_continuity(_plan, observed_source):
                        self.assertEqual(observed_source, source)
                        if not live:
                            child.kill()
                            child.wait(timeout=4)
                        return True

                    backend = linux.LinuxCheckpoint(self.root / f"capture-{live}", capability=lambda: True,
                        capture_boundary=lambda plan: nullcontext(source), materials=material,
                        material_mounts=None, candidate_scope=None, candidate_lookup=None,
                        candidate_retire=None, prove_continuity=prove_continuity)
                    with (patch.object(linux, "_workspace_matches", return_value=True),
                          patch.object(linux, "_check_workload_files"), patch.object(linux, "_criu"),
                          patch.object(linux, "_delta_checkpoint") as delta):
                        if live:
                            backend.execute(plan)
                            receipt = backend.observe(plan)
                            self.assertTrue(receipt["source_observation"]["current"])
                        else:
                            with self.assertRaises(OSError):
                                backend.execute(plan)
                            self.assertIsNone(backend.observe(plan))
                        delta.assert_not_called()
                    state = backend.paths / plan.operation_id / "source-observation"
                    observation = json.loads(state.read_bytes())
                    self.assertEqual(observation["after_seal"]["state"], "T")
                    self.assertTrue(observation["after_seal"]["state_namespace_verified"])
                    self.assertEqual(observation["after_resume"]["pidfd_exit_ready"], not live)
                    if not live:
                        self.assertEqual(observation["failure"]["phase"], "prove-source-continuity")
                    slot = material.root / plan.operation_id
                    self.assertEqual((slot / "layer-00.ext4").read_bytes(), b"twelve")
                finally:
                    if child.poll() is None:
                        child.kill()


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


class OptimizationSliceTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.capture = Plan.parse(SAMPLES[1]["request"]["plan"])
        self.blobs = (b"CRIU process image", b"frozen upper layer", b"initial lower layer")
        self.materials = CheckpointMaterials(
            self.root / "store",
            max_bytes=sum(len(blob) for blob in self.blobs),
            volume_sizes=lambda _plan, roots: [len(blob) for blob in roots],
            encode=lambda root, output, _length: output.write_bytes(root),
        )
        self.records = self.materials.capture(self.capture, self.blobs)
        manifest_data = {
            "operation": OP,
            "source": SOURCE,
            "checkpoint": self.capture.checkpoint_id,
            "scope": self.capture.scope,
            "physical_parents": [],
            "files": self.records,
        }
        self.manifest = json.dumps(manifest_data, separators=(",", ":")).encode()
        self.manifest_sha = hashlib.sha256(self.manifest).hexdigest()

    def _prepare_plan(self, idx):
        base = dict(SAMPLES[2]["request"]["plan"], material_sha256=self.manifest_sha)
        base["operation_id"] = f"prepare-op-{idx}"
        base["candidate_id"] = f"branch-{idx}"
        return Plan.parse(base)

    def test_l2_1_export_ordinal_does_not_rehash_or_open_other_ordinals(self):
        from tools.hot_fanout import checkpoint_material

        opened = []
        real_open_regular = checkpoint_material._open_regular

        def tracking_open(path):
            opened.append(Path(path).name)
            return real_open_regular(path)

        with (patch.object(checkpoint_material, "_hash_stream", wraps=checkpoint_material._hash_stream) as hasher,
              patch.object(checkpoint_material, "_open_regular", side_effect=tracking_open)):
            for ordinal, expected in enumerate(self.blobs):
                opened.clear()
                with self.materials.export(self.capture, ordinal=ordinal) as export:
                    self.assertEqual(export.files, self.records)
                    self.assertEqual(export.readers[ordinal].read(), expected)
                    for other in range(len(self.blobs)):
                        if other != ordinal:
                            self.assertIsNone(export.readers[other])
                expected_name = f"{self.records[ordinal]['name']}.ext4"
                self.assertEqual(opened, ["manifest.json", expected_name])
            self.assertEqual(hasher.call_count, 0)

        # Verify tampering with ordinal 1 fails ordinal 1 export while ordinal 0 remains readable.
        target = self.materials.root / self.capture.operation_id / f"{self.records[1]['name']}.ext4"
        target.chmod(0o600)
        target.write_bytes(b"tampered")
        with self.assertRaises(ValueError):
            with self.materials.export(self.capture, ordinal=1):
                pass
        with self.materials.export(self.capture, ordinal=0) as export:
            self.assertEqual(export.readers[0].read(), self.blobs[0])

    def test_l2_1_service_material_read_streams_each_ordinal_without_rehashing(self):
        from tools.hot_fanout import checkpoint_material

        class Backend:
            def __init__(self, store):
                self.store = store

            def available(self):
                return True

            def execute(self, plan):
                pass

            def observe(self, plan):
                return {"files": self.store._load(plan)[1]}

            def export_materials(self, plan, ordinal=None):
                return self.store.export(plan, ordinal=ordinal)

        backend = Backend(self.materials)
        with (CheckpointGuest(self.root / "journal", "vm-c", 9, backend, max_plans=8) as owner,
              patch.object(checkpoint_material, "_hash_stream", wraps=checkpoint_material._hash_stream) as hasher):
            owner.dispatch(SAMPLES[1]["request"])
            with ThreadPoolExecutor(max_workers=1) as executor:
                for ordinal, expected in enumerate(self.blobs):
                    client, server = socket.socketpair()

                    def serve(sock=server):
                        with sock:
                            _reply(None, sock, _read_frame, _write_frame, owner)

                    future = executor.submit(serve)
                    with client:
                        client.settimeout(5)
                        _write_frame(client, {
                            "operation": "checkpoint_material_read",
                            "version": 1,
                            "plan": self.capture.wire(),
                            "ordinal": ordinal,
                        })
                        response = _read_frame(client)
                        with client.makefile("rb") as body:
                            data = body.read()
                    future.result(timeout=5)
                    self.assertEqual(response["file"], self.records[ordinal])
                    self.assertEqual(data, expected)
            self.assertEqual(hasher.call_count, 0)

    def _import_store(self, name="dest"):
        return CheckpointMaterials(
            self.root / name,
            max_bytes=sum(len(blob) for blob in self.blobs),
            volume_sizes=lambda _plan, roots: [len(blob) for blob in roots],
            encode=lambda root, output, _length: output.write_bytes(root),
        )

    def test_l2_2_cas_deduplicates_imports_skips_rehash_and_refcounts_retire(self):
        from tools.hot_fanout import checkpoint_material

        dest = self._import_store("dest-cas")
        plans = [self._prepare_plan(i) for i in range(3)]
        with patch.object(checkpoint_material, "_hash_stream", wraps=checkpoint_material._hash_stream) as hasher:
            # First import writes once and hashes each blob once.
            dest.import_adopted(
                plans[0], self.manifest, OP, SOURCE, [io.BytesIO(blob) for blob in self.blobs]
            )
            self.assertEqual(hasher.call_count, len(self.blobs))

            # Sibling plans fit within 1x max_bytes and incur 0 hash calls and 0 disk writes.
            for plan in plans[1:]:
                dest.import_adopted(
                    plan, self.manifest, OP, SOURCE, [io.BytesIO(blob) for blob in self.blobs]
                )
            self.assertEqual(hasher.call_count, len(self.blobs))

            # imported(..., verify=True) uses sealed stamps instead of re-hashing every byte.
            imports = [dest.imported(plan) for plan in plans]
            self.assertEqual(hasher.call_count, len(self.blobs))

        self.assertEqual(imports[0].volumes, imports[1].volumes)
        self.assertEqual(imports[1].volumes, imports[2].volumes)
        self.assertTrue(all(path.exists() for path in imports[0].volumes))

        # Retire plans 0 and 1: shared backing files remain valid for plan 2.
        dest.retire_import(plans[0])
        self.assertTrue(dest.import_absent(plans[0]))
        self.assertTrue(imports[2].process.exists())
        self.assertEqual(dest.imported(plans[2]).volumes, imports[2].volumes)

        dest.retire_import(plans[1])
        self.assertTrue(dest.import_absent(plans[1]))
        self.assertTrue(imports[2].process.exists())

        # Retiring the final holder cleans up the shared CAS slot and .shared directory.
        dest.retire_import(plans[2])
        self.assertTrue(dest.import_absent(plans[2]))
        self.assertFalse(imports[2].process.exists())
        self.assertEqual(list(dest.root.iterdir()), [])

    def test_l2_2_cas_detects_tampering_across_shared_holders(self):
        dest = self._import_store("dest-tamper")
        plans = [self._prepare_plan(i) for i in range(2)]
        for plan in plans:
            dest.import_adopted(
                plan, self.manifest, OP, SOURCE, [io.BytesIO(blob) for blob in self.blobs]
            )
        shared_process = dest.imported(plans[0]).process
        shared_process.chmod(0o600)
        shared_process.write_bytes(b"corrupted")
        for plan in plans:
            with self.assertRaises(ValueError):
                dest.imported(plan)

    def test_l0_4_concurrent_serve_vsock_handles_control_rpc_while_streaming_blocked(self):
        import queue
        import threading
        from tools.hot_fanout import service
        from tools.hot_fanout.control import GuestFanout

        stream_started = threading.Event()
        allow_finish = threading.Event()

        class BlockedReader:
            def __init__(self, data):
                self.data = data
                self.done = False

            def read(self, _size):
                if self.done:
                    return b""
                stream_started.set()
                allow_finish.wait(timeout=5)
                self.done = True
                return self.data

            def close(self):
                pass

        class ConcurrentBackend:
            def __init__(self, store, blobs):
                self.store = store
                self.blobs = blobs

            def available(self):
                return True

            def execute(self, plan):
                pass

            def observe(self, plan):
                return {"files": self.store._load(plan)[1]}

            def export_materials(self, plan, ordinal=None):
                if ordinal == 0:
                    from contextlib import contextmanager

                    @contextmanager
                    def blocked():
                        yield SimpleNamespace(
                            files=self.store._load(plan)[1],
                            readers=(BlockedReader(self.blobs[0]), None, None),
                        )

                    return blocked()
                return self.store.export(plan, ordinal=ordinal)

        backend = ConcurrentBackend(self.materials, self.blobs)
        fanout_backend = SimpleNamespace(checkpoint_available=lambda: True)

        accept_queue = queue.Queue()
        listening = threading.Event()

        class FakeListener:
            def __enter__(self):
                return self

            def __exit__(self, *_):
                return False

            def bind(self, _addr):
                pass

            def listen(self, _backlog):
                pass

            def accept(self):
                item = accept_queue.get()
                if item is None:
                    raise OSError("stop")
                return item

        real_socket = socket.socket
        real_socketpair = socket.socketpair
        with (GuestFanout(self.root / "fanout", self.capture.checkpoint_id, fanout_backend,
                          max_branches=4, max_batches=4, ports=range(31000, 31010)) as fanout,
              CheckpointGuest(self.root / "journal", "vm-c", 9, backend, max_plans=8) as owner):
            owner.dispatch(SAMPLES[1]["request"])
            with patch.object(
                service.socket, "socket",
                side_effect=lambda family, kind, *a, **kw: (
                    FakeListener() if family == socket.AF_VSOCK else real_socket(family, kind, *a, **kw)
                ),
            ):
                def run_server():
                    try:
                        service.serve_vsock(fanout, checkpoint=owner, after_listen=listening.set)
                    except OSError:
                        pass

                server_thread = threading.Thread(target=run_server, daemon=True)
                server_thread.start()
                self.assertTrue(listening.wait(timeout=2))

                # 1. Start a blocked streaming read on connection 1.
                c1, s1 = real_socketpair()
                accept_queue.put((s1, (socket.VMADDR_CID_HOST, 101)))
                c1.settimeout(5)
                _write_frame(c1, {
                    "operation": "checkpoint_material_read",
                    "version": 1,
                    "plan": self.capture.wire(),
                    "ordinal": 0,
                })
                header = _read_frame(c1)
                self.assertEqual(header["status"], "stream")
                self.assertTrue(stream_started.wait(timeout=2))

                # 2. While connection 1 is blocked mid-stream, lightweight control RPCs must respond immediately.
                c2, s2 = real_socketpair()
                accept_queue.put((s2, (socket.VMADDR_CID_HOST, 102)))
                with c2:
                    c2.settimeout(1.0)
                    _write_frame(c2, {
                        "operation": "checkpoint_probe",
                        "version": 1,
                        "runtime": {"runtime_id": "vm-c", "generation": 9},
                    })
                    probe_reply = _read_frame(c2)
                    self.assertEqual(probe_reply["status"], "available")

                c3, s3 = real_socketpair()
                accept_queue.put((s3, (socket.VMADDR_CID_HOST, 103)))
                with c3:
                    c3.settimeout(1.0)
                    _write_frame(c3, {"operation": "probe"})
                    fanout_reply = _read_frame(c3)
                    self.assertEqual(fanout_reply["status"], "checkpoint_ready")

                # 3. Unblock connection 1 and verify it completes cleanly.
                allow_finish.set()
                with c1, c1.makefile("rb") as body:
                    self.assertEqual(body.read(), self.blobs[0])

                accept_queue.put(None)
                server_thread.join(timeout=3)
                self.assertFalse(server_thread.is_alive())

    def test_criu_dump_uses_v1_and_preserves_failure_detail_capture(self):
        source_text = Path(linux.__file__).read_text()
        self.assertIn('"--log-file", "dump.log", "-v1",', source_text)
        self.assertNotIn('"-v4"', source_text)
