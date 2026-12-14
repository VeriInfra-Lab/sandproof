//! Branch-scoped root containment, namespace command construction, and minimal
//! `< 1-2 MiB` zombie-reaping namespace keeper (`--keeper`).
//!
//! All filesystem operations resolve strictly inside a branch's canonicalized
//! `root_path` using `openat(..., OFlags::NOFOLLOW)` step-by-step directory
//! traversal so neither `..` segments nor symlinks can escape the branch root.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::time::Duration;

use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{
    AtFlags, CWD, Dir, Mode, OFlags, Stat, fcntl_getfl, fcntl_setfl, mkdirat, open, openat,
    readlinkat_raw, statat, unlinkat,
};
use rustix::io::Errno;
use rustix::process::{WaitOptions, wait};
use tokio::process::Command;

use crate::file_protocol::{Entry, FileType, ModifiedTime};

const MAX_SYMLINK_DEPTH: usize = 40;
const MAX_PATH_BYTES: usize = 4096;
const MAX_REMOVE_VISITED: usize = 16_384;

/// Failure returned by branch-scoped path containment or command building.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchPathError {
    InvalidRoot,
    InvalidPath,
    Traversal,
    SymlinkLoop,
    NotFound,
    AlreadyExists,
    NotDirectory,
    IsDirectory,
    PermissionDenied,
    ResourceExhausted,
    Io(std::io::ErrorKind),
}

impl std::fmt::Display for BranchPathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for BranchPathError {}

impl BranchPathError {
    fn from_errno(errno: Errno) -> Self {
        match errno {
            Errno::NOENT => Self::NotFound,
            Errno::EXIST => Self::AlreadyExists,
            Errno::NOTDIR => Self::NotDirectory,
            Errno::ISDIR => Self::IsDirectory,
            Errno::ACCESS | Errno::PERM => Self::PermissionDenied,
            Errno::LOOP => Self::SymlinkLoop,
            Errno::NAMETOOLONG => Self::ResourceExhausted,
            _ => Self::Io(std::io::Error::from(errno).kind()),
        }
    }
}

/// Canonicalized branch filesystem root guaranteeing FD-level containment.
#[derive(Clone, Debug)]
pub struct ContainedRoot {
    canonical_root: PathBuf,
}

impl ContainedRoot {
    /// Validate and canonicalize an existing directory as a branch root.
    ///
    /// # Errors
    /// Returns `BranchPathError::InvalidRoot` if the path does not exist or is
    /// not a directory.
    pub fn open(root_path: &Path) -> Result<Self, BranchPathError> {
        if let Some(proc_root) = normalize_proc_pid_root(root_path) {
            // `/proc/<pid>/root` is a Linux magic symlink into `<pid>`'s mount
            // namespace. Calling `fs::canonicalize()` collapses it to `"/"` (the
            // host VM root!). Opening it directly without `OFlags::NOFOLLOW`
            // validates the target namespace root while preserving full
            // `openat(..., OFlags::NOFOLLOW)` containment inside that branch.
            let _root_fd = open(
                &proc_root,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| BranchPathError::InvalidRoot)?;
            return Ok(Self {
                canonical_root: proc_root,
            });
        }
        let canonical =
            std::fs::canonicalize(root_path).map_err(|_| BranchPathError::InvalidRoot)?;
        let meta = std::fs::metadata(&canonical).map_err(|_| BranchPathError::InvalidRoot)?;
        if !meta.is_dir() {
            return Err(BranchPathError::InvalidRoot);
        }
        Ok(Self {
            canonical_root: canonical,
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.canonical_root
    }

    fn open_root_fd(&self) -> Result<OwnedFd, BranchPathError> {
        open(
            &self.canonical_root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(BranchPathError::from_errno)
    }

    /// Open an existing regular file strictly contained inside this branch root.
    ///
    /// # Errors
    /// Rejects traversal attempts, symlink escapes, directories, or missing files.
    pub fn open_file_read(
        &self,
        guest_path: &str,
        default_workdir: Option<&str>,
    ) -> Result<(File, String), BranchPathError> {
        let (parent_fd, leaf, canonical_guest) =
            self.resolve_parent(guest_path, default_workdir, false, true)?;
        let Some(leaf) = leaf else {
            return Err(BranchPathError::IsDirectory);
        };
        let fd = openat(
            &parent_fd,
            leaf.as_str(),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(BranchPathError::from_errno)?;
        let file = File::from(fd);
        let meta = file.metadata().map_err(|e| BranchPathError::Io(e.kind()))?;
        if meta.is_dir() {
            return Err(BranchPathError::IsDirectory);
        }
        Ok((file, canonical_guest))
    }

    /// Create or truncate a file strictly contained inside this branch root,
    /// creating missing intermediate directories inside the root as needed.
    ///
    /// # Errors
    /// Rejects traversal attempts, symlink escapes, or directory targets.
    pub fn create_file_write(
        &self,
        guest_path: &str,
        default_workdir: Option<&str>,
    ) -> Result<(File, String), BranchPathError> {
        let (parent_fd, leaf, canonical_guest) =
            self.resolve_parent(guest_path, default_workdir, true, false)?;
        let Some(leaf) = leaf else {
            return Err(BranchPathError::IsDirectory);
        };
        let fd = openat(
            &parent_fd,
            leaf.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o644),
        )
        .map_err(|errno| {
            if errno == Errno::LOOP {
                BranchPathError::Traversal
            } else {
                BranchPathError::from_errno(errno)
            }
        })?;
        Ok((File::from(fd), canonical_guest))
    }

    /// Stat a file, directory, or symlink inside this branch root.
    ///
    /// # Errors
    /// Returns `BranchPathError` if path is invalid, escapes, or is missing.
    pub fn stat_entry(
        &self,
        guest_path: &str,
        default_workdir: Option<&str>,
    ) -> Result<Entry, BranchPathError> {
        let (parent_fd, leaf, canonical_guest) =
            self.resolve_parent(guest_path, default_workdir, false, false)?;
        let stat = match leaf.as_deref() {
            None => {
                statat(&parent_fd, ".", AtFlags::empty()).map_err(BranchPathError::from_errno)?
            }
            Some(name) => statat(&parent_fd, name, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(BranchPathError::from_errno)?,
        };
        let symlink_target = if (stat.st_mode & 0o170_000) == 0o120_000 {
            leaf.as_deref()
                .and_then(|name| read_symlink_string(&parent_fd, name).ok())
        } else {
            None
        };
        Ok(entry_from_stat(&canonical_guest, &stat, symlink_target))
    }

    /// Create a directory (recursively within the branch root).
    ///
    /// # Errors
    /// Rejects traversal attempts or existing non-directory conflicts.
    pub fn make_dir(
        &self,
        guest_path: &str,
        default_workdir: Option<&str>,
    ) -> Result<Entry, BranchPathError> {
        let (parent_fd, leaf, canonical_guest) =
            self.resolve_parent(guest_path, default_workdir, true, false)?;
        if let Some(name) = leaf.as_deref() {
            match mkdirat(&parent_fd, name, Mode::from_raw_mode(0o755)) {
                Ok(()) => {}
                Err(Errno::EXIST) => {
                    let st = statat(&parent_fd, name, AtFlags::SYMLINK_NOFOLLOW)
                        .map_err(BranchPathError::from_errno)?;
                    if (st.st_mode & 0o170_000) != 0o040_000 {
                        return Err(BranchPathError::AlreadyExists);
                    }
                }
                Err(errno) => return Err(BranchPathError::from_errno(errno)),
            }
            let st = statat(&parent_fd, name, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(BranchPathError::from_errno)?;
            return Ok(entry_from_stat(&canonical_guest, &st, None));
        }
        let st = statat(&parent_fd, ".", AtFlags::empty()).map_err(BranchPathError::from_errno)?;
        Ok(entry_from_stat("/", &st, None))
    }

    /// List directory entries strictly inside this branch root.
    ///
    /// # Errors
    /// Rejects traversal attempts, non-directories, or missing paths.
    pub fn list_dir(
        &self,
        guest_path: &str,
        default_workdir: Option<&str>,
        depth: u32,
        max_entries: usize,
    ) -> Result<Vec<Entry>, BranchPathError> {
        let (parent_fd, leaf, canonical_guest) =
            self.resolve_parent(guest_path, default_workdir, false, true)?;
        let dir_fd = match leaf.as_deref() {
            None => parent_fd,
            Some(name) => openat(
                &parent_fd,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(BranchPathError::from_errno)?,
        };
        let effective_depth = if depth == 0 { 1 } else { depth };
        let mut out = Vec::new();
        list_dir_recursive(
            &dir_fd,
            &canonical_guest,
            effective_depth,
            max_entries,
            &mut out,
        )?;
        Ok(out)
    }

    /// Remove a file or directory (recursively) strictly inside this branch root.
    ///
    /// # Errors
    /// Refuses removing `/`, traversal attempts, or missing paths.
    pub fn remove_path(
        &self,
        guest_path: &str,
        default_workdir: Option<&str>,
    ) -> Result<(), BranchPathError> {
        let (parent_fd, leaf, _) =
            self.resolve_parent(guest_path, default_workdir, false, false)?;
        let Some(name) = leaf else {
            return Err(BranchPathError::InvalidPath);
        };
        let st = statat(&parent_fd, name.as_str(), AtFlags::SYMLINK_NOFOLLOW)
            .map_err(BranchPathError::from_errno)?;
        if (st.st_mode & 0o170_000) == 0o040_000 {
            remove_dir_recursive(&parent_fd, name.as_str(), &mut 0)
        } else {
            unlinkat(&parent_fd, name.as_str(), AtFlags::empty())
                .map_err(BranchPathError::from_errno)
        }
    }

    /// Resolve an execution working directory strictly inside this branch root,
    /// returning `(host_contained_path, canonical_guest_path)`.
    ///
    /// # Errors
    /// Rejects traversal attempts, non-directories, or missing directories.
    pub fn resolve_exec_cwd(
        &self,
        guest_cwd: Option<&str>,
        default_workdir: Option<&str>,
    ) -> Result<(PathBuf, String), BranchPathError> {
        let requested = guest_cwd.or(default_workdir).unwrap_or("/");
        let (parent_fd, leaf, canonical_guest) =
            self.resolve_parent(requested, None, false, true)?;
        let _dir_fd = match leaf.as_deref() {
            None => parent_fd,
            Some(name) => openat(
                &parent_fd,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(BranchPathError::from_errno)?,
        };
        let relative = canonical_guest.trim_start_matches('/');
        let host_path = if relative.is_empty() {
            self.canonical_root.clone()
        } else {
            self.canonical_root.join(relative)
        };
        Ok((host_path, canonical_guest))
    }

    fn resolve_parent(
        &self,
        guest_path: &str,
        default_workdir: Option<&str>,
        create_parents: bool,
        follow_final_symlink: bool,
    ) -> Result<(OwnedFd, Option<String>, String), BranchPathError> {
        let initial = normalize_guest_segments(guest_path, default_workdir)?;
        let mut pending: VecDeque<String> = initial.into();
        let mut stack: Vec<(OwnedFd, String)> = Vec::new();
        let root_fd = self.open_root_fd()?;
        let mut symlinks_followed = 0usize;

        while let Some(part) = pending.pop_front() {
            match part.as_str() {
                "" | "." => continue,
                ".." => {
                    if stack.pop().is_none() {
                        return Err(BranchPathError::Traversal);
                    }
                    continue;
                }
                _ => {}
            }

            let is_last = pending.is_empty();
            let current_fd = stack.last().map_or(&root_fd, |(fd, _)| fd);

            if is_last && !follow_final_symlink {
                let guest = format_guest_path(&stack, Some(&part));
                let parent_fd = stack.pop().map_or(root_fd, |(fd, _)| fd);
                return Ok((parent_fd, Some(part), guest));
            }

            if is_last {
                match statat(current_fd, part.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(st) if (st.st_mode & 0o170_000) == 0o120_000 => {
                        symlinks_followed += 1;
                        if symlinks_followed > MAX_SYMLINK_DEPTH {
                            return Err(BranchPathError::SymlinkLoop);
                        }
                        let target = read_symlink_string(current_fd, &part)?;
                        requeue_symlink_target(&target, &mut stack, &mut pending)?;
                        continue;
                    }
                    _ => {
                        let guest = format_guest_path(&stack, Some(&part));
                        let parent_fd = stack.pop().map_or(root_fd, |(fd, _)| fd);
                        return Ok((parent_fd, Some(part), guest));
                    }
                }
            }

            match openat(
                current_fd,
                part.as_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(dir_fd) => {
                    stack.push((dir_fd, part));
                }
                Err(Errno::LOOP) => {
                    symlinks_followed += 1;
                    if symlinks_followed > MAX_SYMLINK_DEPTH {
                        return Err(BranchPathError::SymlinkLoop);
                    }
                    let target = read_symlink_string(current_fd, &part)?;
                    requeue_symlink_target(&target, &mut stack, &mut pending)?;
                }
                Err(Errno::NOENT) if create_parents => {
                    match mkdirat(current_fd, part.as_str(), Mode::from_raw_mode(0o755)) {
                        Ok(()) | Err(Errno::EXIST) => {}
                        Err(errno) => return Err(BranchPathError::from_errno(errno)),
                    }
                    let dir_fd = openat(
                        current_fd,
                        part.as_str(),
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                        Mode::empty(),
                    )
                    .map_err(BranchPathError::from_errno)?;
                    stack.push((dir_fd, part));
                }
                Err(errno) => return Err(BranchPathError::from_errno(errno)),
            }
        }

        let guest = format_guest_path(&stack, None);
        let dir_fd = stack.pop().map_or(root_fd, |(fd, _)| fd);
        Ok((dir_fd, None, guest))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SegmentKind {
    EmptyOrDot,
    ParentDotDot,
    Normal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PathStepOutcome {
    Continue { next_depth: usize },
    RejectTraversal,
    RejectInvalidPath,
    RejectResourceExhausted,
    RejectSymlinkLoop,
}

/// Pure branch-root containment depth step used by `normalize_guest_segments` and
/// `resolve_parent`: `..` at depth 0 is strictly `RejectTraversal` (never escapes `root_fd`).
pub(crate) fn step_containment_depth(current_depth: usize, seg: SegmentKind) -> PathStepOutcome {
    match seg {
        SegmentKind::EmptyOrDot => PathStepOutcome::Continue {
            next_depth: current_depth,
        },
        SegmentKind::ParentDotDot => {
            if current_depth == 0 {
                PathStepOutcome::RejectTraversal
            } else {
                PathStepOutcome::Continue {
                    next_depth: current_depth - 1,
                }
            }
        }
        SegmentKind::Normal => match current_depth.checked_add(1) {
            Some(next) => PathStepOutcome::Continue { next_depth: next },
            None => PathStepOutcome::RejectResourceExhausted,
        },
    }
}

/// Pure symlink redirection guard used by `resolve_parent` + `requeue_symlink_target`:
/// enforces `MAX_SYMLINK_DEPTH (40)`, rejects empty/NUL targets, and resets absolute symlink
/// targets to `next_depth = 0` (re-anchored inside the branch's `root_fd`, never host `/`).
pub(crate) fn step_symlink_redirect(
    current_depth: usize,
    symlinks_followed: usize,
    target_is_empty_or_nul: bool,
    target_is_absolute: bool,
) -> PathStepOutcome {
    if symlinks_followed >= MAX_SYMLINK_DEPTH {
        return PathStepOutcome::RejectSymlinkLoop;
    }
    if target_is_empty_or_nul {
        return PathStepOutcome::RejectInvalidPath;
    }
    let next_depth = if target_is_absolute { 0 } else { current_depth };
    PathStepOutcome::Continue { next_depth }
}

/// Pure guest-path metadata guard (`1..=MAX_PATH_BYTES`, no NUL byte).
pub(crate) fn accepts_guest_path_meta(len: usize, has_nul: bool) -> PathStepOutcome {
    if len == 0 || has_nul {
        return PathStepOutcome::RejectInvalidPath;
    }
    if len > MAX_PATH_BYTES {
        return PathStepOutcome::RejectResourceExhausted;
    }
    PathStepOutcome::Continue { next_depth: 0 }
}

/// Pure `/proc/<pid>/root` namespace-root guard: requires exact 3-segment `/proc/<pid>/root`
/// with valid ASCII digits parsing to a nonzero `u32` PID.
pub(crate) fn accepts_proc_pid_root_meta(
    exact_three_segments: bool,
    is_proc_and_root: bool,
    pid_digits_ok: bool,
    pid: u32,
) -> bool {
    exact_three_segments && is_proc_and_root && pid_digits_ok && pid != 0
}

fn requeue_symlink_target(
    target: &str,
    stack: &mut Vec<(OwnedFd, String)>,
    pending: &mut VecDeque<String>,
) -> Result<(), BranchPathError> {
    if matches!(
        step_symlink_redirect(
            stack.len(),
            0,
            target.is_empty() || target.contains('\0'),
            target.starts_with('/'),
        ),
        PathStepOutcome::RejectInvalidPath
    ) {
        return Err(BranchPathError::InvalidPath);
    }
    if target.starts_with('/') {
        stack.clear();
    }
    let parts: Vec<String> = target
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .map(ToOwned::to_owned)
        .collect();
    for seg in parts.into_iter().rev() {
        pending.push_front(seg);
    }
    Ok(())
}

fn read_symlink_string(dir_fd: impl AsFd, name: &str) -> Result<String, BranchPathError> {
    let mut buf = vec![0u8; MAX_PATH_BYTES];
    let len = readlinkat_raw(dir_fd, name, &mut buf).map_err(BranchPathError::from_errno)?;
    if len >= MAX_PATH_BYTES {
        return Err(BranchPathError::ResourceExhausted);
    }
    buf.truncate(len);
    String::from_utf8(buf).map_err(|_| BranchPathError::InvalidPath)
}

fn format_guest_path(stack: &[(OwnedFd, String)], leaf: Option<&str>) -> String {
    let mut parts: Vec<&str> = stack.iter().map(|(_, s)| s.as_str()).collect();
    if let Some(leaf) = leaf {
        parts.push(leaf);
    }
    if parts.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", parts.join("/"))
    }
}

/// Normalize a guest path into clean path segments, rejecting any attempt to
/// traverse above the guest root `/` (e.g., `../escape` or `/../../etc/passwd`).
///
/// # Errors
/// Rejects empty paths, NUL bytes, overly long paths, or root-escaping `..`.
pub fn normalize_guest_segments(
    guest_path: &str,
    default_workdir: Option<&str>,
) -> Result<Vec<String>, BranchPathError> {
    match accepts_guest_path_meta(guest_path.len(), guest_path.contains('\0')) {
        PathStepOutcome::RejectInvalidPath => return Err(BranchPathError::InvalidPath),
        PathStepOutcome::RejectResourceExhausted => return Err(BranchPathError::ResourceExhausted),
        _ => {}
    }
    let mut segments: Vec<String> = Vec::new();
    let tail = if guest_path.starts_with('/') {
        guest_path
    } else if guest_path == "~" || guest_path.starts_with("~/") {
        let base = default_workdir.unwrap_or("/root");
        for seg in base.split('/').filter(|s| !s.is_empty() && *s != ".") {
            if seg == ".." {
                if segments.pop().is_none() {
                    return Err(BranchPathError::Traversal);
                }
            } else {
                segments.push(seg.to_owned());
            }
        }
        guest_path.strip_prefix('~').unwrap_or("")
    } else {
        if let Some(base) = default_workdir {
            for seg in base.split('/').filter(|s| !s.is_empty() && *s != ".") {
                if seg == ".." {
                    if segments.pop().is_none() {
                        return Err(BranchPathError::Traversal);
                    }
                } else {
                    segments.push(seg.to_owned());
                }
            }
        }
        guest_path
    };

    for seg in tail.split('/') {
        match seg {
            "" | "." => {
                let _ = step_containment_depth(segments.len(), SegmentKind::EmptyOrDot);
            }
            ".." => {
                if matches!(
                    step_containment_depth(segments.len(), SegmentKind::ParentDotDot),
                    PathStepOutcome::RejectTraversal
                ) {
                    return Err(BranchPathError::Traversal);
                }
                let _ = segments.pop();
            }
            _ => {
                if !matches!(
                    step_containment_depth(segments.len(), SegmentKind::Normal),
                    PathStepOutcome::Continue { .. }
                ) {
                    return Err(BranchPathError::ResourceExhausted);
                }
                segments.push(seg.to_owned());
            }
        }
    }
    Ok(segments)
}

/// Format normalized guest path starting with `/`.
///
/// # Errors
/// Propagates `normalize_guest_segments` errors.
pub fn normalize_guest_path(
    guest_path: &str,
    default_workdir: Option<&str>,
) -> Result<String, BranchPathError> {
    let segs = normalize_guest_segments(guest_path, default_workdir)?;
    if segs.is_empty() {
        Ok("/".to_owned())
    } else {
        Ok(format!("/{}", segs.join("/")))
    }
}

fn entry_from_stat(guest_path: &str, st: &Stat, symlink_target: Option<String>) -> Entry {
    let mode_type = st.st_mode & 0o170_000;
    let kind = match mode_type {
        0o040_000 => FileType::Directory,
        0o120_000 => FileType::Symlink,
        0o100_000 => FileType::File,
        _ => FileType::Unspecified,
    };
    let name = Path::new(guest_path)
        .file_name()
        .map_or_else(|| "/".to_owned(), |n| n.to_string_lossy().into_owned());
    let mode = st.st_mode & 0o7777;
    let modified_time = u32::try_from(st.st_mtime_nsec)
        .ok()
        .and_then(|ns| ModifiedTime::new(st.st_mtime, ns).ok());
    Entry {
        name,
        kind,
        path: guest_path.to_owned(),
        size: st.st_size,
        mode,
        permissions: format!("{mode:04o}"),
        owner: st.st_uid.to_string(),
        group: st.st_gid.to_string(),
        modified_time,
        symlink_target,
        metadata: BTreeMap::new(),
    }
}

fn list_dir_recursive(
    dir_fd: &OwnedFd,
    dir_guest_path: &str,
    remaining_depth: u32,
    max_entries: usize,
    out: &mut Vec<Entry>,
) -> Result<(), BranchPathError> {
    let dup_fd = openat(
        dir_fd,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(BranchPathError::from_errno)?;
    let dir = Dir::new(dup_fd).map_err(BranchPathError::from_errno)?;
    for item in dir {
        if out.len() >= max_entries {
            return Err(BranchPathError::ResourceExhausted);
        }
        let item = item.map_err(BranchPathError::from_errno)?;
        let name_bytes = item.file_name().to_bytes();
        if name_bytes == b"." || name_bytes == b".." {
            continue;
        }
        let Ok(name) = std::str::from_utf8(name_bytes) else {
            continue;
        };
        let st =
            statat(dir_fd, name, AtFlags::SYMLINK_NOFOLLOW).map_err(BranchPathError::from_errno)?;
        let child_guest = if dir_guest_path == "/" {
            format!("/{name}")
        } else {
            format!("{dir_guest_path}/{name}")
        };
        let mode_type = st.st_mode & 0o170_000;
        let is_dir = mode_type == 0o040_000;
        let symlink_target = if mode_type == 0o120_000 {
            read_symlink_string(dir_fd, name).ok()
        } else {
            None
        };
        out.push(entry_from_stat(&child_guest, &st, symlink_target));
        if is_dir && remaining_depth > 1 {
            let sub_fd = openat(
                dir_fd,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(BranchPathError::from_errno)?;
            list_dir_recursive(&sub_fd, &child_guest, remaining_depth - 1, max_entries, out)?;
        }
    }
    Ok(())
}

fn remove_dir_recursive(
    parent_fd: &OwnedFd,
    name: &str,
    visited: &mut usize,
) -> Result<(), BranchPathError> {
    *visited += 1;
    if *visited > MAX_REMOVE_VISITED {
        return Err(BranchPathError::ResourceExhausted);
    }
    let dir_fd = openat(
        parent_fd,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(BranchPathError::from_errno)?;
    let dup_fd = openat(
        &dir_fd,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(BranchPathError::from_errno)?;
    let dir = Dir::new(dup_fd).map_err(BranchPathError::from_errno)?;
    for item in dir {
        let item = item.map_err(BranchPathError::from_errno)?;
        let bytes = item.file_name().to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        let child = OsStr::from_bytes(bytes);
        let st = statat(&dir_fd, child, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(BranchPathError::from_errno)?;
        if (st.st_mode & 0o170_000) == 0o040_000 {
            let child_str = child.to_str().ok_or(BranchPathError::InvalidPath)?;
            remove_dir_recursive(&dir_fd, child_str, visited)?;
        } else {
            unlinkat(&dir_fd, child, AtFlags::empty()).map_err(BranchPathError::from_errno)?;
        }
    }
    unlinkat(parent_fd, name, AtFlags::REMOVEDIR).map_err(BranchPathError::from_errno)
}

/// Execution target specification for running a command inside a branch.
#[derive(Clone, Debug)]
pub struct BranchExecSpec {
    pub cmd: String,
    pub args: Vec<String>,
    pub envs: BTreeMap<String, String>,
    pub cwd: Option<String>,
    pub default_workdir: Option<String>,
    pub root_path: PathBuf,
    pub keeper_pid: Option<u32>,
    pub cgroup_path: Option<PathBuf>,
}

fn normalize_proc_pid_root(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut comps = path.components();
    match (
        comps.next(),
        comps.next(),
        comps.next(),
        comps.next(),
        comps.next(),
    ) {
        (
            Some(Component::RootDir),
            Some(Component::Normal(proc_seg)),
            Some(Component::Normal(pid_seg)),
            Some(Component::Normal(root_seg)),
            None,
        ) if proc_seg == "proc" && root_seg == "root" => {
            let pid_str = pid_seg.to_str()?;
            let digits_ok = !pid_str.is_empty() && pid_str.bytes().all(|b| b.is_ascii_digit());
            let parsed = pid_str.parse::<u32>().unwrap_or(0);
            if !accepts_proc_pid_root_meta(true, true, digits_ok, parsed) {
                return None;
            }
            Some(PathBuf::from(format!("/proc/{pid_str}/root")))
        }
        _ => None,
    }
}

/// Build a `tokio::process::Command` scoped to the branch's namespace (via
/// `/usr/bin/nsenter` when `keeper_pid` is set) or strictly contained inside
/// `root_path` (for unprivileged/non-namespace tests).
///
/// # Errors
/// Rejects empty commands, NUL bytes, invalid `keeper_pid`, or traversal `cwd`.
pub fn build_branch_command(spec: &BranchExecSpec) -> Result<Command, BranchPathError> {
    build_branch_command_with_user(spec, None)
}

/// Build a `tokio::process::Command` scoped to the branch's namespace with an
/// optional `(uid, gid)` credential override passed to `nsenter`.
///
/// # Errors
/// Rejects empty commands, NUL bytes, invalid `keeper_pid`, or traversal `cwd`.
pub fn build_branch_command_with_user(
    spec: &BranchExecSpec,
    uid_gid: Option<(u32, u32)>,
) -> Result<Command, BranchPathError> {
    if spec.cmd.is_empty() || spec.cmd.contains('\0') {
        return Err(BranchPathError::InvalidPath);
    }
    for arg in &spec.args {
        if arg.contains('\0') {
            return Err(BranchPathError::InvalidPath);
        }
    }
    for (k, v) in &spec.envs {
        if k.is_empty() || k.contains(['=', '\0']) || v.contains('\0') {
            return Err(BranchPathError::InvalidPath);
        }
    }

    let mut command = if let Some(pid) = spec.keeper_pid {
        if pid == 0 {
            return Err(BranchPathError::InvalidRoot);
        }
        let mut cmd = Command::new("/usr/bin/nsenter");
        cmd.arg("--target")
            .arg(pid.to_string())
            .arg("--mount")
            .arg("--pid")
            .arg("--ipc")
            .arg("--uts")
            .arg("--cgroup");
        if let Some((uid, gid)) = uid_gid {
            cmd.arg(format!("--setuid={uid}"));
            cmd.arg(format!("--setgid={gid}"));
        }
        if let Some(cwd) = spec.cwd.as_deref().or(spec.default_workdir.as_deref()) {
            let guest_cwd = normalize_guest_path(cwd, spec.default_workdir.as_deref())?;
            cmd.arg(format!("--wd={guest_cwd}"));
        }
        cmd.arg("--").arg(&spec.cmd).args(&spec.args);
        cmd
    } else {
        let root = ContainedRoot::open(&spec.root_path)?;
        let (host_cwd, _) =
            root.resolve_exec_cwd(spec.cwd.as_deref(), spec.default_workdir.as_deref())?;
        let mut cmd = Command::new(&spec.cmd);
        cmd.args(&spec.args).current_dir(&host_cwd);
        cmd.env("SANDBOX_ROOT", root.path());
        cmd
    };

    command.envs(&spec.envs);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    Ok(command)
}

/// Minimal `< 1-2 MiB` RSS single-threaded namespace holder & zombie reaper.
///
/// Invoke this BEFORE initializing Tokio or allocating service state when
/// `sandproof-branchd --keeper` is launched.
#[must_use]
pub fn keeper_main(exit_on_stdin_eof: bool) -> ExitCode {
    let stdin_fd = std::io::stdin();
    if exit_on_stdin_eof && let Ok(flags) = fcntl_getfl(&stdin_fd) {
        let _ = fcntl_setfl(&stdin_fd, flags | OFlags::NONBLOCK);
    }
    let mut eof_buf = [0u8; 16];
    loop {
        reap_zombies();
        if exit_on_stdin_eof {
            loop {
                match rustix::io::read(&stdin_fd, &mut eof_buf) {
                    Ok(0) => {
                        reap_zombies();
                        return ExitCode::SUCCESS;
                    }
                    Ok(_) => {}
                    Err(Errno::AGAIN | Errno::INTR) => break,
                    Err(_) => {
                        reap_zombies();
                        return ExitCode::SUCCESS;
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn reap_zombies() {
    while let Ok(Some(_)) = wait(WaitOptions::NOHANG) {}
}

/// Send `SIGTERM` or `SIGKILL` to a running branch-owned child process.
///
/// # Errors
/// Rejects unsupported signals, PID 0, or OS signal delivery errors.
pub fn signal_branch_process(
    pid: u32,
    signal: crate::protocol::Signal,
) -> Result<(), BranchPathError> {
    let raw_pid = i32::try_from(pid).map_err(|_| BranchPathError::InvalidPath)?;
    let Some(pid) = rustix::process::Pid::from_raw(raw_pid) else {
        return Err(BranchPathError::InvalidPath);
    };
    let sig = match signal {
        crate::protocol::Signal::Terminate => rustix::process::Signal::TERM,
        crate::protocol::Signal::Kill => rustix::process::Signal::KILL,
        crate::protocol::Signal::Unspecified | crate::protocol::Signal::Unknown(_) => {
            return Err(BranchPathError::InvalidPath);
        }
    };
    rustix::process::kill_process(pid, sig).map_err(BranchPathError::from_errno)
}

/// Check if `CWD` exists (exposed to confirm rustix linkage cleanly).
#[must_use]
pub fn root_cwd_available() -> bool {
    statat(CWD, ".", AtFlags::empty()).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::fs::symlink;

    #[test]
    fn contained_root_blocks_traversal_and_symlink_escape() {
        let parent = tempfile::tempdir().unwrap();
        let branch_a = parent.path().join("branch_a");
        let branch_b = parent.path().join("branch_b");
        std::fs::create_dir_all(branch_a.join("app")).unwrap();
        std::fs::create_dir_all(&branch_b).unwrap();
        std::fs::write(branch_a.join("app/hello.txt"), b"from-a").unwrap();
        std::fs::write(branch_b.join("secret.txt"), b"from-b").unwrap();

        // Symlink inside branch_a pointing outside via relative `..`
        symlink("../../branch_b/secret.txt", branch_a.join("escape_rel")).unwrap();
        // Symlink inside branch_a pointing to absolute `/etc/passwd` (in guest,
        // should stay inside branch_a, not host `/etc/passwd`!)
        symlink("/etc/passwd", branch_a.join("escape_abs")).unwrap();
        // Valid symlink inside branch_a
        symlink("/app/hello.txt", branch_a.join("good_link")).unwrap();

        let root_a = ContainedRoot::open(&branch_a).unwrap();

        // Valid read
        let (mut f, guest) = root_a.open_file_read("/app/hello.txt", None).unwrap();
        assert_eq!(guest, "/app/hello.txt");
        let mut buf = String::new();
        f.read_to_string(&mut buf).unwrap();
        assert_eq!(buf, "from-a");

        // Valid internal symlink
        let (mut f, guest) = root_a.open_file_read("/good_link", None).unwrap();
        assert_eq!(guest, "/app/hello.txt");
        buf.clear();
        f.read_to_string(&mut buf).unwrap();
        assert_eq!(buf, "from-a");

        // Direct traversal rejected
        assert_eq!(
            root_a
                .open_file_read("../branch_b/secret.txt", None)
                .unwrap_err(),
            BranchPathError::Traversal
        );
        assert_eq!(
            root_a
                .open_file_read("/../../etc/passwd", None)
                .unwrap_err(),
            BranchPathError::Traversal
        );

        // Relative symlink escape rejected
        assert_eq!(
            root_a.open_file_read("/escape_rel", None).unwrap_err(),
            BranchPathError::Traversal
        );

        // Absolute symlink stays confined to branch_a (NotFound, NOT host /etc/passwd!)
        assert_eq!(
            root_a.open_file_read("/escape_abs", None).unwrap_err(),
            BranchPathError::NotFound
        );

        // Contained write creates parent dirs strictly inside branch_a
        let (mut wf, wguest) = root_a
            .create_file_write("/nested/dir/out.txt", None)
            .unwrap();
        assert_eq!(wguest, "/nested/dir/out.txt");
        wf.write_all(b"written").unwrap();
        drop(wf);
        assert_eq!(
            std::fs::read(branch_a.join("nested/dir/out.txt")).unwrap(),
            b"written"
        );
    }

    #[test]
    fn build_branch_command_constructs_nsenter_or_contained_cwd() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("workspace")).unwrap();

        let ns_spec = BranchExecSpec {
            cmd: "/bin/echo".into(),
            args: vec!["hi".into()],
            envs: BTreeMap::from([("FOO".into(), "bar".into())]),
            cwd: Some("/workspace".into()),
            default_workdir: None,
            root_path: dir.path().to_path_buf(),
            keeper_pid: Some(4242),
            cgroup_path: None,
        };
        let ns_cmd = build_branch_command(&ns_spec).unwrap();
        let std_cmd = ns_cmd.as_std();
        assert_eq!(std_cmd.get_program(), "/usr/bin/nsenter");
        let args: Vec<&str> = std_cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            vec![
                "--target",
                "4242",
                "--mount",
                "--pid",
                "--ipc",
                "--uts",
                "--cgroup",
                "--wd=/workspace",
                "--",
                "/bin/echo",
                "hi"
            ]
        );

        let local_spec = BranchExecSpec {
            keeper_pid: None,
            ..ns_spec.clone()
        };
        let local_cmd = build_branch_command(&local_spec).unwrap();
        assert_eq!(local_cmd.as_std().get_program(), "/bin/echo");
        assert_eq!(
            local_cmd.as_std().get_current_dir().unwrap(),
            std::fs::canonicalize(dir.path().join("workspace")).unwrap()
        );

        // Traversal cwd must fail
        let bad_spec = BranchExecSpec {
            cwd: Some("../../etc".into()),
            keeper_pid: None,
            ..ns_spec
        };
        assert_eq!(
            build_branch_command(&bad_spec).unwrap_err(),
            BranchPathError::Traversal
        );
    }

    #[test]
    fn contained_root_preserves_proc_pid_root_without_canonicalize() {
        let pid = std::process::id();
        let proc_root_str = format!("/proc/{pid}/root");
        let proc_root_with_slash = format!("/proc/{pid}/root/");

        let root = ContainedRoot::open(Path::new(&proc_root_str)).unwrap();
        assert_eq!(root.path(), Path::new(&proc_root_str));

        let root_slash = ContainedRoot::open(Path::new(&proc_root_with_slash)).unwrap();
        assert_eq!(root_slash.path(), Path::new(&proc_root_str));

        // Traversal is still blocked inside `/proc/<pid>/root`.
        assert_eq!(
            root.open_file_read("/../../etc/passwd", None).unwrap_err(),
            BranchPathError::Traversal
        );

        // Read/write through `/proc/<pid>/root` into `/tmp` (world-traversable even under PrivateTmp/0711 RUNNER_TEMP).
        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        let file_guest_path = tmp.path().join("via-proc-root.txt");
        let (mut wf, canonical) = root
            .create_file_write(file_guest_path.to_str().unwrap(), None)
            .unwrap();
        assert_eq!(canonical, file_guest_path.to_str().unwrap());
        wf.write_all(b"proc-root-ok").unwrap();
        drop(wf);

        let (mut rf, _) = root
            .open_file_read(file_guest_path.to_str().unwrap(), None)
            .unwrap();
        let mut content = String::new();
        rf.read_to_string(&mut content).unwrap();
        assert_eq!(content, "proc-root-ok");

        // Non-existent PID or PID 0 fails with InvalidRoot.
        assert_eq!(
            ContainedRoot::open(Path::new("/proc/999999999/root")).unwrap_err(),
            BranchPathError::InvalidRoot
        );
        assert_eq!(
            ContainedRoot::open(Path::new("/proc/0/root")).unwrap_err(),
            BranchPathError::InvalidRoot
        );
        // Non-digit `/proc/self/root` is not treated as `/proc/<digits>/root` and canonicalizes to `/`.
        let self_root = ContainedRoot::open(Path::new("/proc/self/root")).unwrap();
        assert_eq!(self_root.path(), Path::new("/"));
    }
}
