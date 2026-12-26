//! Durable host-inventory comparison and lifecycle reconciliation.

use core::maintenance::slots::HostSlotPhase;
use sandbox_controller_core as core;
use sandproof_controller_service::application::can_install_host_slot_binding;
use sandproof_controller_service::startup_inventory::{
    ContextPairAdmission, ObservedNetworkRecordAudit, ObservedPhysicalResources,
    ObservedPrepareFlags, ObservedProcessState, ObservedSlotAuditAction, ObservedSlotAuditInput,
    ObservedSlotOwnership, ObservedVmRecordAudit, SlotRecordUniqueness, StartupSlotLaunchAction,
    UncertainPrepareStatus, audit_host_slot_context_pair, audit_observed_slot_state,
    classify_observed_slot_ownership, classify_slot_record_uniqueness, startup_slot_launch_action,
};
use sandproof_controller_service::{ControllerJournal, CreateOptions, HostSlotContext};
use sandproof_node::{CredentialFault, LaunchCredentialStatus, LinuxWorker, ObservedSlot};
use sandproof_protocol::WorkAction;
use std::error::Error;

fn has_current_uncertain_prepare(
    journal: &ControllerJournal,
    world: &core::World,
    slot: &ObservedSlot,
    uncertain: &[WorkAction<core::EffectId>],
) -> Result<bool, Box<dyn Error>> {
    for action in uncertain {
        if let core::Command::PrepareVm {
            sandbox,
            generation,
            vm,
            slot: network_slot,
            ..
        } = action.command.command()
            && *sandbox == slot.sandbox
            && *generation == slot.generation
            && *vm == slot.vm
            && *network_slot == slot.slot
            && journal.matches_current_prepare(world, action)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn audit_host_inventory(
    node: &LinuxWorker,
    journal: &ControllerJournal,
) -> Result<(), Box<dyn Error>> {
    let host_slots = node.host_slot_inventory()?;
    let durable_slots = journal.host_slot_inventory()?;
    let world = journal.world()?;
    audit_host_slot_contexts(&durable_slots, &host_slots, |context| {
        can_install_host_slot_binding(&world, context.binding.sandbox)
    })?;
    let launches = startup_launch_options(&durable_slots, &host_slots, |sandbox| {
        Ok(journal.create_options(sandbox)?)
    })?;
    let inventory = node.inventory_with_launch_options(&launches)?;
    if !inventory.unbound_cgroups.is_empty() {
        return Err(format!(
            "unbound VM cgroups require operator reconciliation: {:?}",
            inventory.unbound_cgroups
        )
        .into());
    }
    if !inventory.unbound_claims.is_empty() {
        return Err(format!(
            "unbound VM claims require operator reconciliation: {:?}",
            inventory.unbound_claims
        )
        .into());
    }
    if !inventory.unbound_networks.is_empty() {
        return Err(format!(
            "unbound network namespaces require operator reconciliation: {:?}",
            inventory.unbound_networks
        )
        .into());
    }
    let uncertain = journal.uncertain_actions()?;
    for slot in &inventory.slots {
        if world.maintenance_state().is_some()
            && !host_slots.iter().any(|(context, phase)| {
                *phase == HostSlotPhase::Occupied
                    && context.binding.sandbox == slot.sandbox
                    && context.binding.generation == slot.generation
                    && context.binding.vm == slot.vm
                    && context.binding.network == slot.slot
                    && slot.owner.as_str() == format!("tenant-{}", context.binding.owner.0)
            })
        {
            return Err("host resource has no matching occupied physical position".into());
        }
        audit_host_slot(journal, &world, &uncertain, slot)?;
    }
    // Reclaim unbound prewarm shells only after all read-only inventory and
    // host-slot audits succeed.
    let ns = journal.deployment_namespace();
    let mut active_bound_names = std::collections::BTreeSet::new();
    for (context, phase) in durable_slots.iter().chain(host_slots.iter()) {
        if *phase != HostSlotPhase::Free {
            active_bound_names.insert(format!("vm-{ns}-{}", context.binding.vm.0));
        }
    }
    for slot in &inventory.slots {
        active_bound_names.insert(format!("vm-{ns}-{}", slot.vm.0));
    }
    let active_bound_netns_ids =
        collect_active_bound_netns_ids(std::path::Path::new("/run/netns"), &active_bound_names)?;
    node.reclaim_unbound_prewarm_shells(&active_bound_names, &active_bound_netns_ids)?;
    // No credential exception skips a physical slot or an orphan census. Only
    // after the complete audit may a trusted original binding isolate a leaf
    // credential failure; all original occupancy and unknown actions remain.
    for slot in &inventory.slots {
        let options = journal.create_options(slot.sandbox)?;
        let fault = audit_launch_credential_binding(
            journal.original_data_credential(slot.sandbox)?,
            slot.generation,
            || node.has_bound_launch_secret(slot.sandbox, slot.generation, &options),
            |digest| node.audit_launch_credential(slot.sandbox, slot.generation, &options, digest),
        )?;
        if fault.is_some() {
            eprintln!(
                "sandbox {} retains its original resources with an unavailable launch credential",
                slot.sandbox.0
            );
        }
    }
    Ok(())
}

fn collect_active_bound_netns_ids(
    netns_dir: &std::path::Path,
    active_bound_names: &std::collections::BTreeSet<String>,
) -> Result<std::collections::BTreeSet<(u64, u64)>, Box<dyn Error>> {
    use std::os::unix::fs::MetadataExt;
    let mut ids = std::collections::BTreeSet::new();
    for name in active_bound_names {
        let path = netns_dir.join(name);
        match std::fs::symlink_metadata(&path) {
            Ok(metadata)
                if !metadata.file_type().is_symlink()
                    && metadata.is_file()
                    && metadata.uid() == 0 =>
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

/// Select durable host slots whose physical position is still `Occupied` and
/// therefore require original launch options during startup inventory.
/// Includes `HostSlotPhase::Releasing` so a crash between durable
/// `BeginRelease` and physical slot release passes cold-start audit and
/// resumes release cleanly.
fn startup_launch_options(
    durable: &[(HostSlotContext, HostSlotPhase)],
    observed: &[(HostSlotContext, HostSlotPhase)],
    mut create_options: impl FnMut(core::SandboxId) -> Result<CreateOptions, Box<dyn Error>>,
) -> Result<
    std::collections::BTreeMap<core::SandboxId, (HostSlotContext, CreateOptions)>,
    Box<dyn Error>,
> {
    let observed_phase_by_position: std::collections::BTreeMap<_, _> = observed
        .iter()
        .map(|(context, phase)| (context.position.0, *phase))
        .collect();
    let mut launches = std::collections::BTreeMap::new();
    for (context, phase) in durable {
        let observed_phase = observed_phase_by_position.get(&context.position.0).copied();
        match startup_slot_launch_action(*phase, observed_phase) {
            StartupSlotLaunchAction::IncludeLaunchOptions => {
                launches.insert(
                    context.binding.sandbox,
                    (*context, create_options(context.binding.sandbox)?),
                );
            }
            StartupSlotLaunchAction::SkipSlot => {}
        }
    }
    Ok(launches)
}

/// Compare durable identities before inspecting live resources. Only the
/// two transaction boundaries may lag: journal bind before node bind, and
/// journal `BeginRelease` before node release/`ConfirmRelease`. Free tombstones
/// remain mandatory, but never require a retired sandbox's old secret.
fn audit_host_slot_contexts(
    durable: &[(HostSlotContext, HostSlotPhase)],
    observed: &[(HostSlotContext, HostSlotPhase)],
    can_install: impl Fn(&HostSlotContext) -> bool,
) -> Result<(), Box<dyn Error>> {
    for records in [durable, observed] {
        let mut positions = std::collections::BTreeSet::new();
        let mut identities = std::collections::BTreeSet::new();
        for (context, _) in records {
            let position_is_new = positions.insert(context.position.0);
            let vm_id_is_new = identities.insert(context.binding.vm.0);
            match classify_slot_record_uniqueness(position_is_new, vm_id_is_new) {
                SlotRecordUniqueness::Unique => {}
                SlotRecordUniqueness::DuplicatePositionOrVmId => {
                    return Err("duplicate bounded host position or VM identity".into());
                }
            }
        }
    }
    let observed_by_position: std::collections::BTreeMap<_, _> = observed
        .iter()
        .map(|record| (record.0.position.0, record))
        .collect();
    let durable_positions: std::collections::BTreeSet<_> =
        durable.iter().map(|record| record.0.position.0).collect();
    for (context, phase) in durable {
        let host = observed_by_position.get(&context.position.0).copied();
        let install_allowed = can_install(context);
        match audit_host_slot_context_pair(*context, *phase, host.copied(), install_allowed) {
            ContextPairAdmission::AdmitFreshInstall
            | ContextPairAdmission::AdmitRebindAfterFree
            | ContextPairAdmission::AdmitExactMatch
            | ContextPairAdmission::AdmitReleaseLagOccupied
            | ContextPairAdmission::AdmitReleaseLagRetiring
            | ContextPairAdmission::AdmitFreeTombstone => {}
            ContextPairAdmission::RejectBindingMismatch
            | ContextPairAdmission::RejectNonMonotoneVmId
            | ContextPairAdmission::RejectInstallForbidden
            | ContextPairAdmission::RejectInvalidPhaseLag => {
                return Err("bounded host binding differs from durable controller position".into());
            }
        }
    }
    for (context, _) in observed {
        match classify_observed_slot_ownership(durable_positions.contains(&context.position.0)) {
            ObservedSlotOwnership::MatchedDurable => {}
            ObservedSlotOwnership::OrphanObserved => {
                return Err("bounded host position has no durable controller binding".into());
            }
        }
    }
    Ok(())
}

fn audit_host_slot(
    journal: &ControllerJournal,
    world: &core::World,
    uncertain: &[WorkAction<core::EffectId>],
    slot: &ObservedSlot,
) -> Result<(), Box<dyn Error>> {
    let record = world
        .sandbox_record(slot.sandbox)
        .ok_or("host slot has no durable sandbox")?;
    if slot.owner.as_str() != format!("tenant-{}", record.owner.0) {
        return Err("host slot owner differs from durable sandbox".into());
    }
    let planned = world.operation_records().iter().any(|(key, _)| {
        key.sandbox == slot.sandbox
            && world.operation_plan(*key).is_some_and(|plan| {
                plan.generation == slot.generation
                    && plan.vm == Some(slot.vm)
                    && plan.slot == Some(slot.slot)
            })
    });
    if !planned {
        return Err("host slot has no matching durable resource plan".into());
    }
    let process_state = match slot.process.as_ref() {
        None => ObservedProcessState::Absent,
        Some(process) if process.state == sandbox_runtime::VmState::Stopped => {
            ObservedProcessState::Stopped
        }
        Some(_) => ObservedProcessState::LiveOrUnknown,
    };
    let vm_record = world.vm_record(slot.vm).map(|vm| ObservedVmRecordAudit {
        identity_matches: vm.sandbox == slot.sandbox && vm.generation == slot.generation,
        reclaimed: vm.status == core::VmStatus::Reclaimed,
    });
    let network_record = world
        .slot_record(slot.slot)
        .map(|network| ObservedNetworkRecordAudit {
            identity_matches: network.sandbox == slot.sandbox
                && network.generation == slot.generation
                && network.vm == slot.vm,
            reclaimed: network.reclaimed,
        });
    let input = ObservedSlotAuditInput {
        sandbox_phase: record.phase,
        helper_pending: slot.helper_pending,
        prepare_flags: ObservedPrepareFlags {
            aborted_unlaunched: slot.aborted_unlaunched,
            failed_prepare_reclaimed: slot.failed_prepare_reclaimed,
        },
        claim_present: slot.claim_present,
        process_state,
        resources: ObservedPhysicalResources {
            has_network: slot.network_inode.is_some(),
            has_disk: slot.disk_inode.is_some(),
            has_cgroup: slot.cgroup_inode.is_some(),
        },
        uncertain_prepare: UncertainPrepareStatus::NotQueried,
        vm_record,
        network_record,
    };
    let action = match audit_observed_slot_state(input) {
        ObservedSlotAuditAction::RequireCurrentUncertainPrepare => {
            let status = if has_current_uncertain_prepare(journal, world, slot, uncertain)? {
                UncertainPrepareStatus::Matched
            } else {
                UncertainPrepareStatus::Absent
            };
            audit_observed_slot_state(ObservedSlotAuditInput {
                uncertain_prepare: status,
                ..input
            })
        }
        other => other,
    };
    match action {
        ObservedSlotAuditAction::Accept | ObservedSlotAuditAction::AcceptHelperPending => Ok(()),
        ObservedSlotAuditAction::RequireCurrentUncertainPrepare
        | ObservedSlotAuditAction::RejectClaimWithoutProcess => {
            Err("VM claim has no exact process record; manual reconciliation required".into())
        }
        ObservedSlotAuditAction::RejectFailedPrepareResidue => {
            Err("reclaimed failed PrepareVm still has physical resources".into())
        }
        ObservedSlotAuditAction::RejectVmIdentityMismatch => {
            Err("host VM identity differs from durable resource".into())
        }
        ObservedSlotAuditAction::RejectReclaimedVmResidue => {
            Err("reclaimed VM still has physical resources".into())
        }
        ObservedSlotAuditAction::RejectNetworkIdentityMismatch => {
            Err("host network identity differs from durable resource".into())
        }
        ObservedSlotAuditAction::RejectReclaimedNetworkResidue => {
            Err("reclaimed network slot still exists on host".into())
        }
        ObservedSlotAuditAction::RejectDestroyedLiveVm => {
            Err("terminal sandbox still has a live or unobservable VM".into())
        }
    }
}

fn audit_launch_credential_binding(
    original: Option<(core::Generation, [u8; 32])>,
    generation: core::Generation,
    has_bound_secret: impl FnOnce() -> Result<bool, Box<dyn Error>>,
    inspect: impl FnOnce(&[u8; 32]) -> Result<LaunchCredentialStatus, Box<dyn Error>>,
) -> Result<Option<CredentialFault>, Box<dyn Error>> {
    let Some((registered_generation, digest)) = original else {
        // Preserve the existing absence behavior for an intact descriptor, but
        // never grant a local exception without an original digest binding.
        return if has_bound_secret()? {
            Ok(None)
        } else {
            Err("host slot has no matching durable launch configuration".into())
        };
    };
    if registered_generation != generation {
        return Err("host credential binding has a different original generation".into());
    }
    match inspect(&digest)? {
        LaunchCredentialStatus::Intact => Ok(None),
        LaunchCredentialStatus::Unavailable(fault) => Ok(Some(fault)),
    }
}

#[cfg(test)]
mod tests;
