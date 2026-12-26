//! Branch-scoped root containment, namespace command construction, and minimal
//! `< 1-2 MiB` zombie-reaping namespace keeper (`--keeper`).
//!
//! All filesystem operations resolve strictly inside a branch's canonicalized
//! `root_path` using `openat(..., OFlags::NOFOLLOW)` step-by-step directory
//! traversal so neither `..` segments nor symlinks can escape the branch root.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsStr;
use std::fs::File;
use std::io::Write as _;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use rustix::fd::{AsFd, OwnedFd};
#[cfg(target_os = "linux")]
use rustix::fs::syncfs;
use rustix::fs::{
    AtFlags, CWD, Dir, Mode, OFlags, Stat, fchmod, fcntl_getfl, fcntl_setfl, fstat, fsync,
    ftruncate, mkdirat, open, openat, readlinkat_raw, renameat, statat, unlinkat,
};
use rustix::io::Errno;
use rustix::process::{
    Pid, PidfdFlags, WaitOptions, kill_process, kill_process_group, pidfd_open, pidfd_send_signal,
    wait,
};
use tokio::process::Command;

use crate::file_protocol::{Entry, FileType, ModifiedTime};

const MAX_SYMLINK_DEPTH: usize = 40;
const MAX_PATH_BYTES: usize = 4096;
const MAX_REMOVE_VISITED: usize = 16_384;
const MAX_TRAVERSAL_DEPTH: usize = 64;
const MAX_LIST_DEPTH: u32 = 64;
const MAX_LINUX_PID: u32 = 2_147_483_647;
const PROMOTE_TEMP_RETRIES: u32 = 16;

static PROMOTE_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Live inode attributes observed with `AtFlags::SYMLINK_NOFOLLOW`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct RawLeafStat {
    pub exists: bool,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub is_hardlink: bool,
    pub is_special_device: bool,
    pub mode: u32,
    pub size: u64,
}

fn raw_leaf_stat_from_stat(st: &Stat) -> RawLeafStat {
    let mode_type = st.st_mode & 0o170_000;
    let is_dir = mode_type == 0o040_000;
    let is_symlink = mode_type == 0o120_000;
    let is_regular = mode_type == 0o100_000;
    let is_hardlink = is_regular && st.st_nlink > 1;
    let is_special_device = !is_dir && !is_symlink && !is_regular;
    RawLeafStat {
        exists: true,
        is_dir,
        is_symlink,
        is_hardlink,
        is_special_device,
        mode: st.st_mode & 0o7777,
        size: u64::try_from(st.st_size).unwrap_or(0),
    }
}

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

/// Canonicalized branch filesystem root guaranteeing FD-level containment
/// via a pinned `root_fd` opened once at registration time.
#[derive(Clone, Debug)]
pub struct ContainedRoot {
    canonical_root: PathBuf,
    root_fd: Arc<OwnedFd>,
}

fn is_forbidden_proc_root_alias_for_pid(path: &Path, current_pid: u32) -> bool {
    use std::path::Component;
    let mut comps = path.components();
    let (
        Some(Component::RootDir),
        Some(Component::Normal(proc_seg)),
        Some(Component::Normal(pid_seg)),
    ) = (comps.next(), comps.next(), comps.next())
    else {
        return false;
    };
    if proc_seg != "proc" {
        return false;
    }
    if pid_seg == "self" || pid_seg == "thread-self" {
        return true;
    }
    let Some(pid_str) = pid_seg.to_str() else {
        return false;
    };
    let digits_ok = !pid_str.is_empty() && pid_str.bytes().all(|b| b.is_ascii_digit());
    if !digits_ok {
        return false;
    }
    let Ok(pid) = pid_str.parse::<u32>() else {
        return false;
    };
    pid == 1 || pid == current_pid
}

fn is_forbidden_proc_root_alias(path: &Path) -> bool {
    is_forbidden_proc_root_alias_for_pid(path, std::process::id())
}

/// Parse an exact `/proc/<pid>/root` (allowing trailing slash / `.` segments)
/// and return the numeric PID if it matches a valid Linux PID (`1..=2_147_483_647`).
#[must_use]
pub fn proc_root_pid(path: &Path) -> Option<u32> {
    use std::path::Component;
    let mut comps = path.components();
    let c0 = comps.next();
    let c1 = comps.next();
    let c2 = comps.next();
    let c3 = comps.next();
    let c4 = comps.next();
    let exact_three_segments = matches!(c0, Some(Component::RootDir))
        && c1.is_some()
        && c2.is_some()
        && c3.is_some()
        && c4.is_none();
    let is_proc_and_root = matches!(
        (c1, c3),
        (Some(Component::Normal(proc_seg)), Some(Component::Normal(root_seg)))
            if proc_seg == "proc" && root_seg == "root"
    );
    let pid_str = match c2 {
        Some(Component::Normal(pid_seg)) => pid_seg.to_str().unwrap_or(""),
        _ => "",
    };
    let digits_ok = !pid_str.is_empty() && pid_str.bytes().all(|b| b.is_ascii_digit());
    let parsed = pid_str.parse::<u32>().unwrap_or(0);
    if !accepts_proc_pid_root_meta(exact_three_segments, is_proc_and_root, digits_ok, parsed) {
        return None;
    }
    Some(parsed)
}

impl ContainedRoot {
    /// Validate and open an existing directory as a pinned branch root.
    ///
    /// # Errors
    /// Returns `BranchPathError::InvalidRoot` if the path does not exist,
    /// is not a directory, is `"/"`, or uses `/proc/self/...` aliases.
    pub fn open(root_path: &Path) -> Result<Self, BranchPathError> {
        if root_path.as_os_str().is_empty()
            || root_path == Path::new("/")
            || is_forbidden_proc_root_alias(root_path)
        {
            return Err(BranchPathError::InvalidRoot);
        }
        if let Some(proc_root) = normalize_proc_pid_root(root_path) {
            // `/proc/<pid>/root` is a Linux magic symlink into `<pid>`'s mount
            // namespace. Calling `fs::canonicalize()` collapses it to `"/"` (the
            // host VM root!). Opening it directly without `OFlags::NOFOLLOW`
            // validates and pins the target namespace root FD once, preserving
            // full `openat(..., OFlags::NOFOLLOW)` containment inside that branch.
            let root_fd = open(
                &proc_root,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| BranchPathError::InvalidRoot)?;
            let st = fstat(&root_fd).map_err(|_| BranchPathError::InvalidRoot)?;
            if (st.st_mode & 0o170_000) != 0o040_000 {
                return Err(BranchPathError::InvalidRoot);
            }
            return Ok(Self {
                canonical_root: proc_root,
                root_fd: Arc::new(root_fd),
            });
        }
        if root_path.starts_with("/proc") {
            return Err(BranchPathError::InvalidRoot);
        }
        let canonical =
            std::fs::canonicalize(root_path).map_err(|_| BranchPathError::InvalidRoot)?;
        if canonical == Path::new("/") {
            return Err(BranchPathError::InvalidRoot);
        }
        let root_fd = open(
            &canonical,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| BranchPathError::InvalidRoot)?;
        let st = fstat(&root_fd).map_err(|_| BranchPathError::InvalidRoot)?;
        if (st.st_mode & 0o170_000) != 0o040_000 {
            return Err(BranchPathError::InvalidRoot);
        }
        Ok(Self {
            canonical_root: canonical,
            root_fd: Arc::new(root_fd),
        })
    }

    /// Open `"/"` ONLY for Mode 1 guest daemon (`GuestHttp` `POST /promote/apply-diff`).
    ///
    /// NEVER use this in Mode 2 (`sandproof-branchd`), where every operation
    /// must remain strictly confined to a branch's root directory via `ContainedRoot::open`.
    ///
    /// # Errors
    /// Returns `BranchPathError::InvalidRoot` if `"/"` cannot be opened as a directory.
    pub fn open_vm_root_for_promote() -> Result<Self, BranchPathError> {
        let root_fd = open(
            "/",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| BranchPathError::InvalidRoot)?;
        let st = fstat(&root_fd).map_err(|_| BranchPathError::InvalidRoot)?;
        if (st.st_mode & 0o170_000) != 0o040_000 {
            return Err(BranchPathError::InvalidRoot);
        }
        Ok(Self {
            canonical_root: PathBuf::from("/"),
            root_fd: Arc::new(root_fd),
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.canonical_root
    }

    fn clone_root_fd(&self) -> Result<OwnedFd, BranchPathError> {
        self.root_fd
            .try_clone()
            .map_err(|e| BranchPathError::Io(e.kind()))
    }

    /// Open an existing regular file strictly contained inside this branch root.
    ///
    /// # Errors
    /// Rejects traversal attempts, symlink escapes, directories, FIFOs/devices/sockets,
    /// or missing files.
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
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(BranchPathError::from_errno)?;
        let file = File::from(fd);
        let meta = file.metadata().map_err(|e| BranchPathError::Io(e.kind()))?;
        if meta.is_dir() {
            return Err(BranchPathError::IsDirectory);
        }
        if !meta.file_type().is_file() {
            return Err(BranchPathError::InvalidPath);
        }
        Ok((file, canonical_guest))
    }

    /// Create or truncate a regular file strictly contained inside this branch root,
    /// creating missing intermediate directories inside the root as needed.
    ///
    /// # Errors
    /// Rejects traversal attempts, symlink escapes, directories, or non-regular files
    /// (FIFOs, devices, sockets) before truncating.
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
        match statat(&parent_fd, leaf.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => {
                let mode_type = st.st_mode & 0o170_000;
                if mode_type == 0o040_000 {
                    return Err(BranchPathError::IsDirectory);
                }
                if mode_type == 0o120_000 {
                    return Err(BranchPathError::Traversal);
                }
                if mode_type != 0o100_000 {
                    return Err(BranchPathError::InvalidPath);
                }
            }
            Err(Errno::NOENT) => {}
            Err(errno) => return Err(BranchPathError::from_errno(errno)),
        }
        let fd = openat(
            &parent_fd,
            leaf.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o644),
        )
        .map_err(|errno| {
            if errno == Errno::LOOP {
                BranchPathError::Traversal
            } else {
                BranchPathError::from_errno(errno)
            }
        })?;
        let file = File::from(fd);
        let meta = file.metadata().map_err(|e| BranchPathError::Io(e.kind()))?;
        if meta.is_dir() {
            return Err(BranchPathError::IsDirectory);
        }
        if !meta.file_type().is_file() {
            return Err(BranchPathError::InvalidPath);
        }
        ftruncate(&file, 0).map_err(BranchPathError::from_errno)?;
        Ok((file, canonical_guest))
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
        let effective_depth = if depth == 0 {
            1
        } else {
            depth.min(MAX_LIST_DEPTH)
        };
        let mut out = Vec::new();
        list_dir_iterative(
            dir_fd,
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
            remove_dir_iterative(&parent_fd, name.as_str())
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

    /// Stat a strict relative path without following symlinks on any component.
    ///
    /// # Errors
    /// Rejects malformed/escaping paths, symlink ancestors, or non-directory ancestors.
    /// Missing paths return `Ok(RawLeafStat { exists: false, ..Default::default() })`.
    pub fn stat_relative_nofollow(&self, rel_path: &str) -> Result<RawLeafStat, BranchPathError> {
        let (parents, leaf) = split_strict_relative_path(rel_path)?;
        let Some(parent_fd) = self.traverse_relative_parents(&parents, false)? else {
            return Ok(RawLeafStat::default());
        };
        match statat(&parent_fd, leaf, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => Ok(raw_leaf_stat_from_stat(&st)),
            Err(Errno::NOENT) => Ok(RawLeafStat::default()),
            Err(errno) => Err(BranchPathError::from_errno(errno)),
        }
    }

    /// Open a strict relative regular file for reading without following symlinks,
    /// rejecting directories, symlinks, hardlinks (`st_nlink > 1`), and special files.
    ///
    /// # Errors
    /// Returns `BranchPathError` on invalid paths, traversal, symlinks/hardlinks,
    /// special files, directories, or missing targets.
    pub fn open_relative_file_nofollow_read(
        &self,
        rel_path: &str,
    ) -> Result<(File, RawLeafStat), BranchPathError> {
        let (parents, leaf) = split_strict_relative_path(rel_path)?;
        let parent_fd = self
            .traverse_relative_parents(&parents, false)?
            .ok_or(BranchPathError::NotFound)?;
        let fd = openat(
            &parent_fd,
            leaf,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(BranchPathError::from_errno)?;
        let st = fstat(&fd).map_err(BranchPathError::from_errno)?;
        let leaf_stat = raw_leaf_stat_from_stat(&st);
        if leaf_stat.is_dir {
            return Err(BranchPathError::IsDirectory);
        }
        if leaf_stat.is_symlink || leaf_stat.is_hardlink {
            return Err(BranchPathError::SymlinkLoop);
        }
        if leaf_stat.is_special_device {
            return Err(BranchPathError::InvalidPath);
        }
        Ok((File::from(fd), leaf_stat))
    }

    /// Walk a strict relative directory subtree iteratively with `OFlags::NOFOLLOW`,
    /// failing closed on non-UTF-8 entry names, depth overflow, or entry count overflow.
    ///
    /// # Errors
    /// Returns `BranchPathError` if the target is missing, not a directory, a symlink,
    /// contains non-UTF-8 names, or exceeds `max_depth` / `max_entries`.
    pub fn scan_relative_subtree_nofollow(
        &self,
        rel_path: &str,
        max_depth: usize,
        max_entries: usize,
    ) -> Result<Vec<(String, RawLeafStat)>, BranchPathError> {
        let (parents, leaf) = split_strict_relative_path(rel_path)?;
        let parent_fd = self
            .traverse_relative_parents(&parents, false)?
            .ok_or(BranchPathError::NotFound)?;
        let dir_fd = openat(
            &parent_fd,
            leaf,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(BranchPathError::from_errno)?;
        scan_dir_fd_subtree_nofollow(dir_fd, rel_path, max_depth, max_entries)
    }

    /// Walk the entire contained root subtree iteratively with `OFlags::NOFOLLOW`.
    ///
    /// # Errors
    /// Fails closed on non-UTF-8 names, depth overflow, or entry count overflow.
    pub fn scan_root_subtree_nofollow(
        &self,
        max_depth: usize,
        max_entries: usize,
    ) -> Result<Vec<(String, RawLeafStat)>, BranchPathError> {
        let root_fd = self.clone_root_fd()?;
        scan_dir_fd_subtree_nofollow(root_fd, "", max_depth, max_entries)
    }

    /// Create a directory at a strict relative path with `NOFOLLOW` traversal,
    /// apply `mode & 0o777` via `fchmod`, and `fsync` directory and parent.
    ///
    /// # Errors
    /// Rejects symlink ancestors/targets, non-directory collisions, or mode > `0o777`.
    pub fn apply_promote_create_dir(
        &self,
        rel_path: &str,
        mode: u32,
    ) -> Result<(), BranchPathError> {
        if mode > 0o777 {
            return Err(BranchPathError::InvalidPath);
        }
        let (parents, leaf) = split_strict_relative_path(rel_path)?;
        let parent_fd = self
            .traverse_relative_parents(&parents, true)?
            .ok_or(BranchPathError::InvalidPath)?;
        let target_mode = Mode::from_raw_mode(mode & 0o777);
        match statat(&parent_fd, leaf, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => verify_existing_dir_stat(&st)?,
            Err(Errno::NOENT) => match mkdirat(&parent_fd, leaf, target_mode) {
                Ok(()) => {}
                Err(Errno::EXIST) => {
                    let st = statat(&parent_fd, leaf, AtFlags::SYMLINK_NOFOLLOW)
                        .map_err(BranchPathError::from_errno)?;
                    verify_existing_dir_stat(&st)?;
                }
                Err(errno) => return Err(BranchPathError::from_errno(errno)),
            },
            Err(errno) => return Err(BranchPathError::from_errno(errno)),
        }
        let st = statat(&parent_fd, leaf, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(BranchPathError::from_errno)?;
        verify_existing_dir_stat(&st)?;
        let dir_fd = openat(
            &parent_fd,
            leaf,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(BranchPathError::from_errno)?;
        fchmod(&dir_fd, target_mode).map_err(BranchPathError::from_errno)?;
        fsync(&dir_fd).map_err(BranchPathError::from_errno)?;
        fsync(&parent_fd).map_err(BranchPathError::from_errno)?;
        Ok(())
    }

    /// Atomically upsert a regular file at a strict relative path using temp-file
    /// creation (`OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW`), `fchmod`,
    /// `fsync`, live target re-check (`SYMLINK_NOFOLLOW`), and `renameat`.
    ///
    /// # Errors
    /// Refuses symlinks, hardlinks (`st_nlink > 1`), directories, special devices,
    /// or modes > `0o777`, and unlinks any temporary file on error.
    pub fn apply_promote_upsert_file(
        &self,
        rel_path: &str,
        mode: u32,
        bytes: &[u8],
    ) -> Result<(), BranchPathError> {
        if mode > 0o777 {
            return Err(BranchPathError::InvalidPath);
        }
        let (parents, leaf) = split_strict_relative_path(rel_path)?;
        let parent_fd = self
            .traverse_relative_parents(&parents, true)?
            .ok_or(BranchPathError::InvalidPath)?;
        verify_upsert_target_safe(&parent_fd, leaf)?;
        let target_mode = Mode::from_raw_mode(mode & 0o777);
        let (tmp_name, mut tmp_file) = create_promote_temp_file(&parent_fd, target_mode)?;
        let write_res = (|| -> Result<(), BranchPathError> {
            tmp_file
                .write_all(bytes)
                .map_err(|e| BranchPathError::Io(e.kind()))?;
            fchmod(&tmp_file, target_mode).map_err(BranchPathError::from_errno)?;
            fsync(&tmp_file).map_err(BranchPathError::from_errno)?;
            drop(tmp_file);
            verify_upsert_target_safe(&parent_fd, leaf)?;
            renameat(&parent_fd, tmp_name.as_str(), &parent_fd, leaf)
                .map_err(BranchPathError::from_errno)?;
            fsync(&parent_fd).map_err(BranchPathError::from_errno)?;
            Ok(())
        })();
        if write_res.is_err() {
            let _ = unlinkat(&parent_fd, tmp_name.as_str(), AtFlags::empty());
        }
        write_res
    }

    /// Delete a file or directory at a strict relative path after validating the
    /// full target subtree with `SYMLINK_NOFOLLOW` before unlinking any entry.
    ///
    /// # Errors
    /// Refuses symlinks, hardlinks, special devices, non-UTF-8 entries, or depth/entry
    /// overflow. Missing paths succeed idempotently.
    pub fn apply_promote_delete_path(&self, rel_path: &str) -> Result<(), BranchPathError> {
        let (parents, leaf) = split_strict_relative_path(rel_path)?;
        let Some(parent_fd) = self.traverse_relative_parents(&parents, false)? else {
            return Ok(());
        };
        let st = match statat(&parent_fd, leaf, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => st,
            Err(Errno::NOENT) => return Ok(()),
            Err(errno) => return Err(BranchPathError::from_errno(errno)),
        };
        let leaf_stat = raw_leaf_stat_from_stat(&st);
        verify_delete_stat_safe(leaf_stat)?;
        if leaf_stat.is_dir {
            let scanned = self.scan_relative_subtree_nofollow(
                rel_path,
                MAX_TRAVERSAL_DEPTH,
                MAX_REMOVE_VISITED,
            )?;
            for (_, child_stat) in &scanned {
                verify_delete_stat_safe(*child_stat)?;
            }
            for (child_rel, child_stat) in scanned.iter().rev() {
                self.unlink_relative_entry_nofollow(child_rel, child_stat.is_dir)?;
            }
            unlinkat(&parent_fd, leaf, AtFlags::REMOVEDIR).map_err(BranchPathError::from_errno)?;
        } else {
            unlinkat(&parent_fd, leaf, AtFlags::empty()).map_err(BranchPathError::from_errno)?;
        }
        fsync(&parent_fd).map_err(BranchPathError::from_errno)?;
        Ok(())
    }

    /// Flush the pinned root filesystem (`fsync` + Linux `syncfs`).
    ///
    /// # Errors
    /// Returns `BranchPathError::Io` on sync failure.
    pub fn sync_filesystem(&self) -> Result<(), BranchPathError> {
        fsync(&self.root_fd).map_err(BranchPathError::from_errno)?;
        #[cfg(target_os = "linux")]
        match syncfs(&self.root_fd) {
            Ok(()) | Err(Errno::NOSYS | Errno::OPNOTSUPP) => {}
            Err(errno) => return Err(BranchPathError::from_errno(errno)),
        }
        Ok(())
    }

    fn traverse_relative_parents(
        &self,
        parents: &[&str],
        create_missing: bool,
    ) -> Result<Option<OwnedFd>, BranchPathError> {
        let mut cur_fd = self.clone_root_fd()?;
        for seg in parents {
            match openat(
                &cur_fd,
                *seg,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(next_fd) => cur_fd = next_fd,
                Err(Errno::NOENT) if create_missing => {
                    match mkdirat(&cur_fd, *seg, Mode::from_raw_mode(0o755)) {
                        Ok(()) | Err(Errno::EXIST) => {}
                        Err(errno) => return Err(BranchPathError::from_errno(errno)),
                    }
                    cur_fd = openat(
                        &cur_fd,
                        *seg,
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                        Mode::empty(),
                    )
                    .map_err(BranchPathError::from_errno)?;
                }
                Err(Errno::NOENT) => return Ok(None),
                Err(Errno::LOOP) => return Err(BranchPathError::SymlinkLoop),
                Err(Errno::NOTDIR) => return Err(map_non_dir_ancestor(&cur_fd, seg)),
                Err(errno) => return Err(BranchPathError::from_errno(errno)),
            }
        }
        Ok(Some(cur_fd))
    }

    fn unlink_relative_entry_nofollow(
        &self,
        rel_path: &str,
        expected_is_dir: bool,
    ) -> Result<(), BranchPathError> {
        let (parents, leaf) = split_strict_relative_path(rel_path)?;
        let Some(parent_fd) = self.traverse_relative_parents(&parents, false)? else {
            return Ok(());
        };
        let st = match statat(&parent_fd, leaf, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => st,
            Err(Errno::NOENT) => return Ok(()),
            Err(errno) => return Err(BranchPathError::from_errno(errno)),
        };
        let leaf_stat = raw_leaf_stat_from_stat(&st);
        verify_delete_stat_safe(leaf_stat)?;
        if leaf_stat.is_dir != expected_is_dir {
            return Err(BranchPathError::InvalidPath);
        }
        let flags = if expected_is_dir {
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        unlinkat(&parent_fd, leaf, flags).map_err(BranchPathError::from_errno)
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
        let root_fd = self.clone_root_fd()?;
        let mut symlinks_followed = 0usize;

        while let Some(part) = pending.pop_front() {
            if let Some(outcome) = apply_containment_segment(&part, &mut stack)? {
                let _ = outcome;
                continue;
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
                        let target = read_symlink_string(current_fd, &part)?;
                        requeue_symlink_target(
                            &target,
                            &mut symlinks_followed,
                            &mut stack,
                            &mut pending,
                        )?;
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
                    let target = read_symlink_string(current_fd, &part)?;
                    requeue_symlink_target(
                        &target,
                        &mut symlinks_followed,
                        &mut stack,
                        &mut pending,
                    )?;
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

fn split_strict_relative_path(rel_path: &str) -> Result<(Vec<&str>, &str), BranchPathError> {
    if rel_path.len() > MAX_PATH_BYTES {
        return Err(BranchPathError::ResourceExhausted);
    }
    if rel_path.is_empty()
        || rel_path.contains('\0')
        || rel_path.contains('\\')
        || rel_path.starts_with('/')
        || rel_path.ends_with('/')
    {
        return Err(BranchPathError::InvalidPath);
    }
    let mut segs: Vec<&str> = Vec::new();
    for seg in rel_path.split('/') {
        if seg == ".." {
            return Err(BranchPathError::Traversal);
        }
        if seg.is_empty() || seg == "." {
            return Err(BranchPathError::InvalidPath);
        }
        segs.push(seg);
    }
    if segs.len() > MAX_TRAVERSAL_DEPTH {
        return Err(BranchPathError::ResourceExhausted);
    }
    let leaf = segs.pop().ok_or(BranchPathError::InvalidPath)?;
    Ok((segs, leaf))
}

fn map_non_dir_ancestor(cur_fd: impl AsFd, seg: &str) -> BranchPathError {
    match statat(cur_fd, seg, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => {
            let st_info = raw_leaf_stat_from_stat(&st);
            if st_info.is_symlink || st_info.is_hardlink {
                BranchPathError::SymlinkLoop
            } else if st_info.is_special_device {
                BranchPathError::InvalidPath
            } else {
                BranchPathError::NotDirectory
            }
        }
        Err(errno) => BranchPathError::from_errno(errno),
    }
}

fn verify_existing_dir_stat(st: &Stat) -> Result<(), BranchPathError> {
    let st_info = raw_leaf_stat_from_stat(st);
    if st_info.is_symlink || st_info.is_hardlink {
        return Err(BranchPathError::SymlinkLoop);
    }
    if !st_info.is_dir {
        return Err(BranchPathError::AlreadyExists);
    }
    Ok(())
}

fn verify_upsert_target_safe(parent_fd: impl AsFd, leaf: &str) -> Result<(), BranchPathError> {
    match statat(parent_fd, leaf, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => {
            let st_info = raw_leaf_stat_from_stat(&st);
            if st_info.is_dir {
                return Err(BranchPathError::IsDirectory);
            }
            if st_info.is_symlink || st_info.is_hardlink {
                return Err(BranchPathError::SymlinkLoop);
            }
            if st_info.is_special_device {
                return Err(BranchPathError::InvalidPath);
            }
            Ok(())
        }
        Err(Errno::NOENT) => Ok(()),
        Err(errno) => Err(BranchPathError::from_errno(errno)),
    }
}

fn verify_delete_stat_safe(leaf_stat: RawLeafStat) -> Result<(), BranchPathError> {
    if leaf_stat.is_symlink || leaf_stat.is_hardlink {
        return Err(BranchPathError::SymlinkLoop);
    }
    if leaf_stat.is_special_device {
        return Err(BranchPathError::InvalidPath);
    }
    Ok(())
}

fn create_promote_temp_file(
    parent_fd: impl AsFd,
    mode: Mode,
) -> Result<(String, File), BranchPathError> {
    let pid = std::process::id();
    for _ in 0..PROMOTE_TEMP_RETRIES {
        let seq = PROMOTE_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let name = format!(".verinest-promote-{pid}-{seq}.tmp");
        match openat(
            &parent_fd,
            name.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            mode,
        ) {
            Ok(fd) => return Ok((name, File::from(fd))),
            Err(Errno::EXIST) => {}
            Err(errno) => return Err(BranchPathError::from_errno(errno)),
        }
    }
    Err(BranchPathError::AlreadyExists)
}

struct SubtreeScanFrame {
    dir_fd: OwnedFd,
    dir_rel: String,
    pending_subdirs: Vec<String>,
}

fn open_subtree_scan_frame(
    dir_fd: OwnedFd,
    dir_rel: String,
    max_entries: usize,
    out: &mut Vec<(String, RawLeafStat)>,
) -> Result<SubtreeScanFrame, BranchPathError> {
    let dup_fd = openat(
        &dir_fd,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(BranchPathError::from_errno)?;
    let dir = Dir::new(dup_fd).map_err(BranchPathError::from_errno)?;
    let mut pending_subdirs = Vec::new();
    for item in dir {
        let item = item.map_err(BranchPathError::from_errno)?;
        let name_bytes = item.file_name().to_bytes();
        if name_bytes == b"." || name_bytes == b".." {
            continue;
        }
        let name = std::str::from_utf8(name_bytes).map_err(|_| BranchPathError::InvalidPath)?;
        if name.contains('\\') || name.contains('\0') {
            return Err(BranchPathError::InvalidPath);
        }
        if out.len() >= max_entries {
            return Err(BranchPathError::ResourceExhausted);
        }
        let st = statat(&dir_fd, name, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(BranchPathError::from_errno)?;
        let leaf_stat = raw_leaf_stat_from_stat(&st);
        let child_rel = if dir_rel.is_empty() {
            name.to_owned()
        } else {
            format!("{dir_rel}/{name}")
        };
        if leaf_stat.is_dir {
            pending_subdirs.push(name.to_owned());
        }
        out.push((child_rel, leaf_stat));
    }
    pending_subdirs.reverse();
    Ok(SubtreeScanFrame {
        dir_fd,
        dir_rel,
        pending_subdirs,
    })
}

fn scan_dir_fd_subtree_nofollow(
    root_dir_fd: OwnedFd,
    base_rel: &str,
    max_depth: usize,
    max_entries: usize,
) -> Result<Vec<(String, RawLeafStat)>, BranchPathError> {
    if max_depth == 0 {
        return Err(BranchPathError::ResourceExhausted);
    }
    let mut out = Vec::new();
    let mut stack = vec![open_subtree_scan_frame(
        root_dir_fd,
        base_rel.to_owned(),
        max_entries,
        &mut out,
    )?];
    while !stack.is_empty() {
        let next = stack
            .last_mut()
            .and_then(|top| top.pending_subdirs.pop().map(|s| (s, top.dir_rel.clone())));
        if let Some((sub_name, parent_rel)) = next {
            if stack.len() >= max_depth {
                return Err(BranchPathError::ResourceExhausted);
            }
            let sub_fd = {
                let parent = stack.last().ok_or(BranchPathError::InvalidPath)?;
                openat(
                    &parent.dir_fd,
                    sub_name.as_str(),
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(BranchPathError::from_errno)?
            };
            let sub_rel = if parent_rel.is_empty() {
                sub_name
            } else {
                format!("{parent_rel}/{sub_name}")
            };
            let frame = open_subtree_scan_frame(sub_fd, sub_rel, max_entries, &mut out)?;
            stack.push(frame);
        } else {
            let _ = stack.pop();
        }
    }
    Ok(out)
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

fn step_stack_segment<T>(seg: &str, stack: &mut Vec<T>) -> Result<bool, BranchPathError> {
    let outcome = match seg {
        "" | "." => step_containment_depth(stack.len(), SegmentKind::EmptyOrDot),
        ".." => step_containment_depth(stack.len(), SegmentKind::ParentDotDot),
        _ => step_containment_depth(stack.len(), SegmentKind::Normal),
    };
    match outcome {
        PathStepOutcome::Continue { next_depth } => match seg {
            "" | "." => Ok(true),
            ".." => {
                let _ = stack.pop();
                debug_assert_eq!(stack.len(), next_depth);
                Ok(true)
            }
            _ => Ok(false),
        },
        PathStepOutcome::RejectTraversal => Err(BranchPathError::Traversal),
        PathStepOutcome::RejectInvalidPath => Err(BranchPathError::InvalidPath),
        PathStepOutcome::RejectResourceExhausted => Err(BranchPathError::ResourceExhausted),
        PathStepOutcome::RejectSymlinkLoop => Err(BranchPathError::SymlinkLoop),
    }
}

fn apply_containment_segment(
    seg: &str,
    stack: &mut Vec<(OwnedFd, String)>,
) -> Result<Option<usize>, BranchPathError> {
    if step_stack_segment(seg, stack)? {
        Ok(Some(stack.len()))
    } else {
        Ok(None)
    }
}

/// Pure `/proc/<pid>/root` namespace-root guard: requires exact 3-segment `/proc/<pid>/root`
/// with valid ASCII digits parsing to a nonzero Linux `i32` PID (`1..=2_147_483_647`).
pub(crate) fn accepts_proc_pid_root_meta(
    exact_three_segments: bool,
    is_proc_and_root: bool,
    pid_digits_ok: bool,
    pid: u32,
) -> bool {
    exact_three_segments && is_proc_and_root && pid_digits_ok && pid != 0 && pid <= MAX_LINUX_PID
}

fn requeue_symlink_target(
    target: &str,
    symlinks_followed: &mut usize,
    stack: &mut Vec<(OwnedFd, String)>,
    pending: &mut VecDeque<String>,
) -> Result<(), BranchPathError> {
    match step_symlink_redirect(
        stack.len(),
        *symlinks_followed,
        target.is_empty() || target.contains('\0'),
        target.starts_with('/'),
    ) {
        PathStepOutcome::RejectSymlinkLoop => return Err(BranchPathError::SymlinkLoop),
        PathStepOutcome::RejectInvalidPath => return Err(BranchPathError::InvalidPath),
        PathStepOutcome::RejectTraversal => return Err(BranchPathError::Traversal),
        PathStepOutcome::RejectResourceExhausted => {
            return Err(BranchPathError::ResourceExhausted);
        }
        PathStepOutcome::Continue { next_depth } => {
            *symlinks_followed += 1;
            if next_depth == 0 {
                stack.clear();
            }
        }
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
        for seg in base.split('/') {
            if !step_stack_segment(seg, &mut segments)? {
                segments.push(seg.to_owned());
            }
        }
        guest_path.strip_prefix('~').unwrap_or("")
    } else {
        if let Some(base) = default_workdir {
            for seg in base.split('/') {
                if !step_stack_segment(seg, &mut segments)? {
                    segments.push(seg.to_owned());
                }
            }
        }
        guest_path
    };

    for seg in tail.split('/') {
        if !step_stack_segment(seg, &mut segments)? {
            segments.push(seg.to_owned());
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

struct ListFrame {
    dir_fd: OwnedFd,
    remaining_depth: u32,
    pending_subdirs: Vec<(String, String)>,
}

fn scan_dir_frame(
    dir_fd: OwnedFd,
    dir_guest_path: &str,
    remaining_depth: u32,
    max_entries: usize,
    out: &mut Vec<Entry>,
) -> Result<ListFrame, BranchPathError> {
    let dup_fd = openat(
        &dir_fd,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(BranchPathError::from_errno)?;
    let dir = Dir::new(dup_fd).map_err(BranchPathError::from_errno)?;
    let mut pending_subdirs = Vec::new();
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
        let st = statat(&dir_fd, name, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(BranchPathError::from_errno)?;
        let child_guest = if dir_guest_path == "/" {
            format!("/{name}")
        } else {
            format!("{dir_guest_path}/{name}")
        };
        let mode_type = st.st_mode & 0o170_000;
        let is_dir = mode_type == 0o040_000;
        let symlink_target = if mode_type == 0o120_000 {
            read_symlink_string(&dir_fd, name).ok()
        } else {
            None
        };
        out.push(entry_from_stat(&child_guest, &st, symlink_target));
        if is_dir && remaining_depth > 1 {
            pending_subdirs.push((name.to_owned(), child_guest));
        }
    }
    pending_subdirs.reverse();
    Ok(ListFrame {
        dir_fd,
        remaining_depth,
        pending_subdirs,
    })
}

fn list_dir_iterative(
    root_dir_fd: OwnedFd,
    dir_guest_path: &str,
    effective_depth: u32,
    max_entries: usize,
    out: &mut Vec<Entry>,
) -> Result<(), BranchPathError> {
    let mut stack = vec![scan_dir_frame(
        root_dir_fd,
        dir_guest_path,
        effective_depth,
        max_entries,
        out,
    )?];
    while !stack.is_empty() {
        let next = stack.last_mut().and_then(|top| {
            top.pending_subdirs
                .pop()
                .map(|(name, guest)| (name, guest, top.remaining_depth - 1))
        });
        if let Some((sub_name, sub_guest, next_depth)) = next {
            if stack.len() >= MAX_TRAVERSAL_DEPTH {
                continue;
            }
            let sub_fd = {
                let parent = stack.last().ok_or(BranchPathError::InvalidPath)?;
                openat(
                    &parent.dir_fd,
                    sub_name.as_str(),
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(BranchPathError::from_errno)?
            };
            let frame = scan_dir_frame(sub_fd, &sub_guest, next_depth, max_entries, out)?;
            stack.push(frame);
        } else {
            let _ = stack.pop();
        }
    }
    Ok(())
}

struct RemoveFrame {
    dir_fd: OwnedFd,
    name: String,
    subdirs: Vec<String>,
}

fn enter_remove_dir(
    parent_fd: &OwnedFd,
    name: &str,
    visited: &mut usize,
) -> Result<RemoveFrame, BranchPathError> {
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
    let mut subdirs = Vec::new();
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
            subdirs.push(child_str.to_owned());
        } else {
            *visited += 1;
            if *visited > MAX_REMOVE_VISITED {
                return Err(BranchPathError::ResourceExhausted);
            }
            unlinkat(&dir_fd, child, AtFlags::empty()).map_err(BranchPathError::from_errno)?;
        }
    }
    Ok(RemoveFrame {
        dir_fd,
        name: name.to_owned(),
        subdirs,
    })
}

fn remove_dir_iterative(parent_fd: &OwnedFd, name: &str) -> Result<(), BranchPathError> {
    let mut visited = 0usize;
    let mut stack = vec![enter_remove_dir(parent_fd, name, &mut visited)?];
    while !stack.is_empty() {
        let next_child = stack.last_mut().and_then(|top| top.subdirs.pop());
        if let Some(child_dir) = next_child {
            if stack.len() >= MAX_TRAVERSAL_DEPTH {
                return Err(BranchPathError::ResourceExhausted);
            }
            let child_frame = {
                let parent = stack.last().ok_or(BranchPathError::InvalidPath)?;
                enter_remove_dir(&parent.dir_fd, &child_dir, &mut visited)?
            };
            stack.push(child_frame);
        } else if let Some(finished) = stack.pop() {
            drop(finished.dir_fd);
            let parent = stack.last().map_or(parent_fd, |f| &f.dir_fd);
            unlinkat(parent, &finished.name, AtFlags::REMOVEDIR)
                .map_err(BranchPathError::from_errno)?;
        }
    }
    Ok(())
}

/// Pinned process identity (`pidfd` + `start_time_ticks` from `/proc/<pid>/stat`)
/// preventing PID-reuse takeovers for namespace keepers and branch child processes.
#[derive(Clone, Debug)]
pub struct KeeperIdentity {
    pid: u32,
    pidfd: Arc<OwnedFd>,
    start_time_ticks: u64,
}

impl KeeperIdentity {
    /// Pin a live namespace keeper process by opening its `pidfd` and recording
    /// its `/proc/<pid>/stat` start time.
    ///
    /// # Errors
    /// Returns `BranchPathError::InvalidRoot` if the PID is invalid, dead, or
    /// its procfs identity cannot be verified.
    pub fn pin(pid: u32) -> Result<Self, BranchPathError> {
        let (pidfd, start_time_ticks) =
            pin_process_identity(pid).map_err(|_| BranchPathError::InvalidRoot)?;
        Ok(Self {
            pid,
            pidfd,
            start_time_ticks,
        })
    }

    /// Verify that the pinned keeper process is still alive (not exited/zombie)
    /// and matches the recorded `start_time_ticks`.
    ///
    /// # Errors
    /// Fails closed with `BranchPathError::InvalidRoot` on exit or mismatch.
    pub fn verify_live(&self) -> Result<(), BranchPathError> {
        verify_process_identity(self.pid, &self.pidfd, self.start_time_ticks)
            .map_err(|_| BranchPathError::InvalidRoot)
    }

    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    #[must_use]
    pub fn start_time_ticks(&self) -> u64 {
        self.start_time_ticks
    }

    #[cfg(test)]
    pub(crate) fn with_start_time_for_test(&self, ticks: u64) -> Self {
        Self {
            pid: self.pid,
            pidfd: Arc::clone(&self.pidfd),
            start_time_ticks: ticks,
        }
    }
}

fn parse_proc_stat_fields(raw: &str) -> Result<(char, u32, u64), BranchPathError> {
    let rparen = raw.rfind(')').ok_or(BranchPathError::NotFound)?;
    let rest = raw.get(rparen + 1..).ok_or(BranchPathError::NotFound)?;
    let mut fields = rest.split_ascii_whitespace();
    let state = fields
        .next()
        .and_then(|s| s.chars().next())
        .ok_or(BranchPathError::NotFound)?;
    let _ppid = fields.next().ok_or(BranchPathError::NotFound)?;
    let pgrp = fields
        .next()
        .ok_or(BranchPathError::NotFound)?
        .parse::<u32>()
        .map_err(|_| BranchPathError::NotFound)?;
    let start_str = fields.nth(16).ok_or(BranchPathError::NotFound)?;
    let start_time_ticks = start_str
        .parse::<u64>()
        .map_err(|_| BranchPathError::NotFound)?;
    Ok((state, pgrp, start_time_ticks))
}

fn read_proc_stat_fields(pid: u32) -> Result<(char, u32, u64), BranchPathError> {
    let raw = std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .map_err(|_| BranchPathError::NotFound)?;
    parse_proc_stat_fields(&raw)
}

fn read_proc_stat(pid: u32) -> Result<(char, u64), BranchPathError> {
    let (state, _, start_time_ticks) = read_proc_stat_fields(pid)?;
    Ok((state, start_time_ticks))
}

/// Pin `(pidfd, start_time_ticks)` for a live or newly spawned process.
///
/// # Errors
/// Fails closed if `pid` is out of range, missing, or exited during pinning.
pub fn pin_process_identity(pid: u32) -> Result<(Arc<OwnedFd>, u64), BranchPathError> {
    if pid == 0 || pid > MAX_LINUX_PID {
        return Err(BranchPathError::InvalidPath);
    }
    let raw_pid = i32::try_from(pid).map_err(|_| BranchPathError::InvalidPath)?;
    let rpid = Pid::from_raw(raw_pid).ok_or(BranchPathError::InvalidPath)?;
    let (state_before, ticks_before) = read_proc_stat(pid)?;
    if state_before == 'Z' || state_before == 'X' {
        return Err(BranchPathError::NotFound);
    }
    let pidfd = pidfd_open(rpid, PidfdFlags::empty()).map_err(BranchPathError::from_errno)?;
    let (state_after, ticks_after) = read_proc_stat(pid)?;
    if state_after == 'Z' || state_after == 'X' || ticks_before != ticks_after {
        return Err(BranchPathError::NotFound);
    }
    Ok((Arc::new(pidfd), ticks_after))
}

/// Pin `(pidfd, start_time_ticks)` for a direct child process before `wait()`,
/// allowing zombie state (`Z`) while still rejecting PID reuse or missing proc entries.
///
/// # Errors
/// Fails closed if `pid` is out of range or its proc entry is gone.
pub fn pin_child_identity(pid: u32) -> Result<(Arc<OwnedFd>, u64), BranchPathError> {
    if pid == 0 || pid > MAX_LINUX_PID {
        return Err(BranchPathError::InvalidPath);
    }
    let raw_pid = i32::try_from(pid).map_err(|_| BranchPathError::InvalidPath)?;
    let rpid = Pid::from_raw(raw_pid).ok_or(BranchPathError::InvalidPath)?;
    let (_, ticks_before) = read_proc_stat(pid)?;
    let pidfd = pidfd_open(rpid, PidfdFlags::empty()).map_err(BranchPathError::from_errno)?;
    let (_, ticks_after) = read_proc_stat(pid)?;
    if ticks_before != ticks_after {
        return Err(BranchPathError::NotFound);
    }
    Ok((Arc::new(pidfd), ticks_after))
}

fn pidfd_matches_pid(pidfd: &OwnedFd, expected_pid: u32) -> bool {
    use std::os::fd::AsRawFd as _;
    let Ok(fdinfo) = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", pidfd.as_raw_fd()))
    else {
        return false;
    };
    for line in fdinfo.lines() {
        if let Some(rest) = line.strip_prefix("Pid:") {
            return rest.trim().parse::<u32>().ok() == Some(expected_pid);
        }
    }
    false
}

fn verify_process_identity(
    pid: u32,
    pidfd: &OwnedFd,
    expected_start_time_ticks: u64,
) -> Result<(), BranchPathError> {
    if pid == 0 || pid > MAX_LINUX_PID || !pidfd_matches_pid(pidfd, pid) {
        return Err(BranchPathError::NotFound);
    }
    let (state, ticks) = read_proc_stat(pid)?;
    if state == 'Z' || state == 'X' || ticks != expected_start_time_ticks {
        return Err(BranchPathError::NotFound);
    }
    Ok(())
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
    pub keeper: Option<KeeperIdentity>,
}

fn normalize_proc_pid_root(path: &Path) -> Option<PathBuf> {
    let parsed = proc_root_pid(path)?;
    if parsed == 1 || parsed == std::process::id() {
        return None;
    }
    Some(PathBuf::from(format!("/proc/{parsed}/root")))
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
        if k.is_empty() || k.starts_with('-') || k.contains(['=', '\0']) || v.contains('\0') {
            return Err(BranchPathError::InvalidPath);
        }
    }

    let mut command = if let Some(pid) = spec.keeper_pid {
        if pid == 0 || pid > MAX_LINUX_PID {
            return Err(BranchPathError::InvalidRoot);
        }
        let Some(keeper) = spec.keeper.as_ref() else {
            return Err(BranchPathError::InvalidRoot);
        };
        if keeper.pid() != pid {
            return Err(BranchPathError::InvalidRoot);
        }
        keeper.verify_live()?;

        let mut cmd = Command::new("/usr/bin/nsenter");
        cmd.env_clear();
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
        cmd.arg("--").arg("/usr/bin/env").arg("-i");
        for (k, v) in &spec.envs {
            cmd.arg(format!("{k}={v}"));
        }
        cmd.arg("--").arg(&spec.cmd).args(&spec.args);
        cmd
    } else {
        let root = ContainedRoot::open(&spec.root_path)?;
        let (host_cwd, _) =
            root.resolve_exec_cwd(spec.cwd.as_deref(), spec.default_workdir.as_deref())?;
        let mut cmd = Command::new(&spec.cmd);
        cmd.env_clear();
        cmd.args(&spec.args).current_dir(&host_cwd);
        cmd.envs(&spec.envs);
        cmd.env("SANDBOX_ROOT", root.path());
        cmd
    };

    command.process_group(0);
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

fn map_signal(signal: crate::protocol::Signal) -> Result<rustix::process::Signal, BranchPathError> {
    match signal {
        crate::protocol::Signal::Terminate => Ok(rustix::process::Signal::TERM),
        crate::protocol::Signal::Kill => Ok(rustix::process::Signal::KILL),
        crate::protocol::Signal::Unspecified | crate::protocol::Signal::Unknown(_) => {
            Err(BranchPathError::InvalidPath)
        }
    }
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
    let Some(pid) = Pid::from_raw(raw_pid) else {
        return Err(BranchPathError::InvalidPath);
    };
    let sig = map_signal(signal)?;
    kill_process(pid, sig).map_err(BranchPathError::from_errno)
}

fn verify_group_leader_identity(
    pid: u32,
    pidfd: &OwnedFd,
    expected_start_time_ticks: u64,
) -> Result<(), BranchPathError> {
    if pid == 0 || pid > MAX_LINUX_PID || !pidfd_matches_pid(pidfd, pid) {
        return Err(BranchPathError::NotFound);
    }
    let (state, pgrp, ticks) = read_proc_stat_fields(pid)?;
    if state == 'X' || pgrp != pid || ticks != expected_start_time_ticks {
        return Err(BranchPathError::NotFound);
    }
    Ok(())
}

/// Verify `(pidfd, start_time_ticks, pgrp == pid)` identity and send `SIGTERM`
/// or `SIGKILL` to the pinned leader via `pidfd_send_signal`, then sweep any
/// remaining members of its process group (`-pgid`, where `pgid == pid`).
///
/// The leader is ALWAYS signaled atomically through `pidfd` first so a reaped
/// or reused PID immediately returns `NotFound` (`ESRCH`) and never hits an
/// unrelated process. Because `rustix`'s safe `pidfd_send_signal` wrapper does
/// not expose Linux 6.13+ `PIDFD_SIGNAL_PROCESS_GROUP` (and `#![forbid(unsafe_code)]`
/// forbids raw `syscall`), process-group cleanup re-verifies `(pidfd, pgrp == pid,
/// start_time_ticks)` immediately before calling `kill_process_group`.
///
/// # Errors
/// Fails closed if `pidfd` is dead/mismatched, not the group leader, or signal
/// delivery fails.
pub fn signal_verified_process_group(
    pid: u32,
    pidfd: &OwnedFd,
    expected_start_time_ticks: u64,
    signal: crate::protocol::Signal,
) -> Result<(), BranchPathError> {
    let raw_pid = i32::try_from(pid).map_err(|_| BranchPathError::InvalidPath)?;
    let Some(rpid) = Pid::from_raw(raw_pid) else {
        return Err(BranchPathError::InvalidPath);
    };
    let sig = map_signal(signal)?;
    verify_group_leader_identity(pid, pidfd, expected_start_time_ticks)?;
    match pidfd_send_signal(pidfd, sig) {
        Ok(()) => {}
        Err(Errno::SRCH) => return Err(BranchPathError::NotFound),
        Err(err) => return Err(BranchPathError::from_errno(err)),
    }
    if verify_group_leader_identity(pid, pidfd, expected_start_time_ticks).is_ok() {
        match kill_process_group(rpid, sig) {
            Ok(()) | Err(Errno::SRCH) => {}
            Err(err) => return Err(BranchPathError::from_errno(err)),
        }
    }
    Ok(())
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

        let mut keeper_child = std::process::Command::new("sleep")
            .arg("10")
            .spawn()
            .unwrap();
        let keeper_pid = keeper_child.id();
        let keeper = KeeperIdentity::pin(keeper_pid).unwrap();
        let pid_str = keeper_pid.to_string();

        let ns_spec = BranchExecSpec {
            cmd: "/bin/echo".into(),
            args: vec!["hi".into()],
            envs: BTreeMap::from([("FOO".into(), "bar".into())]),
            cwd: Some("/workspace".into()),
            default_workdir: None,
            root_path: dir.path().to_path_buf(),
            keeper_pid: Some(keeper_pid),
            keeper: Some(keeper),
        };
        let ns_cmd = build_branch_command(&ns_spec).unwrap();
        let std_cmd = ns_cmd.as_std();
        assert_eq!(std_cmd.get_program(), "/usr/bin/nsenter");
        let args: Vec<&str> = std_cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            vec![
                "--target",
                pid_str.as_str(),
                "--mount",
                "--pid",
                "--ipc",
                "--uts",
                "--cgroup",
                "--wd=/workspace",
                "--",
                "/usr/bin/env",
                "-i",
                "FOO=bar",
                "--",
                "/bin/echo",
                "hi"
            ]
        );
        assert!(std_cmd.get_envs().next().is_none());

        let local_spec = BranchExecSpec {
            keeper_pid: None,
            keeper: None,
            ..ns_spec.clone()
        };
        let local_cmd = build_branch_command(&local_spec).unwrap();
        assert_eq!(local_cmd.as_std().get_program(), "/bin/echo");
        assert_eq!(
            local_cmd.as_std().get_current_dir().unwrap(),
            std::fs::canonicalize(dir.path().join("workspace")).unwrap()
        );
        let local_envs: Vec<(&OsStr, Option<&OsStr>)> = local_cmd.as_std().get_envs().collect();
        assert!(local_envs.contains(&(OsStr::new("FOO"), Some(OsStr::new("bar")))));
        assert!(local_envs.iter().all(|(k, _)| k != &OsStr::new("PATH")));

        // Traversal cwd must fail
        let bad_spec = BranchExecSpec {
            cwd: Some("../../etc".into()),
            keeper_pid: None,
            keeper: None,
            ..ns_spec
        };
        assert_eq!(
            build_branch_command(&bad_spec).unwrap_err(),
            BranchPathError::Traversal
        );

        let _ = keeper_child.kill();
        let _ = keeper_child.wait();
    }

    #[test]
    fn contained_root_preserves_proc_pid_root_without_canonicalize() {
        let self_pid = std::process::id();
        let self_proc_root = format!("/proc/{self_pid}/root");
        let self_proc_root_slash = format!("/proc/{self_pid}/root/");
        let self_proc_root_sub = format!("/proc/{self_pid}/root/etc");
        // B5: `/proc/1/root` and `/proc/<self_pid>/root` (including slash/subpath variants) must fail closed.
        for forbidden in [
            "/proc/1/root",
            "/proc/1/root/",
            "/proc/1/root/etc",
            "/proc/01/root",
            self_proc_root.as_str(),
            self_proc_root_slash.as_str(),
            self_proc_root_sub.as_str(),
        ] {
            assert_eq!(
                ContainedRoot::open(Path::new(forbidden)).unwrap_err(),
                BranchPathError::InvalidRoot,
                "forbidden proc root alias must be rejected: {forbidden}"
            );
        }

        let mut child = std::process::Command::new("sleep")
            .arg("10")
            .spawn()
            .unwrap();
        let pid = child.id();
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

        let _ = child.kill();
        let _ = child.wait();

        // Non-existent PID, PID 0, PID > i32::MAX, `/proc/self/root`, and `/` all fail with InvalidRoot.
        assert_eq!(
            ContainedRoot::open(Path::new("/proc/999999999/root")).unwrap_err(),
            BranchPathError::InvalidRoot
        );
        assert_eq!(
            ContainedRoot::open(Path::new("/proc/0/root")).unwrap_err(),
            BranchPathError::InvalidRoot
        );
        assert_eq!(
            ContainedRoot::open(Path::new("/proc/2147483648/root")).unwrap_err(),
            BranchPathError::InvalidRoot
        );
        assert_eq!(
            ContainedRoot::open(Path::new("/proc/self/root")).unwrap_err(),
            BranchPathError::InvalidRoot
        );
        assert_eq!(
            ContainedRoot::open(Path::new("/")).unwrap_err(),
            BranchPathError::InvalidRoot
        );
    }

    #[test]
    fn c3_nsenter_never_receives_tenant_ld_preload_and_rejects_flag_keys() {
        let dir = tempfile::tempdir().unwrap();
        let mut keeper_child = std::process::Command::new("sleep")
            .arg("10")
            .spawn()
            .unwrap();
        let keeper_pid = keeper_child.id();
        let keeper = KeeperIdentity::pin(keeper_pid).unwrap();

        let spec = BranchExecSpec {
            cmd: "/bin/true".into(),
            args: vec!["--flag".into()],
            envs: BTreeMap::from([
                ("LD_PRELOAD".into(), "/tmp/evil.so".into()),
                ("LD_AUDIT".into(), "/tmp/evil2.so".into()),
                ("SAFE_VAR".into(), "ok".into()),
            ]),
            cwd: None,
            default_workdir: None,
            root_path: dir.path().to_path_buf(),
            keeper_pid: Some(keeper_pid),
            keeper: Some(keeper.clone()),
        };
        let cmd = build_branch_command(&spec).unwrap();
        let std_cmd = cmd.as_std();
        assert!(
            std_cmd.get_envs().next().is_none(),
            "nsenter outer environment must be cleared"
        );
        let args: Vec<String> = std_cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let first_sep = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(
            args.get(first_sep + 1).map(String::as_str),
            Some("/usr/bin/env")
        );
        assert_eq!(args.get(first_sep + 2).map(String::as_str), Some("-i"));
        let env_slice = &args[first_sep + 3..];
        let second_sep = env_slice.iter().position(|a| a == "--").unwrap();
        assert!(env_slice[..second_sep].contains(&"LD_PRELOAD=/tmp/evil.so".to_owned()));
        assert!(env_slice[..second_sep].contains(&"LD_AUDIT=/tmp/evil2.so".to_owned()));
        assert_eq!(&env_slice[second_sep + 1..], &["/bin/true", "--flag"]);

        // Keys starting with `-` must be rejected
        let bad_key_spec = BranchExecSpec {
            envs: BTreeMap::from([("-u".into(), "PATH".into())]),
            keeper: Some(keeper),
            ..spec
        };
        assert_eq!(
            build_branch_command(&bad_key_spec).unwrap_err(),
            BranchPathError::InvalidPath
        );

        let _ = keeper_child.kill();
        let _ = keeper_child.wait();
    }

    #[test]
    fn c4_rejects_root_and_proc_self_and_pins_root_fd() {
        assert_eq!(
            ContainedRoot::open(Path::new("/")).unwrap_err(),
            BranchPathError::InvalidRoot
        );
        assert_eq!(
            ContainedRoot::open(Path::new("/proc/self/root")).unwrap_err(),
            BranchPathError::InvalidRoot
        );
        assert_eq!(
            ContainedRoot::open(Path::new("/proc/self/cwd")).unwrap_err(),
            BranchPathError::InvalidRoot
        );
        assert_eq!(
            ContainedRoot::open(Path::new("/proc/thread-self/root")).unwrap_err(),
            BranchPathError::InvalidRoot
        );

        let parent = tempfile::tempdir().unwrap();
        let branch_dir = parent.path().join("branch");
        let moved_dir = parent.path().join("branch_moved");
        std::fs::create_dir_all(&branch_dir).unwrap();
        std::fs::write(branch_dir.join("pinned.txt"), b"from-pinned-fd").unwrap();

        let root = ContainedRoot::open(&branch_dir).unwrap();
        std::fs::rename(&branch_dir, &moved_dir).unwrap();
        std::fs::create_dir_all(&branch_dir).unwrap();
        std::fs::write(branch_dir.join("decoy.txt"), b"from-replaced-path").unwrap();

        let (mut f, _) = root.open_file_read("/pinned.txt", None).unwrap();
        let mut content = String::new();
        f.read_to_string(&mut content).unwrap();
        assert_eq!(content, "from-pinned-fd");
        assert_eq!(
            root.open_file_read("/decoy.txt", None).unwrap_err(),
            BranchPathError::NotFound
        );
    }

    #[test]
    fn c4_keeper_exit_and_identity_mismatch_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("10")
            .spawn()
            .unwrap();
        let pid = child.id();
        let keeper = KeeperIdentity::pin(pid).unwrap();
        assert!(keeper.verify_live().is_ok());

        // Start-time mismatch (PID reuse simulation) must fail closed
        let mismatched = keeper.with_start_time_for_test(keeper.start_time_ticks().wrapping_add(1));
        assert_eq!(
            mismatched.verify_live().unwrap_err(),
            BranchPathError::InvalidRoot
        );
        let mismatched_spec = BranchExecSpec {
            cmd: "/bin/true".into(),
            args: vec![],
            envs: BTreeMap::new(),
            cwd: None,
            default_workdir: None,
            root_path: dir.path().to_path_buf(),
            keeper_pid: Some(pid),
            keeper: Some(mismatched),
        };
        assert_eq!(
            build_branch_command(&mismatched_spec).unwrap_err(),
            BranchPathError::InvalidRoot
        );

        // Missing keeper identity when keeper_pid is Some must fail closed
        let unpinned_spec = BranchExecSpec {
            keeper: None,
            ..mismatched_spec.clone()
        };
        assert_eq!(
            build_branch_command(&unpinned_spec).unwrap_err(),
            BranchPathError::InvalidRoot
        );

        // Once keeper exits, verify_live and build_branch_command must fail closed
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(
            keeper.verify_live().unwrap_err(),
            BranchPathError::InvalidRoot
        );
        let dead_spec = BranchExecSpec {
            keeper: Some(keeper),
            ..mismatched_spec
        };
        assert_eq!(
            build_branch_command(&dead_spec).unwrap_err(),
            BranchPathError::InvalidRoot
        );
    }

    #[test]
    fn h13_fifo_open_does_not_block_and_rejects_non_regular() {
        let dir = tempfile::tempdir().unwrap();
        let fifo_path = dir.path().join("trap.fifo");
        rustix::fs::mknodat(
            CWD,
            &fifo_path,
            rustix::fs::FileType::Fifo,
            Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();

        let root = ContainedRoot::open(dir.path()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let root_clone = root.clone();
        std::thread::spawn(move || {
            let res = root_clone.open_file_read("/trap.fifo", None);
            let _ = tx.send(res);
        });
        let read_res = rx
            .recv_timeout(Duration::from_millis(500))
            .expect("open_file_read on FIFO deadlocked");
        assert_eq!(read_res.unwrap_err(), BranchPathError::InvalidPath);

        let (tx2, rx2) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let res = root.create_file_write("/trap.fifo", None);
            let _ = tx2.send(res);
        });
        let write_res = rx2
            .recv_timeout(Duration::from_millis(500))
            .expect("create_file_write on FIFO deadlocked");
        assert_eq!(write_res.unwrap_err(), BranchPathError::InvalidPath);
    }

    #[test]
    fn h13_deep_list_dir_and_remove_dir_iterative_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let mut cur = dir.path().join("deep");
        for i in 0..80 {
            cur = cur.join(format!("d{i}"));
        }
        std::fs::create_dir_all(&cur).unwrap();
        std::fs::write(cur.join("leaf.txt"), b"x").unwrap();

        let root = ContainedRoot::open(dir.path()).unwrap();
        // Run inside a 512 KiB stack thread matching sandproof-branchd worker threads.
        let root_clone = root.clone();
        let entries = std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || root_clone.list_dir("/deep", None, 1000, 4096).unwrap())
            .unwrap()
            .join()
            .unwrap();
        // Capped at MAX_LIST_DEPTH (64), so no stack overflow and bounded depth.
        assert_eq!(entries.len(), 64);

        // remove_path on >64-level deep tree rejects cleanly with ResourceExhausted without stack overflow
        let root_clone2 = root.clone();
        let rem_err = std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || root_clone2.remove_path("/deep", None))
            .unwrap()
            .join()
            .unwrap()
            .unwrap_err();
        assert_eq!(rem_err, BranchPathError::ResourceExhausted);

        // Removal of shallow wide directory tree succeeds cleanly
        let wide = dir.path().join("wide");
        std::fs::create_dir_all(&wide).unwrap();
        for i in 0..300 {
            let sub = wide.join(format!("sub_{i}"));
            std::fs::create_dir(&sub).unwrap();
            std::fs::write(sub.join("f.txt"), b"data").unwrap();
        }
        root.remove_path("/wide", None).unwrap();
        assert!(!wide.exists());
    }

    #[test]
    fn m9_requeue_symlink_target_honors_symlinks_followed() {
        let mut stack = Vec::new();
        let mut pending = VecDeque::new();
        let mut followed = MAX_SYMLINK_DEPTH;
        let res = requeue_symlink_target("next", &mut followed, &mut stack, &mut pending);
        assert_eq!(res.unwrap_err(), BranchPathError::SymlinkLoop);

        let mut followed_ok = MAX_SYMLINK_DEPTH - 1;
        requeue_symlink_target("next", &mut followed_ok, &mut stack, &mut pending).unwrap();
        assert_eq!(followed_ok, MAX_SYMLINK_DEPTH);

        let (state, pgrp, ticks) = parse_proc_stat_fields(
            "1234 (odd ) proc) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 987654 20",
        )
        .unwrap();
        assert_eq!(state, 'S');
        assert_eq!(pgrp, 2);
        assert_eq!(ticks, 987_654);
    }

    #[test]
    fn promote_nofollow_helpers_enforce_invariants() {
        use std::os::unix::ffi::OsStringExt as _;
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = tempfile::tempdir().unwrap();
        let root_dir = tmp.path().join("root");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&root_dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), b"keep").unwrap();

        let root = ContainedRoot::open(&root_dir).unwrap();

        // Missing path returns exists=false; invalid/traversal paths rejected.
        assert!(!root.stat_relative_nofollow("app/file.txt").unwrap().exists);
        assert_eq!(
            root.stat_relative_nofollow("/abs").unwrap_err(),
            BranchPathError::InvalidPath
        );
        assert_eq!(
            root.stat_relative_nofollow("a/../b").unwrap_err(),
            BranchPathError::Traversal
        );
        assert_eq!(
            root.stat_relative_nofollow("a/").unwrap_err(),
            BranchPathError::InvalidPath
        );

        // Create dir + upsert file preserve exact modes.
        root.apply_promote_create_dir("app/bin", 0o750).unwrap();
        root.apply_promote_upsert_file("app/bin/run.sh", 0o640, b"echo ok\n")
            .unwrap();
        let dir_st = root.stat_relative_nofollow("app/bin").unwrap();
        assert!(dir_st.exists && dir_st.is_dir);
        assert_eq!(dir_st.mode & 0o777, 0o750);
        let file_st = root.stat_relative_nofollow("app/bin/run.sh").unwrap();
        assert!(file_st.exists && !file_st.is_dir && !file_st.is_hardlink);
        assert_eq!(file_st.mode & 0o777, 0o640);
        assert_eq!(file_st.size, 8);

        let (mut f, open_st) = root
            .open_relative_file_nofollow_read("app/bin/run.sh")
            .unwrap();
        assert_eq!(open_st, file_st);
        let mut content = Vec::new();
        f.read_to_end(&mut content).unwrap();
        assert_eq!(content, b"echo ok\n");

        // Rejects hardlink without modifying outside target.
        std::fs::hard_link(outside.join("secret.txt"), root_dir.join("hard.txt")).unwrap();
        assert_eq!(
            root.apply_promote_upsert_file("hard.txt", 0o644, b"pwn")
                .unwrap_err(),
            BranchPathError::SymlinkLoop
        );
        assert_eq!(std::fs::read(outside.join("secret.txt")).unwrap(), b"keep");
        assert_eq!(
            root.open_relative_file_nofollow_read("hard.txt")
                .unwrap_err(),
            BranchPathError::SymlinkLoop
        );

        // Rejects symlink parent escape.
        symlink(&outside, root_dir.join("dir_link")).unwrap();
        assert_eq!(
            root.stat_relative_nofollow("dir_link/secret.txt")
                .unwrap_err(),
            BranchPathError::SymlinkLoop
        );

        // Delete pre-scans entire subtree BEFORE unlinking any file.
        std::fs::create_dir_all(root_dir.join("tree/sub")).unwrap();
        std::fs::write(root_dir.join("tree/keep.txt"), b"stay").unwrap();
        symlink(outside.join("secret.txt"), root_dir.join("tree/sub/bad")).unwrap();
        assert_eq!(
            root.apply_promote_delete_path("tree").unwrap_err(),
            BranchPathError::SymlinkLoop
        );
        assert!(root_dir.join("tree/keep.txt").exists());

        // Non-UTF-8 entry in scan_relative_subtree_nofollow fails closed (never silently skipped).
        std::fs::create_dir_all(root_dir.join("nonutf8")).unwrap();
        let bad_name = std::ffi::OsString::from_vec(vec![0xFF, 0xFE]);
        std::fs::write(root_dir.join("nonutf8").join(bad_name), b"x").unwrap();
        assert_eq!(
            root.scan_relative_subtree_nofollow("nonutf8", 8, 64)
                .unwrap_err(),
            BranchPathError::InvalidPath
        );

        // Clean delete removes regular subtree and syncs cleanly.
        let root_mode_before = std::fs::metadata(&root_dir).unwrap().permissions().mode() & 0o777;
        root.apply_promote_delete_path("app").unwrap();
        assert!(!root_dir.join("app").exists());
        assert_eq!(
            std::fs::metadata(&root_dir).unwrap().permissions().mode() & 0o777,
            root_mode_before
        );
        root.sync_filesystem().unwrap();
    }

    #[test]
    fn b5_forbidden_proc_root_aliases_and_proc_stat_pgrp_parsing() {
        assert!(is_forbidden_proc_root_alias_for_pid(
            Path::new("/proc/1/root"),
            42
        ));
        assert!(is_forbidden_proc_root_alias_for_pid(
            Path::new("/proc/1/root/"),
            42
        ));
        assert!(is_forbidden_proc_root_alias_for_pid(
            Path::new("/proc/1/root/etc"),
            42
        ));
        assert!(is_forbidden_proc_root_alias_for_pid(
            Path::new("/proc/42/root"),
            42
        ));
        assert!(is_forbidden_proc_root_alias_for_pid(
            Path::new("/proc/42/root/"),
            42
        ));
        assert!(is_forbidden_proc_root_alias_for_pid(
            Path::new("/proc/42/root/sub"),
            42
        ));
        assert!(is_forbidden_proc_root_alias_for_pid(
            Path::new("/proc/0042/root"),
            42
        ));
        assert!(is_forbidden_proc_root_alias_for_pid(
            Path::new("/proc/self/root"),
            42
        ));
        assert!(is_forbidden_proc_root_alias_for_pid(
            Path::new("/proc/thread-self/root"),
            42
        ));
        assert!(!is_forbidden_proc_root_alias_for_pid(
            Path::new("/proc/99/root"),
            42
        ));
        assert_eq!(proc_root_pid(Path::new("/proc/99/root")), Some(99));
        assert_eq!(proc_root_pid(Path::new("/proc/99/root/")), Some(99));
        assert_eq!(proc_root_pid(Path::new("/proc/99/root/etc")), None);

        // Verify `/proc/<pid>/stat` parsing handles spaces/parens in comm and extracts (state, pgrp, starttime).
        let sample = "1234 (my (prog)) S 100 1234 100 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 987654 0 0";
        assert_eq!(
            parse_proc_stat_fields(sample).unwrap(),
            ('S', 1234, 987_654)
        );
    }

    #[test]
    fn b5_signal_verified_process_group_rejects_mismatched_and_dead_pidfd() {
        use std::os::unix::process::CommandExt as _;

        let mut victim = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = victim.id();
        let (pidfd, ticks) = pin_child_identity(pid).unwrap();

        // Wrong start_time_ticks must fail closed without killing victim.
        assert_eq!(
            signal_verified_process_group(
                pid,
                &pidfd,
                ticks.wrapping_add(1),
                crate::protocol::Signal::Kill,
            )
            .unwrap_err(),
            BranchPathError::NotFound
        );
        assert!(victim.try_wait().unwrap().is_none());

        // Non-group-leader child (pgrp != pid) must be rejected.
        let mut non_leader = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let nl_pid = non_leader.id();
        let (nl_pidfd, nl_ticks) = pin_child_identity(nl_pid).unwrap();
        if read_proc_stat_fields(nl_pid).is_ok_and(|(_, pgrp, _)| pgrp != nl_pid) {
            assert_eq!(
                signal_verified_process_group(
                    nl_pid,
                    &nl_pidfd,
                    nl_ticks,
                    crate::protocol::Signal::Kill,
                )
                .unwrap_err(),
                BranchPathError::NotFound
            );
            assert!(non_leader.try_wait().unwrap().is_none());
        }
        let _ = non_leader.kill();
        let _ = non_leader.wait();

        // Valid group leader signal succeeds through pidfd and exits cleanly.
        signal_verified_process_group(pid, &pidfd, ticks, crate::protocol::Signal::Kill).unwrap();
        let _ = victim.wait();

        // Once reaped, re-signaling fails closed with NotFound.
        assert_eq!(
            signal_verified_process_group(pid, &pidfd, ticks, crate::protocol::Signal::Kill)
                .unwrap_err(),
            BranchPathError::NotFound
        );
    }

    #[test]
    fn proc_root_pid_gates_all_structural_and_numeric_bounds() {
        assert_eq!(proc_root_pid(Path::new("/proc/42/root")), Some(42));
        assert_eq!(proc_root_pid(Path::new("/proc/42/root/")), Some(42));
        assert_eq!(proc_root_pid(Path::new("/etc/42/root")), None);
        assert_eq!(proc_root_pid(Path::new("/proc/42/cwd")), None);
        assert_eq!(proc_root_pid(Path::new("/proc/0/root")), None);
        assert_eq!(proc_root_pid(Path::new("/proc/42/root/extra")), None);
        assert_eq!(proc_root_pid(Path::new("proc/42/root")), None);
        assert_eq!(proc_root_pid(Path::new("/proc/abc/root")), None);
        assert_eq!(proc_root_pid(Path::new("/proc/2147483648/root")), None);
    }
}
