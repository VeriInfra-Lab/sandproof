"""Tests for sun_path 108-byte boundary, /run/cb/<4-char> alias, mTLS DER certs, configs, and doctor."""

from __future__ import annotations

import contextlib
import io
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest

_SDK_ROOT = Path(__file__).resolve().parents[1]
_REPO_ROOT = _SDK_ROOT.parent.parent
if str(_SDK_ROOT) not in sys.path:
    sys.path.insert(0, str(_SDK_ROOT))

from certibox.cli import main as cli_main  # noqa: E402
from certibox.ops import (  # noqa: E402
    MAX_ENCODED_SOCKET_PATH_BYTES,
    UNIX_SUN_PATH_MAX,
    OpsError,
    allocate_short_alias,
    cleanup_short_alias,
    down_deployment,
    format_doctor_report,
    generate_tls_material,
    init_deployment,
    inspect_tls_cert,
    renew_tls_material,
    run_doctor,
    validate_center_config,
    validate_host_config,
    validate_sun_path,
    verify_zero_residue,
)


class SunPathAndAliasTests(unittest.TestCase):
    def test_exact_108_byte_sun_path_boundary(self):
        # Suffix: "/firecracker/vm-0123456789abcdef-18446744073709551615/root/api.socket" = 69 bytes.
        # Max valid chroot_base is 107 - 69 = 38 bytes (107 bytes + 1 NUL = 108).
        max_base = "/" + "a" * 37  # 38 bytes
        at_107 = validate_sun_path(max_base)
        self.assertEqual(at_107.encoded_bytes, 107)
        self.assertEqual(at_107.max_encoded_bytes, MAX_ENCODED_SOCKET_PATH_BYTES)
        self.assertEqual(at_107.remaining_bytes, 0)
        self.assertTrue(at_107.valid)

        at_106 = validate_sun_path("/" + "a" * 36)
        self.assertEqual(at_106.encoded_bytes, 106)
        self.assertEqual(at_106.remaining_bytes, 1)
        self.assertTrue(at_106.valid)

        at_108 = validate_sun_path("/" + "a" * 38)
        self.assertEqual(at_108.encoded_bytes, UNIX_SUN_PATH_MAX)
        self.assertEqual(at_108.remaining_bytes, -1)
        self.assertFalse(at_108.valid)

        # Multibyte UTF-8 characters count by encoded byte length, not str len
        utf8_base = "/" + "雪" * 13  # 1 + 39 = 40 UTF-8 bytes -> 109 bytes total!
        utf8_budget = validate_sun_path(utf8_base)
        self.assertEqual(utf8_budget.encoded_bytes, 109)
        self.assertFalse(utf8_budget.valid)

    def test_short_run_cb_alias_layout_and_cleanup(self):
        # Verify planned /run/cb/<4-char> path fits comfortably under 108 bytes.
        planned = allocate_short_alias(
            "/very/long/operator/workspace/path/exceeding/sun/path/limit/host/capture",
            materialize=False,
        )
        self.assertTrue(str(planned.alias_path).startswith("/run/cb/"))
        self.assertEqual(len(planned.alias_path.name), 4)
        budget = validate_sun_path(planned.chroot_base)
        self.assertTrue(budget.valid)
        self.assertEqual(budget.encoded_bytes, 83)  # "/run/cb/xxxx/v" (14) + 69 = 83 < 108

        # Materialize symlink alias under a short temporary root and clean it up
        with tempfile.TemporaryDirectory(prefix="cb-") as tmp:
            tmp_path = Path(tmp)
            deep_target = tmp_path / "very" / "deep" / "workspace" / "directory" / "host" / "capture"
            alias_root = Path("/tmp") / f"cb{os.getpid() % 1000}"
            self.addCleanup(lambda: alias_root.rmdir() if alias_root.exists() and not any(alias_root.iterdir()) else None)
            alias = allocate_short_alias(
                deep_target,
                alias_root=alias_root,
                prefer_bind_mount=False,
                materialize=True,
            )
            self.assertTrue(alias.alias_path.is_symlink())
            self.assertEqual(Path(os.readlink(alias.alias_path)), deep_target.resolve())
            self.assertTrue(validate_sun_path(alias.chroot_base).valid)

            removed = cleanup_short_alias(alias)
            self.assertTrue(removed)
            self.assertFalse(alias.alias_path.exists())
            self.assertFalse(alias.alias_path.is_symlink())


class TlsAndConfigSchemaTests(unittest.TestCase):
    def test_mtls_der_ca_leaf_generation_and_smooth_renewal_with_real_openssl(self):
        with tempfile.TemporaryDirectory() as tmp:
            state_dir = Path(tmp) / "state"
            bundle = generate_tls_material(state_dir, days=365)

            # Verify all DER files exist with strict 0o600 permissions inside 0o700 dirs
            for directory in (bundle.ca_dir, bundle.center_tls_dir, bundle.host_tls_dir):
                self.assertEqual(stat.S_IMODE(directory.stat().st_mode), 0o700)
            for cert_file in (
                bundle.center_tls_dir / "ca.der",
                bundle.center_tls_dir / "center.der",
                bundle.center_tls_dir / "center-key.der",
                bundle.center_tls_dir / "host.der",
                bundle.host_tls_dir / "ca.der",
                bundle.host_tls_dir / "host.der",
                bundle.host_tls_dir / "host-key.der",
                bundle.host_tls_dir / "center.der",
            ):
                self.assertTrue(cert_file.is_file(), f"missing {cert_file}")
                self.assertEqual(stat.S_IMODE(cert_file.stat().st_mode), 0o600)

            # Distinct leaf pins & valid PKCS#8 DER private keys
            self.assertNotEqual(bundle.center_pin_sha256, bundle.host_pin_sha256)
            self.assertNotEqual(bundle.center_pin_sha256, bundle.ca_pin_sha256)

            center_info = inspect_tls_cert(bundle.center_tls_dir / "center.der")
            host_info = inspect_tls_cert(bundle.host_tls_dir / "host.der")
            self.assertIn("DNS:center.test", center_info["raw"])
            self.assertIn("DNS:host.test", host_info["raw"])
            self.assertIn("TLS Web Server Authentication", center_info["raw"])
            self.assertIn("TLS Web Client Authentication", center_info["raw"])
            self.assertGreater(center_info["days_remaining"], 360)
            self.assertGreater(host_info["days_remaining"], 360)

            # Validate PKCS#8 DER private key parsing with real openssl
            for key_der in (
                bundle.center_tls_dir / "center-key.der",
                bundle.host_tls_dir / "host-key.der",
            ):
                proc = subprocess.run(
                    ["openssl", "pkey", "-inform", "DER", "-in", str(key_der), "-noout"],
                    check=True,
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(proc.returncode, 0)

            # Write minimal configs so renewal updates dual-pin arrays
            (state_dir / "center" / "control" / "center.json").write_text(
                json.dumps({"nodes": [{"peer_certificates_der": [str(bundle.center_tls_dir / "host.der")]}]}),
                encoding="utf-8",
            )
            (state_dir / "host" / "control" / "host.json").write_text(
                json.dumps(
                    {
                        "internal": {"tls": {"center_leaves": [str(bundle.host_tls_dir / "center.der")]}},
                        "artifact_source": {"tls": {"artifact_leaves": [str(bundle.host_tls_dir / "center.der")]}},
                    }
                ),
                encoding="utf-8",
            )

            # Smooth renewal (dual-pin overlap)
            renewed = renew_tls_material(state_dir, days=365, keep_previous_pin=True)
            self.assertEqual(renewed.ca_pin_sha256, bundle.ca_pin_sha256)
            self.assertNotEqual(renewed.center_pin_sha256, bundle.center_pin_sha256)
            self.assertNotEqual(renewed.host_pin_sha256, bundle.host_pin_sha256)
            self.assertEqual(renewed.previous_center_pin_sha256, bundle.center_pin_sha256)
            self.assertEqual(renewed.previous_host_pin_sha256, bundle.host_pin_sha256)

            center_cfg = json.loads((state_dir / "center" / "control" / "center.json").read_text())
            host_cfg = json.loads((state_dir / "host" / "control" / "host.json").read_text())
            self.assertEqual(len(center_cfg["nodes"][0]["peer_certificates_der"]), 2)
            self.assertEqual(len(host_cfg["internal"]["tls"]["center_leaves"]), 2)
            self.assertEqual(len(host_cfg["artifact_source"]["tls"]["artifact_leaves"]), 2)

            # Finalize renewal (prune back to single pin)
            finalized = renew_tls_material(state_dir, days=365, keep_previous_pin=False)
            self.assertIsNone(finalized.previous_center_pin_sha256)
            self.assertIsNone(finalized.previous_host_pin_sha256)
            self.assertFalse((bundle.center_tls_dir / "host-prev.der").exists())
            self.assertFalse((bundle.host_tls_dir / "center-prev.der").exists())
            center_cfg2 = json.loads((state_dir / "center" / "control" / "center.json").read_text())
            self.assertEqual(len(center_cfg2["nodes"][0]["peer_certificates_der"]), 1)

    def test_repo_example_configs_and_generated_init_configs_pass_strict_schema(self):
        # 1. Validate canonical repo deploy examples directly
        repo_center = json.loads((_REPO_ROOT / "deploy" / "center.example.json").read_text(encoding="utf-8"))
        repo_host = json.loads((_REPO_ROOT / "deploy" / "host.example.json").read_text(encoding="utf-8"))
        validate_center_config(repo_center)
        validate_host_config(repo_host)

        # 2. Generated init_deployment configs pass strict deny_unknown_fields validators
        with tempfile.TemporaryDirectory(prefix="cb-init-") as tmp:
            state_dir = Path(tmp) / "workspace" / "deeply" / "nested" / "certibox-deployment"
            alias_root = Path("/tmp") / f"cb{os.getpid() % 1000}"
            meta = init_deployment(
                state_dir,
                alias_root=alias_root,
                prefer_bind_mount=False,
            )
            self.addCleanup(lambda: down_deployment(state_dir, cleanup_alias=True))
            self.addCleanup(lambda: alias_root.rmdir() if alias_root.exists() and not any(alias_root.iterdir()) else None)

            gen_center = json.loads(Path(meta["center_config"]).read_text(encoding="utf-8"))
            gen_host = json.loads(Path(meta["host_config"]).read_text(encoding="utf-8"))
            validate_center_config(gen_center)
            validate_host_config(gen_host)
            self.assertEqual(set(gen_center.keys()), set(repo_center.keys()))
            self.assertEqual(set(gen_host.keys()), set(repo_host.keys()))
            self.assertEqual(set(gen_host["native"].keys()), set(repo_host["native"].keys()))
            self.assertTrue(meta["sun_path"]["valid"])
            self.assertEqual(meta["short_alias"]["mode"], "symlink")

            # Unknown fields must be rejected
            bad_center = dict(gen_center, unexpected_field=True)
            with self.assertRaises(OpsError):
                validate_center_config(bad_center)
            bad_host = dict(gen_host, mode="legacy")
            with self.assertRaises(OpsError):
                validate_host_config(bad_host)

    def test_doctor_formatting_and_zero_residue_teardown(self):
        # Overlong chroot_base triggers sun_path_budget fail with clear remediation
        long_chroot = Path("/" + "segment/" * 8 + "v")
        report_bad = run_doctor(chroot_base=long_chroot)
        self.assertFalse(report_bad.ok)
        sun_check = next(c for c in report_bad.checks if c.name == "sun_path_budget")
        self.assertEqual(sun_check.status, "fail")
        self.assertIn("/run/cb/<4-char>", sun_check.remediation or "")

        text = format_doctor_report(report_bad)
        self.assertIn("[FAIL] sun_path_budget:", text)
        self.assertIn("Summary: ISSUES DETECTED", text)

        # Short chroot_base passes sun_path_budget
        report_ok = run_doctor(chroot_base=Path("/run/cb/a1b2/v"))
        sun_ok = next(c for c in report_ok.checks if c.name == "sun_path_budget")
        self.assertEqual(sun_ok.status, "ok")

        # Verify down_deployment stops a real tracked child process & cleans alias with zero residue
        with tempfile.TemporaryDirectory() as tmp:
            state_dir = Path(tmp) / "state"
            (state_dir / "run").mkdir(parents=True, mode=0o700)
            target = state_dir / "host" / "capture"
            alias_root = Path("/tmp") / f"cb{os.getpid() % 1000}"
            alias = allocate_short_alias(target, alias_root=alias_root, prefer_bind_mount=False)
            self.addCleanup(lambda: alias_root.rmdir() if alias_root.exists() and not any(alias_root.iterdir()) else None)
            child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
            self.addCleanup(lambda: child.kill() if child.poll() is None else None)
            (state_dir / "run" / "state.json").write_text(
                json.dumps(
                    {
                        "schema_version": 1,
                        "deployment_id": "cb-test",
                        "api_url": "http://127.0.0.1:3000",
                        "pids": {"center": child.pid},
                        "short_alias": alias.to_dict(),
                    }
                ),
                encoding="utf-8",
            )
            before = verify_zero_residue(state_dir)
            self.assertFalse(before["clean"])
            self.assertIn("center", before["surviving_pids"])

            teardown = down_deployment(state_dir)
            self.assertTrue(teardown["stopped"]["center"])
            self.assertTrue(teardown["alias_removed"])
            self.assertTrue(teardown["residue"]["clean"])
            child.wait(timeout=5)
            self.assertIsNotNone(child.returncode)

        # CLI doctor --json smoke test
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            code = cli_main(["doctor", "--chroot-base", "/run/cb/a1b2/v", "--json"])
        self.assertIn(code, (0, 1))
        parsed = json.loads(buf.getvalue())
        self.assertIn("checks", parsed)


if __name__ == "__main__":
    unittest.main()
