//! Terminal closure for a completed Unload whose physical position was already
//! released. The journal supplies the original `ConfirmRelease` witness under its
//! writer transaction; a presently Free position is never such a witness.
use super::{
    MaintenanceReject,
    slots::{HostBinding, HostSlotId},
};
use crate::{
    Authority, Command, EffectId, EffectOrigin, EffectStatus, Epoch, LogicalEffectId,
    LogicalEffectResult, OperationInput, OperationKey, OperationKind, OperationResult,
    OperationStatus, Phase, SandboxId, VmId, VmStatus, World,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ReleasedExecution {
    pub key: OperationKey,
    pub epoch: Epoch,
    pub position: HostSlotId,
    pub expected_previous: Option<VmId>,
    pub binding: HostBinding,
    pub release_input_sequence: u64,
}

impl ReleasedExecution {
    #[must_use]
    pub fn command(self) -> Command {
        Command::InstallFence {
            sandbox: self.key.sandbox,
            epoch: self.epoch,
            terminal: true,
        }
    }
}

// Structural validation is shared before publication and during recovery. It
// does not authenticate a release: the same journal transaction and its saved
// HostReleaseWitness must additionally bind every field and input_sequence.
#[must_use]
pub fn valid_basis(world: &World, basis: ReleasedExecution) -> bool {
    current_operation_valid(world, basis)
        && released_resources_valid(world, basis)
        && remaining_effects_closed(world, basis)
}

fn expected_previous_valid(expected: Option<VmId>, current: VmId) -> bool {
    match expected {
        Some(old) => old.0 < current.0,
        None => true,
    }
}

fn released_operation_row_ok(
    row: &crate::SandboxRecord,
    operation: crate::Operation,
    ledger: &crate::OperationLedgerRecord,
    basis: ReleasedExecution,
) -> bool {
    let before = row.phase == Phase::Revoking
        && matches!(
            operation.status,
            OperationStatus::Pending | OperationStatus::OutcomeUnknown
        )
        && ledger.result.is_none();
    let after = row.phase == Phase::Destroyed
        && operation.status == OperationStatus::Succeeded
        && ledger.result == Some(OperationResult::Destroyed);
    (before || after)
        && row.terminal
        && row.owner == basis.binding.owner
        && row.generation == basis.binding.generation
        && basis.binding.sandbox == basis.key.sandbox
        && row.epoch == basis.epoch
        && row.current_vm.is_none()
        && row.net_slot.is_none()
        && row.desired == Authority::Closed
        && row.effective == Authority::Closed
}

fn released_operation_ledger_ok(
    operation: crate::Operation,
    ledger: &crate::OperationLedgerRecord,
    basis: ReleasedExecution,
) -> bool {
    operation.id == basis.key.operation
        && operation.kind == OperationKind::Kill
        && operation.epoch == basis.epoch
        && ledger.operation == operation
        && ledger.sandbox == basis.key.sandbox
        && ledger.input
            == (OperationInput::Kill {
                generation: basis.binding.generation,
            })
}

fn released_operation_plan_ok(
    plan: &crate::OperationPlan,
    max_host_slots: u64,
    basis: ReleasedExecution,
) -> bool {
    let header_ok = plan.key == basis.key
        && plan.epoch == basis.epoch
        && plan.sealed
        && plan.generation == basis.binding.generation
        && plan.capture.is_none()
        && plan.vm.is_none()
        && plan.slot.is_none()
        && plan.restore_from.is_none()
        && plan.target_snapshot.is_none();
    header_ok
        && basis.release_input_sequence != 0
        && basis.position.0 < max_host_slots
        && expected_previous_valid(basis.expected_previous, basis.binding.vm)
        && plan.stop_vms.contains(&basis.binding.vm)
        && plan.close_slots.contains(&basis.binding.network)
}

fn current_operation_valid(world: &World, basis: ReleasedExecution) -> bool {
    let Some(row) = world.sandbox_record(basis.key.sandbox) else {
        return false;
    };
    let Some(operation) = row.current_operation else {
        return false;
    };
    let Some(ledger) = world.operation_record(basis.key) else {
        return false;
    };
    let Some(plan) = world.operation_plan(basis.key) else {
        return false;
    };
    let Some(state) = world.maintenance_state() else {
        return false;
    };
    released_operation_row_ok(row, operation, ledger, basis)
        && released_operation_ledger_ok(operation, ledger, basis)
        && released_operation_plan_ok(plan, state.max_host_slots, basis)
}

fn released_vm_ok(world: &World, row: &crate::SandboxRecord, basis: ReleasedExecution) -> bool {
    let Some(vm) = world.vm_record(basis.binding.vm) else {
        return false;
    };
    vm.owner == row.owner
        && vm.sandbox == basis.key.sandbox
        && vm.generation == row.generation
        && vm.status == VmStatus::Reclaimed
}

fn released_slot_ok(world: &World, row: &crate::SandboxRecord, basis: ReleasedExecution) -> bool {
    let Some(slot) = world.slot_record(basis.binding.network) else {
        return false;
    };
    slot.owner == row.owner
        && slot.sandbox == basis.key.sandbox
        && slot.generation == row.generation
        && slot.vm == basis.binding.vm
        && slot.reclaimed
        && !slot.active
}

fn released_resources_valid(world: &World, basis: ReleasedExecution) -> bool {
    let Some(row) = world.sandbox_record(basis.key.sandbox) else {
        return false;
    };
    let Some(plan) = world.operation_plan(basis.key) else {
        return false;
    };
    let Some(source) = row.durable_snapshot else {
        return false;
    };
    if !released_vm_ok(world, row, basis)
        || !released_slot_ok(world, row, basis)
        || super::unload_history::completed_pause_epoch(world, basis.binding, basis.epoch, source)
            .is_none()
    {
        return false;
    }
    let resources = world.resource_index(basis.key.sandbox);
    if plan.stop_vms != resources.vms
        || plan.close_slots != resources.slots
        || !all_vms_reclaimed(world, &resources.vms)
        || !all_slots_reclaimed_inactive(world, &resources.slots)
        || !crate::publication::indexed_stops_succeeded(world, basis.key.sandbox)
    {
        return false;
    }
    true
}

fn all_vms_reclaimed(world: &World, vms: &[VmId]) -> bool {
    let mut index = 0;
    while index < vms.len() {
        let Some(vm) = world.vm_record(vms[index]) else {
            return false;
        };
        if vm.status != VmStatus::Reclaimed {
            return false;
        }
        index += 1;
    }
    true
}

fn all_slots_reclaimed_inactive(world: &World, slots: &[crate::NetSlotId]) -> bool {
    let mut index = 0;
    while index < slots.len() {
        let Some(slot) = world.slot_record(slots[index]) else {
            return false;
        };
        if !slot.reclaimed || slot.active {
            return false;
        }
        index += 1;
    }
    true
}

fn effect_closed_for_basis(world: &World, basis: ReleasedExecution, id: &EffectId) -> bool {
    if id.command().sandbox() != basis.key.sandbox {
        return true;
    }
    let Some(logical) = world.logical_effect(&id.logical) else {
        return false;
    };
    if id.attempt > logical.current_attempt {
        return false;
    }
    if id.attempt < logical.current_attempt {
        return matches!(
            world.effect_status(id),
            Some(EffectStatus::Acknowledged(crate::EffectOutcome::Failed(failure)))
                if failure.retryable()
        );
    }
    if *id.command() == basis.command() {
        logical.origin == EffectOrigin::Operation(basis.key)
            && matches!(
                world.effect_status(id),
                Some(
                    EffectStatus::Committed
                        | EffectStatus::Dispatched
                        | EffectStatus::OutcomeUnknown
                )
            )
            && (logical.result.is_none()
                || logical.result == Some(LogicalEffectResult::ReleasedExecution(basis)))
    } else {
        let obsolete_committed = world.effect_status(id) == Some(EffectStatus::Committed)
            && crate::capture::continuation::capture_dispatch_permanently_revoked(world, id)
            && logical.result.is_none();
        let closed_ordinary = !matches!(
            world.effect_status(id),
            None | Some(
                EffectStatus::Committed | EffectStatus::Dispatched | EffectStatus::OutcomeUnknown
            )
        ) && logical.result.is_some();
        obsolete_committed || closed_ordinary
    }
}

fn remaining_effects_closed(world: &World, basis: ReleasedExecution) -> bool {
    // Only this exact metadata-only terminal fence may be unresolved. No
    // physical action from an older or newer execution is discharged here.
    let effects = world.effect_ids();
    let mut index = 0;
    while index < effects.len() {
        if !effect_closed_for_basis(world, basis, &effects[index]) {
            return false;
        }
        index += 1;
    }
    true
}

#[must_use]
pub fn discharged(world: &World, id: &EffectId) -> bool {
    let Some(logical) = world.logical_effect(&id.logical) else {
        return false;
    };
    let Some(LogicalEffectResult::ReleasedExecution(basis)) = logical.result else {
        return false;
    };
    logical.current_attempt == id.attempt
        && *id.command() == basis.command()
        && valid_basis(world, basis)
}

#[must_use]
pub fn terminal_closed(world: &World, sandbox: SandboxId) -> bool {
    let Some(row) = world.sandbox_record(sandbox) else {
        return false;
    };
    let logical = LogicalEffectId {
        command: Command::InstallFence {
            sandbox,
            epoch: row.epoch,
            terminal: true,
        },
    };
    let Some(effect) = world.logical_effect(&logical) else {
        return false;
    };
    discharged(
        world,
        &EffectId {
            logical,
            attempt: effect.current_attempt,
        },
    )
}

pub(super) fn close(world: &World, basis: ReleasedExecution) -> Result<World, MaintenanceReject> {
    if !world.controller_up {
        return Err(MaintenanceReject::ControllerDown);
    }
    if !valid_basis(world, basis) {
        return Err(MaintenanceReject::ResourcesNotReclaimed);
    }
    let logical_id = LogicalEffectId {
        command: basis.command(),
    };
    let mut logical = world
        .logical_effect(&logical_id)
        .ok_or(MaintenanceReject::ResourceMismatch)?;
    if logical.result == Some(LogicalEffectResult::ReleasedExecution(basis)) {
        return Ok(world.clone());
    }
    if world
        .sandbox_record(basis.key.sandbox)
        .is_none_or(|r| r.phase != Phase::Revoking)
    {
        return Err(MaintenanceReject::ResourceMismatch);
    }
    logical.result = Some(LogicalEffectResult::ReleasedExecution(basis));
    let mut next = world.clone();
    next.logical_effects.put(logical_id, logical);
    Ok(next)
}
