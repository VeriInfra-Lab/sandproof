//! Pre-warmed template snapshot fast-create path (`TemplateSnapshotCreate`).
//!
//! Clones a read-only Base Template Snapshot (`base-state.bin`, `base-mem.bin`,
//! `base-rootfs.ext4`) into a fresh sandbox jail via zero-copy XFS
//! `ioctl_ficlone`, preserving `nlink == 1`, `0o400`/`0o600`, and `vm_uid:vm_gid`,
//! and boots via Firecracker `/snapshot/load` with `track_dirty_pages: true`
//! (Firecracker 1.16.1's diff-snapshot tracking flag) so even Cycle 0 Pause
//! runs as a Diff Pause.

use super::super::{
    Runtime, RuntimeError, SnapshotLayout, check_trusted_path, validate_id, validate_socket_path,
};
use super::{
    LoadedRecord, LoadedSnapshotObservation, LoadedSnapshotState, RestoreIntent,
    require_snapshot_version,
    uffd::{MemBackend, SnapshotLoadRequest, advise_lazy_file_backing},
};
use crate::snapshot_store::{FileStamp, clone_template_file, matches_entry};
use rustix::{
    fs::{self, Mode, OFlags},
    process::{Gid, Uid},
};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::File,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub const BASE_STATE_FILE: &str = "base-state.bin";
pub const BASE_MEMORY_FILE: &str = "base-mem.bin";
pub const BASE_ROOTFS_FILE: &str = "base-rootfs.ext4";

const RESTORE_STATE_FILE: &str = "restore-state.bin";
const RESTORE_MEMORY_FILE: &str = "restore-memory.bin";
const ROOTFS_FILE: &str = "rootfs.ext4";
const TEMPLATE_SENTINEL_DIGEST: [u8; 32] = [0x54; 32];

/// Specification for fast-creating a sandbox from a pre-warmed read-only Base
/// Template Snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateSnapshotSpec {
    pub template_dir: PathBuf,
    /// Expected `base-mem.bin` byte size (`0` skips explicit size match).
    pub expected_memory_bytes: u64,
    /// Memory backend for Firecracker `/snapshot/load` (`File` or `Uffd`).
    pub mem_backend: MemBackend,
    /// Enables Firecracker 1.16.1 dirty-page tracking (`enable_diff_snapshots`
    /// equivalent) so Cycle 0 Pause runs as an incremental Diff Pause.
    pub track_dirty_pages: bool,
    /// Whether `/snapshot/load` should immediately resume the loaded vCPUs.
    pub resume_vm: bool,
    /// Optional post-load `PATCH /balloon` target (MiB) if template has balloon.
    pub balloon_amount_mib: Option<u32>,
    /// API timeout for `/snapshot/load`.
    pub timeout: Duration,
}

impl TemplateSnapshotSpec {
    /// Default Cycle-0-Diff-capable `File` backend template specification.
    #[must_use]
    pub fn for_fast_create(
        template_dir: impl Into<PathBuf>,
        memory_mib: u32,
        timeout: Duration,
    ) -> Self {
        Self {
            template_dir: template_dir.into(),
            expected_memory_bytes: u64::from(memory_mib).saturating_mul(1_048_576),
            mem_backend: MemBackend::default_restore_file(),
            track_dirty_pages: true,
            resume_vm: false,
            balloon_amount_mib: None,
            timeout,
        }
    }
}

/// Verified zero-copy cloned template artifacts staged inside the sandbox jail.
#[derive(Debug)]
pub struct StagedTemplateFiles {
    pub backing_dir: File,
    #[allow(dead_code)]
    pub state_stamp: FileStamp,
    #[allow(dead_code)]
    pub memory_stamp: FileStamp,
    #[allow(dead_code)]
    pub disk_stamp: FileStamp,
    pub state_bytes: u64,
    pub memory_bytes: u64,
    pub disk_bytes: u64,
    #[allow(dead_code)]
    pub clone_elapsed: Duration,
}

/// Builder/executor for the `TemplateSnapshotCreate` fast path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateSnapshotCreate {
    spec: TemplateSnapshotSpec,
}

impl TemplateSnapshotCreate {
    /// Validate and wrap a [`TemplateSnapshotSpec`].
    ///
    /// # Errors
    /// Returns [`RuntimeError::InvalidConfiguration`] if `timeout` is out of
    /// bounds or `mem_backend` fails validation.
    pub fn new(spec: TemplateSnapshotSpec) -> Result<Self, RuntimeError> {
        if spec.timeout < Duration::from_secs(1) || spec.timeout > Duration::from_mins(5) {
            return Err(RuntimeError::InvalidConfiguration(
                "template snapshot load timeout out of range",
            ));
        }
        spec.mem_backend.validate()?;
        Ok(Self { spec })
    }

    /// Build the Firecracker 1.16.1 `PUT /snapshot/load` request payload.
    ///
    /// Note: Firecracker 1.16.1 `SnapshotLoadParams` uses `track_dirty_pages`
    /// (the v1.16+ replacement for `enable_diff_snapshots`) to enable dirty
    /// page logging so Cycle 0 Pause runs as a Diff Pause.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if request validation fails.
    pub fn build_load_request(&self) -> Result<SnapshotLoadRequest, RuntimeError> {
        SnapshotLoadRequest::new(
            format!("/restore/{RESTORE_STATE_FILE}"),
            self.spec.mem_backend.clone(),
            self.spec.track_dirty_pages,
            self.spec.resume_vm,
        )
    }

    /// Access the validated specification.
    #[must_use]
    #[allow(dead_code)]
    pub const fn spec(&self) -> &TemplateSnapshotSpec {
        &self.spec
    }
}

fn invalid(message: &'static str) -> RuntimeError {
    RuntimeError::IdentityMismatch(message)
}

fn open_verified_template_file(
    template_dir: &File,
    name: &str,
    expected_owner: u32,
) -> Result<(File, FileStamp), RuntimeError> {
    let file = File::from(
        fs::openat(
            template_dir,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(std::io::Error::from)?,
    );
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.len() == 0
        || metadata.uid() != expected_owner
        || metadata.mode() & 0o022 != 0
    {
        return Err(invalid(
            "base template artifact must be a read-only regular file with nlink == 1",
        ));
    }
    matches_entry(template_dir, OsStr::new(name), &file)?;
    let stamp = FileStamp::from_metadata(&metadata);
    Ok((file, stamp))
}

#[derive(Clone, Copy)]
struct JailOwner {
    user: u32,
    group: u32,
}

fn clone_into_jail(
    source: &File,
    destination_dir: &File,
    destination_name: &str,
    owner: JailOwner,
    mode: u32,
    lazy_random_advise: bool,
) -> Result<(File, FileStamp, u64), RuntimeError> {
    let destination = File::from(
        fs::openat(
            destination_dir,
            destination_name,
            OFlags::CREATE | OFlags::EXCL | OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(std::io::Error::from)?,
    );
    clone_template_file(source, &destination)?;
    fs::fchown(
        &destination,
        Some(Uid::from_raw(owner.user)),
        Some(Gid::from_raw(owner.group)),
    )
    .map_err(std::io::Error::from)?;
    destination.set_permissions(std::fs::Permissions::from_mode(mode))?;
    if lazy_random_advise {
        advise_lazy_file_backing(&destination)?;
    }
    matches_entry(destination_dir, OsStr::new(destination_name), &destination)?;
    let metadata = destination.metadata()?;
    if metadata.nlink() != 1
        || metadata.uid() != owner.user
        || metadata.gid() != owner.group
        || metadata.mode() & 0o777 != mode
    {
        return Err(invalid(
            "cloned template destination identity, links, or permissions differ",
        ));
    }
    let len = metadata.len();
    let stamp = FileStamp::from_metadata(&metadata);
    Ok((destination, stamp, len))
}

/// Zero-copy XFS `ioctl_ficlone` staging of `base-state.bin`, `base-mem.bin`,
/// and `base-rootfs.ext4` into `jail_root/restore/` and `jail_root/rootfs.ext4`.
///
/// # Errors
/// Returns [`RuntimeError`] if template verification fails, source files are
/// writable/symlinks/hardlinked, or `ioctl_ficlone` is unsupported/fails.
#[allow(clippy::too_many_arguments)]
pub(crate) fn stage_template_snapshot_files(
    template_dir_path: &Path,
    jail_root: &File,
    layout: Option<&SnapshotLayout>,
    expected_template_owner: u32,
    expected_memory_bytes: u64,
    target_user: u32,
    target_group: u32,
    use_file_backend: bool,
) -> Result<StagedTemplateFiles, RuntimeError> {
    let owner = JailOwner {
        user: target_user,
        group: target_group,
    };
    let start = Instant::now();
    let template_dir = File::from(
        fs::open(
            template_dir_path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(std::io::Error::from)?,
    );
    let dir_meta = template_dir.metadata()?;
    if !dir_meta.is_dir()
        || dir_meta.uid() != expected_template_owner
        || dir_meta.mode() & 0o022 != 0
    {
        return Err(invalid(
            "base template directory must be read-only and owned by trusted owner",
        ));
    }

    let (base_state, base_state_stamp) =
        open_verified_template_file(&template_dir, BASE_STATE_FILE, expected_template_owner)?;
    let (base_mem, base_mem_stamp) =
        open_verified_template_file(&template_dir, BASE_MEMORY_FILE, expected_template_owner)?;
    let (base_rootfs, base_rootfs_stamp) =
        open_verified_template_file(&template_dir, BASE_ROOTFS_FILE, expected_template_owner)?;

    if expected_memory_bytes > 0 && base_mem.metadata()?.len() != expected_memory_bytes {
        return Err(invalid(
            "base-mem.bin length differs from configured VM memory_mib",
        ));
    }

    fs::mkdirat(jail_root, "restore", Mode::RWXU).map_err(std::io::Error::from)?;
    let backing_dir = File::from(
        fs::openat(
            jail_root,
            "restore",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(std::io::Error::from)?,
    );
    if let Some(layout) = layout {
        layout.assign_new_capture_project(&backing_dir)?;
    }

    let (state_file, state_stamp, state_bytes) = clone_into_jail(
        &base_state,
        &backing_dir,
        RESTORE_STATE_FILE,
        owner,
        0o400,
        false,
    )?;
    let (memory_file, memory_stamp, memory_bytes) = clone_into_jail(
        &base_mem,
        &backing_dir,
        RESTORE_MEMORY_FILE,
        owner,
        0o400,
        use_file_backend,
    )?;
    let (disk_file, disk_stamp, disk_bytes) =
        clone_into_jail(&base_rootfs, jail_root, ROOTFS_FILE, owner, 0o600, false)?;

    fs::fchown(
        &backing_dir,
        Some(Uid::from_raw(owner.user)),
        Some(Gid::from_raw(owner.group)),
    )
    .map_err(std::io::Error::from)?;
    backing_dir.set_permissions(std::fs::Permissions::from_mode(0o500))?;
    // Sync the staged directory metadata once; the ephemeral sandbox jail is
    // discardable on crash before `/snapshot/load` completes.
    drop((state_file, memory_file, disk_file));
    super::sync_restore_staging(jail_root, &backing_dir)?;

    if FileStamp::from_metadata(&base_state.metadata()?) != base_state_stamp
        || FileStamp::from_metadata(&base_mem.metadata()?) != base_mem_stamp
        || FileStamp::from_metadata(&base_rootfs.metadata()?) != base_rootfs_stamp
    {
        return Err(invalid(
            "base template files mutated during FICLONE staging",
        ));
    }

    Ok(StagedTemplateFiles {
        backing_dir,
        state_stamp,
        memory_stamp,
        disk_stamp,
        state_bytes,
        memory_bytes,
        disk_bytes,
        clone_elapsed: start.elapsed(),
    })
}

fn template_binding_digest(template_dir: &Path, staged: &StagedTemplateFiles) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(template_dir.as_os_str().as_encoded_bytes());
    hasher.update(staged.state_bytes.to_le_bytes());
    hasher.update(staged.memory_bytes.to_le_bytes());
    hasher.update(staged.disk_bytes.to_le_bytes());
    hasher.finalize().into()
}

impl Runtime {
    /// Fast-create a sandbox from a pre-warmed read-only Base Template Snapshot
    /// (`base-state.bin`, `base-mem.bin`, `base-rootfs.ext4`) using zero-copy
    /// XFS `ioctl_ficlone` and Firecracker `/snapshot/load`.
    ///
    /// When `track_dirty_pages` is `true`, even the sandbox's very first Pause
    /// (Cycle 0) is tracked via [`RestoreIntent`] + [`LoadedRecord`] so
    /// `snapshot_diff` captures Cycle 0 as an incremental Diff Pause.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if validation, cloning, jail launch, or
    /// `/snapshot/load` fails.
    pub fn create_from_template_snapshot(
        &self,
        id: &str,
        template_dir: &Path,
        layout: Option<&SnapshotLayout>,
        track_dirty_pages: bool,
        resume_vm: bool,
        timeout: Duration,
    ) -> Result<LoadedSnapshotObservation, RuntimeError> {
        let mut spec =
            TemplateSnapshotSpec::for_fast_create(template_dir, self.config.memory_mib, timeout);
        spec.track_dirty_pages = track_dirty_pages;
        spec.resume_vm = resume_vm;
        self.create_from_template_snapshot_with_spec(id, &spec, layout)
    }

    /// Fast-create a sandbox from a Base Template Snapshot using a host
    /// `userfaultfd` pager listening on `uffd_uds_path` inside the jail chroot.
    ///
    /// `prepare_uffd` receives `(jail_root, restore_memory_path)` after private
    /// XFS `ficlone` staging and sync, right before `PUT /snapshot/load`.
    /// # Errors
    /// Returns [`RuntimeError`] if validation, cloning, UFFD setup, or load fails.
    #[allow(clippy::too_many_arguments)]
    pub fn create_from_template_snapshot_with_uffd(
        &self,
        id: &str,
        template_dir: &Path,
        layout: Option<&SnapshotLayout>,
        uffd_uds_path: &str,
        track_dirty_pages: bool,
        resume_vm: bool,
        timeout: Duration,
        prepare_uffd: impl FnOnce(&Path, &Path) -> Result<(), RuntimeError>,
    ) -> Result<LoadedSnapshotObservation, RuntimeError> {
        let mut spec =
            TemplateSnapshotSpec::for_fast_create(template_dir, self.config.memory_mib, timeout);
        spec.mem_backend = MemBackend::Uffd {
            uds_path: uffd_uds_path.to_owned(),
        };
        spec.track_dirty_pages = track_dirty_pages;
        spec.resume_vm = resume_vm;
        self.create_from_template_snapshot_inner(id, &spec, layout, prepare_uffd)
    }

    pub(crate) fn create_from_template_snapshot_with_spec(
        &self,
        id: &str,
        spec: &TemplateSnapshotSpec,
        layout: Option<&SnapshotLayout>,
    ) -> Result<LoadedSnapshotObservation, RuntimeError> {
        self.create_from_template_snapshot_inner(id, spec, layout, |_, _| Ok(()))
    }

    fn load_and_activate_template_snapshot(
        &self,
        id: &str,
        creator: &TemplateSnapshotCreate,
        spec: &TemplateSnapshotSpec,
        prepare_uffd: impl FnOnce(&Path, &Path) -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        let jail_root_path = self.root_path(id);
        prepare_uffd(
            &jail_root_path,
            &jail_root_path.join("restore").join(RESTORE_MEMORY_FILE),
        )?;
        self.require_launch_jail(id, 0)?;
        if spec.track_dirty_pages {
            require_snapshot_version(&self.api(id, "GET", "/version", None)?)?;
        }
        let defer_resume_for_mmds = spec.resume_vm && self.config.access_token_hash.is_some();
        let mut load_request = creator.build_load_request()?;
        if defer_resume_for_mmds {
            load_request.resume_vm = false;
        }
        let load_bytes = load_request.to_json_bytes()?;
        self.api_with_timeout(id, "PUT", "/snapshot/load", Some(&load_bytes), spec.timeout)?;

        if defer_resume_for_mmds {
            self.configure_access_metadata(id)?;
        }
        if let Some(balloon_mib) = spec.balloon_amount_mib {
            self.patch_balloon(id, balloon_mib)?;
        }
        if defer_resume_for_mmds {
            self.api(
                id,
                "PATCH",
                "/vm",
                Some(&serde_json::to_vec(
                    &serde_json::json!({"state":"Resumed"}),
                )?),
            )?;
        }
        Ok(())
    }

    fn create_from_template_snapshot_inner(
        &self,
        id: &str,
        spec: &TemplateSnapshotSpec,
        layout: Option<&SnapshotLayout>,
        prepare_uffd: impl FnOnce(&Path, &Path) -> Result<(), RuntimeError>,
    ) -> Result<LoadedSnapshotObservation, RuntimeError> {
        let creator = TemplateSnapshotCreate::new(spec.clone())?;
        validate_id(id)?;
        self.validate_network_id(id)?;
        validate_socket_path(&self.socket_path(id))?;
        if let Some(layout) = layout {
            layout.store_for_runtime(&self.config.chroot_base)?;
        }
        check_trusted_path(&self.config.kernel)?;
        check_trusted_path(&spec.template_dir)?;

        let claim = self.claim_resource(id)?;
        self.reserve_jail(id, 0)?;
        self.prepare_cgroup(id)?;
        if self.config.private_netns.is_some() {
            self.prepare_private_network(id, &claim)?;
        }
        let _gate = self.acquire_helper_gate()?;
        let record = self.spawn_jailer(id, &claim)?;
        self.wait_api_socket(id, record.pid)?;
        self.require_launch_jail(id, 0)?;

        let root = File::from(
            fs::open(
                self.root_path(id).as_path(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(std::io::Error::from)?,
        );
        self.stage_restore_kernel(id, &root, false)?;
        let staged = stage_template_snapshot_files(
            &spec.template_dir,
            &root,
            layout,
            0,
            spec.expected_memory_bytes,
            self.config.vm_uid,
            self.config.vm_gid,
            matches!(spec.mem_backend, MemBackend::File { .. }),
        )?;
        let diff_parent = if spec.track_dirty_pages {
            Some(self.restored_memory_backing(&staged.backing_dir)?)
        } else {
            None
        };

        self.load_and_activate_template_snapshot(id, &creator, spec, prepare_uffd)?;

        let work_sha256 = template_binding_digest(&spec.template_dir, &staged);
        let intent = RestoreIntent {
            version: 1,
            resource_id: id.into(),
            config: self.config.clone(),
            directory_key: TEMPLATE_SENTINEL_DIGEST,
            manifest_sha256: TEMPLATE_SENTINEL_DIGEST,
            work_sha256,
            protected_boot_plan: None,
            track_dirty_pages: spec.track_dirty_pages,
        };
        self.write_new_record(&claim.join("restore-intent.json"), &intent)?;
        if let Some((memory, stamp)) = &diff_parent {
            matches_entry(&root, OsStr::new("restore"), &staged.backing_dir)?;
            matches_entry(&staged.backing_dir, OsStr::new(RESTORE_MEMORY_FILE), memory)?;
            if FileStamp::from_metadata(&memory.metadata()?) != *stamp {
                return Err(invalid(
                    "dirty template backing changed during snapshot load",
                ));
            }
        }
        let observed = self.observe_loaded_snapshot(id, TEMPLATE_SENTINEL_DIGEST, work_sha256)?;
        let expected_state = if spec.resume_vm {
            LoadedSnapshotState::Running
        } else {
            LoadedSnapshotState::Paused
        };
        if observed.state != expected_state {
            return Err(invalid(
                "template snapshot load left candidate in unexpected state",
            ));
        }
        let loaded = LoadedRecord {
            intent_sha256: intent.digest()?,
            process: observed.process.clone(),
            diff_parent: diff_parent.map(|(_, stamp)| stamp),
        };
        self.write_new_record(&claim.join("restore-loaded.json"), &loaded)?;
        Ok(observed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn create_sparse_template_file(dir: &Path, name: &str, len: u64, head: &[u8], mode: u32) {
        let path = dir.join(name);
        let mut file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.write_all(head).unwrap();
        if len > head.len() as u64 {
            file.set_len(len).unwrap();
        }
        file.sync_all().unwrap();
        file.set_permissions(std::fs::Permissions::from_mode(mode))
            .unwrap();
    }

    #[test]
    fn template_snapshot_create_builds_diff_capable_load_request_for_file_and_uffd() {
        let mut spec = TemplateSnapshotSpec::for_fast_create(
            "/var/lib/sandproof/templates/python-3.12",
            2048,
            Duration::from_secs(10),
        );
        let creator = TemplateSnapshotCreate::new(spec.clone()).unwrap();
        let req = creator
            .build_load_request()
            .unwrap()
            .to_json_value()
            .unwrap();
        assert_eq!(req["snapshot_path"], "/restore/restore-state.bin");
        assert_eq!(req["mem_backend"]["backend_type"], "File");
        assert_eq!(
            req["mem_backend"]["backend_path"],
            "/restore/restore-memory.bin"
        );
        assert_eq!(req["track_dirty_pages"], true);
        assert_eq!(req["resume_vm"], false);
        assert_eq!(req["network_overrides"], serde_json::json!([]));
        assert_eq!(req["clock_realtime"], false);

        spec.mem_backend = MemBackend::Uffd {
            uds_path: "/restore/uffd.sock".into(),
        };
        spec.resume_vm = true;
        let uffd_req = TemplateSnapshotCreate::new(spec)
            .unwrap()
            .build_load_request()
            .unwrap()
            .to_json_value()
            .unwrap();
        assert_eq!(uffd_req["mem_backend"]["backend_type"], "Uffd");
        assert_eq!(
            uffd_req["mem_backend"]["backend_path"],
            "/restore/uffd.sock"
        );
        assert_eq!(uffd_req["track_dirty_pages"], true);
        assert_eq!(uffd_req["resume_vm"], true);
    }

    #[test]
    fn xfs_ficlone_template_staging_preserves_security_invariants_and_benchmark() {
        let root_tmp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root_tmp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let template_dir = root_tmp.path().join("template");
        let jail_dir = root_tmp.path().join("jail");
        std::fs::create_dir(&template_dir).unwrap();
        std::fs::create_dir(&jail_dir).unwrap();

        // 2 GiB sparse base-mem.bin + 2 GiB sparse base-rootfs.ext4 + 4 MiB state
        let mem_bytes: u64 = 2 * 1024 * 1024 * 1024;
        let disk_bytes: u64 = 2 * 1024 * 1024 * 1024;
        create_sparse_template_file(
            &template_dir,
            BASE_STATE_FILE,
            4 * 1024 * 1024,
            b"FCSTATE",
            0o444,
        );
        create_sparse_template_file(&template_dir, BASE_MEMORY_FILE, mem_bytes, b"FCMEM", 0o444);
        create_sparse_template_file(&template_dir, BASE_ROOTFS_FILE, disk_bytes, b"EXT4", 0o444);
        std::fs::set_permissions(&template_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

        let uid = rustix::process::geteuid().as_raw();
        let gid = rustix::process::getegid().as_raw();
        let jail_root = File::open(&jail_dir).unwrap();

        let staged = stage_template_snapshot_files(
            &template_dir,
            &jail_root,
            None,
            uid,
            mem_bytes,
            uid,
            gid,
            true,
        )
        .unwrap();
        eprintln!(
            "template_create xfs ficlone 2GiB+2GiB+4MiB staging elapsed: {:?}",
            staged.clone_elapsed
        );
        assert!(
            staged.clone_elapsed < Duration::from_secs(2),
            "expected <2s zero-copy ficlone staging (vs >40s full copy), got {:?}",
            staged.clone_elapsed
        );

        let state_meta =
            std::fs::symlink_metadata(jail_dir.join("restore/restore-state.bin")).unwrap();
        let mem_meta =
            std::fs::symlink_metadata(jail_dir.join("restore/restore-memory.bin")).unwrap();
        let disk_meta = std::fs::symlink_metadata(jail_dir.join("rootfs.ext4")).unwrap();
        let restore_dir_meta = std::fs::symlink_metadata(jail_dir.join("restore")).unwrap();

        assert_eq!(state_meta.nlink(), 1);
        assert_eq!(mem_meta.nlink(), 1);
        assert_eq!(disk_meta.nlink(), 1);
        assert_eq!(state_meta.mode() & 0o777, 0o400);
        assert_eq!(mem_meta.mode() & 0o777, 0o400);
        assert_eq!(disk_meta.mode() & 0o777, 0o600);
        assert_eq!(restore_dir_meta.mode() & 0o777, 0o500);
        assert_eq!(state_meta.uid(), uid);
        assert_eq!(mem_meta.gid(), gid);
        assert_eq!(mem_meta.len(), mem_bytes);
        assert_eq!(disk_meta.len(), disk_bytes);

        // Verify independent inodes (CoW separation).
        let base_mem_meta = std::fs::symlink_metadata(template_dir.join(BASE_MEMORY_FILE)).unwrap();
        assert_ne!(mem_meta.ino(), base_mem_meta.ino());
        assert_eq!(staged.memory_stamp, FileStamp::from_metadata(&mem_meta));

        // Ensure writable template directory is refused.
        std::fs::set_permissions(&template_dir, std::fs::Permissions::from_mode(0o775)).unwrap();
        let jail_dir2 = root_tmp.path().join("jail2");
        std::fs::create_dir(&jail_dir2).unwrap();
        let jail_root2 = File::open(&jail_dir2).unwrap();
        assert!(
            stage_template_snapshot_files(
                &template_dir,
                &jail_root2,
                None,
                uid,
                mem_bytes,
                uid,
                gid,
                true,
            )
            .is_err()
        );
    }
}
