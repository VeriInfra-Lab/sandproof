//! Fresh-empty prewarmed network shell pool and pure M2 lifecycle decisions.
//!
//! Prewarmed shells hold ONLY a pre-created network namespace (`sp-prewarm-<ns>-<seq>`),
//! default-deny nft guest guard, `tap0` (`172.16.0.1/30`), and root-only metadata in
//! `<chroot_base>/.prewarm/<shell_id>/meta.json`. They NEVER hold a `HostSlotId`,
//! NEVER touch `host_slots` or `BoundedHostConfig.slots`, and use zero `tokio` or
//! `unsafe` primitives.

use super::{NodeResult, check_trusted_path};
use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, VecDeque};
use std::fs::{self, DirBuilder, File};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const PREWARM_PREFIX: &str = "sp-prewarm-";
pub const MAX_PREWARM_POOL_SIZE: u32 = 32;
pub(crate) const PREWARM_DIR_NAME: &str = ".prewarm";
pub(crate) const PREWARM_META_FILE: &str = "meta.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrewarmSlotState {
    Empty,
    Preparing,
    ReadyFresh,
    Claimed,
    Quarantined,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum PrewarmClaimDecision {
    ClaimFreshSlot,
    FallbackColdProvision,
    DiscardCorruptSlot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum PrewarmReplenishDecision {
    SpawnOneFresh,
    IdleQuiescent,
    TrimExcess,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum PrewarmStartupAction {
    ReclaimUnboundPrewarmed,
    HandOffToDurableAudit,
    RejectAmbiguousResource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum TemplateCreateEligibility {
    UseTemplateFastCreate,
    FallbackColdBoot,
}

pub const fn decide_prewarm_claim(
    state: PrewarmSlotState,
    ever_bound_to_tenant: bool,
    pool_epoch_matches: bool,
    host_boot_matches: bool,
) -> PrewarmClaimDecision {
    if ever_bound_to_tenant || !pool_epoch_matches || !host_boot_matches {
        return PrewarmClaimDecision::DiscardCorruptSlot;
    }
    match state {
        PrewarmSlotState::ReadyFresh => PrewarmClaimDecision::ClaimFreshSlot,
        PrewarmSlotState::Quarantined => PrewarmClaimDecision::DiscardCorruptSlot,
        PrewarmSlotState::Empty | PrewarmSlotState::Preparing | PrewarmSlotState::Claimed => {
            PrewarmClaimDecision::FallbackColdProvision
        }
    }
}

pub const fn decide_prewarm_replenish(
    ready_count: u32,
    preparing_count: u32,
    target_pool_size: u32,
    max_pool_size: u32,
    free_exec_slots: u32,
    shutdown_requested: bool,
) -> PrewarmReplenishDecision {
    let effective_target = if target_pool_size <= max_pool_size {
        target_pool_size
    } else {
        max_pool_size
    };
    if ready_count > effective_target || (shutdown_requested && ready_count > 0) {
        PrewarmReplenishDecision::TrimExcess
    } else if !shutdown_requested
        && free_exec_slots > 0
        && ready_count < effective_target
        && preparing_count < effective_target - ready_count
    {
        PrewarmReplenishDecision::SpawnOneFresh
    } else {
        PrewarmReplenishDecision::IdleQuiescent
    }
}

pub const fn decide_prewarm_startup_action(
    is_prewarm_prefix: bool,
    has_active_sandbox_binding: bool,
    ever_bound_to_tenant: bool,
) -> PrewarmStartupAction {
    if !is_prewarm_prefix {
        return PrewarmStartupAction::HandOffToDurableAudit;
    }
    if has_active_sandbox_binding || ever_bound_to_tenant {
        PrewarmStartupAction::RejectAmbiguousResource
    } else {
        PrewarmStartupAction::ReclaimUnboundPrewarmed
    }
}

#[allow(
    clippy::fn_params_excessive_bools,
    reason = "pure decision signature matches Lean 4 TemplateFastCreateEligibilityIff contract verbatim"
)]
pub const fn decide_template_fast_create_eligibility(
    has_template_dir: bool,
    has_hot_parent: bool,
    vcpus_match: bool,
    memory_match: bool,
    kernel_digest_match: bool,
    rootfs_digest_match: bool,
    template_stamps_valid: bool,
) -> TemplateCreateEligibility {
    if has_template_dir
        && !has_hot_parent
        && vcpus_match
        && memory_match
        && kernel_digest_match
        && rootfs_digest_match
        && template_stamps_valid
    {
        TemplateCreateEligibility::UseTemplateFastCreate
    } else {
        TemplateCreateEligibility::FallbackColdBoot
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrewarmPoolSnapshot {
    pub ready_count: u32,
    pub preparing_count: u32,
    pub target_pool_size: u32,
    pub max_pool_size: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimedPrewarmShell {
    pub shell_id: String,
    pub netns_name: String,
    pub netns_inode: u64,
    pub netns_device: u64,
    pub shell_dir: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrewarmShellMeta {
    pub shell_id: String,
    pub netns_name: String,
    pub netns_inode: u64,
    pub netns_device: u64,
    pub pool_epoch: u64,
    pub host_boot_id: String,
    pub ever_bound_to_tenant: bool,
    pub state: PrewarmSlotState,
}

#[derive(Clone, Debug)]
struct PrewarmSlotEntry {
    shell_id: String,
    shell_dir: PathBuf,
    meta: PrewarmShellMeta,
}

#[derive(Debug, Default)]
struct PrewarmPoolInner {
    next_seq: u64,
    preparing_count: u32,
    ready: VecDeque<PrewarmSlotEntry>,
}

/// Thread-safe, `tokio`-free pool of fresh-empty prewarmed network shells.
pub struct PrewarmPool {
    inner: Mutex<PrewarmPoolInner>,
    namespace: String,
    chroot_base: PathBuf,
    netns_dir: PathBuf,
    trusted_owner: u32,
    target_pool_size: u32,
    max_pool_size: u32,
    pool_epoch: u64,
    host_boot_id: String,
    tmp_seq: AtomicU64,
    on_claim_wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

/// Read the current Linux kernel boot UUID from `/proc/sys/kernel/random/boot_id`.
///
/// # Errors
/// Returns an error if `/proc/sys/kernel/random/boot_id` cannot be read or is empty.
pub fn read_host_boot_id() -> NodeResult<String> {
    let raw = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let trimmed = raw.trim().to_owned();
    if trimmed.is_empty() {
        return Err("empty host boot_id".into());
    }
    Ok(trimmed)
}

impl PrewarmPool {
    #[must_use]
    pub fn new(
        namespace: String,
        chroot_base: PathBuf,
        target_pool_size: u32,
        max_pool_size: u32,
        pool_epoch: u64,
        host_boot_id: String,
    ) -> Self {
        Self {
            inner: Mutex::new(PrewarmPoolInner::default()),
            namespace,
            chroot_base,
            netns_dir: PathBuf::from("/run/netns"),
            trusted_owner: 0,
            target_pool_size,
            max_pool_size,
            pool_epoch,
            host_boot_id,
            tmp_seq: AtomicU64::new(0),
            on_claim_wake: Mutex::new(None),
        }
    }

    /// Register a synchronous wakeup callback invoked after a shell is claimed.
    pub fn set_prewarm_wakeup(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        let mut guard = self
            .on_claim_wake
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(wake);
    }

    fn notify_claim_wake(&self) {
        let wake = self
            .on_claim_wake
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(cb) = wake {
            cb();
        }
    }

    #[must_use]
    pub fn snapshot(&self) -> PrewarmPoolSnapshot {
        let inner = self.lock_inner();
        PrewarmPoolSnapshot {
            ready_count: u32::try_from(inner.ready.len()).unwrap_or(u32::MAX),
            preparing_count: inner.preparing_count,
            target_pool_size: self.target_pool_size,
            max_pool_size: self.max_pool_size,
        }
    }

    /// Provision one fresh-empty prewarmed network shell (`sp-prewarm-<ns>-<seq>`).
    ///
    /// Creates the network namespace, installs the default-deny `nft` guest guard,
    /// creates and brings up `tap0` (`172.16.0.1/30`), and writes root-only `meta.json`
    /// with `ever_bound_to_tenant: false`. On any error, partial resources are torn
    /// down and `preparing_count` is decremented.
    ///
    /// # Errors
    /// Returns an error if path validation, `ip`/`nft` execution, or metadata
    /// persistence fails.
    pub fn create_fresh_prewarm_shell(&self) -> NodeResult<()> {
        let shell_seq = {
            let mut inner = self.lock_inner();
            let seq = inner.next_seq;
            inner.next_seq = inner.next_seq.saturating_add(1);
            inner.preparing_count = inner.preparing_count.saturating_add(1);
            seq
        };
        let guard = PreparingGuard {
            pool: self,
            committed: false,
        };

        let shell_id = format!("{PREWARM_PREFIX}{}-{shell_seq}", self.namespace);
        let prewarm_root = self.prewarm_root();
        self.ensure_private_dir(&prewarm_root)?;
        let shell_dir = prewarm_root.join(&shell_id);
        DirBuilder::new().mode(0o700).create(&shell_dir)?;

        let result = self.provision_shell_resources(&shell_id, &shell_dir);
        match result {
            Ok(meta) => {
                let mut inner = self.lock_inner();
                inner.preparing_count = inner.preparing_count.saturating_sub(1);
                inner.ready.push_back(PrewarmSlotEntry {
                    shell_id,
                    shell_dir,
                    meta,
                });
                guard.commit();
                Ok(())
            }
            Err(error) => {
                self.teardown_shell_best_effort(&shell_id, &shell_dir);
                Err(error)
            }
        }
    }

    /// Claim one ready fresh prewarmed shell, discarding corrupt/stale/inconsistent entries.
    #[must_use]
    pub fn claim_prewarm_shell(&self) -> Option<ClaimedPrewarmShell> {
        loop {
            let entry = {
                let mut inner = self.lock_inner();
                inner.ready.pop_front()
            }?;
            let disk_meta = self.read_trusted_meta(&entry.shell_dir).ok();
            let (
                state,
                ever_bound_to_tenant,
                pool_epoch_matches,
                host_boot_matches,
                netns_inode,
                netns_device,
                disk_opt,
            ) = match disk_meta {
                Some(disk)
                    if disk.shell_id == entry.shell_id
                        && disk.netns_name == entry.meta.netns_name =>
                {
                    let state = if disk.state == PrewarmSlotState::ReadyFresh {
                        entry.meta.state
                    } else {
                        disk.state
                    };
                    let ever_bound = entry.meta.ever_bound_to_tenant || disk.ever_bound_to_tenant;
                    let epoch_ok = entry.meta.pool_epoch == self.pool_epoch
                        && disk.pool_epoch == self.pool_epoch;
                    let boot_ok = entry.meta.host_boot_id == self.host_boot_id
                        && disk.host_boot_id == self.host_boot_id;
                    let inode = disk.netns_inode;
                    let device = disk.netns_device;
                    (
                        state,
                        ever_bound,
                        epoch_ok,
                        boot_ok,
                        inode,
                        device,
                        Some(disk),
                    )
                }
                _ => (
                    PrewarmSlotState::Quarantined,
                    entry.meta.ever_bound_to_tenant,
                    false,
                    false,
                    entry.meta.netns_inode,
                    entry.meta.netns_device,
                    None,
                ),
            };
            match decide_prewarm_claim(
                state,
                ever_bound_to_tenant,
                pool_epoch_matches,
                host_boot_matches,
            ) {
                PrewarmClaimDecision::ClaimFreshSlot => {
                    let Some(mut claimed_meta) = disk_opt else {
                        self.teardown_shell_best_effort(&entry.meta.netns_name, &entry.shell_dir);
                        continue;
                    };
                    claimed_meta.state = PrewarmSlotState::Claimed;
                    claimed_meta.ever_bound_to_tenant = true;
                    if self
                        .write_meta(&entry.shell_dir, &claimed_meta, true)
                        .is_err()
                    {
                        self.teardown_shell_best_effort(&claimed_meta.netns_name, &entry.shell_dir);
                        continue;
                    }
                    self.notify_claim_wake();
                    return Some(ClaimedPrewarmShell {
                        shell_id: claimed_meta.shell_id,
                        netns_name: claimed_meta.netns_name,
                        netns_inode,
                        netns_device,
                        shell_dir: entry.shell_dir,
                    });
                }
                PrewarmClaimDecision::DiscardCorruptSlot
                | PrewarmClaimDecision::FallbackColdProvision => {
                    // Any popped entry that failed ClaimFreshSlot (including inconsistent
                    // Empty/Preparing/Claimed entries in `ready`) must be discarded so
                    // we continue searching for a clean ReadyFresh slot.
                    self.teardown_shell_best_effort(&entry.meta.netns_name, &entry.shell_dir);
                }
            }
        }
    }

    /// Retire a claimed shell after handoff succeeds or fails, safely tearing down
    /// any unmoved source netns (verified by `(inode, device)`) and `.prewarm/<id>`.
    ///
    /// If the unmoved source netns still matches `(shell.netns_inode, shell.netns_device)`
    /// and deletion fails, `shell.shell_dir` (and its `ever_bound_to_tenant: true`
    /// `meta.json`) is preserved so startup reclamation does not lose the marker.
    pub(crate) fn retire_claimed_shell(&self, shell: &ClaimedPrewarmShell) {
        let netns_path = self.netns_dir.join(&shell.netns_name);
        if let Ok(meta) = fs::symlink_metadata(&netns_path)
            && meta.is_file()
            && !meta.file_type().is_symlink()
            && meta.ino() == shell.netns_inode
            && meta.dev() == shell.netns_device
            && self.delete_netns_if_present(&shell.netns_name).is_err()
        {
            return;
        }
        let _ = fs::remove_dir_all(&shell.shell_dir);
    }

    /// Trim one excess ready shell, returning `Ok(true)` if one was removed.
    ///
    /// # Errors
    /// Fails closed if the candidate shell was ever bound to a tenant, is not in
    /// `ReadyFresh`, or cannot be cleanly deleted (quarantining/re-tracking on
    /// namespace deletion failure).
    pub fn trim_excess_prewarm_shell(&self) -> NodeResult<bool> {
        let entry = {
            let mut inner = self.lock_inner();
            inner.ready.pop_back()
        };
        let Some(entry) = entry else {
            return Ok(false);
        };
        if entry.meta.ever_bound_to_tenant || entry.meta.state != PrewarmSlotState::ReadyFresh {
            return Err("refusing to trim non-fresh or tenant-bound prewarm shell".into());
        }
        let disk_meta = self.read_trusted_meta(&entry.shell_dir)?;
        if disk_meta.ever_bound_to_tenant
            || disk_meta.state != PrewarmSlotState::ReadyFresh
            || disk_meta.shell_id != entry.shell_id
            || disk_meta.netns_name != entry.meta.netns_name
            || disk_meta.pool_epoch != self.pool_epoch
            || disk_meta.host_boot_id != self.host_boot_id
        {
            return Err(
                "refusing to trim non-fresh, mismatched, or tenant-bound prewarm shell on disk"
                    .into(),
            );
        }
        if let Err(err) = self.delete_netns_if_present(&disk_meta.netns_name) {
            let mut quarantined_meta = disk_meta;
            quarantined_meta.state = PrewarmSlotState::Quarantined;
            let _ = self.write_meta(&entry.shell_dir, &quarantined_meta, true);
            let mut retracked = entry;
            retracked.meta = quarantined_meta;
            let mut inner = self.lock_inner();
            inner.ready.push_back(retracked);
            return Err(err);
        }
        if entry.shell_dir.exists() {
            fs::remove_dir_all(&entry.shell_dir)?;
        }
        Ok(true)
    }

    /// Startup reclamation for unbound `sp-prewarm-<ns>-*` resources under
    /// `<chroot_base>/.prewarm/` and `/run/netns/`.
    ///
    /// # Errors
    /// Fails closed if any prewarm-prefixed resource is ambiguous (bound to an
    /// active sandbox by name in `active_bound_names` or by physical netns
    /// `(dev, ino)` in `active_bound_netns_ids`, bound to a tenant, marked
    /// `Claimed`, or has corrupt/unreadable/symlink metadata).
    pub fn reclaim_unbound_prewarm_shells(
        &self,
        active_bound_names: &BTreeSet<String>,
        active_bound_netns_ids: &BTreeSet<(u64, u64)>,
    ) -> NodeResult<u32> {
        let prefix = self.namespace_prefix();
        let mut candidates = BTreeSet::new();

        let prewarm_root = self.prewarm_root();
        match fs::read_dir(&prewarm_root) {
            Ok(entries) => {
                self.check_dir_trusted(&prewarm_root)?;
                for entry in entries {
                    let entry = entry?;
                    let name = entry
                        .file_name()
                        .into_string()
                        .map_err(|_| "non-UTF8 prewarm directory name")?;
                    if name.starts_with(&prefix) {
                        candidates.insert(name);
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }

        match fs::read_dir(&self.netns_dir) {
            Ok(entries) => {
                if self.trusted_owner == 0 {
                    check_trusted_path(&self.netns_dir)?;
                }
                for entry in entries {
                    let entry = entry?;
                    let name = entry
                        .file_name()
                        .into_string()
                        .map_err(|_| "non-UTF8 netns name")?;
                    if name.starts_with(&prefix) {
                        candidates.insert(name);
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }

        let mut reclaimed: u32 = 0;
        for shell_id in candidates {
            let shell_dir = prewarm_root.join(&shell_id);
            let has_active_sandbox_binding = self.has_active_sandbox_binding(
                &shell_id,
                &shell_dir,
                active_bound_names,
                active_bound_netns_ids,
            );
            let ever_bound_to_tenant = self.inspect_startup_meta_bound(&shell_dir, &shell_id);
            match decide_prewarm_startup_action(
                true,
                has_active_sandbox_binding,
                ever_bound_to_tenant,
            ) {
                PrewarmStartupAction::ReclaimUnboundPrewarmed => {
                    self.delete_netns_if_present(&shell_id)?;
                    if shell_dir.exists() {
                        fs::remove_dir_all(&shell_dir)?;
                    }
                    let mut inner = self.lock_inner();
                    inner.ready.retain(|entry| entry.shell_id != shell_id);
                    reclaimed = reclaimed.saturating_add(1);
                }
                PrewarmStartupAction::RejectAmbiguousResource => {
                    return Err(
                        format!("refusing to reclaim ambiguous prewarm shell {shell_id}").into(),
                    );
                }
                PrewarmStartupAction::HandOffToDurableAudit => {}
            }
        }
        Ok(reclaimed)
    }

    /// Graceful shutdown reclamation: tears down ONLY idle `ReadyFresh` shells
    /// still tracked in `inner.ready`, never touching in-flight `Claimed` shells.
    ///
    /// # Errors
    /// Fails closed if any tracked entry is tenant-bound, corrupted, or cannot be
    /// cleanly deleted.
    pub fn reclaim_idle_ready_shells_on_shutdown(&self) -> NodeResult<u32> {
        let entries: Vec<PrewarmSlotEntry> = {
            let mut inner = self.lock_inner();
            inner.ready.drain(..).collect()
        };
        let mut reclaimed: u32 = 0;
        for entry in entries {
            if entry.meta.ever_bound_to_tenant || entry.meta.state != PrewarmSlotState::ReadyFresh {
                return Err(format!(
                    "refusing shutdown reclaim of non-fresh shell {}",
                    entry.shell_id
                )
                .into());
            }
            let disk_meta = self.read_trusted_meta(&entry.shell_dir)?;
            if disk_meta.ever_bound_to_tenant
                || disk_meta.state != PrewarmSlotState::ReadyFresh
                || disk_meta.shell_id != entry.shell_id
                || disk_meta.netns_name != entry.meta.netns_name
                || disk_meta.pool_epoch != self.pool_epoch
                || disk_meta.host_boot_id != self.host_boot_id
            {
                return Err(format!(
                    "refusing shutdown reclaim of non-fresh or mismatched shell {} on disk",
                    entry.shell_id
                )
                .into());
            }
            if let Err(err) = self.delete_netns_if_present(&disk_meta.netns_name) {
                let mut quarantined_meta = disk_meta;
                quarantined_meta.state = PrewarmSlotState::Quarantined;
                let _ = self.write_meta(&entry.shell_dir, &quarantined_meta, true);
                let mut retracked = entry;
                retracked.meta = quarantined_meta;
                self.lock_inner().ready.push_back(retracked);
                return Err(err);
            }
            if entry.shell_dir.exists() {
                fs::remove_dir_all(&entry.shell_dir)?;
            }
            reclaimed = reclaimed.saturating_add(1);
        }
        Ok(reclaimed)
    }

    /// Collect physical `(dev, ino)` identities for every active bound VM
    /// network namespace under `self.netns_dir`, skipping `NotFound` entries
    /// and failing closed on symlinks, non-regular files, or untrusted owners.
    ///
    /// # Errors
    /// Returns an error if any active VM netns entry is untrusted or unreadable.
    pub(crate) fn collect_active_bound_netns_ids(
        &self,
        active_bound_names: &BTreeSet<String>,
    ) -> NodeResult<BTreeSet<(u64, u64)>> {
        let mut ids = BTreeSet::new();
        for name in active_bound_names {
            let path = self.netns_dir.join(name);
            match fs::symlink_metadata(&path) {
                Ok(metadata)
                    if !metadata.file_type().is_symlink()
                        && metadata.is_file()
                        && metadata.uid() == self.trusted_owner =>
                {
                    ids.insert((metadata.dev(), metadata.ino()));
                }
                Ok(_) => {
                    return Err(format!("untrusted active network namespace handle {name}").into());
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(ids)
    }

    /// Return `true` when `shell_id` aliases an active bound sandbox either by
    /// name (`active_bound_names`) or by physical netns `(dev, ino)` from the
    /// live `/run/netns/<shell_id>` handle or `<shell_dir>/meta.json`.
    ///
    /// Fails closed (returns `true`) whenever the live netns entry or
    /// `<shell_dir>/meta.json` is a symlink, non-regular file, corrupt,
    /// unreadable, or encounters any non-`NotFound` error.
    pub(crate) fn has_active_sandbox_binding(
        &self,
        shell_id: &str,
        shell_dir: &Path,
        active_bound_names: &BTreeSet<String>,
        active_bound_netns_ids: &BTreeSet<(u64, u64)>,
    ) -> bool {
        if active_bound_names.contains(shell_id) {
            return true;
        }
        let netns_path = self.netns_dir.join(shell_id);
        match fs::symlink_metadata(&netns_path) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    return true;
                }
                if active_bound_netns_ids.contains(&(metadata.dev(), metadata.ino())) {
                    return true;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return true,
        }
        let meta_path = shell_dir.join(PREWARM_META_FILE);
        match fs::symlink_metadata(&meta_path) {
            Ok(_) => match self.read_trusted_meta(shell_dir) {
                Ok(meta) => active_bound_netns_ids.contains(&(meta.netns_device, meta.netns_inode)),
                Err(_) => true,
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => true,
        }
    }

    /// Inspect `<shell_dir>/meta.json` for startup/inventory audit.
    ///
    /// Fails closed by returning `true` (treated as `ever_bound_to_tenant = true` ->
    /// `RejectAmbiguousResource`) whenever the directory or `meta.json` is a
    /// symlink, untrusted, corrupt, unreadable, identity-mismatched, or records
    /// `ever_bound_to_tenant == true` or `state == PrewarmSlotState::Claimed`.
    /// Returns `false` only when `shell_dir` or `meta.json` is absent (`NotFound`)
    /// or valid with `ever_bound_to_tenant == false` and non-`Claimed` state.
    pub(crate) fn inspect_startup_meta_bound(&self, shell_dir: &Path, expected_id: &str) -> bool {
        match fs::symlink_metadata(shell_dir) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink()
                    || !metadata.is_dir()
                    || metadata.uid() != self.trusted_owner
                    || metadata.mode() & 0o077 != 0
                {
                    return true;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
            Err(_) => return true,
        }
        let meta_path = shell_dir.join(PREWARM_META_FILE);
        match fs::symlink_metadata(&meta_path) {
            Ok(_) => match self.read_trusted_meta(shell_dir) {
                Ok(meta) if meta.shell_id == expected_id && meta.netns_name == expected_id => {
                    meta.ever_bound_to_tenant || meta.state == PrewarmSlotState::Claimed
                }
                Ok(_) | Err(_) => true,
            },
            // A crash at `after_netns_create` leaves the shell dir without
            // `meta.json`; no tenant could have bound it yet.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => true,
        }
    }

    #[cfg(test)]
    pub(crate) fn new_for_test(
        namespace: String,
        chroot_base: PathBuf,
        netns_dir: PathBuf,
        trusted_owner: u32,
        target_pool_size: u32,
        pool_epoch: u64,
        host_boot_id: &str,
    ) -> Self {
        Self {
            inner: Mutex::new(PrewarmPoolInner::default()),
            namespace,
            chroot_base,
            netns_dir,
            trusted_owner,
            target_pool_size,
            max_pool_size: MAX_PREWARM_POOL_SIZE,
            pool_epoch,
            host_boot_id: host_boot_id.to_owned(),
            tmp_seq: AtomicU64::new(0),
            on_claim_wake: Mutex::new(None),
        }
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, PrewarmPoolInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn prewarm_root(&self) -> PathBuf {
        self.chroot_base.join(PREWARM_DIR_NAME)
    }

    fn namespace_prefix(&self) -> String {
        format!("{PREWARM_PREFIX}{}-", self.namespace)
    }

    fn provision_shell_resources(
        &self,
        shell_id: &str,
        shell_dir: &Path,
    ) -> NodeResult<PrewarmShellMeta> {
        check_trusted_path(Path::new("/usr/bin/ip"))?;
        check_trusted_path(Path::new("/usr/sbin/nft"))?;
        run_ip("create prewarm netns", &["netns", "add", shell_id])?;
        crate::prewarm_fault_point("after_netns_create");

        let netns_path = self.netns_dir.join(shell_id);
        check_trusted_path(&netns_path)?;
        let netns_meta = fs::symlink_metadata(&netns_path)?;
        if !netns_meta.is_file() || netns_meta.uid() != 0 {
            return Err("untrusted prewarm network namespace handle".into());
        }

        let guest_guard = sandbox_runtime::egress::EgressPolicy::DenyAll
            .guest_guard_script(&[])
            .map_err(|_| "failed to compile default-deny egress guard")?;
        run_nft_in_namespace(shell_id, "install prewarm guest guard", &guest_guard)?;

        run_ip(
            "create prewarm tap0",
            &[
                "netns",
                "exec",
                shell_id,
                "/usr/bin/ip",
                "tuntap",
                "add",
                "dev",
                "tap0",
                "mode",
                "tap",
            ],
        )?;
        run_ip(
            "assign prewarm tap0 addr",
            &[
                "netns",
                "exec",
                shell_id,
                "/usr/bin/ip",
                "addr",
                "add",
                "172.16.0.1/30",
                "dev",
                "tap0",
            ],
        )?;
        run_ip(
            "raise prewarm tap0",
            &[
                "netns",
                "exec",
                shell_id,
                "/usr/bin/ip",
                "link",
                "set",
                "tap0",
                "up",
            ],
        )?;

        let meta = PrewarmShellMeta {
            shell_id: shell_id.to_owned(),
            netns_name: shell_id.to_owned(),
            netns_inode: netns_meta.ino(),
            netns_device: netns_meta.dev(),
            pool_epoch: self.pool_epoch,
            host_boot_id: self.host_boot_id.clone(),
            ever_bound_to_tenant: false,
            state: PrewarmSlotState::ReadyFresh,
        };
        self.write_meta(shell_dir, &meta, false)?;
        crate::prewarm_fault_point("after_meta_ready");
        Ok(meta)
    }

    fn ensure_private_dir(&self, path: &Path) -> NodeResult<()> {
        if !path.exists() {
            DirBuilder::new().mode(0o700).create(path)?;
        }
        self.check_dir_trusted(path)
    }

    fn check_dir_trusted(&self, path: &Path) -> NodeResult<()> {
        if self.trusted_owner == 0 {
            check_trusted_path(path)?;
        }
        let metadata = fs::symlink_metadata(path)?;
        if metadata.file_type().is_symlink()
            || !metadata.is_dir()
            || metadata.uid() != self.trusted_owner
            || metadata.mode() & 0o077 != 0
        {
            return Err("prewarm directory must be private to trusted owner".into());
        }
        Ok(())
    }

    fn read_trusted_meta(&self, shell_dir: &Path) -> NodeResult<PrewarmShellMeta> {
        self.check_dir_trusted(shell_dir)?;
        let meta_path = shell_dir.join(PREWARM_META_FILE);
        if self.trusted_owner == 0 {
            check_trusted_path(&meta_path)?;
        }
        let metadata = fs::symlink_metadata(&meta_path)?;
        if metadata.file_type().is_symlink()
            || !metadata.is_file()
            || metadata.uid() != self.trusted_owner
            || metadata.mode() & 0o077 != 0
        {
            return Err("prewarm metadata must be a private regular file".into());
        }
        let fd = rustix::fs::open(
            &meta_path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(std::io::Error::from)?;
        let meta: PrewarmShellMeta = crate::json_file::from_reader(File::from(fd))?;
        Ok(meta)
    }

    fn write_meta(
        &self,
        shell_dir: &Path,
        meta: &PrewarmShellMeta,
        replace: bool,
    ) -> NodeResult<()> {
        self.check_dir_trusted(shell_dir)?;
        let meta_path = shell_dir.join(PREWARM_META_FILE);
        if !replace {
            match fs::symlink_metadata(&meta_path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Ok(_) => return Err("prewarm metadata already exists".into()),
                Err(error) => return Err(error.into()),
            }
        }
        let bytes = serde_json::to_vec(meta)?;
        let seq = self.tmp_seq.fetch_add(1, Ordering::Relaxed);
        let tmp_path = shell_dir.join(format!("{PREWARM_META_FILE}.tmp.{seq}"));
        let fd = rustix::fs::open(
            &tmp_path,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o600),
        )
        .map_err(std::io::Error::from)?;
        let mut file = File::from(fd);
        if let Err(err) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        drop(file);
        if let Err(err) = fs::rename(&tmp_path, &meta_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        File::open(shell_dir)?.sync_all()?;
        Ok(())
    }

    fn delete_netns_if_present(&self, netns_name: &str) -> NodeResult<()> {
        if netns_name.is_empty()
            || netns_name == "."
            || netns_name == ".."
            || netns_name.contains('/')
        {
            return Err("invalid prewarm network namespace name".into());
        }
        let netns_path = self.netns_dir.join(netns_name);
        match fs::symlink_metadata(&netns_path) {
            Ok(metadata) => {
                if self.trusted_owner == 0 {
                    check_trusted_path(&netns_path)?;
                }
                if metadata.file_type().is_symlink()
                    || !metadata.is_file()
                    || metadata.uid() != self.trusted_owner
                {
                    return Err("untrusted prewarm network namespace handle".into());
                }
                if self.netns_dir == Path::new("/run/netns") {
                    run_ip("delete prewarm netns", &["netns", "delete", netns_name])?;
                } else {
                    fs::remove_file(&netns_path)?;
                }
                Ok(())
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn teardown_shell_best_effort(&self, netns_name: &str, shell_dir: &Path) {
        let _ = self.delete_netns_if_present(netns_name);
        let _ = fs::remove_dir_all(shell_dir);
    }
}

struct PreparingGuard<'a> {
    pool: &'a PrewarmPool,
    committed: bool,
}

impl PreparingGuard<'_> {
    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for PreparingGuard<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let mut inner = self.pool.lock_inner();
            inner.preparing_count = inner.preparing_count.saturating_sub(1);
        }
    }
}

fn run_ip(operation: &'static str, arguments: &[&str]) -> NodeResult<()> {
    let output = Process::new("/usr/bin/ip")
        .args(arguments)
        .env_clear()
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr[..output.stderr.len().min(4096)]);
        return Err(format!("{operation} failed: {stderr}").into());
    }
    Ok(())
}

fn run_nft_in_namespace(id: &str, operation: &'static str, script: &str) -> NodeResult<()> {
    let mut child = Process::new("/usr/bin/ip")
        .args(["netns", "exec", id, "/usr/sbin/nft", "-f", "-"])
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("nft stdin unavailable")?
        .write_all(script.as_bytes())?;
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr[..output.stderr.len().min(4096)]);
        return Err(format!("{operation} failed: {stderr}").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_pool(
        chroot_base: PathBuf,
        netns_dir: PathBuf,
        target_pool_size: u32,
        pool_epoch: u64,
        host_boot_id: &str,
    ) -> PrewarmPool {
        PrewarmPool::new_for_test(
            "0123456789abcdef".to_owned(),
            chroot_base,
            netns_dir,
            rustix::process::geteuid().as_raw(),
            target_pool_size,
            pool_epoch,
            host_boot_id,
        )
    }

    fn insert_fake_ready(pool: &PrewarmPool, seq: u64, meta: PrewarmShellMeta) -> PathBuf {
        let prewarm_root = pool.prewarm_root();
        if !prewarm_root.exists() {
            DirBuilder::new().mode(0o700).create(&prewarm_root).unwrap();
        }
        let shell_id = format!("{PREWARM_PREFIX}{}-{seq}", pool.namespace);
        let shell_dir = prewarm_root.join(&shell_id);
        DirBuilder::new().mode(0o700).create(&shell_dir).unwrap();
        pool.write_meta(&shell_dir, &meta, false).unwrap();
        let mut inner = pool.lock_inner();
        inner.ready.push_back(PrewarmSlotEntry {
            shell_id,
            shell_dir: shell_dir.clone(),
            meta,
        });
        shell_dir
    }

    #[test]
    fn decide_prewarm_claim_exhaustive_truth_table() {
        let states = [
            PrewarmSlotState::Empty,
            PrewarmSlotState::Preparing,
            PrewarmSlotState::ReadyFresh,
            PrewarmSlotState::Claimed,
            PrewarmSlotState::Quarantined,
        ];
        for state in states {
            for ever_bound in [false, true] {
                for epoch_ok in [false, true] {
                    for boot_ok in [false, true] {
                        let got = decide_prewarm_claim(state, ever_bound, epoch_ok, boot_ok);
                        let expected = if ever_bound || !epoch_ok || !boot_ok {
                            PrewarmClaimDecision::DiscardCorruptSlot
                        } else {
                            match state {
                                PrewarmSlotState::ReadyFresh => {
                                    PrewarmClaimDecision::ClaimFreshSlot
                                }
                                PrewarmSlotState::Quarantined => {
                                    PrewarmClaimDecision::DiscardCorruptSlot
                                }
                                PrewarmSlotState::Empty
                                | PrewarmSlotState::Preparing
                                | PrewarmSlotState::Claimed => {
                                    PrewarmClaimDecision::FallbackColdProvision
                                }
                            }
                        };
                        assert_eq!(got, expected);
                    }
                }
            }
        }
    }

    #[test]
    fn decide_prewarm_replenish_exhaustive_bounded_and_quiescent() {
        for ready in [0, 1, 2, 4, 5, 32, 33, u32::MAX] {
            for preparing in [0, 1, 2, 4, u32::MAX] {
                for target in [0, 2, 4, 40] {
                    for max in [0, 4, 32] {
                        for free_slots in [0, 1, 8] {
                            for shutdown in [false, true] {
                                let got = decide_prewarm_replenish(
                                    ready, preparing, target, max, free_slots, shutdown,
                                );
                                let eff = target.min(max);
                                let expected = if ready > eff || (shutdown && ready > 0) {
                                    PrewarmReplenishDecision::TrimExcess
                                } else if !shutdown
                                    && free_slots > 0
                                    && ready < eff
                                    && preparing < eff - ready
                                {
                                    PrewarmReplenishDecision::SpawnOneFresh
                                } else {
                                    PrewarmReplenishDecision::IdleQuiescent
                                };
                                assert_eq!(got, expected);
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(
            decide_prewarm_replenish(0, 0, 4, 32, 4, true),
            PrewarmReplenishDecision::IdleQuiescent
        );
    }

    #[test]
    fn decide_prewarm_startup_action_exhaustive() {
        for is_prewarm in [false, true] {
            for has_active in [false, true] {
                for ever_bound in [false, true] {
                    let got = decide_prewarm_startup_action(is_prewarm, has_active, ever_bound);
                    let expected = if !is_prewarm {
                        PrewarmStartupAction::HandOffToDurableAudit
                    } else if has_active || ever_bound {
                        PrewarmStartupAction::RejectAmbiguousResource
                    } else {
                        PrewarmStartupAction::ReclaimUnboundPrewarmed
                    };
                    assert_eq!(got, expected);
                }
            }
        }
    }

    #[test]
    fn decide_template_fast_create_eligibility_exhaustive() {
        for has_dir in [false, true] {
            for has_hot in [false, true] {
                for vcpus in [false, true] {
                    for mem in [false, true] {
                        for k_digest in [false, true] {
                            for r_digest in [false, true] {
                                for stamps in [false, true] {
                                    let got = decide_template_fast_create_eligibility(
                                        has_dir, has_hot, vcpus, mem, k_digest, r_digest, stamps,
                                    );
                                    let expected = if has_dir
                                        && !has_hot
                                        && vcpus
                                        && mem
                                        && k_digest
                                        && r_digest
                                        && stamps
                                    {
                                        TemplateCreateEligibility::UseTemplateFastCreate
                                    } else {
                                        TemplateCreateEligibility::FallbackColdBoot
                                    };
                                    assert_eq!(got, expected);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn claim_prewarm_shell_discards_dirty_stale_and_claims_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let chroot = dir.path().join("chroot");
        let netns = dir.path().join("netns");
        fs::create_dir(&chroot).unwrap();
        fs::create_dir(&netns).unwrap();
        let pool = test_pool(chroot, netns.clone(), 4, 42, "boot-a");

        let mk_meta = |seq: u64, epoch: u64, boot: &str, bound: bool, state: PrewarmSlotState| {
            let id = format!("{PREWARM_PREFIX}0123456789abcdef-{seq}");
            fs::write(netns.join(&id), b"").unwrap();
            PrewarmShellMeta {
                shell_id: id.clone(),
                netns_name: id,
                netns_inode: 100 + seq,
                netns_device: 7,
                pool_epoch: epoch,
                host_boot_id: boot.to_owned(),
                ever_bound_to_tenant: bound,
                state,
            }
        };

        let dirty_dir = insert_fake_ready(
            &pool,
            0,
            mk_meta(0, 42, "boot-a", true, PrewarmSlotState::ReadyFresh),
        );
        let wrong_epoch_dir = insert_fake_ready(
            &pool,
            1,
            mk_meta(1, 99, "boot-a", false, PrewarmSlotState::ReadyFresh),
        );
        let wrong_boot_dir = insert_fake_ready(
            &pool,
            2,
            mk_meta(2, 42, "boot-b", false, PrewarmSlotState::ReadyFresh),
        );
        let quarantined_dir = insert_fake_ready(
            &pool,
            3,
            mk_meta(3, 42, "boot-a", false, PrewarmSlotState::Quarantined),
        );
        let disk_claimed_dir = insert_fake_ready(
            &pool,
            4,
            mk_meta(4, 42, "boot-a", false, PrewarmSlotState::ReadyFresh),
        );
        // Simulate on-disk state already marked Claimed while still in ready queue.
        let mut on_disk_claimed = pool.read_trusted_meta(&disk_claimed_dir).unwrap();
        on_disk_claimed.state = PrewarmSlotState::Claimed;
        pool.write_meta(&disk_claimed_dir, &on_disk_claimed, true)
            .unwrap();

        let fresh_dir = insert_fake_ready(
            &pool,
            5,
            mk_meta(5, 42, "boot-a", false, PrewarmSlotState::ReadyFresh),
        );

        let wake_count = Arc::new(AtomicU64::new(0));
        let wake_count_cb = Arc::clone(&wake_count);
        pool.set_prewarm_wakeup(Arc::new(move || {
            wake_count_cb.fetch_add(1, Ordering::Relaxed);
        }));

        let claimed = pool
            .claim_prewarm_shell()
            .expect("should skip bad and claim 5");
        assert_eq!(
            claimed.shell_id,
            format!("{PREWARM_PREFIX}0123456789abcdef-5")
        );
        assert_eq!(claimed.netns_inode, 105);
        assert_eq!(claimed.netns_device, 7);
        assert_eq!(wake_count.load(Ordering::Relaxed), 1);
        assert!(!dirty_dir.exists());
        assert!(!wrong_epoch_dir.exists());
        assert!(!wrong_boot_dir.exists());
        assert!(!quarantined_dir.exists());
        assert!(!disk_claimed_dir.exists());
        assert!(fresh_dir.exists());
        let claimed_disk_meta = pool.read_trusted_meta(&fresh_dir).unwrap();
        assert_eq!(claimed_disk_meta.state, PrewarmSlotState::Claimed);
        assert!(claimed_disk_meta.ever_bound_to_tenant);
        assert!(pool.claim_prewarm_shell().is_none());
        assert_eq!(pool.snapshot().ready_count, 0);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn trim_and_reclaim_unbound_shells_enforce_tenant_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let chroot = dir.path().join("chroot");
        let netns = dir.path().join("netns");
        fs::create_dir(&chroot).unwrap();
        fs::create_dir(&netns).unwrap();
        let pool = test_pool(chroot, netns.clone(), 2, 10, "boot-x");

        let id0 = format!("{PREWARM_PREFIX}0123456789abcdef-0");
        fs::write(netns.join(&id0), b"").unwrap();
        let d0 = insert_fake_ready(
            &pool,
            0,
            PrewarmShellMeta {
                shell_id: id0.clone(),
                netns_name: id0.clone(),
                netns_inode: 1,
                netns_device: 2,
                pool_epoch: 10,
                host_boot_id: "boot-x".into(),
                ever_bound_to_tenant: false,
                state: PrewarmSlotState::ReadyFresh,
            },
        );
        assert!(pool.trim_excess_prewarm_shell().unwrap());
        assert!(!pool.trim_excess_prewarm_shell().unwrap());
        assert!(!d0.exists());
        assert!(!netns.join(&id0).exists());

        // trim_excess_prewarm_shell refuses non-ReadyFresh or tenant-bound shells
        let id_claimed = format!("{PREWARM_PREFIX}0123456789abcdef-10");
        fs::write(netns.join(&id_claimed), b"").unwrap();
        let id_claimed_name = id_claimed.clone();
        insert_fake_ready(
            &pool,
            10,
            PrewarmShellMeta {
                shell_id: id_claimed.clone(),
                netns_name: id_claimed,
                netns_inode: 10,
                netns_device: 2,
                pool_epoch: 10,
                host_boot_id: "boot-x".into(),
                ever_bound_to_tenant: false,
                state: PrewarmSlotState::Claimed,
            },
        );
        assert!(pool.trim_excess_prewarm_shell().is_err());

        let id_bound = format!("{PREWARM_PREFIX}0123456789abcdef-11");
        let id_bound_name = id_bound.clone();
        fs::write(netns.join(&id_bound), b"").unwrap();
        let d_bound = insert_fake_ready(
            &pool,
            11,
            PrewarmShellMeta {
                shell_id: id_bound.clone(),
                netns_name: id_bound,
                netns_inode: 11,
                netns_device: 2,
                pool_epoch: 10,
                host_boot_id: "boot-x".into(),
                ever_bound_to_tenant: true,
                state: PrewarmSlotState::ReadyFresh,
            },
        );
        assert!(pool.trim_excess_prewarm_shell().is_err());
        assert!(
            pool.reclaim_unbound_prewarm_shells(&BTreeSet::new(), &BTreeSet::new())
                .is_err()
        );
        assert!(d_bound.exists() && netns.join(&id_bound_name).exists());
        fs::remove_file(netns.join(&id_bound_name)).unwrap();
        fs::remove_dir_all(&d_bound).unwrap();
        let _ = fs::remove_file(netns.join(&id_claimed_name));
        let _ = fs::remove_dir_all(pool.prewarm_root().join(&id_claimed_name));
        {
            let mut inner = pool.lock_inner();
            inner.ready.clear();
        }

        // Partial crash after_netns_create + ReadyFresh + Preparing startup reclaim
        let id1 = format!("{PREWARM_PREFIX}0123456789abcdef-1");
        fs::write(netns.join(&id1), b"").unwrap();
        let d1 = pool.prewarm_root().join(&id1);
        DirBuilder::new().mode(0o700).create(&d1).unwrap();

        let id_ready = format!("{PREWARM_PREFIX}0123456789abcdef-12");
        fs::write(netns.join(&id_ready), b"").unwrap();
        let d_ready = insert_fake_ready(
            &pool,
            12,
            PrewarmShellMeta {
                shell_id: id_ready.clone(),
                netns_name: id_ready.clone(),
                netns_inode: 12,
                netns_device: 2,
                pool_epoch: 10,
                host_boot_id: "boot-x".into(),
                ever_bound_to_tenant: false,
                state: PrewarmSlotState::ReadyFresh,
            },
        );

        let id_prep = format!("{PREWARM_PREFIX}0123456789abcdef-13");
        fs::write(netns.join(&id_prep), b"").unwrap();
        let d_prep = insert_fake_ready(
            &pool,
            13,
            PrewarmShellMeta {
                shell_id: id_prep.clone(),
                netns_name: id_prep.clone(),
                netns_inode: 13,
                netns_device: 2,
                pool_epoch: 10,
                host_boot_id: "boot-x".into(),
                ever_bound_to_tenant: false,
                state: PrewarmSlotState::Preparing,
            },
        );

        // Other namespace entry must be left untouched
        let other_id = format!("{PREWARM_PREFIX}fedcba9876543210-0");
        fs::write(netns.join(&other_id), b"").unwrap();

        assert_eq!(
            pool.reclaim_unbound_prewarm_shells(&BTreeSet::new(), &BTreeSet::new())
                .unwrap(),
            3
        );
        assert!(!d1.exists());
        assert!(!d_ready.exists());
        assert!(!d_prep.exists());
        assert!(!netns.join(&id1).exists());
        assert!(!netns.join(&id_ready).exists());
        assert!(!netns.join(&id_prep).exists());
        assert!(netns.join(&other_id).exists());

        // active_bound_names collision fails closed
        let id_active = format!("{PREWARM_PREFIX}0123456789abcdef-14");
        fs::write(netns.join(&id_active), b"").unwrap();
        let active_set = BTreeSet::from([id_active.clone()]);
        assert!(
            pool.reclaim_unbound_prewarm_shells(&active_set, &BTreeSet::new())
                .is_err()
        );
        fs::remove_file(netns.join(&id_active)).unwrap();

        // Corrupt meta.json fails closed
        let id_corrupt = format!("{PREWARM_PREFIX}0123456789abcdef-15");
        let d_corrupt = pool.prewarm_root().join(&id_corrupt);
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&d_corrupt)
            .unwrap();
        fs::write(d_corrupt.join(PREWARM_META_FILE), b"{not-json").unwrap();
        assert!(
            pool.reclaim_unbound_prewarm_shells(&BTreeSet::new(), &BTreeSet::new())
                .is_err()
        );
        fs::remove_dir_all(&d_corrupt).unwrap();

        // Symlink meta.json fails closed
        let id_symlink = format!("{PREWARM_PREFIX}0123456789abcdef-16");
        let d_symlink = pool.prewarm_root().join(&id_symlink);
        DirBuilder::new().mode(0o700).create(&d_symlink).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", d_symlink.join(PREWARM_META_FILE)).unwrap();
        assert!(
            pool.reclaim_unbound_prewarm_shells(&BTreeSet::new(), &BTreeSet::new())
                .is_err()
        );
        fs::remove_dir_all(&d_symlink).unwrap();

        // Bound prewarm shell must fail closed on startup reclaim
        let id2 = format!("{PREWARM_PREFIX}0123456789abcdef-2");
        fs::write(netns.join(&id2), b"").unwrap();
        insert_fake_ready(
            &pool,
            2,
            PrewarmShellMeta {
                shell_id: id2,
                netns_name: format!("{PREWARM_PREFIX}0123456789abcdef-2"),
                netns_inode: 3,
                netns_device: 4,
                pool_epoch: 10,
                host_boot_id: "boot-x".into(),
                ever_bound_to_tenant: true,
                state: PrewarmSlotState::Claimed,
            },
        );
        assert!(
            pool.reclaim_unbound_prewarm_shells(&BTreeSet::new(), &BTreeSet::new())
                .is_err()
        );
    }

    #[test]
    fn shutdown_reclaim_removes_idle_ready_only_and_preserves_claimed() {
        let dir = tempfile::tempdir().unwrap();
        let chroot = dir.path().join("chroot");
        let netns = dir.path().join("netns");
        fs::create_dir(&chroot).unwrap();
        fs::create_dir(&netns).unwrap();
        let pool = test_pool(chroot, netns.clone(), 2, 77, "boot-s");

        let id0 = format!("{PREWARM_PREFIX}0123456789abcdef-0");
        fs::write(netns.join(&id0), b"").unwrap();
        let d0 = insert_fake_ready(
            &pool,
            0,
            PrewarmShellMeta {
                shell_id: id0.clone(),
                netns_name: id0.clone(),
                netns_inode: 1,
                netns_device: 1,
                pool_epoch: 77,
                host_boot_id: "boot-s".into(),
                ever_bound_to_tenant: false,
                state: PrewarmSlotState::ReadyFresh,
            },
        );

        let id1 = format!("{PREWARM_PREFIX}0123456789abcdef-1");
        fs::write(netns.join(&id1), b"").unwrap();
        let d1 = insert_fake_ready(
            &pool,
            1,
            PrewarmShellMeta {
                shell_id: id1.clone(),
                netns_name: id1.clone(),
                netns_inode: 2,
                netns_device: 1,
                pool_epoch: 77,
                host_boot_id: "boot-s".into(),
                ever_bound_to_tenant: false,
                state: PrewarmSlotState::ReadyFresh,
            },
        );

        let claimed = pool.claim_prewarm_shell().unwrap();
        assert_eq!(claimed.shell_id, id0);
        assert_eq!(pool.reclaim_idle_ready_shells_on_shutdown().unwrap(), 1);
        assert!(!d1.exists());
        assert!(!netns.join(&id1).exists());
        // Claimed in-flight shell was NOT touched by shutdown reclaim
        assert!(d0.exists());
        assert!(netns.join(&id0).exists());
    }

    #[test]
    fn claim_prewarm_shell_persists_claimed_and_ever_bound_to_disk() {
        let dir = tempfile::tempdir().unwrap();
        let chroot = dir.path().join("chroot");
        let netns = dir.path().join("netns");
        fs::create_dir(&chroot).unwrap();
        fs::create_dir(&netns).unwrap();
        let pool = test_pool(chroot, netns.clone(), 2, 55, "boot-c");

        let id = format!("{PREWARM_PREFIX}0123456789abcdef-0");
        fs::write(netns.join(&id), b"").unwrap();
        let shell_dir = insert_fake_ready(
            &pool,
            0,
            PrewarmShellMeta {
                shell_id: id.clone(),
                netns_name: id.clone(),
                netns_inode: 55,
                netns_device: 9,
                pool_epoch: 55,
                host_boot_id: "boot-c".into(),
                ever_bound_to_tenant: false,
                state: PrewarmSlotState::ReadyFresh,
            },
        );

        let claimed = pool.claim_prewarm_shell().expect("expected fresh shell");
        assert_eq!(claimed.shell_id, id);

        let persisted = pool.read_trusted_meta(&shell_dir).unwrap();
        assert_eq!(persisted.state, PrewarmSlotState::Claimed);
        assert!(persisted.ever_bound_to_tenant);
        assert!(pool.inspect_startup_meta_bound(&shell_dir, &id));
        assert!(
            pool.reclaim_unbound_prewarm_shells(&BTreeSet::new(), &BTreeSet::new())
                .is_err()
        );
        assert!(shell_dir.exists());
        assert!(netns.join(&id).exists());
    }

    #[test]
    fn inspect_startup_meta_bound_rejects_claimed_even_if_ever_bound_false() {
        let dir = tempfile::tempdir().unwrap();
        let chroot = dir.path().join("chroot");
        let netns = dir.path().join("netns");
        fs::create_dir(&chroot).unwrap();
        fs::create_dir(&netns).unwrap();
        let pool = test_pool(chroot, netns.clone(), 2, 66, "boot-d");

        let id = format!("{PREWARM_PREFIX}0123456789abcdef-0");
        let netns_path = netns.join(&id);
        fs::write(&netns_path, b"").unwrap();
        let shell_dir = insert_fake_ready(
            &pool,
            0,
            PrewarmShellMeta {
                shell_id: id.clone(),
                netns_name: id.clone(),
                netns_inode: 66,
                netns_device: 11,
                pool_epoch: 66,
                host_boot_id: "boot-d".into(),
                ever_bound_to_tenant: false,
                state: PrewarmSlotState::Claimed,
            },
        );

        assert!(pool.inspect_startup_meta_bound(&shell_dir, &id));
        assert!(
            pool.reclaim_unbound_prewarm_shells(&BTreeSet::new(), &BTreeSet::new())
                .is_err()
        );
        assert!(shell_dir.exists());
        assert!(netns_path.exists());
    }

    #[test]
    fn reclaim_unbound_prewarm_shells_rejects_netns_dev_ino_aliasing_live_file() {
        let dir = tempfile::tempdir().unwrap();
        let chroot = dir.path().join("chroot");
        let netns = dir.path().join("netns");
        fs::create_dir(&chroot).unwrap();
        fs::create_dir(&netns).unwrap();
        let pool = test_pool(chroot, netns.clone(), 2, 88, "boot-e");

        let shell_id = format!("{PREWARM_PREFIX}0123456789abcdef-0");
        let vm_name = "vm-0123456789abcdef-1".to_owned();
        let prewarm_netns = netns.join(&shell_id);
        let vm_netns = netns.join(&vm_name);
        fs::write(&prewarm_netns, b"").unwrap();
        // Simulate mid-adopt_prewarmed_network crash after bind-mount before umount:
        // vm-* and sp-prewarm-* refer to the same physical (dev, ino).
        fs::hard_link(&prewarm_netns, &vm_netns).unwrap();
        let shell_dir = insert_fake_ready(
            &pool,
            0,
            PrewarmShellMeta {
                shell_id: shell_id.clone(),
                netns_name: shell_id.clone(),
                netns_inode: 0,
                netns_device: 0,
                pool_epoch: 88,
                host_boot_id: "boot-e".into(),
                ever_bound_to_tenant: false,
                state: PrewarmSlotState::ReadyFresh,
            },
        );

        let active_names = BTreeSet::from([vm_name]);
        assert!(!active_names.contains(&shell_id));
        let active_netns_ids = pool.collect_active_bound_netns_ids(&active_names).unwrap();
        assert_eq!(active_netns_ids.len(), 1);
        assert!(pool.has_active_sandbox_binding(
            &shell_id,
            &shell_dir,
            &active_names,
            &active_netns_ids
        ));
        assert!(
            pool.reclaim_unbound_prewarm_shells(&active_names, &active_netns_ids)
                .is_err()
        );
        assert!(prewarm_netns.exists());
        assert!(vm_netns.exists());
        assert!(shell_dir.exists());
    }

    #[test]
    fn reclaim_unbound_prewarm_shells_rejects_netns_dev_ino_aliasing_meta_json() {
        let dir = tempfile::tempdir().unwrap();
        let chroot = dir.path().join("chroot");
        let netns = dir.path().join("netns");
        fs::create_dir(&chroot).unwrap();
        fs::create_dir(&netns).unwrap();
        let pool = test_pool(chroot, netns.clone(), 2, 99, "boot-f");

        let shell_id = format!("{PREWARM_PREFIX}0123456789abcdef-0");
        let vm_name = "vm-0123456789abcdef-7".to_owned();
        let vm_netns = netns.join(&vm_name);
        fs::write(&vm_netns, b"").unwrap();
        let vm_meta = fs::symlink_metadata(&vm_netns).unwrap();
        // Simulate crash after umount of /run/netns/sp-prewarm-* while .prewarm/<id>/meta.json
        // still records the same (netns_device, netns_inode) as the live vm-* netns.
        let shell_dir = insert_fake_ready(
            &pool,
            0,
            PrewarmShellMeta {
                shell_id: shell_id.clone(),
                netns_name: shell_id.clone(),
                netns_inode: vm_meta.ino(),
                netns_device: vm_meta.dev(),
                pool_epoch: 99,
                host_boot_id: "boot-f".into(),
                ever_bound_to_tenant: false,
                state: PrewarmSlotState::ReadyFresh,
            },
        );

        let active_names = BTreeSet::from([vm_name]);
        assert!(!active_names.contains(&shell_id));
        let active_netns_ids = pool.collect_active_bound_netns_ids(&active_names).unwrap();
        assert!(pool.has_active_sandbox_binding(
            &shell_id,
            &shell_dir,
            &active_names,
            &active_netns_ids
        ));
        assert!(
            pool.reclaim_unbound_prewarm_shells(&active_names, &active_netns_ids)
                .is_err()
        );
        assert!(shell_dir.exists());
        assert!(vm_netns.exists());
    }

    #[test]
    fn collect_active_bound_netns_ids_skips_missing_and_rejects_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let chroot = dir.path().join("chroot");
        let netns = dir.path().join("netns");
        fs::create_dir(&chroot).unwrap();
        fs::create_dir(&netns).unwrap();
        let pool = test_pool(chroot, netns.clone(), 2, 100, "boot-g");

        let missing = BTreeSet::from(["vm-0123456789abcdef-1".to_owned()]);
        assert!(
            pool.collect_active_bound_netns_ids(&missing)
                .unwrap()
                .is_empty()
        );

        let symlink_vm = "vm-0123456789abcdef-2".to_owned();
        let target = dir.path().join("target");
        fs::write(&target, b"").unwrap();
        std::os::unix::fs::symlink(&target, netns.join(&symlink_vm)).unwrap();
        let symlink_set = BTreeSet::from([symlink_vm]);
        assert!(pool.collect_active_bound_netns_ids(&symlink_set).is_err());
    }

    #[test]
    fn has_active_sandbox_binding_fails_closed_even_when_netns_ids_empty() {
        let dir = tempfile::tempdir().unwrap();
        let chroot = dir.path().join("chroot");
        let netns = dir.path().join("netns");
        fs::create_dir(&chroot).unwrap();
        fs::create_dir(&netns).unwrap();
        let pool = test_pool(chroot, netns.clone(), 2, 101, "boot-h");
        let empty_names = BTreeSet::new();
        let empty_ids = BTreeSet::new();

        // Corrupt meta.json with empty active_bound_netns_ids must return true.
        let id_corrupt = format!("{PREWARM_PREFIX}0123456789abcdef-0");
        let d_corrupt = pool.prewarm_root().join(&id_corrupt);
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&d_corrupt)
            .unwrap();
        fs::write(d_corrupt.join(PREWARM_META_FILE), b"{corrupt").unwrap();
        assert!(pool.has_active_sandbox_binding(&id_corrupt, &d_corrupt, &empty_names, &empty_ids));

        // Symlink /run/netns/<shell_id> with empty active_bound_netns_ids must return true.
        let id_symlink = format!("{PREWARM_PREFIX}0123456789abcdef-1");
        let d_symlink = pool.prewarm_root().join(&id_symlink);
        let target = dir.path().join("target");
        fs::write(&target, b"").unwrap();
        std::os::unix::fs::symlink(&target, netns.join(&id_symlink)).unwrap();
        assert!(pool.has_active_sandbox_binding(&id_symlink, &d_symlink, &empty_names, &empty_ids));
    }

    #[test]
    fn delete_and_trim_reject_invalid_or_mismatched_netns_identity() {
        let dir = tempfile::tempdir().unwrap();
        let chroot = dir.path().join("chroot");
        let netns = dir.path().join("netns");
        fs::create_dir(&chroot).unwrap();
        fs::create_dir(&netns).unwrap();
        let pool = test_pool(chroot, netns.clone(), 2, 102, "boot-i");

        for bad in ["", ".", "..", "a/b", "../escape"] {
            assert!(pool.delete_netns_if_present(bad).is_err());
        }

        // Mismatched disk netns_name must fail closed on trim.
        let id0 = format!("{PREWARM_PREFIX}0123456789abcdef-0");
        let other = format!("{PREWARM_PREFIX}0123456789abcdef-99");
        fs::write(netns.join(&id0), b"").unwrap();
        fs::write(netns.join(&other), b"").unwrap();
        let d0 = insert_fake_ready(
            &pool,
            0,
            PrewarmShellMeta {
                shell_id: id0.clone(),
                netns_name: id0.clone(),
                netns_inode: 1,
                netns_device: 1,
                pool_epoch: 102,
                host_boot_id: "boot-i".into(),
                ever_bound_to_tenant: false,
                state: PrewarmSlotState::ReadyFresh,
            },
        );
        let mut tampered = pool.read_trusted_meta(&d0).unwrap();
        tampered.netns_name = other.clone();
        pool.write_meta(&d0, &tampered, true).unwrap();
        assert!(pool.trim_excess_prewarm_shell().is_err());
        assert!(netns.join(&other).exists());

        // Mismatched disk pool_epoch must fail closed on shutdown reclaim.
        let id1 = format!("{PREWARM_PREFIX}0123456789abcdef-1");
        fs::write(netns.join(&id1), b"").unwrap();
        let d1 = insert_fake_ready(
            &pool,
            1,
            PrewarmShellMeta {
                shell_id: id1.clone(),
                netns_name: id1.clone(),
                netns_inode: 2,
                netns_device: 1,
                pool_epoch: 102,
                host_boot_id: "boot-i".into(),
                ever_bound_to_tenant: false,
                state: PrewarmSlotState::ReadyFresh,
            },
        );
        let mut stale_epoch = pool.read_trusted_meta(&d1).unwrap();
        stale_epoch.pool_epoch = 999;
        pool.write_meta(&d1, &stale_epoch, true).unwrap();
        assert!(pool.reclaim_idle_ready_shells_on_shutdown().is_err());
        assert!(netns.join(&id1).exists());
    }
}
