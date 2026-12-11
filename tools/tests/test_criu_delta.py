import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import signal
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest

from tools.hot_fanout import criu_delta


def _make_custom_tar_zst(entries: list[tuple[tarfile.TarInfo, bytes | None]], output_path: Path) -> None:
    proc = subprocess.Popen(
        ["zstd", "-T1", "-1", "-q", "-f", "-o", str(output_path), "-"],
        stdin=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    assert proc.stdin is not None
    with tarfile.open(fileobj=proc.stdin, mode="w|", format=tarfile.PAX_FORMAT) as tar:
        for info, payload in entries:
            if payload is None:
                tar.addfile(info)
            else:
                tar.addfile(info, io.BytesIO(payload))
    proc.stdin.close()
    stderr = proc.stderr.read() if proc.stderr is not None else b""
    if proc.stderr is not None:
        proc.stderr.close()
    rc = proc.wait(timeout=30)
    if rc != 0:
        raise RuntimeError(f"zstd failed: {stderr.decode('utf-8', errors='replace')}")


def _manifest_tarinfo(manifest_bytes: bytes) -> tarfile.TarInfo:
    info = tarfile.TarInfo(name=criu_delta.MANIFEST_NAME)
    info.type = tarfile.REGTYPE
    info.size = len(manifest_bytes)
    info.mode = 0o600
    return info


def _write_fake_criu(path: Path) -> Path:
    script = """#!/usr/bin/env python3
import json
import os
import signal
import sys
import time
from pathlib import Path

args = sys.argv[1:]
mode = os.environ.get("FAKE_CRIU_MODE", "ok")
record_file = os.environ.get("FAKE_CRIU_RECORD")
if record_file:
    with open(record_file, "a", encoding="utf-8") as fh:
        fh.write(json.dumps(args) + "\\n")

if mode == "fail":
    sys.stderr.write("simulated criu failure\\n")
    sys.exit(42)

if mode == "hang":
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    time.sleep(60)
    sys.exit(0)

if args and args[0] == "lazy-pages":
    status_fd = None
    if "--status-fd" in args:
        idx = args.index("--status-fd")
        status_fd = int(args[idx + 1])
    if mode == "daemon_early_exit":
        sys.stderr.write("lazy-pages fatal init error\\n")
        sys.exit(17)
    if mode == "daemon_hang_startup":
        time.sleep(60)
        sys.exit(0)
    if status_fd is not None:
        os.write(status_fd, b"\\x00")
        os.close(status_fd)
    while True:
        time.sleep(0.2)

if args and args[0] == "restore" and mode == "restore_fail":
    sys.stderr.write("restore failed\\n")
    sys.exit(19)

sys.exit(0)
"""
    path.write_text(script, encoding="utf-8")
    path.chmod(0o755)
    return path


class CriuDeltaArchiveTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)

    def test_pack_and_unpack_roundtrip_preserves_modes_and_hashes(self) -> None:
        src = self.root / "images"
        (src / "meta").mkdir(parents=True)
        (src / "restricted").mkdir(mode=0o750)
        files = {
            "inventory.img": (b"CRIU-INVENTORY\x00\x01", 0o600),
            "core-1.img": (os.urandom(4096), 0o640),
            "meta/stats-dump": (b"dump_time_us=1234\n", 0o444),
            "restricted/empty.img": (b"", 0o400),
        }
        for rel, (content, mode) in files.items():
            p = src / rel
            p.write_bytes(content)
            p.chmod(mode)
        (src / "restricted").chmod(0o500)

        arc = self.root / "process.tar.zst"
        packed = criu_delta.pack_criu_images(src, arc)
        self.assertTrue(arc.is_file())
        self.assertEqual(packed.file_count, len(files))
        self.assertEqual(packed.dir_count, 2)
        self.assertEqual(packed.uncompressed_bytes, sum(len(v[0]) for v in files.values()))
        self.assertGreater(packed.compressed_bytes, 0)

        # Ensure restricted dir is still readable for cleanup
        self.addCleanup(lambda: (src / "restricted").chmod(0o700))

        dest = self.root / "restored"
        unpacked = criu_delta.unpack_criu_images(
            arc,
            dest,
            expected_manifest_sha256=packed.manifest_sha256,
            expected_archive_sha256=packed.archive_sha256,
        )
        self.assertEqual(unpacked.manifest_sha256, packed.manifest_sha256)
        self.assertEqual(unpacked.file_count, len(files))
        self.assertEqual(unpacked.dir_count, 2)
        self.addCleanup(lambda: (dest / "restricted").chmod(0o700))

        for rel, (content, mode) in files.items():
            out_p = dest / rel
            self.assertEqual(out_p.read_bytes(), content)
            self.assertEqual(stat.S_IMODE(out_p.stat().st_mode), mode)
        self.assertEqual(stat.S_IMODE((dest / "restricted").stat().st_mode), 0o500)

    def test_compression_ratio_on_realistic_sparse_and_binary_memory_dump(self) -> None:
        src = self.root / "worker-images"
        src.mkdir()
        # Simulate a 16 MiB Python worker memory dump: mostly zeroed/sparse heap
        # plus structured page frames and metadata headers (~2 MiB active data).
        buf = bytearray(16 * 1024 * 1024)
        for offset in range(0, 2 * 1024 * 1024, 4096):
            buf[offset : offset + 128] = (f"PY-FRAME-{offset:08x}-".encode() * 8)[:128]
        (src / "pages-1.img").write_bytes(bytes(buf))
        (src / "pagemap-1.img").write_bytes(b"\x01\x00\x00\x00\x00\x10\x00\x00" * 1024)
        (src / "core-1.img").write_bytes(b"CORE" * 1024)

        arc = self.root / "worker-process.tar.zst"
        packed = criu_delta.pack_criu_images(src, arc)
        self.assertGreater(packed.compression_ratio, 10.0)
        self.assertLess(packed.compressed_bytes, 2 * 1024 * 1024)

        dest = self.root / "worker-restored"
        unpacked = criu_delta.unpack_criu_images(
            arc, dest, expected_manifest_sha256=packed.manifest_sha256
        )
        self.assertEqual(unpacked.uncompressed_bytes, packed.uncompressed_bytes)
        self.assertEqual((dest / "pages-1.img").read_bytes(), bytes(buf))

    def test_pack_rejects_symlinks_in_images_dir(self) -> None:
        src = self.root / "bad-images"
        src.mkdir()
        (src / "core-1.img").write_bytes(b"ok")
        (src / "leak").symlink_to("/etc/passwd")
        with self.assertRaises(criu_delta.CriuArchiveError):
            criu_delta.pack_criu_images(src, self.root / "out.tar.zst")

    def test_unpack_rejects_tampered_archive_and_manifest_sha256(self) -> None:
        src = self.root / "images"
        src.mkdir()
        (src / "pages-1.img").write_bytes(b"ABCD" * 1024)
        arc = self.root / "ok.tar.zst"
        packed = criu_delta.pack_criu_images(src, arc)

        with self.assertRaises(criu_delta.CriuArchiveError):
            criu_delta.unpack_criu_images(
                arc,
                self.root / "bad-manifest",
                expected_manifest_sha256="0" * 64,
            )
        self.assertFalse((self.root / "bad-manifest").exists())

        with self.assertRaises(criu_delta.CriuArchiveError):
            criu_delta.unpack_criu_images(
                arc,
                self.root / "bad-arc",
                expected_archive_sha256="f" * 64,
            )

        raw = bytearray(arc.read_bytes())
        raw[-10] ^= 0xFF
        corrupt = self.root / "corrupt.tar.zst"
        corrupt.write_bytes(bytes(raw))
        with self.assertRaises(criu_delta.CriuArchiveError):
            criu_delta.unpack_criu_images(corrupt, self.root / "corrupt-out")
        self.assertFalse((self.root / "corrupt-out").exists())

    def test_unpack_rejects_payload_tamper_symlink_and_path_traversal(self) -> None:
        good_payload = b"hello criu"
        good_sha = hashlib.sha256(good_payload).hexdigest()
        manifest = criu_delta.CriuArchiveManifest(
            format=criu_delta.ARCHIVE_FORMAT,
            dirs=(),
            files=({"path": "core-1.img", "size": len(good_payload), "mode": 0o600, "sha256": good_sha},),
            total_uncompressed_bytes=len(good_payload),
        ).canonical_bytes()

        # 1. Payload SHA-256 mismatch
        tampered_arc = self.root / "tampered-payload.tar.zst"
        finfo = tarfile.TarInfo(name="core-1.img")
        finfo.size = len(good_payload)
        finfo.mode = 0o600
        _make_custom_tar_zst(
            [(_manifest_tarinfo(manifest), manifest), (finfo, b"tampercriu")],
            tampered_arc,
        )
        with self.assertRaises(criu_delta.CriuArchiveError):
            criu_delta.unpack_criu_images(tampered_arc, self.root / "out1")
        self.assertFalse((self.root / "out1").exists())

        # 2. Symlink member in tar
        sym_arc = self.root / "symlink.tar.zst"
        sym = tarfile.TarInfo(name="evil-link")
        sym.type = tarfile.SYMTYPE
        sym.linkname = "/etc/passwd"
        _make_custom_tar_zst(
            [(_manifest_tarinfo(manifest), manifest), (sym, None)],
            sym_arc,
        )
        with self.assertRaises(criu_delta.CriuArchiveError):
            criu_delta.unpack_criu_images(sym_arc, self.root / "out2")

        # 3. Path traversal member in tar
        trav_manifest = criu_delta.CriuArchiveManifest(
            format=criu_delta.ARCHIVE_FORMAT,
            dirs=(),
            files=({"path": "core-1.img", "size": len(good_payload), "mode": 0o600, "sha256": good_sha},),
            total_uncompressed_bytes=len(good_payload),
        ).canonical_bytes()
        trav_arc = self.root / "traversal.tar.zst"
        trav = tarfile.TarInfo(name="../escape.img")
        trav.size = 4
        trav.mode = 0o600
        _make_custom_tar_zst(
            [(_manifest_tarinfo(trav_manifest), trav_manifest), (trav, b"pwn!")],
            trav_arc,
        )
        with self.assertRaises(criu_delta.CriuArchiveError):
            criu_delta.unpack_criu_images(trav_arc, self.root / "out3")
        self.assertFalse((self.root / "escape.img").exists())

    def test_unpack_overwrite_flag_behavior(self) -> None:
        src = self.root / "images"
        src.mkdir()
        (src / "a.img").write_bytes(b"v1")
        arc = self.root / "v1.tar.zst"
        criu_delta.pack_criu_images(src, arc)

        target = self.root / "target"
        target.mkdir()
        (target / "stale.img").write_bytes(b"old")
        with self.assertRaises(criu_delta.CriuArchiveError):
            criu_delta.unpack_criu_images(arc, target, overwrite=False)
        self.assertTrue((target / "stale.img").exists())

        criu_delta.unpack_criu_images(arc, target, overwrite=True)
        self.assertFalse((target / "stale.img").exists())
        self.assertEqual((target / "a.img").read_bytes(), b"v1")


class CriuIncrementalAndLazyTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        self.fake_criu = _write_fake_criu(self.root / "fake-criu")
        self.record_file = self.root / "calls.jsonl"

    def test_pre_dump_and_incremental_dump_argv_and_multi_gen_chain(self) -> None:
        gen0 = self.root / "ckpt" / "gen0"
        gen1 = self.root / "ckpt" / "gen1"
        gen2 = self.root / "ckpt" / "gen2"
        work = self.root / "work"

        argv0 = criu_delta.build_pre_dump_argv(4321, gen0, work_dir=work, criu_bin="/usr/sbin/criu")
        self.assertEqual(
            argv0,
            [
                "/usr/sbin/criu",
                "pre-dump",
                "-t",
                "4321",
                "--images-dir",
                str(gen0),
                "--work-dir",
                str(work),
                "--track-mem",
                "--log-file",
                "pre-dump.log",
                "-v1",
            ],
        )

        argv1 = criu_delta.build_pre_dump_argv(
            4321,
            gen1,
            parent_images_dir=gen0,
            criu_bin="/usr/sbin/criu",
        )
        self.assertIn("--track-mem", argv1)
        idx1 = argv1.index("--prev-images-dir")
        self.assertEqual(argv1[idx1 + 1], "../gen0")

        argv2 = criu_delta.build_dump_incremental_argv(
            4321,
            gen2,
            parent_images_dir=gen1,
            criu_bin="/usr/sbin/criu",
        )
        self.assertEqual(
            argv2,
            [
                "/usr/sbin/criu",
                "dump",
                "-t",
                "4321",
                "--images-dir",
                str(gen2),
                "--track-mem",
                "--prev-images-dir",
                "../gen1",
                "--leave-stopped",
                "--log-file",
                "dump.log",
                "-v1",
            ],
        )

        with self.assertRaises(ValueError):
            criu_delta.build_pre_dump_argv(True, gen0)  # type: ignore[arg-type]
        with self.assertRaises(ValueError):
            criu_delta.build_dump_incremental_argv(100, gen0, parent_images_dir=gen0)

    def test_pre_dump_and_dump_incremental_execution_and_error_handling(self) -> None:
        gen0 = self.root / "gen0"
        gen1 = self.root / "gen1"
        env = {"PATH": os.environ["PATH"], "FAKE_CRIU_RECORD": str(self.record_file), "FAKE_CRIU_MODE": "ok"}

        r0 = criu_delta.pre_dump(1234, gen0, criu_bin=str(self.fake_criu), env=env)
        r1 = criu_delta.dump_incremental(
            1234, gen1, parent_images_dir=gen0, criu_bin=str(self.fake_criu), env=env
        )
        self.assertEqual(r0.returncode, 0)
        self.assertEqual(r1.returncode, 0)

        calls = [json.loads(line) for line in self.record_file.read_text().splitlines()]
        self.assertEqual(calls[0][0], "pre-dump")
        self.assertIn("--track-mem", calls[0])
        self.assertEqual(calls[1][0], "dump")
        self.assertIn("--prev-images-dir", calls[1])
        self.assertIn("--leave-stopped", calls[1])

        fail_env = dict(env, FAKE_CRIU_MODE="fail")
        with self.assertRaises(criu_delta.CriuCommandError) as ctx:
            criu_delta.dump_incremental(1234, gen1, criu_bin=str(self.fake_criu), env=fail_env)
        self.assertEqual(ctx.exception.returncode, 42)
        self.assertIn("simulated criu failure", ctx.exception.stderr_tail)

        hang_env = dict(env, FAKE_CRIU_MODE="hang")
        with self.assertRaises(criu_delta.CriuCommandError):
            criu_delta.pre_dump(1234, gen0, criu_bin=str(self.fake_criu), timeout=0.3, env=hang_env)

    def test_lazy_pages_argv_and_lifecycle_with_fail_closed_cleanup(self) -> None:
        img = self.root / "images"
        parent = self.root / "parent"
        img.mkdir()
        parent.mkdir()
        work = self.root / "work"

        daemon_argv = criu_delta.build_lazy_pages_argv(
            img,
            work_dir=work,
            parent_images_dir=parent,
            page_server=True,
            address="127.0.0.1",
            port=27001,
            status_fd=7,
            criu_bin="/usr/sbin/criu",
        )
        self.assertEqual(
            daemon_argv,
            [
                "/usr/sbin/criu",
                "lazy-pages",
                "--images-dir",
                str(img),
                "--work-dir",
                str(work),
                "--prev-images-dir",
                "../parent",
                "--page-server",
                "--address",
                "127.0.0.1",
                "--port",
                "27001",
                "--status-fd",
                "7",
                "--log-file",
                "lazy-pages.log",
                "-v1",
            ],
        )

        restore_argv = criu_delta.build_restore_lazy_argv(
            img, work_dir=work, parent_images_dir=parent, criu_bin="/usr/sbin/criu"
        )
        self.assertEqual(
            restore_argv,
            [
                "/usr/sbin/criu",
                "restore",
                "--images-dir",
                str(img),
                "--lazy-pages",
                "--restore-detached",
                "--work-dir",
                str(work),
                "--prev-images-dir",
                "../parent",
                "--log-file",
                "restore.log",
                "-v1",
            ],
        )

        env = {"PATH": os.environ["PATH"], "FAKE_CRIU_RECORD": str(self.record_file), "FAKE_CRIU_MODE": "ok"}
        with criu_delta.lazy_restore_session(
            img,
            work_dir=work,
            address="127.0.0.1",
            port=27001,
            criu_bin=str(self.fake_criu),
            startup_timeout=3.0,
            env=env,
        ) as daemon:
            self.assertTrue(daemon.is_running())
            res = criu_delta.restore_lazy(
                img,
                daemon=daemon,
                work_dir=work,
                criu_bin=str(self.fake_criu),
                env=env,
            )
            self.assertEqual(res.returncode, 0)
        self.assertFalse(daemon.is_running())

        # Startup failure: daemon exits early without writing to status_fd
        early_env = dict(env, FAKE_CRIU_MODE="daemon_early_exit")
        with self.assertRaises(criu_delta.CriuDaemonError):
            criu_delta.start_lazy_pages_daemon(
                img, criu_bin=str(self.fake_criu), startup_timeout=2.0, env=early_env
            )

        # Startup timeout: daemon hangs without signaling status_fd
        hang_env = dict(env, FAKE_CRIU_MODE="daemon_hang_startup")
        with self.assertRaises(criu_delta.CriuDaemonError):
            criu_delta.start_lazy_pages_daemon(
                img, criu_bin=str(self.fake_criu), startup_timeout=0.3, env=hang_env
            )

        # Restore failure: daemon must be torn down fail-closed
        daemon = criu_delta.start_lazy_pages_daemon(
            img, criu_bin=str(self.fake_criu), startup_timeout=3.0, env=env
        )
        self.assertTrue(daemon.is_running())
        restore_fail_env = dict(env, FAKE_CRIU_MODE="restore_fail")
        with self.assertRaises(criu_delta.CriuCommandError):
            criu_delta.restore_lazy(
                img, daemon=daemon, criu_bin=str(self.fake_criu), env=restore_fail_env
            )
        self.assertFalse(daemon.is_running())


if __name__ == "__main__":
    unittest.main()
