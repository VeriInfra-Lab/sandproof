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
    #[allow(dead_code)]
    pub state_bytes: u64,
    #[allow(dead_code)]
    pub memory_bytes: u64,
    #[allow(dead_code)]
    pub disk_bytes: u64,
    #[allow(dead_code)]
    pub clone_elapsed: Duration,
}

/// Linear lifecycle phase of `execute_template_restore_flow`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TemplateRestorePhase {
    Init,
    IntentPersisted,
    Staged,
    LoadedPaused,
    DiffParentVerified,
    LoadedPersisted,
    Activated,
}

/// Step events driving [`advance_template_restore`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TemplateRestoreEvent {
    PersistIntent,
    StageAndLaunch,
    LoadPaused,
    VerifyDiffParent,
    PersistLoaded,
    Activate,
}

/// Monotone rank `0..=6` for [`TemplateRestorePhase`].
pub(crate) fn template_restore_phase_rank(phase: TemplateRestorePhase) -> u8 {
    match phase {
        TemplateRestorePhase::Init => 0,
        TemplateRestorePhase::IntentPersisted => 1,
        TemplateRestorePhase::Staged => 2,
        TemplateRestorePhase::LoadedPaused => 3,
        TemplateRestorePhase::DiffParentVerified => 4,
        TemplateRestorePhase::LoadedPersisted => 5,
        TemplateRestorePhase::Activated => 6,
    }
}

fn step_template_restore(
    phase: TemplateRestorePhase,
    event: TemplateRestoreEvent,
    message: &'static str,
) -> Result<TemplateRestorePhase, RuntimeError> {
    let next = advance_template_restore(phase, event).ok_or(invalid(message))?;
    if template_restore_phase_rank(next) <= template_restore_phase_rank(phase) {
        return Err(invalid(message));
    }
    Ok(next)
}

/// Pure validation gate for [`TemplateSnapshotCreate::new`]:
/// enforces `[1s, 300s]` timeout bounds and forbids `track_dirty_pages` on `Uffd`.
pub(crate) fn validate_template_spec(
    timeout_secs: u64,
    timeout_nanos: u32,
    track_dirty_pages: bool,
    is_uffd: bool,
) -> bool {
    super::restore_timeout_valid(timeout_secs, timeout_nanos) && !(track_dirty_pages && is_uffd)
}

/// Pure strict linear transition table for `execute_template_restore_flow`.
/// Rejects any skipped step, duplicate event, or backward transition.
pub(crate) fn advance_template_restore(
    phase: TemplateRestorePhase,
    event: TemplateRestoreEvent,
) -> Option<TemplateRestorePhase> {
    match (phase, event) {
        (TemplateRestorePhase::Init, TemplateRestoreEvent::PersistIntent) => {
            Some(TemplateRestorePhase::IntentPersisted)
        }
        (TemplateRestorePhase::IntentPersisted, TemplateRestoreEvent::StageAndLaunch) => {
            Some(TemplateRestorePhase::Staged)
        }
        (TemplateRestorePhase::Staged, TemplateRestoreEvent::LoadPaused) => {
            Some(TemplateRestorePhase::LoadedPaused)
        }
        (TemplateRestorePhase::LoadedPaused, TemplateRestoreEvent::VerifyDiffParent) => {
            Some(TemplateRestorePhase::DiffParentVerified)
        }
        (TemplateRestorePhase::DiffParentVerified, TemplateRestoreEvent::PersistLoaded) => {
            Some(TemplateRestorePhase::LoadedPersisted)
        }
        (TemplateRestorePhase::LoadedPersisted, TemplateRestoreEvent::Activate) => {
            Some(TemplateRestorePhase::Activated)
        }
        _ => None,
    }
}

/// Pure pre-activation gate enforced strictly before `PATCH /vm {"state":"Resumed"}`.
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn permits_template_activate(
    phase: TemplateRestorePhase,
    loaded_is_paused: bool,
    diff_parent_ok: bool,
    loaded_persisted: bool,
    want_resume: bool,
) -> bool {
    matches!(phase, TemplateRestorePhase::LoadedPersisted)
        && loaded_is_paused
        && diff_parent_ok
        && loaded_persisted
        && want_resume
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
        let is_uffd = matches!(spec.mem_backend, MemBackend::Uffd { .. });
        if !validate_template_spec(
            spec.timeout.as_secs(),
            spec.timeout.subsec_nanos(),
            spec.track_dirty_pages,
            is_uffd,
        ) {
            if !super::restore_timeout_valid(spec.timeout.as_secs(), spec.timeout.subsec_nanos()) {
                return Err(RuntimeError::InvalidConfiguration(
                    "template snapshot load timeout out of range",
                ));
            }
            return Err(RuntimeError::InvalidConfiguration(
                "UFFD memory backend does not support dirty-page diff tracking",
            ));
        }
        spec.mem_backend.validate()?;
        Ok(Self { spec })
    }

    /// Build the Firecracker 1.16.1 `PUT /snapshot/load` request payload.
    ///
    /// Note: Firecracker 1.16.1 `SnapshotLoadParams` uses `track_dirty_pages`
    /// (the v1.16+ replacement for `enable_diff_snapshots`) to enable dirty
    /// page logging so Cycle 0 Pause runs as a Diff Pause. Load requests always
    /// keep `resume_vm = false` so `restore-loaded.json` and `diff_parent` are
    /// verified while `Paused` before any `PATCH /vm` resume.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if request validation fails.
    pub fn build_load_request(&self) -> Result<SnapshotLoadRequest, RuntimeError> {
        let request = SnapshotLoadRequest::new(
            format!("/restore/{RESTORE_STATE_FILE}"),
            self.spec.mem_backend.clone(),
            self.spec.track_dirty_pages,
            false,
        )?;
        if !super::load_request_paused_only(
            request.resume_vm,
            request.clock_realtime,
            request.network_overrides.is_empty(),
        ) {
            return Err(invalid(
                "template snapshot load must remain paused without network remap",
            ));
        }
        Ok(request)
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
) -> Result<(File, FileStamp, u64), RuntimeError> {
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
    let len = metadata.len();
    let stamp = FileStamp::from_metadata(&metadata);
    Ok((file, stamp, len))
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

struct VerifiedTemplateSource {
    base_state: File,
    base_mem: File,
    base_rootfs: File,
    base_state_stamp: FileStamp,
    base_mem_stamp: FileStamp,
    base_rootfs_stamp: FileStamp,
    state_bytes: u64,
    memory_bytes: u64,
    disk_bytes: u64,
}

fn open_verified_template_bundle(
    template_dir_path: &Path,
    expected_template_owner: u32,
    expected_memory_bytes: u64,
) -> Result<VerifiedTemplateSource, RuntimeError> {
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

    let (base_state, base_state_stamp, state_bytes) =
        open_verified_template_file(&template_dir, BASE_STATE_FILE, expected_template_owner)?;
    let (base_mem, base_mem_stamp, memory_bytes) =
        open_verified_template_file(&template_dir, BASE_MEMORY_FILE, expected_template_owner)?;
    let (base_rootfs, base_rootfs_stamp, disk_bytes) =
        open_verified_template_file(&template_dir, BASE_ROOTFS_FILE, expected_template_owner)?;

    if expected_memory_bytes > 0 && memory_bytes != expected_memory_bytes {
        return Err(invalid(
            "base-mem.bin length differs from configured VM memory_mib",
        ));
    }
    Ok(VerifiedTemplateSource {
        base_state,
        base_mem,
        base_rootfs,
        base_state_stamp,
        base_mem_stamp,
        base_rootfs_stamp,
        state_bytes,
        memory_bytes,
        disk_bytes,
    })
}

#[allow(clippy::too_many_arguments)]
fn stage_verified_template_files(
    source: &VerifiedTemplateSource,
    jail_root: &File,
    layout: Option<&SnapshotLayout>,
    target_user: u32,
    target_group: u32,
    use_file_backend: bool,
    start: Instant,
) -> Result<StagedTemplateFiles, RuntimeError> {
    let owner = JailOwner {
        user: target_user,
        group: target_group,
    };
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
        &source.base_state,
        &backing_dir,
        RESTORE_STATE_FILE,
        owner,
        0o400,
        false,
    )?;
    let (memory_file, memory_stamp, memory_bytes) = clone_into_jail(
        &source.base_mem,
        &backing_dir,
        RESTORE_MEMORY_FILE,
        owner,
        0o400,
        use_file_backend,
    )?;
    let (disk_file, disk_stamp, disk_bytes) = clone_into_jail(
        &source.base_rootfs,
        jail_root,
        ROOTFS_FILE,
        owner,
        0o600,
        false,
    )?;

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

    if FileStamp::from_metadata(&source.base_state.metadata()?) != source.base_state_stamp
        || FileStamp::from_metadata(&source.base_mem.metadata()?) != source.base_mem_stamp
        || FileStamp::from_metadata(&source.base_rootfs.metadata()?) != source.base_rootfs_stamp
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

/// Zero-copy XFS `ioctl_ficlone` staging of `base-state.bin`, `base-mem.bin`,
/// and `base-rootfs.ext4` into `jail_root/restore/` and `jail_root/rootfs.ext4`.
///
/// # Errors
/// Returns [`RuntimeError`] if template verification fails, source files are
/// writable/symlinks/hardlinked, or `ioctl_ficlone` is unsupported/fails.
#[cfg(test)]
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
    let start = Instant::now();
    let source = open_verified_template_bundle(
        template_dir_path,
        expected_template_owner,
        expected_memory_bytes,
    )?;
    stage_verified_template_files(
        &source,
        jail_root,
        layout,
        target_user,
        target_group,
        use_file_backend,
        start,
    )
}

fn template_binding_digest_from_lengths(
    template_dir: &Path,
    state_bytes: u64,
    memory_bytes: u64,
    disk_bytes: u64,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(template_dir.as_os_str().as_encoded_bytes());
    hasher.update(state_bytes.to_le_bytes());
    hasher.update(memory_bytes.to_le_bytes());
    hasher.update(disk_bytes.to_le_bytes());
    hasher.finalize().into()
}

struct StagedDiffParent {
    root: File,
    backing_dir: File,
    memory: File,
    stamp: FileStamp,
}

enum StagedLaunchOutcome {
    NoDiffParent,
    #[cfg(test)]
    WithStamp(FileStamp),
    WithFiles(StagedDiffParent),
}

impl StagedLaunchOutcome {
    fn stamp(&self) -> Option<FileStamp> {
        match self {
            Self::NoDiffParent => None,
            #[cfg(test)]
            Self::WithStamp(stamp) => Some(stamp.clone()),
            Self::WithFiles(parent) => Some(parent.stamp.clone()),
        }
    }
}

type ApiExchangeFn<'a> =
    &'a mut dyn FnMut(&str, &str, Option<&[u8]>, Duration) -> Result<Vec<u8>, RuntimeError>;

struct TemplateRestoreHooks<'a> {
    persist_intent: &'a mut dyn FnMut(&RestoreIntent) -> Result<(), RuntimeError>,
    launch_and_stage: &'a mut dyn FnMut() -> Result<StagedLaunchOutcome, RuntimeError>,
    verify_diff_parent: &'a mut dyn FnMut(&StagedLaunchOutcome) -> Result<(), RuntimeError>,
    api_call: ApiExchangeFn<'a>,
    observe_loaded: &'a mut dyn FnMut() -> Result<LoadedSnapshotObservation, RuntimeError>,
    persist_loaded: &'a mut dyn FnMut(&LoadedRecord) -> Result<(), RuntimeError>,
    patch_balloon: &'a mut dyn FnMut(u32) -> Result<(), RuntimeError>,
    configure_mmds: &'a mut dyn FnMut() -> Result<(), RuntimeError>,
}

fn activate_template_restore(
    phase: TemplateRestorePhase,
    has_mmds: bool,
    paused: &LoadedSnapshotObservation,
    hooks: TemplateRestoreHooks<'_>,
) -> Result<LoadedSnapshotObservation, RuntimeError> {
    if has_mmds {
        (hooks.configure_mmds)()?;
    }
    let api_call = hooks.api_call;
    let observe_loaded = hooks.observe_loaded;
    let activated = super::activate_same_loaded_candidate(
        paused,
        &paused.process,
        || {
            api_call(
                "PATCH",
                "/vm",
                Some(&serde_json::to_vec(
                    &serde_json::json!({"state":"Resumed"}),
                )?),
                Duration::from_secs(2),
            )?;
            Ok(())
        },
        observe_loaded,
    )?;
    let final_phase = step_template_restore(
        phase,
        TemplateRestoreEvent::Activate,
        "template snapshot activation transition out of order",
    )?;
    if !matches!(final_phase, TemplateRestorePhase::Activated) {
        return Err(invalid("template restore did not reach Activated phase"));
    }
    Ok(activated)
}

fn execute_template_restore_flow(
    creator: &TemplateSnapshotCreate,
    spec: &TemplateSnapshotSpec,
    intent: &RestoreIntent,
    has_mmds: bool,
    hooks: TemplateRestoreHooks<'_>,
) -> Result<LoadedSnapshotObservation, RuntimeError> {
    let mut phase = TemplateRestorePhase::Init;

    // Persist restore-intent.json BEFORE VM launch so crash recovery always sees
    // the exact template binding and track_dirty_pages configuration.
    (hooks.persist_intent)(intent)?;
    phase = step_template_restore(
        phase,
        TemplateRestoreEvent::PersistIntent,
        "template restore intent must precede staging",
    )?;

    let staged_outcome = (hooks.launch_and_stage)()?;
    phase = step_template_restore(
        phase,
        TemplateRestoreEvent::StageAndLaunch,
        "template restore staging must precede snapshot load",
    )?;

    if spec.track_dirty_pages {
        require_snapshot_version(&(hooks.api_call)(
            "GET",
            "/version",
            None,
            Duration::from_secs(2),
        )?)?;
    }
    let load_request = creator.build_load_request()?;
    let load_bytes = load_request.to_json_bytes()?;
    (hooks.api_call)("PUT", "/snapshot/load", Some(&load_bytes), spec.timeout)?;
    phase = step_template_restore(
        phase,
        TemplateRestoreEvent::LoadPaused,
        "template snapshot load out of order",
    )?;

    let verify_result = (hooks.verify_diff_parent)(&staged_outcome);
    let diff_parent_ok = verify_result.is_ok();
    verify_result?;
    phase = step_template_restore(
        phase,
        TemplateRestoreEvent::VerifyDiffParent,
        "template diff parent verification out of order",
    )?;

    let paused = (hooks.observe_loaded)()?;
    let loaded_is_paused = paused.state == LoadedSnapshotState::Paused;
    if !loaded_is_paused {
        return Err(invalid(
            "template snapshot load left candidate in unexpected state",
        ));
    }

    // Persist restore-loaded.json and verify diff_parent while still Paused,
    // strictly before any PATCH /vm {"state":"Resumed"}.
    let loaded = LoadedRecord {
        intent_sha256: intent.digest()?,
        process: paused.process.clone(),
        diff_parent: staged_outcome.stamp(),
    };
    let persist_result = (hooks.persist_loaded)(&loaded);
    let loaded_persisted = persist_result.is_ok();
    persist_result?;
    phase = step_template_restore(
        phase,
        TemplateRestoreEvent::PersistLoaded,
        "template loaded record persistence out of order",
    )?;

    if let Some(balloon_mib) = spec.balloon_amount_mib {
        (hooks.patch_balloon)(balloon_mib)?;
    }
    if !spec.resume_vm {
        return Ok(paused);
    }
    if !permits_template_activate(
        phase,
        loaded_is_paused,
        diff_parent_ok,
        loaded_persisted,
        spec.resume_vm,
    ) {
        return Err(invalid(
            "template snapshot activation requires persisted paused loaded state",
        ));
    }
    activate_template_restore(phase, has_mmds, &paused, hooks)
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

    #[allow(clippy::too_many_arguments)]
    fn launch_and_stage_template_vm(
        &self,
        id: &str,
        claim: &Path,
        source: &VerifiedTemplateSource,
        layout: Option<&SnapshotLayout>,
        spec: &TemplateSnapshotSpec,
        start: Instant,
        prepare_uffd: impl FnOnce(&Path, &Path) -> Result<(), RuntimeError>,
    ) -> Result<(Option<crate::RuntimeHelperGuard>, StagedLaunchOutcome), RuntimeError> {
        self.reserve_jail(id, 0)?;
        self.prepare_cgroup(id)?;
        if self.config.private_netns.is_some() {
            self.prepare_private_network(id, claim)?;
        }
        let gate = self.acquire_helper_gate()?;
        let record = self.spawn_jailer(id, claim)?;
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
        let staged = stage_verified_template_files(
            source,
            &root,
            layout,
            self.config.vm_uid,
            self.config.vm_gid,
            matches!(spec.mem_backend, MemBackend::File { .. }),
            start,
        )?;
        let diff_parent = if spec.track_dirty_pages {
            let (memory, stamp) = self.restored_memory_backing(&staged.backing_dir)?;
            StagedLaunchOutcome::WithFiles(StagedDiffParent {
                root,
                backing_dir: staged.backing_dir,
                memory,
                stamp,
            })
        } else {
            StagedLaunchOutcome::NoDiffParent
        };

        let jail_root_path = self.root_path(id);
        prepare_uffd(
            &jail_root_path,
            &jail_root_path.join("restore").join(RESTORE_MEMORY_FILE),
        )?;
        self.require_launch_jail(id, 0)?;
        Ok((gate, diff_parent))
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

        let start = Instant::now();
        let source =
            open_verified_template_bundle(&spec.template_dir, 0, spec.expected_memory_bytes)?;
        let work_sha256 = template_binding_digest_from_lengths(
            &spec.template_dir,
            source.state_bytes,
            source.memory_bytes,
            source.disk_bytes,
        );
        let claim = self.claim_resource(id)?;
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

        let mut _gate = None;
        let mut prepare_uffd = Some(prepare_uffd);

        execute_template_restore_flow(
            &creator,
            spec,
            &intent,
            self.config.access_token_hash.is_some(),
            TemplateRestoreHooks {
                persist_intent: &mut |intent| {
                    self.write_new_record(&claim.join("restore-intent.json"), intent)
                },
                launch_and_stage: &mut || {
                    let cb = prepare_uffd
                        .take()
                        .ok_or(invalid("duplicate template UFFD setup"))?;
                    let (gate, outcome) = self.launch_and_stage_template_vm(
                        id, &claim, &source, layout, spec, start, cb,
                    )?;
                    _gate = gate;
                    Ok(outcome)
                },
                verify_diff_parent: &mut verify_staged_diff_parent,
                api_call: &mut |method, path, body, timeout| {
                    self.api_with_timeout(id, method, path, body, timeout)
                },
                observe_loaded: &mut || {
                    self.observe_loaded_snapshot(id, TEMPLATE_SENTINEL_DIGEST, work_sha256)
                },
                persist_loaded: &mut |loaded| {
                    self.write_new_record(&claim.join("restore-loaded.json"), loaded)
                },
                patch_balloon: &mut |balloon_mib| self.patch_balloon(id, balloon_mib),
                configure_mmds: &mut || self.configure_access_metadata(id),
            },
        )
    }
}

fn verify_staged_diff_parent(outcome: &StagedLaunchOutcome) -> Result<(), RuntimeError> {
    if let StagedLaunchOutcome::WithFiles(parent) = outcome {
        matches_entry(&parent.root, OsStr::new("restore"), &parent.backing_dir)?;
        matches_entry(
            &parent.backing_dir,
            OsStr::new(RESTORE_MEMORY_FILE),
            &parent.memory,
        )?;
        if FileStamp::from_metadata(&parent.memory.metadata()?) != parent.stamp {
            return Err(invalid(
                "dirty template backing changed during snapshot load",
            ));
        }
    }
    Ok(())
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
        spec.track_dirty_pages = false;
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
        assert_eq!(uffd_req["track_dirty_pages"], false);
        assert_eq!(uffd_req["resume_vm"], false);
    }

    #[test]
    fn template_snapshot_create_rejects_uffd_with_track_dirty_pages_and_enforces_timeout() {
        let mut bad_uffd = TemplateSnapshotSpec::for_fast_create(
            "/var/lib/sandproof/templates/python-3.12",
            2048,
            Duration::from_secs(10),
        );
        bad_uffd.mem_backend = MemBackend::Uffd {
            uds_path: "/restore/uffd.sock".into(),
        };
        bad_uffd.track_dirty_pages = true;
        assert!(TemplateSnapshotCreate::new(bad_uffd).is_err());

        let bad_timeout = TemplateSnapshotSpec::for_fast_create(
            "/var/lib/sandproof/templates/python-3.12",
            2048,
            Duration::new(300, 1),
        );
        assert!(TemplateSnapshotCreate::new(bad_timeout).is_err());
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
    fn template_snapshot_create_persists_intent_and_loaded_before_resume_and_sends_paused_load() {
        use std::cell::{Cell, RefCell};
        let temp = tempfile::tempdir().unwrap();
        let claim = temp.path().join(".claims").join("vm-tmpl-1");
        std::fs::create_dir_all(&claim).unwrap();
        let mut spec =
            TemplateSnapshotSpec::for_fast_create(temp.path(), 128, Duration::from_secs(10));
        spec.resume_vm = true;
        let creator = TemplateSnapshotCreate::new(spec.clone()).unwrap();
        let intent = RestoreIntent {
            version: 1,
            resource_id: "vm-tmpl-1".into(),
            config: crate::RuntimeConfig {
                workcheckpoint_legacy_mmio: false,
                workcheckpoint_kernel: None,
                guest_instance_id: "guest".into(),
                console_policy: None,
                host_slot: None,
                jailer: "/usr/bin/true".into(),
                firecracker: "/usr/bin/true".into(),
                chroot_base: temp.path().to_path_buf(),
                kernel: "/kernel".into(),
                rootfs: "/rootfs".into(),
                vm_uid: 10001,
                vm_gid: 10001,
                vcpu_count: 1,
                memory_mib: 128,
                host_resources: None,
                private_netns: None,
                access_token_hash: None,
            },
            directory_key: TEMPLATE_SENTINEL_DIGEST,
            manifest_sha256: TEMPLATE_SENTINEL_DIGEST,
            work_sha256: [9_u8; 32],
            protected_boot_plan: None,
            track_dirty_pages: true,
        };
        let process = crate::RuntimeProcessIdentity {
            pid: 42,
            start_time_ticks: 99,
            boot_id: "00000000-0000-0000-0000-000000000001".into(),
        };
        let events: RefCell<Vec<String>> = RefCell::new(Vec::new());
        let vm_state = Cell::new(LoadedSnapshotState::Paused);
        let backing_file = temp.path().join("restore-memory.bin");
        std::fs::write(&backing_file, b"mem").unwrap();
        let diff_stamp = FileStamp::from_metadata(&std::fs::metadata(&backing_file).unwrap());
        let observed = execute_template_restore_flow(
            &creator,
            &spec,
            &intent,
            true,
            TemplateRestoreHooks {
                persist_intent: &mut |intent| {
                    crate::linux::write_new_record(&claim.join("restore-intent.json"), intent)?;
                    events.borrow_mut().push("persist_intent".into());
                    Ok(())
                },
                launch_and_stage: &mut || {
                    assert!(
                        claim.join("restore-intent.json").exists(),
                        "restore-intent.json must exist BEFORE VM launch"
                    );
                    events.borrow_mut().push("launch_and_stage".into());
                    Ok(StagedLaunchOutcome::WithStamp(diff_stamp.clone()))
                },
                verify_diff_parent: &mut |_| {
                    assert_eq!(vm_state.get(), LoadedSnapshotState::Paused);
                    events.borrow_mut().push("verify_diff_parent".into());
                    Ok(())
                },
                api_call: &mut |method, path, body, _timeout| {
                    if (method, path) == ("GET", "/version") {
                        events.borrow_mut().push("GET /version".into());
                        return Ok(br#"{"firecracker_version":"1.16.1"}"#.to_vec());
                    }
                    if (method, path) == ("PUT", "/snapshot/load") {
                        assert!(
                            claim.join("restore-intent.json").exists(),
                            "restore-intent.json must exist before PUT /snapshot/load"
                        );
                        assert!(
                            !claim.join("restore-loaded.json").exists(),
                            "restore-loaded.json is written after load while paused"
                        );
                        let payload: serde_json::Value =
                            serde_json::from_slice(body.unwrap()).unwrap();
                        assert_eq!(
                            payload["resume_vm"], false,
                            "PUT /snapshot/load must strictly send resume_vm = false"
                        );
                        assert_eq!(payload["track_dirty_pages"], true);
                        events.borrow_mut().push("PUT /snapshot/load".into());
                        return Ok(Vec::new());
                    }
                    if (method, path) == ("PATCH", "/vm") {
                        assert!(
                            claim.join("restore-intent.json").exists(),
                            "restore-intent.json must exist before PATCH /vm Resumed"
                        );
                        assert!(
                            claim.join("restore-loaded.json").exists(),
                            "restore-loaded.json must exist before PATCH /vm Resumed"
                        );
                        assert_eq!(vm_state.get(), LoadedSnapshotState::Paused);
                        vm_state.set(LoadedSnapshotState::Running);
                        events.borrow_mut().push("PATCH /vm Resumed".into());
                        return Ok(Vec::new());
                    }
                    unreachable!("unexpected API call {method} {path}");
                },
                observe_loaded: &mut || {
                    events.borrow_mut().push("observe_loaded".into());
                    Ok(LoadedSnapshotObservation {
                        process: process.clone(),
                        state: vm_state.get(),
                    })
                },
                persist_loaded: &mut |loaded| {
                    assert_eq!(vm_state.get(), LoadedSnapshotState::Paused);
                    crate::linux::write_new_record(&claim.join("restore-loaded.json"), loaded)?;
                    events.borrow_mut().push("persist_loaded".into());
                    Ok(())
                },
                patch_balloon: &mut |_| unreachable!(),
                configure_mmds: &mut || {
                    assert!(claim.join("restore-loaded.json").exists());
                    assert_eq!(vm_state.get(), LoadedSnapshotState::Paused);
                    events.borrow_mut().push("configure_mmds".into());
                    Ok(())
                },
            },
        )
        .unwrap();
        assert_eq!(observed.state, LoadedSnapshotState::Running);
        assert_eq!(
            *events.borrow(),
            vec![
                "persist_intent",
                "launch_and_stage",
                "GET /version",
                "PUT /snapshot/load",
                "verify_diff_parent",
                "observe_loaded",
                "persist_loaded",
                "configure_mmds",
                "PATCH /vm Resumed",
                "observe_loaded",
            ]
        );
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

    #[test]
    fn template_restore_phase_rejects_out_of_order_and_requires_loaded_persisted_before_activate() {
        let phases = [
            TemplateRestorePhase::Init,
            TemplateRestorePhase::IntentPersisted,
            TemplateRestorePhase::Staged,
            TemplateRestorePhase::LoadedPaused,
            TemplateRestorePhase::DiffParentVerified,
            TemplateRestorePhase::LoadedPersisted,
            TemplateRestorePhase::Activated,
        ];
        let events = [
            TemplateRestoreEvent::PersistIntent,
            TemplateRestoreEvent::StageAndLaunch,
            TemplateRestoreEvent::LoadPaused,
            TemplateRestoreEvent::VerifyDiffParent,
            TemplateRestoreEvent::PersistLoaded,
            TemplateRestoreEvent::Activate,
        ];

        // Exact linear path succeeds and strictly increases phase rank.
        let mut phase = TemplateRestorePhase::Init;
        for (step_idx, event) in events.into_iter().enumerate() {
            let next = advance_template_restore(phase, event)
                .expect("expected valid linear template restore transition");
            assert_eq!(
                template_restore_phase_rank(next),
                template_restore_phase_rank(phase) + 1
            );
            assert_eq!(template_restore_phase_rank(next) as usize, step_idx + 1);
            phase = next;
        }
        assert_eq!(phase, TemplateRestorePhase::Activated);

        // Exhaustively verify every skipped, duplicate, or backward (phase, event) pair fails.
        for (p_idx, &p) in phases.iter().enumerate() {
            for (e_idx, &e) in events.iter().enumerate() {
                if p_idx == e_idx {
                    assert!(advance_template_restore(p, e).is_some());
                } else {
                    assert_eq!(
                        advance_template_restore(p, e),
                        None,
                        "out-of-order transition ({p:?}, {e:?}) must be rejected"
                    );
                }
            }
        }

        // LoadPaused is forbidden before Staged; Activate is forbidden before LoadedPersisted.
        assert_eq!(
            advance_template_restore(TemplateRestorePhase::Init, TemplateRestoreEvent::LoadPaused),
            None
        );
        assert_eq!(
            advance_template_restore(
                TemplateRestorePhase::IntentPersisted,
                TemplateRestoreEvent::LoadPaused
            ),
            None
        );
        for &early in &phases[..5] {
            assert_eq!(
                advance_template_restore(early, TemplateRestoreEvent::Activate),
                None
            );
            assert!(!permits_template_activate(early, true, true, true, true));
        }
        assert!(permits_template_activate(
            TemplateRestorePhase::LoadedPersisted,
            true,
            true,
            true,
            true
        ));
        assert!(!permits_template_activate(
            TemplateRestorePhase::LoadedPersisted,
            false,
            true,
            true,
            true
        ));
        assert!(!permits_template_activate(
            TemplateRestorePhase::LoadedPersisted,
            true,
            false,
            true,
            true
        ));
        assert!(!permits_template_restore_with_missing_persisted());

        assert!(validate_template_spec(1, 0, true, false));
        assert!(validate_template_spec(300, 0, false, true));
        assert!(!validate_template_spec(0, 999_999_999, true, false));
        assert!(!validate_template_spec(300, 1, true, false));
        assert!(!validate_template_spec(10, 0, true, true));
    }

    fn permits_template_restore_with_missing_persisted() -> bool {
        permits_template_activate(
            TemplateRestorePhase::LoadedPersisted,
            true,
            true,
            false,
            true,
        ) || permits_template_activate(
            TemplateRestorePhase::LoadedPersisted,
            true,
            true,
            true,
            false,
        )
    }
}
