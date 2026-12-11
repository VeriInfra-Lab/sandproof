"""Zero-kernel-patch Linux 6.8 Btrfs subvolume + OverlayFS upper/ delta capture.

Replaces custom DeltaFS ioctls and full 1,536 MiB ext4 copies with mainline
primitives:
  - Btrfs subvolume CoW read-only snapshots during the brief SIGSTOP window
  - Asynchronous post-SIGCONT packing (tar+zstd, squashfs+zstd, or btrfs send -p)
  - Direct multi-layer OverlayFS restore without fixed-size ext4 image staging
"""

from __future__ import annotations

import ctypes
from dataclasses import dataclass
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

from .linux import MS_NODEV, MS_NOSUID, MS_RDONLY, OVERLAY_PATH, _mount

BTRFS = "/usr/bin/btrfs"
ZSTD = "/usr/bin/zstd"
TAR = "/usr/bin/tar"
MKSQUASHFS = "/usr/bin/mksquashfs"
UNSQUASHFS = "/usr/bin/unsquashfs"
MOUNT = "/usr/bin/mount"
UMOUNT = "/usr/bin/umount"

MODES = ("tar_zstd", "squashfs_zstd", "btrfs_send_zstd")
BRANCH_MARKER = ".sandproof-branch-upper"
_BRANCH_ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}")
_MOUNT_LIMIT = 1024 * 1024
_ENV = {"PATH": "/usr/sbin:/usr/bin:/sbin:/bin", "LC_ALL": "C"}
_ZSTD_MAGIC = b"\x28\xb5\x2f\xfd"
_SQUASHFS_MAGIC = b"hsqs"
_BTRFS_STREAM_MAGIC = b"btrfs-stream"


class BtrfsDeltaError(OSError):
    """Raised when a Btrfs/OverlayFS/archive primitive fails."""


@dataclass(frozen=True)
class BranchUpper:
    """Single Btrfs subvolume holding co-located OverlayFS upperdir and workdir.

    OverlayFS requires upperdir and workdir to reside inside the same Btrfs
    subvolume so atomic renames (whiteouts, opaque directories, copy-up) do
    not fail with EXDEV across subvolume boundaries.
    """

    subvol: Path
    upper: Path
    work: Path

    def __fspath__(self) -> str:
        return str(self.upper)


def _canonical_existing(path: str | os.PathLike[str]) -> Path:
    candidate = Path(path)
    resolved = candidate.resolve(strict=True)
    if resolved != candidate or not OVERLAY_PATH.fullmatch(str(resolved)):
        raise ValueError(f"path must be canonical without symlinks: {path}")
    return resolved


def _canonical_new(path: str | os.PathLike[str]) -> Path:
    candidate = Path(path)
    parent = candidate.parent.resolve(strict=True)
    resolved = parent / candidate.name
    if resolved != candidate or not candidate.name or candidate.name in (".", ".."):
        raise ValueError(f"target path parent must be canonical: {path}")
    if not OVERLAY_PATH.fullmatch(str(resolved)):
        raise ValueError(f"invalid overlay path: {path}")
    return resolved


def _mountinfo_entries(inventory: Path = Path("/proc/self/mountinfo")) -> list[tuple[str, str, str]]:
    with inventory.open("r", encoding="utf-8", errors="replace") as stream:
        raw = stream.read(_MOUNT_LIMIT + 1)
    if len(raw) > _MOUNT_LIMIT:
        raise BtrfsDeltaError("mountinfo exceeds bound")
    entries = []
    for line in raw.splitlines():
        before, after = line.split(" - ", 1)
        target = before.split()[4]
        after_fields = after.split()
        fs_type = after_fields[0]
        source = after_fields[1] if len(after_fields) > 1 else ""
        entries.append((target, fs_type, source))
    return entries


def _mount_for_path(path: str | os.PathLike[str]) -> tuple[str, str, str] | None:
    resolved = Path(path).resolve(strict=True)
    best: tuple[str, str, str] | None = None
    best_len = -1
    for target, fs_type, source in _mountinfo_entries():
        target_path = Path(target)
        if resolved == target_path or target_path in resolved.parents:
            if len(target) > best_len:
                best = (target, fs_type, source)
                best_len = len(target)
    return best


def is_btrfs(path: str | os.PathLike[str]) -> bool:
    """Return True if path resides on a mounted Btrfs filesystem."""
    entry = _mount_for_path(path)
    return entry is not None and entry[1] == "btrfs"


def same_btrfs_filesystem(a: str | os.PathLike[str], b: str | os.PathLike[str]) -> bool:
    """Return True if paths a and b live on the same Btrfs filesystem."""
    entry_a = _mount_for_path(a)
    entry_b = _mount_for_path(b)
    if entry_a is None or entry_b is None:
        return False
    return entry_a[1] == "btrfs" and entry_b[1] == "btrfs" and entry_a[2] == entry_b[2]


def is_subvolume(path: str | os.PathLike[str]) -> bool:
    """Return True if path is a Btrfs subvolume root."""
    candidate = Path(path)
    if not candidate.is_dir() or candidate.is_symlink():
        return False
    if not is_btrfs(candidate):
        return False
    try:
        result = subprocess.run(
            [BTRFS, "subvolume", "show", str(candidate)],
            check=False,
            timeout=15,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            env=_ENV,
        )
    except (OSError, subprocess.SubprocessError):
        return False
    return result.returncode == 0


def _run(argv: list[str], *, timeout: int = 120, input_bytes: bytes | None = None) -> subprocess.CompletedProcess[bytes]:
    try:
        result = subprocess.run(
            argv,
            check=False,
            timeout=timeout,
            input=input_bytes,
            stdin=None if input_bytes is not None else subprocess.DEVNULL,
            capture_output=True,
            env=_ENV,
        )
    except (OSError, subprocess.SubprocessError) as error:
        raise BtrfsDeltaError(f"command failed ({argv[0]}): {error}") from error
    if result.returncode != 0:
        detail = (result.stderr or result.stdout or b"").decode("utf-8", errors="replace").strip()
        raise BtrfsDeltaError(f"command {argv[0]} exited {result.returncode}: {detail}")
    return result


def _run_pipeline(
    producer_argv: list[str],
    consumer_argv: list[str],
    *,
    timeout: int = 120,
) -> tuple[bytes, bytes]:
    p1 = None
    p2 = None
    try:
        p1 = subprocess.Popen(
            producer_argv,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=_ENV,
        )
        assert p1.stdout is not None
        p2 = subprocess.Popen(
            consumer_argv,
            stdin=p1.stdout,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=_ENV,
        )
        p1.stdout.close()
        out2, err2 = p2.communicate(timeout=timeout)
        if p1.stderr is not None:
            try:
                err1 = p1.stderr.read()
            finally:
                p1.stderr.close()
        else:
            err1 = b""
        rc1 = p1.wait(timeout=timeout)
    except (OSError, subprocess.SubprocessError) as error:
        for proc in (p2, p1):
            if proc is not None and proc.poll() is None:
                proc.kill()
                proc.wait()
        raise BtrfsDeltaError(f"pipeline failed ({producer_argv[0]} | {consumer_argv[0]}): {error}") from error

    if rc1 != 0 or p2.returncode != 0:
        detail1 = err1.decode("utf-8", errors="replace").strip()
        detail2 = err2.decode("utf-8", errors="replace").strip()
        raise BtrfsDeltaError(
            f"pipeline {producer_argv[0]} ({rc1}) | {consumer_argv[0]} ({p2.returncode}) failed: "
            f"{detail1} {detail2}".strip()
        )
    return out2, err2


def init_branch_upper(
    btrfs_root: str | os.PathLike[str],
    branch_id: str,
    *,
    upper_mode: int = 0o755,
) -> BranchUpper:
    """Create a Btrfs subvolume housing co-located OverlayFS upper/ and work/ dirs."""
    if not isinstance(branch_id, str) or not _BRANCH_ID.fullmatch(branch_id):
        raise ValueError(f"invalid branch_id: {branch_id!r}")
    root = _canonical_existing(btrfs_root)
    if not root.is_dir():
        raise ValueError(f"btrfs_root must be a directory: {root}")
    subvol = root / f"branch-{branch_id}"
    if subvol.exists() or subvol.is_symlink():
        raise FileExistsError(f"branch subvolume already exists: {subvol}")

    _run([BTRFS, "subvolume", "create", str(subvol)], timeout=30)
    upper = subvol / "upper"
    work = subvol / "work"
    marker = subvol / BRANCH_MARKER
    try:
        upper.mkdir(mode=upper_mode)
        upper.chmod(upper_mode)
        work.mkdir(mode=0o700)
        work.chmod(0o700)
        with marker.open("xb") as handle:
            os.fchmod(handle.fileno(), 0o400)
    except BaseException:
        delete_subvolume(subvol, missing_ok=True)
        raise
    return BranchUpper(subvol=subvol, upper=upper, work=work)


def resolve_subvolume(upper_or_subvol: BranchUpper | str | os.PathLike[str]) -> Path:
    """Resolve a BranchUpper, upper/ directory, or subvolume path to its Btrfs subvolume."""
    if isinstance(upper_or_subvol, BranchUpper):
        return _canonical_existing(upper_or_subvol.subvol)
    candidate = _canonical_existing(upper_or_subvol)
    if candidate.name == "upper" and (candidate.parent / BRANCH_MARKER).exists():
        return candidate.parent
    return candidate


def snapshot_slot_path(
    slot: str | os.PathLike[str],
    upper_or_subvol: BranchUpper | str | os.PathLike[str],
    operation_id: str,
) -> Path:
    """Choose a snapshot destination on the same Btrfs filesystem as upper_or_subvol."""
    slot_path = Path(slot)
    subvol = resolve_subvolume(upper_or_subvol)
    if slot_path.is_dir() and same_btrfs_filesystem(slot_path, subvol):
        return slot_path / "snap-ro"
    return subvol.parent / f".snap-{operation_id}"


def snapshot_upper_ro(
    upper_subvol: BranchUpper | str | os.PathLike[str],
    snap_path: str | os.PathLike[str],
) -> Path:
    """Create an O(1) read-only Btrfs CoW snapshot of the branch upper subvolume."""
    src_subvol = resolve_subvolume(upper_subvol)
    dst_snap = _canonical_new(snap_path)
    if dst_snap.exists() or dst_snap.is_symlink():
        raise FileExistsError(f"snapshot path already exists: {dst_snap}")
    _run([BTRFS, "subvolume", "snapshot", "-r", str(src_subvol), str(dst_snap)], timeout=30)
    return dst_snap


def archive_extension(mode: str) -> str:
    if mode == "tar_zstd":
        return ".tar.zst"
    if mode == "squashfs_zstd":
        return ".sqfs"
    if mode == "btrfs_send_zstd":
        return ".send.zst"
    raise ValueError(f"unsupported btrfs delta archive mode: {mode!r}")


def detect_archive_mode(archive_path: str | os.PathLike[str]) -> str:
    path = Path(archive_path)
    name = path.name
    if name.endswith((".tar.zst", ".tar.zstd")):
        return "tar_zstd"
    if name.endswith((".sqfs", ".squashfs")):
        return "squashfs_zstd"
    if name.endswith((".send.zst", ".send.zstd", ".btrfs.zst")):
        return "btrfs_send_zstd"
    with path.open("rb") as stream:
        header = stream.read(4)
    if header == _SQUASHFS_MAGIC:
        return "squashfs_zstd"
    if header == _ZSTD_MAGIC:
        probe = _run([ZSTD, "-d", "-c", str(path)], timeout=30)
        if probe.stdout.startswith(_BTRFS_STREAM_MAGIC):
            return "btrfs_send_zstd"
        return "tar_zstd"
    raise ValueError(f"cannot determine delta archive format: {path}")


def _snapshot_content_dir(snap_ro: Path) -> Path:
    if (snap_ro / BRANCH_MARKER).exists() and (snap_ro / "upper").is_dir():
        return snap_ro / "upper"
    return snap_ro


def pack_delta_archive(
    snap_ro: str | os.PathLike[str],
    output_path: str | os.PathLike[str],
    *,
    parent_snap_ro: str | os.PathLike[str] | None = None,
    mode: str = "tar_zstd",
) -> Path:
    """Pack an immutable read-only Btrfs snapshot asynchronously into a delta archive."""
    if mode not in MODES:
        raise ValueError(f"unsupported btrfs delta archive mode: {mode!r}")
    snap = _canonical_existing(snap_ro)
    if not snap.is_dir():
        raise ValueError(f"snapshot path is not a directory: {snap}")
    out = _canonical_new(output_path)
    if out.exists() or out.is_symlink():
        raise FileExistsError(f"output archive already exists: {out}")

    content_dir = _snapshot_content_dir(snap)
    with tempfile.TemporaryDirectory(prefix=".pack-", dir=out.parent) as tmp_dir:
        staged = Path(tmp_dir) / ("payload" + archive_extension(mode))
        if mode == "tar_zstd":
            _run_pipeline(
                [TAR, "--numeric-owner", "--xattrs", "--xattrs-include=*", "--acls",
                 "-cf", "-", "-C", str(content_dir), "."],
                [ZSTD, "-T0", "-3", "-q", "-o", str(staged)],
                timeout=300,
            )
        elif mode == "squashfs_zstd":
            _run(
                [MKSQUASHFS, str(content_dir), str(staged), "-comp", "zstd",
                 "-no-progress", "-quiet", "-noappend"],
                timeout=300,
            )
        else:
            send_cmd = [BTRFS, "send", "-q"]
            if parent_snap_ro is not None:
                parent = _canonical_existing(parent_snap_ro)
                send_cmd.extend(["-p", str(parent)])
            send_cmd.append(str(snap))
            _run_pipeline(
                send_cmd,
                [ZSTD, "-T0", "-3", "-q", "-o", str(staged)],
                timeout=300,
            )
        staged.replace(out)
    return out


def _extract_btrfs_send_zstd(archive: Path, target: Path, *, readonly: bool) -> None:
    parent = target.parent
    before = {entry.name for entry in parent.iterdir()}
    _, err = _run_pipeline(
        [ZSTD, "-d", "-c", str(archive)],
        [BTRFS, "receive", str(parent)],
        timeout=300,
    )
    created_name = None
    for line in err.decode("utf-8", errors="replace").splitlines():
        if line.startswith("At subvol "):
            created_name = line[len("At subvol "):].strip()
    if created_name is None:
        after = {entry.name for entry in parent.iterdir()} - before
        if len(after) != 1:
            raise BtrfsDeltaError(f"ambiguous received subvolume under {parent}: {sorted(after)}")
        created_name = next(iter(after))
    received = parent / created_name
    if received != target:
        os.rename(received, target)
    if not readonly:
        _run([BTRFS, "property", "set", "-ts", str(target), "ro", "false"], timeout=30)


def unpack_delta_to_subvol(
    archive_path: str | os.PathLike[str],
    target_subvol: str | os.PathLike[str],
    *,
    parent_subvol: str | os.PathLike[str] | None = None,
    mode: str | None = None,
    readonly: bool = True,
) -> Path:
    """Restore a delta archive into a Btrfs subvolume at target_subvol."""
    del parent_subvol  # btrfs receive resolves parent UUIDs on the target Btrfs mount.
    archive = _canonical_existing(archive_path)
    target = _canonical_new(target_subvol)
    if target.exists() or target.is_symlink():
        raise FileExistsError(f"target subvolume already exists: {target}")
    fmt = detect_archive_mode(archive) if mode is None else mode
    if fmt not in MODES:
        raise ValueError(f"unsupported btrfs delta archive mode: {fmt!r}")

    if fmt == "btrfs_send_zstd":
        _extract_btrfs_send_zstd(archive, target, readonly=readonly)
        return target

    _run([BTRFS, "subvolume", "create", str(target)], timeout=30)
    try:
        if fmt == "tar_zstd":
            _run_pipeline(
                [ZSTD, "-d", "-c", str(archive)],
                [TAR, "--numeric-owner", "--xattrs", "--xattrs-include=*", "--acls",
                 "-xf", "-", "-C", str(target)],
                timeout=300,
            )
        else:
            _run(
                [UNSQUASHFS, "-f", "-n", "-no-progress", "-d", str(target), str(archive)],
                timeout=300,
            )
        if readonly:
            _run([BTRFS, "property", "set", "-ts", str(target), "ro", "true"], timeout=30)
    except BaseException:
        delete_subvolume(target, missing_ok=True)
        raise
    return target


def _resolve_lower_layer(
    layer: str | os.PathLike[str],
    index: int,
    sqfs_root: Path,
    mounted_sqfs: list[Path],
) -> Path:
    path = _canonical_existing(layer)
    if path.is_file():
        sqfs_root.mkdir(mode=0o700, exist_ok=True)
        mountpoint = sqfs_root / f"sqfs-{index:02d}"
        mountpoint.mkdir(mode=0o700, exist_ok=True)
        _run([MOUNT, "-t", "squashfs", "-o", "loop,ro,nodev,nosuid", str(path), str(mountpoint)], timeout=30)
        mounted_sqfs.append(mountpoint)
        return _snapshot_content_dir(mountpoint)
    if path.is_dir():
        return _snapshot_content_dir(path)
    raise ValueError(f"delta lower layer must be a directory or squashfs image: {path}")


def mount_delta_overlay(
    base_lower: str | os.PathLike[str],
    delta_lowers: list[str | os.PathLike[str]] | tuple[str | os.PathLike[str], ...],
    new_upper_subvol: BranchUpper | str | os.PathLike[str],
    new_work: str | os.PathLike[str] | None,
    merged: str | os.PathLike[str],
    *,
    flags: int = 0,
    sqfs_mount_root: str | os.PathLike[str] | None = None,
) -> Path:
    """Mount an OverlayFS stacking delta_n:...:delta_1:base_lower over a fresh upper/work.

    delta_lowers is ordered oldest-to-newest [delta_1, ..., delta_n]; this
    function passes lowerdir=<delta_n>:...:<delta_1>:<base_lower> to OverlayFS.
    """
    base = _canonical_existing(base_lower)
    if isinstance(new_upper_subvol, BranchUpper):
        upper_dir = _canonical_existing(new_upper_subvol.upper)
        work_dir = _canonical_existing(new_upper_subvol.work)
    else:
        if new_work is None:
            raise ValueError("new_work is required when new_upper_subvol is a Path")
        upper_dir = _canonical_existing(new_upper_subvol)
        work_dir = _canonical_existing(new_work)
    merged_dir = _canonical_existing(merged)

    sqfs_root = Path(sqfs_mount_root) if sqfs_mount_root is not None else merged_dir.parent / f".sqfs-{merged_dir.name}"
    mounted_sqfs: list[Path] = []
    try:
        resolved_deltas = [
            _resolve_lower_layer(layer, idx, sqfs_root, mounted_sqfs)
            for idx, layer in enumerate(reversed(tuple(delta_lowers)))
        ]
        lower_chain = [*resolved_deltas, base]
        options = (
            f"lowerdir={':'.join(map(str, lower_chain))},"
            f"upperdir={upper_dir},workdir={work_dir},"
            "index=off,metacopy=off,redirect_dir=off"
        )
        if len(os.fsencode(options)) >= os.sysconf("SC_PAGE_SIZE"):
            raise ValueError("overlay mount options exceed kernel page limit")
        libc = ctypes.CDLL(None, use_errno=True)
        _mount(libc, "overlay", merged_dir, "overlay", flags=flags or (MS_NODEV | MS_NOSUID), options=options)
    except BaseException:
        for mp in reversed(mounted_sqfs):
            subprocess.run([UMOUNT, str(mp)], check=False, timeout=15, stdin=subprocess.DEVNULL,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=_ENV)
        raise
    return merged_dir


def unmount_delta_overlay(
    merged: str | os.PathLike[str],
    *,
    sqfs_mount_root: str | os.PathLike[str] | None = None,
) -> None:
    """Unmount an OverlayFS created by mount_delta_overlay and any helper squashfs mounts."""
    merged_dir = Path(merged)
    if merged_dir.is_mount():
        _run([UMOUNT, str(merged_dir)], timeout=30)
    sqfs_root = Path(sqfs_mount_root) if sqfs_mount_root is not None else merged_dir.parent / f".sqfs-{merged_dir.name}"
    if sqfs_root.is_dir():
        for entry in sorted(sqfs_root.iterdir(), reverse=True):
            if entry.is_mount():
                _run([UMOUNT, str(entry)], timeout=30)
        shutil.rmtree(sqfs_root, ignore_errors=True)


def delete_subvolume(subvol_path: str | os.PathLike[str], *, missing_ok: bool = True) -> bool:
    """Cleanly delete a Btrfs subvolume (including read-only snapshots)."""
    path = Path(subvol_path)
    if not path.exists() and not path.is_symlink():
        if missing_ok:
            return False
        raise FileNotFoundError(f"subvolume does not exist: {path}")
    _run([BTRFS, "subvolume", "delete", str(path)], timeout=60)
    return True
