"""Run real same-machine SOSP baseline benchmarks on msra and emit SOSP JSONs.

Baselines measured on msra:
  1. Vanilla Firecracker 1.16.1 (Linux 6.1.176 + Ubuntu envd rootfs) - Full Snapshot
  2. Vanilla Firecracker 1.16.1 (Linux 6.1.176 + Ubuntu envd rootfs) - Diff Snapshot
  3. Docker 29.10.1 (caddy:2-alpine) - In-Memory Freeze (docker pause / unpause)
  4. Docker 29.10.1 (caddy:2-alpine) - Disk Checkpoint (docker commit + docker run)

Also audits CRIU / Docker checkpoint / E2B / OpenSandbox local availability on msra
and records published reference baselines clearly tagged with `source: "published_reference"`.
"""

from __future__ import annotations

import argparse
import ctypes
import http.client
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from typing import Any, Sequence

from .competitor_runner import EVAL_SCHEMA, _latency_summary_ms
from .report import load_benchmark_rows, render_csv, render_latex, render_markdown

DEFAULT_FC_BIN = Path("/var/lib/sp-01a0e1bd/bin/firecracker")
DEFAULT_KERNEL = Path("/var/lib/sp-01a0e1bd/images/vmlinux")
DEFAULT_ROOTFS = Path("/var/lib/sp-01a0e1bd/images/base-ipv4-default.ext4")
DEFAULT_OUTPUT_DIR = Path("/mnt/data2tb/ning/perf-opt/bench-run/results/competitors")
DEFAULT_DOCKER_IMAGE = "caddy:2-alpine"
ENVD_PORT = 49983
GUEST_IP = "172.16.0.2"
HOST_TAP_IP = "172.16.0.1"
GUEST_MAC = "06:00:ac:10:00:02"
CLONE_NEWNET = 0x40000000


class _UnixHTTPConnection(http.client.HTTPConnection):
    """Minimal HTTP-over-Unix-socket client for Firecracker's micro-http API."""

    def __init__(self, socket_path: Path, timeout: float = 30.0) -> None:
        super().__init__("localhost", timeout=timeout)
        self.socket_path = str(socket_path)

    def connect(self) -> None:
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(self.timeout)
        sock.connect(self.socket_path)
        self.sock = sock


def _fc_api(
    sock_path: Path,
    method: str,
    route: str,
    body: dict[str, Any] | None = None,
    timeout: float = 30.0,
) -> tuple[int, Any]:
    conn = _UnixHTTPConnection(sock_path, timeout=timeout)
    try:
        payload = json.dumps(body) if body is not None else None
        headers = {"Content-Type": "application/json"} if payload is not None else {}
        conn.request(method, route, payload, headers)
        resp = conn.getresponse()
        data = resp.read()
        if not (200 <= resp.status < 300):
            msg = data.decode(errors="replace")
            raise RuntimeError(f"Firecracker {method} {route} -> {resp.status}: {msg}")
        return resp.status, (json.loads(data) if data else None)
    finally:
        conn.close()


def _probe_envd_health_in_netns(ns_name: str, timeout: float = 0.25) -> int | None:
    """Switch calling thread's network namespace temporarily to probe guest envd."""
    libc = ctypes.CDLL("libc.so.6", use_errno=True)
    ns_fd = os.open(f"/var/run/netns/{ns_name}", os.O_RDONLY)
    host_ns_fd = os.open("/proc/self/ns/net", os.O_RDONLY)
    try:
        if libc.setns(ns_fd, CLONE_NEWNET) != 0:
            errno = ctypes.get_errno()
            raise OSError(errno, os.strerror(errno))
        try:
            conn = http.client.HTTPConnection(GUEST_IP, ENVD_PORT, timeout=timeout)
            try:
                conn.request("GET", "/health")
                resp = conn.getresponse()
                resp.read()
                return resp.status
            finally:
                conn.close()
        except OSError:
            return None
        except http.client.HTTPException:
            return None
        finally:
            if libc.setns(host_ns_fd, CLONE_NEWNET) != 0:
                errno = ctypes.get_errno()
                raise OSError(errno, os.strerror(errno))
    finally:
        os.close(ns_fd)
        os.close(host_ns_fd)


def _wait_for_envd_health(
    ns_name: str,
    proc: subprocess.Popen[bytes] | None = None,
    timeout_seconds: float = 20.0,
) -> int:
    deadline = time.monotonic() + timeout_seconds
    while time.monotonic() < deadline:
        if proc is not None and proc.poll() is not None:
            raise RuntimeError(f"Firecracker exited early with code {proc.returncode}")
        status = _probe_envd_health_in_netns(ns_name, timeout=0.2)
        if status in (200, 204):
            return status
        time.sleep(0.005)
    raise TimeoutError(f"Timed out waiting for envd /health in netns {ns_name}")


def _setup_isolated_tap_netns(ns_name: str) -> None:
    subprocess.run(["/usr/bin/ip", "netns", "add", ns_name], check=True)
    subprocess.run(["/usr/bin/ip", "netns", "exec", ns_name, "/usr/bin/ip", "link", "set", "lo", "up"], check=True)
    subprocess.run(
        ["/usr/bin/ip", "netns", "exec", ns_name, "/usr/bin/ip", "tuntap", "add", "dev", "tap0", "mode", "tap"],
        check=True,
    )
    subprocess.run(
        ["/usr/bin/ip", "netns", "exec", ns_name, "/usr/bin/ip", "addr", "add", f"{HOST_TAP_IP}/30", "dev", "tap0"],
        check=True,
    )
    subprocess.run(["/usr/bin/ip", "netns", "exec", ns_name, "/usr/bin/ip", "link", "set", "tap0", "up"], check=True)


def _delete_netns(ns_name: str) -> None:
    subprocess.run(["/usr/bin/ip", "netns", "delete", ns_name], capture_output=True, check=False)


def _read_proc_smaps_bytes(pid: int) -> tuple[int, int]:
    """Return (rss_bytes, pss_bytes) from /proc/<pid>/smaps_rollup."""
    smaps = Path(f"/proc/{pid}/smaps_rollup")
    rss_bytes = 0
    pss_bytes = 0
    if smaps.exists():
        for line in smaps.read_text(encoding="utf-8", errors="replace").splitlines():
            if line.startswith("Rss:"):
                rss_bytes = int(line.split()[1]) * 1024
            elif line.startswith("Pss:"):
                pss_bytes = int(line.split()[1]) * 1024
    return rss_bytes, pss_bytes


def _clone_file_cow(src: Path, dst: Path) -> str:
    res = subprocess.run(["cp", "--reflink=always", str(src), str(dst)], capture_output=True, text=True)
    if res.returncode == 0:
        return "reflink"
    shutil.copyfile(src, dst)
    return "copyfile"


def _merge_sparse_diff_raw(base_path: Path, diff_path: Path) -> int:
    """Merge sparse SEEK_DATA extents from diff_path onto base_path using unbuffered pread/pwrite."""
    size = diff_path.stat().st_size
    written = 0
    diff_fd = os.open(diff_path, os.O_RDONLY)
    base_fd = os.open(base_path, os.O_RDWR)
    try:
        pos = 0
        while pos < size:
            try:
                data_off = os.lseek(diff_fd, pos, os.SEEK_DATA)
            except OSError:
                break
            try:
                hole_off = os.lseek(diff_fd, data_off, os.SEEK_HOLE)
            except OSError:
                hole_off = size
            length = hole_off - data_off
            if length > 0:
                offset = data_off
                rem = length
                while rem > 0:
                    chunk = os.pread(diff_fd, min(rem, 1024 * 1024), offset)
                    if not chunk:
                        break
                    os.pwrite(base_fd, chunk, offset)
                    offset += len(chunk)
                    rem -= len(chunk)
                    written += len(chunk)
            pos = hole_off
        os.fsync(base_fd)
    finally:
        os.close(diff_fd)
        os.close(base_fd)
    return written


def _stop_proc(proc: subprocess.Popen[bytes] | None) -> None:
    if proc is None:
        return
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)


def run_firecracker_baseline(
    *,
    snapshot_mode: str,
    iterations: int,
    memory_mib: int,
    work_parent: Path,
    fc_bin: Path = DEFAULT_FC_BIN,
    kernel_path: Path = DEFAULT_KERNEL,
    rootfs_path: Path = DEFAULT_ROOTFS,
) -> dict[str, Any]:
    """Measure Vanilla Firecracker 1.16.1 boot, Full/Diff snapshot, and snapshot load resume."""
    if snapshot_mode not in ("Full", "Diff"):
        raise ValueError(f"unsupported snapshot_mode: {snapshot_mode!r}")

    create_ms: list[float] = []
    pause_ms: list[float] = []
    resume_ms: list[float] = []
    rss_samples: list[int] = []
    pss_samples: list[int] = []
    disk_samples: list[int] = []
    merge_ms_samples: list[float] = []
    load_ms_samples: list[float] = []
    reflink_ms_samples: list[float] = []
    clone_modes: set[str] = set()
    crash_loss_bytes = 0
    passed = True
    error_message: str | None = None

    stage_dir = Path(tempfile.mkdtemp(prefix=f"sosp-fc-{snapshot_mode.lower()}-", dir=str(work_parent)))
    try:
        staged_rootfs = stage_dir / "base-rootfs.ext4"
        shutil.copyfile(rootfs_path, staged_rootfs)

        for idx in range(iterations):
            ns_name = f"sp-eval-fc-{os.getpid()}-{snapshot_mode[0].lower()}{idx}"
            iter_dir = stage_dir / f"iter-{idx}"
            iter_dir.mkdir(mode=0o755, parents=True, exist_ok=True)
            proc1: subprocess.Popen[bytes] | None = None
            proc2: subprocess.Popen[bytes] | None = None
            try:
                _setup_isolated_tap_netns(ns_name)
                rootfs_copy = iter_dir / "rootfs.ext4"
                cfg_path = iter_dir / "vm.json"
                sock1 = iter_dir / "api1.sock"
                sock2 = iter_dir / "api2.sock"

                t_c0 = time.perf_counter()
                t_ref0 = time.perf_counter()
                clone_modes.add(_clone_file_cow(staged_rootfs, rootfs_copy))
                reflink_ms_samples.append((time.perf_counter() - t_ref0) * 1000.0)
                cfg_path.write_text(
                    json.dumps(
                        {
                            "boot-source": {
                                "kernel_image_path": str(kernel_path),
                                "boot_args": "console=ttyS0 reboot=k panic=1 pci=off",
                            },
                            "drives": [
                                {
                                    "drive_id": "rootfs",
                                    "path_on_host": str(rootfs_copy),
                                    "is_root_device": True,
                                    "is_read_only": False,
                                }
                            ],
                            "network-interfaces": [
                                {
                                    "iface_id": "eth0",
                                    "host_dev_name": "tap0",
                                    "guest_mac": GUEST_MAC,
                                }
                            ],
                            "machine-config": {
                                "vcpu_count": 1,
                                "mem_size_mib": memory_mib,
                                "track_dirty_pages": snapshot_mode == "Diff",
                            },
                        }
                    ),
                    encoding="utf-8",
                )
                proc1 = subprocess.Popen(
                    ["/usr/bin/ip", "netns", "exec", ns_name, str(fc_bin), "--api-sock", str(sock1), "--config-file", str(cfg_path)],
                    cwd=iter_dir,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    start_new_session=True,
                )
                _wait_for_envd_health(ns_name, proc1, timeout_seconds=20.0)
                create_ms.append((time.perf_counter() - t_c0) * 1000.0)

                rss, pss = _read_proc_smaps_bytes(proc1.pid)
                rss_samples.append(rss)
                pss_samples.append(pss)

                state_full = iter_dir / "state.full"
                mem_full = iter_dir / "mem.full"

                if snapshot_mode == "Full":
                    t_p0 = time.perf_counter()
                    _fc_api(sock1, "PATCH", "/vm", {"state": "Paused"})
                    _fc_api(
                        sock1,
                        "PUT",
                        "/snapshot/create",
                        {
                            "snapshot_type": "Full",
                            "snapshot_path": str(state_full),
                            "mem_file_path": str(mem_full),
                        },
                    )
                    pause_ms.append((time.perf_counter() - t_p0) * 1000.0)
                    disk_bytes = state_full.stat().st_blocks * 512 + mem_full.stat().st_blocks * 512
                    disk_samples.append(disk_bytes)
                    load_state = state_full
                else:
                    # Establish initial full baseline before measuring incremental Diff snapshot.
                    _fc_api(sock1, "PATCH", "/vm", {"state": "Paused"})
                    _fc_api(
                        sock1,
                        "PUT",
                        "/snapshot/create",
                        {
                            "snapshot_type": "Full",
                            "snapshot_path": str(state_full),
                            "mem_file_path": str(mem_full),
                        },
                    )
                    _fc_api(sock1, "PATCH", "/vm", {"state": "Resumed"})
                    time.sleep(0.15)
                    _probe_envd_health_in_netns(ns_name, timeout=1.0)

                    state_diff = iter_dir / "state.diff"
                    mem_diff = iter_dir / "mem.diff"
                    t_p0 = time.perf_counter()
                    _fc_api(sock1, "PATCH", "/vm", {"state": "Paused"})
                    _fc_api(
                        sock1,
                        "PUT",
                        "/snapshot/create",
                        {
                            "snapshot_type": "Diff",
                            "snapshot_path": str(state_diff),
                            "mem_file_path": str(mem_diff),
                        },
                    )
                    pause_ms.append((time.perf_counter() - t_p0) * 1000.0)
                    disk_bytes = state_diff.stat().st_blocks * 512 + mem_diff.stat().st_blocks * 512
                    disk_samples.append(disk_bytes)
                    load_state = state_diff

                _stop_proc(proc1)
                proc1 = None

                t_r0 = time.perf_counter()
                if snapshot_mode == "Diff":
                    t_m0 = time.perf_counter()
                    _merge_sparse_diff_raw(mem_full, iter_dir / "mem.diff")
                    merge_ms_samples.append((time.perf_counter() - t_m0) * 1000.0)

                t_l0 = time.perf_counter()
                proc2 = subprocess.Popen(
                    ["/usr/bin/ip", "netns", "exec", ns_name, str(fc_bin), "--api-sock", str(sock2)],
                    cwd=iter_dir,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    start_new_session=True,
                )
                deadline = time.monotonic() + 10.0
                while not sock2.exists():
                    if proc2.poll() is not None or time.monotonic() >= deadline:
                        raise RuntimeError("Restored Firecracker failed to create api.sock")
                    time.sleep(0.002)
                _fc_api(
                    sock2,
                    "PUT",
                    "/snapshot/load",
                    {
                        "snapshot_path": str(load_state),
                        "mem_backend": {"backend_type": "File", "backend_path": str(mem_full)},
                        "resume_vm": True,
                    },
                )
                status = _wait_for_envd_health(ns_name, proc2, timeout_seconds=10.0)
                t_load_end = time.perf_counter()
                load_ms_samples.append((t_load_end - t_l0) * 1000.0)
                resume_ms.append((t_load_end - t_r0) * 1000.0)
                if status not in (200, 204):
                    crash_loss_bytes += 4096
                    passed = False
            except Exception as exc:
                passed = False
                error_message = f"iteration {idx} failed: {type(exc).__name__}: {exc}"
                break
            finally:
                _stop_proc(proc1)
                _stop_proc(proc2)
                _delete_netns(ns_name)
                shutil.rmtree(iter_dir, ignore_errors=True)
    finally:
        shutil.rmtree(stage_dir, ignore_errors=True)

    rss_max = max(rss_samples) if rss_samples else 0
    disk_max = max(disk_samples) if disk_samples else 0
    fc_ver = subprocess.run([str(fc_bin), "--version"], capture_output=True, text=True).stdout.splitlines()[0].strip()

    result: dict[str, Any] = {
        "schema": EVAL_SCHEMA,
        "source": "measured_same_machine",
        "system": f"Firecracker 1.16.1 ({snapshot_mode} Snapshot)",
        "workload": f"linux6.1-envd-{memory_mib}m",
        "n_instances": 1,
        "iterations": iterations,
        "spec": {
            "name": f"linux6.1-envd-{memory_mib}m",
            "n_instances": 1,
            "iterations": iterations,
            "memory_mib": memory_mib,
            "snapshot_mode": snapshot_mode,
        },
        "timings_ms": {
            "create": _latency_summary_ms(create_ms),
            "pause_save": _latency_summary_ms(pause_ms),
            "resume_rollback": _latency_summary_ms(resume_ms),
        },
        "per_instance_rss_bytes": rss_max,
        "total_rss_bytes": rss_max,
        "disk_delta_bytes": disk_max,
        "crash_recovery_loss_bytes": crash_loss_bytes,
        "passed": passed,
        "notes": (
            f"{fc_ver}, clone={','.join(sorted(clone_modes))}, "
            f"pss_max_mib={(max(pss_samples) / (1024 * 1024)):.2f}" if pss_samples else fc_ver
        ),
        "details": {
            "firecracker_version": fc_ver,
            "kernel": str(kernel_path),
            "rootfs": str(rootfs_path),
            "work_parent": str(work_parent),
            "reflink_ms": _latency_summary_ms(reflink_ms_samples),
            "snapshot_load_only_ms": _latency_summary_ms(load_ms_samples),
            "diff_merge_ms": _latency_summary_ms(merge_ms_samples) if merge_ms_samples else None,
            "vmm_pss_max_bytes": max(pss_samples) if pss_samples else 0,
        },
    }
    if error_message is not None:
        result["error"] = error_message
    return result


def _parse_docker_size_bytes(raw_size: str) -> int:
    """Parse the RW layer size token from `docker ps -a --size --format {{.Size}}`."""
    if not raw_size:
        return 0
    token = raw_size.strip().split()[0]
    for suffix, mult in (("GB", 1000**3), ("MB", 1000**2), ("kB", 1000), ("B", 1)):
        if token.endswith(suffix):
            return int(float(token[: -len(suffix)]) * mult)
    return 0


def _docker_cgroup_memory_bytes(cid: str) -> int:
    """Read container memory.current from cgroup v2 systemd scope (with stats fallback)."""
    candidates = [
        Path(f"/sys/fs/cgroup/system.slice/docker-{cid}.scope/memory.current"),
        Path(f"/sys/fs/cgroup/docker/{cid}/memory.current"),
    ]
    for p in candidates:
        if p.exists():
            return int(p.read_text(encoding="utf-8").strip())
    pid_raw = subprocess.check_output(["docker", "inspect", "-f", "{{.State.Pid}}", cid], text=True).strip()
    pid = int(pid_raw) if pid_raw.isdigit() else 0
    if pid > 0:
        cg_file = Path(f"/proc/{pid}/cgroup")
        if cg_file.exists():
            for line in cg_file.read_text(encoding="utf-8").splitlines():
                rel = line.split(":")[-1].lstrip("/")
                mem_cur = Path("/sys/fs/cgroup") / rel / "memory.current"
                if mem_cur.exists():
                    return int(mem_cur.read_text(encoding="utf-8").strip())
    return 0


def run_docker_baseline(
    *,
    mode: str,
    iterations: int,
    disk_write_mib: int,
    image: str = DEFAULT_DOCKER_IMAGE,
) -> dict[str, Any]:
    """Measure Docker Engine baseline (`pause` freeze or `commit` disk checkpoint)."""
    if mode not in ("pause", "commit"):
        raise ValueError(f"unsupported Docker mode: {mode!r}")

    create_ms: list[float] = []
    pause_ms: list[float] = []
    resume_ms: list[float] = []
    rss_samples: list[int] = []
    disk_samples: list[int] = []
    crash_loss_bytes = 0
    passed = True
    error_message: str | None = None
    expected_work_bytes = disk_write_mib * 1024 * 1024

    for idx in range(iterations):
        cid: str | None = None
        cid2: str | None = None
        tag = f"sosp-eval-ckpt-{os.getpid()}-{idx}-{int(time.time() * 1000)}"
        try:
            t_c0 = time.perf_counter()
            cid = subprocess.check_output(
                [
                    "docker",
                    "run",
                    "-d",
                    "--entrypoint",
                    "sh",
                    image,
                    "-c",
                    (
                        f"dd if=/dev/zero of=/tmp/work.bin bs=1M count={disk_write_mib} 2>/dev/null; "
                        "printf PROBE_OK > /tmp/probe.bin; sync; sleep 3600"
                    ),
                ],
                text=True,
                timeout=60,
            ).strip()
            deadline = time.monotonic() + 30.0
            while time.monotonic() < deadline:
                res = subprocess.run(["docker", "exec", cid, "cat", "/tmp/probe.bin"], capture_output=True, text=True)
                if res.returncode == 0 and res.stdout == "PROBE_OK":
                    break
                time.sleep(0.01)
            else:
                raise TimeoutError("Docker container probe did not become ready")
            create_ms.append((time.perf_counter() - t_c0) * 1000.0)

            rss_samples.append(_docker_cgroup_memory_bytes(cid))
            size_raw = subprocess.check_output(
                ["docker", "ps", "-a", "--filter", f"id={cid}", "--size", "--format", "{{.Size}}"],
                text=True,
                timeout=30,
            ).strip()
            disk_samples.append(_parse_docker_size_bytes(size_raw))

            if mode == "pause":
                t_p0 = time.perf_counter()
                subprocess.run(["docker", "pause", cid], check=True, capture_output=True, timeout=30)
                pause_ms.append((time.perf_counter() - t_p0) * 1000.0)

                t_r0 = time.perf_counter()
                subprocess.run(["docker", "unpause", cid], check=True, capture_output=True, timeout=30)
                out = subprocess.check_output(
                    ["docker", "exec", cid, "sh", "-c", "cat /tmp/probe.bin && stat -c %s /tmp/work.bin"],
                    text=True,
                    timeout=30,
                )
                resume_ms.append((time.perf_counter() - t_r0) * 1000.0)
                target_check = out
            else:
                t_p0 = time.perf_counter()
                subprocess.run(["docker", "commit", cid, tag], check=True, capture_output=True, timeout=60)
                pause_ms.append((time.perf_counter() - t_p0) * 1000.0)

                subprocess.run(["docker", "rm", "-f", cid], check=True, capture_output=True, timeout=30)
                cid = None

                t_r0 = time.perf_counter()
                cid2 = subprocess.check_output(
                    ["docker", "run", "-d", "--entrypoint", "sh", tag, "-c", "sleep 3600"],
                    text=True,
                    timeout=60,
                ).strip()
                out = subprocess.check_output(
                    ["docker", "exec", cid2, "sh", "-c", "cat /tmp/probe.bin && stat -c %s /tmp/work.bin"],
                    text=True,
                    timeout=30,
                )
                resume_ms.append((time.perf_counter() - t_r0) * 1000.0)
                target_check = out

            if "PROBE_OK" not in target_check or str(expected_work_bytes) not in target_check:
                crash_loss_bytes += expected_work_bytes
                passed = False
        except Exception as exc:
            passed = False
            error_message = f"iteration {idx} failed: {type(exc).__name__}: {exc}"
            break
        finally:
            if cid2:
                subprocess.run(["docker", "rm", "-f", cid2], capture_output=True)
            if cid:
                subprocess.run(["docker", "rm", "-f", cid], capture_output=True)
            if mode == "commit":
                subprocess.run(["docker", "rmi", "-f", tag], capture_output=True)

    docker_ver = subprocess.run(
        ["docker", "version", "--format", "{{.Server.Version}}"],
        capture_output=True,
        text=True,
    ).stdout.strip()
    rss_max = max(rss_samples) if rss_samples else 0
    disk_max = max(disk_samples) if disk_samples else 0
    label = "Docker Pause (In-Memory)" if mode == "pause" else "Docker Commit (Disk Checkpoint)"

    result: dict[str, Any] = {
        "schema": EVAL_SCHEMA,
        "source": "measured_same_machine",
        "system": f"{label}",
        "workload": f"container-{image}-{disk_write_mib}m",
        "n_instances": 1,
        "iterations": iterations,
        "spec": {
            "name": f"container-{image}-{disk_write_mib}m",
            "n_instances": 1,
            "iterations": iterations,
            "disk_write_mib": disk_write_mib,
            "image": image,
            "mode": mode,
        },
        "timings_ms": {
            "create": _latency_summary_ms(create_ms),
            "pause_save": _latency_summary_ms(pause_ms),
            "resume_rollback": _latency_summary_ms(resume_ms),
        },
        "per_instance_rss_bytes": rss_max,
        "total_rss_bytes": rss_max,
        "disk_delta_bytes": disk_max,
        "crash_recovery_loss_bytes": crash_loss_bytes,
        "passed": passed,
        "notes": f"docker={docker_ver}, image={image}, cgroup_v2=memory.current, criu_installed=False",
    }
    if error_message is not None:
        result["error"] = error_message
    return result


def audit_host_capabilities(
    fc_bin: Path = DEFAULT_FC_BIN,
    kernel_path: Path = DEFAULT_KERNEL,
    rootfs_path: Path = DEFAULT_ROOTFS,
) -> dict[str, Any]:
    """Inspect host runtimes without mutating any system services."""
    criu_path = shutil.which("criu")
    docker_info = subprocess.run(
        ["docker", "info", "--format", "{{.ServerVersion}}|{{.Driver}}|{{.CgroupDriver}}|{{.CgroupVersion}}|{{.ExperimentalBuild}}"],
        capture_output=True,
        text=True,
    )
    fc_ver = subprocess.run([str(fc_bin), "--version"], capture_output=True, text=True)
    docker_images = subprocess.run(["docker", "images", "--format", "{{.Repository}}:{{.Tag}} ({{.Size}})"], capture_output=True, text=True)

    return {
        "firecracker": {
            "binary": str(fc_bin),
            "exists": fc_bin.exists(),
            "version": fc_ver.stdout.splitlines()[0].strip() if fc_ver.returncode == 0 and fc_ver.stdout else None,
            "kernel": str(kernel_path),
            "rootfs": str(rootfs_path),
        },
        "docker": {
            "installed": shutil.which("docker") is not None,
            "info": docker_info.stdout.strip() if docker_info.returncode == 0 else docker_info.stderr.strip(),
            "local_images": [line for line in docker_images.stdout.splitlines() if line.strip()],
            "criu_path": criu_path,
            "criu_installed": criu_path is not None,
            "docker_checkpoint_supported": False if criu_path is None else True,
        },
        "e2b_local": {
            "installed_control_plane": False,
            "found_paths": ["/mnt/data2tb/e2b-local.7m3Dr9mq (stopped Ubuntu cloudimg QEMU harness, not E2B control plane)"],
            "runnable_without_cloud_keys": False,
        },
        "opensandbox_local": {
            "installed": shutil.which("opensandbox") is not None,
            "runnable_locally": False,
            "reason": "Neither opensandbox daemon/CLI nor Kubernetes Fastlet runtime images are installed on msra",
        },
    }


def build_published_reference_payloads() -> list[dict[str, Any]]:
    """Return clearly-tagged published reference specs when local runtimes are absent."""
    e2b_ref = {
        "schema": EVAL_SCHEMA,
        "source": "published_reference",
        "system": "E2B (Published Ref.)",
        "workload": "cloud-firecracker-1g-ref",
        "n_instances": 1,
        "iterations": 0,
        "timings_ms": {
            "create": {"p50": 150.0, "p95": None, "values": []},
            "pause_save": {"p50": 4000.0, "p95": None, "values": []},
            "resume_rollback": {"p50": 1000.0, "p95": None, "values": []},
        },
        "per_instance_rss_bytes": None,
        "total_rss_bytes": None,
        "disk_delta_bytes": None,
        "crash_recovery_loss_bytes": None,
        "passed": True,
        "notes": (
            "Published reference (not measured locally on msra): E2B Firecracker template restore ~150ms, "
            "pause ~4s/GiB RAM serialization, SDK end-to-end resume ~1s via userfaultfd lazy paging."
        ),
        "reference": {
            "citation": "E2B Docs / Architecture & Independent Benchmarks (Firecracker + userfaultfd)",
            "local_status": "No local E2B control plane installed on msra; cloud API key not used",
        },
    }

    opensandbox_ref = {
        "schema": EVAL_SCHEMA,
        "source": "published_reference",
        "system": "OpenSandbox Fastlet (Published Ref.)",
        "workload": "k8s-microvm-2g-ref",
        "n_instances": 1,
        "iterations": 0,
        "timings_ms": {
            "create": {"p50": 76.0, "p95": None, "values": []},
            "pause_save": {"p50": None, "p95": None, "values": []},
            "resume_rollback": {"p50": None, "p95": None, "values": []},
        },
        "per_instance_rss_bytes": int(10.2 * 1024 * 1024),
        "total_rss_bytes": int(10.2 * 1024 * 1024),
        "disk_delta_bytes": None,
        "crash_recovery_loss_bytes": None,
        "passed": True,
        "notes": (
            "Published reference (not measured locally on msra): Alibaba OpenSandbox Fast-Sandbox K8s/ACK "
            "evaluation reports 65.3ms API-ack / 76.0ms first-guest-ping serial create P50, 10.2 MiB Firecracker PSS."
        ),
        "reference": {
            "citation": "alibaba/OpenSandbox Fast-Sandbox ACK evaluation",
            "local_status": "Not installed on msra (no opensandbox binary or Kubernetes Fastlet cluster)",
        },
    }
    return [e2b_ref, opensandbox_ref]


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--iterations", type=int, default=5)
    parser.add_argument("--memory-mib", type=int, default=128)
    parser.add_argument("--disk-write-mib", type=int, default=4)
    parser.add_argument("--docker-image", default=DEFAULT_DOCKER_IMAGE)
    parser.add_argument("--work-dir", type=Path, default=Path("/e2"))
    parser.add_argument("--output-dir", type=Path, default=DEFAULT_OUTPUT_DIR)
    parser.add_argument("--skip-firecracker", action="store_true")
    parser.add_argument("--skip-docker", action="store_true")
    parser.add_argument("--skip-references", action="store_true")
    parser.add_argument("--report-dir", type=Path, default=None)
    args = parser.parse_args(argv)

    args.output_dir.mkdir(parents=True, exist_ok=True)
    audit = audit_host_capabilities()
    (args.output_dir / "host_audit.json").write_text(json.dumps(audit, indent=2) + "\n", encoding="utf-8")

    generated: list[Path] = []

    if not args.skip_firecracker:
        fc_full = run_firecracker_baseline(
            snapshot_mode="Full",
            iterations=args.iterations,
            memory_mib=args.memory_mib,
            work_parent=args.work_dir,
        )
        p_full = args.output_dir / "firecracker_full.json"
        p_full.write_text(json.dumps(fc_full, indent=2) + "\n", encoding="utf-8")
        generated.append(p_full)

        fc_diff = run_firecracker_baseline(
            snapshot_mode="Diff",
            iterations=args.iterations,
            memory_mib=args.memory_mib,
            work_parent=args.work_dir,
        )
        p_diff = args.output_dir / "firecracker_diff.json"
        p_diff.write_text(json.dumps(fc_diff, indent=2) + "\n", encoding="utf-8")
        generated.append(p_diff)

    if not args.skip_docker:
        dk_pause = run_docker_baseline(
            mode="pause",
            iterations=args.iterations,
            disk_write_mib=args.disk_write_mib,
            image=args.docker_image,
        )
        p_pause = args.output_dir / "docker_pause.json"
        p_pause.write_text(json.dumps(dk_pause, indent=2) + "\n", encoding="utf-8")
        generated.append(p_pause)

        dk_commit = run_docker_baseline(
            mode="commit",
            iterations=args.iterations,
            disk_write_mib=args.disk_write_mib,
            image=args.docker_image,
        )
        p_commit = args.output_dir / "docker_commit.json"
        p_commit.write_text(json.dumps(dk_commit, indent=2) + "\n", encoding="utf-8")
        generated.append(p_commit)

    if not args.skip_references:
        ref_names = ("e2b_published_reference.json", "opensandbox_published_reference.json")
        for fname, payload in zip(ref_names, build_published_reference_payloads()):
            p_ref = args.output_dir / fname
            p_ref.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
            generated.append(p_ref)

    if generated:
        rows = load_benchmark_rows(generated)
        report_dir = args.report_dir or args.output_dir
        report_dir.mkdir(parents=True, exist_ok=True)
        (report_dir / "competitors.md").write_text(render_markdown(rows), encoding="utf-8")
        (report_dir / "competitors.csv").write_text(render_csv(rows), encoding="utf-8")
        (report_dir / "competitors.tex").write_text(render_latex(rows), encoding="utf-8")
        print(render_markdown(rows))

    return 0


if __name__ == "__main__":
    sys.exit(main())
