//! Verified Path-B cold-start workspace diff validation and contained host apply.

use std::ffi::OsStr;
use std::fmt;
use std::fs::File;
use std::io::{ErrorKind, Write as _};
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{
    AtFlags, Dir, Mode, OFlags, Stat, fchmod, fstat, fsync, mkdirat, open, openat, renameat,
    statat, syncfs, unlinkat,
};
use rustix::io::Errno;
use sandproof_protocol::lifecycle::{
    ContentDigest, PROMOTE_DIFF_FORMAT_VERSION, PromoteDiffEntryDecision, PromoteDiffManifest,
    PromoteDiffOp, PromotePathFlags, decide_promote_diff_entry, inspect_promote_diff_path,
};
use sha2::{Digest as _, Sha256};

const FORBIDDEN_MEMORY_FILES: [&str; 3] = ["restore-memory.bin", "memory.bin", "snapshot.mem"];
const MAX_TRAVERSAL_DEPTH: usize = 64;
const MAX_REMOVE_VISITED: u64 = 16_384;
const TEMP_CREATE_RETRIES: u32 = 16;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromoteDiffError {
    UnsupportedFormat,
    DigestMismatch,
    EntryDigestMismatch,
    InvalidPath,
    PathEscape,
    SymlinkOrHardlink,
    SpecialFile,
    QuotaExceeded,
    InvalidMode,
    UnsafeRoot,
    MemorySnapshotPresent,
    Io(ErrorKind),
}

impl fmt::Display for PromoteDiffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for PromoteDiffError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromoteDiffSummary {
    pub entry_count: u64,
    pub total_bytes: u64,
    pub digest: ContentDigest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromoteDiffApplyReport {
    pub applied_ops: u64,
    pub applied_bytes: u64,
    pub digest: ContentDigest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QuotaState {
    cumulative_bytes: u64,
    max_total_bytes: u64,
    entry_count: u64,
    max_entries: u64,
}

impl QuotaState {
    const fn new(max_total_bytes: u64, max_entries: u64) -> Self {
        Self {
            cumulative_bytes: 0,
            max_total_bytes,
            entry_count: 0,
            max_entries,
        }
    }
}

#[derive(Clone, Copy)]
struct LiveInodeFlags {
    is_symlink: bool,
    is_hardlink: bool,
    is_special_device: bool,
}

impl LiveInodeFlags {
    fn from_optional_stat(st: Option<&Stat>) -> Self {
        match st {
            None => Self {
                is_symlink: false,
                is_hardlink: false,
                is_special_device: false,
            },
            Some(stat) => {
                let (is_symlink, is_hardlink, is_special_device) = stat_inode_flags(stat);
                Self {
                    is_symlink,
                    is_hardlink,
                    is_special_device,
                }
            }
        }
    }
}

/// Compute the domain-separated SHA-256 digest of a manifest's canonical byte encoding.
#[must_use]
pub fn compute_manifest_digest(manifest: &PromoteDiffManifest) -> ContentDigest {
    let canonical = manifest.canonical_bytes();
    ContentDigest::from_sha256(Sha256::digest(canonical).into())
}

fn map_errno(errno: Errno) -> PromoteDiffError {
    if errno == Errno::LOOP {
        return PromoteDiffError::SymlinkOrHardlink;
    }
    PromoteDiffError::Io(std::io::Error::from(errno).kind())
}

fn map_entry_decision(
    decision: PromoteDiffEntryDecision,
    is_malformed: bool,
) -> Result<(), PromoteDiffError> {
    match decision {
        PromoteDiffEntryDecision::ApplyRegularOrDir => {
            if is_malformed {
                Err(PromoteDiffError::InvalidPath)
            } else {
                Ok(())
            }
        }
        PromoteDiffEntryDecision::RejectPathEscape => Err(PromoteDiffError::PathEscape),
        PromoteDiffEntryDecision::RejectSymlinkOrHardlink => {
            Err(PromoteDiffError::SymlinkOrHardlink)
        }
        PromoteDiffEntryDecision::RejectSpecialFile => Err(PromoteDiffError::SpecialFile),
        PromoteDiffEntryDecision::RejectQuotaExceeded => Err(PromoteDiffError::QuotaExceeded),
    }
}

fn stat_inode_flags(st: &Stat) -> (bool, bool, bool) {
    let mode_type = st.st_mode & 0o170_000;
    let is_symlink = mode_type == 0o120_000;
    let is_hardlink = mode_type == 0o100_000 && st.st_nlink > 1;
    let is_special_device =
        mode_type != 0o100_000 && mode_type != 0o040_000 && mode_type != 0o120_000;
    (is_symlink, is_hardlink, is_special_device)
}

fn admit_live_stat(
    flags: PromotePathFlags,
    inode: LiveInodeFlags,
    entry_bytes: u64,
    quota: QuotaState,
) -> Result<QuotaState, PromoteDiffError> {
    let decision = decide_promote_diff_entry(
        flags.is_absolute,
        flags.has_parent_dir,
        inode.is_symlink,
        inode.is_hardlink,
        inode.is_special_device,
        entry_bytes,
        quota.cumulative_bytes,
        quota.max_total_bytes,
        quota.entry_count,
        quota.max_entries,
    );
    map_entry_decision(decision, flags.is_malformed)?;
    let next_bytes = quota
        .cumulative_bytes
        .checked_add(entry_bytes)
        .ok_or(PromoteDiffError::QuotaExceeded)?;
    let next_entries = quota
        .entry_count
        .checked_add(1)
        .ok_or(PromoteDiffError::QuotaExceeded)?;
    Ok(QuotaState {
        cumulative_bytes: next_bytes,
        entry_count: next_entries,
        ..quota
    })
}

fn admit_live_leaf(
    parent_fd: impl AsFd,
    leaf: &str,
    flags: PromotePathFlags,
    entry_bytes: u64,
    quota: QuotaState,
) -> Result<(Option<Stat>, QuotaState), PromoteDiffError> {
    match statat(parent_fd, leaf, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => {
            let next_quota = admit_live_stat(
                flags,
                LiveInodeFlags::from_optional_stat(Some(&st)),
                entry_bytes,
                quota,
            )?;
            Ok((Some(st), next_quota))
        }
        Err(Errno::NOENT) => {
            let next_quota = admit_live_stat(
                flags,
                LiveInodeFlags::from_optional_stat(None),
                entry_bytes,
                quota,
            )?;
            Ok((None, next_quota))
        }
        Err(errno) => Err(map_errno(errno)),
    }
}

/// Verify manifest format version, full canonical SHA-256 digest, path safety,
/// entry quotas, mode bits (`<= 0o777`), and per-file SHA-256 digests.
///
/// # Errors
/// Returns `PromoteDiffError` if any check fails.
pub fn validate_diff_manifest(
    manifest: &PromoteDiffManifest,
    expected_digest: ContentDigest,
    max_total_bytes: u64,
    max_entries: u64,
) -> Result<PromoteDiffSummary, PromoteDiffError> {
    if manifest.format_version != PROMOTE_DIFF_FORMAT_VERSION {
        return Err(PromoteDiffError::UnsupportedFormat);
    }
    let digest = compute_manifest_digest(manifest);
    if digest != expected_digest {
        return Err(PromoteDiffError::DigestMismatch);
    }

    let mut cumulative_bytes: u64 = 0;
    let mut entry_count: u64 = 0;

    for op in &manifest.ops {
        let (path, entry_bytes) = extract_and_check_op_payload(op)?;
        let flags = inspect_promote_diff_path(path);
        if flags.is_absolute || flags.has_parent_dir {
            return Err(PromoteDiffError::PathEscape);
        }
        if flags.is_malformed {
            return Err(PromoteDiffError::InvalidPath);
        }
        let next_bytes = cumulative_bytes
            .checked_add(entry_bytes)
            .ok_or(PromoteDiffError::QuotaExceeded)?;
        let next_entries = entry_count
            .checked_add(1)
            .ok_or(PromoteDiffError::QuotaExceeded)?;
        if next_bytes > max_total_bytes || next_entries > max_entries {
            return Err(PromoteDiffError::QuotaExceeded);
        }
        cumulative_bytes = next_bytes;
        entry_count = next_entries;
    }

    Ok(PromoteDiffSummary {
        entry_count,
        total_bytes: cumulative_bytes,
        digest,
    })
}

fn extract_and_check_op_payload(op: &PromoteDiffOp) -> Result<(&str, u64), PromoteDiffError> {
    match op {
        PromoteDiffOp::UpsertFile {
            path,
            mode,
            sha256,
            bytes,
        } => {
            if *mode > 0o777 {
                return Err(PromoteDiffError::InvalidMode);
            }
            let actual: [u8; 32] = Sha256::digest(bytes).into();
            if actual != *sha256 {
                return Err(PromoteDiffError::EntryDigestMismatch);
            }
            let len = u64::try_from(bytes.len()).map_err(|_| PromoteDiffError::QuotaExceeded)?;
            Ok((path.as_str(), len))
        }
        PromoteDiffOp::CreateDir { path, mode } => {
            if *mode > 0o777 {
                return Err(PromoteDiffError::InvalidMode);
            }
            Ok((path.as_str(), 0))
        }
        PromoteDiffOp::DeletePath { path } => Ok((path.as_str(), 0)),
    }
}

fn check_safe_cold_root(root_dir: &Path) -> Result<(), PromoteDiffError> {
    if root_dir.as_os_str().is_empty()
        || root_dir == Path::new("/")
        || root_dir.starts_with("/proc")
    {
        return Err(PromoteDiffError::UnsafeRoot);
    }
    if let Ok(canonical) = std::fs::canonicalize(root_dir)
        && (canonical == Path::new("/") || canonical.starts_with("/proc"))
    {
        return Err(PromoteDiffError::UnsafeRoot);
    }
    for name in FORBIDDEN_MEMORY_FILES {
        if std::fs::symlink_metadata(root_dir.join(name)).is_ok() {
            return Err(PromoteDiffError::MemorySnapshotPresent);
        }
    }
    if let Some(parent) = root_dir.parent()
        && !parent.as_os_str().is_empty()
    {
        for name in FORBIDDEN_MEMORY_FILES {
            if std::fs::symlink_metadata(parent.join(name)).is_ok() {
                return Err(PromoteDiffError::MemorySnapshotPresent);
            }
        }
    }
    Ok(())
}

fn open_pinned_root(root_dir: &Path) -> Result<OwnedFd, PromoteDiffError> {
    let root_fd = open(
        root_dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(map_errno)?;
    let st = fstat(&root_fd).map_err(map_errno)?;
    if (st.st_mode & 0o170_000) != 0o040_000 {
        return Err(PromoteDiffError::UnsafeRoot);
    }
    Ok(root_fd)
}

enum ParentWalk {
    Found { parent_fd: OwnedFd, leaf: String },
    MissingAncestor,
}

fn map_non_dir_parent(cur_fd: impl AsFd, seg: &str) -> PromoteDiffError {
    match statat(cur_fd, seg, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => {
            let (is_symlink, is_hardlink, is_special) = stat_inode_flags(&st);
            if is_symlink || is_hardlink {
                PromoteDiffError::SymlinkOrHardlink
            } else if is_special {
                PromoteDiffError::SpecialFile
            } else {
                PromoteDiffError::Io(ErrorKind::NotADirectory)
            }
        }
        Err(errno) => map_errno(errno),
    }
}

fn walk_parent_segments(
    root_fd: &OwnedFd,
    rel_path: &str,
    create_missing: bool,
) -> Result<ParentWalk, PromoteDiffError> {
    let mut segs: Vec<&str> = rel_path.split('/').collect();
    let Some(leaf) = segs.pop() else {
        return Err(PromoteDiffError::InvalidPath);
    };
    if segs.len() >= MAX_TRAVERSAL_DEPTH {
        return Err(PromoteDiffError::InvalidPath);
    }

    let mut cur_fd = root_fd
        .try_clone()
        .map_err(|err| PromoteDiffError::Io(err.kind()))?;
    for seg in segs {
        match openat(
            &cur_fd,
            seg,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(next_fd) => cur_fd = next_fd,
            Err(Errno::NOENT) if create_missing => {
                match mkdirat(&cur_fd, seg, Mode::from_raw_mode(0o755)) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(errno) => return Err(map_errno(errno)),
                }
                cur_fd = openat(
                    &cur_fd,
                    seg,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(map_errno)?;
            }
            Err(Errno::NOENT) => return Ok(ParentWalk::MissingAncestor),
            Err(Errno::LOOP) => return Err(PromoteDiffError::SymlinkOrHardlink),
            Err(Errno::NOTDIR) => return Err(map_non_dir_parent(&cur_fd, seg)),
            Err(errno) => return Err(map_errno(errno)),
        }
    }

    Ok(ParentWalk::Found {
        parent_fd: cur_fd,
        leaf: leaf.to_owned(),
    })
}

fn preflight_live_ops(
    root_fd: &OwnedFd,
    ops: &[PromoteDiffOp],
    max_total_bytes: u64,
    max_entries: u64,
) -> Result<(), PromoteDiffError> {
    let mut quota = QuotaState::new(max_total_bytes, max_entries);

    for op in ops {
        let (path, entry_bytes) = extract_and_check_op_payload(op)?;
        let flags = inspect_promote_diff_path(path);
        match walk_parent_segments(root_fd, path, false)? {
            ParentWalk::MissingAncestor => {
                quota = admit_live_stat(
                    flags,
                    LiveInodeFlags::from_optional_stat(None),
                    entry_bytes,
                    quota,
                )?;
            }
            ParentWalk::Found { parent_fd, leaf } => {
                let (maybe_st, next_quota) =
                    admit_live_leaf(&parent_fd, &leaf, flags, entry_bytes, quota)?;
                quota = next_quota;
                if let Some(st) = maybe_st {
                    let is_dir = (st.st_mode & 0o170_000) == 0o040_000;
                    match op {
                        PromoteDiffOp::CreateDir { .. } if !is_dir => {
                            return Err(PromoteDiffError::Io(ErrorKind::AlreadyExists));
                        }
                        PromoteDiffOp::UpsertFile { .. } if is_dir => {
                            return Err(PromoteDiffError::Io(ErrorKind::IsADirectory));
                        }
                        PromoteDiffOp::DeletePath { .. } if is_dir => {
                            let _ = scan_remove_tree(&parent_fd, &leaf, max_total_bytes)?;
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    Ok(())
}

fn apply_create_dir(
    root_fd: &OwnedFd,
    path: &str,
    mode: u32,
    quota: &mut QuotaState,
) -> Result<(), PromoteDiffError> {
    let flags = inspect_promote_diff_path(path);
    let ParentWalk::Found { parent_fd, leaf } = walk_parent_segments(root_fd, path, true)? else {
        return Err(PromoteDiffError::InvalidPath);
    };
    let (maybe_st, next_quota) = admit_live_leaf(&parent_fd, &leaf, flags, 0, *quota)?;
    if let Some(st) = maybe_st
        && (st.st_mode & 0o170_000) != 0o040_000
    {
        return Err(PromoteDiffError::Io(ErrorKind::AlreadyExists));
    }

    let target_mode = Mode::from_raw_mode(mode & 0o777);
    match mkdirat(&parent_fd, leaf.as_str(), target_mode) {
        Ok(()) => {}
        Err(Errno::EXIST) => {
            let st =
                statat(&parent_fd, leaf.as_str(), AtFlags::SYMLINK_NOFOLLOW).map_err(map_errno)?;
            let _ = admit_live_stat(
                flags,
                LiveInodeFlags::from_optional_stat(Some(&st)),
                0,
                *quota,
            )?;
            if (st.st_mode & 0o170_000) != 0o040_000 {
                return Err(PromoteDiffError::Io(ErrorKind::AlreadyExists));
            }
        }
        Err(errno) => return Err(map_errno(errno)),
    }

    let dir_fd = openat(
        &parent_fd,
        leaf.as_str(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(map_errno)?;
    fchmod(&dir_fd, target_mode).map_err(map_errno)?;
    fsync(&dir_fd).map_err(map_errno)?;
    fsync(&parent_fd).map_err(map_errno)?;
    *quota = next_quota;
    Ok(())
}

fn create_temp_file_excl(
    parent_fd: &OwnedFd,
    mode: Mode,
) -> Result<(String, File), PromoteDiffError> {
    let pid = std::process::id();
    for _ in 0..TEMP_CREATE_RETRIES {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let name = format!(".promote-diff.tmp.{pid}.{seq}");
        match openat(
            parent_fd,
            name.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            mode,
        ) {
            Ok(fd) => return Ok((name, File::from(fd))),
            Err(Errno::EXIST) => {}
            Err(errno) => return Err(map_errno(errno)),
        }
    }
    Err(PromoteDiffError::Io(ErrorKind::AlreadyExists))
}

fn apply_upsert_file(
    root_fd: &OwnedFd,
    path: &str,
    mode: u32,
    bytes: &[u8],
    quota: &mut QuotaState,
) -> Result<(), PromoteDiffError> {
    let flags = inspect_promote_diff_path(path);
    let entry_bytes = u64::try_from(bytes.len()).map_err(|_| PromoteDiffError::QuotaExceeded)?;
    let ParentWalk::Found { parent_fd, leaf } = walk_parent_segments(root_fd, path, true)? else {
        return Err(PromoteDiffError::InvalidPath);
    };
    let (maybe_st, next_quota) = admit_live_leaf(&parent_fd, &leaf, flags, entry_bytes, *quota)?;
    if let Some(st) = maybe_st
        && (st.st_mode & 0o170_000) == 0o040_000
    {
        return Err(PromoteDiffError::Io(ErrorKind::IsADirectory));
    }

    let target_mode = Mode::from_raw_mode(mode & 0o777);
    let (tmp_name, mut tmp_file) = create_temp_file_excl(&parent_fd, target_mode)?;
    let write_res = (|| -> Result<(), PromoteDiffError> {
        tmp_file
            .write_all(bytes)
            .map_err(|err| PromoteDiffError::Io(err.kind()))?;
        fchmod(&tmp_file, target_mode).map_err(map_errno)?;
        tmp_file
            .sync_all()
            .map_err(|err| PromoteDiffError::Io(err.kind()))?;
        drop(tmp_file);

        let (recheck_st, _) = admit_live_leaf(&parent_fd, &leaf, flags, entry_bytes, *quota)?;
        if let Some(st) = recheck_st
            && (st.st_mode & 0o170_000) == 0o040_000
        {
            return Err(PromoteDiffError::Io(ErrorKind::IsADirectory));
        }

        renameat(&parent_fd, tmp_name.as_str(), &parent_fd, leaf.as_str()).map_err(map_errno)?;
        fsync(&parent_fd).map_err(map_errno)?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = unlinkat(&parent_fd, tmp_name.as_str(), AtFlags::empty());
    } else {
        *quota = next_quota;
    }
    write_res
}

struct ScanFrame {
    dir_fd: OwnedFd,
    segments: Vec<String>,
    pending_subdirs: Vec<String>,
}

fn open_scan_frame(
    dir_fd: OwnedFd,
    segments: Vec<String>,
    visited: &mut u64,
    max_total_bytes: u64,
    collected: &mut Vec<(Vec<String>, bool)>,
) -> Result<ScanFrame, PromoteDiffError> {
    let dup_fd = openat(
        &dir_fd,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(map_errno)?;
    let dir = Dir::new(dup_fd).map_err(map_errno)?;
    let mut pending_subdirs = Vec::new();
    let child_flags = PromotePathFlags {
        is_absolute: false,
        has_parent_dir: false,
        is_malformed: false,
    };

    for item in dir {
        let item = item.map_err(map_errno)?;
        let bytes = item.file_name().to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        let child = OsStr::from_bytes(bytes);
        let child_str = child.to_str().ok_or(PromoteDiffError::InvalidPath)?;
        if child_str.contains('\\') || child_str.contains('\0') {
            return Err(PromoteDiffError::InvalidPath);
        }
        let st = statat(&dir_fd, child, AtFlags::SYMLINK_NOFOLLOW).map_err(map_errno)?;
        let next_quota = admit_live_stat(
            child_flags,
            LiveInodeFlags::from_optional_stat(Some(&st)),
            0,
            QuotaState {
                cumulative_bytes: 0,
                max_total_bytes,
                entry_count: *visited,
                max_entries: MAX_REMOVE_VISITED,
            },
        )?;
        *visited = next_quota.entry_count;
        let is_dir = (st.st_mode & 0o170_000) == 0o040_000;
        let mut child_segments = segments.clone();
        child_segments.push(child_str.to_owned());
        collected.push((child_segments, is_dir));
        if is_dir {
            pending_subdirs.push(child_str.to_owned());
        }
    }

    pending_subdirs.reverse();
    Ok(ScanFrame {
        dir_fd,
        segments,
        pending_subdirs,
    })
}

fn scan_remove_tree(
    parent_fd: &OwnedFd,
    root_name: &str,
    max_total_bytes: u64,
) -> Result<Vec<(Vec<String>, bool)>, PromoteDiffError> {
    let mut visited: u64 = 0;
    let root_st = statat(parent_fd, root_name, AtFlags::SYMLINK_NOFOLLOW).map_err(map_errno)?;
    let next_quota = admit_live_stat(
        inspect_promote_diff_path(root_name),
        LiveInodeFlags::from_optional_stat(Some(&root_st)),
        0,
        QuotaState {
            cumulative_bytes: 0,
            max_total_bytes,
            entry_count: visited,
            max_entries: MAX_REMOVE_VISITED,
        },
    )?;
    visited = next_quota.entry_count;

    let root_dir_fd = openat(
        parent_fd,
        root_name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(map_errno)?;
    let mut collected = vec![(vec![root_name.to_owned()], true)];
    let mut stack = vec![open_scan_frame(
        root_dir_fd,
        vec![root_name.to_owned()],
        &mut visited,
        max_total_bytes,
        &mut collected,
    )?];

    while !stack.is_empty() {
        let next = stack
            .last_mut()
            .and_then(|top| top.pending_subdirs.pop().map(|s| (s, top.segments.clone())));
        if let Some((sub_name, mut sub_segments)) = next {
            if stack.len() >= MAX_TRAVERSAL_DEPTH {
                return Err(PromoteDiffError::QuotaExceeded);
            }
            let sub_fd = {
                let parent = stack.last().ok_or(PromoteDiffError::InvalidPath)?;
                openat(
                    &parent.dir_fd,
                    sub_name.as_str(),
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(map_errno)?
            };
            sub_segments.push(sub_name);
            let frame = open_scan_frame(
                sub_fd,
                sub_segments,
                &mut visited,
                max_total_bytes,
                &mut collected,
            )?;
            stack.push(frame);
        } else {
            let _ = stack.pop();
        }
    }

    Ok(collected)
}

fn unlink_scanned_entry(
    parent_fd: &OwnedFd,
    segments: &[String],
    expected_is_dir: bool,
    unlink_index: u64,
    max_total_bytes: u64,
) -> Result<(), PromoteDiffError> {
    let Some((leaf, ancestors)) = segments.split_last() else {
        return Err(PromoteDiffError::InvalidPath);
    };
    let mut cur_fd = parent_fd
        .try_clone()
        .map_err(|err| PromoteDiffError::Io(err.kind()))?;
    for seg in ancestors {
        cur_fd = openat(
            &cur_fd,
            seg.as_str(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(map_errno)?;
    }
    let flags = PromotePathFlags {
        is_absolute: false,
        has_parent_dir: false,
        is_malformed: false,
    };
    let (maybe_st, _) = admit_live_leaf(
        &cur_fd,
        leaf,
        flags,
        0,
        QuotaState {
            cumulative_bytes: 0,
            max_total_bytes,
            entry_count: unlink_index,
            max_entries: MAX_REMOVE_VISITED,
        },
    )?;
    if let Some(st) = maybe_st {
        let is_dir = (st.st_mode & 0o170_000) == 0o040_000;
        if is_dir != expected_is_dir {
            return Err(PromoteDiffError::InvalidPath);
        }
        let unlink_flags = if expected_is_dir {
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        unlinkat(&cur_fd, leaf.as_str(), unlink_flags).map_err(map_errno)?;
    }
    Ok(())
}

fn remove_dir_verified(
    parent_fd: &OwnedFd,
    name: &str,
    max_total_bytes: u64,
) -> Result<(), PromoteDiffError> {
    let entries = scan_remove_tree(parent_fd, name, max_total_bytes)?;
    let mut unlink_index: u64 = 0;
    for (segments, is_dir) in entries.iter().rev() {
        unlink_scanned_entry(parent_fd, segments, *is_dir, unlink_index, max_total_bytes)?;
        unlink_index = unlink_index
            .checked_add(1)
            .ok_or(PromoteDiffError::QuotaExceeded)?;
    }
    Ok(())
}

fn apply_delete_path(
    root_fd: &OwnedFd,
    path: &str,
    quota: &mut QuotaState,
) -> Result<(), PromoteDiffError> {
    let flags = inspect_promote_diff_path(path);
    let ParentWalk::Found { parent_fd, leaf } = walk_parent_segments(root_fd, path, false)? else {
        *quota = admit_live_stat(flags, LiveInodeFlags::from_optional_stat(None), 0, *quota)?;
        return Ok(());
    };
    let (maybe_st, next_quota) = admit_live_leaf(&parent_fd, &leaf, flags, 0, *quota)?;
    let Some(st) = maybe_st else {
        *quota = next_quota;
        return Ok(());
    };
    if (st.st_mode & 0o170_000) == 0o040_000 {
        remove_dir_verified(&parent_fd, &leaf, quota.max_total_bytes)?;
    } else {
        let _ = admit_live_leaf(&parent_fd, &leaf, flags, 0, *quota)?;
        unlinkat(&parent_fd, leaf.as_str(), AtFlags::empty()).map_err(map_errno)?;
    }
    fsync(&parent_fd).map_err(map_errno)?;
    *quota = next_quota;
    Ok(())
}

/// Validate a diff manifest and apply it safely inside `root_dir` in two phases:
/// 1. Read-only pre-flight over the manifest and every live target/subtree.
/// 2. Atomic contained apply using pinned `openat(..., OFlags::NOFOLLOW)` traversal,
///    `statat(..., SYMLINK_NOFOLLOW)` inode checks, atomic temp-file + `renameat`,
///    and `fsync` + `syncfs`.
///
/// # Errors
/// Refuses unsafe roots, memory snapshot artifacts, digest mismatches, path
/// escapes, symlinks, hardlinks, special devices, invalid modes, or quota overflows.
pub fn apply_verified_diff_bundle(
    root_dir: &Path,
    manifest: &PromoteDiffManifest,
    expected_digest: ContentDigest,
    max_total_bytes: u64,
    max_entries: u64,
) -> Result<PromoteDiffApplyReport, PromoteDiffError> {
    check_safe_cold_root(root_dir)?;
    let summary = validate_diff_manifest(manifest, expected_digest, max_total_bytes, max_entries)?;
    let root_fd = open_pinned_root(root_dir)?;
    preflight_live_ops(&root_fd, &manifest.ops, max_total_bytes, max_entries)?;

    let mut quota = QuotaState::new(max_total_bytes, max_entries);
    for op in &manifest.ops {
        match op {
            PromoteDiffOp::CreateDir { path, mode } => {
                apply_create_dir(&root_fd, path, *mode, &mut quota)?;
            }
            PromoteDiffOp::UpsertFile {
                path, mode, bytes, ..
            } => {
                apply_upsert_file(&root_fd, path, *mode, bytes, &mut quota)?;
            }
            PromoteDiffOp::DeletePath { path } => {
                apply_delete_path(&root_fd, path, &mut quota)?;
            }
        }
    }

    fsync(&root_fd).map_err(map_errno)?;
    match syncfs(&root_fd) {
        Ok(()) | Err(Errno::NOSYS | Errno::OPNOTSUPP) => {}
        Err(errno) => return Err(map_errno(errno)),
    }

    Ok(PromoteDiffApplyReport {
        applied_ops: summary.entry_count,
        applied_bytes: summary.total_bytes,
        digest: summary.digest,
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, mknodat, open};
    use sandproof_protocol::lifecycle::{MAX_PROMOTE_DIFF_BYTES, MAX_PROMOTE_DIFF_ENTRIES};

    use super::*;

    fn sha256_of(bytes: &[u8]) -> [u8; 32] {
        Sha256::digest(bytes).into()
    }

    fn make_manifest(ops: Vec<PromoteDiffOp>) -> (PromoteDiffManifest, ContentDigest) {
        let manifest = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops,
        };
        let digest = compute_manifest_digest(&manifest);
        (manifest, digest)
    }

    #[test]
    fn happy_path_mode_preservation_and_replay_idempotency() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("rootfs");
        std::fs::create_dir_all(root.join("stale")).unwrap();
        std::fs::write(root.join("stale/old.txt"), b"remove-me").unwrap();

        let script = b"#!/bin/sh\necho hi\n";
        let (manifest, digest) = make_manifest(vec![
            PromoteDiffOp::CreateDir {
                path: "app/bin".to_owned(),
                mode: 0o750,
            },
            PromoteDiffOp::UpsertFile {
                path: "app/bin/run.sh".to_owned(),
                mode: 0o755,
                sha256: sha256_of(script),
                bytes: script.to_vec(),
            },
            PromoteDiffOp::UpsertFile {
                path: "app/config.json".to_owned(),
                mode: 0o600,
                sha256: sha256_of(b"{}"),
                bytes: b"{}".to_vec(),
            },
            PromoteDiffOp::DeletePath {
                path: "stale".to_owned(),
            },
        ]);

        let report1 = apply_verified_diff_bundle(
            &root,
            &manifest,
            digest,
            MAX_PROMOTE_DIFF_BYTES,
            MAX_PROMOTE_DIFF_ENTRIES,
        )
        .unwrap();
        assert_eq!(report1.applied_ops, 4);
        assert_eq!(report1.applied_bytes, script.len() as u64 + 2);
        assert_eq!(report1.digest, digest);

        assert!(!root.join("stale").exists());
        assert_eq!(std::fs::read(root.join("app/bin/run.sh")).unwrap(), script);
        assert_eq!(
            std::fs::metadata(root.join("app/bin"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o750
        );
        assert_eq!(
            std::fs::metadata(root.join("app/bin/run.sh"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        assert_eq!(
            std::fs::metadata(root.join("app/config.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        let report2 = apply_verified_diff_bundle(
            &root,
            &manifest,
            digest,
            MAX_PROMOTE_DIFF_BYTES,
            MAX_PROMOTE_DIFF_ENTRIES,
        )
        .unwrap();
        assert_eq!(report2, report1);
    }

    #[test]
    fn rejects_absolute_path_and_parent_traversal() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("rootfs");
        std::fs::create_dir_all(&root).unwrap();

        let (abs_manifest, abs_digest) = make_manifest(vec![PromoteDiffOp::UpsertFile {
            path: "/etc/passwd".to_owned(),
            mode: 0o644,
            sha256: sha256_of(b"x"),
            bytes: b"x".to_vec(),
        }]);
        assert_eq!(
            apply_verified_diff_bundle(
                &root,
                &abs_manifest,
                abs_digest,
                MAX_PROMOTE_DIFF_BYTES,
                MAX_PROMOTE_DIFF_ENTRIES,
            ),
            Err(PromoteDiffError::PathEscape)
        );

        let (dotdot_manifest, dotdot_digest) = make_manifest(vec![PromoteDiffOp::UpsertFile {
            path: "a/../../escape".to_owned(),
            mode: 0o644,
            sha256: sha256_of(b"x"),
            bytes: b"x".to_vec(),
        }]);
        assert_eq!(
            apply_verified_diff_bundle(
                &root,
                &dotdot_manifest,
                dotdot_digest,
                MAX_PROMOTE_DIFF_BYTES,
                MAX_PROMOTE_DIFF_ENTRIES,
            ),
            Err(PromoteDiffError::PathEscape)
        );
    }

    #[test]
    fn rejects_symlink_leaf_and_symlink_parent_escape_and_preserves_siblings() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("rootfs");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), b"keep").unwrap();

        std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("leaf_link")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("dir_link")).unwrap();

        let (leaf_m, leaf_d) = make_manifest(vec![PromoteDiffOp::UpsertFile {
            path: "leaf_link".to_owned(),
            mode: 0o644,
            sha256: sha256_of(b"pwn"),
            bytes: b"pwn".to_vec(),
        }]);
        assert_eq!(
            apply_verified_diff_bundle(
                &root,
                &leaf_m,
                leaf_d,
                MAX_PROMOTE_DIFF_BYTES,
                MAX_PROMOTE_DIFF_ENTRIES,
            ),
            Err(PromoteDiffError::SymlinkOrHardlink)
        );

        let (parent_m, parent_d) = make_manifest(vec![PromoteDiffOp::UpsertFile {
            path: "dir_link/secret.txt".to_owned(),
            mode: 0o644,
            sha256: sha256_of(b"pwn"),
            bytes: b"pwn".to_vec(),
        }]);
        assert_eq!(
            apply_verified_diff_bundle(
                &root,
                &parent_m,
                parent_d,
                MAX_PROMOTE_DIFF_BYTES,
                MAX_PROMOTE_DIFF_ENTRIES,
            ),
            Err(PromoteDiffError::SymlinkOrHardlink)
        );
        assert_eq!(std::fs::read(outside.join("secret.txt")).unwrap(), b"keep");

        // Pre-flight + subtree pre-scan must NOT unlink sibling `keep.txt` when `sub/bad` is a symlink.
        std::fs::create_dir_all(root.join("dir_with_sym/sub")).unwrap();
        std::fs::write(root.join("dir_with_sym/keep.txt"), b"do-not-delete").unwrap();
        std::os::unix::fs::symlink(
            outside.join("secret.txt"),
            root.join("dir_with_sym/sub/bad"),
        )
        .unwrap();
        let (del_m, del_d) = make_manifest(vec![PromoteDiffOp::DeletePath {
            path: "dir_with_sym".to_owned(),
        }]);
        assert_eq!(
            apply_verified_diff_bundle(
                &root,
                &del_m,
                del_d,
                MAX_PROMOTE_DIFF_BYTES,
                MAX_PROMOTE_DIFF_ENTRIES,
            ),
            Err(PromoteDiffError::SymlinkOrHardlink)
        );
        assert_eq!(
            std::fs::read(root.join("dir_with_sym/keep.txt")).unwrap(),
            b"do-not-delete"
        );
    }

    #[test]
    fn rejects_hardlink_and_special_fifo() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("rootfs");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let outside_file = outside.join("shared.txt");
        std::fs::write(&outside_file, b"orig").unwrap();
        std::fs::hard_link(&outside_file, root.join("hard.txt")).unwrap();

        let (hl_m, hl_d) = make_manifest(vec![PromoteDiffOp::UpsertFile {
            path: "hard.txt".to_owned(),
            mode: 0o644,
            sha256: sha256_of(b"new"),
            bytes: b"new".to_vec(),
        }]);
        assert_eq!(
            apply_verified_diff_bundle(
                &root,
                &hl_m,
                hl_d,
                MAX_PROMOTE_DIFF_BYTES,
                MAX_PROMOTE_DIFF_ENTRIES,
            ),
            Err(PromoteDiffError::SymlinkOrHardlink)
        );
        assert_eq!(std::fs::read(&outside_file).unwrap(), b"orig");

        let root_fd = open(
            &root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();
        mknodat(
            &root_fd,
            "pipe.fifo",
            FileType::Fifo,
            Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        let (fifo_m, fifo_d) = make_manifest(vec![PromoteDiffOp::DeletePath {
            path: "pipe.fifo".to_owned(),
        }]);
        assert_eq!(
            apply_verified_diff_bundle(
                &root,
                &fifo_m,
                fifo_d,
                MAX_PROMOTE_DIFF_BYTES,
                MAX_PROMOTE_DIFF_ENTRIES,
            ),
            Err(PromoteDiffError::SpecialFile)
        );
        let _ = CWD;
        let _ = AtFlags::empty();
    }

    #[test]
    fn rejects_quota_overflow_digest_and_mode_violations() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("rootfs");
        std::fs::create_dir_all(&root).unwrap();

        let (m, d) = make_manifest(vec![PromoteDiffOp::UpsertFile {
            path: "a.bin".to_owned(),
            mode: 0o644,
            sha256: sha256_of(b"123456"),
            bytes: b"123456".to_vec(),
        }]);
        assert_eq!(
            validate_diff_manifest(&m, d, 5, 10),
            Err(PromoteDiffError::QuotaExceeded)
        );
        assert_eq!(
            validate_diff_manifest(&m, d, 100, 0),
            Err(PromoteDiffError::QuotaExceeded)
        );

        let flags = inspect_promote_diff_path("a.bin");
        assert_eq!(
            admit_live_stat(
                flags,
                LiveInodeFlags::from_optional_stat(None),
                1,
                QuotaState {
                    cumulative_bytes: u64::MAX,
                    max_total_bytes: u64::MAX,
                    entry_count: 0,
                    max_entries: 10,
                },
            ),
            Err(PromoteDiffError::QuotaExceeded)
        );

        let wrong_digest = ContentDigest::from_sha256([0xAA; 32]);
        assert_eq!(
            validate_diff_manifest(&m, wrong_digest, 100, 10),
            Err(PromoteDiffError::DigestMismatch)
        );

        let (bad_entry_m, bad_entry_d) = make_manifest(vec![PromoteDiffOp::UpsertFile {
            path: "a.bin".to_owned(),
            mode: 0o644,
            sha256: [0x11; 32],
            bytes: b"tampered".to_vec(),
        }]);
        assert_eq!(
            validate_diff_manifest(&bad_entry_m, bad_entry_d, 100, 10),
            Err(PromoteDiffError::EntryDigestMismatch)
        );

        let (setuid_m, setuid_d) = make_manifest(vec![PromoteDiffOp::UpsertFile {
            path: "suid".to_owned(),
            mode: 0o4755,
            sha256: sha256_of(b"x"),
            bytes: b"x".to_vec(),
        }]);
        assert_eq!(
            validate_diff_manifest(&setuid_m, setuid_d, 100, 10),
            Err(PromoteDiffError::InvalidMode)
        );
    }

    #[test]
    fn refuses_memory_snapshot_present_dangling_symlink_and_unsafe_root() {
        let (m, d) = make_manifest(vec![]);
        assert_eq!(
            apply_verified_diff_bundle(
                Path::new("/"),
                &m,
                d,
                MAX_PROMOTE_DIFF_BYTES,
                MAX_PROMOTE_DIFF_ENTRIES,
            ),
            Err(PromoteDiffError::UnsafeRoot)
        );

        for name in FORBIDDEN_MEMORY_FILES {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().join("rootfs");
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(tmp.path().join(name), b"mem").unwrap();
            assert_eq!(
                apply_verified_diff_bundle(
                    &root,
                    &m,
                    d,
                    MAX_PROMOTE_DIFF_BYTES,
                    MAX_PROMOTE_DIFF_ENTRIES,
                ),
                Err(PromoteDiffError::MemorySnapshotPresent)
            );
        }

        // Dangling symlink matching FORBIDDEN_MEMORY_FILES must still be detected.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("rootfs");
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("nonexistent"), root.join("memory.bin"))
            .unwrap();
        assert_eq!(
            apply_verified_diff_bundle(
                &root,
                &m,
                d,
                MAX_PROMOTE_DIFF_BYTES,
                MAX_PROMOTE_DIFF_ENTRIES,
            ),
            Err(PromoteDiffError::MemorySnapshotPresent)
        );
    }
}
