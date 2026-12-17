//! Load one protected Full into one never-reused candidate; never cold boot it.
//! Durable claim/pins/MayHaveExecuted are controller obligations, not inferred
//! from a path, this physical record, or a paused response.
use super::{
    OriginalPauseObservation, Runtime, RuntimeConfig, RuntimeError, RuntimeProcessIdentity,
    SnapshotLayout, boot_plan::BootPlan, copy_private_kernel, read_trusted_record, validate_id,
    validate_socket_path, verify_workcheckpoint_legacy_kernel,
};
use crate::snapshot_store::{FileStamp, SnapshotArtifact, SnapshotBundle, matches_entry};
use rustix::fs::{self, Mode, OFlags};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::File,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

#[path = "snapshot_restore/balloon.rs"]
pub mod balloon;
#[path = "snapshot_restore/template_create.rs"]
pub mod template_create;
#[path = "snapshot_restore/uffd.rs"]
pub mod uffd;

/// Physical state of the same candidate. Exited does not permit replaying its
/// source: the controller's irreversible execution marker decides state loss.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadedSnapshotState {
    Paused,
    Running,
    Exited,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedSnapshotObservation {
    pub process: RuntimeProcessIdentity,
    pub state: LoadedSnapshotState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RestoreIntent {
    version: u32,
    resource_id: String,
    pub(super) config: RuntimeConfig,
    directory_key: [u8; 32],
    manifest_sha256: [u8; 32],
    work_sha256: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    protected_boot_plan: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    track_dirty_pages: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LoadedRecord {
    intent_sha256: [u8; 32],
    process: RuntimeProcessIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    diff_parent: Option<FileStamp>,
}

#[derive(Clone, Copy)]
pub struct SnapshotRestoreOptions {
    pub timeout: Duration,
    pub track_dirty_pages: bool,
    /// Protected compatibility digest from the committed Full work. Required
    /// for the legacy `workcheckpoint` profile and absent for ordinary restore.
    pub protected_boot_plan: Option<[u8; 32]>,
}

fn invalid(message: &'static str) -> RuntimeError {
    RuntimeError::IdentityMismatch(message)
}

/// Pure boot-plan compatibility guard for `require_snapshot_boot_plan`.
pub(crate) fn restore_boot_plan_valid(
    legacy_mmio: bool,
    protected_matches_expected_legacy: bool,
    protected_is_none: bool,
) -> bool {
    if legacy_mmio {
        protected_matches_expected_legacy
    } else {
        protected_is_none
    }
}

/// Pure version/id/config/digest/boot-plan guard for `RestoreIntent::require`.
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn restore_intent_valid(
    version: u32,
    same_resource_id: bool,
    same_config: bool,
    same_manifest_sha256: bool,
    same_work_sha256: bool,
    boot_plan_ok: bool,
) -> bool {
    version == 1
        && same_resource_id
        && same_config
        && same_manifest_sha256
        && same_work_sha256
        && boot_plan_ok
}

/// Pure loaded-record binding check (`tracked_restore_parent` & `observe_loaded_snapshot`).
pub(crate) fn loaded_record_matches(same_intent_sha256: bool, same_process: bool) -> bool {
    same_intent_sha256 && same_process
}

/// Pure restore API timeout guard (`1s <= timeout <= 300s`).
pub(crate) fn restore_timeout_valid(secs: u64, nanos: u32) -> bool {
    if secs < 1 {
        return false;
    }
    secs < 300 || (secs == 300 && nanos == 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActivationStep {
    SendResume,
    AlreadyRunning,
}

/// Pure pre-activation transition decision for `activate_loaded_snapshot` /
/// `activate_same_loaded_candidate`: rejects foreign process or exited candidate,
/// resumes `Paused`, and avoids redundant resume on already `Running`.
pub(crate) fn decide_activation_step(
    before_state: LoadedSnapshotState,
    same_expected_process: bool,
) -> Option<ActivationStep> {
    if !same_expected_process {
        return None;
    }
    match before_state {
        LoadedSnapshotState::Paused => Some(ActivationStep::SendResume),
        LoadedSnapshotState::Running => Some(ActivationStep::AlreadyRunning),
        LoadedSnapshotState::Exited => None,
    }
}

/// Pure post-activation confirmation guard: must observe the exact same process in `Running`.
pub(crate) fn accepts_activation_outcome(
    same_process: bool,
    after_state: LoadedSnapshotState,
) -> bool {
    same_process && after_state == LoadedSnapshotState::Running
}

/// Pure invariant for Firecracker snapshot load requests: never auto-resumes or remaps network.
pub(crate) fn load_request_paused_only(
    resume_vm: bool,
    clock_realtime: bool,
    network_overrides_empty: bool,
) -> bool {
    !resume_vm && !clock_realtime && network_overrides_empty
}

pub(super) fn require_snapshot_boot_plan(
    config: &RuntimeConfig,
    protected: Option<[u8; 32]>,
) -> Result<(), RuntimeError> {
    let ok = if config.workcheckpoint_legacy_mmio {
        let expected = BootPlan::for_runtime(config).digest()?;
        restore_boot_plan_valid(true, protected == Some(expected), protected.is_none())
    } else {
        restore_boot_plan_valid(false, false, protected.is_none())
    };
    if ok {
        return Ok(());
    }
    Err(invalid("restore requested boot plan differs"))
}

fn require_snapshot_version(response: &[u8]) -> Result<(), RuntimeError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Version {
        firecracker_version: String,
    }
    let version: Version = serde_json::from_slice(response)?;
    if version.firecracker_version != "1.16.1" {
        return Err(invalid(
            "snapshot requires the Firecracker 1.16.1 interface",
        ));
    }
    Ok(())
}

pub(super) fn sync_restore_staging(root: &File, backing: &File) -> Result<(), RuntimeError> {
    match fs::syncfs(root) {
        Ok(()) => Ok(()),
        Err(rustix::io::Errno::NOSYS | rustix::io::Errno::OPNOTSUPP) => {
            backing.sync_all()?;
            root.sync_all()?;
            Ok(())
        }
        Err(error) => Err(std::io::Error::from(error).into()),
    }
}

fn load_request_with_backend(
    track_dirty_pages: bool,
    mem_backend: &uffd::MemBackend,
) -> Result<Vec<u8>, RuntimeError> {
    let request = uffd::SnapshotLoadRequest::new(
        "/restore/restore-state.bin",
        mem_backend.clone(),
        track_dirty_pages,
        false,
    )?;
    if !load_request_paused_only(
        request.resume_vm,
        request.clock_realtime,
        request.network_overrides.is_empty(),
    ) {
        return Err(invalid(
            "snapshot load must remain paused without network remap",
        ));
    }
    request.to_json_bytes()
}

#[cfg(test)]
fn load_request(track_dirty_pages: bool) -> serde_json::Value {
    // Fixed Firecracker 1.16.1 interface. No request-controlled file paths,
    // implicit auto-resume, UFFD handler or network remapping.
    serde_json::to_value(uffd::SnapshotLoadRequest::default_paused_file(
        track_dirty_pages,
    ))
    .expect("fixed SnapshotLoadRequest always serializes")
}

// Keep the actual state-dependent resume decision shared with the interruption
// regression. The caller still holds the original helper gate and intent.
pub(super) fn activate_same_loaded_candidate(
    before: &LoadedSnapshotObservation,
    expected: &RuntimeProcessIdentity,
    resume: impl FnOnce() -> Result<(), RuntimeError>,
    observe: impl FnOnce() -> Result<LoadedSnapshotObservation, RuntimeError>,
) -> Result<LoadedSnapshotObservation, RuntimeError> {
    match decide_activation_step(before.state, before.process == *expected) {
        Some(ActivationStep::SendResume) => resume()?,
        Some(ActivationStep::AlreadyRunning) => {}
        None => return Err(invalid("restore candidate exited")),
    }
    let after = observe()?;
    if !accepts_activation_outcome(after.process == before.process, after.state) {
        return Err(invalid(
            "restore activation not observed on original candidate",
        ));
    }
    Ok(after)
}

impl RestoreIntent {
    fn digest(&self) -> Result<[u8; 32], RuntimeError> {
        Ok(Sha256::digest(serde_json::to_vec(self)?).into())
    }
    fn require(
        &self,
        runtime: &Runtime,
        id: &str,
        manifest: [u8; 32],
        work: [u8; 32],
    ) -> Result<(), RuntimeError> {
        let boot_plan_ok =
            require_snapshot_boot_plan(&runtime.config, self.protected_boot_plan).is_ok();
        if !restore_intent_valid(
            self.version,
            self.resource_id == id,
            self.config == runtime.config,
            self.manifest_sha256 == manifest,
            self.work_sha256 == work,
            boot_plan_ok,
        ) {
            return Err(invalid("restore candidate intent differs"));
        }
        require_snapshot_boot_plan(&runtime.config, self.protected_boot_plan)
    }
}

impl Runtime {
    pub(super) fn tracked_restore(
        &self,
        id: &str,
    ) -> Result<Option<(PathBuf, RestoreIntent)>, RuntimeError> {
        validate_id(id)?;
        let claim = self.config.chroot_base.join(".claims").join(id);
        match read_trusted_record::<RestoreIntent>(&claim.join("restore-intent.json")) {
            Ok(intent) if intent.version != 1 || intent.resource_id != id => {
                Err(invalid("tracked restore intent differs"))
            }
            Ok(intent) => {
                require_snapshot_boot_plan(&self.config, intent.protected_boot_plan)?;
                Ok(intent.track_dirty_pages.then_some((claim, intent)))
            }
            Err(RuntimeError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub(super) fn tracked_restore_parent(
        claim: &Path,
        intent: &RestoreIntent,
        process: &RuntimeProcessIdentity,
    ) -> Result<Option<FileStamp>, RuntimeError> {
        match read_trusted_record::<LoadedRecord>(&claim.join("restore-loaded.json")) {
            Ok(loaded)
                if loaded_record_matches(
                    loaded.intent_sha256 == intent.digest()?,
                    loaded.process == *process,
                ) =>
            {
                Ok(loaded.diff_parent)
            }
            Ok(_) => Err(invalid("dirty capture loaded process or intent differs")),
            Err(RuntimeError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// Issue the only load for a fresh candidate, with data access closed.
    /// The caller has durably acquired unique authority, source pin and space
    /// for private RAM/disk/state before entry. Existing claims are rejected;
    /// after any error use `observe_loaded_snapshot` on this same candidate.
    /// The private RAM File backend lives until exact VMM exit and jail cleanup.
    /// Neither a successful return nor dropping `bundle` ends that obligation.
    /// # Errors
    /// Every error preserves the claim, source and partial private materials.
    pub fn load_paused_snapshot(
        &self,
        id: &str,
        bundle: &SnapshotBundle,
        layout: &SnapshotLayout,
        manifest_sha256: [u8; 32],
        work_sha256: [u8; 32],
        options: SnapshotRestoreOptions,
    ) -> Result<LoadedSnapshotObservation, RuntimeError> {
        self.load_paused_snapshot_inner(
            id,
            bundle,
            layout,
            manifest_sha256,
            work_sha256,
            options,
            &uffd::MemBackend::default_restore_file(),
            |_, _| Ok(()),
        )
    }

    /// Issue a single paused snapshot load backed by a host `userfaultfd` pager
    /// listening on `uffd_uds_path` inside the jailer chroot.
    ///
    /// `prepare_uffd` is invoked with `(jail_root, restore_memory_path)` after
    /// private backing files are cloned and synced, immediately before
    /// `PUT /snapshot/load`.
    /// # Errors
    /// Every error preserves the claim, source and partial private materials.
    #[allow(clippy::too_many_arguments)]
    pub fn load_paused_snapshot_with_uffd(
        &self,
        id: &str,
        bundle: &SnapshotBundle,
        layout: &SnapshotLayout,
        manifest_sha256: [u8; 32],
        work_sha256: [u8; 32],
        options: SnapshotRestoreOptions,
        uffd_uds_path: &str,
        prepare_uffd: impl FnOnce(&Path, &Path) -> Result<(), RuntimeError>,
    ) -> Result<LoadedSnapshotObservation, RuntimeError> {
        if options.track_dirty_pages {
            return Err(RuntimeError::InvalidConfiguration(
                "UFFD memory backend does not support dirty-page diff tracking",
            ));
        }
        let mem_backend = uffd::MemBackend::Uffd {
            uds_path: uffd_uds_path.to_owned(),
        };
        mem_backend.validate()?;
        self.load_paused_snapshot_inner(
            id,
            bundle,
            layout,
            manifest_sha256,
            work_sha256,
            options,
            &mem_backend,
            prepare_uffd,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn load_paused_snapshot_inner(
        &self,
        id: &str,
        bundle: &SnapshotBundle,
        layout: &SnapshotLayout,
        manifest_sha256: [u8; 32],
        work_sha256: [u8; 32],
        options: SnapshotRestoreOptions,
        mem_backend: &uffd::MemBackend,
        prepare_uffd: impl FnOnce(&Path, &Path) -> Result<(), RuntimeError>,
    ) -> Result<LoadedSnapshotObservation, RuntimeError> {
        mem_backend.validate()?;
        let SnapshotRestoreOptions {
            timeout,
            track_dirty_pages,
            protected_boot_plan,
        } = options;
        if track_dirty_pages && matches!(mem_backend, uffd::MemBackend::Uffd { .. }) {
            return Err(RuntimeError::InvalidConfiguration(
                "UFFD memory backend does not support dirty-page diff tracking",
            ));
        }
        require_snapshot_boot_plan(&self.config, protected_boot_plan)?;
        if !restore_timeout_valid(timeout.as_secs(), timeout.subsec_nanos()) {
            return Err(invalid("restore API timeout"));
        }
        validate_id(id)?;
        self.validate_network_id(id)?;
        validate_socket_path(&self.socket_path(id))?;
        layout.store_for_runtime(&self.config.chroot_base)?;
        bundle.verify_unchanged()?;
        if bundle.manifest_sha256() != manifest_sha256 {
            return Err(invalid("restore original full manifest digest"));
        }
        // Validate the fixed template kernel, but never copy its pristine disk
        // over the saved writable drive.
        super::check_trusted_path(&self.config.kernel)?;
        let intent = RestoreIntent {
            version: 1,
            resource_id: id.into(),
            config: self.config.clone(),
            directory_key: *bundle.directory_key(),
            manifest_sha256,
            work_sha256,
            protected_boot_plan,
            track_dirty_pages,
        };
        let claim = self.claim_resource(id)?;
        self.write_new_record(&claim.join("restore-intent.json"), &intent)?;
        self.reserve_jail(id, 0)?;
        self.prepare_cgroup(id)?;
        if self.config.private_netns.is_some() {
            self.prepare_private_network(id, &claim)?;
        }
        // Network helpers have completed; hold the original exclusive gate
        // across process launch, private clones and the load API exchange.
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
        self.stage_restore_kernel(id, &root, protected_boot_plan.is_some())?;
        let backing = self.stage_restore_backing(&root, layout, bundle)?;
        let diff_parent =
            self.prepare_restore_memory_backing(&backing, track_dirty_pages, mem_backend)?;
        bundle.clone_for_restore(
            &root,
            SnapshotArtifact::Disk(0),
            self.config.vm_uid,
            self.config.vm_gid,
        )?;
        sync_restore_staging(&root, &backing)?;
        let jail_root_path = self.root_path(id);
        prepare_uffd(
            &jail_root_path,
            &jail_root_path.join("restore").join("restore-memory.bin"),
        )?;
        self.require_launch_jail(id, 0)?;
        bundle.verify_unchanged()?;
        if track_dirty_pages || protected_boot_plan.is_some() {
            require_snapshot_version(&self.api(id, "GET", "/version", None)?)?;
        }
        let load_bytes = load_request_with_backend(track_dirty_pages, mem_backend)?;
        self.api_with_timeout(id, "PUT", "/snapshot/load", Some(&load_bytes), timeout)?;
        let observed = self.observe_loaded_snapshot(id, manifest_sha256, work_sha256)?;
        if observed.state != LoadedSnapshotState::Paused {
            return Err(invalid("load did not leave exact candidate paused"));
        }
        if let Some((memory, stamp)) = &diff_parent {
            matches_entry(&root, std::ffi::OsStr::new("restore"), &backing)?;
            matches_entry(&backing, std::ffi::OsStr::new("restore-memory.bin"), memory)?;
            if FileStamp::from_metadata(&memory.metadata()?) != *stamp {
                return Err(invalid(
                    "dirty restore backing changed during snapshot load",
                ));
            }
        }
        let loaded = LoadedRecord {
            intent_sha256: intent.digest()?,
            process: observed.process.clone(),
            diff_parent: diff_parent.map(|(_, stamp)| stamp),
        };
        self.write_new_record(&claim.join("restore-loaded.json"), &loaded)?;
        Ok(observed)
    }

    fn stage_restore_kernel(
        &self,
        id: &str,
        root: &File,
        protected: bool,
    ) -> Result<(), RuntimeError> {
        let mut kernel = copy_private_kernel(
            &self.config.kernel,
            &self.root_path(id).join("vmlinux"),
            self.config.vm_uid,
            self.config.vm_gid,
        )?;
        if protected {
            let (sha256, bytes) = self
                .config
                .workcheckpoint_kernel_identity()
                .ok_or_else(|| invalid("missing protected restore kernel profile"))?;
            verify_workcheckpoint_legacy_kernel(&mut kernel, sha256, bytes)?;
            matches_entry(root, OsStr::new("vmlinux"), &kernel)?;
        }
        Ok(())
    }

    fn prepare_restore_memory_backing(
        &self,
        backing: &File,
        track_dirty_pages: bool,
        mem_backend: &uffd::MemBackend,
    ) -> Result<Option<(File, FileStamp)>, RuntimeError> {
        let use_file_backend = matches!(mem_backend, uffd::MemBackend::File { .. });
        if track_dirty_pages {
            let (memory, stamp) = self.restored_memory_backing(backing)?;
            if use_file_backend {
                uffd::advise_lazy_file_backing(&memory)?;
            }
            return Ok(Some((memory, stamp)));
        }
        if use_file_backend {
            let memory = File::from(
                fs::openat(
                    backing,
                    "restore-memory.bin",
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(std::io::Error::from)?,
            );
            uffd::advise_lazy_file_backing(&memory)?;
        }
        Ok(None)
    }

    fn stage_restore_backing(
        &self,
        root: &File,
        layout: &SnapshotLayout,
        bundle: &SnapshotBundle,
    ) -> Result<File, RuntimeError> {
        // Private File backing is charged to the same enforced material
        // project BEFORE RAM/state files acquire shared extents. The writable disk
        // remains in the separately reserved runtime position.
        fs::mkdirat(root, "restore", Mode::RWXU).map_err(std::io::Error::from)?;
        let backing = File::from(
            fs::openat(
                root,
                "restore",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(std::io::Error::from)?,
        );
        layout.assign_new_capture_project(&backing)?;
        for role in [SnapshotArtifact::State, SnapshotArtifact::Memory] {
            bundle.clone_for_restore(&backing, role, self.config.vm_uid, self.config.vm_gid)?;
        }
        fs::fchown(
            &backing,
            Some(rustix::process::Uid::from_raw(self.config.vm_uid)),
            Some(rustix::process::Gid::from_raw(self.config.vm_gid)),
        )
        .map_err(std::io::Error::from)?;
        backing.set_permissions(std::fs::Permissions::from_mode(0o500))?;
        Ok(backing)
    }

    /// Read only the existing intent/process. No load, fallback, new VM, file
    /// copying or fresh identity adoption occurs after uncertain completion.
    /// # Errors
    /// Missing/incomplete claims and unobservable API state remain unknown.
    pub fn observe_loaded_snapshot(
        &self,
        id: &str,
        manifest_sha256: [u8; 32],
        work_sha256: [u8; 32],
    ) -> Result<LoadedSnapshotObservation, RuntimeError> {
        validate_id(id)?;
        let claim = self.config.chroot_base.join(".claims").join(id);
        let intent: RestoreIntent = read_trusted_record(&claim.join("restore-intent.json"))?;
        intent.require(self, id, manifest_sha256, work_sha256)?;
        let record = self.read_record(id)?;
        let process = record.source_identity()?;
        match read_trusted_record::<LoadedRecord>(&claim.join("restore-loaded.json")) {
            Ok(loaded)
                if loaded_record_matches(
                    loaded.intent_sha256 == intent.digest()?,
                    loaded.process == process,
                ) => {}
            Ok(_) => return Err(invalid("restore loaded process differs")),
            Err(RuntimeError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let state = match self.observe_original_pause_state(id, &process)? {
            OriginalPauseObservation::Paused(_) => LoadedSnapshotState::Paused,
            OriginalPauseObservation::Running => LoadedSnapshotState::Running,
            OriginalPauseObservation::Exited => LoadedSnapshotState::Exited,
        };
        if intent.protected_boot_plan.is_some() && state != LoadedSnapshotState::Exited {
            let source = self.open_original_source(id, &process)?;
            BootPlan::for_runtime(&self.config).check_full_configuration(
                &self.api(id, "GET", "/vm/config", None)?,
                intent.track_dirty_pages,
            )?;
            self.verify_restored_workcheckpoint_kernel(&source)?;
            self.verify_original_source(&source, state == LoadedSnapshotState::Paused)?;
        }
        Ok(LoadedSnapshotObservation { process, state })
    }

    /// Continue the same loaded candidate only after the controller has
    /// durably recorded `MayHaveExecuted`. Repeated calls do not reload bytes.
    /// Current credential metadata is replaced while still paused, before any
    /// resumed guest can accept traffic. Guest readiness is a separate step.
    /// # Errors
    /// Unknown activation keeps the same candidate and all backing obligations.
    pub fn activate_loaded_snapshot(
        &self,
        id: &str,
        manifest_sha256: [u8; 32],
        work_sha256: [u8; 32],
        expected: &RuntimeProcessIdentity,
    ) -> Result<LoadedSnapshotObservation, RuntimeError> {
        let _gate = self.acquire_helper_gate()?;
        let before = self.observe_loaded_snapshot(id, manifest_sha256, work_sha256)?;
        if decide_activation_step(before.state, before.process == *expected).is_none() {
            return Err(invalid(
                "restore activation original candidate differs or exited",
            ));
        }
        activate_same_loaded_candidate(
            &before,
            expected,
            || {
                self.configure_access_metadata(id)?;
                self.api(
                    id,
                    "PATCH",
                    "/vm",
                    Some(&serde_json::to_vec(&json!({"state":"Resumed"}))?),
                )?;
                Ok(())
            },
            || self.observe_loaded_snapshot(id, manifest_sha256, work_sha256),
        )
    }

    /// Physical continuation after an ordinary capture failure. The caller
    /// first durably revokes capture eligibility and resolves every old worker
    /// and commit; this method supplies no such business authority.
    /// # Errors
    /// Rejects a replaced, exited or unobservable source. No source is reloaded.
    pub fn continue_original_vm(
        &self,
        id: &str,
        expected: &RuntimeProcessIdentity,
    ) -> Result<(), RuntimeError> {
        match self.observe_original_pause_state(id, expected)? {
            OriginalPauseObservation::Running => return Ok(()),
            OriginalPauseObservation::Paused(_) => {}
            OriginalPauseObservation::Exited => return Err(invalid("continue original exited")),
        }
        self.api(
            id,
            "PATCH",
            "/vm",
            Some(&serde_json::to_vec(&json!({"state":"Resumed"}))?),
        )?;
        match self.observe_original_pause_state(id, expected)? {
            OriginalPauseObservation::Running => Ok(()),
            _ => Err(invalid("original continuation not observed")),
        }
    }
}

#[cfg(test)]
pub(super) fn write_tracked_restore_fixture(
    runtime: &Runtime,
    resource_id: &str,
    recorded: RuntimeProcessIdentity,
    stamp: FileStamp,
) {
    let claim = runtime.config.chroot_base.join(".claims").join(resource_id);
    std::fs::create_dir_all(&claim).unwrap();
    let intent = RestoreIntent {
        version: 1,
        resource_id: resource_id.into(),
        config: runtime.config.clone(),
        directory_key: [42; 32],
        manifest_sha256: [43; 32],
        work_sha256: [44; 32],
        protected_boot_plan: None,
        track_dirty_pages: true,
    };
    runtime
        .write_new_record(&claim.join("restore-intent.json"), &intent)
        .unwrap();
    runtime
        .write_new_record(
            &claim.join("restore-loaded.json"),
            &LoadedRecord {
                intent_sha256: intent.digest().unwrap(),
                process: recorded,
                diff_parent: Some(stamp),
            },
        )
        .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn candidate(state: LoadedSnapshotState) -> LoadedSnapshotObservation {
        LoadedSnapshotObservation {
            process: RuntimeProcessIdentity {
                pid: 7,
                start_time_ticks: 11,
                boot_id: "00000000-0000-0000-0000-000000000001".into(),
            },
            state,
        }
    }

    #[test]
    fn effectful_lost_resume_recovers_running_identity_without_second_patch() {
        let state = Cell::new(LoadedSnapshotState::Paused);
        let patches = Cell::new(0);
        let expected = candidate(LoadedSnapshotState::Paused).process;
        let failed = activate_same_loaded_candidate(
            &candidate(state.get()),
            &expected,
            || {
                patches.set(patches.get() + 1);
                state.set(LoadedSnapshotState::Running);
                Err(invalid("reply lost after actual resume"))
            },
            || panic!("lost reply must remain unknown"),
        );
        assert!(failed.is_err());
        assert_eq!(state.get(), LoadedSnapshotState::Running);
        let recovered = activate_same_loaded_candidate(
            &candidate(state.get()),
            &expected,
            || panic!("an already running candidate must not be resumed again"),
            || Ok(candidate(state.get())),
        )
        .unwrap();
        assert_eq!(recovered, candidate(LoadedSnapshotState::Running));
        assert_eq!(patches.get(), 1);
    }

    #[test]
    fn activation_refuses_exit_and_replacement_instead_of_reloading() {
        let expected = candidate(LoadedSnapshotState::Paused).process;
        assert!(
            activate_same_loaded_candidate(
                &candidate(LoadedSnapshotState::Exited),
                &expected,
                || panic!("cannot resume a dead candidate"),
                || panic!("cannot adopt a new candidate")
            )
            .is_err()
        );
        assert!(
            activate_same_loaded_candidate(
                &candidate(LoadedSnapshotState::Running),
                &expected,
                || panic!("running must not send PATCH"),
                || {
                    let mut foreign = candidate(LoadedSnapshotState::Running);
                    foreign.process.start_time_ticks += 1;
                    Ok(foreign)
                }
            )
            .is_err()
        );
    }
    #[test]
    fn experimental_dirty_capture_is_bound_to_the_reviewed_firecracker_release() {
        assert!(require_snapshot_version(br#"{"firecracker_version":"1.16.1"}"#).is_ok());
        assert!(require_snapshot_version(br#"{"firecracker_version":"1.16.2"}"#).is_err());
        assert!(require_snapshot_version(br#"{"version":"1.16.1"}"#).is_err());
    }

    #[test]
    fn fixed_load_request_cannot_auto_run_or_select_other_devices() {
        let request = load_request(false);
        assert_eq!(request["resume_vm"], false);
        assert_eq!(request["mem_backend"]["backend_type"], "File");
        assert_eq!(
            request["mem_backend"]["backend_path"],
            "/restore/restore-memory.bin"
        );
        assert_eq!(request["snapshot_path"], "/restore/restore-state.bin");
        assert_eq!(request["network_overrides"], json!([]));
        assert_eq!(request["track_dirty_pages"], false);
        assert_eq!(load_request(true)["track_dirty_pages"], true);
        assert_eq!(request["clock_realtime"], false);

        let uffd_bytes = load_request_with_backend(
            true,
            &uffd::MemBackend::Uffd {
                uds_path: "/restore/uffd.sock".into(),
            },
        )
        .unwrap();
        let uffd_req: serde_json::Value = serde_json::from_slice(&uffd_bytes).unwrap();
        assert_eq!(uffd_req["mem_backend"]["backend_type"], "Uffd");
        assert_eq!(
            uffd_req["mem_backend"]["backend_path"],
            "/restore/uffd.sock"
        );
        assert_eq!(uffd_req["track_dirty_pages"], true);
        assert_eq!(uffd_req["resume_vm"], false);
    }

    #[test]
    fn sync_restore_staging_uses_syncfs_on_staged_jail_tree() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("restore");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("restore-state.bin"), b"state").unwrap();
        let root_fd = File::open(dir.path()).unwrap();
        let backing_fd = File::open(&sub).unwrap();
        sync_restore_staging(&root_fd, &backing_fd).unwrap();
    }

    #[test]
    fn load_paused_snapshot_with_uffd_rejects_track_dirty_pages() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let owner = rustix::process::geteuid().as_raw();
        let layout =
            SnapshotLayout::initialize_for_owner_without_xfs_probe(temp.path(), [1; 32], owner)
                .unwrap();
        let key = [7_u8; 32];
        let mut hex = String::from("capture-");
        for byte in key {
            use std::fmt::Write as _;
            write!(&mut hex, "{byte:02x}").unwrap();
        }
        let bundle_dir = layout.store_root().join(hex);
        std::fs::create_dir(&bundle_dir).unwrap();
        for (name, bytes) in [
            ("manifest.json", b"manifest" as &[u8]),
            ("state.bin", b"state"),
            ("memory.bin", b"memory"),
            ("disk-0.img", b"disk"),
        ] {
            let p = bundle_dir.join(name);
            std::fs::write(&p, bytes).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o400)).unwrap();
        }
        std::fs::set_permissions(&bundle_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let bundle = layout
            .open_bundle_for_test(
                key,
                crate::snapshot_store::BundleReadLimits {
                    state_bytes: 64,
                    memory_bytes: 64,
                    disk_bytes: 64,
                },
            )
            .unwrap();
        let runtime = Runtime {
            config: RuntimeConfig {
                workcheckpoint_legacy_mmio: false,
                workcheckpoint_kernel: None,
                guest_instance_id: "guest".into(),
                console_policy: None,
                host_slot: None,
                jailer: "/usr/bin/true".into(),
                firecracker: "/usr/bin/true".into(),
                chroot_base: layout.runtime_root(),
                kernel: "/kernel".into(),
                rootfs: "/rootfs".into(),
                vm_uid: owner,
                vm_gid: rustix::process::getegid().as_raw(),
                vcpu_count: 1,
                memory_mib: 128,
                host_resources: None,
                private_netns: None,
                access_token_hash: None,
            },
        };
        let result = runtime.load_paused_snapshot_with_uffd(
            "vm-uffd-dirty",
            &bundle,
            &layout,
            [1; 32],
            [2; 32],
            SnapshotRestoreOptions {
                timeout: Duration::from_secs(5),
                track_dirty_pages: true,
                protected_boot_plan: None,
            },
            "/restore/uffd.sock",
            |_, _| Ok(()),
        );
        std::fs::set_permissions(&bundle_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(result, Err(RuntimeError::InvalidConfiguration(_))));
    }
}
