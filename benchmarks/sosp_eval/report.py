"""SOSP evaluation ingestion and Markdown / CSV / LaTeX table generator.

Ingests JSON result payloads from:
  1. Mode 1 (`diff_workload_stage.py` / `run-member.py` / `lifecycle_unload_scenario.py`)
  2. Mode 2 Hot-Branching (`tests/system/hot_fanout_product.py` and `hot_fanout_comparison.py`)
  3. Btrfs Delta Save (`test_btrfs_delta`)
  4. `sandproof-branchd` density (`N=4/16/64`)
  5. Competitor / baseline runs (`E2B`, `OpenSandbox`, `CubeSandbox`, `Docker+CRIU`, `Firecracker Cold`)
"""

from __future__ import annotations

import argparse
import csv
from dataclasses import asdict, dataclass
import glob
import io
import json
import math
from pathlib import Path
import sys
from typing import Any, Sequence

MIB = 1024 * 1024


@dataclass(frozen=True)
class BenchmarkRow:
    system: str
    workload: str
    n_instances: int
    create_p50_ms: float | None = None
    create_p95_ms: float | None = None
    pause_save_p50_ms: float | None = None
    pause_save_p95_ms: float | None = None
    resume_rollback_p50_ms: float | None = None
    resume_rollback_p95_ms: float | None = None
    per_instance_rss_mib: float | None = None
    total_rss_mib: float | None = None
    disk_delta_mib: float | None = None
    crash_recovery_loss_bytes: int | None = None
    passed: bool | None = None
    notes: str = ""
    source: str = "measured_same_machine"


def _normalize_source(raw: Any) -> str:
    val = str(raw or "").strip().lower()
    if val in ("published_reference", "published", "reference", "pub_ref"):
        return "published_reference"
    return "measured_same_machine"


def percentile_nearest_rank(values: Sequence[float], pct: float) -> float | None:
    if not values:
        return None
    ordered = sorted(float(v) for v in values)
    idx = max(0, min(len(ordered) - 1, math.ceil((pct / 100.0) * len(ordered)) - 1))
    return ordered[idx]


def _num(value: Any) -> float | None:
    if isinstance(value, bool):
        return None
    if isinstance(value, (int, float)) and math.isfinite(value):
        return float(value)
    return None


def _bytes_to_mib(value: Any) -> float | None:
    n = _num(value)
    return (n / MIB) if n is not None else None


def _sec_to_ms(value: Any) -> float | None:
    n = _num(value)
    return (n * 1000.0) if n is not None else None


def _extract_p50_p95_ms(obj: Any) -> tuple[float | None, float | None]:
    if type(obj) is not dict:
        return None, None
    p50 = _num(obj.get("p50_ms")) or _num(obj.get("p50"))
    p95 = _num(obj.get("p95_ms")) or _num(obj.get("p95"))
    if p50 is None and "p50_seconds" in obj:
        p50 = _sec_to_ms(obj.get("p50_seconds"))
    if p95 is None and "p95_seconds" in obj:
        p95 = _sec_to_ms(obj.get("p95_seconds"))
    if p50 is None and isinstance(obj.get("values"), list):
        vals = [float(x) for x in obj["values"] if _num(x) is not None]
        p50 = percentile_nearest_rank(vals, 50.0)
        p95 = percentile_nearest_rank(vals, 95.0)
    return p50, p95


def _parse_sosp_eval_v1(data: dict[str, Any]) -> BenchmarkRow:
    timings = data.get("timings_ms") or {}
    c50, c95 = _extract_p50_p95_ms(timings.get("create"))
    p50, p95 = _extract_p50_p95_ms(timings.get("pause_save"))
    r50, r95 = _extract_p50_p95_ms(timings.get("resume_rollback"))
    n_inst = int(data.get("n_instances") or 1)
    total_rss = _bytes_to_mib(data.get("total_rss_bytes"))
    per_rss = _bytes_to_mib(data.get("per_instance_rss_bytes"))
    if per_rss is None and total_rss is not None and n_inst > 0:
        per_rss = total_rss / n_inst
    loss = data.get("crash_recovery_loss_bytes")
    return BenchmarkRow(
        system=str(data.get("system") or "Competitor"),
        workload=str(data.get("workload") or "stateful-worker"),
        n_instances=n_inst,
        create_p50_ms=c50,
        create_p95_ms=c95,
        pause_save_p50_ms=p50,
        pause_save_p95_ms=p95,
        resume_rollback_p50_ms=r50,
        resume_rollback_p95_ms=r95,
        per_instance_rss_mib=per_rss,
        total_rss_mib=total_rss,
        disk_delta_mib=_bytes_to_mib(data.get("disk_delta_bytes")),
        crash_recovery_loss_bytes=int(loss) if isinstance(loss, int) and not isinstance(loss, bool) else None,
        passed=data.get("passed") if isinstance(data.get("passed"), bool) else None,
        notes=str(data.get("notes") or ""),
        source=_normalize_source(data.get("source")),
    )


def _extract_branch_ms(branches: Any) -> list[float]:
    branch_ms: list[float] = []
    for b in branches or []:
        if not isinstance(b, dict):
            continue
        sec = b.get("seconds")
        if _num(sec) is not None:
            branch_ms.append(float(sec) * 1000.0)
        elif isinstance(sec, dict):
            val = _num(sec.get("first_command")) or _num(sec.get("connect")) or _num(sec.get("first_file"))
            if val is not None:
                branch_ms.append(val * 1000.0)
    return branch_ms


def _parse_hot_fanout_comparison(data: dict[str, Any]) -> BenchmarkRow:
    mode = str(data.get("mode") or "hot")
    n_inst = int(data.get("requested_branches") or 1)
    system = "Sandproof (Mode 2 Hot-Branch)" if mode == "hot" else "Sandproof (Independent VMs)"
    branch_ms = _extract_branch_ms(data.get("branches"))
    c50 = percentile_nearest_rank(branch_ms, 50.0)
    c95 = percentile_nearest_rank(branch_ms, 95.0)
    if c50 is None:
        c50 = _sec_to_ms(data.get("prepared_to_all_sdk_seconds")) or _sec_to_ms(
            data.get("batch_public_ready_seconds")
        )
    if c95 is None:
        c95 = _sec_to_ms(data.get("cold_to_all_sdk_seconds")) or _sec_to_ms(
            data.get("all_sdk_ready_seconds")
        )
    res = data.get("sdk_ready_resources") or {}
    total_rss_bytes = (
        res.get("vmm_pss_bytes")
        or res.get("vmm_rss_bytes")
        or res.get("vm_cgroup_bytes")
    )
    total_rss_mib = _bytes_to_mib(total_rss_bytes)
    per_rss_mib = (total_rss_mib / n_inst) if total_rss_mib is not None and n_inst > 0 else None
    disk_bytes = (
        res.get("observed_data_volume_growth_bytes")
        or res.get("rootfs_exclusive_extent_bytes")
    )
    return BenchmarkRow(
        system=system,
        workload=f"comparison-{mode}-N{n_inst}",
        n_instances=n_inst,
        create_p50_ms=c50,
        create_p95_ms=c95,
        per_instance_rss_mib=per_rss_mib,
        total_rss_mib=total_rss_mib,
        disk_delta_mib=_bytes_to_mib(disk_bytes),
        passed=data.get("passed") if isinstance(data.get("passed"), bool) else None,
        notes=f"payload={data.get('payload_mib_per_branch', '?')}MiB",
    )


def _parse_hot_fanout_product(data: dict[str, Any]) -> BenchmarkRow:
    n_inst = int(data.get("requested_branches") or len(data.get("branches") or []) or 1)
    branch_ms = _extract_branch_ms(data.get("branches"))
    c50 = percentile_nearest_rank(branch_ms, 50.0)
    c95 = percentile_nearest_rank(branch_ms, 95.0)
    if c50 is None:
        c50 = _sec_to_ms(data.get("batch_public_ready_seconds")) or _sec_to_ms(
            data.get("batch_post_seconds")
        )
    if c95 is None:
        c95 = _sec_to_ms(data.get("all_sdk_ready_seconds")) or c50
    fault_case = data.get("fault_case")
    workload = f"hot-fanout-{fault_case}-N{n_inst}" if fault_case else f"hot-fanout-N{n_inst}"
    note_parts = []
    if _num(data.get("batch_post_seconds")) is not None:
        note_parts.append(f"post={data['batch_post_seconds'] * 1000.0:.1f}ms")
    if _num(data.get("batch_public_ready_seconds")) is not None:
        note_parts.append(f"ready={data['batch_public_ready_seconds'] * 1000.0:.1f}ms")
    return BenchmarkRow(
        system="Sandproof (Mode 2 Hot-Branch)",
        workload=workload,
        n_instances=n_inst,
        create_p50_ms=c50,
        create_p95_ms=c95,
        passed=data.get("passed") if isinstance(data.get("passed"), bool) else None,
        notes=", ".join(note_parts),
    )


def _parse_branchd_density(data: dict[str, Any]) -> BenchmarkRow:
    n_inst = int(
        data.get("n_branches")
        or data.get("density")
        or data.get("requested_branches")
        or data.get("n")
        or 1
    )
    c50 = _num(data.get("create_p50_ms")) or _num(data.get("fork_p50_ms"))
    c95 = _num(data.get("create_p95_ms")) or _num(data.get("fork_p95_ms"))
    if c50 is None and _num(data.get("fork_p50_us")) is not None:
        c50 = float(data["fork_p50_us"]) / 1000.0
    if c95 is None and _num(data.get("fork_p95_us")) is not None:
        c95 = float(data["fork_p95_us"]) / 1000.0
    total_rss_mib = _bytes_to_mib(data.get("total_rss_bytes") or data.get("branchd_rss_bytes"))
    per_rss_mib = _bytes_to_mib(data.get("per_branch_rss_bytes") or data.get("per_instance_rss_bytes"))
    if per_rss_mib is None and total_rss_mib is not None and n_inst > 0:
        per_rss_mib = total_rss_mib / n_inst
    return BenchmarkRow(
        system=str(data.get("system") or "Sandproof (branchd)"),
        workload=str(data.get("workload") or f"branchd-density-N{n_inst}"),
        n_instances=n_inst,
        create_p50_ms=c50,
        create_p95_ms=c95,
        per_instance_rss_mib=per_rss_mib,
        total_rss_mib=total_rss_mib,
        disk_delta_mib=_bytes_to_mib(data.get("disk_delta_bytes")),
        passed=data.get("passed") if isinstance(data.get("passed"), bool) else None,
        notes=str(data.get("notes") or ""),
    )


def _parse_btrfs_delta(data: dict[str, Any]) -> BenchmarkRow:
    p50 = _num(data.get("save_p50_ms")) or _num(data.get("pause_save_p50_ms"))
    p95 = _num(data.get("save_p95_ms")) or _num(data.get("pause_save_p95_ms"))
    if p50 is None:
        snap = _num(data.get("snapshot_ms")) or 0.0
        send = _num(data.get("send_ms")) or 0.0
        if snap > 0 or send > 0:
            p50 = snap + send
    r50 = _num(data.get("restore_p50_ms")) or _num(data.get("resume_rollback_p50_ms"))
    r95 = _num(data.get("restore_p95_ms")) or _num(data.get("resume_rollback_p95_ms"))
    delta_bytes = data.get("delta_bytes") if "delta_bytes" in data else data.get("disk_delta_bytes")
    loss = data.get("crash_recovery_loss_bytes")
    if loss is None:
        loss = data.get("data_loss_bytes")
    note = ""
    if _num(data.get("full_bytes")) is not None and _num(delta_bytes) is not None and float(delta_bytes) > 0:
        ratio = float(data["full_bytes"]) / float(delta_bytes)
        note = f"delta_ratio={ratio:.1f}x"
    return BenchmarkRow(
        system=str(data.get("system") or "Sandproof (Btrfs Delta)"),
        workload=str(data.get("workload") or "btrfs-delta-save"),
        n_instances=int(data.get("n_instances") or 1),
        pause_save_p50_ms=p50,
        pause_save_p95_ms=p95,
        resume_rollback_p50_ms=r50,
        resume_rollback_p95_ms=r95,
        disk_delta_mib=_bytes_to_mib(delta_bytes),
        crash_recovery_loss_bytes=int(loss) if isinstance(loss, int) and not isinstance(loss, bool) else None,
        passed=data.get("passed") if isinstance(data.get("passed"), bool) else None,
        notes=note or str(data.get("notes") or ""),
    )


def _parse_mode1_or_generic(data: dict[str, Any], source_name: str = "") -> BenchmarkRow:
    summary = data.get("operation_timing_summary")
    if isinstance(summary, dict):
        c50, c95 = _extract_p50_p95_ms(summary.get("create"))
        p50, p95 = _extract_p50_p95_ms(summary.get("unload") or summary.get("pause") or summary.get("save"))
        r50, r95 = _extract_p50_p95_ms(summary.get("resume") or summary.get("rollback"))
        passed = data.get("passed")
        if passed is None and "complete" in data:
            passed = bool(data["complete"])
        return BenchmarkRow(
            system=str(data.get("system") or "Sandproof (Mode 1)"),
            workload=str(data.get("workload") or data.get("scenario") or "mode1-lifecycle"),
            n_instances=int(data.get("n_instances") or 1),
            create_p50_ms=c50,
            create_p95_ms=c95,
            pause_save_p50_ms=p50,
            pause_save_p95_ms=p95,
            resume_rollback_p50_ms=r50,
            resume_rollback_p95_ms=r95,
            per_instance_rss_mib=_bytes_to_mib(data.get("rss_bytes")),
            disk_delta_mib=_bytes_to_mib(data.get("disk_delta_bytes")),
            crash_recovery_loss_bytes=data.get("crash_recovery_loss_bytes"),
            passed=passed if isinstance(passed, bool) else None,
            notes=str(data.get("notes") or ""),
        )

    # diff_workload_stage.py / run-member.py / flat competitor JSON
    timings = data.get("timings") or data.get("stages") or {}
    c50 = _num(data.get("create_p50_ms")) or _sec_to_ms(data.get("create_p50_seconds"))
    c95 = _num(data.get("create_p95_ms")) or _sec_to_ms(data.get("create_p95_seconds"))
    p50 = (
        _num(data.get("pause_save_p50_ms"))
        or _num(data.get("save_p50_ms"))
        or _num(data.get("pause_p50_ms"))
        or _sec_to_ms(data.get("save_p50_seconds"))
        or _sec_to_ms(data.get("pause_p50_seconds"))
    )
    p95 = (
        _num(data.get("pause_save_p95_ms"))
        or _num(data.get("save_p95_ms"))
        or _num(data.get("pause_p95_ms"))
        or _sec_to_ms(data.get("save_p95_seconds"))
        or _sec_to_ms(data.get("pause_p95_seconds"))
    )
    r50 = (
        _num(data.get("resume_rollback_p50_ms"))
        or _num(data.get("resume_p50_ms"))
        or _num(data.get("rollback_p50_ms"))
        or _sec_to_ms(data.get("resume_p50_seconds"))
    )
    r95 = (
        _num(data.get("resume_rollback_p95_ms"))
        or _num(data.get("resume_p95_ms"))
        or _num(data.get("rollback_p95_ms"))
        or _sec_to_ms(data.get("resume_p95_seconds"))
    )
    if isinstance(timings, dict):
        if c50 is None:
            c50, c95 = _extract_p50_p95_ms(timings.get("create"))
        if p50 is None:
            p50, p95 = _extract_p50_p95_ms(timings.get("save") or timings.get("pause") or timings.get("unload"))
        if r50 is None:
            r50, r95 = _extract_p50_p95_ms(timings.get("resume") or timings.get("rollback"))

    n_inst = int(data.get("n_instances") or data.get("n") or 1)
    per_rss_mib = _num(data.get("per_instance_rss_mib")) or _bytes_to_mib(
        data.get("per_instance_rss_bytes") or data.get("rss_bytes")
    )
    total_rss_mib = _num(data.get("total_rss_mib")) or _bytes_to_mib(data.get("total_rss_bytes"))
    if per_rss_mib is None and total_rss_mib is not None and n_inst > 0:
        per_rss_mib = total_rss_mib / n_inst
    if total_rss_mib is None and per_rss_mib is not None:
        total_rss_mib = per_rss_mib * n_inst

    disk_mib = _num(data.get("disk_delta_mib")) or _bytes_to_mib(
        data.get("disk_delta_bytes") or data.get("delta_bytes")
    )
    loss = data.get("crash_recovery_loss_bytes")
    if loss is None:
        loss = data.get("data_loss_bytes")

    passed = data.get("passed")
    if passed is None and "status" in data:
        passed = str(data["status"]).lower() in ("pass", "passed", "ok", "success")

    system = str(
        data.get("system")
        or data.get("competitor")
        or (f"Sandproof ({data['member']})" if "member" in data else "")
        or "Sandproof (Mode 1)"
    )
    workload = str(data.get("workload") or data.get("stage") or (Path(source_name).stem if source_name else "workload"))
    return BenchmarkRow(
        system=system,
        workload=workload,
        n_instances=n_inst,
        create_p50_ms=c50,
        create_p95_ms=c95,
        pause_save_p50_ms=p50,
        pause_save_p95_ms=p95,
        resume_rollback_p50_ms=r50,
        resume_rollback_p95_ms=r95,
        per_instance_rss_mib=per_rss_mib,
        total_rss_mib=total_rss_mib,
        disk_delta_mib=disk_mib,
        crash_recovery_loss_bytes=int(loss) if isinstance(loss, int) and not isinstance(loss, bool) else None,
        passed=passed if isinstance(passed, bool) else None,
        notes=str(data.get("notes") or ""),
        source=_normalize_source(data.get("source")),
    )


def _parse_diff_workload_cycles(data: dict[str, Any]) -> BenchmarkRow:
    cycles = [c for c in (data.get("cycles") or []) if isinstance(c, dict)]
    mode = str(data.get("mode") or "diff")
    diff_cycles = [c for c in cycles if str(c.get("capture_kind") or "").lower() == "diff"]
    eval_cycles = diff_cycles if (mode.lower() == "diff" and diff_cycles) else cycles

    create_ms = [
        float(c["first_sdk_command_seconds"]) * 1000.0
        for c in cycles
        if _num(c.get("first_sdk_command_seconds")) is not None
    ]
    pause_ms = [
        float(c["pause_public"]) * 1000.0
        for c in eval_cycles
        if _num(c.get("pause_public")) is not None
    ]
    resume_ms = [
        float(c["resume_to_first_sdk_command_seconds"]) * 1000.0
        for c in eval_cycles
        if _num(c.get("resume_to_first_sdk_command_seconds")) is not None
    ]
    mem_bytes = [
        float(c["standalone_memory_bytes"])
        for c in cycles
        if _num(c.get("standalone_memory_bytes")) is not None
    ]
    disk_bytes = [
        float((c.get("capture_io") or {}).get("sampled_peak_volume_growth_bytes"))
        for c in eval_cycles
        if _num((c.get("capture_io") or {}).get("sampled_peak_volume_growth_bytes")) is not None
    ]
    loss: int | None = None
    if cycles and all(
        isinstance(c.get("continuity"), dict)
        and c["continuity"].get("ram_nonce_preserved") is True
        and c["continuity"].get("original_guest_process") is True
        for c in cycles
    ):
        loss = 0
    candidate = str(data.get("candidate") or "")[:7]
    notes_parts = [f"cycles={len(cycles)}"]
    if candidate:
        notes_parts.append(f"cand={candidate}")
    if mode.lower() == "diff" and diff_cycles and cycles:
        c0_pause = _num(cycles[0].get("pause_public"))
        if c0_pause is not None:
            notes_parts.append(f"c0_full_pause={c0_pause * 1000.0:.1f}ms")
    return BenchmarkRow(
        system=f"Sandproof (Mode 1 {mode})",
        workload=f"diff-workload-{mode}",
        n_instances=1,
        create_p50_ms=percentile_nearest_rank(create_ms, 50.0),
        create_p95_ms=percentile_nearest_rank(create_ms, 95.0),
        pause_save_p50_ms=percentile_nearest_rank(pause_ms, 50.0),
        pause_save_p95_ms=percentile_nearest_rank(pause_ms, 95.0),
        resume_rollback_p50_ms=percentile_nearest_rank(resume_ms, 50.0),
        resume_rollback_p95_ms=percentile_nearest_rank(resume_ms, 95.0),
        per_instance_rss_mib=_bytes_to_mib(max(mem_bytes)) if mem_bytes else None,
        total_rss_mib=_bytes_to_mib(max(mem_bytes)) if mem_bytes else None,
        disk_delta_mib=_bytes_to_mib(percentile_nearest_rank(disk_bytes, 50.0)),
        crash_recovery_loss_bytes=loss,
        passed=data.get("passed") if isinstance(data.get("passed"), bool) else None,
        notes=", ".join(notes_parts),
        source=_normalize_source(data.get("source")),
    )


def parse_result_payload(payload: Any, *, source_name: str = "") -> list[BenchmarkRow]:
    """Normalize a parsed JSON payload (object or list of objects) into BenchmarkRows."""
    if isinstance(payload, list):
        rows: list[BenchmarkRow] = []
        for item in payload:
            rows.extend(parse_result_payload(item, source_name=source_name))
        return rows
    if type(payload) is not dict:
        raise ValueError(f"expected JSON object or list, got {type(payload).__name__}")

    if "results" in payload and isinstance(payload["results"], list) and "schema" not in payload:
        return parse_result_payload(payload["results"], source_name=source_name)

    if payload.get("schema") == "sandproof-sosp-eval-v1":
        return [_parse_sosp_eval_v1(payload)]
    if isinstance(payload.get("cycles"), list) and payload["cycles"] and "mode" in payload:
        return [_parse_diff_workload_cycles(payload)]
    if "mode" in payload and payload.get("mode") in ("hot", "independent") and "requested_branches" in payload:
        return [_parse_hot_fanout_comparison(payload)]
    if "requested_branches" in payload and (
        "batch_public_ready_seconds" in payload
        or "all_sdk_ready_seconds" in payload
        or "branches" in payload
    ):
        return [_parse_hot_fanout_product(payload)]
    if (
        "branchd" in str(payload.get("system", "")).lower()
        or "branchd" in str(payload.get("component", "")).lower()
        or "branchd" in str(payload.get("suite", "")).lower()
        or ("n_branches" in payload and "branchd_rss_bytes" in payload)
    ):
        return [_parse_branchd_density(payload)]
    if (
        "btrfs_delta" in str(payload.get("suite", "")).lower()
        or "btrfs_delta" in str(payload.get("test", "")).lower()
        or "btrfs" in str(payload.get("backend", "")).lower()
        or ("delta_bytes" in payload and ("snapshot_ms" in payload or "send_ms" in payload or "save_p50_ms" in payload))
    ):
        return [_parse_btrfs_delta(payload)]
    return [_parse_mode1_or_generic(payload, source_name=source_name)]


def load_benchmark_rows(paths: Sequence[str | Path]) -> list[BenchmarkRow]:
    rows: list[BenchmarkRow] = []
    for raw_path in paths:
        p = Path(raw_path)
        payload = json.loads(p.read_text(encoding="utf-8"))
        rows.extend(parse_result_payload(payload, source_name=p.name))
    return rows


def _fmt_ms(val: float | None) -> str:
    return f"{val:.1f}" if val is not None else "N/A"


def _fmt_mib(val: float | None) -> str:
    return f"{val:.2f}" if val is not None else "N/A"


def _fmt_loss(val: int | None) -> str:
    if val is None:
        return "N/A"
    return "0 B (OK)" if val == 0 else f"{val} B (LOSS)"


def _fmt_passed(val: bool | None) -> str:
    if val is None:
        return "N/A"
    return "PASS" if val else "FAIL"


def _fmt_source(source: str, *, latex: bool = False) -> str:
    if source == "published_reference":
        return "Pub. Ref." if latex else "Published Ref."
    return "Same-Machine"


def render_markdown(rows: Sequence[BenchmarkRow]) -> str:
    headers = [
        "System",
        "Workload",
        "N",
        "Create P50/P95 (ms)",
        "Pause/Save P50/P95 (ms)",
        "Resume P50/P95 (ms)",
        "RSS/Inst (MiB)",
        "Disk Delta (MiB)",
        "Crash Loss",
        "Status",
        "Source",
    ]
    lines = [
        "| " + " | ".join(headers) + " |",
        "| " + " | ".join(["---", "---", "---:", "---:", "---:", "---:", "---:", "---:", "---:", "---", "---"]) + " |",
    ]
    for row in rows:
        c_str = f"{_fmt_ms(row.create_p50_ms)} / {_fmt_ms(row.create_p95_ms)}"
        p_str = f"{_fmt_ms(row.pause_save_p50_ms)} / {_fmt_ms(row.pause_save_p95_ms)}"
        r_str = f"{_fmt_ms(row.resume_rollback_p50_ms)} / {_fmt_ms(row.resume_rollback_p95_ms)}"
        cols = [
            row.system,
            row.workload,
            str(row.n_instances),
            c_str,
            p_str,
            r_str,
            _fmt_mib(row.per_instance_rss_mib),
            _fmt_mib(row.disk_delta_mib),
            _fmt_loss(row.crash_recovery_loss_bytes),
            _fmt_passed(row.passed),
            _fmt_source(row.source),
        ]
        lines.append("| " + " | ".join(cols) + " |")
    return "\n".join(lines) + "\n"


def render_csv(rows: Sequence[BenchmarkRow]) -> str:
    fields = list(BenchmarkRow.__dataclass_fields__.keys())
    buf = io.StringIO()
    writer = csv.DictWriter(buf, fieldnames=fields, lineterminator="\n")
    writer.writeheader()
    for row in rows:
        writer.writerow(asdict(row))
    return buf.getvalue()


def _latex_escape(text: str) -> str:
    replacements = (
        ("\\", r"\textbackslash{}"),
        ("&", r"\&"),
        ("%", r"\%"),
        ("$", r"\$"),
        ("#", r"\#"),
        ("_", r"\_"),
        ("{", r"\{"),
        ("}", r"\}"),
    )
    out = text
    for old, new in replacements:
        out = out.replace(old, new)
    return out


def _latex_row(row: BenchmarkRow) -> str:
    c_str = f"{_fmt_ms(row.create_p50_ms)} / {_fmt_ms(row.create_p95_ms)}"
    p_str = f"{_fmt_ms(row.pause_save_p50_ms)} / {_fmt_ms(row.pause_save_p95_ms)}"
    r_str = f"{_fmt_ms(row.resume_rollback_p50_ms)} / {_fmt_ms(row.resume_rollback_p95_ms)}"
    loss_str = str(row.crash_recovery_loss_bytes) if row.crash_recovery_loss_bytes is not None else "N/A"
    return (
        f"{_latex_escape(row.system)} & {_latex_escape(row.workload)} & {row.n_instances} & "
        f"{c_str} & {p_str} & {r_str} & "
        f"{_fmt_mib(row.per_instance_rss_mib)} & {_fmt_mib(row.disk_delta_mib)} & "
        f"{loss_str} & {_latex_escape(_fmt_source(row.source, latex=True))} \\\\"
    )


def render_latex(
    rows: Sequence[BenchmarkRow],
    *,
    caption: str = "Sandproof vs. Baselines: Latency, Memory Density, Disk Delta, and Crash Safety.",
    label: str = "tab:sosp_eval",
) -> str:
    measured_rows = [r for r in rows if r.source != "published_reference"]
    published_rows = [r for r in rows if r.source == "published_reference"]

    lines = [
        r"\begin{table*}[t]",
        r"\centering",
        r"\small",
        rf"\caption{{{_latex_escape(caption)}}}",
        rf"\label{{{label}}}",
        r"\begin{tabular}{llrrrrrrrl}",
        r"\toprule",
        r"System & Workload & $N$ & Create P50/P95 (ms) & Save P50/P95 (ms) & Resume P50/P95 (ms) & RSS/Inst (MiB) & Delta (MiB) & Loss (B) & Source \\",
        r"\midrule",
    ]
    for row in measured_rows:
        lines.append(_latex_row(row))
    if published_rows:
        if measured_rows:
            lines.append(r"\midrule")
        lines.append(r"\multicolumn{10}{l}{\textit{Published Reference Baselines (not locally installed/run on msra)}} \\")
        lines.append(r"\midrule")
        for row in published_rows:
            lines.append(_latex_row(row))
    lines.extend(
        [
            r"\bottomrule",
            r"\end{tabular}",
            r"\end{table*}",
        ]
    )
    return "\n".join(lines) + "\n"

def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--inputs", nargs="+", required=True, help="JSON files or glob patterns")
    parser.add_argument(
        "--format",
        choices=("markdown", "csv", "latex", "all"),
        default="markdown",
    )
    parser.add_argument("--output-dir", type=Path, default=None)
    args = parser.parse_args(argv)

    paths: list[str] = []
    for pat in args.inputs:
        matched = sorted(glob.glob(pat))
        paths.extend(matched if matched else [pat])

    rows = load_benchmark_rows(paths)
    outputs = {
        "markdown": ("sosp_eval.md", render_markdown(rows)),
        "csv": ("sosp_eval.csv", render_csv(rows)),
        "latex": ("sosp_eval.tex", render_latex(rows)),
    }
    selected = list(outputs.keys()) if args.format == "all" else [args.format]
    if args.output_dir is not None:
        args.output_dir.mkdir(parents=True, exist_ok=True)
        for fmt in selected:
            fname, content = outputs[fmt]
            (args.output_dir / fname).write_text(content, encoding="utf-8")
    else:
        for fmt in selected:
            _, content = outputs[fmt]
            sys.stdout.write(content)
    return 0


if __name__ == "__main__":
    sys.exit(main())
