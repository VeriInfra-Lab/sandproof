"""Dynamic zstd-compressed, incremental, and lazy-pages CRIU 4.1.1 helpers.

Targets unmodified mainline Linux 6.8 (soft-dirty pagemap tracking and
userfaultfd) and stock CRIU 4.1.1. Replaces fixed 64 MiB ext4 process image
volumes with integrity-verified tar+zstd archives and exposes composable
pre-dump, incremental dump, and UFFD lazy-pages restore primitives.
"""

from __future__ import annotations

from contextlib import contextmanager
from dataclasses import dataclass
import hashlib
import io
import json
import os
from pathlib import Path
import select
import shutil
import signal
import stat
import subprocess
import tarfile
import tempfile
import time
from typing import Any, Iterator, Sequence

DEFAULT_CRIU_BIN = "/usr/lib/sandproof-checkpoint/criu"
DEFAULT_ZSTD_BIN = "zstd"
ARCHIVE_FORMAT = "sandproof-criu-zstd-v1"
MANIFEST_NAME = ".criu-delta-manifest.json"
DEFAULT_ZSTD_LEVEL = 3
DEFAULT_ZSTD_THREADS = 0
DEFAULT_CRIU_TIMEOUT = 60.0
DEFAULT_ZSTD_TIMEOUT = 120.0
DEFAULT_LAZY_STARTUP_TIMEOUT = 15.0
MAX_MANIFEST_BYTES = 16 * 1024 * 1024
COPY_BLOCK_BYTES = 1024 * 1024
DEFAULT_ENV = {"LANG": "C", "PATH": "/usr/sbin:/usr/bin:/sbin:/bin"}


class CriuDeltaError(RuntimeError):
    """Base error for criu_delta operations."""


class CriuArchiveError(CriuDeltaError):
    """Raised when packing, unpacking, or verifying a CRIU archive fails."""


class CriuCommandError(CriuDeltaError):
    """Raised when a CRIU subcommand fails or times out."""

    def __init__(
        self,
        action: str,
        message: str,
        *,
        returncode: int | None = None,
        stderr_tail: str = "",
    ) -> None:
        super().__init__(message)
        self.action = action
        self.returncode = returncode
        self.stderr_tail = stderr_tail


class CriuDaemonError(CriuDeltaError):
    """Raised when the CRIU lazy-pages daemon fails to start or stay healthy."""


@dataclass(frozen=True)
class CriuArchiveManifest:
    """Integrity manifest embedded as the first entry of a CRIU zstd archive."""

    format: str
    dirs: tuple[dict[str, Any], ...]
    files: tuple[dict[str, Any], ...]
    total_uncompressed_bytes: int

    def to_dict(self) -> dict[str, Any]:
        return {
            "format": self.format,
            "dirs": list(self.dirs),
            "files": list(self.files),
            "total_uncompressed_bytes": self.total_uncompressed_bytes,
        }

    def canonical_bytes(self) -> bytes:
        return json.dumps(
            self.to_dict(),
            sort_keys=True,
            separators=(",", ":"),
        ).encode("utf-8")

    def canonical_sha256(self) -> str:
        return hashlib.sha256(self.canonical_bytes()).hexdigest()

    @classmethod
    def from_bytes(cls, raw: bytes) -> CriuArchiveManifest:
        if len(raw) > MAX_MANIFEST_BYTES:
            raise CriuArchiveError("CRIU archive manifest exceeds maximum size")
        try:
            data = json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise CriuArchiveError("invalid CRIU archive manifest JSON") from exc
        expected_keys = {"format", "dirs", "files", "total_uncompressed_bytes"}
        if type(data) is not dict or set(data.keys()) != expected_keys:
            raise CriuArchiveError("invalid CRIU archive manifest schema")
        if data["format"] != ARCHIVE_FORMAT:
            raise CriuArchiveError(f"unsupported CRIU archive format: {data['format']!r}")
        total = data["total_uncompressed_bytes"]
        if type(total) is not int or total < 0:
            raise CriuArchiveError("invalid total_uncompressed_bytes in manifest")
        if type(data["dirs"]) is not list or type(data["files"]) is not list:
            raise CriuArchiveError("invalid dirs/files list in manifest")

        seen_paths: set[str] = set()
        dirs: list[dict[str, Any]] = []
        for entry in data["dirs"]:
            if type(entry) is not dict or set(entry.keys()) != {"path", "mode"}:
                raise CriuArchiveError("invalid directory entry in manifest")
            rel = _validate_rel_path(entry["path"])
            mode = _validate_mode(entry["mode"])
            if rel in seen_paths:
                raise CriuArchiveError(f"duplicate manifest path: {rel!r}")
            seen_paths.add(rel)
            dirs.append({"path": rel, "mode": mode})

        files: list[dict[str, Any]] = []
        computed_total = 0
        for entry in data["files"]:
            if type(entry) is not dict or set(entry.keys()) != {"path", "size", "mode", "sha256"}:
                raise CriuArchiveError("invalid file entry in manifest")
            rel = _validate_rel_path(entry["path"])
            size = entry["size"]
            mode = _validate_mode(entry["mode"])
            digest = entry["sha256"]
            if type(size) is not int or size < 0:
                raise CriuArchiveError(f"invalid file size in manifest for {rel!r}")
            if not _is_sha256_hex(digest):
                raise CriuArchiveError(f"invalid sha256 in manifest for {rel!r}")
            if rel in seen_paths:
                raise CriuArchiveError(f"duplicate manifest path: {rel!r}")
            seen_paths.add(rel)
            computed_total += size
            files.append({"path": rel, "size": size, "mode": mode, "sha256": digest})

        if computed_total != total:
            raise CriuArchiveError("manifest total_uncompressed_bytes mismatch")
        return cls(
            format=ARCHIVE_FORMAT,
            dirs=tuple(dirs),
            files=tuple(files),
            total_uncompressed_bytes=total,
        )


@dataclass(frozen=True)
class PackResult:
    archive_path: Path
    manifest_sha256: str
    archive_sha256: str
    file_count: int
    dir_count: int
    uncompressed_bytes: int
    compressed_bytes: int
    compression_ratio: float
    elapsed_seconds: float


@dataclass(frozen=True)
class UnpackResult:
    target_dir: Path
    manifest_sha256: str
    file_count: int
    dir_count: int
    uncompressed_bytes: int
    elapsed_seconds: float


@dataclass(frozen=True)
class CriuExecResult:
    action: str
    argv: tuple[str, ...]
    images_dir: Path
    parent_images_dir: Path | None
    returncode: int
    elapsed_seconds: float
    stdout: str
    stderr: str


class LazyPagesDaemon:
    """Managed CRIU lazy-pages daemon with fail-closed process-group teardown."""

    def __init__(
        self,
        process: subprocess.Popen[bytes],
        argv: Sequence[str],
        images_dir: Path,
        work_dir: Path,
        *,
        page_server: bool,
        address: str | None = None,
        port: int | None = None,
    ) -> None:
        self.process = process
        self.argv = tuple(argv)
        self.images_dir = images_dir
        self.work_dir = work_dir
        self.page_server = page_server
        self.address = address
        self.port = port
        self._closed = False

    def is_running(self) -> bool:
        return self.process.poll() is None

    def stop(self, timeout: float = 5.0) -> int | None:
        if self._closed and self.process.poll() is not None:
            return self.process.returncode
        self._closed = True
        rc = self.process.poll()
        if rc is None:
            _terminate_process_group(self.process, sigterm_timeout=timeout)
            rc = self.process.returncode
        for pipe in (self.process.stdout, self.process.stderr):
            if pipe is not None:
                try:
                    pipe.close()
                except OSError:
                    pass
        return rc

    def __enter__(self) -> LazyPagesDaemon:
        return self

    def __exit__(self, _exc_type: Any, _exc: Any, _tb: Any) -> None:
        self.stop()


def _is_sha256_hex(value: Any) -> bool:
    return (
        type(value) is str
        and len(value) == 64
        and all(ch in "0123456789abcdef" for ch in value)
    )


def _validate_mode(value: Any) -> int:
    if type(value) is not int or not 0 <= value <= 0o777:
        raise CriuArchiveError(f"invalid POSIX file mode: {value!r}")
    return value


def _validate_rel_path(path: Any) -> str:
    if type(path) is not str or not path:
        raise CriuArchiveError(f"invalid archive path: {path!r}")
    if "\x00" in path or "\\" in path or path.startswith("/"):
        raise CriuArchiveError(f"unsafe archive path: {path!r}")
    normalized = path.rstrip("/")
    if not normalized or normalized == MANIFEST_NAME:
        raise CriuArchiveError(f"reserved or empty archive path: {path!r}")
    parts = normalized.split("/")
    for part in parts:
        if part in ("", ".", "..") or part.startswith("-"):
            raise CriuArchiveError(f"path traversal or unsafe component in {path!r}")
    return "/".join(parts)


def _sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
    try:
        st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode):
            raise CriuArchiveError(f"expected regular file: {path}")
        with os.fdopen(fd, "rb", closefd=False) as fh:
            while True:
                chunk = fh.read(COPY_BLOCK_BYTES)
                if not chunk:
                    break
                h.update(chunk)
    finally:
        os.close(fd)
    return h.hexdigest()


def _scan_images_dir(images_dir: Path) -> tuple[list[dict[str, Any]], list[dict[str, Any]], int]:
    if images_dir.is_symlink() or not images_dir.is_dir():
        raise CriuArchiveError(f"images_dir must be a real directory: {images_dir}")

    dirs: list[dict[str, Any]] = []
    files: list[dict[str, Any]] = []
    total_bytes = 0

    for root, dirnames, filenames in os.walk(images_dir, topdown=True, followlinks=False):
        root_path = Path(root)
        dirnames.sort()
        filenames.sort()

        for dname in dirnames:
            full = root_path / dname
            st = os.lstat(full)
            if stat.S_ISLNK(st.st_mode):
                raise CriuArchiveError(f"symlinks are forbidden in CRIU images: {full}")
            if not stat.S_ISDIR(st.st_mode):
                raise CriuArchiveError(f"unexpected non-directory entry: {full}")
            if st.st_mode & (stat.S_ISUID | stat.S_ISGID):
                raise CriuArchiveError(f"setuid/setgid directory forbidden: {full}")
            rel = _validate_rel_path(full.relative_to(images_dir).as_posix())
            dirs.append({"path": rel, "mode": stat.S_IMODE(st.st_mode) & 0o777})

        for fname in filenames:
            full = root_path / fname
            st = os.lstat(full)
            if stat.S_ISLNK(st.st_mode):
                raise CriuArchiveError(f"symlinks are forbidden in CRIU images: {full}")
            if not stat.S_ISREG(st.st_mode):
                raise CriuArchiveError(f"only regular files allowed in CRIU images: {full}")
            if st.st_mode & (stat.S_ISUID | stat.S_ISGID):
                raise CriuArchiveError(f"setuid/setgid file forbidden: {full}")
            rel = _validate_rel_path(full.relative_to(images_dir).as_posix())
            mode = stat.S_IMODE(st.st_mode) & 0o777
            digest = _sha256_file(full)
            total_bytes += st.st_size
            files.append(
                {
                    "path": rel,
                    "size": st.st_size,
                    "mode": mode,
                    "sha256": digest,
                }
            )

    dirs.sort(key=lambda item: item["path"])
    files.sort(key=lambda item: item["path"])
    return dirs, files, total_bytes


def _terminate_process_group(proc: subprocess.Popen[Any], *, sigterm_timeout: float = 5.0) -> None:
    if proc.poll() is not None:
        return
    try:
        pgid = os.getpgid(proc.pid)
    except ProcessLookupError:
        proc.wait()
        return
    try:
        os.killpg(pgid, signal.SIGTERM)
    except ProcessLookupError:
        proc.wait()
        return
    try:
        proc.wait(timeout=sigterm_timeout)
        return
    except subprocess.TimeoutExpired:
        pass
    try:
        os.killpg(pgid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    proc.wait()


def pack_criu_images(
    images_dir: str | os.PathLike[str],
    output_zst: str | os.PathLike[str],
    *,
    level: int = DEFAULT_ZSTD_LEVEL,
    threads: int = DEFAULT_ZSTD_THREADS,
    zstd_bin: str = DEFAULT_ZSTD_BIN,
    timeout: float = DEFAULT_ZSTD_TIMEOUT,
) -> PackResult:
    """Pack a CRIU images directory into a verified `.tar.zst` archive.

    Streams deterministic PAX tar (manifest first, then sorted directories and
    regular files) directly into `zstd -T<threads> -<level>` without writing an
    uncompressed intermediate tar file.
    """
    started = time.monotonic()
    src_dir = Path(images_dir)
    out_path = Path(output_zst)
    if type(level) is not int or not 1 <= level <= 19:
        raise CriuArchiveError(f"invalid zstd compression level: {level!r}")
    if type(threads) is not int or threads < 0:
        raise CriuArchiveError(f"invalid zstd thread count: {threads!r}")
    if out_path.is_symlink():
        raise CriuArchiveError(f"output archive path must not be a symlink: {out_path}")

    dirs, files, total_bytes = _scan_images_dir(src_dir)
    manifest = CriuArchiveManifest(
        format=ARCHIVE_FORMAT,
        dirs=tuple(dirs),
        files=tuple(files),
        total_uncompressed_bytes=total_bytes,
    )
    manifest_bytes = manifest.canonical_bytes()
    manifest_sha256 = manifest.canonical_sha256()

    out_path.parent.mkdir(parents=True, exist_ok=True)
    tmp_fd, tmp_name = tempfile.mkstemp(prefix=".criu-pack-", suffix=".tmp", dir=out_path.parent)
    os.close(tmp_fd)
    tmp_path = Path(tmp_name)

    cmd = [zstd_bin, f"-T{threads}", f"-{level}", "-q", "-f", "-o", str(tmp_path), "-"]
    proc: subprocess.Popen[bytes] | None = None
    try:
        proc = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            start_new_session=True,
        )
        assert proc.stdin is not None
        with tarfile.open(fileobj=proc.stdin, mode="w|", format=tarfile.PAX_FORMAT) as tar:
            manifest_info = tarfile.TarInfo(name=MANIFEST_NAME)
            manifest_info.type = tarfile.REGTYPE
            manifest_info.size = len(manifest_bytes)
            manifest_info.mode = 0o600
            manifest_info.uid = 0
            manifest_info.gid = 0
            manifest_info.uname = ""
            manifest_info.gname = ""
            tar.addfile(manifest_info, io.BytesIO(manifest_bytes))

            for d_entry in manifest.dirs:
                d_info = tarfile.TarInfo(name=d_entry["path"])
                d_info.type = tarfile.DIRTYPE
                d_info.mode = d_entry["mode"]
                d_info.uid = 0
                d_info.gid = 0
                d_info.uname = ""
                d_info.gname = ""
                tar.addfile(d_info)

            for f_entry in manifest.files:
                full = src_dir / f_entry["path"]
                fd = os.open(full, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
                try:
                    st = os.fstat(fd)
                    if not stat.S_ISREG(st.st_mode):
                        raise CriuArchiveError(f"file changed type while packing: {full}")
                    if st.st_size != f_entry["size"]:
                        raise CriuArchiveError(f"file size changed while packing: {full}")
                    f_info = tarfile.TarInfo(name=f_entry["path"])
                    f_info.type = tarfile.REGTYPE
                    f_info.size = f_entry["size"]
                    f_info.mode = f_entry["mode"]
                    f_info.mtime = int(st.st_mtime)
                    f_info.uid = 0
                    f_info.gid = 0
                    f_info.uname = ""
                    f_info.gname = ""
                    hasher = hashlib.sha256()

                    class _HashingReader:
                        def __init__(self, raw_fh: Any) -> None:
                            self._fh = raw_fh

                        def read(self, n: int = -1) -> bytes:
                            chunk = self._fh.read(n)
                            if chunk:
                                hasher.update(chunk)
                            return chunk

                    with os.fdopen(fd, "rb", closefd=False) as raw_fh:
                        tar.addfile(f_info, _HashingReader(raw_fh))  # type: ignore[arg-type]
                    if hasher.hexdigest() != f_entry["sha256"]:
                        raise CriuArchiveError(f"file contents changed while packing: {full}")
                finally:
                    os.close(fd)

        proc.stdin.close()
        proc.stdin = None
        stderr_data = proc.stderr.read() if proc.stderr is not None else b""
        if proc.stderr is not None:
            proc.stderr.close()
        rc = proc.wait(timeout=timeout)
        if rc != 0:
            raise CriuArchiveError(
                f"zstd compression failed with exit code {rc}: "
                f"{stderr_data.decode('utf-8', errors='replace')[-240:]}"
            )
        sync_fd = os.open(tmp_path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
        try:
            os.fsync(sync_fd)
        finally:
            os.close(sync_fd)
        os.replace(tmp_path, out_path)
    except Exception:
        if proc is not None:
            for pipe in (proc.stdin, proc.stderr):
                if pipe is not None:
                    try:
                        pipe.close()
                    except OSError:
                        pass
            _terminate_process_group(proc, sigterm_timeout=1.0)
        tmp_path.unlink(missing_ok=True)
        raise

    compressed_bytes = out_path.stat().st_size
    archive_sha256 = _sha256_file(out_path)
    ratio = (total_bytes / compressed_bytes) if compressed_bytes > 0 else 0.0
    return PackResult(
        archive_path=out_path,
        manifest_sha256=manifest_sha256,
        archive_sha256=archive_sha256,
        file_count=len(manifest.files),
        dir_count=len(manifest.dirs),
        uncompressed_bytes=total_bytes,
        compressed_bytes=compressed_bytes,
        compression_ratio=ratio,
        elapsed_seconds=time.monotonic() - started,
    )


def _safe_join_stage(stage_root: Path, stage_resolved: Path, rel_path: str) -> Path:
    dest = stage_root / rel_path
    resolved_parent = dest.parent.resolve()
    if resolved_parent != stage_resolved and not resolved_parent.is_relative_to(stage_resolved):
        raise CriuArchiveError(f"path escapes staging root: {rel_path!r}")
    return dest


def unpack_criu_images(
    archive_zst: str | os.PathLike[str],
    target_dir: str | os.PathLike[str],
    *,
    expected_manifest_sha256: str | None = None,
    expected_archive_sha256: str | None = None,
    zstd_bin: str = DEFAULT_ZSTD_BIN,
    timeout: float = DEFAULT_ZSTD_TIMEOUT,
    overwrite: bool = False,
) -> UnpackResult:
    """Unpack and verify a `.tar.zst` CRIU archive fail-closed into `target_dir`.

    Verifies optional archive SHA-256, manifest schema and SHA-256, per-file
    SHA-256 and exact byte count, exact POSIX permissions (0o777), absence of
    symlinks/hardlinks/special files, and strict path-traversal containment
    inside a private staging directory before committing to `target_dir`.
    """
    started = time.monotonic()
    arc_path = Path(archive_zst)
    dest_dir = Path(target_dir)

    if arc_path.is_symlink() or not arc_path.is_file():
        raise CriuArchiveError(f"archive must be a regular file: {arc_path}")
    if expected_archive_sha256 is not None:
        if not _is_sha256_hex(expected_archive_sha256):
            raise CriuArchiveError("expected_archive_sha256 must be 64-char lowercase hex")
        actual_arc_sha = _sha256_file(arc_path)
        if actual_arc_sha != expected_archive_sha256:
            raise CriuArchiveError("archive SHA-256 verification failed")
    if expected_manifest_sha256 is not None and not _is_sha256_hex(expected_manifest_sha256):
        raise CriuArchiveError("expected_manifest_sha256 must be 64-char lowercase hex")
    if dest_dir.is_symlink():
        raise CriuArchiveError(f"target_dir must not be a symlink: {dest_dir}")
    if dest_dir.exists():
        if not dest_dir.is_dir():
            raise CriuArchiveError(f"target_dir exists and is not a directory: {dest_dir}")
        if not overwrite and any(dest_dir.iterdir()):
            raise CriuArchiveError(f"target_dir already exists and is non-empty: {dest_dir}")

    dest_dir.parent.mkdir(parents=True, exist_ok=True)
    stage_dir = Path(tempfile.mkdtemp(prefix=".criu-unpack-", dir=dest_dir.parent))
    os.chmod(stage_dir, 0o700)
    stage_resolved = stage_dir.resolve()

    cmd = [zstd_bin, "-d", "-c", "-q", str(arc_path)]
    proc: subprocess.Popen[bytes] | None = None
    manifest: CriuArchiveManifest | None = None
    seen_members: set[str] = set()
    extracted_files: set[str] = set()
    extracted_dirs: set[str] = set()

    try:
        proc = subprocess.Popen(
            cmd,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            start_new_session=True,
        )
        assert proc.stdout is not None
        try:
            with tarfile.open(fileobj=proc.stdout, mode="r|*") as tar:
                expected_files: dict[str, dict[str, Any]] = {}
                expected_dirs: dict[str, dict[str, Any]] = {}

                for member in tar:
                    if member.issym() or member.islnk() or member.ischr() or member.isblk() or member.isfifo():
                        raise CriuArchiveError(f"forbidden special/link tar member: {member.name!r}")
                    if not (member.isreg() or member.isdir()):
                        raise CriuArchiveError(f"unsupported tar member type for {member.name!r}")

                    if manifest is None:
                        if member.name != MANIFEST_NAME or not member.isreg():
                            raise CriuArchiveError(f"first tar member must be regular {MANIFEST_NAME}")
                        if member.size <= 0 or member.size > MAX_MANIFEST_BYTES:
                            raise CriuArchiveError("invalid manifest size in archive")
                        stream = tar.extractfile(member)
                        if stream is None:
                            raise CriuArchiveError("failed to read manifest from archive")
                        raw_manifest = stream.read(MAX_MANIFEST_BYTES + 1)
                        if len(raw_manifest) != member.size:
                            raise CriuArchiveError("manifest byte length mismatch")
                        manifest = CriuArchiveManifest.from_bytes(raw_manifest)
                        if (
                            expected_manifest_sha256 is not None
                            and manifest.canonical_sha256() != expected_manifest_sha256
                        ):
                            raise CriuArchiveError("manifest SHA-256 verification failed")
                        expected_dirs = {entry["path"]: entry for entry in manifest.dirs}
                        expected_files = {entry["path"]: entry for entry in manifest.files}
                        continue

                    rel = _validate_rel_path(member.name)
                    if rel in seen_members:
                        raise CriuArchiveError(f"duplicate tar member: {rel!r}")
                    seen_members.add(rel)

                    dest_path = _safe_join_stage(stage_dir, stage_resolved, rel)

                    if member.isdir():
                        if rel not in expected_dirs:
                            raise CriuArchiveError(f"unmanifested directory in archive: {rel!r}")
                        dest_path.mkdir(parents=True, exist_ok=True)
                        extracted_dirs.add(rel)
                        continue

                    if rel not in expected_files:
                        raise CriuArchiveError(f"unmanifested file in archive: {rel!r}")
                    entry = expected_files[rel]
                    if member.size != entry["size"]:
                        raise CriuArchiveError(
                            f"size mismatch for {rel!r}: header={member.size}, manifest={entry['size']}"
                        )
                    if (member.mode & 0o777) != entry["mode"]:
                        raise CriuArchiveError(
                            f"mode mismatch for {rel!r}: header={oct(member.mode & 0o777)}, "
                            f"manifest={oct(entry['mode'])}"
                        )

                    dest_path.parent.mkdir(parents=True, exist_ok=True)
                    stream = tar.extractfile(member)
                    if stream is None:
                        raise CriuArchiveError(f"failed to extract {rel!r}")

                    hasher = hashlib.sha256()
                    written = 0
                    fd = os.open(
                        dest_path,
                        os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC,
                        0o600,
                    )
                    try:
                        while True:
                            chunk = stream.read(COPY_BLOCK_BYTES)
                            if not chunk:
                                break
                            hasher.update(chunk)
                            written += len(chunk)
                            if written > entry["size"]:
                                raise CriuArchiveError(f"file overflow during unpack: {rel!r}")
                            view = memoryview(chunk)
                            while view:
                                n = os.write(fd, view)
                                view = view[n:]
                        if written != entry["size"]:
                            raise CriuArchiveError(f"truncated file during unpack: {rel!r}")
                        if hasher.hexdigest() != entry["sha256"]:
                            raise CriuArchiveError(f"SHA-256 mismatch for {rel!r}")
                        os.fchmod(fd, entry["mode"])
                        if (os.fstat(fd).st_mode & 0o777) != entry["mode"]:
                            raise CriuArchiveError(f"failed to apply exact mode on {rel!r}")
                    finally:
                        os.close(fd)
                    extracted_files.add(rel)

        except (tarfile.TarError, EOFError) as exc:
            proc.stdout.close()
            proc.stdout = None
            stderr_data = proc.stderr.read() if proc.stderr is not None else b""
            if proc.stderr is not None:
                proc.stderr.close()
            rc = proc.wait(timeout=timeout)
            raise CriuArchiveError(
                f"corrupt or invalid tar.zst stream (zstd rc={rc}): "
                f"{stderr_data.decode('utf-8', errors='replace')[-240:] or exc}"
            ) from exc

        proc.stdout.close()
        proc.stdout = None
        stderr_data = proc.stderr.read() if proc.stderr is not None else b""
        if proc.stderr is not None:
            proc.stderr.close()
        rc = proc.wait(timeout=timeout)
        if rc != 0:
            raise CriuArchiveError(
                f"zstd decompression failed with exit code {rc}: "
                f"{stderr_data.decode('utf-8', errors='replace')[-240:]}"
            )
        if manifest is None:
            raise CriuArchiveError("archive is missing manifest")
        if extracted_files != set(expected_files):
            missing = sorted(set(expected_files) - extracted_files)
            raise CriuArchiveError(f"archive missing manifested files: {missing[:5]}")
        if extracted_dirs != set(expected_dirs):
            missing_dirs = sorted(set(expected_dirs) - extracted_dirs)
            raise CriuArchiveError(f"archive missing manifested directories: {missing_dirs[:5]}")

        # Apply directory modes deepest-first so restrictive modes (e.g. 0o500)
        # do not block extracting child files.
        for d_entry in sorted(manifest.dirs, key=lambda d: len(d["path"]), reverse=True):
            d_path = stage_dir / d_entry["path"]
            os.chmod(d_path, d_entry["mode"])

        if dest_dir.exists() and overwrite:
            for child in list(dest_dir.iterdir()):
                if child.is_dir() and not child.is_symlink():
                    shutil.rmtree(child)
                else:
                    child.unlink()
        os.replace(stage_dir, dest_dir)
    except Exception:
        if proc is not None:
            for pipe in (proc.stdout, proc.stderr):
                if pipe is not None:
                    try:
                        pipe.close()
                    except OSError:
                        pass
            _terminate_process_group(proc, sigterm_timeout=1.0)
        shutil.rmtree(stage_dir, ignore_errors=True)
        raise

    return UnpackResult(
        target_dir=dest_dir,
        manifest_sha256=manifest.canonical_sha256(),
        file_count=len(manifest.files),
        dir_count=len(manifest.dirs),
        uncompressed_bytes=manifest.total_uncompressed_bytes,
        elapsed_seconds=time.monotonic() - started,
    )


def _validate_pid(pid: int) -> int:
    if type(pid) is not int or pid <= 0:
        raise ValueError(f"pid must be a positive integer, got {pid!r}")
    return pid


def _validate_verbosity(verbosity: int) -> int:
    if type(verbosity) is not int or not 0 <= verbosity <= 4:
        raise ValueError(f"verbosity must be between 0 and 4, got {verbosity!r}")
    return verbosity


def _relative_prev_images_dir(
    images_dir: str | os.PathLike[str],
    parent_images_dir: str | os.PathLike[str],
) -> str:
    cur = Path(images_dir).resolve()
    prev = Path(parent_images_dir).resolve()
    if cur == prev:
        raise ValueError("parent_images_dir must differ from images_dir")
    return os.path.relpath(prev, cur)


def build_pre_dump_argv(
    pid: int,
    images_dir: str | os.PathLike[str],
    *,
    parent_images_dir: str | os.PathLike[str] | None = None,
    work_dir: str | os.PathLike[str] | None = None,
    criu_bin: str = DEFAULT_CRIU_BIN,
    track_mem: bool = True,
    log_file: str = "pre-dump.log",
    verbosity: int = 1,
    extra_args: Sequence[str] = (),
) -> list[str]:
    """Build stock CRIU 4.1.1 `pre-dump` argv with Linux 6.8 soft-dirty tracking."""
    pid = _validate_pid(pid)
    verbosity = _validate_verbosity(verbosity)
    img = Path(images_dir)
    argv = [criu_bin, "pre-dump", "-t", str(pid), "--images-dir", str(img)]
    if work_dir is not None:
        argv.extend(["--work-dir", str(work_dir)])
    if track_mem:
        argv.append("--track-mem")
    if parent_images_dir is not None:
        argv.extend(["--prev-images-dir", _relative_prev_images_dir(img, parent_images_dir)])
    if log_file:
        argv.extend(["--log-file", log_file])
    argv.append(f"-v{verbosity}")
    argv.extend(extra_args)
    return argv


def build_dump_incremental_argv(
    pid: int,
    images_dir: str | os.PathLike[str],
    *,
    parent_images_dir: str | os.PathLike[str] | None = None,
    work_dir: str | os.PathLike[str] | None = None,
    criu_bin: str = DEFAULT_CRIU_BIN,
    leave_stopped: bool = True,
    track_mem: bool = True,
    log_file: str = "dump.log",
    verbosity: int = 1,
    extra_args: Sequence[str] = (),
) -> list[str]:
    """Build stock CRIU 4.1.1 incremental `dump` argv referencing `parent_images_dir`."""
    pid = _validate_pid(pid)
    verbosity = _validate_verbosity(verbosity)
    img = Path(images_dir)
    argv = [criu_bin, "dump", "-t", str(pid), "--images-dir", str(img)]
    if work_dir is not None:
        argv.extend(["--work-dir", str(work_dir)])
    if track_mem:
        argv.append("--track-mem")
    if parent_images_dir is not None:
        argv.extend(["--prev-images-dir", _relative_prev_images_dir(img, parent_images_dir)])
    if leave_stopped:
        argv.append("--leave-stopped")
    if log_file:
        argv.extend(["--log-file", log_file])
    argv.append(f"-v{verbosity}")
    argv.extend(extra_args)
    return argv


def _run_criu_command(
    action: str,
    argv: Sequence[str],
    images_dir: Path,
    parent_images_dir: Path | None,
    *,
    timeout: float,
    env: dict[str, str] | None = None,
) -> CriuExecResult:
    if timeout <= 0:
        raise ValueError(f"timeout must be positive, got {timeout!r}")
    started = time.monotonic()
    run_env = DEFAULT_ENV if env is None else env
    proc: subprocess.Popen[bytes] | None = None
    try:
        proc = subprocess.Popen(
            list(argv),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=run_env,
            start_new_session=True,
        )
        stdout_b, stderr_b = proc.communicate(timeout=timeout)
    except subprocess.TimeoutExpired as exc:
        if proc is not None:
            _terminate_process_group(proc, sigterm_timeout=1.0)
            for pipe in (proc.stdout, proc.stderr):
                if pipe is not None:
                    try:
                        pipe.close()
                    except OSError:
                        pass
        raise CriuCommandError(
            action,
            f"criu {action} timed out after {timeout:.2f}s",
            returncode=None,
        ) from exc
    except OSError as exc:
        if proc is not None:
            _terminate_process_group(proc, sigterm_timeout=1.0)
        raise CriuCommandError(action, f"failed to launch criu {action}: {exc}") from exc

    stdout = stdout_b.decode("utf-8", errors="replace")
    stderr = stderr_b.decode("utf-8", errors="replace")
    if proc.returncode != 0:
        tail = stderr.strip()[-400:]
        raise CriuCommandError(
            action,
            f"criu {action} exited with status {proc.returncode}",
            returncode=proc.returncode,
            stderr_tail=tail,
        )
    return CriuExecResult(
        action=action,
        argv=tuple(argv),
        images_dir=images_dir,
        parent_images_dir=parent_images_dir,
        returncode=proc.returncode,
        elapsed_seconds=time.monotonic() - started,
        stdout=stdout,
        stderr=stderr,
    )


def pre_dump(
    pid: int,
    images_dir: str | os.PathLike[str],
    *,
    parent_images_dir: str | os.PathLike[str] | None = None,
    work_dir: str | os.PathLike[str] | None = None,
    criu_bin: str = DEFAULT_CRIU_BIN,
    track_mem: bool = True,
    log_file: str = "pre-dump.log",
    verbosity: int = 1,
    timeout: float = DEFAULT_CRIU_TIMEOUT,
    extra_args: Sequence[str] = (),
    env: dict[str, str] | None = None,
) -> CriuExecResult:
    """Execute stock CRIU 4.1.1 `pre-dump` with `--track-mem`."""
    img = Path(images_dir)
    img.mkdir(parents=True, exist_ok=True)
    parent = Path(parent_images_dir) if parent_images_dir is not None else None
    if parent is not None and not parent.is_dir():
        raise CriuDeltaError(f"parent_images_dir does not exist: {parent}")
    if work_dir is not None:
        Path(work_dir).mkdir(parents=True, exist_ok=True)
    argv = build_pre_dump_argv(
        pid,
        img,
        parent_images_dir=parent,
        work_dir=work_dir,
        criu_bin=criu_bin,
        track_mem=track_mem,
        log_file=log_file,
        verbosity=verbosity,
        extra_args=extra_args,
    )
    return _run_criu_command("pre-dump", argv, img, parent, timeout=timeout, env=env)


def dump_incremental(
    pid: int,
    images_dir: str | os.PathLike[str],
    *,
    parent_images_dir: str | os.PathLike[str] | None = None,
    work_dir: str | os.PathLike[str] | None = None,
    criu_bin: str = DEFAULT_CRIU_BIN,
    leave_stopped: bool = True,
    track_mem: bool = True,
    log_file: str = "dump.log",
    verbosity: int = 1,
    timeout: float = DEFAULT_CRIU_TIMEOUT,
    extra_args: Sequence[str] = (),
    env: dict[str, str] | None = None,
) -> CriuExecResult:
    """Execute stock CRIU 4.1.1 incremental `dump` against `parent_images_dir`."""
    img = Path(images_dir)
    img.mkdir(parents=True, exist_ok=True)
    parent = Path(parent_images_dir) if parent_images_dir is not None else None
    if parent is not None and not parent.is_dir():
        raise CriuDeltaError(f"parent_images_dir does not exist: {parent}")
    if work_dir is not None:
        Path(work_dir).mkdir(parents=True, exist_ok=True)
    argv = build_dump_incremental_argv(
        pid,
        img,
        parent_images_dir=parent,
        work_dir=work_dir,
        criu_bin=criu_bin,
        leave_stopped=leave_stopped,
        track_mem=track_mem,
        log_file=log_file,
        verbosity=verbosity,
        extra_args=extra_args,
    )
    return _run_criu_command("dump", argv, img, parent, timeout=timeout, env=env)


def build_lazy_pages_argv(
    images_dir: str | os.PathLike[str],
    *,
    work_dir: str | os.PathLike[str] | None = None,
    parent_images_dir: str | os.PathLike[str] | None = None,
    page_server: bool = True,
    address: str | None = None,
    port: int | None = None,
    status_fd: int | None = None,
    criu_bin: str = DEFAULT_CRIU_BIN,
    log_file: str = "lazy-pages.log",
    verbosity: int = 1,
    extra_args: Sequence[str] = (),
) -> list[str]:
    """Build stock CRIU 4.1.1 `lazy-pages` daemon argv."""
    verbosity = _validate_verbosity(verbosity)
    if port is not None and (type(port) is not int or not 1 <= port <= 65535):
        raise ValueError(f"invalid TCP port: {port!r}")
    if status_fd is not None and (type(status_fd) is not int or status_fd < 0):
        raise ValueError(f"invalid status_fd: {status_fd!r}")
    img = Path(images_dir)
    argv = [criu_bin, "lazy-pages", "--images-dir", str(img)]
    if work_dir is not None:
        argv.extend(["--work-dir", str(work_dir)])
    if parent_images_dir is not None:
        argv.extend(["--prev-images-dir", _relative_prev_images_dir(img, parent_images_dir)])
    if page_server:
        argv.append("--page-server")
        if address is not None:
            argv.extend(["--address", address])
        if port is not None:
            argv.extend(["--port", str(port)])
    if status_fd is not None:
        argv.extend(["--status-fd", str(status_fd)])
    if log_file:
        argv.extend(["--log-file", log_file])
    argv.append(f"-v{verbosity}")
    argv.extend(extra_args)
    return argv


def start_lazy_pages_daemon(
    images_dir: str | os.PathLike[str],
    *,
    work_dir: str | os.PathLike[str] | None = None,
    parent_images_dir: str | os.PathLike[str] | None = None,
    page_server: bool = True,
    address: str | None = None,
    port: int | None = None,
    criu_bin: str = DEFAULT_CRIU_BIN,
    log_file: str = "lazy-pages.log",
    verbosity: int = 1,
    startup_timeout: float = DEFAULT_LAZY_STARTUP_TIMEOUT,
    extra_args: Sequence[str] = (),
    env: dict[str, str] | None = None,
) -> LazyPagesDaemon:
    """Start `criu lazy-pages` and synchronize startup via `--status-fd`."""
    if startup_timeout <= 0:
        raise ValueError(f"startup_timeout must be positive, got {startup_timeout!r}")
    img = Path(images_dir)
    if not img.is_dir():
        raise CriuDaemonError(f"images_dir does not exist: {img}")
    wdir = Path(work_dir) if work_dir is not None else img
    wdir.mkdir(parents=True, exist_ok=True)
    parent = Path(parent_images_dir) if parent_images_dir is not None else None
    if parent is not None and not parent.is_dir():
        raise CriuDaemonError(f"parent_images_dir does not exist: {parent}")

    r_fd, w_fd = os.pipe()
    os.set_inheritable(w_fd, True)
    proc: subprocess.Popen[bytes] | None = None
    try:
        argv = build_lazy_pages_argv(
            img,
            work_dir=wdir,
            parent_images_dir=parent,
            page_server=page_server,
            address=address,
            port=port,
            status_fd=w_fd,
            criu_bin=criu_bin,
            log_file=log_file,
            verbosity=verbosity,
            extra_args=extra_args,
        )
        proc = subprocess.Popen(
            argv,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            pass_fds=(w_fd,),
            env=DEFAULT_ENV if env is None else env,
            start_new_session=True,
        )
    except Exception as exc:
        os.close(w_fd)
        os.close(r_fd)
        if proc is not None:
            _terminate_process_group(proc, sigterm_timeout=1.0)
        raise CriuDaemonError(f"failed to start criu lazy-pages: {exc}") from exc

    os.close(w_fd)
    try:
        poller = select.poll()
        poller.register(r_fd, select.POLLIN | select.POLLHUP | select.POLLERR)
        events = poller.poll(int(startup_timeout * 1000))
        if not events:
            raise CriuDaemonError(
                f"criu lazy-pages did not signal readiness within {startup_timeout:.2f}s"
            )
        signal_bytes = os.read(r_fd, 64)
        if not signal_bytes:
            rc = proc.poll()
            stderr_tail = ""
            if proc.stderr is not None:
                stderr_tail = proc.stderr.read().decode("utf-8", errors="replace")[-300:]
            raise CriuDaemonError(
                f"criu lazy-pages exited before signaling ready (rc={rc}): {stderr_tail}"
            )
        if proc.poll() is not None:
            stderr_tail = ""
            if proc.stderr is not None:
                stderr_tail = proc.stderr.read().decode("utf-8", errors="replace")[-300:]
            raise CriuDaemonError(
                f"criu lazy-pages exited immediately after signaling (rc={proc.returncode}): {stderr_tail}"
            )
    except Exception:
        _terminate_process_group(proc, sigterm_timeout=1.0)
        for pipe in (proc.stdout, proc.stderr):
            if pipe is not None:
                try:
                    pipe.close()
                except OSError:
                    pass
        raise
    finally:
        os.close(r_fd)

    return LazyPagesDaemon(
        proc,
        argv,
        img,
        wdir,
        page_server=page_server,
        address=address,
        port=port,
    )


def build_restore_lazy_argv(
    images_dir: str | os.PathLike[str],
    *,
    work_dir: str | os.PathLike[str] | None = None,
    parent_images_dir: str | os.PathLike[str] | None = None,
    restore_detached: bool = True,
    leave_stopped: bool = False,
    criu_bin: str = DEFAULT_CRIU_BIN,
    log_file: str = "restore.log",
    verbosity: int = 1,
    extra_args: Sequence[str] = (),
) -> list[str]:
    """Build stock CRIU 4.1.1 `restore --lazy-pages` argv."""
    verbosity = _validate_verbosity(verbosity)
    img = Path(images_dir)
    argv = [criu_bin, "restore", "--images-dir", str(img), "--lazy-pages"]
    if restore_detached:
        argv.append("--restore-detached")
    if leave_stopped:
        argv.append("--leave-stopped")
    if work_dir is not None:
        argv.extend(["--work-dir", str(work_dir)])
    if parent_images_dir is not None:
        argv.extend(["--prev-images-dir", _relative_prev_images_dir(img, parent_images_dir)])
    if log_file:
        argv.extend(["--log-file", log_file])
    argv.append(f"-v{verbosity}")
    argv.extend(extra_args)
    return argv


def restore_lazy(
    images_dir: str | os.PathLike[str],
    *,
    daemon: LazyPagesDaemon | None = None,
    stop_daemon_on_error: bool = True,
    work_dir: str | os.PathLike[str] | None = None,
    parent_images_dir: str | os.PathLike[str] | None = None,
    restore_detached: bool = True,
    leave_stopped: bool = False,
    criu_bin: str = DEFAULT_CRIU_BIN,
    log_file: str = "restore.log",
    verbosity: int = 1,
    timeout: float = DEFAULT_CRIU_TIMEOUT,
    extra_args: Sequence[str] = (),
    env: dict[str, str] | None = None,
) -> CriuExecResult:
    """Execute `criu restore --lazy-pages`, tearing down `daemon` fail-closed on error."""
    if daemon is not None and not daemon.is_running():
        raise CriuDaemonError("lazy-pages daemon is not running before restore")
    img = Path(images_dir)
    parent = Path(parent_images_dir) if parent_images_dir is not None else None
    argv = build_restore_lazy_argv(
        img,
        work_dir=work_dir,
        parent_images_dir=parent,
        restore_detached=restore_detached,
        leave_stopped=leave_stopped,
        criu_bin=criu_bin,
        log_file=log_file,
        verbosity=verbosity,
        extra_args=extra_args,
    )
    try:
        return _run_criu_command("restore", argv, img, parent, timeout=timeout, env=env)
    except Exception:
        if daemon is not None and stop_daemon_on_error:
            daemon.stop()
        raise


@contextmanager
def lazy_restore_session(
    images_dir: str | os.PathLike[str],
    *,
    work_dir: str | os.PathLike[str] | None = None,
    parent_images_dir: str | os.PathLike[str] | None = None,
    page_server: bool = True,
    address: str | None = None,
    port: int | None = None,
    criu_bin: str = DEFAULT_CRIU_BIN,
    startup_timeout: float = DEFAULT_LAZY_STARTUP_TIMEOUT,
    extra_daemon_args: Sequence[str] = (),
    env: dict[str, str] | None = None,
) -> Iterator[LazyPagesDaemon]:
    """Context manager guaranteeing fail-closed teardown of the lazy-pages daemon."""
    daemon = start_lazy_pages_daemon(
        images_dir,
        work_dir=work_dir,
        parent_images_dir=parent_images_dir,
        page_server=page_server,
        address=address,
        port=port,
        criu_bin=criu_bin,
        startup_timeout=startup_timeout,
        extra_args=extra_daemon_args,
        env=env,
    )
    try:
        yield daemon
    finally:
        daemon.stop()
