"""Unit tests for M2 prewarm pool, template snapshot config, polling defaults, and CLI flags."""

from __future__ import annotations

import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

_SDK_ROOT = Path(__file__).resolve().parents[1]
if str(_SDK_ROOT) not in sys.path:
    sys.path.insert(0, str(_SDK_ROOT))

from verinest.cli import _collect_init_kwargs, build_parser
from verinest.client import VeriNestClient
from verinest.ops import (
    HOST_NATIVE_KEYS,
    MAX_PREWARM_POOL_SIZE,
    OpsError,
    build_center_config,
    build_host_config,
    init_deployment,
    up_deployment,
    validate_host_config,
)
from verinest.protocol import NodeReadyStatus, ReadyStatus, ResourceSnapshot, SandboxCounts


class PrewarmAndTemplateConfigTests(unittest.TestCase):
    def test_host_native_keys_include_prewarm_and_template_snapshot(self):
        self.assertIn("template_snapshot_dir", HOST_NATIVE_KEYS)
        self.assertIn("prewarm_pool_size", HOST_NATIVE_KEYS)
        self.assertEqual(MAX_PREWARM_POOL_SIZE, 32)

    def test_enable_memory_diff_and_prewarm_defaults_with_template_snapshot_dir(self):
        with tempfile.TemporaryDirectory(dir="/tmp", prefix="vn-m2-") as tmp:
            root = Path(tmp)
            cfg_plain = build_host_config(
                state_dir=root / "plain",
                capture_layout_parent=root / "cap1",
                deployment_id="dep-1",
                center_id="ctr-1",
            )
            self.assertNotIn("template_snapshot_dir", cfg_plain["native"])
            self.assertNotIn("enable_memory_diff", cfg_plain["native"])
            self.assertNotIn("prewarm_pool_size", cfg_plain["native"])

            snap_dir = root / "snap"
            cfg_snap = build_host_config(
                state_dir=root / "snap-state",
                capture_layout_parent=root / "cap2",
                deployment_id="dep-1",
                center_id="ctr-1",
                template_snapshot_dir=snap_dir,
            )
            self.assertEqual(cfg_snap["native"]["template_snapshot_dir"], str(snap_dir))
            self.assertTrue(cfg_snap["native"]["enable_memory_diff"])
            self.assertEqual(cfg_snap["native"]["prewarm_pool_size"], 2)

            cfg_max = build_host_config(
                state_dir=root / "snap-max",
                capture_layout_parent=root / "cap-max",
                deployment_id="dep-1",
                center_id="ctr-1",
                prewarm_pool_size=MAX_PREWARM_POOL_SIZE,
            )
            self.assertEqual(cfg_max["native"]["prewarm_pool_size"], MAX_PREWARM_POOL_SIZE)

            cfg_override = build_host_config(
                state_dir=root / "snap-override",
                capture_layout_parent=root / "cap3",
                deployment_id="dep-1",
                center_id="ctr-1",
                template_snapshot_dir=snap_dir,
                prewarm_pool_size=0,
                enable_memory_diff=False,
            )
            self.assertFalse(cfg_override["native"]["enable_memory_diff"])
            self.assertEqual(cfg_override["native"]["prewarm_pool_size"], 0)

            for invalid in (-1, MAX_PREWARM_POOL_SIZE + 1, True):
                with self.assertRaises(ValueError):
                    build_host_config(
                        state_dir=root / "bad",
                        capture_layout_parent=root / "cap-bad",
                        deployment_id="dep-1",
                        center_id="ctr-1",
                        prewarm_pool_size=invalid,
                    )

            bad = json.loads(json.dumps(cfg_snap))
            bad["native"]["template_snapshot_dir"] = "relative/snap"
            with self.assertRaises(OpsError):
                validate_host_config(bad)

            for bad_size in (-1, MAX_PREWARM_POOL_SIZE + 1, True):
                bad_pool = json.loads(json.dumps(cfg_snap))
                bad_pool["native"]["prewarm_pool_size"] = bad_size
                with self.assertRaises(OpsError):
                    validate_host_config(bad_pool)

    def test_polling_intervals_lowered_to_20ms(self):
        with tempfile.TemporaryDirectory(dir="/tmp", prefix="vn-poll-") as tmp:
            root = Path(tmp)
            host_cfg = build_host_config(
                state_dir=root,
                capture_layout_parent=root / "cap",
                deployment_id="dep-1",
                center_id="ctr-1",
            )
            center_cfg = build_center_config(
                state_dir=root,
                host_config=host_cfg,
                api_key="a" * 32,
                redis_password="b" * 32,
            )
            self.assertEqual(center_cfg["poll_interval_ms"], 20)

        client = VeriNestClient("http://127.0.0.1:3000", "k" * 32)
        self.assertEqual(client.poll_interval, 0.02)

    def test_cli_prewarm_flags_parse_cleanly(self):
        parser = build_parser()
        args_init = parser.parse_args(
            [
                "init",
                "--template-snapshot-dir",
                "/var/lib/verinest/snap",
                "--prewarm-pool-size",
                "4",
                "--prewarm-template",
            ]
        )
        self.assertEqual(args_init.template_snapshot_dir, Path("/var/lib/verinest/snap"))
        self.assertEqual(args_init.prewarm_pool_size, 4)
        self.assertTrue(args_init.prewarm_template)
        kwargs = _collect_init_kwargs(args_init)
        self.assertEqual(kwargs["template_snapshot_dir"], Path("/var/lib/verinest/snap"))
        self.assertEqual(kwargs["prewarm_pool_size"], 4)
        self.assertTrue(kwargs["prewarm_template"])

        args_up = parser.parse_args(
            [
                "up",
                "--auto-init",
                "--template-snapshot-dir",
                "/var/lib/verinest/snap",
                "--prewarm-pool-size",
                "3",
                "--prewarm-template",
            ]
        )
        self.assertTrue(args_up.prewarm_template)
        self.assertEqual(args_up.prewarm_pool_size, 3)

        args_up_default = parser.parse_args(["up"])
        self.assertIsNone(args_up_default.prewarm_template)
        self.assertNotIn("prewarm_template", _collect_init_kwargs(args_up_default))

    def test_init_persists_prewarm_template_and_defaults_from_snapshot_dir(self):
        with tempfile.TemporaryDirectory(dir="/tmp", prefix="vn-init-pw-") as tmp:
            tmp_path = Path(tmp)
            tpl_dir = tmp_path / "tpl"
            tpl_dir.mkdir()
            (tpl_dir / "kernel").write_bytes(b"k" * 4096)
            (tpl_dir / "rootfs.ext4").write_bytes(b"r" * 8192)

            with mock.patch.dict(os.environ, {"VERINEST_ALIAS_ROOT": str(tmp_path / "a")}):
                meta_plain = init_deployment(
                    tmp_path / "st-plain",
                    template_dir=tpl_dir,
                    firecracker=Path("/usr/bin/firecracker"),
                    prefer_bind_mount=False,
                )
                self.assertFalse(meta_plain["prewarm_template"])

                snap_dir = tmp_path / "custom-snap"
                meta_snap = init_deployment(
                    tmp_path / "st-snap",
                    template_dir=tpl_dir,
                    firecracker=Path("/usr/bin/firecracker"),
                    prefer_bind_mount=False,
                    template_snapshot_dir=snap_dir,
                )
                self.assertTrue(meta_snap["prewarm_template"])

    def test_up_deployment_validates_manifest_and_uses_75s_timeout(self):
        with tempfile.TemporaryDirectory(dir="/tmp", prefix="vn-up-pw-") as tmp:
            tmp_path = Path(tmp)
            tpl_dir = tmp_path / "tpl"
            tpl_dir.mkdir()
            (tpl_dir / "kernel").write_bytes(b"k" * 4096)
            (tpl_dir / "rootfs.ext4").write_bytes(b"r" * 8192)
            state_dir = tmp_path / "st"

            with mock.patch.dict(os.environ, {"VERINEST_ALIAS_ROOT": str(tmp_path / "a")}):
                meta = init_deployment(
                    state_dir,
                    template_dir=tpl_dir,
                    firecracker=Path("/usr/bin/firecracker"),
                    prefer_bind_mount=False,
                    prewarm_template=True,
                )

            host_cfg = json.loads(Path(meta["host_config"]).read_text(encoding="utf-8"))
            snap_dir = Path(host_cfg["native"]["template_snapshot_dir"])
            self.assertEqual(snap_dir, state_dir.resolve() / "host" / "template-snapshot")
            self.assertTrue(meta["prewarm_template"])
            self.assertTrue(host_cfg["native"]["enable_memory_diff"])
            self.assertEqual(host_cfg["native"]["prewarm_pool_size"], 2)

            meta["initialized_services"] = True
            Path(meta["host_config"]).write_text(json.dumps(host_cfg), encoding="utf-8")
            Path(state_dir / "run" / "deployment.json").write_text(
                json.dumps(meta), encoding="utf-8"
            )

            res_snap = ResourceSnapshot(instances=1, cpu=1, memory_bytes=1024, disk_bytes=2048)
            ready = ReadyStatus(
                ready=True,
                observed_at_ms=1000,
                nodes=[
                    NodeReadyStatus(
                        node_id="host-1",
                        node_generation=1,
                        role="runtime",
                        mode="accepting",
                        healthy=True,
                        healthy_until_ms=5000,
                        retention_slots=1,
                        free=res_snap,
                        free_execution_slots=1,
                        limit=res_snap,
                        templates=["base-r1"],
                    )
                ],
                sandboxes=SandboxCounts(0, 0, 0, 0, 0, 0, 0),
            )

            class _FakeProc:
                def __init__(self, pid: int):
                    self.pid = pid

                def poll(self):
                    return None

            run_calls: list[tuple[list[str], float | None]] = []

            def _fake_run(cmd, **kw):
                run_calls.append((list(cmd), kw.get("timeout")))
                return mock.MagicMock(stdout="{}", stderr="", returncode=0)

            pids_iter = iter(range(20001, 20050))

            def _run_up(*, prewarm_arg=None):
                run_calls.clear()
                state_json = state_dir / "run" / "state.json"
                if state_json.exists():
                    state_json.unlink()
                with (
                    mock.patch("verinest.ops.subprocess.run", side_effect=_fake_run),
                    mock.patch(
                        "verinest.ops.subprocess.Popen",
                        side_effect=lambda *a, **kw: _FakeProc(next(pids_iter)),
                    ),
                    mock.patch("verinest.ops._wait_redis_pong"),
                    mock.patch("verinest.ops._pid_alive", return_value=False),
                    mock.patch("verinest.ops._stop_pid"),
                    mock.patch("verinest.ops.VeriNestClient.readyz", return_value=ready),
                ):
                    up_deployment(
                        state_dir,
                        wait_ready_timeout=5.0,
                        redis_bin="/bin/true",
                        host_bin="/bin/true",
                        center_bin="/bin/true",
                        prewarm_template=prewarm_arg,
                    )

            # 1. Absent manifest -> defaults from deployment.json (True) and runs with timeout=75.0.
            _run_up(prewarm_arg=None)
            self.assertEqual(len(run_calls), 1)
            self.assertEqual(run_calls[0][0][1], "prewarm-template")
            self.assertEqual(run_calls[0][1], 75.0)

            # 2. Incomplete manifest (missing bundle files / bad fields) must NOT skip prewarm-template.
            valid_manifest = {
                "version": 1,
                "vcpu_count": host_cfg["native"]["vcpu_count"],
                "memory_mib": host_cfg["native"]["memory_mib"],
                "kernel_sha256": "a" * 64,
                "rootfs_sha256": "b" * 64,
                "state_bytes": 128,
                "memory_bytes": 1024,
                "disk_bytes": 2048,
                "tenant_free_sealed": True,
            }
            (snap_dir / "template-manifest.json").write_text(
                json.dumps(valid_manifest), encoding="utf-8"
            )
            # Bundle files still missing -> must run prewarm-template.
            _run_up(prewarm_arg=None)
            self.assertEqual(len(run_calls), 1)

            # Empty bundle file -> must run prewarm-template.
            for fname in ("base-state.bin", "base-mem.bin", "base-rootfs.ext4"):
                (snap_dir / fname).write_bytes(b"data")
            (snap_dir / "base-mem.bin").write_bytes(b"")
            _run_up(prewarm_arg=None)
            self.assertEqual(len(run_calls), 1)

            # Mismatched vcpu_count or tenant_free_sealed=False -> must run prewarm-template.
            (snap_dir / "base-mem.bin").write_bytes(b"data")
            bad_manifest = dict(valid_manifest, tenant_free_sealed=False)
            (snap_dir / "template-manifest.json").write_text(
                json.dumps(bad_manifest), encoding="utf-8"
            )
            _run_up(prewarm_arg=None)
            self.assertEqual(len(run_calls), 1)

            mismatch_cpu = dict(valid_manifest, vcpu_count=host_cfg["native"]["vcpu_count"] + 1)
            (snap_dir / "template-manifest.json").write_text(
                json.dumps(mismatch_cpu), encoding="utf-8"
            )
            _run_up(prewarm_arg=None)
            self.assertEqual(len(run_calls), 1)

            # 3. Complete valid manifest + non-empty bundle files -> skips prewarm-template.
            (snap_dir / "template-manifest.json").write_text(
                json.dumps(valid_manifest), encoding="utf-8"
            )
            _run_up(prewarm_arg=None)
            self.assertEqual(run_calls, [])


if __name__ == "__main__":
    unittest.main()
