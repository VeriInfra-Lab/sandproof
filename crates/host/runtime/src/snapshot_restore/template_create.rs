//! Pre-warmed template snapshot fast-create path (`TemplateSnapshotCreate`).
//!
//! Clones a read-only Base Template Snapshot (`base-state.bin`, `base-mem.bin`,
//! `base-rootfs.ext4`) into a fresh sandbox jail via zero-copy XFS
//! `ioctl_ficlone`, preserving `nlink == 1`, `0o400`/`0o600`, and `vm_uid:vm_gid`,
//! and boots via Firecracker `/snapshot/load` with `track_dirty_pages: true`
//! (Firecracker 1.16.1's diff-snapshot tracking flag) so even Cycle 0 Pause
//! runs as a Diff Pause.

use super::super::{
    PrewarmedNetworkHandoff, Runtime, RuntimeError, SnapshotLayout, check_trusted_path, log_timing,
    timing_log_enabled, validate_id, validate_socket_path,
};
use super::{
    LoadedRecord, LoadedSnapshotObservation, LoadedSnapshotState, RestoreIntent,
    require_snapshot_version,
    uffd::{MemBackend, SnapshotLoadRequest, advise_lazy_file_backing},
};
use crate::snapshot_store::{
    FileStamp, clone_template_file, matches_entry, require_same_xfs_mount,
};
use rustix::{
    fs::{self, Mode, OFlags},
    process::{Gid, Uid},
};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::File,
    io::{Read as _, Write as _},
    os::unix::fs::{DirBuilderExt as _, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub const BASE_STATE_FILE: &str = "base-state.bin";
pub const BASE_MEMORY_FILE: &str = "base-mem.bin";
pub const BASE_ROOTFS_FILE: &str = "base-rootfs.ext4";
pub const TEMPLATE_MANIFEST_FILE: &str = "template-manifest.json";
/// Non-secret MMDS instance ID used only while sealing a tenant-free Base Template Snapshot.
pub const TEMPLATE_SEAL_INSTANCE_ID: &str = "verinest-template-seal";
/// Unmatchable 128-hex all-zero SHA-512 token hash used only during tenant-free template sealing.
pub const TEMPLATE_SEAL_ZERO_HASH: &str = "00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000";

const MAX_TEMPLATE_MANIFEST_BYTES: u64 = 64 * 1024;
const RESTORE_STATE_FILE: &str = "restore-state.bin";
const RESTORE_MEMORY_FILE: &str = "restore-memory.bin";
const ROOTFS_FILE: &str = "rootfs.ext4";
const TEMPLATE_SENTINEL_DIGEST: [u8; 32] = [0x54; 32];

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateSnapshotManifest {
    pub version: u32,
    pub vcpu_count: u8,
    pub memory_mib: u32,
    pub kernel_sha256: String,
    pub rootfs_sha256: String,
    pub state_bytes: u64,
    pub memory_bytes: u64,
    pub disk_bytes: u64,
    pub tenant_free_sealed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_sha256: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct TemplateBundleInspection {
    pub vcpus_match: bool,
    pub memory_match: bool,
    pub kernel_digest_match: bool,
    pub rootfs_digest_match: bool,
    pub stamps_valid: bool,
}

impl TemplateBundleInspection {
    /// Failed inspection result with all checks set to `false`.
    #[must_use]
    pub const fn failed() -> Self {
        Self {
            vcpus_match: false,
            memory_match: false,
            kernel_digest_match: false,
            rootfs_digest_match: false,
            stamps_valid: false,
        }
    }
}

/// Already-opened, SHA-256-verified Base Template Snapshot bundle descriptors.
///
/// Holding the verified directory and artifact FDs across inspection and
/// staging prevents post-inspection parent-symlink or directory-swap TOCTOU.
#[derive(Debug)]
pub struct VerifiedTemplateBundle {
    dir: File,
    base_state: File,
    base_mem: File,
    base_rootfs: File,
    base_state_stamp: FileStamp,
    base_mem_stamp: FileStamp,
    base_rootfs_stamp: FileStamp,
    manifest: TemplateSnapshotManifest,
    inspection: TemplateBundleInspection,
    template_dir: PathBuf,
    verified_owner: u32,
}

impl VerifiedTemplateBundle {
    /// Inspection dimensions computed when opening and verifying this bundle.
    #[must_use]
    pub const fn inspection(&self) -> TemplateBundleInspection {
        self.inspection
    }

    /// Parsed and verified `template-manifest.json` contents.
    #[must_use]
    pub const fn manifest(&self) -> &TemplateSnapshotManifest {
        &self.manifest
    }
}

/// Open, verify, and inspect a sealed Base Template Snapshot bundle without
/// re-opening its directory or artifact paths during subsequent staging.
///
/// # Errors
/// Returns [`RuntimeError`] if the path is untrusted, `0o500`/`0o400` sealed
/// bundle permissions or `nlink == 1` invariants fail, `template-manifest.json`
/// is missing/invalid/unsealed, or any artifact (`base-state.bin`,
/// `base-mem.bin`, `base-rootfs.ext4`) fails length or SHA-256 verification.
pub fn open_and_inspect_template_snapshot_bundle(
    template_dir: &Path,
    expected_owner: u32,
    expected_vcpus: u8,
    expected_memory_mib: u32,
    expected_kernel_sha256: &str,
    expected_rootfs_sha256: &str,
) -> Result<VerifiedTemplateBundle, RuntimeError> {
    super::super::check_trusted_path_for_owner(template_dir, expected_owner)?;
    open_and_inspect_template_snapshot_bundle_open(
        template_dir,
        expected_owner,
        expected_vcpus,
        expected_memory_mib,
        expected_kernel_sha256,
        expected_rootfs_sha256,
    )
}

fn open_and_inspect_template_snapshot_bundle_open(
    template_dir_path: &Path,
    expected_owner: u32,
    expected_vcpus: u8,
    expected_memory_mib: u32,
    expected_kernel_sha256: &str,
    expected_rootfs_sha256: &str,
) -> Result<VerifiedTemplateBundle, RuntimeError> {
    let dir = open_verified_template_dir(template_dir_path, expected_owner)?;
    let manifest = open_and_verify_manifest(&dir, expected_owner)?;

    let (base_state, base_state_stamp, _state_len) = open_and_verify_sealed_artifact(
        &dir,
        BASE_STATE_FILE,
        expected_owner,
        manifest.state_bytes,
        manifest.state_sha256.as_deref(),
    )?;
    let (base_mem, base_mem_stamp, memory_bytes) = open_and_verify_sealed_artifact(
        &dir,
        BASE_MEMORY_FILE,
        expected_owner,
        manifest.memory_bytes,
        manifest.memory_sha256.as_deref(),
    )?;
    let (base_rootfs, base_rootfs_stamp, _disk_len) = open_and_verify_sealed_artifact(
        &dir,
        BASE_ROOTFS_FILE,
        expected_owner,
        manifest.disk_bytes,
        manifest.disk_sha256.as_deref(),
    )?;

    let expected_bytes = u64::from(expected_memory_mib).checked_mul(1_048_576);
    let inspection = TemplateBundleInspection {
        vcpus_match: manifest.vcpu_count == expected_vcpus,
        memory_match: manifest.memory_mib == expected_memory_mib
            && expected_bytes
                .is_some_and(|bytes| manifest.memory_bytes == bytes && memory_bytes == bytes),
        kernel_digest_match: manifest.kernel_sha256 == expected_kernel_sha256,
        rootfs_digest_match: manifest.rootfs_sha256 == expected_rootfs_sha256,
        stamps_valid: true,
    };

    Ok(VerifiedTemplateBundle {
        dir,
        base_state,
        base_mem,
        base_rootfs,
        base_state_stamp,
        base_mem_stamp,
        base_rootfs_stamp,
        manifest,
        inspection,
        template_dir: template_dir_path.to_path_buf(),
        verified_owner: expected_owner,
    })
}

/// Inspect a sealed Base Template Snapshot bundle without panicking on missing,
/// corrupt, or untrusted entries.
#[must_use]
pub fn inspect_template_snapshot_bundle(
    template_dir: &Path,
    expected_owner: u32,
    expected_vcpus: u8,
    expected_memory_mib: u32,
    expected_kernel_sha256: &str,
    expected_rootfs_sha256: &str,
) -> TemplateBundleInspection {
    match open_and_inspect_template_snapshot_bundle(
        template_dir,
        expected_owner,
        expected_vcpus,
        expected_memory_mib,
        expected_kernel_sha256,
        expected_rootfs_sha256,
    ) {
        Ok(bundle) => bundle.inspection(),
        Err(_) => TemplateBundleInspection::failed(),
    }
}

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

fn is_valid_sha256_hex(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn open_verified_template_dir(
    template_dir: &Path,
    expected_owner: u32,
) -> Result<File, RuntimeError> {
    let dir = File::from(
        fs::open(
            template_dir,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(std::io::Error::from)?,
    );
    let dir_meta = dir.metadata()?;
    if !dir_meta.is_dir()
        || !crate::snapshot_policy::accepts_sealed_bundle_dir(
            dir_meta.uid(),
            dir_meta.mode(),
            expected_owner,
        )
    {
        return Err(invalid(
            "base template directory must be sealed 0500 and owned by trusted owner",
        ));
    }
    Ok(dir)
}

fn open_verified_template_file(
    template_dir: &File,
    name: &str,
    expected_owner: u32,
    max_length: u64,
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
    let facts = crate::snapshot_policy::SnapshotFileFacts {
        owner: metadata.uid(),
        mode: metadata.mode(),
        regular: metadata.is_file(),
        links: metadata.nlink(),
        length: metadata.len(),
    };
    if !crate::snapshot_policy::accepts_sealed_file(facts, expected_owner, max_length) {
        return Err(invalid(
            "base template artifact must be a 0400 regular file with nlink == 1",
        ));
    }
    matches_entry(template_dir, OsStr::new(name), &file)?;
    let len = metadata.len();
    let stamp = FileStamp::from_metadata(&metadata);
    Ok((file, stamp, len))
}

fn open_and_verify_manifest(
    dir: &File,
    expected_owner: u32,
) -> Result<TemplateSnapshotManifest, RuntimeError> {
    let (manifest_file, manifest_stamp, manifest_len) = open_verified_template_file(
        dir,
        TEMPLATE_MANIFEST_FILE,
        expected_owner,
        MAX_TEMPLATE_MANIFEST_BYTES,
    )?;
    let mut manifest_bytes = Vec::new();
    (&manifest_file)
        .take(MAX_TEMPLATE_MANIFEST_BYTES + 1)
        .read_to_end(&mut manifest_bytes)?;
    let actual_len = u64::try_from(manifest_bytes.len())
        .map_err(|_| invalid("template manifest length overflow"))?;
    let extra_read = usize::from(actual_len > MAX_TEMPLATE_MANIFEST_BYTES);
    let stamp_matches = actual_len == manifest_len
        && FileStamp::from_metadata(&manifest_file.metadata()?) == manifest_stamp;
    if !crate::snapshot_policy::accepts_stamped_measurement(stamp_matches, extra_read) {
        return Err(invalid("template manifest changed while reading"));
    }
    let manifest: TemplateSnapshotManifest = serde_json::from_slice(&manifest_bytes)?;
    if manifest.version != 1
        || !manifest.tenant_free_sealed
        || !is_valid_sha256_hex(&manifest.kernel_sha256)
        || !is_valid_sha256_hex(&manifest.rootfs_sha256)
    {
        return Err(invalid("template manifest failed sealed v1 invariants"));
    }
    Ok(manifest)
}

fn open_and_verify_sealed_artifact(
    template_dir: &File,
    name: &str,
    expected_owner: u32,
    expected_bytes: u64,
    expected_sha256: Option<&str>,
) -> Result<(File, FileStamp, u64), RuntimeError> {
    let expected_sha256 = expected_sha256
        .filter(|digest| is_valid_sha256_hex(digest))
        .ok_or(invalid("template manifest missing valid artifact sha256"))?;
    let (mut file, stamp, len) =
        open_verified_template_file(template_dir, name, expected_owner, u64::MAX)?;
    if len != expected_bytes {
        return Err(invalid("template artifact length differs from manifest"));
    }
    let actual_sha256 = sha256_bounded_file(&mut file, &stamp)?;
    if actual_sha256 != expected_sha256 {
        return Err(invalid("template artifact sha256 mismatch"));
    }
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

#[allow(clippy::too_many_arguments)]
fn stage_verified_template_files(
    bundle: &VerifiedTemplateBundle,
    jail_root: &File,
    layout: Option<&SnapshotLayout>,
    target_user: u32,
    target_group: u32,
    use_file_backend: bool,
    start: Instant,
) -> Result<StagedTemplateFiles, RuntimeError> {
    matches_entry(&bundle.dir, OsStr::new(BASE_STATE_FILE), &bundle.base_state)?;
    matches_entry(&bundle.dir, OsStr::new(BASE_MEMORY_FILE), &bundle.base_mem)?;
    matches_entry(
        &bundle.dir,
        OsStr::new(BASE_ROOTFS_FILE),
        &bundle.base_rootfs,
    )?;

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
        &bundle.base_state,
        &backing_dir,
        RESTORE_STATE_FILE,
        owner,
        0o400,
        false,
    )?;
    let (memory_file, memory_stamp, memory_bytes) = clone_into_jail(
        &bundle.base_mem,
        &backing_dir,
        RESTORE_MEMORY_FILE,
        owner,
        0o400,
        use_file_backend,
    )?;
    let (disk_file, disk_stamp, disk_bytes) = clone_into_jail(
        &bundle.base_rootfs,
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

    if FileStamp::from_metadata(&bundle.base_state.metadata()?) != bundle.base_state_stamp
        || FileStamp::from_metadata(&bundle.base_mem.metadata()?) != bundle.base_mem_stamp
        || FileStamp::from_metadata(&bundle.base_rootfs.metadata()?) != bundle.base_rootfs_stamp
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
    let memory_mib = u32::try_from(expected_memory_bytes / 1_048_576)
        .map_err(|_| invalid("expected_memory_bytes exceeds u32 MiB"))?;
    let kernel_sha = "a".repeat(64);
    let rootfs_sha = "b".repeat(64);
    let bundle = open_and_inspect_template_snapshot_bundle_open(
        template_dir_path,
        expected_template_owner,
        2,
        memory_mib,
        &kernel_sha,
        &rootfs_sha,
    )?;
    if expected_memory_bytes > 0 && bundle.manifest.memory_bytes != expected_memory_bytes {
        return Err(invalid(
            "base-mem.bin length differs from configured VM memory_mib",
        ));
    }
    let start = Instant::now();
    stage_verified_template_files(
        &bundle,
        jail_root,
        layout,
        target_user,
        target_group,
        use_file_backend,
        start,
    )
}

fn template_binding_digest(bundle: &VerifiedTemplateBundle) -> Result<[u8; 32], RuntimeError> {
    let manifest = &bundle.manifest;
    let state_sha256 = manifest
        .state_sha256
        .as_deref()
        .filter(|digest| is_valid_sha256_hex(digest))
        .ok_or(invalid("template manifest missing valid state_sha256"))?;
    let memory_sha256 = manifest
        .memory_sha256
        .as_deref()
        .filter(|digest| is_valid_sha256_hex(digest))
        .ok_or(invalid("template manifest missing valid memory_sha256"))?;
    let disk_sha256 = manifest
        .disk_sha256
        .as_deref()
        .filter(|digest| is_valid_sha256_hex(digest))
        .ok_or(invalid("template manifest missing valid disk_sha256"))?;
    let mut hasher = Sha256::new();
    hasher.update(bundle.template_dir.as_os_str().as_encoded_bytes());
    hasher.update(manifest.version.to_le_bytes());
    hasher.update([manifest.vcpu_count]);
    hasher.update(manifest.memory_mib.to_le_bytes());
    hasher.update(manifest.state_bytes.to_le_bytes());
    hasher.update(manifest.memory_bytes.to_le_bytes());
    hasher.update(manifest.disk_bytes.to_le_bytes());
    hasher.update(manifest.kernel_sha256.as_bytes());
    hasher.update(manifest.rootfs_sha256.as_bytes());
    hasher.update(state_sha256.as_bytes());
    hasher.update(memory_sha256.as_bytes());
    hasher.update(disk_sha256.as_bytes());
    Ok(hasher.finalize().into())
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
        self.create_from_template_snapshot_with_handoff(
            id,
            template_dir,
            layout,
            track_dirty_pages,
            resume_vm,
            timeout,
            None,
        )
    }

    /// Fast-create a sandbox from a pre-warmed read-only Base Template Snapshot,
    /// optionally adopting a prewarmed network namespace handoff.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if validation, network adoption, cloning,
    /// jail launch, or `/snapshot/load` fails.
    #[allow(clippy::too_many_arguments)]
    pub fn create_from_template_snapshot_with_handoff(
        &self,
        id: &str,
        template_dir: &Path,
        layout: Option<&SnapshotLayout>,
        track_dirty_pages: bool,
        resume_vm: bool,
        timeout: Duration,
        prewarm_net: Option<&PrewarmedNetworkHandoff>,
    ) -> Result<LoadedSnapshotObservation, RuntimeError> {
        let mut spec =
            TemplateSnapshotSpec::for_fast_create(template_dir, self.config.memory_mib, timeout);
        spec.track_dirty_pages = track_dirty_pages;
        spec.resume_vm = resume_vm;
        self.create_from_template_snapshot_inner(id, &spec, layout, prewarm_net, |_, _| Ok(()))
    }

    /// Fast-create a sandbox from an already-opened, already-verified
    /// [`VerifiedTemplateBundle`] without re-opening the template path.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if validation, bundle inspection checks,
    /// network adoption, cloning, jail launch, or `/snapshot/load` fails.
    #[allow(clippy::too_many_arguments)]
    pub fn create_from_verified_template_snapshot_with_handoff(
        &self,
        id: &str,
        bundle: &VerifiedTemplateBundle,
        layout: Option<&SnapshotLayout>,
        track_dirty_pages: bool,
        resume_vm: bool,
        timeout: Duration,
        prewarm_net: Option<&PrewarmedNetworkHandoff>,
    ) -> Result<LoadedSnapshotObservation, RuntimeError> {
        let mut spec = TemplateSnapshotSpec::for_fast_create(
            &bundle.template_dir,
            self.config.memory_mib,
            timeout,
        );
        spec.track_dirty_pages = track_dirty_pages;
        spec.resume_vm = resume_vm;
        self.validate_template_launch_preconditions(id, &spec, layout, prewarm_net)?;
        self.create_from_template_snapshot_with_bundle_inner(
            id,
            &spec,
            bundle,
            layout,
            prewarm_net,
            |_, _| Ok(()),
        )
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
        self.create_from_template_snapshot_inner(id, &spec, layout, None, prepare_uffd)
    }

    #[allow(dead_code)]
    pub(crate) fn create_from_template_snapshot_with_spec(
        &self,
        id: &str,
        spec: &TemplateSnapshotSpec,
        layout: Option<&SnapshotLayout>,
    ) -> Result<LoadedSnapshotObservation, RuntimeError> {
        self.create_from_template_snapshot_inner(id, spec, layout, None, |_, _| Ok(()))
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_and_stage_template_vm(
        &self,
        id: &str,
        claim: &Path,
        bundle: &VerifiedTemplateBundle,
        layout: Option<&SnapshotLayout>,
        spec: &TemplateSnapshotSpec,
        start: Instant,
        prewarm_net: Option<&PrewarmedNetworkHandoff>,
        prepare_uffd: impl FnOnce(&Path, &Path) -> Result<(), RuntimeError>,
    ) -> Result<(Option<crate::RuntimeHelperGuard>, StagedLaunchOutcome), RuntimeError> {
        self.reserve_jail(id, 0)?;
        self.prepare_cgroup(id)?;
        if self.config.private_netns.is_some() {
            if let Some(handoff) = prewarm_net {
                self.adopt_prewarmed_network(id, claim, handoff)?;
            } else {
                self.prepare_private_network(id, claim)?;
            }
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
        let staging_start = timing_log_enabled().then(Instant::now);
        let staged = stage_verified_template_files(
            bundle,
            &root,
            layout,
            self.config.vm_uid,
            self.config.vm_gid,
            matches!(spec.mem_backend, MemBackend::File { .. }),
            start,
        )?;
        if let Some(t0) = staging_start {
            log_timing("template_staging", id, t0.elapsed());
        }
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

    fn validate_template_launch_preconditions(
        &self,
        id: &str,
        spec: &TemplateSnapshotSpec,
        layout: Option<&SnapshotLayout>,
        prewarm_net: Option<&PrewarmedNetworkHandoff>,
    ) -> Result<(), RuntimeError> {
        let _ = TemplateSnapshotCreate::new(spec.clone())?;
        validate_id(id)?;
        self.validate_network_id(id)?;
        validate_socket_path(&self.socket_path(id))?;
        if self.config.guest_instance_id == TEMPLATE_SEAL_INSTANCE_ID
            || self.config.access_token_hash.as_deref() == Some(TEMPLATE_SEAL_ZERO_HASH)
        {
            return Err(RuntimeError::InvalidConfiguration(
                "template sandbox cannot use template seal sentinel identity or zero token hash",
            ));
        }
        if let Some(handoff) = prewarm_net {
            if self.config.private_netns.is_none() {
                return Err(RuntimeError::InvalidConfiguration(
                    "prewarmed network handoff requires private_netns",
                ));
            }
            handoff.validate()?;
        }
        if let Some(layout) = layout {
            layout.store_for_runtime(&self.config.chroot_base)?;
        }
        check_trusted_path(&self.config.kernel)?;
        Ok(())
    }

    fn create_from_template_snapshot_inner(
        &self,
        id: &str,
        spec: &TemplateSnapshotSpec,
        layout: Option<&SnapshotLayout>,
        prewarm_net: Option<&PrewarmedNetworkHandoff>,
        prepare_uffd: impl FnOnce(&Path, &Path) -> Result<(), RuntimeError>,
    ) -> Result<LoadedSnapshotObservation, RuntimeError> {
        self.validate_template_launch_preconditions(id, spec, layout, prewarm_net)?;
        let (mut kernel_file, kernel_stamp) = open_trusted_source_file(&self.config.kernel)?;
        let (mut rootfs_file, rootfs_stamp) = open_trusted_source_file(&self.config.rootfs)?;
        let kernel_sha256 = sha256_bounded_file(&mut kernel_file, &kernel_stamp)?;
        let rootfs_sha256 = sha256_bounded_file(&mut rootfs_file, &rootfs_stamp)?;
        let bundle = open_and_inspect_template_snapshot_bundle(
            &spec.template_dir,
            0,
            self.config.vcpu_count,
            self.config.memory_mib,
            &kernel_sha256,
            &rootfs_sha256,
        )?;
        self.create_from_template_snapshot_with_bundle_inner(
            id,
            spec,
            &bundle,
            layout,
            prewarm_net,
            prepare_uffd,
        )
    }

    fn create_from_template_snapshot_with_bundle_inner(
        &self,
        id: &str,
        spec: &TemplateSnapshotSpec,
        bundle: &VerifiedTemplateBundle,
        layout: Option<&SnapshotLayout>,
        prewarm_net: Option<&PrewarmedNetworkHandoff>,
        prepare_uffd: impl FnOnce(&Path, &Path) -> Result<(), RuntimeError>,
    ) -> Result<LoadedSnapshotObservation, RuntimeError> {
        let creator = TemplateSnapshotCreate::new(spec.clone())?;
        validate_verified_bundle_for_launch(bundle)?;
        if bundle.manifest.vcpu_count != self.config.vcpu_count
            || bundle.manifest.memory_mib != self.config.memory_mib
            || (spec.expected_memory_bytes > 0
                && bundle.manifest.memory_bytes != spec.expected_memory_bytes)
        {
            return Err(invalid(
                "verified template bundle differs from configured VM geometry",
            ));
        }
        if FileStamp::from_metadata(&bundle.base_state.metadata()?) != bundle.base_state_stamp
            || FileStamp::from_metadata(&bundle.base_mem.metadata()?) != bundle.base_mem_stamp
            || FileStamp::from_metadata(&bundle.base_rootfs.metadata()?) != bundle.base_rootfs_stamp
        {
            return Err(invalid(
                "verified template bundle files mutated before staging",
            ));
        }

        let start = Instant::now();
        let work_sha256 = template_binding_digest(bundle)?;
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
                        id,
                        &claim,
                        bundle,
                        layout,
                        spec,
                        start,
                        prewarm_net,
                        cb,
                    )?;
                    _gate = gate;
                    Ok(outcome)
                },
                verify_diff_parent: &mut verify_staged_diff_parent,
                api_call: &mut |method, path, body, timeout| {
                    let t0 = (method == "PUT" && path == "/snapshot/load" && timing_log_enabled())
                        .then(Instant::now);
                    let res = self.api_with_timeout(id, method, path, body, timeout);
                    if let Some(start) = t0 {
                        log_timing("snapshot_load", id, start.elapsed());
                    }
                    res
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

    /// Cold-boot a temporary VM with `eth0` + non-secret sentinel MMDS configured
    /// (`TEMPLATE_SEAL_INSTANCE_ID` and unmatchable all-zero `TEMPLATE_SEAL_ZERO_HASH`,
    /// without any tenant secret or `POST /init`), wait for guest `/health` (`204`),
    /// pause, capture a tenant-free Base Template Snapshot into `output_dir`, and clean
    /// up the temporary VM, jail, cgroup, netns, and claim with zero residue.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if validation, VM launch, health probe, snapshot
    /// creation, XFS cloning, or manifest sealing fails.
    pub fn seal_base_template_snapshot(
        &self,
        id: &str,
        output_dir: &Path,
        timeout: Duration,
    ) -> Result<TemplateSnapshotManifest, RuntimeError> {
        let timing_start = timing_log_enabled().then(Instant::now);
        validate_id(id)?;
        self.validate_network_id(id)?;
        validate_socket_path(&self.socket_path(id))?;
        if self.config.guest_instance_id != TEMPLATE_SEAL_INSTANCE_ID
            || self.config.access_token_hash.as_deref() != Some(TEMPLATE_SEAL_ZERO_HASH)
        {
            return Err(RuntimeError::InvalidConfiguration(
                "template seal requires tenant-free sentinel MMDS identity and zero token hash",
            ));
        }
        if !super::restore_timeout_valid(timeout.as_secs(), timeout.subsec_nanos()) {
            return Err(RuntimeError::InvalidConfiguration(
                "seal template timeout out of range",
            ));
        }
        if !output_dir.is_absolute() {
            return Err(RuntimeError::InvalidConfiguration(
                "template output_dir must be absolute",
            ));
        }
        if self.config.private_netns.is_none() {
            return Err(RuntimeError::InvalidConfiguration(
                "seal template requires private_netns",
            ));
        }
        Self::validate_images(&self.config)?;
        check_trusted_path(Path::new("/usr/bin/ip"))?;
        check_trusted_path(Path::new("/usr/bin/curl"))?;

        let claim_path = self.config.chroot_base.join(".claims").join(id);
        if claim_path.exists() {
            return Err(RuntimeError::AlreadyClaimed);
        }

        let (output_dir_fd, created_output_dir) = prepare_seal_output_dir(output_dir)?;

        let result = self.seal_base_template_inner(id, output_dir, &output_dir_fd, timeout);

        let mut cleanup_err: Option<RuntimeError> = None;
        if claim_path.exists() {
            if claim_path.join("record.json").exists() {
                if let Err(err) = self.stop(id) {
                    cleanup_err = Some(err);
                }
                if cleanup_err.is_none()
                    && let Err(err) = self.cleanup(id)
                {
                    cleanup_err = Some(err);
                }
            } else if let Err(err) = self.reclaim_unlaunched(id) {
                cleanup_err = Some(err);
            }
            if cleanup_err.is_none()
                && let Err(err) = std::fs::remove_dir_all(&claim_path)
            {
                cleanup_err = Some(err.into());
            }
        }

        match result {
            Ok(manifest) => {
                if let Some(err) = cleanup_err {
                    return Err(err);
                }
                if let Some(start) = timing_start {
                    log_timing("seal_base_template_snapshot", id, start.elapsed());
                }
                Ok(manifest)
            }
            Err(err) => {
                if let Some(cleanup_err) = cleanup_err {
                    eprintln!(
                        "sandproof_error phase=seal_base_template_cleanup id={id} error={cleanup_err}"
                    );
                }
                cleanup_partial_seal_output(output_dir, created_output_dir);
                Err(err)
            }
        }
    }

    fn seal_base_template_inner(
        &self,
        id: &str,
        output_dir: &Path,
        output_dir_fd: &File,
        timeout: Duration,
    ) -> Result<TemplateSnapshotManifest, RuntimeError> {
        if self.config.guest_instance_id != TEMPLATE_SEAL_INSTANCE_ID
            || self.config.access_token_hash.as_deref() != Some(TEMPLATE_SEAL_ZERO_HASH)
        {
            return Err(RuntimeError::InvalidConfiguration(
                "template seal requires tenant-free sentinel MMDS identity and zero token hash",
            ));
        }
        let (mut kernel_file, kernel_stamp) = open_trusted_source_file(&self.config.kernel)?;
        let (mut disk_file, disk_stamp) = open_trusted_source_file(&self.config.rootfs)?;
        let chroot_dir = File::from(
            fs::open(
                &self.config.chroot_base,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )
            .map_err(std::io::Error::from)?,
        );
        require_same_xfs_mount(&disk_file, &chroot_dir)?;
        require_same_xfs_mount(&disk_file, output_dir_fd)?;

        let kernel_sha256 = sha256_bounded_file(&mut kernel_file, &kernel_stamp)?;
        let rootfs_sha256 = sha256_bounded_file(&mut disk_file, &disk_stamp)?;

        let plan = super::super::boot_plan::BootPlan::for_template_seal(&self.config);
        let record = self.claim_and_spawn(id)?;
        self.stage_and_boot_inner(id, record.pid, &disk_file, &disk_stamp, &plan, true)?;

        self.wait_seal_guest_health(id, timeout)?;

        let pause_body = serde_json::to_vec(&serde_json::json!({ "state": "Paused" }))?;
        self.api(id, "PATCH", "/vm", Some(&pause_body))?;
        let status_body = self.api(id, "GET", "/", None)?;
        let status_json: serde_json::Value = serde_json::from_slice(&status_body)?;
        if status_json.get("state").and_then(serde_json::Value::as_str) != Some("Paused") {
            return Err(invalid("template seal VM did not enter Paused"));
        }

        let jail_root = File::from(
            fs::open(
                self.root_path(id).as_path(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(std::io::Error::from)?,
        );
        fs::mkdirat(&jail_root, "template-stage", Mode::RWXU).map_err(std::io::Error::from)?;
        let stage_dir = File::from(
            fs::openat(
                &jail_root,
                "template-stage",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(std::io::Error::from)?,
        );
        fs::fchown(
            &stage_dir,
            Some(Uid::from_raw(self.config.vm_uid)),
            Some(Gid::from_raw(self.config.vm_gid)),
        )
        .map_err(std::io::Error::from)?;

        let snapshot_req = serde_json::to_vec(&serde_json::json!({
            "snapshot_type": "Full",
            "snapshot_path": format!("/template-stage/{BASE_STATE_FILE}"),
            "mem_file_path": format!("/template-stage/{BASE_MEMORY_FILE}"),
        }))?;
        self.api_with_timeout(id, "PUT", "/snapshot/create", Some(&snapshot_req), timeout)?;
        self.write_sealed_template_bundle(
            &jail_root,
            &stage_dir,
            output_dir,
            output_dir_fd,
            kernel_sha256,
            rootfs_sha256,
        )
    }

    fn write_sealed_template_bundle(
        &self,
        jail_root: &File,
        stage_dir: &File,
        output_dir: &Path,
        output_dir_fd: &File,
        kernel_sha256: String,
        rootfs_sha256: String,
    ) -> Result<TemplateSnapshotManifest, RuntimeError> {
        let mut src_state = open_seal_vm_artifact(stage_dir, BASE_STATE_FILE, self.config.vm_uid)?;
        let mut src_mem = open_seal_vm_artifact(stage_dir, BASE_MEMORY_FILE, self.config.vm_uid)?;
        let mut src_rootfs = open_seal_vm_artifact(jail_root, ROOTFS_FILE, self.config.vm_uid)?;
        let expected_mem_bytes = u64::from(self.config.memory_mib) * 1_048_576;
        if src_mem.metadata()?.len() != expected_mem_bytes {
            return Err(invalid(
                "sealed base-mem.bin length differs from memory_mib",
            ));
        }
        let state_stamp = FileStamp::from_metadata(&src_state.metadata()?);
        let mem_stamp = FileStamp::from_metadata(&src_mem.metadata()?);
        let disk_stamp = FileStamp::from_metadata(&src_rootfs.metadata()?);
        let state_sha256 = sha256_bounded_file(&mut src_state, &state_stamp)?;
        let memory_sha256 = sha256_bounded_file(&mut src_mem, &mem_stamp)?;
        let disk_sha256 = sha256_bounded_file(&mut src_rootfs, &disk_stamp)?;

        let state_bytes = clone_sealed_artifact(&src_state, output_dir_fd, BASE_STATE_FILE)?;
        let memory_bytes = clone_sealed_artifact(&src_mem, output_dir_fd, BASE_MEMORY_FILE)?;
        let disk_bytes = clone_sealed_artifact(&src_rootfs, output_dir_fd, BASE_ROOTFS_FILE)?;
        if FileStamp::from_metadata(&src_state.metadata()?) != state_stamp
            || FileStamp::from_metadata(&src_mem.metadata()?) != mem_stamp
            || FileStamp::from_metadata(&src_rootfs.metadata()?) != disk_stamp
        {
            return Err(invalid(
                "sealed template source artifacts changed during clone",
            ));
        }

        let manifest = TemplateSnapshotManifest {
            version: 1,
            vcpu_count: self.config.vcpu_count,
            memory_mib: self.config.memory_mib,
            kernel_sha256,
            rootfs_sha256,
            state_bytes,
            memory_bytes,
            disk_bytes,
            tenant_free_sealed: true,
            state_sha256: Some(state_sha256),
            memory_sha256: Some(memory_sha256),
            disk_sha256: Some(disk_sha256),
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
        let manifest_file = File::from(
            fs::openat(
                output_dir_fd,
                TEMPLATE_MANIFEST_FILE,
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(std::io::Error::from)?,
        );
        (&manifest_file).write_all(&manifest_bytes)?;
        manifest_file.set_permissions(std::fs::Permissions::from_mode(0o400))?;
        manifest_file.sync_all()?;

        match fs::syncfs(output_dir_fd) {
            Ok(()) => {}
            Err(rustix::io::Errno::NOSYS | rustix::io::Errno::OPNOTSUPP) => {
                output_dir_fd.sync_all()?;
            }
            Err(err) => return Err(std::io::Error::from(err).into()),
        }
        output_dir_fd.set_permissions(std::fs::Permissions::from_mode(0o500))?;
        if let Some(parent) = output_dir.parent() {
            File::open(parent)?.sync_all()?;
        }
        Ok(manifest)
    }

    fn wait_seal_guest_health(&self, id: &str, timeout: Duration) -> Result<(), RuntimeError> {
        let deadline = Instant::now() + timeout;
        loop {
            let obs = self.observe(id)?;
            if obs.state == super::super::VmState::Stopped {
                return Err(RuntimeError::Protocol(
                    "temporary seal VM exited before guest health",
                ));
            }
            let output = Command::new("/usr/bin/ip")
                .args([
                    "netns",
                    "exec",
                    id,
                    "/usr/bin/curl",
                    "-q",
                    "--noproxy",
                    "*",
                    "-s",
                    "-o",
                    "/dev/null",
                    "-w",
                    "%{http_code}",
                    "--max-time",
                    "2",
                    "http://172.16.0.2:49983/health",
                ])
                .env_clear()
                .stdin(Stdio::null())
                .output()?;
            if output.status.success() && output.stdout.trim_ascii() == b"204" {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(RuntimeError::TimedOut(
                    "guest health check during template seal",
                ));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn prepare_seal_output_dir(output_dir: &Path) -> Result<(File, bool), RuntimeError> {
    let parent = output_dir
        .parent()
        .ok_or(RuntimeError::InvalidConfiguration(
            "template output_dir must have parent",
        ))?;
    check_trusted_path(parent)?;
    let created = match std::fs::symlink_metadata(output_dir) {
        Ok(_) => {
            check_trusted_path(output_dir)?;
            let meta = std::fs::symlink_metadata(output_dir)?;
            if !meta.is_dir() || meta.uid() != 0 {
                return Err(RuntimeError::InvalidConfiguration(
                    "template output_dir must be a root-owned directory",
                ));
            }
            if std::fs::read_dir(output_dir)?.next().is_some() {
                return Err(RuntimeError::InvalidConfiguration(
                    "template output_dir must be empty",
                ));
            }
            std::fs::set_permissions(output_dir, std::fs::Permissions::from_mode(0o700))?;
            false
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::DirBuilder::new().mode(0o700).create(output_dir)?;
            true
        }
        Err(err) => return Err(err.into()),
    };
    let dir_fd = File::from(
        fs::open(
            output_dir,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(std::io::Error::from)?,
    );
    Ok((dir_fd, created))
}

fn cleanup_partial_seal_output(output_dir: &Path, created_output_dir: bool) {
    for name in [
        BASE_STATE_FILE,
        BASE_MEMORY_FILE,
        BASE_ROOTFS_FILE,
        TEMPLATE_MANIFEST_FILE,
    ] {
        let _ = std::fs::remove_file(output_dir.join(name));
    }
    if created_output_dir {
        let _ = std::fs::remove_dir(output_dir);
    }
}

fn open_trusted_source_file(path: &Path) -> Result<(File, FileStamp), RuntimeError> {
    check_trusted_path(path)?;
    let file = File::from(
        fs::open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(std::io::Error::from)?,
    );
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != 0
        || meta.mode() & 0o022 != 0
        || meta.nlink() != 1
        || meta.len() == 0
    {
        return Err(RuntimeError::InvalidConfiguration(
            "template source image must be root-owned read-only regular file",
        ));
    }
    Ok((file, FileStamp::from_metadata(&meta)))
}

fn sha256_bounded_file(
    file: &mut File,
    expected_stamp: &FileStamp,
) -> Result<String, RuntimeError> {
    use std::fmt::Write as _;
    use std::io::Seek as _;

    let before = file.metadata()?;
    if &FileStamp::from_metadata(&before) != expected_stamp {
        return Err(invalid("source image changed before hashing"));
    }
    file.rewind()?;
    let expected_len = before.len();
    let buf_len = usize::try_from(expected_len.clamp(1, 1024 * 1024)).unwrap_or(64 * 1024);
    let mut reader = file.take(expected_len);
    let mut hasher = Sha256::new();
    let mut buf = vec![0_u8; buf_len];
    let mut read_total = 0_u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        read_total = read_total.saturating_add(n as u64);
        hasher.update(&buf[..n]);
    }
    let file_ref = reader.into_inner();
    let mut extra = [0_u8; 1];
    let extra_read = file_ref.read(&mut extra)?;
    let stamp_matches = read_total == expected_len
        && &FileStamp::from_metadata(&file_ref.metadata()?) == expected_stamp;
    if !crate::snapshot_policy::accepts_stamped_measurement(stamp_matches, extra_read) {
        return Err(invalid("source image changed while hashing"));
    }
    file_ref.rewind()?;
    let digest: [u8; 32] = hasher.finalize().into();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

fn open_seal_vm_artifact(dir: &File, name: &str, expected_uid: u32) -> Result<File, RuntimeError> {
    let file = File::from(
        fs::openat(
            dir,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(std::io::Error::from)?,
    );
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != expected_uid || meta.nlink() != 1 || meta.len() == 0 {
        return Err(invalid(
            "sealed VM artifact owner, links, or length invalid",
        ));
    }
    matches_entry(dir, OsStr::new(name), &file)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o400))?;
    Ok(file)
}

fn clone_sealed_artifact(
    source: &File,
    output_dir: &File,
    name: &str,
) -> Result<u64, RuntimeError> {
    let dest = File::from(
        fs::openat(
            output_dir,
            name,
            OFlags::CREATE | OFlags::EXCL | OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(std::io::Error::from)?,
    );
    dest.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    clone_template_file(source, &dest)?;
    dest.set_permissions(std::fs::Permissions::from_mode(0o400))?;
    dest.sync_all()?;
    matches_entry(output_dir, OsStr::new(name), &dest)?;
    let meta = dest.metadata()?;
    if meta.nlink() != 1 || meta.mode() & 0o777 != 0o400 || meta.len() == 0 {
        return Err(invalid("sealed artifact destination mode or links invalid"));
    }
    Ok(meta.len())
}

fn validate_verified_bundle_for_launch(
    bundle: &VerifiedTemplateBundle,
) -> Result<(), RuntimeError> {
    if bundle.verified_owner != 0 || bundle.dir.metadata()?.uid() != 0 {
        return Err(invalid("verified template bundle must be owned by root"));
    }
    let insp = bundle.inspection();
    if !insp.vcpus_match
        || !insp.memory_match
        || !insp.kernel_digest_match
        || !insp.rootfs_digest_match
        || !insp.stamps_valid
    {
        return Err(invalid("verified template bundle failed inspection checks"));
    }
    Ok(())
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
    #[allow(
        clippy::too_many_lines,
        reason = "end-to-end 2GiB+2GiB XFS ficlone staging invariant and latency test"
    )]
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
            0o400,
        );
        create_sparse_template_file(&template_dir, BASE_MEMORY_FILE, mem_bytes, b"FCMEM", 0o400);
        create_sparse_template_file(&template_dir, BASE_ROOTFS_FILE, disk_bytes, b"EXT4", 0o400);
        let hash_file = |name: &str| {
            let mut f = File::open(template_dir.join(name)).unwrap();
            let stamp = FileStamp::from_metadata(&f.metadata().unwrap());
            sha256_bounded_file(&mut f, &stamp).unwrap()
        };
        let manifest = TemplateSnapshotManifest {
            version: 1,
            vcpu_count: 2,
            memory_mib: 2048,
            kernel_sha256: "a".repeat(64),
            rootfs_sha256: "b".repeat(64),
            state_bytes: 4 * 1024 * 1024,
            memory_bytes: mem_bytes,
            disk_bytes,
            tenant_free_sealed: true,
            state_sha256: Some(hash_file(BASE_STATE_FILE)),
            memory_sha256: Some(hash_file(BASE_MEMORY_FILE)),
            disk_sha256: Some(hash_file(BASE_ROOTFS_FILE)),
        };
        write_template_manifest(&template_dir, &manifest, 0o400);
        std::fs::set_permissions(&template_dir, std::fs::Permissions::from_mode(0o500)).unwrap();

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
        std::fs::set_permissions(
            jail_dir.join("restore"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(&template_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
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

    fn write_template_manifest(dir: &Path, manifest: &TemplateSnapshotManifest, mode: u32) {
        let path = dir.join(TEMPLATE_MANIFEST_FILE);
        let bytes = serde_json::to_vec(manifest).unwrap();
        std::fs::write(&path, bytes).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn template_snapshot_manifest_round_trip_and_denies_unknown_fields() {
        let manifest = TemplateSnapshotManifest {
            version: 1,
            vcpu_count: 2,
            memory_mib: 512,
            kernel_sha256: "a".repeat(64),
            rootfs_sha256: "b".repeat(64),
            state_bytes: 1024,
            memory_bytes: 512 * 1_048_576,
            disk_bytes: 4096,
            tenant_free_sealed: true,
            state_sha256: Some("c".repeat(64)),
            memory_sha256: Some("d".repeat(64)),
            disk_sha256: Some("e".repeat(64)),
        };
        let encoded = serde_json::to_vec(&manifest).unwrap();
        let decoded: TemplateSnapshotManifest = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded, manifest);

        // Deserialization tolerates omitted digests as None, which bundle open rejects fail-closed.
        let legacy_json = serde_json::json!({
            "version": 1,
            "vcpu_count": 2,
            "memory_mib": 512,
            "kernel_sha256": "a".repeat(64),
            "rootfs_sha256": "b".repeat(64),
            "state_bytes": 1024,
            "memory_bytes": 512 * 1_048_576,
            "disk_bytes": 4096,
            "tenant_free_sealed": true
        });
        let legacy_decoded: TemplateSnapshotManifest = serde_json::from_value(legacy_json).unwrap();
        assert_eq!(legacy_decoded.state_sha256, None);
        assert_eq!(legacy_decoded.memory_sha256, None);
        assert_eq!(legacy_decoded.disk_sha256, None);

        let extra = serde_json::json!({
            "version": 1,
            "vcpu_count": 2,
            "memory_mib": 512,
            "kernel_sha256": "a".repeat(64),
            "rootfs_sha256": "b".repeat(64),
            "state_bytes": 1024,
            "memory_bytes": 512 * 1_048_576,
            "disk_bytes": 4096,
            "tenant_free_sealed": true,
            "extra": 1
        });
        assert!(serde_json::from_value::<TemplateSnapshotManifest>(extra).is_err());
    }

    fn build_sealed_test_bundle(dir: &Path, manifest: &TemplateSnapshotManifest) {
        std::fs::create_dir(dir).unwrap();
        create_sparse_template_file(dir, BASE_STATE_FILE, manifest.state_bytes, b"ST", 0o400);
        create_sparse_template_file(dir, BASE_MEMORY_FILE, manifest.memory_bytes, b"MM", 0o400);
        create_sparse_template_file(dir, BASE_ROOTFS_FILE, manifest.disk_bytes, b"RD", 0o400);
        let hash_file = |name: &str| {
            let mut file = File::open(dir.join(name)).unwrap();
            let stamp = FileStamp::from_metadata(&file.metadata().unwrap());
            sha256_bounded_file(&mut file, &stamp).unwrap()
        };
        let mut m = manifest.clone();
        if m.state_sha256.as_deref() == Some("") {
            m.state_sha256 = Some(hash_file(BASE_STATE_FILE));
        }
        if m.memory_sha256.as_deref() == Some("") {
            m.memory_sha256 = Some(hash_file(BASE_MEMORY_FILE));
        }
        if m.disk_sha256.as_deref() == Some("") {
            m.disk_sha256 = Some(hash_file(BASE_ROOTFS_FILE));
        }
        write_template_manifest(dir, &m, 0o400);
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    }

    fn flip_first_byte_preserving_len(dir: &Path, file_name: &str, expected_len: u64) {
        use std::io::{Seek as _, Write as _};
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.join(file_name);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        {
            let mut f = File::options().read(true).write(true).open(&path).unwrap();
            let mut first = [0_u8; 1];
            f.read_exact(&mut first).unwrap();
            first[0] ^= 0xff;
            f.seek(std::io::SeekFrom::Start(0)).unwrap();
            f.write_all(&first).unwrap();
            f.sync_all().unwrap();
            assert_eq!(f.metadata().unwrap().len(), expected_len);
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "covers valid, mismatch, unsealed, missing, writable, and corrupt bundle variants"
    )]
    fn inspect_template_snapshot_bundle_validates_all_dimensions() {
        let root_tmp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root_tmp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let uid = rustix::process::geteuid().as_raw();
        let kernel_sha = "1".repeat(64);
        let rootfs_sha = "2".repeat(64);
        let mem_mib = 128_u32;
        let mem_bytes = u64::from(mem_mib) * 1_048_576;

        let valid_manifest = TemplateSnapshotManifest {
            version: 1,
            vcpu_count: 2,
            memory_mib: mem_mib,
            kernel_sha256: kernel_sha.clone(),
            rootfs_sha256: rootfs_sha.clone(),
            state_bytes: 4096,
            memory_bytes: mem_bytes,
            disk_bytes: 8192,
            tenant_free_sealed: true,
            state_sha256: Some(String::new()),
            memory_sha256: Some(String::new()),
            disk_sha256: Some(String::new()),
        };

        let valid_dir = root_tmp.path().join("valid");
        build_sealed_test_bundle(&valid_dir, &valid_manifest);
        let inspect = |dir: &Path, vcpus: u8, mib: u32, k: &str, r: &str| {
            if super::super::super::check_trusted_path_for_owner(root_tmp.path(), uid).is_ok() {
                inspect_template_snapshot_bundle(dir, uid, vcpus, mib, k, r)
            } else {
                // On hosts where TMPDIR=/tmp (mode 01777), public entry must fail closed on untrusted ancestor.
                assert_eq!(
                    inspect_template_snapshot_bundle(dir, uid, vcpus, mib, k, r),
                    TemplateBundleInspection::failed()
                );
                open_and_inspect_template_snapshot_bundle_open(dir, uid, vcpus, mib, k, r)
                    .map_or_else(|_| TemplateBundleInspection::failed(), |b| b.inspection())
            }
        };

        assert_eq!(
            inspect(&valid_dir, 2, mem_mib, &kernel_sha, &rootfs_sha),
            TemplateBundleInspection {
                vcpus_match: true,
                memory_match: true,
                kernel_digest_match: true,
                rootfs_digest_match: true,
                stamps_valid: true,
            }
        );

        // Same-length 1-byte bitflip corruption of ANY of the 3 artifacts fails closed.
        for (file_name, expected_len) in [
            (BASE_STATE_FILE, 4096_u64),
            (BASE_MEMORY_FILE, mem_bytes),
            (BASE_ROOTFS_FILE, 8192_u64),
        ] {
            let corrupt_dir = root_tmp.path().join(format!("corrupt-{file_name}"));
            build_sealed_test_bundle(&corrupt_dir, &valid_manifest);
            flip_first_byte_preserving_len(&corrupt_dir, file_name, expected_len);
            assert!(
                !inspect(&corrupt_dir, 2, mem_mib, &kernel_sha, &rootfs_sha).stamps_valid,
                "1-byte bitflip in {file_name} must fail inspection"
            );
            assert!(
                open_and_inspect_template_snapshot_bundle_open(
                    &corrupt_dir,
                    uid,
                    2,
                    mem_mib,
                    &kernel_sha,
                    &rootfs_sha,
                )
                .is_err(),
                "1-byte bitflip in {file_name} must fail open_and_inspect"
            );
            std::fs::set_permissions(&corrupt_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }

        // Mismatched vcpus, memory, kernel, rootfs
        assert_eq!(
            inspect(&valid_dir, 4, 256, &"9".repeat(64), &"8".repeat(64)),
            TemplateBundleInspection {
                vcpus_match: false,
                memory_match: false,
                kernel_digest_match: false,
                rootfs_digest_match: false,
                stamps_valid: true,
            }
        );

        // tenant_free_sealed: false
        let unsealed_dir = root_tmp.path().join("unsealed");
        let mut unsealed_manifest = valid_manifest.clone();
        unsealed_manifest.tenant_free_sealed = false;
        build_sealed_test_bundle(&unsealed_dir, &unsealed_manifest);
        assert!(!inspect(&unsealed_dir, 2, mem_mib, &kernel_sha, &rootfs_sha).stamps_valid);

        // Missing file (base-state.bin absent)
        let missing_dir = root_tmp.path().join("missing");
        build_sealed_test_bundle(&missing_dir, &valid_manifest);
        std::fs::set_permissions(&missing_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_file(missing_dir.join(BASE_STATE_FILE)).unwrap();
        std::fs::set_permissions(&missing_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        assert!(!inspect(&missing_dir, 2, mem_mib, &kernel_sha, &rootfs_sha).stamps_valid);

        // Writable file mode (0o620) -> stamps_valid: false
        let writable_file_dir = root_tmp.path().join("writable-file");
        build_sealed_test_bundle(&writable_file_dir, &valid_manifest);
        std::fs::set_permissions(&writable_file_dir, std::fs::Permissions::from_mode(0o700))
            .unwrap();
        std::fs::set_permissions(
            writable_file_dir.join(BASE_MEMORY_FILE),
            std::fs::Permissions::from_mode(0o620),
        )
        .unwrap();
        std::fs::set_permissions(&writable_file_dir, std::fs::Permissions::from_mode(0o500))
            .unwrap();
        let writable_file = inspect(&writable_file_dir, 2, mem_mib, &kernel_sha, &rootfs_sha);
        assert!(!writable_file.stamps_valid);
        assert!(!writable_file.memory_match);

        // Writable directory mode (0o720) -> all false
        let writable_dir = root_tmp.path().join("writable-dir");
        build_sealed_test_bundle(&writable_dir, &valid_manifest);
        std::fs::set_permissions(&writable_dir, std::fs::Permissions::from_mode(0o720)).unwrap();
        assert_eq!(
            inspect(&writable_dir, 2, mem_mib, &kernel_sha, &rootfs_sha),
            TemplateBundleInspection::failed()
        );

        for dir in [
            &valid_dir,
            &unsealed_dir,
            &missing_dir,
            &writable_file_dir,
            &writable_dir,
        ] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    #[test]
    fn b6_missing_or_malformed_sha256_fails_closed() {
        let root_tmp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root_tmp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let uid = rustix::process::geteuid().as_raw();
        let kernel_sha = "1".repeat(64);
        let rootfs_sha = "2".repeat(64);
        let mem_mib = 1_u32;
        let mem_bytes = u64::from(mem_mib) * 1_048_576;

        let base_manifest = TemplateSnapshotManifest {
            version: 1,
            vcpu_count: 2,
            memory_mib: mem_mib,
            kernel_sha256: kernel_sha.clone(),
            rootfs_sha256: rootfs_sha.clone(),
            state_bytes: 4096,
            memory_bytes: mem_bytes,
            disk_bytes: 8192,
            tenant_free_sealed: true,
            state_sha256: Some(String::new()),
            memory_sha256: Some(String::new()),
            disk_sha256: Some(String::new()),
        };

        for case in [
            "none-state",
            "none-memory",
            "none-disk",
            "badhex-state",
            "short-memory",
            "upper-disk",
        ] {
            let mut m = base_manifest.clone();
            match case {
                "none-state" => m.state_sha256 = None,
                "none-memory" => m.memory_sha256 = None,
                "none-disk" => m.disk_sha256 = None,
                "badhex-state" => m.state_sha256 = Some("g".repeat(64)),
                "short-memory" => m.memory_sha256 = Some("a".repeat(63)),
                "upper-disk" => m.disk_sha256 = Some("A".repeat(64)),
                _ => unreachable!(),
            }
            let dir = root_tmp.path().join(case);
            build_sealed_test_bundle(&dir, &m);
            assert!(
                open_and_inspect_template_snapshot_bundle_open(
                    &dir,
                    uid,
                    2,
                    mem_mib,
                    &kernel_sha,
                    &rootfs_sha,
                )
                .is_err(),
                "{case}: open_and_inspect must reject missing/malformed digest"
            );
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    #[test]
    fn b6_mismatched_image_digests_and_non_root_owner_fail_launch_validation() {
        let root_tmp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root_tmp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let uid = rustix::process::geteuid().as_raw();
        let kernel_sha = "1".repeat(64);
        let rootfs_sha = "2".repeat(64);
        let wrong_sha = "9".repeat(64);
        let mem_mib = 1_u32;
        let mem_bytes = u64::from(mem_mib) * 1_048_576;

        let manifest = TemplateSnapshotManifest {
            version: 1,
            vcpu_count: 2,
            memory_mib: mem_mib,
            kernel_sha256: kernel_sha.clone(),
            rootfs_sha256: rootfs_sha.clone(),
            state_bytes: 4096,
            memory_bytes: mem_bytes,
            disk_bytes: 8192,
            tenant_free_sealed: true,
            state_sha256: Some(String::new()),
            memory_sha256: Some(String::new()),
            disk_sha256: Some(String::new()),
        };

        let dir = root_tmp.path().join("mismatch-and-owner");
        build_sealed_test_bundle(&dir, &manifest);

        let kernel_mismatch = open_and_inspect_template_snapshot_bundle_open(
            &dir,
            uid,
            2,
            mem_mib,
            &wrong_sha,
            &rootfs_sha,
        )
        .unwrap();
        assert!(!kernel_mismatch.inspection().kernel_digest_match);
        assert!(validate_verified_bundle_for_launch(&kernel_mismatch).is_err());

        let rootfs_mismatch = open_and_inspect_template_snapshot_bundle_open(
            &dir,
            uid,
            2,
            mem_mib,
            &kernel_sha,
            &wrong_sha,
        )
        .unwrap();
        assert!(!rootfs_mismatch.inspection().rootfs_digest_match);
        assert!(validate_verified_bundle_for_launch(&rootfs_mismatch).is_err());

        let mut matching = open_and_inspect_template_snapshot_bundle_open(
            &dir,
            uid,
            2,
            mem_mib,
            &kernel_sha,
            &rootfs_sha,
        )
        .unwrap();
        assert!(matching.inspection().kernel_digest_match);
        assert!(matching.inspection().rootfs_digest_match);
        // Non-root verified_owner must be rejected fail-closed even when all inspection flags are true.
        matching.verified_owner = 1000;
        assert!(validate_verified_bundle_for_launch(&matching).is_err());

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn b6_bundle_integrity_permissions_and_hardlinks_fail_closed() {
        let root_tmp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root_tmp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let uid = rustix::process::geteuid().as_raw();
        let kernel_sha = "1".repeat(64);
        let rootfs_sha = "2".repeat(64);
        let mem_mib = 1_u32;
        let mem_bytes = u64::from(mem_mib) * 1_048_576;

        let base_manifest = TemplateSnapshotManifest {
            version: 1,
            vcpu_count: 2,
            memory_mib: mem_mib,
            kernel_sha256: kernel_sha.clone(),
            rootfs_sha256: rootfs_sha.clone(),
            state_bytes: 4096,
            memory_bytes: mem_bytes,
            disk_bytes: 8192,
            tenant_free_sealed: true,
            state_sha256: Some(String::new()),
            memory_sha256: Some(String::new()),
            disk_sha256: Some(String::new()),
        };

        for file_mode in [0o444_u32, 0o600_u32] {
            let dir = root_tmp.path().join(format!("file-mode-{file_mode:o}"));
            build_sealed_test_bundle(&dir, &base_manifest);
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::set_permissions(
                dir.join(BASE_ROOTFS_FILE),
                std::fs::Permissions::from_mode(file_mode),
            )
            .unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
            assert!(
                open_and_inspect_template_snapshot_bundle_open(
                    &dir,
                    uid,
                    2,
                    mem_mib,
                    &kernel_sha,
                    &rootfs_sha,
                )
                .is_err(),
                "file mode {file_mode:o} must fail BundleIntegrity"
            );
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }

        for dir_mode in [0o555_u32, 0o700_u32] {
            let dir = root_tmp.path().join(format!("dir-mode-{dir_mode:o}"));
            build_sealed_test_bundle(&dir, &base_manifest);
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(dir_mode)).unwrap();
            assert!(
                open_and_inspect_template_snapshot_bundle_open(
                    &dir,
                    uid,
                    2,
                    mem_mib,
                    &kernel_sha,
                    &rootfs_sha,
                )
                .is_err(),
                "dir mode {dir_mode:o} must fail BundleIntegrity"
            );
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }

        let hardlink_dir = root_tmp.path().join("hardlink");
        build_sealed_test_bundle(&hardlink_dir, &base_manifest);
        std::fs::set_permissions(&hardlink_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::hard_link(
            hardlink_dir.join(BASE_STATE_FILE),
            root_tmp.path().join("extra-link"),
        )
        .unwrap();
        std::fs::set_permissions(&hardlink_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        assert!(
            open_and_inspect_template_snapshot_bundle_open(
                &hardlink_dir,
                uid,
                2,
                mem_mib,
                &kernel_sha,
                &rootfs_sha,
            )
            .is_err(),
            "hardlinked template artifact (nlink == 2) must fail BundleIntegrity"
        );
        std::fs::set_permissions(&hardlink_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn b6_parent_symlink_swap_after_open_preserves_verified_fds() {
        use std::io::Seek as _;

        let root_tmp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root_tmp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let uid = rustix::process::geteuid().as_raw();
        let kernel_sha = "1".repeat(64);
        let rootfs_sha = "2".repeat(64);
        let mem_mib = 1_u32;
        let mem_bytes = u64::from(mem_mib) * 1_048_576;
        let manifest = TemplateSnapshotManifest {
            version: 1,
            vcpu_count: 2,
            memory_mib: mem_mib,
            kernel_sha256: kernel_sha.clone(),
            rootfs_sha256: rootfs_sha.clone(),
            state_bytes: 4096,
            memory_bytes: mem_bytes,
            disk_bytes: 8192,
            tenant_free_sealed: true,
            state_sha256: Some(String::new()),
            memory_sha256: Some(String::new()),
            disk_sha256: Some(String::new()),
        };

        let real_parent = root_tmp.path().join("real-parent");
        let tampered_parent = root_tmp.path().join("tampered-parent");
        std::fs::create_dir(&real_parent).unwrap();
        std::fs::create_dir(&tampered_parent).unwrap();

        let real_bundle = real_parent.join("bundle");
        let tampered_bundle = tampered_parent.join("bundle");
        build_sealed_test_bundle(&real_bundle, &manifest);
        build_sealed_test_bundle(&tampered_bundle, &manifest);
        flip_first_byte_preserving_len(&tampered_bundle, BASE_STATE_FILE, 4096);
        flip_first_byte_preserving_len(&tampered_bundle, BASE_MEMORY_FILE, mem_bytes);
        flip_first_byte_preserving_len(&tampered_bundle, BASE_ROOTFS_FILE, 8192);

        let parent_link = root_tmp.path().join("active-parent");
        std::os::unix::fs::symlink(&real_parent, &parent_link).unwrap();
        let linked_bundle = parent_link.join("bundle");

        // Public entry must reject symlinked ancestor path.
        assert!(
            open_and_inspect_template_snapshot_bundle(
                &linked_bundle,
                uid,
                2,
                mem_mib,
                &kernel_sha,
                &rootfs_sha,
            )
            .is_err()
        );

        // Open and verify through the parent symlink once, then swap the parent
        // symlink to the tampered directory before consuming the returned FDs.
        let mut bundle = open_and_inspect_template_snapshot_bundle_open(
            &linked_bundle,
            uid,
            2,
            mem_mib,
            &kernel_sha,
            &rootfs_sha,
        )
        .unwrap();
        assert_eq!(
            bundle.inspection(),
            TemplateBundleInspection {
                vcpus_match: true,
                memory_match: true,
                kernel_digest_match: true,
                rootfs_digest_match: true,
                stamps_valid: true,
            }
        );

        std::fs::remove_file(&parent_link).unwrap();
        std::os::unix::fs::symlink(&tampered_parent, &parent_link).unwrap();

        // Swapping the parent symlink must fail a fresh inspect, while the
        // already-open FDs remain rewound to offset 0 with the original bytes.
        assert!(
            open_and_inspect_template_snapshot_bundle_open(
                &linked_bundle,
                uid,
                2,
                mem_mib,
                &kernel_sha,
                &rootfs_sha,
            )
            .is_err()
        );
        for (file, expected_prefix) in [
            (&mut bundle.base_state, b"ST".as_slice()),
            (&mut bundle.base_mem, b"MM".as_slice()),
            (&mut bundle.base_rootfs, b"RD".as_slice()),
        ] {
            assert_eq!(file.stream_position().unwrap(), 0);
            let mut prefix = [0_u8; 2];
            file.read_exact(&mut prefix).unwrap();
            assert_eq!(&prefix, expected_prefix);
        }

        std::fs::set_permissions(&real_bundle, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&tampered_bundle, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn template_seal_and_create_enforce_sentinel_mmds_contract() {
        assert_eq!(TEMPLATE_SEAL_ZERO_HASH.len(), 128);
        assert!(TEMPLATE_SEAL_ZERO_HASH.bytes().all(|b| b == b'0'));
        assert_eq!(TEMPLATE_SEAL_INSTANCE_ID, "verinest-template-seal");

        let root_tmp = tempfile::tempdir().unwrap();
        let make_runtime = |guest_id: &str, hash: &str| Runtime {
            config: crate::RuntimeConfig {
                guest_instance_id: guest_id.into(),
                workcheckpoint_legacy_mmio: false,
                workcheckpoint_kernel: None,
                console_policy: None,
                host_slot: None,
                jailer: PathBuf::from("/usr/bin/jailer"),
                firecracker: PathBuf::from("/usr/bin/firecracker"),
                chroot_base: root_tmp.path().join("chroot"),
                kernel: root_tmp.path().join("vmlinux"),
                rootfs: root_tmp.path().join("rootfs.ext4"),
                vm_uid: 65000,
                vm_gid: 65000,
                vcpu_count: 1,
                memory_mib: 128,
                host_resources: None,
                private_netns: Some(PathBuf::from("/run/netns/vm-test")),
                access_token_hash: Some(hash.into()),
            },
        };
        let real_hash = "a".repeat(128);
        let spec = TemplateSnapshotSpec::for_fast_create(
            root_tmp.path().join("tpl"),
            128,
            Duration::from_secs(5),
        );

        for (bad_id, bad_hash) in [
            (TEMPLATE_SEAL_INSTANCE_ID, real_hash.as_str()),
            ("sb-real-1", TEMPLATE_SEAL_ZERO_HASH),
            (TEMPLATE_SEAL_INSTANCE_ID, TEMPLATE_SEAL_ZERO_HASH),
        ] {
            let err = make_runtime(bad_id, bad_hash)
                .create_from_template_snapshot_with_handoff(
                    "vm-test",
                    &spec.template_dir,
                    None,
                    true,
                    true,
                    spec.timeout,
                    None,
                )
                .unwrap_err();
            assert!(
                matches!(err, RuntimeError::InvalidConfiguration(_)),
                "create must reject ({bad_id}, hash), got {err:?}"
            );
        }

        // Both public seal_base_template_snapshot and inner enforce exact sentinel identity AND all-zero hash.
        let out_dir = root_tmp.path().join("out");
        std::fs::create_dir(&out_dir).unwrap();
        let out_fd = File::open(&out_dir).unwrap();
        for (bad_id, bad_hash) in [
            ("sb-real-1", TEMPLATE_SEAL_ZERO_HASH),
            (TEMPLATE_SEAL_INSTANCE_ID, real_hash.as_str()),
            ("sb-real-1", real_hash.as_str()),
        ] {
            let err_pub = make_runtime(bad_id, bad_hash)
                .seal_base_template_snapshot("sp-seal-1", &out_dir, Duration::from_secs(5))
                .unwrap_err();
            assert!(
                matches!(err_pub, RuntimeError::InvalidConfiguration(_)),
                "public seal_base_template_snapshot must reject ({bad_id}, hash), got {err_pub:?}"
            );
            let err = make_runtime(bad_id, bad_hash)
                .seal_base_template_inner("sp-seal-1", &out_dir, &out_fd, Duration::from_secs(5))
                .unwrap_err();
            assert!(
                matches!(err, RuntimeError::InvalidConfiguration(_)),
                "seal_base_template_inner must reject ({bad_id}, hash), got {err:?}"
            );
        }
        // Valid sentinel config MUST pass the public guard (failing later on missing test image, not sentinel check).
        let valid_err = make_runtime(TEMPLATE_SEAL_INSTANCE_ID, TEMPLATE_SEAL_ZERO_HASH)
            .seal_base_template_snapshot("sp-seal-1", &out_dir, Duration::from_secs(5))
            .unwrap_err();
        assert!(
            !matches!(
                valid_err,
                RuntimeError::InvalidConfiguration(
                    "template seal requires tenant-free sentinel MMDS identity and zero token hash"
                )
            ),
            "valid sentinel config must not fail sentinel guard, got {valid_err:?}"
        );
    }
}
