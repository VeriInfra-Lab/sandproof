#!/usr/bin/env python3
"""Live KVM benchmark for M2 Mode 1: TemplateSnapshotCreate + File lazy vs UFFD + Cycle-0 Diff Pause.

Measures on real Firecracker 1.16.1 + Jailer + /dev/kvm + XFS:
  1. Cold Boot Create (jailer + XFS ficlone rootfs/vmlinux + InstanceStart -> envd ready)
  2. TemplateSnapshotCreate (File lazy POSIX_FADV_RANDOM + XFS ficlone + syncfs)
     + 4 MiB guest RAM dirty + Cycle-0 Diff Pause + File lazy Resume + 0-byte loss check
  3. TemplateSnapshotCreate (MemBackend::Uffd demand-paging + XFS ficlone + syncfs)
     + 4 MiB guest RAM dirty + Cycle-0 Diff Pause + UFFD lazy Resume + 0-byte loss check

Outputs `sandproof-sosp-eval-v1` JSON files into `--output-dir`.
"""

from __future__ import annotations

import argparse
import ctypes
import fcntl
import hashlib
import http.client
import json
import math
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))
from uffd_pager import UffdPagerSession

EVAL_SCHEMA = "sandproof-sosp-eval-v1"
DEFAULT_FC_BIN = Path("/var/lib/sp-01a0e1bd/bin/firecracker")
DEFAULT_JAILER_BIN = Path("/var/lib/sp-01a0e1bd/bin/jailer")
DEFAULT_KERNEL = Path("/var/lib/sp-01a0e1bd/images/vmlinux")
DEFAULT_ROOTFS = Path("/var/lib/sp-01a0e1bd/images/base-ipv4-default.ext4")
DEFAULT_OUTPUT_DIR = Path("/mnt/data2tb/ning/perf-opt/bench-run/results/m4-template-uffd")

ENVD_PORT = 49983
GUEST_IP = "172.16.0.2"
HOST_TAP_IP = "172.16.0.1"
GUEST_MAC = "06:00:ac:10:00:02"
CLONE_NEWNET = 0x40000000
FICLONE = (1 << 30) | (4 << 16) | (0x94 << 8) | 9  # _IOW(0x94, 9, int)

ENVD_TOKEN = "sandproof-bench-token"
ENVD_TOKEN_SHA512 = hashlib.sha512(ENVD_TOKEN.encode("utf-8")).hexdigest()

_LIBC = ctypes.CDLL("libc.so.6", use_errno=True)


def _percentile_nearest_rank(values: list[float], pct: float) -> float | None:
    if not values:
        return None
    ordered = sorted(values)
    idx = max(0, min(len(ordered) - 1, math.ceil((pct / 100.0) * len(ordered)) - 1))
    return round(ordered[idx], 3)


def _latency_summary(values: list[float]) -> dict[str, Any]:
    return {
        "values": [round(v, 3) for v in values],
        "p50_ms": _percentile_nearest_rank(values, 50.0),
        "p95_ms": _percentile_nearest_rank(values, 95.0),
        "min_ms": round(min(values), 3) if values else None,
        "max_ms": round(max(values), 3) if values else None,
    }


def _ficlone(src: Path, dst: Path, mode: int, uid: int, gid: int) -> None:
    sfd = os.open(src, os.O_RDONLY)
    try:
        dfd = os.open(dst, os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
        try:
            fcntl.ioctl(dfd, FICLONE, sfd)
            os.fchown(dfd, uid, gid)
            os.fchmod(dfd, mode)
        finally:
            os.close(dfd)
    finally:
        os.close(sfd)


def _syncfs_dir(path: Path) -> None:
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        if _LIBC.syncfs(fd) != 0:
            err = ctypes.get_errno()
            raise OSError(err, os.strerror(err))
    finally:
        os.close(fd)


class _UnixHTTPConnection(http.client.HTTPConnection):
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
) -> Any:
    conn = _UnixHTTPConnection(sock_path, timeout=timeout)
    try:
        payload = json.dumps(body) if body is not None else None
        headers = {"Content-Type": "application/json"} if payload is not None else {}
        conn.request(method, route, payload, headers)
        resp = conn.getresponse()
        data = resp.read()
        if not (200 <= resp.status < 300):
            raise RuntimeError(f"Firecracker {method} {route} -> {resp.status}: {data.decode(errors='replace')}")
        return json.loads(data) if data else None
    finally:
        conn.close()


def _in_netns(ns_name: str, fn: Any) -> Any:
    ns_fd = os.open(f"/var/run/netns/{ns_name}", os.O_RDONLY)
    host_ns_fd = os.open("/proc/self/ns/net", os.O_RDONLY)
    if _LIBC.setns(ns_fd, CLONE_NEWNET) != 0:
        err = ctypes.get_errno()
        os.close(ns_fd)
        os.close(host_ns_fd)
        raise OSError(err, os.strerror(err))
    try:
        return fn()
    finally:
        if _LIBC.setns(host_ns_fd, CLONE_NEWNET) != 0:
            err = ctypes.get_errno()
            os.close(ns_fd)
            os.close(host_ns_fd)
            raise OSError(err, os.strerror(err))
        os.close(ns_fd)
        os.close(host_ns_fd)


def _probe_envd_health(ns_name: str) -> int | None:
    def _do() -> int | None:
        conn = http.client.HTTPConnection(GUEST_IP, ENVD_PORT, timeout=0.2)
        try:
            conn.request("GET", "/health")
            resp = conn.getresponse()
            resp.read()
            return resp.status
        except (OSError, http.client.HTTPException):
            return None
        finally:
            conn.close()

    return _in_netns(ns_name, _do)


def _wait_envd_ready(ns_name: str, proc: subprocess.Popen[bytes], timeout_s: float = 20.0) -> None:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            stderr = proc.stderr.read().decode(errors="replace") if proc.stderr else ""
            raise RuntimeError(f"Firecracker exited early ({proc.returncode}): {stderr}")
        if _probe_envd_health(ns_name) in (200, 204):
            return
        time.sleep(0.002)
    raise TimeoutError(f"Timed out waiting for envd /health in netns {ns_name}")


def _envd_init_and_dirty_ram(ns_name: str, dirty_bytes: int, guest_path: str) -> bytes:
    """Authenticate with guest envd and write deterministic `dirty_bytes` into tmpfs (/dev/shm)."""
    pattern = (b"SANDPROOF-M2-DIRTY-PAGE-CHECK-01" * ((dirty_bytes // 32) + 1))[:dirty_bytes]

    def _do() -> None:
        conn = http.client.HTTPConnection(GUEST_IP, ENVD_PORT, timeout=15.0)
        try:
            conn.request("POST", "/init", json.dumps({"accessToken": ENVD_TOKEN}), {"Content-Type": "application/json"})
            r1 = conn.getresponse()
            r1.read()
            if r1.status not in (200, 204):
                raise RuntimeError(f"envd /init failed: {r1.status}")

            boundary = "----SandproofDirtyPayload"
            body = (
                f"--{boundary}\r\n"
                'Content-Disposition: form-data; name="file"; filename="dirty.bin"\r\n'
                "Content-Type: application/octet-stream\r\n\r\n"
            ).encode("utf-8") + pattern + f"\r\n--{boundary}--\r\n".encode("utf-8")
            conn.request(
                "POST",
                f"/files?path={guest_path}&username=root",
                body,
                {
                    "X-Access-Token": ENVD_TOKEN,
                    "Content-Type": f"multipart/form-data; boundary={boundary}",
                },
            )
            r2 = conn.getresponse()
            b2 = r2.read()
            if r2.status != 200:
                raise RuntimeError(f"envd POST /files failed: {r2.status} {b2.decode(errors='replace')}")
        finally:
            conn.close()

    _in_netns(ns_name, _do)
    return pattern


def _envd_verify_file(ns_name: str, guest_path: str, expected: bytes) -> int:
    """Return number of mismatched/lost bytes (0 means exact integrity)."""
    def _do() -> bytes:
        conn = http.client.HTTPConnection(GUEST_IP, ENVD_PORT, timeout=15.0)
        try:
            conn.request("GET", f"/files?path={guest_path}&username=root", headers={"X-Access-Token": ENVD_TOKEN})
            r = conn.getresponse()
            data = r.read()
            if r.status != 200:
                raise RuntimeError(f"envd GET /files failed: {r.status} {data.decode(errors='replace')}")
            return data
        finally:
            conn.close()

    actual = _in_netns(ns_name, _do)
    if actual == expected:
        return 0
    return abs(len(expected) - len(actual)) + sum(a != b for a, b in zip(expected, actual))


def _setup_netns(ns_name: str) -> None:
    subprocess.run(["/usr/bin/ip", "netns", "add", ns_name], check=True)
    subprocess.run(["/usr/bin/ip", "netns", "exec", ns_name, "/usr/bin/ip", "link", "set", "lo", "up"], check=True)
    subprocess.run(["/usr/bin/ip", "netns", "exec", ns_name, "/usr/bin/ip", "tuntap", "add", "dev", "tap0", "mode", "tap"], check=True)
    subprocess.run(["/usr/bin/ip", "netns", "exec", ns_name, "/usr/bin/ip", "addr", "add", f"{HOST_TAP_IP}/30", "dev", "tap0"], check=True)
    subprocess.run(["/usr/bin/ip", "netns", "exec", ns_name, "/usr/bin/ip", "link", "set", "tap0", "up"], check=True)


def _delete_netns(ns_name: str) -> None:
    subprocess.run(["/usr/bin/ip", "netns", "delete", ns_name], capture_output=True, check=False)


def _read_smaps_rss_pss(pid: int) -> tuple[int, int]:
    rss = pss = 0
    path = Path(f"/proc/{pid}/smaps_rollup")
    if path.exists():
        for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
            if line.startswith("Rss:"):
                rss = int(line.split()[1]) * 1024
            elif line.startswith("Pss:"):
                pss = int(line.split()[1]) * 1024
    return rss, pss


def _merge_sparse_diff(base_path: Path, diff_path: Path) -> int:
    size = diff_path.stat().st_size
    written = 0
    dfd = os.open(diff_path, os.O_RDONLY)
    bfd = os.open(base_path, os.O_RDWR)
    try:
        pos = 0
        while pos < size:
            try:
                data_off = os.lseek(dfd, pos, os.SEEK_DATA)
            except OSError:
                break
            try:
                hole_off = os.lseek(dfd, data_off, os.SEEK_HOLE)
            except OSError:
                hole_off = size
            rem = hole_off - data_off
            off = data_off
            while rem > 0:
                chunk = os.pread(dfd, min(rem, 1024 * 1024), off)
                if not chunk:
                    break
                os.pwrite(bfd, chunk, off)
                off += len(chunk)
                rem -= len(chunk)
                written += len(chunk)
            pos = hole_off
        os.fsync(bfd)
    finally:
        os.close(dfd)
        os.close(bfd)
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


def _spawn_jailed_fc(
    jailer_bin: Path,
    fc_bin: Path,
    chroot_base: Path,
    jid: str,
    uid: int,
    gid: int,
    ns_name: str,
) -> tuple[subprocess.Popen[bytes], Path, Path]:
    proc = subprocess.Popen(
        [
            str(jailer_bin),
            "--id",
            jid,
            "--exec-file",
            str(fc_bin),
            "--uid",
            str(uid),
            "--gid",
            str(gid),
            "--chroot-base-dir",
            str(chroot_base),
            "--netns",
            f"/var/run/netns/{ns_name}",
            "--",
            "--api-sock",
            "/api.socket",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        start_new_session=True,
    )
    jroot = chroot_base / fc_bin.name / jid / "root"
    api_sock = jroot / "api.socket"
    deadline = time.monotonic() + 10.0
    while not api_sock.exists():
        if proc.poll() is not None:
            err = proc.stderr.read().decode(errors="replace") if proc.stderr else ""
            raise RuntimeError(f"Jailer exited before api.socket ({proc.returncode}): {err}")
        if time.monotonic() >= deadline:
            raise TimeoutError("Timed out waiting for jailed Firecracker api.socket")
        time.sleep(0.002)
    return proc, jroot, api_sock


def _build_base_template(
    *,
    template_dir: Path,
    chroot_base: Path,
    staged_kernel: Path,
    staged_rootfs: Path,
    jailer_bin: Path,
    fc_bin: Path,
    memory_mib: int,
    uid: int,
    gid: int,
) -> None:
    ns = f"sp-tpl-{os.getpid()}-{memory_mib}"
    jid = f"tpl-{os.getpid()}-{memory_mib}"
    proc: subprocess.Popen[bytes] | None = None
    try:
        _setup_netns(ns)
        proc, jroot, api_sock = _spawn_jailed_fc(jailer_bin, fc_bin, chroot_base, jid, uid, gid, ns)
        _ficlone(staged_kernel, jroot / "vmlinux", 0o400, uid, gid)
        _ficlone(staged_rootfs, jroot / "rootfs.ext4", 0o600, uid, gid)
        _syncfs_dir(jroot)

        _fc_api(api_sock, "PUT", "/boot-source", {"kernel_image_path": "/vmlinux", "boot_args": "console=ttyS0 reboot=k panic=1 pci=off"})
        _fc_api(api_sock, "PUT", "/drives/rootfs", {"drive_id": "rootfs", "path_on_host": "/rootfs.ext4", "is_root_device": True, "is_read_only": False})
        _fc_api(api_sock, "PUT", "/network-interfaces/eth0", {"iface_id": "eth0", "host_dev_name": "tap0", "guest_mac": GUEST_MAC})
        _fc_api(api_sock, "PUT", "/machine-config", {"vcpu_count": 1, "mem_size_mib": memory_mib, "track_dirty_pages": True})
        _fc_api(api_sock, "PUT", "/mmds/config", {"version": "V2", "network_interfaces": ["eth0"], "ipv4_address": "169.254.169.254", "imds_compat": False})
        _fc_api(api_sock, "PUT", "/actions", {"action_type": "InstanceStart"})
        _wait_envd_ready(ns, proc, timeout_s=25.0)

        _fc_api(api_sock, "PATCH", "/vm", {"state": "Paused"})
        _fc_api(api_sock, "PUT", "/snapshot/create", {"snapshot_type": "Full", "snapshot_path": "/base-state.bin", "mem_file_path": "/base-mem.bin"})
        _stop_proc(proc)
        proc = None

        template_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
        shutil.move(str(jroot / "base-state.bin"), str(template_dir / "base-state.bin"))
        shutil.move(str(jroot / "base-mem.bin"), str(template_dir / "base-mem.bin"))
        shutil.move(str(jroot / "rootfs.ext4"), str(template_dir / "base-rootfs.ext4"))
        for fname in ("base-state.bin", "base-mem.bin", "base-rootfs.ext4"):
            os.chown(template_dir / fname, 0, 0)
            os.chmod(template_dir / fname, 0o400)
        os.chmod(template_dir, 0o500)
        _syncfs_dir(template_dir)
    finally:
        _stop_proc(proc)
        _delete_netns(ns)
        shutil.rmtree(chroot_base / fc_bin.name / jid, ignore_errors=True)


def run_cold_boot(
    *,
    iterations: int,
    memory_mib: int,
    chroot_base: Path,
    staged_kernel: Path,
    staged_rootfs: Path,
    jailer_bin: Path,
    fc_bin: Path,
    uid_base: int,
) -> dict[str, Any]:
    create_ms: list[float] = []
    rss_samples: list[int] = []
    pss_samples: list[int] = []
    passed = True
    err_msg: str | None = None

    for i in range(iterations):
        uid = uid_base + i
        ns = f"sp-cold-{os.getpid()}-{memory_mib}-{i}"
        jid = f"cold-{os.getpid()}-{memory_mib}-{i}"
        proc: subprocess.Popen[bytes] | None = None
        try:
            _setup_netns(ns)
            t0 = time.perf_counter()
            proc, jroot, api_sock = _spawn_jailed_fc(jailer_bin, fc_bin, chroot_base, jid, uid, uid, ns)
            _ficlone(staged_kernel, jroot / "vmlinux", 0o400, uid, uid)
            _ficlone(staged_rootfs, jroot / "rootfs.ext4", 0o600, uid, uid)
            _syncfs_dir(jroot)

            _fc_api(api_sock, "PUT", "/boot-source", {"kernel_image_path": "/vmlinux", "boot_args": "console=ttyS0 reboot=k panic=1 pci=off"})
            _fc_api(api_sock, "PUT", "/drives/rootfs", {"drive_id": "rootfs", "path_on_host": "/rootfs.ext4", "is_root_device": True, "is_read_only": False})
            _fc_api(api_sock, "PUT", "/network-interfaces/eth0", {"iface_id": "eth0", "host_dev_name": "tap0", "guest_mac": GUEST_MAC})
            _fc_api(api_sock, "PUT", "/machine-config", {"vcpu_count": 1, "mem_size_mib": memory_mib, "track_dirty_pages": True})
            _fc_api(api_sock, "PUT", "/mmds/config", {"version": "V2", "network_interfaces": ["eth0"], "ipv4_address": "169.254.169.254", "imds_compat": False})
            _fc_api(api_sock, "PUT", "/actions", {"action_type": "InstanceStart"})
            _wait_envd_ready(ns, proc, timeout_s=25.0)
            create_ms.append((time.perf_counter() - t0) * 1000.0)
            rss, pss = _read_smaps_rss_pss(proc.pid)
            rss_samples.append(rss)
            pss_samples.append(pss)
        except Exception as exc:
            passed = False
            err_msg = f"cold iter {i}: {type(exc).__name__}: {exc}"
            break
        finally:
            _stop_proc(proc)
            _delete_netns(ns)
            shutil.rmtree(chroot_base / fc_bin.name / jid, ignore_errors=True)

    fc_ver = subprocess.run([str(fc_bin), "--version"], capture_output=True, text=True).stdout.splitlines()[0].strip()
    rss_max = max(rss_samples) if rss_samples else 0
    res: dict[str, Any] = {
        "schema": EVAL_SCHEMA,
        "source": "measured_same_machine",
        "system": f"Firecracker 1.16.1 Cold Boot ({memory_mib}M)",
        "workload": f"template-vs-cold-{memory_mib}m",
        "n_instances": 1,
        "iterations": iterations,
        "spec": {"name": f"cold-boot-{memory_mib}m", "memory_mib": memory_mib, "iterations": iterations},
        "timings_ms": {
            "create": _latency_summary(create_ms),
            "pause_save": _latency_summary([]),
            "resume_rollback": _latency_summary([]),
        },
        "per_instance_rss_bytes": rss_max,
        "total_rss_bytes": rss_max,
        "disk_delta_bytes": 0,
        "crash_recovery_loss_bytes": 0,
        "passed": passed,
        "notes": f"{fc_ver}, jailer+xfs_ficlone, pss_max_mib={(max(pss_samples)/1048576):.2f}" if pss_samples else fc_ver,
        "details": {
            "firecracker_version": fc_ver,
            "vmm_rss_bytes": rss_samples,
            "vmm_pss_bytes": pss_samples,
        },
    }
    if err_msg is not None:
        res["error"] = err_msg
    return res


def run_template_backend(
    *,
    backend_mode: str,
    iterations: int,
    memory_mib: int,
    dirty_mib: int,
    template_dir: Path,
    chroot_base: Path,
    staged_kernel: Path,
    jailer_bin: Path,
    fc_bin: Path,
    uid_base: int,
) -> dict[str, Any]:
    assert backend_mode in ("File", "Uffd")
    create_ms: list[float] = []
    stage_ms: list[float] = []
    load_ms: list[float] = []
    pause_diff_ms: list[float] = []
    resume_ms: list[float] = []
    resume_load_ms: list[float] = []
    merge_ms: list[float] = []
    create_rss_samples: list[int] = []
    create_pss_samples: list[int] = []
    resume_rss_samples: list[int] = []
    resume_pss_samples: list[int] = []
    diff_disk_bytes: list[int] = []
    uffd_create_stats: list[dict[str, int]] = []
    uffd_resume_stats: list[dict[str, int]] = []
    crash_loss_bytes = 0
    passed = True
    err_msg: str | None = None

    base_state = template_dir / "base-state.bin"
    base_mem = template_dir / "base-mem.bin"
    base_rootfs = template_dir / "base-rootfs.ext4"

    for i in range(iterations):
        uid = uid_base + i * 2
        uid_res = uid + 1
        ns = f"sp-{backend_mode.lower()}-{os.getpid()}-{memory_mib}-{i}"
        jid1 = f"tpl-{backend_mode.lower()}-c-{os.getpid()}-{memory_mib}-{i}"
        jid2 = f"tpl-{backend_mode.lower()}-r-{os.getpid()}-{memory_mib}-{i}"
        proc1: subprocess.Popen[bytes] | None = None
        proc2: subprocess.Popen[bytes] | None = None
        pager1: UffdPagerSession | None = None
        pager2: UffdPagerSession | None = None
        pause_tmp = Path(tempfile.mkdtemp(prefix="fc-pause-", dir=str(chroot_base)))
        try:
            _setup_netns(ns)

            # ---- Phase A: TemplateSnapshotCreate ----
            t_c0 = time.perf_counter()
            proc1, jroot1, api1 = _spawn_jailed_fc(jailer_bin, fc_bin, chroot_base, jid1, uid, uid, ns)

            t_s0 = time.perf_counter()
            _ficlone(staged_kernel, jroot1 / "vmlinux", 0o400, uid, uid)
            rdir1 = jroot1 / "restore"
            rdir1.mkdir(mode=0o700)
            _ficlone(base_state, rdir1 / "restore-state.bin", 0o400, uid, uid)
            _ficlone(base_mem, rdir1 / "restore-memory.bin", 0o400, uid, uid)
            _ficlone(base_rootfs, jroot1 / "rootfs.ext4", 0o600, uid, uid)
            os.chown(rdir1, uid, uid)
            os.chmod(rdir1, 0o500)
            if backend_mode == "File":
                mfd = os.open(rdir1 / "restore-memory.bin", os.O_RDONLY)
                try:
                    os.posix_fadvise(mfd, 0, 0, os.POSIX_FADV_RANDOM)
                finally:
                    os.close(mfd)
            _syncfs_dir(jroot1)
            stage_ms.append((time.perf_counter() - t_s0) * 1000.0)

            if backend_mode == "Uffd":
                pager1 = UffdPagerSession(rdir1 / "uffd.sock", rdir1 / "restore-memory.bin", uid=uid, gid=uid, mode=0o600)
                pager1.start()
                mem_backend = {"backend_type": "Uffd", "backend_path": "/restore/uffd.sock"}
            else:
                mem_backend = {"backend_type": "File", "backend_path": "/restore/restore-memory.bin"}

            t_l0 = time.perf_counter()
            _fc_api(
                api1,
                "PUT",
                "/snapshot/load",
                {
                    "snapshot_path": "/restore/restore-state.bin",
                    "mem_backend": mem_backend,
                    "track_dirty_pages": True,
                    "resume_vm": False,
                },
            )
            _fc_api(api1, "PUT", "/mmds", {"instanceID": jid1, "envID": "sandproof-base", "accessTokenHash": ENVD_TOKEN_SHA512})
            _fc_api(api1, "PATCH", "/vm", {"state": "Resumed"})
            load_ms.append((time.perf_counter() - t_l0) * 1000.0)
            _wait_envd_ready(ns, proc1, timeout_s=15.0)
            create_ms.append((time.perf_counter() - t_c0) * 1000.0)

            rss1, pss1 = _read_smaps_rss_pss(proc1.pid)
            create_rss_samples.append(rss1)
            create_pss_samples.append(pss1)

            # ---- Phase B: Dirty 4 MiB guest RAM + Cycle 0 Diff Pause ----
            guest_file = "/dev/shm/dirty4m.bin"
            expected_bytes = _envd_init_and_dirty_ram(ns, dirty_mib * 1024 * 1024, guest_file)

            pdir = jroot1 / "pause"
            pdir.mkdir(mode=0o700)
            os.chown(pdir, uid, uid)
            t_p0 = time.perf_counter()
            _fc_api(api1, "PATCH", "/vm", {"state": "Paused"})
            _fc_api(
                api1,
                "PUT",
                "/snapshot/create",
                {
                    "snapshot_type": "Diff",
                    "snapshot_path": "/pause/state.diff",
                    "mem_file_path": "/pause/mem.diff",
                },
            )
            merged_mem = pause_tmp / "merged-memory.bin"
            _ficlone(rdir1 / "restore-memory.bin", merged_mem, 0o600, 0, 0)
            t_m0 = time.perf_counter()
            _merge_sparse_diff(merged_mem, pdir / "mem.diff")
            merge_ms.append((time.perf_counter() - t_m0) * 1000.0)
            pause_diff_ms.append((time.perf_counter() - t_p0) * 1000.0)

            diff_bytes = (pdir / "state.diff").stat().st_blocks * 512 + (pdir / "mem.diff").stat().st_blocks * 512
            diff_disk_bytes.append(diff_bytes)

            shutil.move(str(pdir / "state.diff"), str(pause_tmp / "state.diff"))
            shutil.move(str(jroot1 / "rootfs.ext4"), str(pause_tmp / "rootfs.ext4"))

            if pager1 is not None:
                st1 = pager1.stop()
                uffd_create_stats.append(st1.__dict__)
                pager1 = None
            _stop_proc(proc1)
            proc1 = None

            # ---- Phase C: Resume (File lazy vs UFFD lazy) ----
            t_r0 = time.perf_counter()
            proc2, jroot2, api2 = _spawn_jailed_fc(jailer_bin, fc_bin, chroot_base, jid2, uid_res, uid_res, ns)
            _ficlone(staged_kernel, jroot2 / "vmlinux", 0o400, uid_res, uid_res)
            rdir2 = jroot2 / "restore"
            rdir2.mkdir(mode=0o700)
            _ficlone(pause_tmp / "state.diff", rdir2 / "restore-state.bin", 0o400, uid_res, uid_res)
            _ficlone(merged_mem, rdir2 / "restore-memory.bin", 0o400, uid_res, uid_res)
            _ficlone(pause_tmp / "rootfs.ext4", jroot2 / "rootfs.ext4", 0o600, uid_res, uid_res)
            os.chown(rdir2, uid_res, uid_res)
            os.chmod(rdir2, 0o500)
            if backend_mode == "File":
                mfd2 = os.open(rdir2 / "restore-memory.bin", os.O_RDONLY)
                try:
                    os.posix_fadvise(mfd2, 0, 0, os.POSIX_FADV_RANDOM)
                finally:
                    os.close(mfd2)
            _syncfs_dir(jroot2)

            if backend_mode == "Uffd":
                pager2 = UffdPagerSession(rdir2 / "uffd.sock", rdir2 / "restore-memory.bin", uid=uid_res, gid=uid_res, mode=0o600)
                pager2.start()
                mem_backend2 = {"backend_type": "Uffd", "backend_path": "/restore/uffd.sock"}
            else:
                mem_backend2 = {"backend_type": "File", "backend_path": "/restore/restore-memory.bin"}

            t_rl0 = time.perf_counter()
            _fc_api(
                api2,
                "PUT",
                "/snapshot/load",
                {
                    "snapshot_path": "/restore/restore-state.bin",
                    "mem_backend": mem_backend2,
                    "track_dirty_pages": True,
                    "resume_vm": True,
                },
            )
            resume_load_ms.append((time.perf_counter() - t_rl0) * 1000.0)
            _wait_envd_ready(ns, proc2, timeout_s=15.0)
            resume_ms.append((time.perf_counter() - t_r0) * 1000.0)

            rss2, pss2 = _read_smaps_rss_pss(proc2.pid)
            resume_rss_samples.append(rss2)
            resume_pss_samples.append(pss2)

            loss = _envd_verify_file(ns, guest_file, expected_bytes)
            crash_loss_bytes += loss
            if loss != 0:
                passed = False
                err_msg = f"data loss on resume iter {i}: {loss} bytes"
        except Exception as exc:
            passed = False
            err_msg = f"{backend_mode} iter {i}: {type(exc).__name__}: {exc}"
            break
        finally:
            if pager1 is not None:
                try:
                    pager1.stop()
                except Exception:
                    pass
            if pager2 is not None:
                try:
                    st2 = pager2.stop()
                    uffd_resume_stats.append(st2.__dict__)
                except Exception:
                    pass
            _stop_proc(proc1)
            _stop_proc(proc2)
            _delete_netns(ns)
            shutil.rmtree(chroot_base / fc_bin.name / jid1, ignore_errors=True)
            shutil.rmtree(chroot_base / fc_bin.name / jid2, ignore_errors=True)
            shutil.rmtree(pause_tmp, ignore_errors=True)

    fc_ver = subprocess.run([str(fc_bin), "--version"], capture_output=True, text=True).stdout.splitlines()[0].strip()
    create_rss_max = max(create_rss_samples) if create_rss_samples else 0
    resume_rss_max = max(resume_rss_samples) if resume_rss_samples else 0
    diff_max = max(diff_disk_bytes) if diff_disk_bytes else 0

    label = "TemplateSnapshotCreate (File Lazy)" if backend_mode == "File" else "TemplateSnapshotCreate (UFFD Lazy)"
    res: dict[str, Any] = {
        "schema": EVAL_SCHEMA,
        "source": "measured_same_machine",
        "system": f"{label} ({memory_mib}M)",
        "workload": f"template-vs-cold-{memory_mib}m",
        "n_instances": 1,
        "iterations": iterations,
        "spec": {
            "name": f"template-{backend_mode.lower()}-{memory_mib}m",
            "memory_mib": memory_mib,
            "dirty_mib": dirty_mib,
            "iterations": iterations,
            "mem_backend": backend_mode,
        },
        "timings_ms": {
            "create": _latency_summary(create_ms),
            "pause_save": _latency_summary(pause_diff_ms),
            "resume_rollback": _latency_summary(resume_ms),
        },
        "per_instance_rss_bytes": create_rss_max,
        "total_rss_bytes": create_rss_max,
        "disk_delta_bytes": diff_max,
        "crash_recovery_loss_bytes": crash_loss_bytes,
        "passed": passed,
        "notes": (
            f"{fc_ver}, backend={backend_mode}, cycle0_diff_mib={(diff_max/1048576):.2f}, "
            f"create_rss_mib={(create_rss_max/1048576):.2f}, resume_rss_mib={(resume_rss_max/1048576):.2f}"
        ),
        "details": {
            "firecracker_version": fc_ver,
            "ficlone_syncfs_stage_ms": _latency_summary(stage_ms),
            "snapshot_load_plus_mmds_ms": _latency_summary(load_ms),
            "resume_load_only_ms": _latency_summary(resume_load_ms),
            "diff_merge_ms": _latency_summary(merge_ms),
            "create_rss_bytes": create_rss_samples,
            "create_pss_bytes": create_pss_samples,
            "resume_rss_bytes": resume_rss_samples,
            "resume_pss_bytes": resume_pss_samples,
            "cycle0_diff_disk_bytes": diff_disk_bytes,
            "uffd_create_stats": uffd_create_stats,
            "uffd_resume_stats": uffd_resume_stats,
        },
    }
    if err_msg is not None:
        res["error"] = err_msg
    return res


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Live KVM Mode 1 benchmark: Cold vs TemplateSnapshotCreate (File lazy vs UFFD)")
    parser.add_argument("--memory-mib", type=int, nargs="+", default=[2048], help="Guest RAM sizes in MiB (e.g. 2048 or 128 2048)")
    parser.add_argument("--iterations", type=int, default=5, help="Iterations per mode")
    parser.add_argument("--dirty-mib", type=int, default=4, help="MiB dirtied inside guest before Cycle 0 Diff Pause")
    parser.add_argument("--work-parent", type=Path, default=Path("/e2"), help="XFS directory supporting jailer /dev/kvm and FICLONE")
    parser.add_argument("--output-dir", type=Path, default=DEFAULT_OUTPUT_DIR, help="Directory for sandproof-sosp-eval-v1 JSON outputs")
    parser.add_argument("--fc-bin", type=Path, default=DEFAULT_FC_BIN)
    parser.add_argument("--jailer-bin", type=Path, default=DEFAULT_JAILER_BIN)
    parser.add_argument("--kernel", type=Path, default=DEFAULT_KERNEL)
    parser.add_argument("--rootfs", type=Path, default=DEFAULT_ROOTFS)
    args = parser.parse_args(argv)

    if os.geteuid() != 0:
        print("ERROR: bench_mode1_template_uffd.py must run as root (for jailer, netns, userfaultfd)", file=sys.stderr)
        return 2

    args.output_dir.mkdir(parents=True, exist_ok=True)
    all_results: list[dict[str, Any]] = []

    work = Path(tempfile.mkdtemp(prefix="sp-m4-bench-", dir=str(args.work_parent)))
    try:
        os.chmod(work, 0o700)
        staged_kernel = work / "vmlinux"
        staged_rootfs = work / "rootfs.ext4"
        shutil.copyfile(args.kernel, staged_kernel)
        shutil.copyfile(args.rootfs, staged_rootfs)
        os.chmod(staged_kernel, 0o400)
        os.chmod(staged_rootfs, 0o400)
        chroot_base = work / "chroot"
        chroot_base.mkdir(mode=0o700)

        for idx, mem_mib in enumerate(args.memory_mib):
            uid_off = 31000 + idx * 100
            tpl_dir = work / f"template-{mem_mib}m"
            print(f"=== Building {mem_mib} MiB Base Template Snapshot ===", flush=True)
            _build_base_template(
                template_dir=tpl_dir,
                chroot_base=chroot_base,
                staged_kernel=staged_kernel,
                staged_rootfs=staged_rootfs,
                jailer_bin=args.jailer_bin,
                fc_bin=args.fc_bin,
                memory_mib=mem_mib,
                uid=uid_off,
                gid=uid_off,
            )

            print(f"=== Running Cold Boot ({mem_mib} MiB, {args.iterations} iters) ===", flush=True)
            cold_res = run_cold_boot(
                iterations=args.iterations,
                memory_mib=mem_mib,
                chroot_base=chroot_base,
                staged_kernel=staged_kernel,
                staged_rootfs=staged_rootfs,
                jailer_bin=args.jailer_bin,
                fc_bin=args.fc_bin,
                uid_base=uid_off + 10,
            )
            (args.output_dir / f"cold_boot_{mem_mib}m.json").write_text(json.dumps(cold_res, indent=2) + "\n", encoding="utf-8")
            all_results.append(cold_res)

            print(f"=== Running TemplateSnapshotCreate File Lazy ({mem_mib} MiB, {args.iterations} iters) ===", flush=True)
            file_res = run_template_backend(
                backend_mode="File",
                iterations=args.iterations,
                memory_mib=mem_mib,
                dirty_mib=args.dirty_mib,
                template_dir=tpl_dir,
                chroot_base=chroot_base,
                staged_kernel=staged_kernel,
                jailer_bin=args.jailer_bin,
                fc_bin=args.fc_bin,
                uid_base=uid_off + 30,
            )
            (args.output_dir / f"template_file_lazy_{mem_mib}m.json").write_text(json.dumps(file_res, indent=2) + "\n", encoding="utf-8")
            all_results.append(file_res)

            print(f"=== Running TemplateSnapshotCreate UFFD Lazy ({mem_mib} MiB, {args.iterations} iters) ===", flush=True)
            uffd_res = run_template_backend(
                backend_mode="Uffd",
                iterations=args.iterations,
                memory_mib=mem_mib,
                dirty_mib=args.dirty_mib,
                template_dir=tpl_dir,
                chroot_base=chroot_base,
                staged_kernel=staged_kernel,
                jailer_bin=args.jailer_bin,
                fc_bin=args.fc_bin,
                uid_base=uid_off + 60,
            )
            (args.output_dir / f"template_uffd_lazy_{mem_mib}m.json").write_text(json.dumps(uffd_res, indent=2) + "\n", encoding="utf-8")
            all_results.append(uffd_res)
    finally:
        shutil.rmtree(work, ignore_errors=True)

    summary = {"schema": "sandproof-sosp-eval-summary-v1", "results": all_results, "all_passed": all(r["passed"] for r in all_results)}
    (args.output_dir / "summary.json").write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(summary, indent=2))
    return 0 if summary["all_passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
