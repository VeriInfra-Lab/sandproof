"""Modular competitor & baseline runner template for SOSP evaluation on msra.

Measures the exact shared workload metrics across E2B, OpenSandbox, CubeSandbox,
local Docker+CRIU, and Firecracker cold start:
  - Create P50 / P95 latency (ms)
  - Pause / Save P50 / P95 latency (ms)
  - Resume / Rollback P50 / P95 latency (ms)
  - Per-instance RSS and total RSS (bytes)
  - Disk delta bytes
  - Crash-recovery data-loss check (bytes lost; 0 == lossless)
"""

from __future__ import annotations

import argparse
from dataclasses import asdict, dataclass
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
from typing import Any, Protocol, Sequence
import urllib.error
import urllib.request

EVAL_SCHEMA = "sandproof-sosp-eval-v1"


@dataclass(frozen=True)
class WorkloadSpec:
    name: str = "stateful-worker"
    n_instances: int = 1
    iterations: int = 5
    memory_mib: int = 128
    disk_write_mib: int = 4
    crash_probe_bytes: int = 4096
    timeout_seconds: float = 120.0

    def validate(self) -> None:
        if type(self.n_instances) is not int or self.n_instances < 1:
            raise ValueError(f"n_instances must be >= 1, got {self.n_instances!r}")
        if type(self.iterations) is not int or self.iterations < 1:
            raise ValueError(f"iterations must be >= 1, got {self.iterations!r}")
        if self.timeout_seconds <= 0:
            raise ValueError(f"timeout_seconds must be > 0, got {self.timeout_seconds!r}")


class CompetitorAdapter(Protocol):
    system_name: str

    def create(self, instance_idx: int, spec: WorkloadSpec) -> str: ...
    def pause_save(self, handle: str, spec: WorkloadSpec) -> dict[str, Any]: ...
    def resume_rollback(self, handle: str, snapshot_id: str, spec: WorkloadSpec) -> None: ...
    def measure_rss_bytes(self, handles: Sequence[str], spec: WorkloadSpec) -> int: ...
    def measure_disk_delta_bytes(self, handles: Sequence[str], spec: WorkloadSpec) -> int: ...
    def verify_crash_recovery(self, handle: str, spec: WorkloadSpec) -> int: ...
    def cleanup(self, handles: Sequence[str]) -> None: ...


def _nearest_rank_percentile(values: Sequence[float], pct: float) -> float | None:
    if not values:
        return None
    ordered = sorted(values)
    idx = max(0, min(len(ordered) - 1, math.ceil((pct / 100.0) * len(ordered)) - 1))
    return ordered[idx]


def _latency_summary_ms(samples: Sequence[float]) -> dict[str, Any]:
    return {
        "samples": len(samples),
        "p50": _nearest_rank_percentile(samples, 50.0),
        "p95": _nearest_rank_percentile(samples, 95.0),
        "min": min(samples) if samples else None,
        "max": max(samples) if samples else None,
        "values": list(samples),
    }


class HttpSandboxAdapter:
    """Generic REST adapter template for E2B / OpenSandbox / CubeSandbox APIs."""

    def __init__(
        self,
        system_name: str,
        base_url: str,
        *,
        api_key: str | None = None,
        template: str = "base",
        timeout_seconds: float = 60.0,
    ) -> None:
        self.system_name = system_name
        self.base_url = base_url.rstrip("/")
        self.api_key = api_key or os.environ.get("SANDBOX_API_KEY", "")
        self.template = template
        self.timeout_seconds = timeout_seconds

    def _request(self, method: str, path: str, body: dict[str, Any] | None = None) -> dict[str, Any]:
        url = f"{self.base_url}{path}"
        data = json.dumps(body).encode("utf-8") if body is not None else None
        headers = {"Content-Type": "application/json", "Accept": "application/json"}
        if self.api_key:
            headers["Authorization"] = f"Bearer {self.api_key}"
        req = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=self.timeout_seconds) as resp:
                raw = resp.read()
                return json.loads(raw.decode("utf-8")) if raw else {}
        except urllib.error.URLError as exc:
            raise RuntimeError(f"{self.system_name} HTTP {method} {path} failed: {exc}") from exc

    def create(self, instance_idx: int, spec: WorkloadSpec) -> str:
        res = self._request(
            "POST",
            "/sandboxes",
            {"template": self.template, "memory_mib": spec.memory_mib, "index": instance_idx},
        )
        return str(res.get("sandbox_id") or res.get("id"))

    def pause_save(self, handle: str, spec: WorkloadSpec) -> dict[str, Any]:
        res = self._request("POST", f"/sandboxes/{handle}/pause", {})
        return {"snapshot_id": str(res.get("snapshot_id") or handle), "delta_bytes": res.get("delta_bytes")}

    def resume_rollback(self, handle: str, snapshot_id: str, spec: WorkloadSpec) -> None:
        self._request("POST", f"/sandboxes/{handle}/resume", {"snapshot_id": snapshot_id})

    def measure_rss_bytes(self, handles: Sequence[str], spec: WorkloadSpec) -> int:
        total = 0
        for handle in handles:
            res = self._request("GET", f"/sandboxes/{handle}/metrics")
            total += int(res.get("rss_bytes", 0))
        return total

    def measure_disk_delta_bytes(self, handles: Sequence[str], spec: WorkloadSpec) -> int:
        total = 0
        for handle in handles:
            res = self._request("GET", f"/sandboxes/{handle}/metrics")
            total += int(res.get("disk_delta_bytes", 0))
        return total

    def verify_crash_recovery(self, handle: str, spec: WorkloadSpec) -> int:
        res = self._request("POST", f"/sandboxes/{handle}/verify_probe", {"bytes": spec.crash_probe_bytes})
        return int(res.get("lost_bytes", 0))

    def cleanup(self, handles: Sequence[str]) -> None:
        for handle in handles:
            try:
                self._request("DELETE", f"/sandboxes/{handle}")
            except Exception:
                pass


class DockerCriuAdapter:
    """Local Docker + CRIU checkpoint/restore adapter for msra host."""

    def __init__(self, *, image: str = "python:3.12-slim", docker_bin: str = "docker") -> None:
        self.system_name = "Docker+CRIU"
        self.image = image
        self.docker_bin = docker_bin
        self._checkpoints: dict[str, str] = {}

    def _run(self, *args: str, timeout: float = 60.0) -> str:
        proc = subprocess.run(
            [self.docker_bin, *args],
            capture_output=True,
            text=True,
            timeout=timeout,
            check=True,
        )
        return proc.stdout.strip()

    def create(self, instance_idx: int, spec: WorkloadSpec) -> str:
        name = f"sosp-eval-{os.getpid()}-{instance_idx}-{int(time.time() * 1000)}"
        cid = self._run(
            "run",
            "-d",
            "--name",
            name,
            self.image,
            "python3",
            "-c",
            (
                f"import os, time; open('/tmp/probe.bin','wb').write(b'A'*{spec.crash_probe_bytes}); "
                "time.sleep(3600)"
            ),
            timeout=spec.timeout_seconds,
        )
        return cid

    def pause_save(self, handle: str, spec: WorkloadSpec) -> dict[str, Any]:
        ckpt_name = f"ckpt-{handle[:12]}"
        self._run("checkpoint", "create", handle, ckpt_name, timeout=spec.timeout_seconds)
        self._checkpoints[handle] = ckpt_name
        return {"snapshot_id": ckpt_name}

    def resume_rollback(self, handle: str, snapshot_id: str, spec: WorkloadSpec) -> None:
        self._run("start", "--checkpoint", snapshot_id, handle, timeout=spec.timeout_seconds)

    def measure_rss_bytes(self, handles: Sequence[str], spec: WorkloadSpec) -> int:
        total = 0
        for handle in handles:
            pid_str = self._run("inspect", "-f", "{{.State.Pid}}", handle)
            pid = int(pid_str)
            if pid > 0:
                smaps = Path(f"/proc/{pid}/smaps_rollup")
                if smaps.exists():
                    for line in smaps.read_text().splitlines():
                        if line.startswith("Rss:"):
                            total += int(line.split()[1]) * 1024
                            break
        return total

    def measure_disk_delta_bytes(self, handles: Sequence[str], spec: WorkloadSpec) -> int:
        total = 0
        for handle in handles:
            raw = self._run("ps", "-a", "--filter", f"id={handle}", "--size", "--format", "{{.Size}}")
            if raw:
                token = raw.split()[0]
                for suffix, mult in (("GB", 1000**3), ("MB", 1000**2), ("kB", 1000), ("B", 1)):
                    if token.endswith(suffix):
                        total += int(float(token[: -len(suffix)]) * mult)
                        break
        return total

    def verify_crash_recovery(self, handle: str, spec: WorkloadSpec) -> int:
        out = self._run(
            "exec",
            handle,
            "python3",
            "-c",
            "import os; st=os.stat('/tmp/probe.bin'); print(st.st_size)",
        )
        observed = int(out)
        return max(0, spec.crash_probe_bytes - observed)

    def cleanup(self, handles: Sequence[str]) -> None:
        for handle in handles:
            subprocess.run([self.docker_bin, "rm", "-f", handle], capture_output=True)


class FirecrackerColdAdapter:
    """Local Firecracker cold-boot baseline adapter template."""

    def __init__(
        self,
        *,
        firecracker_bin: str = "firecracker",
        kernel_path: Path | None = None,
        rootfs_path: Path | None = None,
    ) -> None:
        self.system_name = "Firecracker Cold"
        self.firecracker_bin = firecracker_bin
        self.kernel_path = kernel_path
        self.rootfs_path = rootfs_path
        self._procs: dict[str, tuple[subprocess.Popen[bytes], Path]] = {}

    def create(self, instance_idx: int, spec: WorkloadSpec) -> str:
        if self.kernel_path is None or self.rootfs_path is None:
            raise RuntimeError("FirecrackerColdAdapter requires kernel_path and rootfs_path")
        workdir = Path(tempfile.mkdtemp(prefix=f"fc-eval-{instance_idx}-"))
        sock = workdir / "firecracker.sock"
        cfg = workdir / "vm.json"
        rootfs_copy = workdir / "rootfs.ext4"
        shutil.copyfile(self.rootfs_path, rootfs_copy)
        cfg.write_text(
            json.dumps(
                {
                    "boot-source": {"kernel_image_path": str(self.kernel_path), "boot_args": "console=ttyS0 reboot=k panic=1 pci=off"},
                    "drives": [{"drive_id": "rootfs", "path_on_host": str(rootfs_copy), "is_root_device": True, "is_read_only": False}],
                    "machine-config": {"vcpu_count": 1, "mem_size_mib": spec.memory_mib},
                }
            )
        )
        proc = subprocess.Popen(
            [self.firecracker_bin, "--api-sock", str(sock), "--config-file", str(cfg)],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        handle = f"fc-{proc.pid}"
        self._procs[handle] = (proc, workdir)
        return handle

    def pause_save(self, handle: str, spec: WorkloadSpec) -> dict[str, Any]:
        # Cold-start baseline has no incremental state save; models full stop/save.
        proc, _ = self._procs[handle]
        proc.terminate()
        proc.wait(timeout=10)
        return {"snapshot_id": handle}

    def resume_rollback(self, handle: str, snapshot_id: str, spec: WorkloadSpec) -> None:
        # Cold-start baseline must reboot from scratch.
        _, workdir = self._procs[handle]
        sock = workdir / "firecracker.sock"
        sock.unlink(missing_ok=True)
        proc = subprocess.Popen(
            [self.firecracker_bin, "--api-sock", str(sock), "--config-file", str(workdir / "vm.json")],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        self._procs[handle] = (proc, workdir)

    def measure_rss_bytes(self, handles: Sequence[str], spec: WorkloadSpec) -> int:
        total = 0
        for handle in handles:
            proc, _ = self._procs[handle]
            smaps = Path(f"/proc/{proc.pid}/smaps_rollup")
            if smaps.exists():
                for line in smaps.read_text().splitlines():
                    if line.startswith("Rss:"):
                        total += int(line.split()[1]) * 1024
                        break
        return total

    def measure_disk_delta_bytes(self, handles: Sequence[str], spec: WorkloadSpec) -> int:
        total = 0
        for handle in handles:
            _, workdir = self._procs[handle]
            rootfs = workdir / "rootfs.ext4"
            if rootfs.exists():
                total += rootfs.stat().st_blocks * 512
        return total

    def verify_crash_recovery(self, handle: str, spec: WorkloadSpec) -> int:
        proc, _ = self._procs[handle]
        return 0 if proc.poll() is None else spec.crash_probe_bytes

    def cleanup(self, handles: Sequence[str]) -> None:
        for handle in handles:
            item = self._procs.pop(handle, None)
            if item is not None:
                proc, workdir = item
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
                shutil.rmtree(workdir, ignore_errors=True)


class DryRunMockAdapter:
    """Deterministic in-memory mock adapter for validating runner pipelines offline."""

    def __init__(
        self,
        system_name: str = "OpenSandbox",
        *,
        create_ms: float = 120.0,
        pause_ms: float = 45.0,
        resume_ms: float = 35.0,
        rss_per_instance_bytes: int = 96 * 1024 * 1024,
        disk_delta_per_instance_bytes: int = 8 * 1024 * 1024,
        crash_loss_bytes: int = 0,
    ) -> None:
        self.system_name = system_name
        self.create_ms = create_ms
        self.pause_ms = pause_ms
        self.resume_ms = resume_ms
        self.rss_per_instance_bytes = rss_per_instance_bytes
        self.disk_delta_per_instance_bytes = disk_delta_per_instance_bytes
        self.crash_loss_bytes = crash_loss_bytes
        self._counter = 0
        self.cleaned: list[str] = []

    def create(self, instance_idx: int, spec: WorkloadSpec) -> str:
        self._counter += 1
        time.sleep(self.create_ms / 1000.0 if self.create_ms < 20 else 0.0)
        return f"mock-{self.system_name}-{instance_idx}-{self._counter}"

    def pause_save(self, handle: str, spec: WorkloadSpec) -> dict[str, Any]:
        return {"snapshot_id": f"snap-{handle}"}

    def resume_rollback(self, handle: str, snapshot_id: str, spec: WorkloadSpec) -> None:
        return None

    def measure_rss_bytes(self, handles: Sequence[str], spec: WorkloadSpec) -> int:
        return len(handles) * self.rss_per_instance_bytes

    def measure_disk_delta_bytes(self, handles: Sequence[str], spec: WorkloadSpec) -> int:
        return len(handles) * self.disk_delta_per_instance_bytes

    def verify_crash_recovery(self, handle: str, spec: WorkloadSpec) -> int:
        return self.crash_loss_bytes

    def cleanup(self, handles: Sequence[str]) -> None:
        self.cleaned.extend(handles)


def run_benchmark(adapter: CompetitorAdapter, spec: WorkloadSpec) -> dict[str, Any]:
    """Execute `spec.iterations` trials against `adapter` and emit SOSP JSON."""
    spec.validate()
    create_samples_ms: list[float] = []
    pause_samples_ms: list[float] = []
    resume_samples_ms: list[float] = []
    rss_samples: list[int] = []
    disk_samples: list[int] = []
    crash_loss_bytes = 0
    passed = True
    error_message: str | None = None

    for iteration in range(spec.iterations):
        handles: list[str] = []
        try:
            for idx in range(spec.n_instances):
                t0 = time.perf_counter()
                handle = adapter.create(idx, spec)
                create_samples_ms.append((time.perf_counter() - t0) * 1000.0)
                handles.append(handle)

            rss_samples.append(adapter.measure_rss_bytes(handles, spec))

            snapshots: list[tuple[str, str]] = []
            for handle in handles:
                t0 = time.perf_counter()
                save_info = adapter.pause_save(handle, spec)
                pause_samples_ms.append((time.perf_counter() - t0) * 1000.0)
                snapshots.append((handle, str(save_info.get("snapshot_id", handle))))

            disk_samples.append(adapter.measure_disk_delta_bytes(handles, spec))

            for handle, snap_id in snapshots:
                t0 = time.perf_counter()
                adapter.resume_rollback(handle, snap_id, spec)
                resume_samples_ms.append((time.perf_counter() - t0) * 1000.0)

            for handle in handles:
                crash_loss_bytes += adapter.verify_crash_recovery(handle, spec)
        except Exception as exc:
            passed = False
            error_message = f"iteration {iteration} failed: {type(exc).__name__}: {exc}"
            break
        finally:
            if handles:
                adapter.cleanup(handles)

    if crash_loss_bytes > 0:
        passed = False

    total_rss_bytes = max(rss_samples) if rss_samples else 0
    per_instance_rss_bytes = int(round(total_rss_bytes / spec.n_instances)) if total_rss_bytes else 0
    disk_delta_bytes = max(disk_samples) if disk_samples else 0

    result: dict[str, Any] = {
        "schema": EVAL_SCHEMA,
        "system": adapter.system_name,
        "workload": spec.name,
        "n_instances": spec.n_instances,
        "iterations": spec.iterations,
        "spec": asdict(spec),
        "timings_ms": {
            "create": _latency_summary_ms(create_samples_ms),
            "pause_save": _latency_summary_ms(pause_samples_ms),
            "resume_rollback": _latency_summary_ms(resume_samples_ms),
        },
        "per_instance_rss_bytes": per_instance_rss_bytes,
        "total_rss_bytes": total_rss_bytes,
        "disk_delta_bytes": disk_delta_bytes,
        "crash_recovery_loss_bytes": crash_loss_bytes,
        "passed": passed,
    }
    if error_message is not None:
        result["error"] = error_message
    return result


def build_adapter(
    competitor: str,
    *,
    base_url: str = "http://127.0.0.1:8080",
    api_key: str | None = None,
    kernel_path: Path | None = None,
    rootfs_path: Path | None = None,
) -> CompetitorAdapter:
    name_map = {
        "e2b": "E2B",
        "opensandbox": "OpenSandbox",
        "cubesandbox": "CubeSandbox",
    }
    key = competitor.lower()
    if key in name_map:
        return HttpSandboxAdapter(name_map[key], base_url, api_key=api_key)
    if key == "docker-criu":
        return DockerCriuAdapter()
    if key == "firecracker":
        return FirecrackerColdAdapter(kernel_path=kernel_path, rootfs_path=rootfs_path)
    if key == "dry-run":
        return DryRunMockAdapter()
    raise ValueError(f"unknown competitor adapter: {competitor!r}")


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--competitor",
        choices=("e2b", "opensandbox", "cubesandbox", "docker-criu", "firecracker", "dry-run"),
        required=True,
    )
    parser.add_argument("--workload", default="stateful-worker")
    parser.add_argument("--n", type=int, default=1)
    parser.add_argument("--iterations", type=int, default=5)
    parser.add_argument("--memory-mib", type=int, default=128)
    parser.add_argument("--disk-write-mib", type=int, default=4)
    parser.add_argument("--base-url", default="http://127.0.0.1:8080")
    parser.add_argument("--kernel", type=Path, default=None)
    parser.add_argument("--rootfs", type=Path, default=None)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args(argv)

    spec = WorkloadSpec(
        name=args.workload,
        n_instances=args.n,
        iterations=args.iterations,
        memory_mib=args.memory_mib,
        disk_write_mib=args.disk_write_mib,
    )
    adapter = build_adapter(
        args.competitor,
        base_url=args.base_url,
        kernel_path=args.kernel,
        rootfs_path=args.rootfs,
    )
    result = run_benchmark(adapter, spec)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({"system": result["system"], "passed": result["passed"], "output": str(args.output)}))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
