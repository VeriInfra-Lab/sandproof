//! Read-only host inventory; uncertain resources stay occupied.
use super::{
    BTreeMap, BTreeSet, CreateOptions, File, HostInventory, HostSlotContext, LinuxWorker,
    MetadataExt, NodeResult, ObservedSlot, OsStrExt, PREWARM_PREFIX, Path, PathBuf,
    PrewarmStartupAction, RuntimeError, RuntimePhysicalObserver, SlotBinding, VmState,
    check_trusted_path, core, decide_prewarm_startup_action, fs, helper_observation_pending,
    host_slots, prewarm_pool,
};

/// Exhaustive classification of a physical host-slot record during inventory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub(crate) enum PhysicalSlotRecordAction {
    /// Physical host slot is `Occupied`: verify occupied binding and inspect
    /// live resources via the observer (requesting original launch options).
    InspectOccupied,
    /// Physical host slot is `Releasing` or `Free`: verify retiring context and
    /// skip live resource inspection / launch-option lookup.
    SkipRetiring,
    /// No physical host-slot entry exists for this slot file's VM ID.
    RejectMissingHostSlot,
}

/// Classify a slot file record from its matching physical host-slot phase.
pub(crate) fn classify_physical_slot_record(
    physical_phase: Option<core::maintenance::slots::HostSlotPhase>,
) -> PhysicalSlotRecordAction {
    match physical_phase {
        Some(core::maintenance::slots::HostSlotPhase::Occupied) => {
            PhysicalSlotRecordAction::InspectOccupied
        }
        Some(
            core::maintenance::slots::HostSlotPhase::Releasing
            | core::maintenance::slots::HostSlotPhase::Free,
        ) => PhysicalSlotRecordAction::SkipRetiring,
        None => PhysicalSlotRecordAction::RejectMissingHostSlot,
    }
}

/// Exhaustive launch-option lookup decision for `inventory_with_launch_options`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub(crate) enum InventoryLaunchLookupDecision {
    UseLaunchOptions,
    RejectMissingLaunchInputs,
    RejectMismatchedHostContext,
}

/// Decide whether original controller launch options may be used to observe an
/// occupied physical slot.
pub(crate) fn decide_inventory_launch_lookup(
    has_launch_options: bool,
    matching_stored_phase: Option<core::maintenance::slots::HostSlotPhase>,
) -> InventoryLaunchLookupDecision {
    if !has_launch_options {
        return InventoryLaunchLookupDecision::RejectMissingLaunchInputs;
    }
    match classify_physical_slot_record(matching_stored_phase) {
        PhysicalSlotRecordAction::InspectOccupied => {
            InventoryLaunchLookupDecision::UseLaunchOptions
        }
        PhysicalSlotRecordAction::SkipRetiring
        | PhysicalSlotRecordAction::RejectMissingHostSlot => {
            InventoryLaunchLookupDecision::RejectMismatchedHostContext
        }
    }
}

impl LinuxWorker {
    /// Enumerate slots, VM claims and network handles in this deployment
    /// namespace, including incomplete launches. This is evidence for
    /// reconciliation, not authority to kill or remove anything.
    /// Unexpected/corrupt entries fail closed.
    /// # Errors
    /// Rejects unsafe paths, malformed bindings or mismatched host identities.
    pub fn inventory(&self) -> NodeResult<HostInventory> {
        self.inventory_with(|binding| {
            let config = self.runtime_config(binding.sandbox, binding.vm)?;
            Ok(RuntimePhysicalObserver::for_existing(config.into())?)
        })
    }

    /// Inspect every physical resource using the controller's original launch
    /// inputs, never an unreadable credential or a current template alias.
    /// This grants no worker, initialization, stopping or cleanup capability.
    /// # Errors
    /// Rejects missing/mismatched original bindings and all physical corruption.
    pub fn inventory_with_launch_options(
        &self,
        launches: &BTreeMap<core::SandboxId, (HostSlotContext, CreateOptions)>,
    ) -> NodeResult<HostInventory> {
        let host_slots = self.host_slot_inventory()?;
        self.inventory_with(|binding| {
            let entry = launches.get(&binding.sandbox);
            let matching_stored_phase = entry.and_then(|(context, _)| {
                host_slots
                    .iter()
                    .find(|(stored, _)| stored == context)
                    .map(|(_, phase)| *phase)
            });
            let options =
                match decide_inventory_launch_lookup(entry.is_some(), matching_stored_phase) {
                    InventoryLaunchLookupDecision::UseLaunchOptions => {
                        let (context, options) =
                            entry.ok_or("host slot has no original controller launch inputs")?;
                        host_slots::require_slot_binding(binding, context.binding)?;
                        options
                    }
                    InventoryLaunchLookupDecision::RejectMissingLaunchInputs => {
                        return Err("host slot has no original controller launch inputs".into());
                    }
                    InventoryLaunchLookupDecision::RejectMismatchedHostContext => {
                        if let Some((context, _)) = entry {
                            host_slots::require_slot_binding(binding, context.binding)?;
                        }
                        return Err("original launch has a different physical host context".into());
                    }
                };
            options.validate()?;
            let config =
                self.observation_config(binding.sandbox, binding.vm, options.template.as_ref())?;
            Ok(RuntimePhysicalObserver::for_existing(config)?)
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "closed inventory checks each recorded host resource and orphan claim without silently skipping malformed entries"
    )]
    pub(super) fn inventory_with(
        &self,
        observer: impl Fn(&SlotBinding) -> NodeResult<RuntimePhysicalObserver>,
    ) -> NodeResult<HostInventory> {
        let prefix = format!("slot-{}-", self.config.namespace);
        let mut slots = Vec::new();
        let host_slots = self.host_slot_inventory()?;
        let retiring: BTreeSet<_> = host_slots
            .iter()
            .filter_map(
                |(context, phase)| match classify_physical_slot_record(Some(*phase)) {
                    PhysicalSlotRecordAction::SkipRetiring => {
                        Some(self.vm_name(context.binding.vm))
                    }
                    PhysicalSlotRecordAction::InspectOccupied
                    | PhysicalSlotRecordAction::RejectMissingHostSlot => None,
                },
            )
            .collect();
        let mut bound = retiring.clone();
        for entry in fs::read_dir(self.config.state_dir.join("slots"))? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "non-UTF8 slot name")?;
            if !name.starts_with(&prefix) {
                continue;
            }
            let number = name
                .strip_prefix(&prefix)
                .and_then(|tail| tail.strip_suffix(".json"))
                .ok_or("invalid slot filename")?
                .parse::<u64>()?;
            let path = entry.path();
            check_trusted_path(&path)?;
            let metadata = fs::symlink_metadata(&path)?;
            if !metadata.is_file() || metadata.uid() != 0 || metadata.mode() & 0o077 != 0 {
                return Err("untrusted slot record".into());
            }
            let binding: SlotBinding = crate::json_file::from_reader(File::open(&path)?)?;
            if binding.slot.0 != number {
                return Err("slot filename or VM identity mismatch".into());
            }
            let vm_name = self.vm_name(binding.vm);
            let host_entry = host_slots
                .iter()
                .find(|(context, _)| context.binding.vm == binding.vm);
            match classify_physical_slot_record(host_entry.map(|(_, phase)| *phase)) {
                PhysicalSlotRecordAction::SkipRetiring => {
                    let (context, _) = host_entry.ok_or("missing retiring context")?;
                    host_slots::require_slot_binding(&binding, context.binding)?;
                    continue;
                }
                PhysicalSlotRecordAction::RejectMissingHostSlot => {
                    self.require_occupied_binding(&binding)?;
                    return Err("missing occupied host position for slot binding".into());
                }
                PhysicalSlotRecordAction::InspectOccupied => {
                    self.require_occupied_binding(&binding)?;
                }
            }
            if !bound.insert(vm_name.clone()) {
                return Err("one VM is bound to multiple network slots".into());
            }
            let position = self.physical_slot_for_vm(binding.vm)?;
            let context = self.runtime_host_slot(position, binding.vm)?;
            let helper_pending = helper_observation_pending(
                context.helper_gate.try_acquire(Some(&context)).map(drop),
            )?;
            let claim = self.config.chroot_base.join(".claims").join(&vm_name);
            let claim_present = match fs::symlink_metadata(&claim) {
                Ok(metadata)
                    if metadata.is_dir()
                        && metadata.uid() == 0
                        && metadata.mode().trailing_zeros() >= 6 =>
                {
                    true
                }
                Ok(_) => return Err("untrusted VM claim".into()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => return Err(error.into()),
            };
            let runtime = observer(&binding)?;
            let aborted_unlaunched =
                claim_present && !helper_pending && runtime.was_reclaimed_unlaunched(&vm_name)?;
            let failed_prepare_reclaimed = claim_present
                && !helper_pending
                && runtime.was_reclaimed_stopped_prepare(&vm_name)?;
            let process = if claim_present && !helper_pending {
                match runtime.observe(&vm_name) {
                    Ok(physical_record) => Some(physical_record),
                    Err(RuntimeError::MissingRecord) => None,
                    Err(error) => return Err(error.into()),
                }
            } else {
                None
            };
            let network = PathBuf::from(format!("/run/netns/{vm_name}"));
            let network_inode = match fs::symlink_metadata(&network) {
                Ok(metadata) if metadata.is_file() && metadata.uid() == 0 => Some(metadata.ino()),
                Ok(_) => return Err("untrusted network namespace handle".into()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.into()),
            };
            // An extant namespace is not evidence that its firewall still
            // enforces the policy. A live (or unobservable) VM must retain
            // the exact pre-launch guard across controller/worker restarts.
            // Incomplete, definitely stopped launches are handled by the
            // separate exact-resource reclamation path instead.
            if process
                .as_ref()
                .is_some_and(|observed| observed.state != VmState::Stopped)
            {
                let observed_inode = runtime.observe_recorded_network(&vm_name)?;
                if network_inode != Some(observed_inode) {
                    return Err("live VM network guard or namespace identity changed".into());
                }
            }
            let disk = self
                .config
                .chroot_base
                .join(
                    self.config
                        .firecracker
                        .file_name()
                        .ok_or("invalid firecracker name")?,
                )
                .join(&vm_name)
                .join("root/rootfs.ext4");
            let jail_observation = if helper_pending {
                None
            } else {
                let observation = runtime.observe_jail(&vm_name)?;
                if matches!(observation, sandbox_runtime::JailObservation::Unregistered) {
                    return Err("VM jail is present without directory authority".into());
                }
                Some(observation)
            };
            let disk_inode = match fs::symlink_metadata(&disk) {
                Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {
                    if jail_observation == Some(sandbox_runtime::JailObservation::Absent) {
                        return Err("disk appeared after observing jail absence".into());
                    }
                    Some(metadata.ino())
                }
                Ok(_) => return Err("untrusted VM disk".into()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.into()),
            };
            slots.push(ObservedSlot {
                owner: binding.owner,
                sandbox: binding.sandbox,
                generation: binding.generation,
                vm: binding.vm,
                slot: binding.slot,
                claim_present,
                helper_pending,
                aborted_unlaunched,
                failed_prepare_reclaimed,
                process,
                network_inode,
                disk_inode,
                cgroup_inode: runtime.cgroup_inode(&vm_name)?,
            });
        }
        slots.sort_by_key(|slot| slot.slot.0);
        let mut unbound_claims = Vec::new();
        let claims = self.config.chroot_base.join(".claims");
        match fs::read_dir(&claims) {
            Ok(entries) => {
                let vm_prefix = format!("vm-{}-", self.config.namespace);
                for entry in entries {
                    let entry = entry?;
                    let name = entry
                        .file_name()
                        .into_string()
                        .map_err(|_| "non-UTF8 claim name")?;
                    if !name.starts_with(&vm_prefix) {
                        continue;
                    }
                    name.strip_prefix(&vm_prefix)
                        .and_then(|number| number.parse::<u64>().ok())
                        .ok_or("invalid VM claim number")?;
                    let metadata = fs::symlink_metadata(entry.path())?;
                    if !entry.file_type()?.is_dir()
                        || metadata.uid() != 0
                        || metadata.mode().trailing_zeros() < 6
                    {
                        return Err("invalid VM claim name or type".into());
                    }
                    if !bound.contains(&name) {
                        unbound_claims.push(name);
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        unbound_claims.sort();
        let mut unbound_networks = Vec::new();
        let networks = Path::new("/run/netns");
        let vm_prefix = format!("vm-{}-", self.config.namespace);
        let prewarm_prefix = format!("{PREWARM_PREFIX}{}-", self.config.namespace);
        let prewarm_root = self.config.chroot_base.join(prewarm_pool::PREWARM_DIR_NAME);
        let bound_netns_ids = self.prewarm_pool.collect_active_bound_netns_ids(&bound)?;
        match fs::read_dir(networks) {
            Ok(entries) => {
                check_trusted_path(networks)?;
                for entry in entries {
                    let entry = entry?;
                    let is_prewarm_prefix = entry
                        .file_name()
                        .as_bytes()
                        .starts_with(prewarm_prefix.as_bytes());
                    let is_vm_prefix = entry
                        .file_name()
                        .as_bytes()
                        .starts_with(vm_prefix.as_bytes());
                    if !is_prewarm_prefix && !is_vm_prefix {
                        continue;
                    }
                    let name = entry
                        .file_name()
                        .into_string()
                        .map_err(|_| "non-UTF8 network namespace name")?;
                    let metadata = fs::symlink_metadata(entry.path())?;
                    if is_prewarm_prefix && (!metadata.is_file() || metadata.uid() != 0) {
                        return Err("invalid prewarm network namespace identity or type".into());
                    }
                    let ever_bound = if is_prewarm_prefix {
                        self.prewarm_pool
                            .inspect_startup_meta_bound(&prewarm_root.join(&name), &name)
                    } else {
                        false
                    };
                    let has_active_binding = if is_prewarm_prefix {
                        self.prewarm_pool.has_active_sandbox_binding(
                            &name,
                            &prewarm_root.join(&name),
                            &bound,
                            &bound_netns_ids,
                        )
                    } else {
                        bound.contains(&name)
                    };
                    match decide_prewarm_startup_action(
                        is_prewarm_prefix,
                        has_active_binding,
                        ever_bound,
                    ) {
                        PrewarmStartupAction::ReclaimUnboundPrewarmed => continue,
                        PrewarmStartupAction::RejectAmbiguousResource => {
                            return Err(
                                format!("ambiguous prewarmed network namespace {name}").into()
                            );
                        }
                        PrewarmStartupAction::HandOffToDurableAudit => {}
                    }
                    let number = name
                        .strip_prefix(&vm_prefix)
                        .and_then(|number| number.parse::<u64>().ok())
                        .ok_or("invalid network namespace number")?;
                    if name != format!("{vm_prefix}{number}")
                        || !metadata.is_file()
                        || metadata.uid() != 0
                    {
                        return Err("invalid network namespace identity or type".into());
                    }
                    if !bound.contains(&name) {
                        unbound_networks.push(name);
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        match fs::read_dir(&prewarm_root) {
            Ok(entries) => {
                check_trusted_path(&prewarm_root)?;
                for entry in entries {
                    let entry = entry?;
                    let name = entry
                        .file_name()
                        .into_string()
                        .map_err(|_| "non-UTF8 prewarm entry name")?;
                    if !name.starts_with(&prewarm_prefix) {
                        if name.starts_with(PREWARM_PREFIX) {
                            continue;
                        }
                        return Err("unexpected entry in .prewarm directory".into());
                    }
                    let ever_bound = self
                        .prewarm_pool
                        .inspect_startup_meta_bound(&entry.path(), &name);
                    let has_active_binding = self.prewarm_pool.has_active_sandbox_binding(
                        &name,
                        &entry.path(),
                        &bound,
                        &bound_netns_ids,
                    );
                    match decide_prewarm_startup_action(true, has_active_binding, ever_bound) {
                        PrewarmStartupAction::RejectAmbiguousResource => {
                            return Err(
                                format!("ambiguous prewarmed shell directory {name}").into()
                            );
                        }
                        PrewarmStartupAction::ReclaimUnboundPrewarmed
                        | PrewarmStartupAction::HandOffToDurableAudit => {}
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        unbound_networks.sort();
        Ok(HostInventory {
            unbound_cgroups: self.unbound_cgroups(&bound)?,
            slots,
            unbound_claims,
            unbound_networks,
        })
    }

    pub(super) fn unbound_cgroups(&self, bound: &BTreeSet<String>) -> NodeResult<Vec<String>> {
        let mut unbound = Vec::new();
        if let Some(settings) = &self.config.host_resources {
            settings.validate(self.config.memory_mib)?;
            let prefix = format!("vm-{}-", self.config.namespace);
            for entry in fs::read_dir(&settings.cgroup_parent)? {
                let entry = entry?;
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| "non-UTF8 cgroup name")?;
                if !name.starts_with(&prefix) {
                    continue;
                }
                let number = name
                    .strip_prefix(&prefix)
                    .and_then(|value| value.parse::<u64>().ok())
                    .ok_or("invalid cgroup VM number")?;
                if name != format!("{prefix}{number}") || !entry.file_type()?.is_dir() {
                    return Err("invalid VM cgroup identity or type".into());
                }
                check_trusted_path(&entry.path())?;
                if !bound.contains(&name) {
                    unbound.push(name);
                }
            }
        }
        unbound.sort();
        Ok(unbound)
    }
}

#[cfg(test)]
mod tests {
    use super::core::maintenance::slots::{HostBinding, HostSlotId, HostSlotPhase};
    use super::*;
    use sandproof_controller_service::startup_inventory::{
        ContextPairAdmission, StartupSlotLaunchAction, audit_host_slot_context_pair,
        startup_slot_launch_action,
    };

    fn ctx(vm: u64, previous: Option<u64>) -> HostSlotContext {
        HostSlotContext {
            position: HostSlotId(0),
            expected_previous: previous.map(core::VmId),
            binding: HostBinding {
                owner: core::TenantId(1),
                sandbox: core::SandboxId(vm),
                generation: 1,
                vm: core::VmId(vm),
                network: core::NetSlotId(vm),
            },
        }
    }

    #[test]
    fn classify_physical_slot_record_exhaustive() {
        use HostSlotPhase::{Free, Occupied, Releasing};
        assert_eq!(
            classify_physical_slot_record(Some(Occupied)),
            PhysicalSlotRecordAction::InspectOccupied
        );
        assert_eq!(
            classify_physical_slot_record(Some(Releasing)),
            PhysicalSlotRecordAction::SkipRetiring
        );
        assert_eq!(
            classify_physical_slot_record(Some(Free)),
            PhysicalSlotRecordAction::SkipRetiring
        );
        assert_eq!(
            classify_physical_slot_record(None),
            PhysicalSlotRecordAction::RejectMissingHostSlot
        );
    }

    #[test]
    fn decide_inventory_launch_lookup_exhaustive() {
        use HostSlotPhase::{Free, Occupied, Releasing};
        for stored in [None, Some(Occupied), Some(Releasing), Some(Free)] {
            assert_eq!(
                decide_inventory_launch_lookup(false, stored),
                InventoryLaunchLookupDecision::RejectMissingLaunchInputs
            );
        }
        assert_eq!(
            decide_inventory_launch_lookup(true, Some(Occupied)),
            InventoryLaunchLookupDecision::UseLaunchOptions
        );
        for stored in [None, Some(Releasing), Some(Free)] {
            assert_eq!(
                decide_inventory_launch_lookup(true, stored),
                InventoryLaunchLookupDecision::RejectMismatchedHostContext
            );
        }
    }

    #[test]
    fn admitted_wal_lag_pairs_agree_between_server_and_node_inventory() {
        use HostSlotPhase::{Free, Occupied, Releasing};
        let first = ctx(1, None);
        let second = ctx(2, Some(1));
        let legal_pairs = [
            (
                first,
                Occupied,
                None,
                true,
                ContextPairAdmission::AdmitFreshInstall,
            ),
            (
                second,
                Occupied,
                Some((first, Free)),
                true,
                ContextPairAdmission::AdmitRebindAfterFree,
            ),
            (
                first,
                Occupied,
                Some((first, Occupied)),
                false,
                ContextPairAdmission::AdmitExactMatch,
            ),
            (
                first,
                Releasing,
                Some((first, Occupied)),
                false,
                ContextPairAdmission::AdmitReleaseLagOccupied,
            ),
            (
                first,
                Releasing,
                Some((first, Releasing)),
                false,
                ContextPairAdmission::AdmitReleaseLagRetiring,
            ),
            (
                first,
                Releasing,
                Some((first, Free)),
                false,
                ContextPairAdmission::AdmitReleaseLagRetiring,
            ),
            (
                first,
                Free,
                Some((first, Free)),
                false,
                ContextPairAdmission::AdmitFreeTombstone,
            ),
        ];
        for (durable, durable_phase, observed, can_install, expected_admission) in legal_pairs {
            assert_eq!(
                audit_host_slot_context_pair(durable, durable_phase, observed, can_install),
                expected_admission
            );
            let obs_phase = observed.map(|(_, phase)| phase);
            let launch_action = startup_slot_launch_action(durable_phase, obs_phase);
            let physical_action = classify_physical_slot_record(obs_phase);
            assert_eq!(
                launch_action == StartupSlotLaunchAction::IncludeLaunchOptions,
                physical_action == PhysicalSlotRecordAction::InspectOccupied
            );
            if physical_action == PhysicalSlotRecordAction::InspectOccupied {
                assert_eq!(
                    decide_inventory_launch_lookup(true, obs_phase),
                    InventoryLaunchLookupDecision::UseLaunchOptions
                );
            }
        }
    }

    #[test]
    fn prewarm_inventory_netns_dev_ino_aliasing_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let chroot = dir.path().join("chroot");
        let netns = dir.path().join("netns");
        fs::create_dir(&chroot).unwrap();
        fs::create_dir(&netns).unwrap();
        let uid = rustix::process::geteuid().as_raw();
        let pool = prewarm_pool::PrewarmPool::new_for_test(
            "0123456789abcdef".to_owned(),
            chroot.clone(),
            netns.clone(),
            uid,
            2,
            10,
            "boot-inv",
        );
        let vm_name = "vm-0123456789abcdef-1".to_owned();
        let prewarm_name = format!("{PREWARM_PREFIX}0123456789abcdef-0");
        fs::write(netns.join(&prewarm_name), b"").unwrap();
        fs::hard_link(netns.join(&prewarm_name), netns.join(&vm_name)).unwrap();
        let prewarm_root = chroot.join(prewarm_pool::PREWARM_DIR_NAME);
        let shell_dir = prewarm_root.join(&prewarm_name);
        fs::create_dir_all(&shell_dir).unwrap();
        let bound = BTreeSet::from([vm_name]);
        let bound_netns_ids = pool.collect_active_bound_netns_ids(&bound).unwrap();
        let has_active_binding =
            pool.has_active_sandbox_binding(&prewarm_name, &shell_dir, &bound, &bound_netns_ids);
        assert!(has_active_binding);
        assert_eq!(
            decide_prewarm_startup_action(true, has_active_binding, false),
            PrewarmStartupAction::RejectAmbiguousResource
        );
    }
}
