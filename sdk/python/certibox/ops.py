"""Local CertiBox ops tooling: doctor, init, up, down, status, logs, and mTLS rotation.

Every generated ``center.json``, ``host.json``, and ``redis.conf`` matches the exact
``#[serde(deny_unknown_fields)]`` schemas verified by ``sandproof-center`` and
``sandproof-host``.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from typing import Any

from .client import CertiBoxClient
from .protocol import CertiBoxError

# Linux sockaddr_un.sun_path has 108 bytes INCLUDING the trailing NUL terminator,
# so encoded path bytes must satisfy len(fsencode(path)) < 108 (<= 107).
UNIX_SUN_PATH_MAX = 108
MAX_ENCODED_SOCKET_PATH_BYTES = UNIX_SUN_PATH_MAX - 1
U64_MAX = (1 << 64) - 1  # 18446744073709551615 (20 ASCII digits)

DEFAULT_ALIAS_ROOT = Path("/run/cb")
DEFAULT_TLS_DAYS = 365
DEFAULT_NAMESPACE = "0123456789abcdef"
DEFAULT_PROJECT_ID = 63801
DEFAULT_UID_BASE = 3200000
MIB = 1024 * 1024
GIB = 1024 * 1024 * 1024

# Exact top-level keys accepted by Rust #[serde(deny_unknown_fields)] parsers.
CENTER_TOP_LEVEL_KEYS = frozenset(
    {
        "deployment_id",
        "center_id",
        "bind",
        "domain",
        "credentials",
        "data_token_key",
        "max_timeout_secs",
        "max_lifetime_secs",
        "startup_timeout_secs",
        "reply_timeout_ms",
        "poll_interval_ms",
        "expiry_scan_ms",
        "node_observation",
        "public_ipv4_enabled",
        "request_admission",
        "data_transfer",
        "redis",
        "tls",
        "bounds",
        "tenants",
        "nodes",
        "template_registry",
        "metadata_budget",
        "private_builds",
        "private_build_boundary",
        "templates",
        "template_registrations",
        "artifact_service",
    }
)
CENTER_OPTIONAL_TOP_LEVEL_KEYS = frozenset(
    {
        "branching",
        "checkpoint_save",
        "whole_machine_branch_lifecycle",
    }
)

HOST_TOP_LEVEL_KEYS = frozenset(
    {
        "native",
        "inbox",
        "protected_bootstrap_path",
        "source_observation",
        "capture",
        "internal",
        "template_cache",
        "artifact_source",
    }
)
HOST_OPTIONAL_TOP_LEVEL_KEYS = frozenset(
    {
        "checkpoint_save",
        "checkpoint_preparation",
    }
)

HOST_NATIVE_KEYS = frozenset(
    {
        "namespace",
        "database",
        "node_state_dir",
        "jailer",
        "firecracker",
        "chroot_base",
        "kernel",
        "rootfs",
        "uid_base",
        "bounded_host",
        "maintenance",
        "vcpu_count",
        "memory_mib",
        "enable_memory_diff",
        "host_resources",
        "file_policy_digest",
        "max_active_global",
        "max_active_per_tenant",
        "max_disk_bytes_global",
        "max_disk_bytes_per_tenant",
        "cleanup_reserve_bytes",
        "max_timeout_secs",
        "max_lifetime_secs",
        "startup_timeout_secs",
        "default_timeout_secs",
        "public_ipv4_enabled",
        "expiry_scan_seconds",
        "data_transfer",
        "templates",
        "hot_fanout",
    }
)

DATA_TRANSFER_KEYS = frozenset(
    {
        "file_upload_bytes",
        "file_download_bytes",
        "command_input_bytes",
        "rpc_request_bytes",
        "rpc_response_bytes",
        "max_transfers",
        "max_transfers_per_vm",
        "control_reserve",
        "request_idle_seconds",
        "file_idle_seconds",
        "write_idle_seconds",
    }
)


class OpsError(RuntimeError):
    """Error raised during local deployment initialization, startup, or validation."""


@dataclass(frozen=True)
class SunPathBudget:
    """Static validation result for Firecracker Jailer UNIX socket path budget."""

    chroot_base: str
    firecracker_name: str
    namespace: str
    longest_socket_path: str
    encoded_bytes: int
    max_encoded_bytes: int = MAX_ENCODED_SOCKET_PATH_BYTES
    limit_with_nul: int = UNIX_SUN_PATH_MAX

    @property
    def valid(self) -> bool:
        return self.encoded_bytes < self.limit_with_nul

    @property
    def remaining_bytes(self) -> int:
        return self.max_encoded_bytes - self.encoded_bytes

    @property
    def max_chroot_base_bytes(self) -> int:
        suffix = f"/{self.firecracker_name}/vm-{self.namespace}-{U64_MAX}/root/api.socket"
        return self.max_encoded_bytes - len(os.fsencode(suffix))

    def to_dict(self) -> dict[str, Any]:
        return {
            "chroot_base": self.chroot_base,
            "firecracker_name": self.firecracker_name,
            "namespace": self.namespace,
            "longest_socket_path": self.longest_socket_path,
            "encoded_bytes": self.encoded_bytes,
            "with_nul_bytes": self.encoded_bytes + 1,
            "limit_with_nul": self.limit_with_nul,
            "remaining_bytes": self.remaining_bytes,
            "max_chroot_base_bytes": self.max_chroot_base_bytes,
            "valid": self.valid,
        }


@dataclass(frozen=True)
class ShortPathAlias:
    """Short ``/run/cb/<4-char>`` alias pointing to a capture root to satisfy ``sun_path``."""

    alias_path: Path
    target_path: Path
    mode: str  # "bind_mount" | "symlink" | "direct"

    @property
    def chroot_base(self) -> Path:
        return self.alias_path / "v"

    def to_dict(self) -> dict[str, str]:
        return {
            "alias_path": str(self.alias_path),
            "target_path": str(self.target_path),
            "chroot_base": str(self.chroot_base),
            "mode": self.mode,
        }


@dataclass(frozen=True)
class TlsBundleInfo:
    """Summary of generated or renewed local mTLS DER material."""

    ca_dir: Path
    center_tls_dir: Path
    host_tls_dir: Path
    ca_pin_sha256: str
    center_pin_sha256: str
    host_pin_sha256: str
    days: int
    center_not_after: str
    host_not_after: str
    previous_center_pin_sha256: str | None = None
    previous_host_pin_sha256: str | None = None

    def to_dict(self) -> dict[str, Any]:
        return {
            "ca_dir": str(self.ca_dir),
            "center_tls_dir": str(self.center_tls_dir),
            "host_tls_dir": str(self.host_tls_dir),
            "ca_pin_sha256": self.ca_pin_sha256,
            "center_pin_sha256": self.center_pin_sha256,
            "host_pin_sha256": self.host_pin_sha256,
            "days": self.days,
            "center_not_after": self.center_not_after,
            "host_not_after": self.host_not_after,
            "previous_center_pin_sha256": self.previous_center_pin_sha256,
            "previous_host_pin_sha256": self.previous_host_pin_sha256,
        }


@dataclass(frozen=True)
class DoctorCheck:
    """Single diagnostic item reported by ``certibox doctor``."""

    name: str
    status: str  # "ok" | "warn" | "fail"
    detail: str
    remediation: str | None = None

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "name": self.name,
            "status": self.status,
            "detail": self.detail,
        }
        if self.remediation:
            out["remediation"] = self.remediation
        return out


@dataclass(frozen=True)
class DoctorReport:
    """Aggregated result of ``certibox doctor``."""

    platform: str
    checks: list[DoctorCheck] = field(default_factory=list)

    @property
    def ok(self) -> bool:
        return all(c.status != "fail" for c in self.checks)

    def to_dict(self) -> dict[str, Any]:
        return {
            "platform": self.platform,
            "ok": self.ok,
            "checks": [c.to_dict() for c in self.checks],
        }


# ----------------------------------------------------------------------
# 1. Static sun_path <= 108 bytes validator & /run/cb/<4-char> alias
# ----------------------------------------------------------------------


def validate_sun_path(
    chroot_base: str | Path,
    *,
    namespace: str = DEFAULT_NAMESPACE,
    firecracker_name: str = "firecracker",
) -> SunPathBudget:
    """Check whether the worst-case Firecracker Jailer socket path fits in ``sun_path`` (108 bytes).

    Matches ``crates/host/node/src/linux.rs``::

        chroot_base / firecracker.file_name() / f"vm-{namespace}-{u64::MAX}" / "root/api.socket"
        len(os.fsencode(longest_socket)) < 108
    """
    if not re.fullmatch(r"[0-9a-f]{16}", namespace):
        raise ValueError(f"namespace must be 16 lowercase hex chars, got {namespace!r}")
    if not firecracker_name or "/" in firecracker_name or "\0" in firecracker_name:
        raise ValueError(f"invalid firecracker binary name: {firecracker_name!r}")

    base_path = Path(chroot_base)
    longest = (
        base_path
        / firecracker_name
        / f"vm-{namespace}-{U64_MAX}"
        / "root"
        / "api.socket"
    )
    encoded_bytes = len(os.fsencode(longest))
    return SunPathBudget(
        chroot_base=str(base_path),
        firecracker_name=firecracker_name,
        namespace=namespace,
        longest_socket_path=str(longest),
        encoded_bytes=encoded_bytes,
    )


def make_short_alias_id(seed: str | Path | None = None) -> str:
    """Produce a 4-char lowercase hex identifier for ``/run/cb/<4-char>``."""
    if seed is None:
        return secrets.token_hex(2)
    return hashlib.sha256(os.fsencode(str(seed))).hexdigest()[:4]


def allocate_short_alias(
    target_capture_parent: str | Path,
    *,
    alias_root: str | Path = DEFAULT_ALIAS_ROOT,
    alias_id: str | None = None,
    namespace: str = DEFAULT_NAMESPACE,
    firecracker_name: str = "firecracker",
    prefer_bind_mount: bool = True,
    materialize: bool = True,
) -> ShortPathAlias:
    """Create or plan a short ``/run/cb/<4-char>`` alias for ``capture.layout_parent``.

    When ``target_capture_parent / "v"`` already fits within ``sun_path`` and
    ``alias_id`` is not explicitly forced, callers may still call this helper
    to guarantee a short deterministic path under ``alias_root`` (default
    ``/run/cb``).

    On Linux as root with ``prefer_bind_mount=True``, uses ``mount --bind`` so
    ``sandproof-host`` sees a real non-symlink directory; otherwise falls back
    to a symlink (usable for non-root staging and cross-platform tests).
    """
    target = Path(target_capture_parent).resolve(strict=False)
    root = Path(alias_root)
    short_id = alias_id if alias_id is not None else make_short_alias_id(target)
    if not re.fullmatch(r"[0-9a-z]{4}", short_id):
        raise ValueError(f"short alias ID must be 4 lowercase alphanumeric chars, got {short_id!r}")

    alias_path = root / short_id
    budget = validate_sun_path(
        alias_path / "v",
        namespace=namespace,
        firecracker_name=firecracker_name,
    )
    if not budget.valid:
        raise OpsError(
            f"even short alias {alias_path / 'v'} exceeds Linux sun_path limit "
            f"({budget.encoded_bytes} >= {UNIX_SUN_PATH_MAX} bytes)"
        )

    if not materialize:
        mode = (
            "bind_mount"
            if (prefer_bind_mount and sys.platform == "linux" and os.geteuid() == 0)
            else "symlink"
        )
        return ShortPathAlias(alias_path=alias_path, target_path=target, mode=mode)

    target.mkdir(parents=True, exist_ok=True, mode=0o700)
    os.chmod(target, 0o700)
    root.mkdir(parents=True, exist_ok=True, mode=0o711)

    if prefer_bind_mount and sys.platform == "linux" and os.geteuid() == 0:
        alias_path.mkdir(exist_ok=True, mode=0o700)
        if not _is_mountpoint(alias_path):
            subprocess.run(
                ["mount", "--bind", str(target), str(alias_path)],
                check=True,
                capture_output=True,
                text=True,
            )
        return ShortPathAlias(alias_path=alias_path, target_path=target, mode="bind_mount")

    if alias_path.is_symlink():
        if Path(os.readlink(alias_path)) != target:
            alias_path.unlink()
            alias_path.symlink_to(target, target_is_directory=True)
    elif alias_path.exists():
        raise OpsError(f"short alias path {alias_path} already exists and is not a symlink")
    else:
        alias_path.symlink_to(target, target_is_directory=True)
    return ShortPathAlias(alias_path=alias_path, target_path=target, mode="symlink")


def cleanup_short_alias(alias: ShortPathAlias | dict[str, Any]) -> bool:
    """Cleanly remove a bind-mounted or symlinked short alias; returns True if removed."""
    if isinstance(alias, dict):
        alias_path = Path(alias["alias_path"])
        mode = str(alias.get("mode", "symlink"))
    else:
        alias_path = alias.alias_path
        mode = alias.mode

    if mode == "direct":
        return False
    if mode == "bind_mount":
        if alias_path.exists() and _is_mountpoint(alias_path):
            subprocess.run(["umount", str(alias_path)], check=True, capture_output=True, text=True)
        if alias_path.is_dir():
            alias_path.rmdir()
            return True
        return False
    if alias_path.is_symlink():
        alias_path.unlink()
        return True
    return False


def _is_mountpoint(path: Path) -> bool:
    try:
        return os.path.ismount(path)
    except OSError:
        return False


# ----------------------------------------------------------------------
# 2. 365-day local mTLS DER CA + center/host leaf certs & smooth renew
# ----------------------------------------------------------------------


def _write_private_bytes(path: Path, data: bytes, *, mode: int = 0o600) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=f".{path.name}.", dir=path.parent)
    try:
        os.fchmod(fd, mode)
        with os.fdopen(fd, "wb") as handle:
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(tmp_name, path)
    except BaseException:
        try:
            os.unlink(tmp_name)
        except OSError:
            pass
        raise


def _run_openssl(args: list[str], *, openssl_bin: str = "openssl") -> subprocess.CompletedProcess[str]:
    try:
        return subprocess.run(
            [openssl_bin, *args],
            check=True,
            capture_output=True,
            text=True,
        )
    except FileNotFoundError as exc:
        raise OpsError(f"openssl binary not found ({openssl_bin!r})") from exc
    except subprocess.CalledProcessError as exc:
        raise OpsError(
            f"openssl {' '.join(args[:3])} failed (exit {exc.returncode}): {exc.stderr.strip()}"
        ) from exc


def cert_der_sha256(der_path: Path) -> str:
    """Return lowercase hex SHA-256 of a DER certificate (matches ``CertificatePin``)."""
    return hashlib.sha256(der_path.read_bytes()).hexdigest()


def inspect_tls_cert(der_path: Path, *, openssl_bin: str = "openssl") -> dict[str, Any]:
    """Inspect a DER X.509 certificate via ``openssl x509``."""
    proc = _run_openssl(
        [
            "x509",
            "-inform",
            "DER",
            "-in",
            str(der_path),
            "-noout",
            "-subject",
            "-issuer",
            "-dates",
            "-ext",
            "subjectAltName,extendedKeyUsage,basicConstraints",
        ],
        openssl_bin=openssl_bin,
    )
    info: dict[str, Any] = {
        "path": str(der_path),
        "pin_sha256": cert_der_sha256(der_path),
        "raw": proc.stdout,
    }
    for line in proc.stdout.splitlines():
        if line.startswith("subject="):
            info["subject"] = line.split("=", 1)[1].strip()
        elif line.startswith("issuer="):
            info["issuer"] = line.split("=", 1)[1].strip()
        elif line.startswith("notBefore="):
            info["not_before"] = line.split("=", 1)[1].strip()
        elif line.startswith("notAfter="):
            not_after = line.split("=", 1)[1].strip()
            info["not_after"] = not_after
            try:
                parsed = datetime.strptime(not_after, "%b %d %H:%M:%S %Y %Z").replace(
                    tzinfo=timezone.utc
                )
                delta = parsed - datetime.now(timezone.utc)
                info["days_remaining"] = round(delta.total_seconds() / 86400.0, 2)
            except ValueError:
                pass
    return info


def _issue_ca(
    ca_dir: Path,
    *,
    days: int,
    openssl_bin: str,
) -> tuple[Path, Path, Path]:
    ca_key_pem = ca_dir / "ca-key.pem"
    ca_cert_pem = ca_dir / "ca.pem"
    ca_cert_der = ca_dir / "ca.der"
    ext_cfg = ca_dir / "ca.cnf"
    ext_cfg.write_text(
        "[req]\n"
        "distinguished_name = dn\n"
        "x509_extensions = v3_ca\n"
        "prompt = no\n"
        "[dn]\n"
        "CN = CertiBox Local CA\n"
        "[v3_ca]\n"
        "basicConstraints = critical, CA:TRUE\n"
        "keyUsage = critical, keyCertSign, digitalSignature, cRLSign\n"
        "subjectKeyIdentifier = hash\n",
        encoding="utf-8",
    )
    os.chmod(ext_cfg, 0o600)

    _run_openssl(
        ["ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", str(ca_key_pem)],
        openssl_bin=openssl_bin,
    )
    os.chmod(ca_key_pem, 0o600)
    _run_openssl(
        [
            "req",
            "-x509",
            "-new",
            "-sha256",
            "-days",
            str(days),
            "-key",
            str(ca_key_pem),
            "-config",
            str(ext_cfg),
            "-out",
            str(ca_cert_pem),
        ],
        openssl_bin=openssl_bin,
    )
    os.chmod(ca_cert_pem, 0o600)
    _run_openssl(
        ["x509", "-in", str(ca_cert_pem), "-outform", "DER", "-out", str(ca_cert_der)],
        openssl_bin=openssl_bin,
    )
    os.chmod(ca_cert_der, 0o600)
    return ca_key_pem, ca_cert_pem, ca_cert_der


def _issue_dual_role_leaf(
    work_dir: Path,
    *,
    name: str,
    dns_name: str,
    ca_key_pem: Path,
    ca_cert_pem: Path,
    days: int,
    openssl_bin: str,
) -> tuple[bytes, bytes]:
    """Issue a dual-EKU (serverAuth + clientAuth) DER leaf cert + PKCS#8 DER key."""
    key_pem = work_dir / f"{name}-key.pem"
    key_der = work_dir / f"{name}-key.der"
    csr_pem = work_dir / f"{name}.csr"
    cert_pem = work_dir / f"{name}.pem"
    cert_der = work_dir / f"{name}.der"
    ext_file = work_dir / f"{name}.ext"

    ext_file.write_text(
        "basicConstraints = critical, CA:FALSE\n"
        "keyUsage = critical, digitalSignature\n"
        "extendedKeyUsage = serverAuth, clientAuth\n"
        f"subjectAltName = DNS:{dns_name}\n"
        "subjectKeyIdentifier = hash\n"
        "authorityKeyIdentifier = keyid,issuer\n",
        encoding="utf-8",
    )
    os.chmod(ext_file, 0o600)

    _run_openssl(
        ["ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", str(key_pem)],
        openssl_bin=openssl_bin,
    )
    os.chmod(key_pem, 0o600)
    # Convert to unencrypted PKCS#8 DER for rustls PrivateKeyDer::try_from.
    _run_openssl(
        [
            "pkcs8",
            "-topk8",
            "-nocrypt",
            "-in",
            str(key_pem),
            "-outform",
            "DER",
            "-out",
            str(key_der),
        ],
        openssl_bin=openssl_bin,
    )
    os.chmod(key_der, 0o600)

    _run_openssl(
        ["req", "-new", "-key", str(key_pem), "-subj", f"/CN={dns_name}", "-out", str(csr_pem)],
        openssl_bin=openssl_bin,
    )
    serial_hex = secrets.token_hex(16)
    _run_openssl(
        [
            "x509",
            "-req",
            "-sha256",
            "-days",
            str(days),
            "-in",
            str(csr_pem),
            "-CA",
            str(ca_cert_pem),
            "-CAkey",
            str(ca_key_pem),
            "-set_serial",
            f"0x{serial_hex}",
            "-extfile",
            str(ext_file),
            "-out",
            str(cert_pem),
        ],
        openssl_bin=openssl_bin,
    )
    # Verify chain immediately with OpenSSL so misconfigured extensions fail closed.
    _run_openssl(
        ["verify", "-CAfile", str(ca_cert_pem), str(cert_pem)],
        openssl_bin=openssl_bin,
    )
    _run_openssl(
        ["x509", "-in", str(cert_pem), "-outform", "DER", "-out", str(cert_der)],
        openssl_bin=openssl_bin,
    )
    return cert_der.read_bytes(), key_der.read_bytes()


def generate_tls_material(
    state_dir: str | Path,
    *,
    days: int = DEFAULT_TLS_DAYS,
    center_server_name: str = "center.test",
    host_server_name: str = "host.test",
    openssl_bin: str = "openssl",
) -> TlsBundleInfo:
    """Generate a 365-day self-signed local CA and dual-role DER certs for center & host."""
    if days <= 0:
        raise ValueError(f"days must be positive, got {days}")
    root = Path(state_dir)
    ca_dir = root / "tls-ca"
    center_tls = root / "center" / "control" / "tls"
    host_tls = root / "host" / "control" / "tls"
    for directory in (root, ca_dir, center_tls, host_tls):
        directory.mkdir(parents=True, exist_ok=True, mode=0o700)
        os.chmod(directory, 0o700)

    ca_key_pem, ca_cert_pem, ca_cert_der = _issue_ca(ca_dir, days=days, openssl_bin=openssl_bin)
    ca_bytes = ca_cert_der.read_bytes()

    with tempfile.TemporaryDirectory(prefix="certibox-tls-", dir=ca_dir) as tmp:
        work = Path(tmp)
        os.chmod(work, 0o700)
        center_cert, center_key = _issue_dual_role_leaf(
            work,
            name="center",
            dns_name=center_server_name,
            ca_key_pem=ca_key_pem,
            ca_cert_pem=ca_cert_pem,
            days=days,
            openssl_bin=openssl_bin,
        )
        host_cert, host_key = _issue_dual_role_leaf(
            work,
            name="host",
            dns_name=host_server_name,
            ca_key_pem=ca_key_pem,
            ca_cert_pem=ca_cert_pem,
            days=days,
            openssl_bin=openssl_bin,
        )

    if hashlib.sha256(center_cert).digest() == hashlib.sha256(host_cert).digest():
        raise OpsError("center and host leaf pins unexpectedly collided")

    # Stage center TLS directory (center owns ca.der, center.der, center-key.der, host.der)
    _write_private_bytes(center_tls / "ca.der", ca_bytes)
    _write_private_bytes(center_tls / "center.der", center_cert)
    _write_private_bytes(center_tls / "center-key.der", center_key)
    _write_private_bytes(center_tls / "host.der", host_cert)

    # Stage host TLS directory (host owns ca.der, host.der, host-key.der, center.der)
    _write_private_bytes(host_tls / "ca.der", ca_bytes)
    _write_private_bytes(host_tls / "host.der", host_cert)
    _write_private_bytes(host_tls / "host-key.der", host_key)
    _write_private_bytes(host_tls / "center.der", center_cert)

    center_info = inspect_tls_cert(center_tls / "center.der", openssl_bin=openssl_bin)
    host_info = inspect_tls_cert(host_tls / "host.der", openssl_bin=openssl_bin)
    bundle = TlsBundleInfo(
        ca_dir=ca_dir,
        center_tls_dir=center_tls,
        host_tls_dir=host_tls,
        ca_pin_sha256=cert_der_sha256(ca_cert_der),
        center_pin_sha256=center_info["pin_sha256"],
        host_pin_sha256=host_info["pin_sha256"],
        days=days,
        center_not_after=str(center_info.get("not_after", "")),
        host_not_after=str(host_info.get("not_after", "")),
    )
    _write_private_bytes(
        ca_dir / "tls-manifest.json",
        json.dumps(bundle.to_dict(), indent=2).encode("utf-8"),
    )
    return bundle


def renew_tls_material(
    state_dir: str | Path,
    *,
    days: int = DEFAULT_TLS_DAYS,
    keep_previous_pin: bool = True,
    rotate_ca: bool = False,
    center_server_name: str = "center.test",
    host_server_name: str = "host.test",
    openssl_bin: str = "openssl",
) -> TlsBundleInfo:
    """Smoothly renew center and host mTLS leaf certificates under the local CA.

    When ``keep_previous_pin=True`` (default), preserves the prior leaf as
    ``*-prev.der`` and updates ``center.json`` / ``host.json`` (if present) to
    pin both new and previous leaves (the 2-pin rotation window supported by
    ``sandproof-internal``). Pass ``keep_previous_pin=False`` (``--finalize``)
    to prune previous pins back to single-leaf mode.
    """
    if days <= 0:
        raise ValueError(f"days must be positive, got {days}")
    root = Path(state_dir)
    ca_dir = root / "tls-ca"
    center_tls = root / "center" / "control" / "tls"
    host_tls = root / "host" / "control" / "tls"

    ca_key_pem = ca_dir / "ca-key.pem"
    ca_cert_pem = ca_dir / "ca.pem"
    ca_cert_der = ca_dir / "ca.der"

    if rotate_ca or not (ca_key_pem.is_file() and ca_cert_pem.is_file()):
        ca_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
        os.chmod(ca_dir, 0o700)
        ca_key_pem, ca_cert_pem, ca_cert_der = _issue_ca(
            ca_dir, days=days, openssl_bin=openssl_bin
        )
        # Rotating CA invalidates old-CA leaves, so disable previous-pin dual mode.
        keep_previous_pin = False

    center_tls.mkdir(parents=True, exist_ok=True, mode=0o700)
    host_tls.mkdir(parents=True, exist_ok=True, mode=0o700)
    os.chmod(center_tls, 0o700)
    os.chmod(host_tls, 0o700)

    old_center_bytes = (
        (center_tls / "center.der").read_bytes()
        if (center_tls / "center.der").is_file()
        else None
    )
    old_host_bytes = (
        (host_tls / "host.der").read_bytes()
        if (host_tls / "host.der").is_file()
        else None
    )

    with tempfile.TemporaryDirectory(prefix="certibox-tls-renew-", dir=ca_dir) as tmp:
        work = Path(tmp)
        os.chmod(work, 0o700)
        center_cert, center_key = _issue_dual_role_leaf(
            work,
            name="center",
            dns_name=center_server_name,
            ca_key_pem=ca_key_pem,
            ca_cert_pem=ca_cert_pem,
            days=days,
            openssl_bin=openssl_bin,
        )
        host_cert, host_key = _issue_dual_role_leaf(
            work,
            name="host",
            dns_name=host_server_name,
            ca_key_pem=ca_key_pem,
            ca_cert_pem=ca_cert_pem,
            days=days,
            openssl_bin=openssl_bin,
        )

    ca_bytes = ca_cert_der.read_bytes()
    prev_center_pin: str | None = None
    prev_host_pin: str | None = None

    # Archive previous peer certs for dual-pin overlap or clean them up on finalize.
    center_prev_host = center_tls / "host-prev.der"
    host_prev_center = host_tls / "center-prev.der"

    if keep_previous_pin and old_host_bytes and old_host_bytes != host_cert:
        _write_private_bytes(center_prev_host, old_host_bytes)
        prev_host_pin = hashlib.sha256(old_host_bytes).hexdigest()
    elif center_prev_host.exists():
        center_prev_host.unlink()

    if keep_previous_pin and old_center_bytes and old_center_bytes != center_cert:
        _write_private_bytes(host_prev_center, old_center_bytes)
        prev_center_pin = hashlib.sha256(old_center_bytes).hexdigest()
    elif host_prev_center.exists():
        host_prev_center.unlink()

    _write_private_bytes(center_tls / "ca.der", ca_bytes)
    _write_private_bytes(center_tls / "center.der", center_cert)
    _write_private_bytes(center_tls / "center-key.der", center_key)
    _write_private_bytes(center_tls / "host.der", host_cert)

    _write_private_bytes(host_tls / "ca.der", ca_bytes)
    _write_private_bytes(host_tls / "host.der", host_cert)
    _write_private_bytes(host_tls / "host-key.der", host_key)
    _write_private_bytes(host_tls / "center.der", center_cert)

    # Update center.json & host.json peer pin lists if those configs exist.
    center_cfg_path = root / "center" / "control" / "center.json"
    if center_cfg_path.is_file():
        cfg = json.loads(center_cfg_path.read_text(encoding="utf-8"))
        pins = [str(center_tls / "host.der")]
        if prev_host_pin is not None:
            pins.append(str(center_prev_host))
        for node in cfg.get("nodes", []):
            node["peer_certificates_der"] = list(pins)
        _write_private_bytes(
            center_cfg_path,
            json.dumps(cfg, indent=2).encode("utf-8"),
        )

    host_cfg_path = root / "host" / "control" / "host.json"
    if host_cfg_path.is_file():
        cfg = json.loads(host_cfg_path.read_text(encoding="utf-8"))
        pins = [str(host_tls / "center.der")]
        if prev_center_pin is not None:
            pins.append(str(host_prev_center))
        if isinstance(cfg.get("internal"), dict) and isinstance(cfg["internal"].get("tls"), dict):
            cfg["internal"]["tls"]["center_leaves"] = list(pins)
        if isinstance(cfg.get("artifact_source"), dict) and isinstance(
            cfg["artifact_source"].get("tls"), dict
        ):
            cfg["artifact_source"]["tls"]["artifact_leaves"] = list(pins)
        _write_private_bytes(
            host_cfg_path,
            json.dumps(cfg, indent=2).encode("utf-8"),
        )

    center_info = inspect_tls_cert(center_tls / "center.der", openssl_bin=openssl_bin)
    host_info = inspect_tls_cert(host_tls / "host.der", openssl_bin=openssl_bin)
    bundle = TlsBundleInfo(
        ca_dir=ca_dir,
        center_tls_dir=center_tls,
        host_tls_dir=host_tls,
        ca_pin_sha256=cert_der_sha256(ca_cert_der),
        center_pin_sha256=center_info["pin_sha256"],
        host_pin_sha256=host_info["pin_sha256"],
        days=days,
        center_not_after=str(center_info.get("not_after", "")),
        host_not_after=str(host_info.get("not_after", "")),
        previous_center_pin_sha256=prev_center_pin,
        previous_host_pin_sha256=prev_host_pin,
    )
    _write_private_bytes(
        ca_dir / "tls-manifest.json",
        json.dumps(bundle.to_dict(), indent=2).encode("utf-8"),
    )
    return bundle


# ----------------------------------------------------------------------
# 3. Exact host.json, center.json, and redis.conf builders & validators
# ----------------------------------------------------------------------


def _sha256_or_zero(path: Path) -> tuple[str, int]:
    if path.is_file():
        h = hashlib.sha256()
        with path.open("rb") as fh:
            for chunk in iter(lambda: fh.read(1024 * 1024), b""):
                h.update(chunk)
        return h.hexdigest(), path.stat().st_size
    return "0" * 64, 0


def _sha256_bytes_or_default(path: Path, fill: int) -> list[int]:
    if path.is_file():
        h = hashlib.sha256()
        with path.open("rb") as fh:
            for chunk in iter(lambda: fh.read(1024 * 1024), b""):
                h.update(chunk)
        return list(h.digest())
    return [fill] * 32


def build_redis_config(
    redis_dir: Path,
    *,
    port: int,
    password: str,
    memory_bytes: int = 128 * MIB,
    log_file: Path | None = None,
) -> str:
    """Render a durable loopback ``redis.conf`` matching ``deploy/redis.example.conf``."""
    if not (1 <= port <= 65535):
        raise ValueError(f"invalid redis port: {port}")
    if not password or not password.isascii():
        raise ValueError("redis password must be non-empty ASCII")
    data_dir = redis_dir / "data"
    logfile_line = f'logfile "{log_file}"' if log_file else 'logfile ""'
    return (
        "bind 127.0.0.1\n"
        f"port {port}\n"
        "protected-mode yes\n"
        "daemonize no\n"
        "supervised no\n"
        f"requirepass {password}\n"
        f"dir {data_dir}\n"
        "appendonly yes\n"
        "appendfsync always\n"
        "no-appendfsync-on-rewrite no\n"
        "aof-load-truncated no\n"
        "auto-aof-rewrite-percentage 100\n"
        "auto-aof-rewrite-min-size 16mb\n"
        f"maxmemory {memory_bytes}\n"
        "maxmemory-policy noeviction\n"
        "set-proc-title no\n"
        'save ""\n'
        "loglevel warning\n"
        f"{logfile_line}\n"
    )


def build_host_config(
    *,
    state_dir: Path,
    capture_layout_parent: Path,
    deployment_id: str,
    center_id: str,
    node_id: str = "host-runtime",
    namespace: str = DEFAULT_NAMESPACE,
    host_bind: str = "127.0.0.1:9000",
    artifact_address: str = "127.0.0.1:9100",
    firecracker: Path = Path("/usr/bin/firecracker"),
    jailer: Path = Path("/usr/bin/jailer"),
    kernel: Path = Path("/var/lib/sandproof-host/control/bootstrap/kernel"),
    rootfs: Path = Path("/var/lib/sandproof-host/control/bootstrap/rootfs.ext4"),
    cgroup_parent: Path = Path("/sys/fs/cgroup/sandproof-vms"),
    uid_base: int = DEFAULT_UID_BASE,
    vcpu_count: int = 1,
    memory_mib: int = 128,
    max_active: int = 2,
    retention_slots: int = 4,
    center_uid: int | None = None,
    redis_uid: int | None = None,
    chattr_path: Path = Path("/usr/bin/chattr"),
    lsattr_path: Path = Path("/usr/bin/lsattr"),
    project_id: int = DEFAULT_PROJECT_ID,
    public_ipv4_enabled: bool = False,
) -> dict[str, Any]:
    """Generate a complete ``host.json`` matching ``crates/host/server/src/linux/host_entry/configuration.rs``."""
    host_root = state_dir / "host"
    host_control = host_root / "control"
    host_tls = host_control / "tls"
    chroot_base = capture_layout_parent / "v"
    capture_store = capture_layout_parent / "s"

    # Fail closed if chroot_base violates Linux 108-byte sun_path limit.
    budget = validate_sun_path(
        chroot_base,
        namespace=namespace,
        firecracker_name=firecracker.name,
    )
    if not budget.valid:
        raise OpsError(
            f"chroot_base {chroot_base} violates Linux sun_path limit "
            f"({budget.encoded_bytes} >= {UNIX_SUN_PATH_MAX} bytes); "
            "use allocate_short_alias('/run/cb/<4-char>')"
        )

    kernel_sha, kernel_size = _sha256_or_zero(kernel)
    rootfs_sha, rootfs_size = _sha256_or_zero(rootfs)
    kernel_bytes = max(kernel_size, 64 * MIB)
    rootfs_bytes = max(rootfs_size, 1 * GIB)
    rootfs_budget_bytes = max(rootfs_bytes * max_active, 2 * GIB)
    host_mem_per_vm = (memory_mib + 1) * MIB + 1 * MIB  # >= (memory_mib * MiB) + overhead
    max_memory_total = host_mem_per_vm * max_active
    cleanup_reserve = 9498001408  # covers full 8.69 GiB online SQLite/WAL/SHM envelope
    max_disk_global = rootfs_budget_bytes + cleanup_reserve
    material_hard_bytes = 16 * GIB
    material_hard_inodes = 65536
    max_transfers = 8

    effective_center_uid = center_uid if center_uid is not None else os.geteuid()
    effective_redis_uid = redis_uid if redis_uid is not None else os.geteuid()

    template_cache = {
        "namespace": namespace,
        "root": str(host_root / "template-cache"),
        "max_entries": 2,
        "max_downloads": 1,
        "max_entry_bytes": rootfs_budget_bytes,
        "artifact_bytes": rootfs_budget_bytes * 2,
        "temporary_bytes": rootfs_budget_bytes,
        "metadata_bytes": 282624,
        "inode_budget": 19,
    }

    data_transfer = {
        "file_upload_bytes": 64 * MIB,
        "file_download_bytes": 96 * MIB,
        "command_input_bytes": 8 * MIB,
        "rpc_request_bytes": 65536,
        "rpc_response_bytes": 1 * MIB,
        "max_transfers": max_transfers,
        "max_transfers_per_vm": 4,
        "control_reserve": 1,
        "request_idle_seconds": 30,
        "file_idle_seconds": 30,
        "write_idle_seconds": 30,
    }

    descriptor = {
        "template_id": "base",
        "revision": "r1",
        "owner": None,
        "kernel": {
            "path": str(kernel),
            "sha256": kernel_sha,
            "size_bytes": kernel_bytes,
        },
        "rootfs": {
            "path": str(rootfs),
            "sha256": rootfs_sha,
            "size_bytes": rootfs_bytes,
        },
        "resources": {
            "cpu_count": vcpu_count,
            "memory_mib": memory_mib,
            "host_memory_bytes": host_mem_per_vm,
            "disk_bytes": rootfs_bytes,
        },
        "envd_version": "0.9.0",
        "startup": {
            "workdir": "/home/user",
            "argv": [],
            "env_vars": {},
            "user": "user",
        },
    }

    config: dict[str, Any] = {
        "native": {
            "namespace": namespace,
            "database": str(host_root / "db" / "controller.db"),
            "node_state_dir": str(host_root / "state"),
            "jailer": str(jailer),
            "firecracker": str(firecracker),
            "chroot_base": str(chroot_base),
            "kernel": str(kernel),
            "rootfs": str(rootfs),
            "uid_base": uid_base,
            "bounded_host": {
                "physical_storage": {
                    "version": 1,
                    "coordination_file": str(host_root / "physical-profile"),
                    "pools": [
                        {
                            "role": "runtime",
                            "namespace": namespace,
                            "database": str(host_root / "db" / "controller.db"),
                            "node_state_dir": str(host_root / "state"),
                            "chroot_base": str(chroot_base),
                            "rootfs_budget_bytes": rootfs_budget_bytes,
                            "max_host_slots": max_active,
                            "kernel_copy_bytes": kernel_bytes,
                            "runtime_copy_bytes": 16 * MIB,
                            "cleanup_reserve_bytes": cleanup_reserve,
                            "host_metadata_bytes": 768 * MIB,
                            "host_metadata_inodes": 2048,
                            "jail_inodes_per_slot": 12,
                        }
                    ],
                    "public_build": None,
                    "host_template_caches": [dict(template_cache)],
                    "service_data": [
                        {
                            "root": str(state_dir / "center"),
                            "owner_uid": effective_center_uid,
                            "peak_bytes": 12 * GIB,
                            "inode_budget": 4096,
                        },
                        {
                            "root": str(state_dir / "redis"),
                            "owner_uid": effective_redis_uid,
                            "peak_bytes": 1 * GIB,
                            "inode_budget": 4096,
                        },
                        {
                            "root": str(host_control),
                            "owner_uid": 0,
                            "peak_bytes": 2 * GIB,
                            "inode_budget": 1024,
                        },
                        {
                            "root": str(capture_store),
                            "owner_uid": 0,
                            "peak_bytes": material_hard_bytes,
                            "inode_budget": material_hard_inodes,
                            "on_demand_capture": True,
                        },
                    ],
                    "filesystem_overhead_bytes": 32 * MIB,
                    "filesystem_overhead_inodes": 131072,
                },
                "console_policy": "discard",
                "maintenance": {
                    "max_retained_results": 128,
                    "max_host_slots": max_active,
                    "windows": {
                        "max_open_windows": 2,
                        "max_duration_ms": 1000,
                    },
                },
                "uid_base": uid_base,
                "uplink_base": 0,
            },
            "maintenance": {
                "capacity": {
                    "max_live_sandboxes": 64,
                    "max_sql_rows": 8192,
                    "max_sql_bytes": 256 * MIB,
                    "max_sql_value_bytes": 16 * MIB,
                    "max_receipt_bytes": 16384,
                    "max_transaction_inputs": 4,
                    "max_transaction_bytes": 32768,
                    "max_database_bytes": 4 * GIB,
                    "max_wal_bytes": 4321181696,
                    "max_shm_bytes": 9 * MIB,
                    "checkpoint_scratch_bytes": 64 * MIB,
                    "max_online_storage_bytes": 8692695040,
                },
                "retention_ms": 60000,
                "max_operations_per_sandbox": 8,
                "max_checkpoint_bytes": 32 * MIB,
                "max_records": 10000,
                "max_references": 4194304,
                "max_tail_inputs": 1000,
                "max_tail_bytes": 4 * MIB,
                "max_input_bytes": 8192,
                "prune_batch_rows": 7,
            },
            "vcpu_count": vcpu_count,
            "memory_mib": memory_mib,
            "host_resources": {
                "cgroup_parent": str(cgroup_parent),
                "memory_max_bytes": host_mem_per_vm,
            },
            "file_policy_digest": 1,
            "max_active_global": max_active,
            "max_active_per_tenant": max_active,
            "max_disk_bytes_global": max_disk_global,
            "max_disk_bytes_per_tenant": rootfs_budget_bytes,
            "cleanup_reserve_bytes": cleanup_reserve,
            "max_timeout_secs": 300,
            "max_lifetime_secs": 3600,
            "startup_timeout_secs": 300,
            "default_timeout_secs": 300,
            "public_ipv4_enabled": public_ipv4_enabled,
            "expiry_scan_seconds": 1,
            "data_transfer": data_transfer,
            "templates": {
                "templates": [descriptor],
                "aliases": {"default": "base"},
                "compute_limits": {
                    "max_vcpus_global": vcpu_count * max_active,
                    "max_vcpus_per_tenant": vcpu_count * max_active,
                    "max_memory_bytes_global": max_memory_total,
                    "max_memory_bytes_per_tenant": max_memory_total,
                },
            },
        },
        "inbox": {
            "center": {
                "deployment": deployment_id,
                "center": center_id,
            },
            "node": {
                "deployment_id": deployment_id,
                "node_id": node_id,
                "node_generation": 1,
            },
            "host_epoch": None,
            "max_sessions": retention_slots,
            "max_operations_per_session": 8,
            "max_options_bytes": 4096,
            "max_profile_bytes": 4096,
            "max_manifest_bytes": 32768,
        },
        "protected_bootstrap_path": str(host_control / "host-bootstrap.json"),
        "source_observation": {
            "max_work_bytes": 65536,
            "max_configuration_bytes": 16384,
            "max_executable_bytes": 64 * MIB,
            "max_kernel_bytes": 256 * MIB,
            "max_disk_bytes": rootfs_budget_bytes,
            "max_material_bytes": material_hard_bytes,
        },
        "internal": {
            "bind": host_bind,
            "max_connections": max_transfers + 4,
            "handshake_timeout_ms": 2000,
            "request_timeout_ms": 10000,
            "tls": {
                "identity_chain": [str(host_tls / "host.der")],
                "private_key": str(host_tls / "host-key.der"),
                "roots": [str(host_tls / "ca.der")],
                "center_leaves": [str(host_tls / "center.der")],
            },
        },
        "template_cache": template_cache,
        "artifact_source": {
            "address": artifact_address,
            "server_name": "center.test",
            "tls": {
                "identity_chain": [str(host_tls / "host.der")],
                "private_key": str(host_tls / "host-key.der"),
                "roots": [str(host_tls / "ca.der")],
                "artifact_leaves": [str(host_tls / "center.der")],
            },
            "max_connections": 1,
            "handshake_timeout_ms": 2000,
            "request_timeout_ms": 10000,
            "download_timeout_ms": 900000,
            "idle_timeout_ms": 30000,
        },
        "capture": {
            "layout_parent": str(capture_layout_parent),
            "layout_binding": list(hashlib.sha256(f"{deployment_id}:{node_id}".encode()).digest()),
            "state_copy_bytes": 10_000_000,
            "memory_copy_bytes": 4 * GIB,
            "disk_copy_bytes": rootfs_budget_bytes,
            "api_timeout_ms": 30000,
            "worker_timeout_ms": 300000,
            "material_project": {
                "project_id": project_id,
                "hard_bytes": material_hard_bytes,
                "hard_inodes": material_hard_inodes,
                "chattr": {
                    "path": str(chattr_path),
                    "sha256": _sha256_bytes_or_default(chattr_path, 2),
                },
                "lsattr": {
                    "path": str(lsattr_path),
                    "sha256": _sha256_bytes_or_default(lsattr_path, 3),
                },
            },
        },
    }
    validate_host_config(config)
    return config


def build_center_config(
    *,
    state_dir: Path,
    host_config: dict[str, Any],
    api_key: str,
    redis_password: str,
    public_bind: str = "127.0.0.1:3000",
    redis_address: str = "127.0.0.1:6379",
    redis_username: str = "default",
    domain: str = "certibox.local",
) -> dict[str, Any]:
    """Generate a complete ``center.json`` matching ``crates/center/service/src/deployment.rs``."""
    if len(api_key) < 32 or not all(33 <= ord(ch) <= 126 for ch in api_key):
        raise ValueError("api_key must be >= 32 printable ASCII characters (no spaces)")

    center_root = state_dir / "center"
    center_control = center_root / "control"
    center_tls = center_control / "tls"

    native = host_config["native"]
    inbox = host_config["inbox"]
    node_identity = inbox["node"]
    deployment_id = node_identity["deployment_id"]
    center_id = inbox["center"]["center"]
    retention_slots = inbox["max_sessions"]
    data_transfer = dict(native["data_transfer"])
    max_transfers = int(data_transfer["max_transfers"])

    compute = native["templates"]["compute_limits"]
    platform_limit = {
        "instances": native["max_active_global"],
        "cpu": compute["max_vcpus_global"],
        "memory_bytes": compute["max_memory_bytes_global"],
        "disk_bytes": native["max_disk_bytes_global"] - native["cleanup_reserve_bytes"],
    }
    tenant_limit = {
        "instances": native["max_active_per_tenant"],
        "cpu": compute["max_vcpus_per_tenant"],
        "memory_bytes": compute["max_memory_bytes_per_tenant"],
        "disk_bytes": native["max_disk_bytes_per_tenant"],
    }

    center_templates: list[dict[str, Any]] = []
    registrations: list[dict[str, str]] = []
    for item in native["templates"]["templates"]:
        copied = json.loads(json.dumps(item))
        copied["kernel"]["path"] = str(center_root / "assets" / "kernel")
        copied["rootfs"]["path"] = str(center_root / "assets" / "rootfs.ext4")
        center_templates.append(copied)
        registrations.append(
            {
                "revision": f"{item['template_id']}-{item['revision']}",
                "template_id": item["template_id"],
            }
        )

    common_tls = {
        "certificate_chain_der": [str(center_tls / "center.der")],
        "private_key_der": str(center_tls / "center-key.der"),
        "trusted_roots_der": [str(center_tls / "ca.der")],
    }

    config: dict[str, Any] = {
        "deployment_id": deployment_id,
        "center_id": center_id,
        "bind": public_bind,
        "domain": domain,
        "credentials": [{"tenant": 1, "secret": api_key}],
        "data_token_key": str(center_control / "token.key"),
        "max_timeout_secs": native["max_timeout_secs"],
        "max_lifetime_secs": native["max_lifetime_secs"],
        "startup_timeout_secs": native["startup_timeout_secs"],
        "reply_timeout_ms": 25000,
        "poll_interval_ms": 100,
        "expiry_scan_ms": native["expiry_scan_seconds"] * 1000,
        "node_observation": {
            "health_window_ms": native["expiry_scan_seconds"] * 1000 + 5000,
            "max_clock_skew_ms": 100,
        },
        "public_ipv4_enabled": native["public_ipv4_enabled"],
        "request_admission": {
            "max_pending_requests": max_transfers + 4,
            "control_reserve": 4,
        },
        "data_transfer": data_transfer,
        "redis": {
            "address": redis_address,
            "username": redis_username,
            "password": redis_password,
            "max_block_bytes": 16 * MIB,
            "memory_bytes": 128 * MIB,
            "operation_timeout_ms": 1000,
            "writer_root": str(center_root / "writer"),
        },
        "tls": {
            **common_tls,
            "max_connections": max_transfers + 4,
            "handshake_timeout_ms": 2000,
            "request_timeout_ms": 10000,
        },
        "bounds": {
            "max_nodes": 1,
            "max_templates_per_node": host_config["template_cache"]["max_entries"],
            "max_sandboxes": retention_slots,
            "operations_per_sandbox": inbox["max_operations_per_session"],
            "max_options_bytes": inbox["max_options_bytes"],
            "result_retention_ms": 300000,
            "platform": platform_limit,
        },
        "tenants": [{"tenant": "1", "limit": tenant_limit}],
        "nodes": [
            {
                "registration": {
                    "identity": dict(node_identity),
                    "role": "runtime",
                    "limit": dict(platform_limit),
                    "mode": "accepting",
                    "healthy_until_ms": 0,
                    "free": {
                        "instances": 0,
                        "cpu": 0,
                        "memory_bytes": 0,
                        "disk_bytes": 0,
                    },
                    "templates": [],
                    "protocol_version": 2,
                    "retention_slots": retention_slots,
                },
                "address": host_config["internal"]["bind"],
                "server_name": "host.test",
                "peer_certificates_der": [str(center_tls / "host.der")],
            }
        ],
        "template_registry": {
            "root": str(center_root / "registry"),
            "max_templates_global": 2,
            "max_templates_per_tenant": 2,
            "max_artifact_bytes_global": 8 * GIB,
            "max_artifact_bytes_per_tenant": 8 * GIB,
            "validation_timeout_secs": 300,
        },
        "metadata_budget": {
            "max_certificate_bytes": 65536,
        },
        "private_builds": None,
        "private_build_boundary": None,
        "templates": {
            "templates": center_templates,
            "aliases": dict(native["templates"]["aliases"]),
            "compute_limits": dict(compute),
        },
        "template_registrations": registrations,
        "artifact_service": {
            "bind": host_config["artifact_source"]["address"],
            "server_name": host_config["artifact_source"]["server_name"],
            "tls": dict(common_tls),
            "max_connections": 4,
            "handshake_timeout_ms": 2000,
            "request_timeout_ms": 10000,
            "stream_timeout_ms": 900000,
        },
    }
    validate_center_config(config)
    return config


def validate_center_config(config: dict[str, Any]) -> None:
    """Validate ``center.json`` keys & cross-field invariants against ``deployment.rs``."""
    keys = set(config.keys())
    unknown = keys - (CENTER_TOP_LEVEL_KEYS | CENTER_OPTIONAL_TOP_LEVEL_KEYS)
    missing = CENTER_TOP_LEVEL_KEYS - keys
    if unknown:
        raise OpsError(f"center.json has unknown fields rejected by deny_unknown_fields: {sorted(unknown)}")
    if missing:
        raise OpsError(f"center.json is missing required fields: {sorted(missing)}")

    dt = config["data_transfer"]
    if set(dt.keys()) != DATA_TRANSFER_KEYS:
        raise OpsError(f"center.json data_transfer key mismatch: {sorted(dt.keys())}")
    if config["tls"]["max_connections"] <= dt["max_transfers"]:
        raise OpsError("center.json tls.max_connections must exceed data_transfer.max_transfers")
    if config["max_timeout_secs"] < 300:
        raise OpsError("center.json max_timeout_secs must be >= 300")
    if config["bounds"]["operations_per_sandbox"] < 4:
        raise OpsError("center.json bounds.operations_per_sandbox must be >= 4")

    bind = config["bind"]
    artifact_bind = config["artifact_service"]["bind"]
    if bind == artifact_bind:
        raise OpsError("center.json bind and artifact_service.bind must differ")

    nodes = config["nodes"]
    if not nodes:
        raise OpsError("center.json requires at least one registered node")
    for node in nodes:
        if node["address"] in (bind, artifact_bind):
            raise OpsError("center.json node address collides with center/artifact bind")
        reg = node["registration"]
        if reg["healthy_until_ms"] != 0 or reg["templates"] != []:
            raise OpsError("center.json initial node registration must have healthy_until_ms=0 and templates=[]")
        if reg["free"] != {"instances": 0, "cpu": 0, "memory_bytes": 0, "disk_bytes": 0}:
            raise OpsError("center.json initial node registration must have zero free resources")


def validate_host_config(config: dict[str, Any]) -> None:
    """Validate ``host.json`` keys & cross-field invariants against ``host_entry/configuration.rs``."""
    keys = set(config.keys())
    unknown = keys - (HOST_TOP_LEVEL_KEYS | HOST_OPTIONAL_TOP_LEVEL_KEYS)
    missing = HOST_TOP_LEVEL_KEYS - keys
    if unknown:
        raise OpsError(f"host.json has unknown fields rejected by deny_unknown_fields: {sorted(unknown)}")
    if missing:
        raise OpsError(f"host.json is missing required fields: {sorted(missing)}")

    native = config["native"]
    unknown_native = set(native.keys()) - HOST_NATIVE_KEYS
    if unknown_native:
        raise OpsError(f"host.json native has unknown fields: {sorted(unknown_native)}")

    if native["default_timeout_secs"] != 300:
        raise OpsError("host.json native.default_timeout_secs must be 300")
    if native["uid_base"] != native["bounded_host"]["uid_base"]:
        raise OpsError("host.json native.uid_base must match bounded_host.uid_base")
    if native["bounded_host"].get("console_policy") != "discard":
        raise OpsError("host.json bounded_host.console_policy must be 'discard'")

    dt = native["data_transfer"]
    if set(dt.keys()) != DATA_TRANSFER_KEYS:
        raise OpsError(f"host.json data_transfer key mismatch: {sorted(dt.keys())}")
    if config["internal"]["max_connections"] <= dt["max_transfers"]:
        raise OpsError("host.json internal.max_connections must exceed data_transfer.max_transfers")

    layout_parent = Path(config["capture"]["layout_parent"])
    if layout_parent / "v" != Path(native["chroot_base"]):
        raise OpsError("host.json capture.layout_parent/v must equal native.chroot_base")
    if config["source_observation"]["max_material_bytes"] != config["capture"]["material_project"]["hard_bytes"]:
        raise OpsError("host.json source_observation.max_material_bytes must equal material_project.hard_bytes")
    if config["source_observation"]["max_disk_bytes"] < config["capture"]["disk_copy_bytes"]:
        raise OpsError("host.json source_observation.max_disk_bytes must be >= capture.disk_copy_bytes")

    cap_online = native["maintenance"]["capacity"]["max_online_storage_bytes"]
    if native["cleanup_reserve_bytes"] < cap_online:
        raise OpsError("host.json cleanup_reserve_bytes must cover max_online_storage_bytes")
    if native["cleanup_reserve_bytes"] >= native["max_disk_bytes_global"]:
        raise OpsError("host.json cleanup_reserve_bytes must be < max_disk_bytes_global")

    budget = validate_sun_path(
        native["chroot_base"],
        namespace=native["namespace"],
        firecracker_name=Path(native["firecracker"]).name,
    )
    if not budget.valid:
        raise OpsError(
            f"host.json chroot_base exceeds Linux sun_path budget "
            f"({budget.encoded_bytes} >= {UNIX_SUN_PATH_MAX})"
        )


# ----------------------------------------------------------------------
# 4. Doctor checks
# ----------------------------------------------------------------------


def _detect_mount_info(target: Path) -> tuple[str, str] | None:
    """Return ``(fstype, mount_options)`` for ``target`` on Linux via ``/proc/mounts``."""
    mounts = Path("/proc/mounts")
    if not mounts.is_file():
        return None
    resolved = target.resolve(strict=False)
    best: tuple[int, str, str] | None = None
    for line in mounts.read_text(encoding="utf-8", errors="replace").splitlines():
        parts = line.split()
        if len(parts) < 4:
            continue
        mount_point, fstype, opts = parts[1], parts[2], parts[3]
        mp = Path(mount_point)
        if resolved == mp or mp in resolved.parents:
            depth = len(mp.parts)
            if best is None or depth > best[0]:
                best = (depth, fstype, opts)
    if best is None:
        return None
    return best[1], best[2]


def run_doctor(
    *,
    state_dir: Path | None = None,
    chroot_base: Path | None = None,
    namespace: str = DEFAULT_NAMESPACE,
    firecracker_name: str = "firecracker",
    openssl_bin: str = "openssl",
) -> DoctorReport:
    """Run static and runtime host diagnostics for CertiBox."""
    checks: list[DoctorCheck] = []
    sys_plat = platform.system().lower()

    # 1. Platform
    if sys_plat == "linux":
        checks.append(DoctorCheck("platform", "ok", f"Linux ({platform.release()})"))
    else:
        checks.append(
            DoctorCheck(
                "platform",
                "warn",
                f"{platform.system()} detected; local KVM host runtime requires Linux",
                remediation="Run SDK, CLI, and MCP client against a Linux CertiBox center via --url / CERTIBOX_URL.",
            )
        )

    # 2. /dev/kvm
    if sys_plat == "linux":
        kvm = Path("/dev/kvm")
        if kvm.exists() and os.access(kvm, os.R_OK | os.W_OK):
            checks.append(DoctorCheck("kvm", "ok", "/dev/kvm is accessible (read/write)"))
        elif kvm.exists():
            checks.append(
                DoctorCheck(
                    "kvm",
                    "fail",
                    "/dev/kvm exists but is not readable/writable by current user",
                    remediation="Run host services as root or grant kvm group permissions.",
                )
            )
        else:
            checks.append(
                DoctorCheck(
                    "kvm",
                    "fail",
                    "/dev/kvm not found",
                    remediation="Enable hardware virtualization (VT-x/AMD-V) and load kvm_intel/kvm_amd.",
                )
            )

    # 3. Required binaries
    required_bins = ["openssl"]
    runtime_bins = [
        "sandproof-center",
        "sandproof-host",
        "redis-server",
        "firecracker",
        "jailer",
        "ip",
        "conntrack",
        "chattr",
        "lsattr",
    ]
    found_req = [b for b in required_bins if shutil.which(b)]
    missing_req = [b for b in required_bins if b not in found_req]
    if missing_req:
        checks.append(
            DoctorCheck(
                "openssl",
                "fail",
                f"missing required binary: {', '.join(missing_req)}",
                remediation="Install OpenSSL CLI (`openssl`) for mTLS DER certificate generation.",
            )
        )
    else:
        checks.append(DoctorCheck("openssl", "ok", f"found {shutil.which('openssl')}"))

    found_rt = [b for b in runtime_bins if shutil.which(b)]
    missing_rt = [b for b in runtime_bins if b not in found_rt]
    if not missing_rt:
        checks.append(DoctorCheck("runtime_binaries", "ok", "all runtime binaries found in PATH"))
    else:
        status = "fail" if sys_plat == "linux" else "warn"
        checks.append(
            DoctorCheck(
                "runtime_binaries",
                status,
                f"missing runtime binaries: {', '.join(missing_rt)}",
                remediation="Build `sandproof-center` & `sandproof-host` and install Firecracker, Jailer, Redis, iproute2, conntrack, e2fsprogs.",
            )
        )

    # 4. sun_path 108-byte static budget check
    effective_chroot = chroot_base or (
        (state_dir / "host" / "capture" / "v") if state_dir else Path("/run/cb/0000/v")
    )
    budget = validate_sun_path(
        effective_chroot,
        namespace=namespace,
        firecracker_name=firecracker_name,
    )
    if budget.valid:
        checks.append(
            DoctorCheck(
                "sun_path_budget",
                "ok",
                f"longest socket path is {budget.encoded_bytes}/{MAX_ENCODED_SOCKET_PATH_BYTES} bytes "
                f"(+NUL={budget.encoded_bytes + 1}/{UNIX_SUN_PATH_MAX}, headroom={budget.remaining_bytes}B)",
            )
        )
    else:
        checks.append(
            DoctorCheck(
                "sun_path_budget",
                "fail",
                f"chroot_base {effective_chroot} produces {budget.encoded_bytes}-byte socket path "
                f"(exceeds Linux sun_path max {MAX_ENCODED_SOCKET_PATH_BYTES} bytes; "
                f"max chroot_base is {budget.max_chroot_base_bytes} bytes)",
                remediation="Use `certibox init` to bind/symlink a short `/run/cb/<4-char>` alias.",
            )
        )

    # 5. Linux XFS prjquota & cgroup v2
    if sys_plat == "linux":
        probe_dir = state_dir or Path("/var/lib")
        mount_info = _detect_mount_info(probe_dir)
        if mount_info is not None:
            fstype, opts = mount_info
            opt_set = set(opts.split(","))
            if fstype == "xfs" and ("prjquota" in opt_set or "pquota" in opt_set):
                checks.append(DoctorCheck("xfs_prjquota", "ok", f"{probe_dir} is on XFS with prjquota"))
            else:
                checks.append(
                    DoctorCheck(
                        "xfs_prjquota",
                        "warn",
                        f"{probe_dir} is on {fstype} (options={opts}); snapshot capture requires XFS with prjquota",
                        remediation="Mount capture storage on XFS with `-o prjquota`.",
                    )
                )
        cgroup_ctrl = Path("/sys/fs/cgroup/cgroup.controllers")
        if cgroup_ctrl.is_file():
            checks.append(DoctorCheck("cgroup_v2", "ok", "unified cgroup v2 hierarchy available"))
        else:
            checks.append(
                DoctorCheck(
                    "cgroup_v2",
                    "fail",
                    "/sys/fs/cgroup/cgroup.controllers not found",
                    remediation="Boot Linux with unified cgroup v2 enabled.",
                )
            )

    # 6. Existing TLS material expiry check (if state_dir already initialized)
    if state_dir is not None:
        center_cert = state_dir / "center" / "control" / "tls" / "center.der"
        if center_cert.is_file() and shutil.which(openssl_bin):
            try:
                info = inspect_tls_cert(center_cert, openssl_bin=openssl_bin)
                days_left = info.get("days_remaining")
                if isinstance(days_left, (int, float)) and days_left < 30:
                    checks.append(
                        DoctorCheck(
                            "tls_expiry",
                            "warn",
                            f"center leaf certificate expires in {days_left:.1f} days ({info.get('not_after')})",
                            remediation="Run `certibox tls renew` to rotate local mTLS leaf certs.",
                        )
                    )
                else:
                    checks.append(
                        DoctorCheck(
                            "tls_expiry",
                            "ok",
                            f"center leaf certificate valid ({days_left} days remaining)",
                        )
                    )
            except OpsError as exc:
                checks.append(DoctorCheck("tls_expiry", "fail", str(exc)))

    return DoctorReport(platform=sys_plat, checks=checks)


def format_doctor_report(report: DoctorReport) -> str:
    """Format a :class:`DoctorReport` as a clean human-readable checklist."""
    badges = {"ok": "[PASS]", "warn": "[WARN]", "fail": "[FAIL]"}
    lines = [f"CertiBox Doctor ({report.platform})"]
    for item in report.checks:
        lines.append(f"  {badges.get(item.status, '[????]')} {item.name}: {item.detail}")
        if item.remediation:
            lines.append(f"         -> {item.remediation}")
    summary = "READY" if report.ok else "ISSUES DETECTED"
    lines.append(f"Summary: {summary}")
    return "\n".join(lines)


# ----------------------------------------------------------------------
# 5. Deployment lifecycle: init / up / down / status / logs
# ----------------------------------------------------------------------


def default_state_dir() -> Path:
    env = os.environ.get("CERTIBOX_STATE_DIR")
    if env:
        return Path(env)
    if os.geteuid() == 0:
        return Path("/var/lib/certibox")
    return Path.home() / ".local" / "share" / "certibox"


def _free_loopback_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def init_deployment(
    state_dir: str | Path,
    *,
    public_bind: str = "127.0.0.1:3000",
    host_bind: str | None = None,
    artifact_bind: str | None = None,
    redis_port: int | None = None,
    alias_root: Path = DEFAULT_ALIAS_ROOT,
    firecracker: Path | None = None,
    jailer: Path | None = None,
    kernel: Path | None = None,
    rootfs: Path | None = None,
    cgroup_parent: Path = Path("/sys/fs/cgroup/sandproof-vms"),
    namespace: str = DEFAULT_NAMESPACE,
    tls_days: int = DEFAULT_TLS_DAYS,
    prefer_bind_mount: bool = True,
    openssl_bin: str = "openssl",
) -> dict[str, Any]:
    """Initialize a private CertiBox local deployment directory, mTLS certs, and configs."""
    root = Path(state_dir).resolve(strict=False)
    for sub in (
        root,
        root / "center" / "control",
        root / "center" / "registry" / "inbox",
        root / "center" / "registry" / "artifacts",
        root / "center" / "assets",
        root / "center" / "writer",
        root / "host" / "control",
        root / "host" / "db",
        root / "host" / "state",
        root / "host" / "capture" / "v",
        root / "host" / "capture" / "s",
        root / "host" / "template-cache" / "inbox",
        root / "host" / "template-cache" / "artifacts",
        root / "redis" / "data",
        root / "logs",
        root / "run",
    ):
        sub.mkdir(parents=True, exist_ok=True, mode=0o700)
        os.chmod(sub, 0o700)

    # Touch empty .cache.lock and physical-profile coordination file if absent.
    for empty_file in (
        root / "host" / "template-cache" / ".cache.lock",
        root / "host" / "physical-profile",
    ):
        if not empty_file.exists():
            _write_private_bytes(empty_file, b"")

    fc_path = firecracker or Path(shutil.which("firecracker") or "/usr/bin/firecracker")
    jailer_path = jailer or Path(shutil.which("jailer") or "/usr/bin/jailer")
    kernel_path = kernel or (root / "host" / "control" / "bootstrap" / "kernel")
    rootfs_path = rootfs or (root / "host" / "control" / "bootstrap" / "rootfs.ext4")

    raw_capture_parent = root / "host" / "capture"
    direct_budget = validate_sun_path(
        raw_capture_parent / "v",
        namespace=namespace,
        firecracker_name=fc_path.name,
    )
    if direct_budget.valid:
        alias = ShortPathAlias(
            alias_path=raw_capture_parent,
            target_path=raw_capture_parent,
            mode="direct",
        )
    else:
        alias = allocate_short_alias(
            raw_capture_parent,
            alias_root=alias_root,
            namespace=namespace,
            firecracker_name=fc_path.name,
            prefer_bind_mount=prefer_bind_mount,
            materialize=True,
        )

    tls_bundle = generate_tls_material(root, days=tls_days, openssl_bin=openssl_bin)

    api_key = "cb_" + secrets.token_hex(24)  # 51 chars, printable ASCII
    redis_password = secrets.token_hex(24)
    token_key_path = root / "center" / "control" / "token.key"
    _write_private_bytes(token_key_path, secrets.token_bytes(32))

    resolved_host_bind = host_bind or f"127.0.0.1:{_free_loopback_port()}"
    resolved_artifact_bind = artifact_bind or f"127.0.0.1:{_free_loopback_port()}"
    resolved_redis_port = redis_port or _free_loopback_port()
    deployment_id = f"cb-{secrets.token_hex(8)}"
    center_id = "center-local"

    host_cfg = build_host_config(
        state_dir=root,
        capture_layout_parent=alias.alias_path,
        deployment_id=deployment_id,
        center_id=center_id,
        namespace=namespace,
        host_bind=resolved_host_bind,
        artifact_address=resolved_artifact_bind,
        firecracker=fc_path,
        jailer=jailer_path,
        kernel=kernel_path,
        rootfs=rootfs_path,
        cgroup_parent=cgroup_parent,
    )
    center_cfg = build_center_config(
        state_dir=root,
        host_config=host_cfg,
        api_key=api_key,
        redis_password=redis_password,
        public_bind=public_bind,
        redis_address=f"127.0.0.1:{resolved_redis_port}",
    )
    redis_conf = build_redis_config(
        root / "redis",
        port=resolved_redis_port,
        password=redis_password,
        log_file=root / "logs" / "redis.log",
    )

    host_cfg_path = root / "host" / "control" / "host.json"
    center_cfg_path = root / "center" / "control" / "center.json"
    redis_conf_path = root / "redis" / "redis.conf"
    api_key_path = root / "run" / "api.key"
    meta_path = root / "run" / "deployment.json"

    _write_private_bytes(host_cfg_path, json.dumps(host_cfg, indent=2).encode("utf-8"))
    _write_private_bytes(center_cfg_path, json.dumps(center_cfg, indent=2).encode("utf-8"))
    _write_private_bytes(redis_conf_path, redis_conf.encode("utf-8"))
    _write_private_bytes(api_key_path, (api_key + "\n").encode("utf-8"))

    metadata = {
        "schema_version": 1,
        "deployment_id": deployment_id,
        "state_dir": str(root),
        "api_url": f"http://{public_bind}",
        "api_key_file": str(api_key_path),
        "center_config": str(center_cfg_path),
        "host_config": str(host_cfg_path),
        "redis_config": str(redis_conf_path),
        "redis_address": f"127.0.0.1:{resolved_redis_port}",
        "short_alias": alias.to_dict(),
        "sun_path": validate_sun_path(
            alias.chroot_base,
            namespace=namespace,
            firecracker_name=fc_path.name,
        ).to_dict(),
        "tls": tls_bundle.to_dict(),
        "initialized_services": False,
    }
    _write_private_bytes(meta_path, json.dumps(metadata, indent=2).encode("utf-8"))
    return metadata


def _wait_redis_pong(address: str, password: str, *, timeout: float = 10.0) -> None:
    host, raw_port = address.rsplit(":", 1)
    port = int(raw_port)
    pw_bytes = password.encode("utf-8")
    wire = (
        f"*2\r\n$4\r\nAUTH\r\n${len(pw_bytes)}\r\n".encode("ascii")
        + pw_bytes
        + b"\r\n*1\r\n$4\r\nPING\r\n"
    )
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            with socket.create_connection((host, port), timeout=1.0) as conn:
                conn.sendall(wire)
                with conn.makefile("rb") as incoming:
                    auth_line = incoming.readline(64)
                    ping_line = incoming.readline(64)
                    if auth_line == b"+OK\r\n" and ping_line == b"+PONG\r\n":
                        return
        except OSError:
            pass
        time.sleep(0.1)
    raise OpsError(f"Redis at {address} did not respond to AUTH+PING within {timeout}s")


def _is_zombie(pid: int) -> bool:
    """Return True if ``pid`` is a terminated zombie awaiting waitpid."""
    if sys.platform == "linux":
        try:
            stat_text = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8", errors="replace")
            fields = stat_text.rsplit(")", 1)[1].split()
            return bool(fields) and fields[0] == "Z"
        except (OSError, IndexError):
            return False
    try:
        out = subprocess.check_output(
            ["ps", "-o", "state=", "-p", str(pid)],
            stderr=subprocess.DEVNULL,
            text=True,
            timeout=2.0,
        ).strip()
        return out.startswith("Z")
    except (OSError, subprocess.SubprocessError):
        return False


def _pid_alive(pid: int) -> bool:
    if pid <= 0:
        return False
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return not _is_zombie(pid)


def _stop_pid(pid: int, *, force: bool = False, timeout: float = 10.0) -> bool:
    if not _pid_alive(pid):
        return True
    sig = signal.SIGKILL if force else signal.SIGTERM
    try:
        os.kill(pid, sig)
    except ProcessLookupError:
        return True
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if not _pid_alive(pid):
            return True
        time.sleep(0.05)
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        return True
    kill_deadline = time.monotonic() + 3.0
    while time.monotonic() < kill_deadline:
        if not _pid_alive(pid):
            return True
        time.sleep(0.05)
    return not _pid_alive(pid)


def _load_deployment_meta(state_dir: Path) -> dict[str, Any]:
    meta_path = state_dir / "run" / "deployment.json"
    if not meta_path.is_file():
        raise OpsError(
            f"deployment not initialized in {state_dir}; run `certibox init --state-dir {state_dir}` first"
        )
    return json.loads(meta_path.read_text(encoding="utf-8"))


def up_deployment(
    state_dir: str | Path,
    *,
    auto_init: bool = False,
    wait_ready_timeout: float = 30.0,
    center_bin: str | None = None,
    host_bin: str | None = None,
    redis_bin: str | None = None,
) -> dict[str, Any]:
    """Start local Redis, ``sandproof-host``, and ``sandproof-center`` and wait for readiness."""
    root = Path(state_dir).resolve(strict=False)
    meta_path = root / "run" / "deployment.json"
    if not meta_path.is_file():
        if auto_init:
            init_deployment(root)
        else:
            raise OpsError(
                f"deployment not initialized in {root}; run `certibox init` or pass --auto-init"
            )
    meta = _load_deployment_meta(root)

    resolved_redis = redis_bin or shutil.which("redis-server")
    resolved_host = host_bin or shutil.which("sandproof-host")
    resolved_center = center_bin or shutil.which("sandproof-center")
    missing = [
        name
        for name, path in (
            ("redis-server", resolved_redis),
            ("sandproof-host", resolved_host),
            ("sandproof-center", resolved_center),
        )
        if not path
    ]
    if missing:
        raise OpsError(f"cannot start CertiBox; missing binaries: {', '.join(missing)}")

    center_cfg_path = Path(meta["center_config"])
    host_cfg_path = Path(meta["host_config"])
    redis_conf_path = Path(meta["redis_config"])
    center_cfg = json.loads(center_cfg_path.read_text(encoding="utf-8"))
    host_cfg = json.loads(host_cfg_path.read_text(encoding="utf-8"))
    logs_dir = root / "logs"
    logs_dir.mkdir(parents=True, exist_ok=True, mode=0o700)

    state_file = root / "run" / "state.json"
    if state_file.is_file():
        existing = json.loads(state_file.read_text(encoding="utf-8"))
        alive = {
            role: pid
            for role, pid in existing.get("pids", {}).items()
            if isinstance(pid, int) and _pid_alive(pid)
        }
        if alive:
            raise OpsError(
                f"CertiBox services already running ({alive}); run `certibox down` first"
            )

    pids: dict[str, int] = {}
    started_procs: list[tuple[str, subprocess.Popen[bytes]]] = []

    def _spawn(role: str, cmd: list[str]) -> subprocess.Popen[bytes]:
        log_path = logs_dir / f"{role}.log"
        with log_path.open("ab") as log_handle:
            proc = subprocess.Popen(
                cmd,
                stdin=subprocess.DEVNULL,
                stdout=log_handle,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            )
        pids[role] = proc.pid
        started_procs.append((role, proc))
        return proc

    try:
        # 1. Start Redis and wait for AUTH+PING
        _spawn("redis", [str(resolved_redis), str(redis_conf_path)])
        _wait_redis_pong(
            center_cfg["redis"]["address"],
            center_cfg["redis"]["password"],
            timeout=min(10.0, wait_ready_timeout),
        )

        # 2. First-boot explicit provisioning & initialization
        if not meta.get("initialized_services", False):
            subprocess.run(
                [str(resolved_host), "provision-capture-layout", "--config", str(host_cfg_path)],
                check=True,
                capture_output=True,
                text=True,
                timeout=30,
            )
            boot = subprocess.run(
                [str(resolved_host), "provision-bootstrap", "--config", str(host_cfg_path)],
                check=True,
                capture_output=True,
                text=True,
                timeout=30,
            )
            host_cfg["inbox"]["host_epoch"] = json.loads(boot.stdout)
            _write_private_bytes(host_cfg_path, json.dumps(host_cfg, indent=2).encode("utf-8"))
            subprocess.run(
                [str(resolved_host), "initialize", "--config", str(host_cfg_path)],
                check=True,
                capture_output=True,
                text=True,
                timeout=30,
            )

        # 3. Start host
        _spawn("host", [str(resolved_host), "serve", "--config", str(host_cfg_path)])

        # 4. Initialize center on first boot, then start center
        if not meta.get("initialized_services", False):
            subprocess.run(
                [str(resolved_center), "initialize", "--config", str(center_cfg_path)],
                check=True,
                capture_output=True,
                text=True,
                timeout=30,
            )
            meta["initialized_services"] = True
            _write_private_bytes(meta_path, json.dumps(meta, indent=2).encode("utf-8"))

        _spawn("center", [str(resolved_center), "serve", "--config", str(center_cfg_path)])

        runtime_state = {
            "schema_version": 1,
            "deployment_id": meta["deployment_id"],
            "api_url": meta["api_url"],
            "pids": pids,
            "short_alias": meta.get("short_alias"),
            "started_at": datetime.now(timezone.utc).isoformat(),
        }
        _write_private_bytes(state_file, json.dumps(runtime_state, indent=2).encode("utf-8"))

        # 5. Wait for readyz (gracefully falling back to /v2/sandboxes if readyz absent)
        api_key = Path(meta["api_key_file"]).read_text(encoding="utf-8").strip()
        client = CertiBoxClient(meta["api_url"], api_key)
        deadline = time.monotonic() + wait_ready_timeout
        ready_payload: dict[str, Any] | None = None
        while time.monotonic() < deadline:
            for role, proc in started_procs:
                if proc.poll() is not None:
                    raise OpsError(
                        f"service {role} exited prematurely with code {proc.returncode}; "
                        f"check {logs_dir / (role + '.log')}"
                    )
            try:
                status = client.readyz()
                if status.ready:
                    ready_payload = status.to_dict()
                    break
            except CertiBoxError as exc:
                if exc.status_code == 404:
                    # Older center without /sandproof/readyz: verify management listener responds.
                    try:
                        client.list(limit=1)
                        ready_payload = {"ready": True, "fallback": "/v2/sandboxes"}
                        break
                    except CertiBoxError:
                        pass
            time.sleep(0.2)
        if ready_payload is None:
            raise OpsError(f"CertiBox services did not become ready within {wait_ready_timeout}s")
        return {**runtime_state, "readyz": ready_payload}
    except BaseException:
        for role in ("center", "host", "redis"):
            if role in pids:
                _stop_pid(pids[role], force=True)
        raise


def verify_zero_residue(state_dir: str | Path) -> dict[str, Any]:
    """Verify no tracked processes, stale aliases, or orphaned PID state remain."""
    root = Path(state_dir).resolve(strict=False)
    state_file = root / "run" / "state.json"
    survivors: dict[str, int] = {}
    alias_leftover: str | None = None

    if state_file.is_file():
        state = json.loads(state_file.read_text(encoding="utf-8"))
        for role, pid in state.get("pids", {}).items():
            if isinstance(pid, int) and _pid_alive(pid):
                survivors[role] = pid
        alias = state.get("short_alias")
        if isinstance(alias, dict) and alias.get("mode") != "direct":
            alias_path = Path(alias["alias_path"])
            if alias_path.is_symlink() or _is_mountpoint(alias_path):
                alias_leftover = str(alias_path)

    return {
        "clean": not survivors and alias_leftover is None,
        "surviving_pids": survivors,
        "alias_leftover": alias_leftover,
    }


def down_deployment(
    state_dir: str | Path,
    *,
    force: bool = False,
    cleanup_alias: bool = True,
) -> dict[str, Any]:
    """Stop tracked center/host/redis processes, clean short aliases, and verify zero residue."""
    root = Path(state_dir).resolve(strict=False)
    state_file = root / "run" / "state.json"
    stopped: dict[str, bool] = {}
    alias_removed = False

    if state_file.is_file():
        state = json.loads(state_file.read_text(encoding="utf-8"))
        pids = state.get("pids", {})
        for role in ("center", "host", "redis"):
            pid = pids.get(role)
            if isinstance(pid, int):
                stopped[role] = _stop_pid(pid, force=force)
        alias = state.get("short_alias")
        if cleanup_alias and isinstance(alias, dict):
            alias_removed = cleanup_short_alias(alias)
        residue = verify_zero_residue(root)
        if residue["clean"]:
            state_file.unlink(missing_ok=True)
        return {
            "stopped": stopped,
            "alias_removed": alias_removed,
            "residue": residue,
        }

    # Even if state.json is absent, clean any recorded short alias from deployment.json if requested.
    meta_path = root / "run" / "deployment.json"
    if cleanup_alias and meta_path.is_file():
        meta = json.loads(meta_path.read_text(encoding="utf-8"))
        alias = meta.get("short_alias")
        if isinstance(alias, dict):
            alias_removed = cleanup_short_alias(alias)

    return {
        "stopped": stopped,
        "alias_removed": alias_removed,
        "residue": verify_zero_residue(root),
    }


def deployment_status(
    state_dir: str | Path,
    *,
    api_url: str | None = None,
    api_key: str | None = None,
) -> dict[str, Any]:
    """Inspect local process liveness and live ``GET /sandproof/readyz`` status."""
    root = Path(state_dir).resolve(strict=False)
    state_file = root / "run" / "state.json"
    meta_path = root / "run" / "deployment.json"

    services: dict[str, dict[str, Any]] = {}
    resolved_url = api_url
    resolved_key = api_key

    if meta_path.is_file():
        meta = json.loads(meta_path.read_text(encoding="utf-8"))
        resolved_url = resolved_url or meta.get("api_url")
        if not resolved_key and meta.get("api_key_file"):
            key_path = Path(meta["api_key_file"])
            if key_path.is_file():
                resolved_key = key_path.read_text(encoding="utf-8").strip()

    if state_file.is_file():
        state = json.loads(state_file.read_text(encoding="utf-8"))
        for role, pid in state.get("pids", {}).items():
            services[role] = {
                "pid": pid,
                "alive": isinstance(pid, int) and _pid_alive(pid),
            }

    readyz_data: dict[str, Any] | None = None
    readyz_error: str | None = None
    if resolved_url and resolved_key:
        try:
            client = CertiBoxClient(resolved_url, resolved_key, timeout=5.0)
            readyz_data = client.readyz().to_dict()
        except CertiBoxError as exc:
            readyz_error = str(exc)

    return {
        "state_dir": str(root),
        "api_url": resolved_url,
        "services": services,
        "readyz": readyz_data,
        "readyz_error": readyz_error,
    }


def read_logs(
    state_dir: str | Path,
    *,
    service: str = "all",
    tail: int = 100,
) -> dict[str, list[str]]:
    """Return the last ``tail`` lines from service logs under ``state_dir/logs``."""
    root = Path(state_dir).resolve(strict=False)
    logs_dir = root / "logs"
    targets = ("center", "host", "redis") if service == "all" else (service,)
    output: dict[str, list[str]] = {}
    for name in targets:
        if name not in ("center", "host", "redis"):
            raise ValueError(f"unknown service log {name!r}; expected all|center|host|redis")
        path = logs_dir / f"{name}.log"
        if not path.is_file():
            output[name] = []
            continue
        lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
        output[name] = lines[-tail:] if tail > 0 else lines
    return output
