"""Unit and real Linux 6.8 Btrfs+OverlayFS integration tests for btrfs_delta."""

from contextlib import nullcontext
from dataclasses import asdict
import json
import os
from pathlib import Path
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
import unittest
from types import SimpleNamespace
from unittest.mock import patch

from tools.hot_fanout import btrfs_delta, checkpoint_linux as linux, whole_root
from tools.hot_fanout.checkpoint import Plan
from tools.hot_fanout.checkpoint_linux import LinuxCheckpoint, Process, Source
from tools.hot_fanout.workspace_registry import WorkspaceRegistry
from tools.tests.test_checkpoint_material import SAMPLES


def _can_run_real_btrfs() -> bool:
    return (
        os.geteuid() == 0
        and shutil.which("mkfs.btrfs") is not None
        and shutil.which("btrfs") is not None
        and shutil.which("zstd") is not None
        and shutil.which("mksquashfs") is not None
    )


class BtrfsDeltaUnitTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()

    def test_init_branch_upper_rejects_invalid_branch_id_and_builds_subvol(self):
        with self.assertRaises(ValueError):
            btrfs_delta.init_branch_upper(self.root, "../escape")
        with self.assertRaises(ValueError):
            btrfs_delta.init_branch_upper(self.root, "")

        calls = []

        def fake_run(argv, **kwargs):
            calls.append(argv)
            if argv[:3] == [btrfs_delta.BTRFS, "subvolume", "create"]:
                Path(argv[3]).mkdir(mode=0o755)
            return subprocess.CompletedProcess(argv, 0, b"", b"")

        with patch.object(btrfs_delta, "_run", side_effect=fake_run):
            branch = btrfs_delta.init_branch_upper(self.root, "b-01")

        self.assertEqual(branch.subvol, self.root / "branch-b-01")
        self.assertEqual(branch.upper, self.root / "branch-b-01" / "upper")
        self.assertEqual(branch.work, self.root / "branch-b-01" / "work")
        self.assertTrue((branch.subvol / btrfs_delta.BRANCH_MARKER).is_file())
        self.assertEqual(calls[0], [btrfs_delta.BTRFS, "subvolume", "create", str(branch.subvol)])
        self.assertEqual(btrfs_delta.resolve_subvolume(branch.upper), branch.subvol)
        self.assertEqual(btrfs_delta.resolve_subvolume(branch), branch.subvol)

    def test_snapshot_upper_ro_and_pack_modes_command_shapes(self):
        btrfs_root = self.root / "btrfs"
        btrfs_root.mkdir()
        subvol = btrfs_root / "branch-s1"
        subvol.mkdir()
        (subvol / "upper").mkdir()
        (subvol / "work").mkdir()
        (subvol / btrfs_delta.BRANCH_MARKER).write_bytes(b"")

        snap = self.root / "snap-ro"
        with patch.object(btrfs_delta, "_run") as run_mock:
            btrfs_delta.snapshot_upper_ro(subvol / "upper", snap)
            run_mock.assert_called_once_with(
                [btrfs_delta.BTRFS, "subvolume", "snapshot", "-r", str(subvol), str(snap)],
                timeout=30,
            )

        snap.mkdir()
        (snap / "upper").mkdir()
        (snap / btrfs_delta.BRANCH_MARKER).write_bytes(b"")

        # Test tar_zstd pipeline command
        tar_out = self.root / "out.tar.zst"
        with patch.object(btrfs_delta, "_run_pipeline") as pipe_mock:
            def touch_staged(p1, p2, **kwargs):
                Path(p2[-1]).write_bytes(b"tarzst")
                return b"", b""
            pipe_mock.side_effect = touch_staged
            btrfs_delta.pack_delta_archive(snap, tar_out, mode="tar_zstd")
            p1, p2 = pipe_mock.call_args[0]
            self.assertEqual(p1[:7], [btrfs_delta.TAR, "--numeric-owner", "--xattrs", "--xattrs-include=*", "--acls", "-cf", "-"])
            self.assertEqual(p1[7:], ["-C", str(snap / "upper"), "."])
            self.assertEqual(p2[:4], [btrfs_delta.ZSTD, "-T0", "-3", "-q"])
            self.assertTrue(tar_out.is_file())

        # Test squashfs_zstd command
        sq_out = self.root / "out.sqfs"
        with patch.object(btrfs_delta, "_run") as run_mock:
            def touch_sq(argv, **kwargs):
                Path(argv[2]).write_bytes(b"hsqs")
                return subprocess.CompletedProcess(argv, 0, b"", b"")
            run_mock.side_effect = touch_sq
            btrfs_delta.pack_delta_archive(snap, sq_out, mode="squashfs_zstd")
            argv = run_mock.call_args[0][0]
            self.assertEqual(argv[:2], [btrfs_delta.MKSQUASHFS, str(snap / "upper")])
            self.assertIn("-comp", argv)
            self.assertIn("zstd", argv)
            self.assertTrue(sq_out.is_file())

        # Test btrfs_send_zstd incremental -p command
        parent_snap = self.root / "parent-snap"
        parent_snap.mkdir()
        send_out = self.root / "out.send.zst"
        with patch.object(btrfs_delta, "_run_pipeline") as pipe_mock:
            def touch_send(p1, p2, **kwargs):
                Path(p2[-1]).write_bytes(b"sendzst")
                return b"", b""
            pipe_mock.side_effect = touch_send
            btrfs_delta.pack_delta_archive(snap, send_out, parent_snap_ro=parent_snap, mode="btrfs_send_zstd")
            p1, p2 = pipe_mock.call_args[0]
            self.assertEqual(p1, [btrfs_delta.BTRFS, "send", "-q", "-p", str(parent_snap), str(snap)])
            self.assertEqual(p2[:4], [btrfs_delta.ZSTD, "-T0", "-3", "-q"])
            self.assertTrue(send_out.is_file())

        with self.assertRaises(ValueError):
            btrfs_delta.pack_delta_archive(snap, self.root / "bad.out", mode="invalid_mode")

    def test_mount_delta_overlay_stacks_newest_delta_first(self):
        base = self.root / "base"
        d1 = self.root / "d1"
        d2 = self.root / "d2"
        d2_upper = d2 / "upper"
        upper = self.root / "upper"
        work = self.root / "work"
        merged = self.root / "merged"
        for p in (base, d1, d2, d2_upper, upper, work, merged):
            p.mkdir()
        (d2 / btrfs_delta.BRANCH_MARKER).write_bytes(b"")

        with patch.object(btrfs_delta, "_mount") as mount_mock:
            btrfs_delta.mount_delta_overlay(base, [d1, d2], upper, work, merged)
            mount_mock.assert_called_once()
            options = mount_mock.call_args.kwargs["options"]
            self.assertIn(f"lowerdir={d2_upper}:{d1}:{base},", options)
            self.assertIn(f"upperdir={upper},workdir={work},", options)

    def test_checkpoint_btrfs_delta_snapshots_in_sigstop_and_packs_after_sigcont(self):
        plan = Plan.parse(dict(SAMPLES[1]["request"]["plan"], scope=whole_root.SCOPE))
        capture_dir = self.root / "capture"
        capture_dir.mkdir(mode=0o700)
        scope = self.root / "cgroup"
        scope.mkdir()
        merged = self.root / "merged"
        merged.mkdir()
        upper = self.root / "upper"
        upper.mkdir()
        base = self.root / "base"
        base.mkdir()

        child = subprocess.Popen(
            [sys.executable, "-c", "import time; print('ready', flush=True); time.sleep(20)"],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        )
        try:
            self.assertEqual(child.stdout.readline(), b"ready\n")
            worker = Process.read(child.pid)
            (scope / "cgroup.procs").write_text(f"{worker.pid}\n")
            source = Source(worker, worker, scope, merged, (base,), upper, "/")
            backend = LinuxCheckpoint(
                capture_dir,
                capability=lambda: True,
                capture_boundary=lambda _plan: nullcontext(source),
                materials=SimpleNamespace(retire_capture=lambda _p: None),
                material_mounts=SimpleNamespace(),
                candidate_scope=None,
                candidate_lookup=None,
                candidate_retire=None,
                capture_mode="btrfs_delta",
                capture_source=lambda _plan: source,
                btrfs_archive_mode="tar_zstd",
            )
            events = []

            def fake_criu(init, action, images, logs, *opts, **kwargs):
                events.append(("criu", linux._state(worker.pid)))
                (images / "core-1.img").write_bytes(b"criu-core")

            def fake_snap(src_upper, dst_snap):
                events.append(("snapshot", linux._state(worker.pid)))
                Path(dst_snap).mkdir(mode=0o755)
                (Path(dst_snap) / "file.txt").write_bytes(b"snap-content")
                return Path(dst_snap)

            def fake_pack(snap_ro, out_path, *, parent_snap_ro=None, mode="tar_zstd"):
                events.append(("pack", linux._state(worker.pid)))
                Path(out_path).write_bytes(b"compact-delta-archive")
                return Path(out_path)

            with (
                patch.object(linux, "source_matches", return_value=True),
                patch.object(linux, "_pids", return_value={worker.pid}),
                patch.object(linux, "_view_matches", return_value=True),
                patch.object(linux, "_check_workload_files"),
                patch.object(linux, "_criu", side_effect=fake_criu),
                patch.object(whole_root, "validate_lower"),
                patch.object(whole_root, "validate_view"),
                patch.object(btrfs_delta, "same_btrfs_filesystem", return_value=True),
                patch.object(btrfs_delta, "snapshot_upper_ro", side_effect=fake_snap),
                patch.object(btrfs_delta, "pack_delta_archive", side_effect=fake_pack),
            ):
                self.assertIsNone(backend.capture_refusal(plan))
                backend.execute(plan)
                receipt = backend.observe(plan)

            self.assertEqual(events[0], ("criu", "T"))
            self.assertEqual(events[1], ("snapshot", "T"))
            self.assertEqual(events[2][0], "pack")
            self.assertIn(events[2][1], ("R", "S"))
            self.assertEqual(receipt["capture_mode"], "btrfs_delta")
            self.assertEqual(receipt["delta_mode"], "tar_zstd")
            self.assertEqual(receipt["delta_archive"], "delta.tar.zst")
            self.assertEqual(receipt["files"][1]["bytes"], len(b"compact-delta-archive"))

            with patch.object(btrfs_delta, "delete_subvolume", return_value=True) as del_mock:
                self.assertTrue(backend.retire_capture(plan))
                del_mock.assert_called()
        finally:
            if child.stdout is not None:
                child.stdout.close()
            if child.poll() is None:
                child.terminate()
                child.wait(timeout=5)

    def test_workspace_registry_btrfs_delta_profile_and_volume_sizes(self):
        reg_dir = self.root / "reg"
        btrfs_root = self.root / "btrfs"
        btrfs_root.mkdir()
        profile = {
            "scope": whole_root.SCOPE,
            "max_plans": 4,
            "max_bytes": 4 * 1024**3,
            "volume_bytes": 64 * 1024**2,
            "root_volume_bytes": 1536 * 1024**2,
            "capture_mode": "btrfs_delta",
            "btrfs_root": str(btrfs_root),
            "slots": [
                {
                    "slot": "slot0",
                    "kind": "session",
                    "work_cgroup": str(whole_root.WORKERS),
                    "sdk_cgroup": str(whole_root.SDK),
                    "workspace": str(whole_root.MERGED),
                    "port": 49983,
                    "health": "/bin/true",
                    "worker_unit": "sandproof-checkpoint-worker.service",
                }
            ],
        }
        reg = WorkspaceRegistry(reg_dir, profile)
        self.assertEqual(reg.capture_mode, "btrfs_delta")
        delta_file = self.root / "delta.tar.zst"
        delta_file.write_bytes(b"x" * 1024 * 1024)
        sizes = reg.volume_sizes(None, (self.root / "images", delta_file))
        self.assertEqual(sizes, [64 * 1024**2, 1024 * 1024])

        # Backward compatibility: default stable mode keeps exact 1536 MiB root_volume_bytes.
        stable_profile = dict(profile)
        stable_profile.pop("capture_mode")
        stable_profile.pop("btrfs_root")
        stable_reg = WorkspaceRegistry(self.root / "reg-stable", stable_profile)
        self.assertEqual(stable_reg.volume_sizes(None, ("img", "root")), [64 * 1024**2, 1536 * 1024**2])



    def test_whole_root_upper_dir_and_write_btrfs_delta_volume(self):
        fake_root = self.root / "whole-root"
        fake_root.mkdir()
        with patch.object(whole_root, "ROOT", fake_root), patch.object(whole_root, "UPPER_SUBVOL", fake_root / "branch-source"):
            self.assertEqual(whole_root.upper_dir(), fake_root / "upper")
            branch_upper = fake_root / "branch-source" / "upper"
            branch_upper.mkdir(parents=True)
            (fake_root / "branch-source" / btrfs_delta.BRANCH_MARKER).write_bytes(b"")
            self.assertEqual(whole_root.upper_dir(), branch_upper)

        snap = self.root / "snap"
        snap.mkdir()
        out = self.root / "out.tar.zst"
        with patch.object(btrfs_delta, "pack_delta_archive", return_value=out) as pack_mock:
            res = whole_root.write_btrfs_delta_volume(snap, out, mode="tar_zstd")
            self.assertEqual(res, out)
            pack_mock.assert_called_once_with(snap, out, parent_snap_ro=None, mode="tar_zstd")


@unittest.skipUnless(_can_run_real_btrfs(), "requires root + mkfs.btrfs + btrfs + zstd + mksquashfs")
class BtrfsDeltaRealLoopbackTests(unittest.TestCase):
    def setUp(self):
        self.tmp_obj = tempfile.TemporaryDirectory(prefix="sandproof-btrfs-test-")
        self.tmp = Path(self.tmp_obj.name).resolve()
        self.mounts = []
        self.addCleanup(self._cleanup)

    def _cleanup(self):
        for mp in reversed(self.mounts):
            if mp.is_mount():
                subprocess.run(["/usr/bin/umount", "-l", str(mp)], check=False)
        self.tmp_obj.cleanup()

    def _mount_loop_btrfs(self, name: str, size_mb: int = 512) -> Path:
        img = self.tmp / f"{name}.img"
        mnt = self.tmp / name
        mnt.mkdir(mode=0o755)
        with img.open("wb") as stream:
            stream.truncate(size_mb * 1024 * 1024)
        subprocess.run(["/usr/sbin/mkfs.btrfs", "-q", str(img)], check=True, stdout=subprocess.DEVNULL)
        subprocess.run(["/usr/bin/mount", "-o", "loop", str(img), str(mnt)], check=True)
        self.mounts.append(mnt)
        return mnt

    def _populate_base_lower(self, base: Path):
        base.mkdir(mode=0o755)
        (base / "keep.txt").write_text("base-keep\n")
        (base / "modify.txt").write_text("base-old\n")
        (base / "delete_me.txt").write_text("delete-this\n")
        (base / "dir_replace").mkdir(mode=0o755)
        (base / "dir_replace" / "old_inner.txt").write_text("old-dir-content\n")
        perm = base / "perm_test.sh"
        perm.write_text("#!/bin/sh\necho base\n")
        perm.chmod(0o644)

    def _assert_restored_overlay_semantics(self, merged: Path, expected_payload: bytes):
        self.assertEqual((merged / "keep.txt").read_text(), "base-keep\n")
        self.assertEqual((merged / "modify.txt").read_text(), "modified-in-upper\n")
        self.assertFalse((merged / "delete_me.txt").exists())
        self.assertFalse((merged / "dir_replace" / "old_inner.txt").exists())
        self.assertEqual((merged / "dir_replace" / "new_inner.txt").read_text(), "replaced-opaque-dir\n")
        self.assertTrue((merged / "sym").is_symlink())
        self.assertEqual(os.readlink(merged / "sym"), "added.txt")
        self.assertEqual((merged / "added.txt").read_text(), "added-content\n")
        st = (merged / "uid1000_file").lstat()
        self.assertEqual(st.st_uid, 1000)
        self.assertEqual(st.st_gid, 1000)
        self.assertEqual(stat.S_IMODE(st.st_mode), 0o750)
        self.assertEqual((merged / "payload_16m.bin").read_bytes(), expected_payload)

    def test_real_btrfs_overlay_roundtrip_all_formats_and_benchmark(self):
        mnt1 = self._mount_loop_btrfs("btrfs1", size_mb=512)
        mnt2 = self._mount_loop_btrfs("btrfs2", size_mb=512)
        base = self.tmp / "base_lower"
        self._populate_base_lower(base)

        branch1 = btrfs_delta.init_branch_upper(mnt1, "b1")
        merged1 = self.tmp / "merged1"
        merged1.mkdir(mode=0o755)
        btrfs_delta.mount_delta_overlay(base, [], branch1, None, merged1)
        self.mounts.append(merged1)

        # Apply full OverlayFS mutation set + 16 MiB dirty payload (compressible + random mix)
        (merged1 / "added.txt").write_text("added-content\n")
        (merged1 / "sym").symlink_to("added.txt")
        (merged1 / "modify.txt").write_text("modified-in-upper\n")
        (merged1 / "delete_me.txt").unlink()
        shutil.rmtree(merged1 / "dir_replace")
        (merged1 / "dir_replace").mkdir(mode=0o755)
        (merged1 / "dir_replace" / "new_inner.txt").write_text("replaced-opaque-dir\n")
        uid_file = merged1 / "uid1000_file"
        uid_file.write_text("owned-by-1000\n")
        os.chown(uid_file, 1000, 1000)
        uid_file.chmod(0o750)
        payload = os.urandom(16 * 1024 * 1024)
        (merged1 / "payload_16m.bin").write_bytes(payload)

        # 1) Measure freeze-window snapshot latency (cold dirty flush + steady-state 2nd snapshot)
        t0 = time.perf_counter()
        snap1 = btrfs_delta.snapshot_upper_ro(branch1.upper, mnt1 / "snap-b1")
        snap1_ms = (time.perf_counter() - t0) * 1000.0

        t0 = time.perf_counter()
        snap1_steady = btrfs_delta.snapshot_upper_ro(branch1, mnt1 / "snap-b1-steady")
        snap1_steady_ms = (time.perf_counter() - t0) * 1000.0
        btrfs_delta.delete_subvolume(snap1_steady)

        # Verify whiteout c(0,0) and trusted.overlay.opaque=y in snap1/upper
        whiteout_stat = (snap1 / "upper" / "delete_me.txt").lstat()
        self.assertTrue(stat.S_ISCHR(whiteout_stat.st_mode))
        self.assertEqual((os.major(whiteout_stat.st_rdev), os.minor(whiteout_stat.st_rdev)), (0, 0))
        self.assertEqual(os.getxattr(snap1 / "upper" / "dir_replace", "trusted.overlay.opaque"), b"y")

        # 2) Pack all 3 formats asynchronously and measure time & size vs 1536 MiB ext4
        archives = {}
        pack_ms = {}
        for mode, fname in (
            ("tar_zstd", "b1.tar.zst"),
            ("squashfs_zstd", "b1.sqfs"),
            ("btrfs_send_zstd", "b1.send.zst"),
        ):
            t0 = time.perf_counter()
            archives[mode] = btrfs_delta.pack_delta_archive(snap1, self.tmp / fname, mode=mode)
            pack_ms[mode] = (time.perf_counter() - t0) * 1000.0

        # 3) Round-trip restore & OverlayFS semantic verification for all 3 formats
        # 3a) tar_zstd -> unpack_delta_to_subvol -> mount_delta_overlay
        restored_tar = btrfs_delta.unpack_delta_to_subvol(archives["tar_zstd"], mnt2 / "restored-tar")
        branch_tar = btrfs_delta.init_branch_upper(mnt2, "restore-tar")
        merged_tar = self.tmp / "merged_tar"
        merged_tar.mkdir()
        btrfs_delta.mount_delta_overlay(base, [restored_tar], branch_tar, None, merged_tar)
        self.mounts.append(merged_tar)
        self._assert_restored_overlay_semantics(merged_tar, payload)
        btrfs_delta.unmount_delta_overlay(merged_tar)

        # 3b) squashfs_zstd -> zero-extract direct loopback lower mount
        branch_sq = btrfs_delta.init_branch_upper(mnt2, "restore-sq")
        merged_sq = self.tmp / "merged_sq"
        merged_sq.mkdir()
        btrfs_delta.mount_delta_overlay(base, [archives["squashfs_zstd"]], branch_sq, None, merged_sq)
        self.mounts.append(merged_sq)
        self._assert_restored_overlay_semantics(merged_sq, payload)
        btrfs_delta.unmount_delta_overlay(merged_sq)

        # 3c) btrfs_send_zstd -> unpack onto mnt2 -> mount_delta_overlay
        restored_b1 = btrfs_delta.unpack_delta_to_subvol(archives["btrfs_send_zstd"], mnt2 / "restored-send-b1")
        branch_send = btrfs_delta.init_branch_upper(mnt2, "restore-send")
        merged_send = self.tmp / "merged_send"
        merged_send.mkdir()
        btrfs_delta.mount_delta_overlay(base, [restored_b1], branch_send, None, merged_send)
        self.mounts.append(merged_send)
        self._assert_restored_overlay_semantics(merged_send, payload)
        btrfs_delta.unmount_delta_overlay(merged_send)

        # 4) Chained incremental btrfs send -p: B1 (16 MiB) -> B2 (+1 MiB delta)
        delta_1m = os.urandom(1024 * 1024)
        (merged1 / "delta_1m.bin").write_bytes(delta_1m)
        t0 = time.perf_counter()
        snap2 = btrfs_delta.snapshot_upper_ro(branch1.upper, mnt1 / "snap-b2")
        snap2_ms = (time.perf_counter() - t0) * 1000.0

        t0 = time.perf_counter()
        b2_send = btrfs_delta.pack_delta_archive(
            snap2, self.tmp / "b2.send.zst", parent_snap_ro=snap1, mode="btrfs_send_zstd"
        )
        b2_pack_ms = (time.perf_counter() - t0) * 1000.0
        b2_size = b2_send.stat().st_size
        self.assertLess(b2_size, 2 * 1024 * 1024)  # ~1 MiB, NOT 17 MiB!

        restored_b2 = btrfs_delta.unpack_delta_to_subvol(b2_send, mnt2 / "restored-send-b2", parent_subvol=restored_b1)
        branch_b2 = btrfs_delta.init_branch_upper(mnt2, "restore-b2")
        merged_b2 = self.tmp / "merged_b2"
        merged_b2.mkdir()
        btrfs_delta.mount_delta_overlay(base, [restored_b2], branch_b2, None, merged_b2)
        self.mounts.append(merged_b2)
        self._assert_restored_overlay_semantics(merged_b2, payload)
        self.assertEqual((merged_b2 / "delta_1m.bin").read_bytes(), delta_1m)
        btrfs_delta.unmount_delta_overlay(merged_b2)
        btrfs_delta.unmount_delta_overlay(merged1)

        # Verify clean subvolume deletion
        self.assertTrue(btrfs_delta.delete_subvolume(snap1))
        self.assertFalse(snap1.exists())
        self.assertFalse(btrfs_delta.delete_subvolume(snap1, missing_ok=True))

        print(
            f"\n[BTRFS_DELTA_BENCH] "
            f"snap1_dirty_16m_ms={snap1_ms:.2f} snap1_steady_ms={snap1_steady_ms:.2f} snap2_1m_ms={snap2_ms:.2f} | "
            f"tar_zst_bytes={archives['tar_zstd'].stat().st_size} ({pack_ms['tar_zstd']:.1f}ms) | "
            f"sqfs_zstd_bytes={archives['squashfs_zstd'].stat().st_size} ({pack_ms['squashfs_zstd']:.1f}ms) | "
            f"send_b1_bytes={archives['btrfs_send_zstd'].stat().st_size} ({pack_ms['btrfs_send_zstd']:.1f}ms) | "
            f"send_b2_incr_bytes={b2_size} ({b2_pack_ms:.1f}ms) vs whole_root_ext4=1610612736"
        )

    def test_real_linux_checkpoint_btrfs_delta_e2e_freeze_window(self):
        mnt = self._mount_loop_btrfs("btrfs_ckpt", size_mb=512)
        base = self.tmp / "base"
        base.mkdir()
        (base / "init.txt").write_text("base\n")
        branch = btrfs_delta.init_branch_upper(mnt, "live")
        merged = mnt / "merged"
        merged.mkdir()
        btrfs_delta.mount_delta_overlay(base, [], branch, None, merged)
        self.mounts.append(merged)
        (merged / "work_16m.bin").write_bytes(os.urandom(16 * 1024 * 1024))

        capture_dir = mnt / "capture"
        capture_dir.mkdir(mode=0o700)
        scope = self.tmp / "scope"
        scope.mkdir()
        (scope / "cgroup.procs").write_text("")

        child = subprocess.Popen(
            [sys.executable, "-c", "import time; print('ready', flush=True); time.sleep(20)"],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        )
        try:
            self.assertEqual(child.stdout.readline(), b"ready\n")
            worker = Process.read(child.pid)
            source = Source(worker, worker, scope, merged, (base,), branch.upper, "/")
            plan = Plan.parse(dict(SAMPLES[1]["request"]["plan"], scope=whole_root.SCOPE))
            backend = LinuxCheckpoint(
                capture_dir,
                capability=lambda: True,
                capture_boundary=lambda _plan: nullcontext(source),
                materials=SimpleNamespace(retire_capture=lambda _p: None),
                material_mounts=SimpleNamespace(),
                candidate_scope=None,
                candidate_lookup=None,
                candidate_retire=None,
                capture_mode="btrfs_delta",
                capture_source=lambda _plan: source,
                btrfs_archive_mode="tar_zstd",
            )

            timings = {}

            def fake_criu(init, action, images, logs, *opts, **kwargs):
                timings["criu_done"] = time.perf_counter()
                (images / "core-1.img").write_bytes(b"criu-state")

            orig_sig = signal.pidfd_send_signal

            def track_sig(fd, sig):
                if sig == signal.SIGSTOP:
                    timings["sigstop"] = time.perf_counter()
                elif sig == signal.SIGCONT:
                    timings["sigcont"] = time.perf_counter()
                return orig_sig(fd, sig)

            with (
                patch.object(linux, "source_matches", return_value=True),
                patch.object(linux, "_pids", return_value={worker.pid}),
                patch.object(linux, "_view_matches", return_value=True),
                patch.object(linux, "_check_workload_files"),
                patch.object(linux, "_criu", side_effect=fake_criu),
                patch.object(whole_root, "validate_lower"),
                patch.object(whole_root, "validate_view"),
                patch.object(linux.signal, "pidfd_send_signal", side_effect=track_sig),
            ):
                t_start = time.perf_counter()
                backend.execute(plan)
                t_end = time.perf_counter()

            receipt = backend.observe(plan)
            self.assertEqual(receipt["capture_mode"], "btrfs_delta")
            snap_ro = Path(receipt["snap_ro"])
            self.assertTrue(btrfs_delta.is_subvolume(snap_ro))
            delta_path = capture_dir / plan.operation_id / receipt["delta_archive"]
            self.assertTrue(delta_path.is_file())
            snap_window_ms = (timings["sigcont"] - timings["criu_done"]) * 1000.0
            total_ms = (t_end - t_start) * 1000.0
            print(
                f"\n[LINUX_CKPT_BTRFS_DELTA] post_criu_snap_freeze_ms={snap_window_ms:.2f} "
                f"total_capture_ms={total_ms:.2f} archive_bytes={delta_path.stat().st_size}"
            )

            btrfs_delta.unmount_delta_overlay(merged)
            self.assertTrue(backend.retire_capture(plan))
            self.assertFalse(snap_ro.exists())
        finally:
            if child.stdout is not None:
                child.stdout.close()
            if child.poll() is None:
                child.terminate()
                child.wait(timeout=5)
