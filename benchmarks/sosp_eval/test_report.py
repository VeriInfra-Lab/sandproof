import csv
import io
import json
from pathlib import Path
import tempfile
import unittest

from benchmarks.sosp_eval import (
    DryRunMockAdapter,
    WorkloadSpec,
    load_benchmark_rows,
    parse_result_payload,
    render_csv,
    render_latex,
    render_markdown,
    run_benchmark,
)
from benchmarks.sosp_eval.report import main as report_main
from benchmarks.sosp_eval.run_msra_baselines import (
    _parse_docker_size_bytes,
    build_published_reference_payloads,
)


class SospEvalReportTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)

    def test_ingests_hot_fanout_product_and_comparison_schemas(self) -> None:
        # Real schema from tests/system/hot_fanout_product.py
        product_json = {
            "candidate": "a" * 40,
            "fixture_sha256": "b" * 64,
            "binaries": {"center": "c" * 64, "host": "d" * 64},
            "sdk_commit": "e" * 40,
            "requested_branches": 4,
            "phase_seconds": {"provision": 1.2, "service_readiness": 2.4},
            "batch_post_seconds": 0.018,
            "batch_public_ready_seconds": 0.145,
            "all_sdk_ready_seconds": 0.312,
            "branches": [
                {"branch": "b0", "seconds": 0.080},
                {"branch": "b1", "seconds": 0.092},
                {"branch": "b2", "seconds": 0.101},
                {"branch": "b3", "seconds": 0.115},
            ],
            "passed": True,
        }
        rows_prod = parse_result_payload(product_json)
        self.assertEqual(len(rows_prod), 1)
        r = rows_prod[0]
        self.assertEqual(r.system, "Sandproof (Mode 2 Hot-Branch)")
        self.assertEqual(r.n_instances, 4)
        self.assertAlmostEqual(r.create_p50_ms or 0.0, 92.0, places=2)
        self.assertAlmostEqual(r.create_p95_ms or 0.0, 115.0, places=2)
        self.assertTrue(r.passed)

        # Real schema from tests/system/hot_fanout_comparison.py
        comparison_json = {
            "mode": "hot",
            "candidate": "a" * 40,
            "requested_branches": 4,
            "payload_mib_per_branch": 16,
            "phase_seconds": {"workload": 3.5},
            "preparation_seconds": 1.8,
            "cold_to_all_sdk_seconds": 2.25,
            "prepared_to_all_sdk_seconds": 0.45,
            "batch_public_ready_seconds": 0.19,
            "all_sdk_ready_seconds": 0.42,
            "sdk_ready_resources": {
                "vms": 1,
                "vmm_rss_bytes": 320 * 1024 * 1024,
                "vmm_pss_bytes": 280 * 1024 * 1024,
                "vm_cgroup_bytes": 300 * 1024 * 1024,
                "rootfs_exclusive_extent_bytes": 64 * 1024 * 1024,
                "observed_data_volume_growth_bytes": 68 * 1024 * 1024,
            },
            "guest_workload_rss_bytes_per_branch": [70 * 1024 * 1024] * 4,
            "passed": True,
        }
        rows_cmp = parse_result_payload(comparison_json)
        self.assertEqual(len(rows_cmp), 1)
        rc = rows_cmp[0]
        self.assertEqual(rc.workload, "comparison-hot-N4")
        self.assertAlmostEqual(rc.per_instance_rss_mib or 0.0, 70.0, places=2)
        self.assertAlmostEqual(rc.disk_delta_mib or 0.0, 68.0, places=2)

    def test_ingests_mode1_diff_workload_btrfs_and_branchd_schemas(self) -> None:
        # Mode 1 lifecycle_unload_scenario.py style
        lifecycle_json = {
            "known_session": "sbx-1",
            "complete": True,
            "operation_timing_summary": {
                "create": {"samples": 5, "p50_seconds": 0.310, "p95_seconds": 0.420},
                "unload": {"samples": 5, "p50_seconds": 0.180, "p95_seconds": 0.250},
                "resume": {"samples": 5, "p50_seconds": 0.140, "p95_seconds": 0.210},
                "destroy": {"samples": 5, "p50_seconds": 0.050, "p95_seconds": 0.080},
            },
        }
        # Mode 1 diff_workload_stage.py / run-member.py style
        diff_stage_json = {
            "member": "diff_workload_stage",
            "stage": "warm-save-restore",
            "n_instances": 1,
            "create_p50_ms": 215.4,
            "create_p95_ms": 268.0,
            "save_p50_ms": 94.2,
            "save_p95_ms": 131.5,
            "resume_p50_ms": 72.1,
            "resume_p95_ms": 99.8,
            "per_instance_rss_bytes": 112 * 1024 * 1024,
            "disk_delta_bytes": 12 * 1024 * 1024,
            "crash_recovery_loss_bytes": 0,
            "status": "passed",
        }
        # Btrfs delta save schema
        btrfs_json = {
            "suite": "test_btrfs_delta",
            "backend": "btrfs-send-p",
            "snapshot_ms": 3.4,
            "send_ms": 18.6,
            "save_p95_ms": 29.0,
            "delta_bytes": 6 * 1024 * 1024,
            "full_bytes": 512 * 1024 * 1024,
            "crash_recovery_loss_bytes": 0,
            "passed": True,
        }
        # sandproof-branchd density N=4/16/64
        branchd_rows = [
            {
                "system": "sandproof-branchd",
                "n_branches": n,
                "fork_p50_ms": 1.2 + 0.1 * n,
                "fork_p95_ms": 2.4 + 0.2 * n,
                "branchd_rss_bytes": (18 + 3 * n) * 1024 * 1024,
                "disk_delta_bytes": n * 1024 * 1024,
                "passed": True,
            }
            for n in (4, 16, 64)
        ]

        rows = []
        for payload in (lifecycle_json, diff_stage_json, btrfs_json, *branchd_rows):
            rows.extend(parse_result_payload(payload))
        self.assertEqual(len(rows), 6)
        self.assertAlmostEqual(rows[0].create_p50_ms or 0.0, 310.0, places=2)
        self.assertAlmostEqual(rows[1].pause_save_p50_ms or 0.0, 94.2, places=2)
        self.assertEqual(rows[1].crash_recovery_loss_bytes, 0)
        self.assertAlmostEqual(rows[2].pause_save_p50_ms or 0.0, 22.0, places=2)
        self.assertIn("delta_ratio=", rows[2].notes)
        self.assertEqual([r.n_instances for r in rows[3:]], [4, 16, 64])

    def test_markdown_csv_latex_generation_and_competitor_runner(self) -> None:
        e2b_res = run_benchmark(
            DryRunMockAdapter("E2B", create_ms=2.0, rss_per_instance_bytes=128 * 1024 * 1024),
            WorkloadSpec(name="stateful-worker", n_instances=4, iterations=3),
        )
        open_res = run_benchmark(
            DryRunMockAdapter("OpenSandbox", create_ms=3.0, rss_per_instance_bytes=160 * 1024 * 1024),
            WorkloadSpec(name="stateful-worker", n_instances=4, iterations=3),
        )
        cube_res = run_benchmark(
            DryRunMockAdapter("CubeSandbox_v1", create_ms=1.5, crash_loss_bytes=0),
            WorkloadSpec(name="stateful-worker", n_instances=4, iterations=3),
        )
        self.assertTrue(e2b_res["passed"])
        self.assertEqual(e2b_res["crash_recovery_loss_bytes"], 0)

        # Crash loss > 0 must mark passed=False
        lossy = run_benchmark(
            DryRunMockAdapter("LossySandbox", crash_loss_bytes=512),
            WorkloadSpec(name="stateful-worker", n_instances=1, iterations=2),
        )
        self.assertFalse(lossy["passed"])
        self.assertEqual(lossy["crash_recovery_loss_bytes"], 1024)

        f1 = self.root / "e2b.json"
        f2 = self.root / "opensandbox.json"
        f3 = self.root / "cubesandbox.json"
        f1.write_text(json.dumps(e2b_res), encoding="utf-8")
        f2.write_text(json.dumps(open_res), encoding="utf-8")
        f3.write_text(json.dumps(cube_res), encoding="utf-8")

        rows = load_benchmark_rows([f1, f2, f3])
        self.assertEqual(len(rows), 3)

        md = render_markdown(rows)
        self.assertIn("| System | Workload | N |", md)
        self.assertIn("| E2B | stateful-worker | 4 |", md)
        self.assertIn("0 B (OK)", md)

        csv_text = render_csv(rows)
        parsed_csv = list(csv.DictReader(io.StringIO(csv_text)))
        self.assertEqual(len(parsed_csv), 3)
        self.assertEqual(parsed_csv[0]["system"], "E2B")

        tex = render_latex(rows)
        self.assertIn(r"\begin{table*}[t]", tex)
        self.assertIn(r"\toprule", tex)
        self.assertIn(r"\bottomrule", tex)
        self.assertIn(r"CubeSandbox\_v1", tex)

        out_dir = self.root / "rendered"
        rc = report_main(["--inputs", str(self.root / "*.json"), "--format", "all", "--output-dir", str(out_dir)])
        self.assertEqual(rc, 0)
        self.assertTrue((out_dir / "sosp_eval.md").is_file())
        self.assertTrue((out_dir / "sosp_eval.csv").is_file())
        self.assertTrue((out_dir / "sosp_eval.tex").is_file())


    def test_distinguishes_same_machine_vs_published_reference_and_diff_cycles(self) -> None:
        diff_cycles_json = {
            "mode": "diff",
            "candidate": "258e0203f05dc28da517df8ca192c8a9f3cf92a0",
            "passed": True,
            "cycles": [
                {
                    "cycle": 0,
                    "capture_kind": "Full",
                    "first_sdk_command_seconds": 0.31,
                    "pause_public": 19.44,
                    "resume_to_first_sdk_command_seconds": 5.00,
                    "standalone_memory_bytes": 2147483648,
                    "capture_io": {"sampled_peak_volume_growth_bytes": 2147651584},
                    "continuity": {"ram_nonce_preserved": True, "original_guest_process": True},
                },
                {
                    "cycle": 1,
                    "capture_kind": "Diff",
                    "first_sdk_command_seconds": 0.22,
                    "pause_public": 11.84,
                    "resume_to_first_sdk_command_seconds": 6.07,
                    "standalone_memory_bytes": 2147483648,
                    "capture_io": {"sampled_peak_volume_growth_bytes": 103251968},
                    "continuity": {"ram_nonce_preserved": True, "original_guest_process": True},
                },
                {
                    "cycle": 2,
                    "capture_kind": "Diff",
                    "first_sdk_command_seconds": 0.39,
                    "pause_public": 11.70,
                    "resume_to_first_sdk_command_seconds": 5.30,
                    "standalone_memory_bytes": 2147483648,
                    "capture_io": {"sampled_peak_volume_growth_bytes": 102739968},
                    "continuity": {"ram_nonce_preserved": True, "original_guest_process": True},
                },
            ],
        }
        m2_dict_branches = {
            "requested_branches": 2,
            "batch_public_ready_seconds": 0.50,
            "all_sdk_ready_seconds": 1.20,
            "branches": [
                {"branch": "b0", "seconds": {"connect": 0.03, "first_command": 0.25}},
                {"branch": "b1", "seconds": {"connect": 0.04, "first_command": 0.28}},
            ],
            "passed": True,
        }
        refs = build_published_reference_payloads()
        rows = []
        for payload in (diff_cycles_json, m2_dict_branches, *refs):
            rows.extend(parse_result_payload(payload))
        self.assertEqual(len(rows), 4)
        self.assertEqual(rows[0].source, "measured_same_machine")
        self.assertAlmostEqual(rows[0].pause_save_p50_ms or 0.0, 11700.0, places=1)
        self.assertEqual(rows[0].crash_recovery_loss_bytes, 0)
        self.assertAlmostEqual(rows[1].create_p50_ms or 0.0, 250.0, places=1)
        self.assertEqual(rows[2].source, "published_reference")
        self.assertEqual(rows[3].source, "published_reference")

        md = render_markdown(rows)
        self.assertIn("| Same-Machine |", md)
        self.assertIn("| Published Ref. |", md)

        tex = render_latex(rows)
        self.assertIn("Published Reference Baselines", tex)
        self.assertIn("Same-Machine", tex)
        self.assertIn("Pub. Ref.", tex)

        self.assertEqual(_parse_docker_size_bytes("4.19MB (virtual 69.5MB)"), 4190000)
        self.assertEqual(_parse_docker_size_bytes("0B (virtual 65.3MB)"), 0)

if __name__ == "__main__":
    unittest.main()
