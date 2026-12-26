//! Exact identity-bound recovery; uncertain effects are not redispatched.
use super::super::fault::{FaultContext, FaultKind, FaultRecord, FaultStage};
use super::super::{HostSlots, LaunchConfiguration, WorkRecovery};
use super::{
    ApplicationError, BTreeSet, Clock, ControllerApplication, ControllerHost, ControllerJournal,
    DataLease, Inner, JournalError, NeverCrash, RecoveryReport, WorkAction, WorkReceipt,
    WorkerTransportError, core, data_credentials, finish_accepted_kill,
    finish_admitted_create_timed, map_admission, map_journal, map_journal_at, same_secret, token,
};

use crate::workflow::finish_compensating_create_bound;

fn remember(first: &mut Option<FaultRecord>, fault: FaultRecord) {
    first.get_or_insert(fault);
    fault.emit();
}

fn remember_journal(
    first: &mut Option<FaultRecord>,
    stage: FaultStage,
    error: &JournalError,
    context: FaultContext,
) {
    remember(first, FaultRecord::journal(stage, error, context));
}

fn remember_host(
    first: &mut Option<FaultRecord>,
    stage: FaultStage,
    kind: FaultKind,
    context: FaultContext,
) {
    remember(first, FaultRecord::host(stage, kind, context));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReclaimTargetKind {
    OpenFence,
    PrepareVm,
    Ipv4Network,
    Activation,
    TerminalFence,
    StopVm,
    AbortPrepare,
    CleanupVm,
    Unchecked,
}

/// Classify which exact current-incarnation journal predicate validates a reclaim action.
pub(crate) fn classify_reclaim_target(command: &core::Command) -> ReclaimTargetKind {
    match command {
        core::Command::InstallFence {
            terminal: false, ..
        } => ReclaimTargetKind::OpenFence,
        core::Command::PrepareVm { .. } => ReclaimTargetKind::PrepareVm,
        core::Command::ConfigureNetwork {
            policy: core::NetworkPolicy::Ipv4 { .. },
            ..
        } => ReclaimTargetKind::Ipv4Network,
        core::Command::ActivateVm { .. } => ReclaimTargetKind::Activation,
        core::Command::InstallFence { terminal: true, .. } => ReclaimTargetKind::TerminalFence,
        core::Command::StopVm { .. } => ReclaimTargetKind::StopVm,
        core::Command::AbortPrepare { .. } => ReclaimTargetKind::AbortPrepare,
        core::Command::CleanupVm { .. } => ReclaimTargetKind::CleanupVm,
        _ => ReclaimTargetKind::Unchecked,
    }
}

/// Pure reclaim-target binding gate for `matches_current_reclaim`:
/// forbids startup `PrepareVm`/`ActivateVm` reclaim once the sandbox is terminally
/// `Revoking`, requires the corresponding exact journal binding check for every
/// reclaimable command kind, and permits `Unchecked` commands otherwise.
pub(crate) fn matches_reclaim_target(
    command: &core::Command,
    journal_matches: Option<bool>,
    terminal_revoking: bool,
) -> bool {
    let kind = classify_reclaim_target(command);
    if terminal_revoking
        && matches!(
            kind,
            ReclaimTargetKind::PrepareVm | ReclaimTargetKind::Activation
        )
    {
        return false;
    }
    match kind {
        ReclaimTargetKind::Unchecked => true,
        _ => matches!(journal_matches, Some(true)),
    }
}

pub(super) fn query_reclaim_journal_binding(
    journal: &ControllerJournal,
    world: &core::World,
    action: &WorkAction<core::EffectId>,
) -> Result<Option<bool>, ApplicationError> {
    match classify_reclaim_target(action.command.command()) {
        ReclaimTargetKind::OpenFence => Some(journal.matches_current_open_fence(world, action)),
        ReclaimTargetKind::PrepareVm => Some(journal.matches_current_prepare(world, action)),
        ReclaimTargetKind::Ipv4Network => Some(journal.matches_current_network(world, action)),
        ReclaimTargetKind::Activation => Some(journal.matches_current_activation(world, action)),
        ReclaimTargetKind::TerminalFence => {
            Some(journal.matches_current_terminal_fence(world, action))
        }
        ReclaimTargetKind::StopVm => Some(journal.matches_current_stop(world, action)),
        ReclaimTargetKind::AbortPrepare => {
            Some(journal.matches_current_abort_prepare(world, action))
        }
        ReclaimTargetKind::CleanupVm => Some(journal.matches_current_cleanup(world, action)),
        ReclaimTargetKind::Unchecked => None,
    }
    .transpose()
    .map_err(|error| map_journal_at(error, FaultStage::Reclaim, FaultContext::action(action)))
}

#[allow(clippy::too_many_lines)]
fn reclaim_uncertain_actions<H: ControllerHost>(
    journal: &mut ControllerJournal,
    host: &H,
    blocked: &mut BTreeSet<core::SandboxId>,
    selected: Option<core::SandboxId>,
    first_fault: &mut Option<FaultRecord>,
) -> Result<usize, ApplicationError> {
    let mut recovered = 0;
    // This is a compensating observation, never a replay of PrepareVm. Every
    // uncertain action is routed once through the unified crash-dispatch table.
    for action in journal.uncertain_actions().map_err(map_journal)? {
        let sandbox = action.command.command().sandbox();
        if blocked.contains(&sandbox) || selected.is_some_and(|id| id != sandbox) {
            continue;
        }
        let world = journal.world().map_err(map_journal)?;
        let unlaunched_abort_permit =
            if matches!(action.command.command(), core::Command::AbortPrepare { .. }) {
                journal
                    .unlaunched_abort_permit(&action)
                    .map_err(map_journal)?
            } else {
                None
            };
        let observed = if let Some(permit) = &unlaunched_abort_permit {
            host.observe_unlaunched_abort(&action, permit)
        } else {
            observe_recovery_action(host, &world, blocked, selected, &action)
        };
        let Some(resolution) = super::crash_dispatch::resolve_crash_dispatch(
            journal,
            &world,
            &action,
            observed.is_some(),
            unlaunched_abort_permit,
        )?
        else {
            remember(
                first_fault,
                FaultRecord::host(
                    FaultStage::Reclaim,
                    FaultKind::BindingMismatch,
                    FaultContext::action(&action),
                ),
            );
            blocked.insert(sandbox);
            continue;
        };
        let result = match resolution.route {
            super::crash_dispatch::CrashDispatchRoute::ObserveOnly => {
                if let Some(receipt) = observed {
                    match journal.reconcile_observed(&action, &receipt) {
                        Ok(accepted) => recovered += usize::from(accepted),
                        Err(error) if error.is_local_recovery_failure() => {
                            remember_journal(
                                first_fault,
                                FaultStage::RecoverReceipt,
                                &error,
                                FaultContext::action(&action),
                            );
                            blocked.insert(sandbox);
                        }
                        Err(error) => return Err(map_journal(error)),
                    }
                    continue;
                }
                if matches!(action.command.command(), core::Command::AbortPrepare { .. })
                    && resolution.unlaunched_abort_permit.is_some()
                {
                    Err(ApplicationError::OutcomeUnknown)
                } else {
                    Ok(())
                }
            }
            super::crash_dispatch::CrashDispatchRoute::SafeResumeAction => {
                match action.command.command() {
                    core::Command::InstallFence {
                        terminal: false, ..
                    } => host.reclaim_incomplete_open_fence(&action),
                    core::Command::ActivateVm { .. } => {
                        if resolution.journal_binding_matched {
                            host.reclaim_incomplete_activation(&action)
                        } else {
                            // Continuation/restore activation executes outside the journal
                            // mutex via execution::reconcile_current_actions.
                            Ok(())
                        }
                    }
                    core::Command::StopVm { .. }
                    | core::Command::CleanupVm { .. }
                    | core::Command::CleanupSlot { .. } => {
                        // Post-commit unload actions execute outside the journal mutex
                        // via execution::reconcile_current_actions.
                        Ok(())
                    }
                    _ => Ok(()),
                }
            }
            super::crash_dispatch::CrashDispatchRoute::SafeCompensateFailLive => {
                match action.command.command() {
                    core::Command::PrepareVm { .. } => host.reclaim_incomplete_prepare(&action),
                    core::Command::ConfigureNetwork {
                        policy: core::NetworkPolicy::Ipv4 { .. },
                        ..
                    } => host.reclaim_incomplete_network(&action),
                    _ => Ok(()),
                }
            }
            super::crash_dispatch::CrashDispatchRoute::SafeAbortTerminal => {
                match action.command.command() {
                    core::Command::InstallFence { terminal: true, .. } => {
                        host.reclaim_incomplete_terminal_fence(&action)
                    }
                    core::Command::StopVm { .. } => host.reclaim_incomplete_stop(&action),
                    core::Command::AbortPrepare { .. } => {
                        host.reclaim_incomplete_abort_prepare(&action)
                    }
                    core::Command::CleanupVm { .. } => host.reclaim_incomplete_cleanup(&action),
                    core::Command::CleanupSlot { .. } => host
                        .execute(&action)
                        .map(|_| ())
                        .map_err(|_| ApplicationError::Busy),
                    _ => Ok(()),
                }
            }
            super::crash_dispatch::CrashDispatchRoute::RejectInvalid => {
                remember(
                    first_fault,
                    FaultRecord::host(
                        FaultStage::Reclaim,
                        FaultKind::BindingMismatch,
                        FaultContext::action(&action),
                    ),
                );
                blocked.insert(sandbox);
                continue;
            }
        };
        if let Err(error) = result {
            remember(
                first_fault,
                FaultRecord::application(
                    FaultStage::Reclaim,
                    &error,
                    FaultContext::action(&action),
                ),
            );
            // Keep the original claim unknown; no later action for this
            // sandbox can run during this pass.
            blocked.insert(sandbox);
        }
    }
    Ok(recovered)
}

/// Pure recovery-need classifier for `effect_needs_recovery`:
/// discharged and settled (`Acknowledged`, `RetiredBy*`) effects never require recovery;
/// `Dispatched`, `OutcomeUnknown`, and `None` always require recovery; `Committed`
/// requires recovery unless `committed_dispatch_active` is explicitly `Some(false)`.
pub(crate) fn needs_effect_recovery(
    discharged: bool,
    status: Option<core::EffectStatus>,
    committed_dispatch_active: Option<bool>,
) -> bool {
    if discharged {
        return false;
    }
    match status {
        Some(
            core::EffectStatus::Acknowledged(_)
            | core::EffectStatus::RetiredByStop(_)
            | core::EffectStatus::RetiredByCaptureEnd(_)
            | core::EffectStatus::RetiredByCaptureDrain(_),
        ) => false,
        Some(core::EffectStatus::Committed) => !matches!(committed_dispatch_active, Some(false)),
        Some(core::EffectStatus::Dispatched | core::EffectStatus::OutcomeUnknown) | None => true,
    }
}

fn effect_needs_recovery(world: &core::World, effect: &core::EffectId) -> bool {
    let discharged = core::maintenance::released_execution::discharged(world, effect);
    let status = world.effect_status(effect);
    let committed_dispatch_active = if !discharged && status == Some(core::EffectStatus::Committed)
    {
        // A terminal intent forbids the original startup dispatch. This
        // action was never claimed, so it owns no unknown physical work.
        // Already Dispatched/OutcomeUnknown actions still block below.
        let active = !core::effect::startup_dispatch_revoked(world, effect.command()) && {
            // Failed creates can retain unclaimed startup actions. Use the
            // dispatcher's core preview to distinguish obsolete work; never
            // suppress a dispatched action whose physical result is unknown.
            let input = core::ControllerInput::Effect(core::EffectInput::Dispatch(effect.clone()));
            core::handle_controller(world, input).map_or(true, |dispatched| {
                core::handle_controller(
                    &dispatched.next,
                    core::ControllerInput::Worker(effect.clone()),
                )
                .is_ok()
            })
        };
        Some(active)
    } else {
        None
    };
    needs_effect_recovery(discharged, status, committed_dispatch_active)
}

pub(super) fn reclaimed_sandboxes(world: &core::World) -> BTreeSet<core::SandboxId> {
    let mut reclaimed = world
        .sandbox_records()
        .iter()
        .filter_map(|(sandbox, record)| {
            if record.phase != core::Phase::Destroyed
                || !record.current_operation.is_some_and(|operation| {
                    matches!(
                        (operation.kind, operation.status),
                        (core::OperationKind::Kill, core::OperationStatus::Succeeded)
                            | (
                                core::OperationKind::Create,
                                core::OperationStatus::Failed(_)
                            )
                    )
                })
            {
                return None;
            }
            let resources = world.resource_index(*sandbox);
            // Destroyed alone is insufficient: physical cleanup follows its
            // publication. Keep incomplete VM/slot cleanup in the recovery path.
            (resources.snapshots.is_empty()
                && resources.vms.iter().all(|vm| {
                    world
                        .vm_record(*vm)
                        .is_some_and(|record| record.status == core::VmStatus::Reclaimed)
                })
                && resources.slots.iter().all(|slot| {
                    world
                        .slot_record(*slot)
                        .is_some_and(|record| record.reclaimed)
                }))
            .then_some(*sandbox)
        })
        .collect::<BTreeSet<_>>();
    for effect in world.effect_ids() {
        let sandbox = effect.command().sandbox();
        if reclaimed.contains(&sandbox) && effect_needs_recovery(world, effect) {
            reclaimed.remove(&sandbox);
        }
    }
    reclaimed
}

fn observe_recovery_action<H: WorkRecovery>(
    host: &H,
    world: &core::World,
    blocked: &BTreeSet<core::SandboxId>,
    selected: Option<core::SandboxId>,
    action: &WorkAction<core::EffectId>,
) -> Option<WorkReceipt<H::Evidence>> {
    let sandbox = action.command.command().sandbox();
    if blocked.contains(&sandbox) || selected.is_some_and(|id| id != sandbox) {
        return None;
    }
    let record = world.sandbox_record(sandbox)?;
    if matches!(action.command.command(), core::Command::ActivateVm { .. }) && record.terminal {
        // Terminal cleanup needs host stop evidence, never another guest RPC.
        return None;
    }
    let receipt = host.observe(action)?;
    super::crash_dispatch::filter_observed_receipt(
        action.command.command(),
        receipt,
        record.phase,
        record.terminal,
    )
}

fn blocked_launch_configs<H: LaunchConfiguration>(
    journal: &mut ControllerJournal,
    host: &H,
    initial: &core::World,
    selected: Option<core::SandboxId>,
    prior_blocked: &BTreeSet<core::SandboxId>,
    first_fault: &mut Option<FaultRecord>,
) -> Result<BTreeSet<core::SandboxId>, ApplicationError> {
    let mut blocked = BTreeSet::new();
    for (sandbox, record) in initial.sandbox_records() {
        if prior_blocked.contains(sandbox)
            || selected.is_some_and(|id| id != *sandbox)
            || record.phase != core::Phase::Starting
            || !matches!(record.current_operation, Some(operation)
                if operation.kind == core::OperationKind::Create)
        {
            continue;
        }
        let operation = record.current_operation.ok_or(ApplicationError::Busy)?;
        let context = FaultContext {
            generation: Some(record.generation),
            ..FaultContext::instance(*sandbox, Some(operation.id))
        };
        let key = core::OperationKey {
            sandbox: *sandbox,
            operation: operation.id,
        };
        initial.operation_plan(key).ok_or(ApplicationError::Busy)?;
        let options = journal.create_options(*sandbox).map_err(map_admission)?;
        let registered = match journal.data_credential(*sandbox) {
            Ok(value) => value,
            Err(error @ JournalError::CredentialIndexPoisoned) => {
                remember_journal(first_fault, FaultStage::ReadCredential, &error, context);
                blocked.insert(*sandbox);
                continue;
            }
            Err(error) => return Err(map_journal(error)),
        };
        let unclaimed = initial.effect_ids().iter().all(|effect| {
            initial
                .logical_effect(&effect.logical)
                .is_none_or(|logical| logical.origin != core::EffectOrigin::Operation(key))
                || matches!(
                    initial.effect_status(effect),
                    Some(core::EffectStatus::Committed)
                )
        });
        if registered.is_none() && !unclaimed {
            remember_host(
                first_fault,
                FaultStage::ReadCredential,
                FaultKind::CredentialUnavailable,
                context,
            );
            // The sole launch path commits the index before its first claim.
            // A missing index after dispatch cannot be an unfinished register.
            blocked.insert(*sandbox);
            continue;
        }
        let launch_target = journal.lifecycle_launch_target(key).map_err(map_journal)?;
        if !ensure_launch_config(
            host,
            (*sandbox, record.generation),
            (&options, &launch_target),
            registered.is_some(),
            unclaimed,
            context,
            first_fault,
        )? {
            blocked.insert(*sandbox);
            continue;
        }
        let credential = host
            .token_for(*sandbox, record.generation)
            .and_then(|value| data_credentials::digest(&value));
        let digest = match credential {
            Ok(value) => value,
            Err(error) => {
                remember(
                    first_fault,
                    FaultRecord::application(FaultStage::ReadCredential, &error, context),
                );
                blocked.insert(*sandbox);
                continue;
            }
        };
        if let Some((original_generation, original_digest)) = registered {
            if original_generation != record.generation || !same_secret(&original_digest, &digest) {
                remember_host(
                    first_fault,
                    FaultStage::CheckCredential,
                    FaultKind::CredentialMismatch,
                    context,
                );
                // A bad target descriptor is local. Do not turn a file read
                // into a request to replace the shared, immutable identity.
                blocked.insert(*sandbox);
            }
            continue;
        }
        if !register_recovered_credential(
            journal,
            *sandbox,
            record.generation,
            digest,
            context,
            first_fault,
        )? {
            blocked.insert(*sandbox);
        }
    }
    Ok(blocked)
}

fn register_recovered_credential(
    journal: &mut ControllerJournal,
    sandbox: core::SandboxId,
    generation: core::Generation,
    digest: [u8; 32],
    context: FaultContext,
    first_fault: &mut Option<FaultRecord>,
) -> Result<bool, ApplicationError> {
    match journal.register_data_credential(sandbox, generation, digest, &mut NeverCrash) {
        Ok(()) => Ok(true),
        Err(error @ JournalError::CredentialIndexPoisoned) => {
            // Management and exact cleanup stay available, but this shared
            // index can never authorize a new data route while poisoned.
            remember_journal(
                first_fault,
                FaultStage::CredentialRegistration,
                &error,
                context,
            );
            Ok(false)
        }
        Err(error) => Err(map_journal(error)),
    }
}

fn ensure_launch_config<H: LaunchConfiguration>(
    host: &H,
    execution: (core::SandboxId, core::Generation),
    configuration: (
        &crate::CreateOptions,
        &crate::application::LifecycleLaunchTarget,
    ),
    registered: bool,
    unclaimed: bool,
    context: FaultContext,
    first_fault: &mut Option<FaultRecord>,
) -> Result<bool, ApplicationError> {
    let (sandbox, generation) = execution;
    let (options, launch_target) = configuration;
    let fault = match host.has_lifecycle_launch_config(sandbox, generation, options, launch_target)
    {
        Ok(true) => return Ok(true),
        // A registered credential or a claimed action forbids token rotation,
        // even if the original descriptor is no longer readable.
        Ok(false) if registered || !unclaimed => FaultRecord::host(
            FaultStage::CheckCredential,
            FaultKind::CredentialUnavailable,
            context,
        ),
        Ok(false) => match host.put_lifecycle_launch_config(
            sandbox,
            generation,
            &token()?,
            options,
            launch_target,
        ) {
            Ok(()) => return Ok(true),
            Err(error) => FaultRecord::application(FaultStage::PutCredential, &error, context),
        },
        Err(error) => FaultRecord::application(FaultStage::CheckCredential, &error, context),
    };
    remember(first_fault, fault);
    Ok(false)
}

pub(super) fn host_routes_drained<H: ControllerHost>(
    host: &H,
    context: &crate::HostSlotContext,
) -> bool {
    host.data_gate_drained(context).unwrap_or_else(|error| {
        FaultRecord::application(FaultStage::DataGate, &error, FaultContext::slot(context)).emit();
        false
    })
}

/// Pure per-effect host-slot binding eligibility guard for `can_install_host_slot_binding`:
/// permits binding unless an effect of the current incarnation is already claimed/active
/// (other than a terminal fence for an unlaunched `Revoking` instance).
#[must_use]
pub(crate) fn permits_host_slot_binding(
    record: &core::SandboxRecord,
    effect_status: Option<core::EffectStatus>,
    settled_prior: bool,
    command: &core::Command,
) -> bool {
    if matches!(effect_status, Some(core::EffectStatus::Committed)) || settled_prior {
        return true;
    }
    if !record.terminal || !matches!(record.phase, core::Phase::Revoking) {
        return false;
    }
    if record.current_vm.is_some() {
        return false;
    }
    matches!(command, core::Command::InstallFence { terminal: true, .. })
}

/// Pure startup host-inventory decision guard: decides whether a durable
/// host-slot entry requires supplying its original controller launch options
/// to `LinuxWorker::inventory_with_launch_options`.
///
/// Returns `true` iff `durable_phase` is `Occupied | Releasing` and the
/// physical host slot is still `Some(HostSlotPhase::Occupied)`, covering the
/// crash window between durable `BeginRelease` (`Releasing`) and physical
/// host-slot release while excluding `Free` or already-retiring physical slots.
#[must_use]
pub fn host_slot_requires_launch_options(
    durable_phase: core::maintenance::slots::HostSlotPhase,
    observed_phase: Option<core::maintenance::slots::HostSlotPhase>,
) -> bool {
    matches!(
        durable_phase,
        core::maintenance::slots::HostSlotPhase::Occupied
            | core::maintenance::slots::HostSlotPhase::Releasing
    ) && matches!(
        observed_phase,
        Some(core::maintenance::slots::HostSlotPhase::Occupied)
    )
}

/// Whether a committed physical position may acquire its missing host binding.
///
/// Startup inventory and managed recovery must use the same rule: no host work
/// of this incarnation was claimed, except terminal fences for an already
/// cancelled, unlaunched instance. Settled older-incarnation work is historical.
/// The caller still validates the original position and predecessor;
/// this predicate never authorizes creating a new sandbox or credential.
#[must_use]
pub fn can_install_host_slot_binding(world: &core::World, sandbox: core::SandboxId) -> bool {
    let Some(record) = world.sandbox_record(sandbox) else {
        return false;
    };
    world.effect_ids().iter().all(|effect| {
        effect.command().sandbox() != sandbox
            || permits_host_slot_binding(
                record,
                world.effect_status(effect),
                settled_prior_incarnation(world, effect, record.generation),
                effect.command(),
            )
    })
}

// Derive historical work's incarnation from its original plan, including fence
// commands. Missing provenance and unresolved old work remain vetoes.
fn settled_prior_incarnation(
    world: &core::World,
    effect: &core::EffectId,
    current_generation: core::Generation,
) -> bool {
    if !matches!(
        world.effect_status(effect),
        Some(
            core::EffectStatus::Acknowledged(_)
                | core::EffectStatus::RetiredByStop(_)
                | core::EffectStatus::RetiredByCaptureEnd(_)
                | core::EffectStatus::RetiredByCaptureDrain(_)
        )
    ) {
        return false;
    }
    let Some(logical) = world.logical_effect(&effect.logical) else {
        return false;
    };
    let generation = match logical.origin {
        core::EffectOrigin::Operation(key) => world
            .operation_plan(key)
            .filter(|plan| plan.key.sandbox == effect.command().sandbox())
            .map(|plan| plan.generation),
        core::EffectOrigin::Maintenance(sandbox) if sandbox == effect.command().sandbox() => {
            match effect.command() {
                core::Command::CleanupVm { generation, .. }
                | core::Command::CleanupSlot { generation, .. } => Some(*generation),
                _ => None,
            }
        }
        core::EffectOrigin::Maintenance(_) => None,
    };
    generation.is_some_and(|generation| generation > 0 && generation < current_generation)
}

pub(super) fn bind_recovery_slots<H: HostSlots>(
    journal: &ControllerJournal,
    host: &H,
    world: &core::World,
    selected: Option<core::SandboxId>,
    prior_blocked: &BTreeSet<core::SandboxId>,
    first_fault: &mut Option<FaultRecord>,
) -> Result<BTreeSet<core::SandboxId>, ApplicationError> {
    let mut blocked = BTreeSet::new();
    for (context, phase) in journal.host_slot_inventory().map_err(map_journal)? {
        if phase != core::maintenance::slots::HostSlotPhase::Occupied
            || selected.is_some_and(|id| id != context.binding.sandbox)
            || prior_blocked.contains(&context.binding.sandbox)
        {
            continue;
        }
        let allow_install = can_install_host_slot_binding(world, context.binding.sandbox);
        if let Err(error) = host.bind_host_slot(&context, allow_install) {
            remember(
                first_fault,
                FaultRecord::application(
                    FaultStage::BindSlot,
                    &error,
                    FaultContext::slot(&context),
                ),
            );
            blocked.insert(context.binding.sandbox);
        }
    }
    Ok(blocked)
}

// ControllerApplication's mutex keeps admission and host effects serialized throughout
// durable release. Route pins drop without taking that mutex; never wait here.
pub(super) fn release_reclaimed_slots<H: ControllerHost>(
    inner: &mut Inner<H>,
) -> Result<usize, ApplicationError> {
    let mut pending = 0;
    let world = inner.journal.world().map_err(map_journal)?;
    let reclaimed = reclaimed_sandboxes(&world);
    for (context, phase) in inner.journal.host_slot_inventory().map_err(map_journal)? {
        let resources_reclaimed = reclaimed.contains(&context.binding.sandbox);
        if phase == core::maintenance::slots::HostSlotPhase::Free || !resources_reclaimed {
            continue;
        }
        if !try_release_reclaimed_slot(inner, context, resources_reclaimed)? {
            pending += 1;
        }
    }
    prune_drained_data_routes(inner);
    Ok(pending)
}

fn try_release_reclaimed_slot<H: ControllerHost>(
    inner: &mut Inner<H>,
    context: crate::HostSlotContext,
    resources_reclaimed: bool,
) -> Result<bool, ApplicationError> {
    let sandbox = context.binding.sandbox;
    inner.revoke_data(sandbox);
    let watches_dropped = super::execution::watches_revoked_and_empty(inner, sandbox);
    let lease_sc = inner
        .data_drains
        .get(&sandbox.0)
        .map(DataLease::strong_count);
    let lease_unk = inner
        .data_drains
        .get(&sandbox.0)
        .is_some_and(DataLease::is_unknown);
    let branch_routes_dropped = inner.branch_data_pins.get(&sandbox.0).is_none_or(|pins| {
        pins.values()
            .all(super::branching::BranchPins::routes_dropped)
    });
    let branch_drained = inner
        .branch_data_pins
        .get(&sandbox.0)
        .is_none_or(|pins| pins.values().all(super::branching::BranchPins::drained));
    let routes_dropped = watches_dropped
        && lease_sc.is_none_or(crate::application::data_drain::lease_routes_dropped)
        && branch_routes_dropped;
    let known_exit = lease_sc
        .is_none_or(|sc| crate::application::data_drain::lease_drained(sc, lease_unk))
        && branch_drained;
    let host_drained =
        !known_exit && routes_dropped && host_routes_drained(inner.host.as_ref(), &context);
    let release_pinned = inner
        .journal
        .host_slot_release_pinned(sandbox)
        .map_err(map_journal)?;
    if !super::execution::permits_slot_release_drain(
        resources_reclaimed,
        watches_dropped,
        lease_sc,
        lease_unk,
        host_drained,
        release_pinned,
    ) || !branch_routes_dropped
        || (!branch_drained && !host_drained)
    {
        return Ok(false);
    }
    let Inner { journal, host, .. } = inner;
    match journal.release_host_slot_with_save_backing(
        context,
        |context| {
            host.release_host_slot_with_save_backing(context)
                .map_err(|error| {
                    FaultRecord::application(
                        FaultStage::ReleaseSlot,
                        &error,
                        FaultContext::slot(context),
                    )
                    .emit();
                    WorkerTransportError::ReplyLost
                })
        },
        &mut NeverCrash,
    ) {
        Ok(()) => {
            inner.data_revocations.remove(&sandbox.0);
            inner.restored_data_revocations.remove(&sandbox.0);
            inner.data_drains.remove(&sandbox.0);
            inner.original_data_drains.remove(&sandbox.0);
            inner.branch_data_pins.remove(&sandbox.0);
            Ok(true)
        }
        Err(error) if error.is_local_recovery_failure() => {
            FaultRecord::journal(
                FaultStage::ReleaseSlot,
                &error,
                FaultContext::slot(&context),
            )
            .emit();
            Ok(false)
        }
        Err(error) => Err(map_journal(error)),
    }
}

fn prune_drained_data_routes<H: ControllerHost>(inner: &mut Inner<H>) {
    let drained: Vec<_> = inner
        .data_revocations
        .iter()
        .filter_map(|(sandbox, signals)| {
            (signals
                .iter()
                .all(|sender| *sender.borrow() && sender.receiver_count() == 0)
                && inner
                    .data_drains
                    .get(sandbox)
                    .is_none_or(DataLease::drained)
                && inner
                    .restored_data_revocations
                    .get(sandbox)
                    .is_none_or(|routes| {
                        routes
                            .values()
                            .all(super::checkpoint_sdk_data::RestoredDataPins::drained)
                    }))
            .then_some(*sandbox)
        })
        .collect();
    for sandbox in drained {
        inner.data_revocations.remove(&sandbox);
        inner.restored_data_revocations.remove(&sandbox);
        inner.data_drains.remove(&sandbox);
        inner.original_data_drains.remove(&sandbox);
    }
}

// Recovery is serialized by ControllerApplication's mutex. The optional sandbox filter
// lets a repeated kill observe and finish its *existing* operation without
// changing unrelated instances. It never accepts a second lifecycle input.
fn epoch_blocked_startups(
    journal: &ControllerJournal,
    world: &core::World,
    selected: Option<core::SandboxId>,
) -> Result<BTreeSet<core::SandboxId>, ApplicationError> {
    if journal.startup_epoch_ready().map_err(map_journal)? {
        return Ok(BTreeSet::new());
    }
    Ok(world
        .sandbox_records()
        .iter()
        .filter_map(|(sandbox, record)| {
            (record.phase == core::Phase::Starting && selected.is_none_or(|id| id == *sandbox))
                .then_some(*sandbox)
        })
        .collect())
}

fn close_released_executions(
    journal: &mut ControllerJournal,
    selected: Option<core::SandboxId>,
) -> Result<(), ApplicationError> {
    let originals = journal.world().map_err(map_journal)?;
    for (sandbox, _) in originals.sandbox_records() {
        if selected.is_none_or(|id| id == *sandbox) {
            journal
                .close_released_lifecycle_execution(*sandbox, &mut NeverCrash)
                .map_err(map_journal)?;
        }
    }
    Ok(())
}

pub(super) fn recover_locked<H: ControllerHost>(
    inner: &mut Inner<H>,
    selected: Option<core::SandboxId>,
    clock: &dyn Clock,
) -> Result<RecoveryReport, ApplicationError> {
    let Inner { journal, host, .. } = inner;
    // Expiry is a durable decision, not dependent on guest availability.
    // Once terminal, never try initialization before performing exact stop.
    if selected.is_none() {
        journal
            .abort_due_startups(clock.now_ms()?, &mut NeverCrash)
            .map_err(map_admission)?;
    }
    close_released_executions(journal, selected)?;
    let initial = journal.world().map_err(map_journal)?;
    // Use the state before reconciliation: work whose last cleanup receipt is
    // recovered in this scan must still finish and be counted once. Already
    // reclaimed history must not repeatedly replay the entire journal through
    // each completed workflow while holding the management/data admission lock.
    let reclaimed = reclaimed_sandboxes(&initial);
    let mut first_fault = None;
    // Missing fresh V3 bootstrap cannot be bypassed by reclaiming an already
    // dispatched activation. Terminal/cleanup responsibility remains eligible.
    let epoch_blocked = epoch_blocked_startups(journal, &initial, selected)?;
    let mut blocked = bind_recovery_slots(
        journal,
        host.as_ref(),
        &initial,
        selected,
        &epoch_blocked,
        &mut first_fault,
    )?;
    blocked.extend(epoch_blocked.iter().copied());
    let launch_blocked = blocked_launch_configs(
        journal,
        host.as_ref(),
        &initial,
        selected,
        &blocked,
        &mut first_fault,
    )?;
    blocked.extend(launch_blocked);
    let unlaunched_recovered = reclaim_uncertain_actions(
        journal,
        host.as_ref(),
        &mut blocked,
        selected,
        &mut first_fault,
    )?;
    let recovery_world = journal.world().map_err(map_journal)?;
    let receipts_recovered = recover_receipts(
        journal,
        host.as_ref(),
        &recovery_world,
        &mut blocked,
        selected,
        &mut first_fault,
    )?;
    // Host I/O can cross the deadline. Recheck before any Running publication.
    if selected.is_none() {
        journal
            .abort_due_startups(clock.now_ms()?, &mut NeverCrash)
            .map_err(map_admission)?;
    }
    let pending = journal.world().map_err(map_journal)?;
    let mut report = RecoveryReport {
        receipts_recovered: receipts_recovered + unlaunched_recovered,
        first_fault,
        ..RecoveryReport::default()
    };
    let mut unresolved = blocked.clone();
    for (sandbox, record) in pending.sandbox_records() {
        if blocked.contains(sandbox)
            || reclaimed.contains(sandbox)
            || selected.is_some_and(|id| id != *sandbox)
        {
            continue;
        }
        let Some(operation) = record.current_operation else {
            continue;
        };
        let Some(resume) = resume_workflow(journal, host.as_ref(), clock, *sandbox, record) else {
            continue;
        };
        match resume {
            Ok(()) | Err(JournalError::OperationFailed) => report.workflows_completed += 1,
            Err(error) if error.is_local_recovery_failure() => {
                remember_journal(
                    &mut report.first_fault,
                    FaultStage::RecoverWorkflow,
                    &error,
                    FaultContext::instance(*sandbox, Some(operation.id)),
                );
                // Unresolved is not a newly rejected observation/host error.
                // Preserve the original failed_sandboxes accounting.
                if !matches!(error, JournalError::UnresolvedAction) {
                    blocked.insert(*sandbox);
                }
                unresolved.insert(*sandbox);
            }
            Err(error) => {
                return Err(map_journal_at(
                    error,
                    FaultStage::RecoverWorkflow,
                    FaultContext::instance(*sandbox, Some(operation.id)),
                ));
            }
        }
    }
    for action in journal.uncertain_actions().map_err(map_journal)? {
        unresolved.insert(action.command.command().sandbox());
    }
    report.unresolved_sandboxes = unresolved.len();
    report.failed_sandboxes = blocked.difference(&epoch_blocked).count();
    Ok(report)
}

fn recover_receipts<H: WorkRecovery>(
    journal: &mut ControllerJournal,
    host: &H,
    world: &core::World,
    blocked: &mut BTreeSet<core::SandboxId>,
    selected: Option<core::SandboxId>,
    first_fault: &mut Option<FaultRecord>,
) -> Result<usize, ApplicationError> {
    let mut recovered = 0;
    for action in journal.uncertain_actions().map_err(map_journal)? {
        let Some(receipt) = observe_recovery_action(host, world, blocked, selected, &action) else {
            continue;
        };
        match journal.reconcile_observed(&action, &receipt) {
            Ok(accepted) => recovered += usize::from(accepted),
            Err(error) if error.is_local_recovery_failure() => {
                remember_journal(
                    first_fault,
                    FaultStage::RecoverReceipt,
                    &error,
                    FaultContext::action(&action),
                );
                // Rejected evidence remains uncommitted; no later work for
                // this sandbox may run in the same recovery pass.
                blocked.insert(action.command.command().sandbox());
            }
            Err(error) => {
                return Err(map_journal_at(
                    error,
                    FaultStage::RecoverReceipt,
                    FaultContext::action(&action),
                ));
            }
        }
    }
    Ok(recovered)
}

fn resume_workflow<H: ControllerHost>(
    journal: &mut ControllerJournal,
    host: &H,
    clock: &dyn Clock,
    sandbox: core::SandboxId,
    record: &core::SandboxRecord,
) -> Option<Result<(), JournalError>> {
    let operation = record.current_operation?;
    let result = match (record.phase, operation.kind) {
        (core::Phase::Starting, core::OperationKind::Create) => finish_admitted_create_timed(
            journal,
            sandbox,
            operation.id,
            &mut |action| host.execute(action),
            &mut || clock.publication_ms(),
        )
        .map(|_| ()),
        (core::Phase::Revoking | core::Phase::Destroyed, core::OperationKind::Create)
            if matches!(
                operation.status,
                core::OperationStatus::Compensating(_) | core::OperationStatus::Failed(_)
            ) =>
        {
            finish_compensating_create_bound(
                journal,
                sandbox,
                operation.id,
                &mut |journal, action| {
                    if let Some(permit) = journal.unlaunched_abort_permit(action)? {
                        return host
                            .observe_unlaunched_abort(action, &permit)
                            .ok_or(JournalError::UnresolvedAction);
                    }
                    host.execute(action)
                        .map_err(|_| JournalError::UnresolvedAction)
                },
            )
            .map(|_| ())
        }
        (core::Phase::Revoking | core::Phase::Destroyed, core::OperationKind::Kill) => {
            finish_accepted_kill(journal, sandbox, operation.id, &mut |action| {
                host.execute(action)
            })
            .map(|_| ())
        }
        _ => return None,
    };
    Some(result)
}

impl<H: ControllerHost> ControllerApplication<H> {
    /// Call this after opening the durable journal and periodically while the
    /// service runs. Repeated calls never re-dispatch an uncertain action.
    /// # Errors
    /// Shared storage, replay, and commit failures abort startup recovery.
    pub fn recover_on_startup(&self) -> Result<RecoveryReport, ApplicationError> {
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        let mut report = recover_locked(&mut inner, None, self.clock.as_ref())?;
        inner
            .journal
            .reconcile_template_publications(true)
            .map_err(map_journal)?;
        report.unresolved_sandboxes += release_reclaimed_slots(&mut inner)?;
        Ok(report)
    }
}

#[cfg(test)]
mod tests;
