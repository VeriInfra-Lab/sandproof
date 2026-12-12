//! Unique restore responsibility in the same original source-work row.
//! A recorded activation is irreversible even if its physical result is unknown.
use super::{SourceWorkRecord, codec, required_option};
use crate::{
    ControllerJournal, InternalLocalBinding, JournalError,
    application::branching::BranchResumePermit,
    capture::{
        BranchInstallEvidence, BranchInstallPlan, CommittedCaptureExpectation,
        RestoreActivationPermit, RestoreWorkRequest,
    },
};
use sandbox_controller_core as core;
use sandproof_protocol::{
    WorkAction,
    lifecycle::{AcceptedLifecycleIntent, AuthenticatedCenterContext, LifecycleOperation},
};
use serde::{Deserialize, Serialize};
mod branch_cleanup;
mod continued_exit;
mod exit;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RestoreClaim {
    pub(super) intent: AcceptedLifecycleIntent,
    pub(super) local: InternalLocalBinding,
    pub(super) generation: core::Generation,
    /// Registered before Load; retained through the same VMM's lifetime.
    pub(super) material_use: bool,
    /// Some is the durable `MayHaveExecuted` marker and exact original action.
    #[serde(deserialize_with = "required_option")]
    pub(super) activation: Option<WorkAction<core::EffectId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    branch_install: Option<Box<BranchInstallPlan>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    branch_installed: Option<BranchInstallEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    branch_receipt_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    branch_cleanup: Vec<branch_cleanup::AppendedClose>,
}

/// The material transaction closes the original use before any unlink.
pub(super) fn close_material_use(
    record: &mut SourceWorkRecord,
    world: &core::World,
) -> Result<(), JournalError> {
    super::retirement::validate_material_release(record, world, u64::MAX)?;
    if !super::retirement::has_closed_material_use(record) {
        return Err(JournalError::UnresolvedAction);
    }
    if let Some(claim) = &mut record.restore {
        claim.material_use = false;
    }
    Ok(())
}

fn work(record: &SourceWorkRecord) -> Result<RestoreWorkRequest, JournalError> {
    let claim = record.restore.as_ref().ok_or(JournalError::Conflict)?;
    let capture = record.capture.as_ref().ok_or(JournalError::CorruptStore)?;
    if claim.branch_receipt_at_ms.is_some() && claim.branch_installed.is_none() {
        return Err(JournalError::CorruptStore);
    }
    if !claim.material_use {
        return Err(JournalError::UnresolvedAction);
    }
    let committed = CommittedCaptureExpectation::after_commit(
        capture.full.clone(),
        capture.completed.ok_or(JournalError::CorruptStore)?,
        capture.action.clone().ok_or(JournalError::CorruptStore)?,
        capture.branch_freeze.clone(),
    );
    Ok(RestoreWorkRequest::from_claim(
        claim.intent.clone(),
        record.work.requirement.clone(),
        committed,
        claim.local.operation,
        claim.generation,
        claim.branch_install.clone(),
    )
    .with_branch_revocations(claim.branch_revocations()))
}

/// Read the exact current Resume authority from the enclosing inbox transaction.
pub(in crate::controller::lifecycle_inbox) fn launch_target(
    connection: &rusqlite::Connection,
    world: &core::World,
    intent: &AcceptedLifecycleIntent,
    key: core::OperationKey,
    workspace: sandproof_protocol::checkpoint::host::InitialWorkspaceTarget,
) -> Result<crate::capture::RestoreLaunchTarget, JournalError> {
    let sources = codec::load(connection)?.ok_or(JournalError::UnsupportedStore)?;
    let record = sources
        .records
        .iter()
        .find(|record| {
            record.restore.as_ref().is_some_and(|claim| {
                claim.intent == *intent
                    && claim.local.sandbox == key.sandbox
                    && claim.local.operation == key.operation
            })
        })
        .ok_or(JournalError::UnresolvedAction)?;
    validate_record(record, world)?;
    crate::capture::RestoreLaunchTarget::from_work(workspace, &work(record)?)
        .map_err(|_| JournalError::CorruptStore)
}

pub(super) fn validate_record(
    record: &SourceWorkRecord,
    world: &core::World,
) -> Result<(), JournalError> {
    let Some(claim) = &record.restore else {
        return Ok(());
    };
    if !claim.material_use && !super::retirement::has_closed_material_use(record) {
        return Err(JournalError::CorruptStore);
    }
    let capture = record.capture.as_ref().ok_or(JournalError::CorruptStore)?;
    branch_cleanup::validate(claim)?;
    match (
        &capture.branch_freeze,
        &claim.branch_install,
        &claim.branch_installed,
    ) {
        (None, None, None) => {}
        (Some(freeze), Some(plan), evidence)
            if plan.matches_freeze(record.work.request(), freeze, &claim.intent)?
                && match evidence {
                    Some(evidence) => claim.activation.is_some() && evidence.matches(plan)?,
                    None => true,
                } => {}
        _ => return Err(JournalError::CorruptStore),
    }
    let LifecycleOperation::Resume {
        source_incarnation,
        capture: id,
        target_incarnation,
        manifest_digest,
    } = claim.intent.request.operation
    else {
        return Err(JournalError::CorruptStore);
    };
    let original = record.work.request();
    if !matches!(original.request.operation, LifecycleOperation::Unload { source_incarnation: old, capture: old_id } if old == source_incarnation && old_id == id)
        || capture.completed != Some(manifest_digest)
        || source_incarnation.checked_next().ok() != Some(target_incarnation)
        || claim.intent.request.binding.session != original.request.binding.session
        || claim.intent.request.binding.node != original.request.binding.node
        || claim.intent.request.binding.key.owner != original.request.binding.key.owner
        || claim.intent.center != original.center
        || claim.intent.retention != original.retention
        || claim.local.sandbox != record.work.anchor.local.sandbox
        || claim.local.owner != record.work.anchor.local.owner
        || record.work.anchor.native.generation.checked_add(1) != Some(claim.generation)
    {
        return Err(JournalError::CorruptStore);
    }
    let key = core::OperationKey {
        sandbox: claim.local.sandbox,
        operation: claim.local.operation,
    };
    let plan = world
        .operation_plan(key)
        .ok_or(JournalError::CorruptStore)?;
    let origin = world
        .operation_plan(core::OperationKey {
            sandbox: claim.local.sandbox,
            operation: capture.operation,
        })
        .ok_or(JournalError::CorruptStore)?;
    if plan.generation != claim.generation
        || plan.restore_from != origin.target_snapshot
        || plan.restore_from.is_none()
        || world
            .operation_record(key)
            .is_none_or(|row| row.operation.kind != core::OperationKind::Resume)
    {
        return Err(JournalError::CorruptStore);
    }
    if let Some(action) = &claim.activation
        && (!matches!(action.command.command(), core::Command::ActivateVm { sandbox, generation, vm, .. }
            if *sandbox == key.sandbox && *generation == claim.generation && plan.vm == Some(*vm))
            || world
                .logical_effect(&action.command.logical)
                .is_none_or(|effect| effect.origin != core::EffectOrigin::Operation(key))
            || !(matches!(
                world.effect_status(&action.command),
                Some(
                    core::EffectStatus::Dispatched
                        | core::EffectStatus::OutcomeUnknown
                        | core::EffectStatus::Acknowledged(_)
                )
            ) || core::checkpoint::retired_activation_valid(world, &action.command)))
    {
        return Err(JournalError::CorruptStore);
    }
    Ok(())
}

pub(in crate::controller) fn save_branch_install<E: crate::HostEvidence>(
    tx: &crate::controller::transaction::WorldTransaction<'_>,
    action: &WorkAction<core::EffectId>,
    receipt: &sandproof_protocol::WorkReceipt<E>,
) -> Result<(), JournalError> {
    let sandproof_protocol::WorkOutcome::ObservedSuccess(evidence) = &receipt.outcome else {
        return Ok(());
    };
    let core::Command::ActivateVm {
        sandbox,
        generation,
        vm,
        ..
    } = *action.command.command()
    else {
        return Ok(());
    };
    let observed = evidence.installed_branches(action.command.command());
    let world = tx.world();
    if !world.sandbox_record(sandbox).is_some_and(|row| {
        row.current_operation
            .is_some_and(|op| op.kind == core::OperationKind::Resume)
    }) {
        return if observed.is_none() {
            Ok(())
        } else {
            Err(JournalError::Conflict)
        };
    }
    let Some(mut sources) = codec::load(tx)? else {
        return if observed.is_none() {
            Ok(())
        } else {
            Err(JournalError::Conflict)
        };
    };
    let Some(record) = sources.records.iter_mut().find(|record| {
        record
            .restore
            .as_ref()
            .is_some_and(|claim| claim.activation.as_ref() == Some(action))
    }) else {
        return if observed.is_none() {
            Ok(())
        } else {
            Err(JournalError::Conflict)
        };
    };
    let claim = record.restore.as_mut().ok_or(JournalError::CorruptStore)?;
    match (&claim.branch_install, observed) {
        (None, None) => Ok(()),
        (Some(plan), Some(observed)) if observed.matches(plan)? => {
            crate::controller::branching::install_restored_branches(
                tx,
                plan,
                observed,
                record
                    .work
                    .anchor
                    .native
                    .current_vm
                    .ok_or(JournalError::CorruptStore)?,
                (sandbox, claim.local.owner, generation, vm),
            )?;
            claim.branch_installed = Some(observed.clone());
            branch_cleanup::fence_revocations(tx, claim)?;
            codec::save(tx, &sources, sources.max_sessions)
        }
        _ => Err(JournalError::InvalidHostEvidence),
    }
}

/// Pure write-once `MayHaveExecuted` decision extracted from `claim_activation`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ActivationClaimDecision {
    Reject,
    AllowExisting,
    RecordNew,
}

#[must_use]
pub(super) fn decide_activation_claim(
    claim: &RestoreClaim,
    action: &WorkAction<core::EffectId>,
) -> ActivationClaimDecision {
    if !claim.material_use {
        return ActivationClaimDecision::Reject;
    }
    if !matches!(action.command.command(), core::Command::ActivateVm { .. }) {
        return ActivationClaimDecision::AllowExisting;
    }
    if let Some(original) = &claim.activation {
        return if original == action {
            ActivationClaimDecision::AllowExisting
        } else {
            ActivationClaimDecision::Reject
        };
    }
    ActivationClaimDecision::RecordNew
}

/// Runs inside the original ready-to-dispatched transaction. A commit failure
/// can leave the marker saved; it never clears it or grants a different action.
pub(in crate::controller) fn claim_activation(
    connection: &rusqlite::Connection,
    world: &core::World,
    action: &WorkAction<core::EffectId>,
) -> Result<bool, JournalError> {
    let Some(mut sources) = codec::load(connection)? else {
        return Ok(true);
    };
    let Some(index) = sources.records.iter().position(|record| {
        record.restore.as_ref().is_some_and(|claim| {
            world
                .logical_effect(&action.command.logical)
                .is_some_and(|effect| {
                    effect.origin
                        == core::EffectOrigin::Operation(core::OperationKey {
                            sandbox: claim.local.sandbox,
                            operation: claim.local.operation,
                        })
                })
        })
    }) else {
        return Ok(true);
    };
    let record = &mut sources.records[index];
    let claim = record.restore.as_mut().ok_or(JournalError::CorruptStore)?;
    match decide_activation_claim(claim, action) {
        ActivationClaimDecision::Reject => Ok(false),
        ActivationClaimDecision::AllowExisting => Ok(true),
        ActivationClaimDecision::RecordNew => {
            claim.activation = Some(action.clone());
            codec::save(connection, &sources, sources.max_sessions)?;
            Ok(true)
        }
    }
}

fn admitted_source_generation(
    connection: &rusqlite::Connection,
    namespace: &str,
    world: &core::World,
    source: &SourceWorkRecord,
    local: InternalLocalBinding,
    manifest_digest: sandproof_protocol::lifecycle::ContentDigest,
    now_ms: i64,
) -> Result<core::Generation, JournalError> {
    let capture = source
        .capture
        .as_ref()
        .ok_or(JournalError::UnresolvedAction)?;
    let source_key = core::OperationKey {
        sandbox: local.sandbox,
        operation: capture.operation,
    };
    let source_plan = world
        .operation_plan(source_key)
        .ok_or(JournalError::CorruptStore)?;
    let row = world
        .sandbox_record(local.sandbox)
        .ok_or(JournalError::CorruptStore)?;
    if row.terminal
        || row.phase != core::Phase::Paused
        || row.current_vm.is_some()
        || row.net_slot.is_some()
        || capture.completed != Some(manifest_digest)
        || capture.material_bytes.is_none()
        || row.durable_snapshot != source_plan.target_snapshot
        || source_plan.target_snapshot.is_none()
        || !source_plan
            .capture
            .is_some_and(core::capture::CaptureHandoff::may_stop_original)
    {
        return Err(JournalError::UnresolvedAction);
    }
    let witnesses = crate::controller::checkpoint::release_witnesses(connection, world)?;
    if !witnesses.iter().any(|w| {
        w.context.binding.sandbox == local.sandbox
            && Some(w.context.binding.vm) == source.work.anchor.native.current_vm
            && w.context.binding.owner == local.owner
            && w.context.binding.generation == row.generation
    }) {
        return Err(JournalError::UnresolvedAction);
    }
    let lifetime = crate::controller::admission::read_lifetime(
        connection,
        namespace,
        local.sandbox,
        local.owner,
    )
    .map_err(|_| JournalError::CorruptStore)?
    .ok_or(JournalError::CorruptStore)?;
    if now_ms < 0
        || now_ms >= lifetime.deadline_ms
        || now_ms >= lifetime.max_deadline_ms
        || Some(lifetime) != source.work.anchor.native.lifetime
    {
        return Err(JournalError::Conflict);
    }
    row.generation
        .checked_add(1)
        .ok_or(JournalError::IdentifierExhausted)
}

fn check_runtime_capacity(
    connection: &rusqlite::Transaction<'_>,
    namespace: &str,
    world: &core::World,
    local: InternalLocalBinding,
    limits: crate::AdmissionLimits,
    compute: crate::templates::ComputeLimits,
) -> Result<(), JournalError> {
    if !compute.is_valid() {
        return Err(JournalError::UnsupportedInput);
    }
    let options =
        crate::controller::admission::read_create_options(connection, namespace, local.sandbox)
            .map_err(|_| JournalError::CorruptStore)?;
    let template = options.template.ok_or(JournalError::CorruptStore)?;
    if template.owner.is_some_and(|owner| owner != local.owner.0) {
        return Err(JournalError::CorruptStore);
    }
    let (global, tenant) =
        crate::controller::admission_usage::usage(connection, namespace, world, local.owner, true)
            .map_err(|error| match error {
                crate::AdmissionError::Journal(error) => error,
                _ => JournalError::CorruptStore,
            })?;
    let shape = template.resources;
    if global.instances >= limits.max_active_global
        || tenant.instances >= limits.max_active_per_tenant
        || global
            .cpu
            .checked_add(u64::from(shape.cpu_count))
            .is_none_or(|total| total > compute.max_vcpus_global)
        || tenant
            .cpu
            .checked_add(u64::from(shape.cpu_count))
            .is_none_or(|total| total > compute.max_vcpus_per_tenant)
        || global
            .memory_bytes
            .checked_add(shape.host_memory_bytes)
            .is_none_or(|total| total > compute.max_memory_bytes_global)
        || tenant
            .memory_bytes
            .checked_add(shape.host_memory_bytes)
            .is_none_or(|total| total > compute.max_memory_bytes_per_tenant)
    {
        return Err(JournalError::MaintenanceCapacity);
    }
    Ok(())
}

fn install_original_resume(
    tx: &crate::controller::transaction::WorldTransaction<'_>,
    namespace: &str,
    target: InternalLocalBinding,
    credential: (core::Generation, [u8; 32]),
) -> Result<(), JournalError> {
    crate::controller::data_credentials::withdraw_for_resume(
        tx,
        &tx.world(),
        namespace,
        target.sandbox,
        credential,
    )?;
    crate::controller::storage::apply(
        tx,
        namespace,
        core::ControllerInput::Request(core::Request::Resume(core::ResumeRequest {
            actor: core::Actor::Tenant(target.owner),
            sandbox: target.sandbox,
            operation: target.operation,
        })),
    )?;
    crate::controller::admission::reserve_startup_in_admission(
        tx,
        namespace,
        core::OperationKey {
            sandbox: target.sandbox,
            operation: target.operation,
        },
    )
    .map_err(|error| match error {
        crate::AdmissionError::Journal(error) => error,
        crate::AdmissionError::QuotaExceeded => JournalError::MaintenanceCapacity,
        _ => JournalError::CorruptStore,
    })?;
    Ok(())
}

fn confirmed_branch_install(
    source: &SourceWorkRecord,
    intent: &AcceptedLifecycleIntent,
    permit: Option<&BranchResumePermit>,
) -> Result<Option<Box<BranchInstallPlan>>, JournalError> {
    Ok(match (source.branch_freeze(), permit) {
        (None, None) => None,
        (Some(freeze), Some(permit)) => {
            if permit.selection.retained.len() > freeze.request().members.len()
                || permit.selection.discard.len() > freeze.request().members.len()
            {
                return Err(JournalError::Conflict);
            }
            let tokens = permit
                .selection
                .retained
                .iter()
                .map(|_| crate::controller::branching::mint_token())
                .collect::<Result<Vec<_>, _>>()?;
            let plan = BranchInstallPlan::new(permit.clone(), tokens);
            if !plan.matches_freeze(source.work.request(), freeze, intent)? {
                return Err(JournalError::Conflict);
            }
            Some(Box::new(plan))
        }
        _ => return Err(JournalError::UnresolvedAction),
    })
}

impl ControllerJournal {
    pub(crate) fn lifecycle_branch_install_result(
        &mut self,
        permit: &BranchResumePermit,
        context: &AuthenticatedCenterContext,
        observed_at_ms: u64,
    ) -> Result<
        Option<(
            BranchInstallEvidence,
            u64,
            Vec<crate::application::branching::BranchSnapshotMember>,
        )>,
        JournalError,
    > {
        let tx = crate::controller::transaction::WorldTransaction::begin(
            &mut self.journal.connection,
            &self.committed_world,
        )?;
        let world = tx.world();
        let inbox = super::super::codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        super::super::authenticated(&inbox, &permit.resume, context)?;
        let (s, e) = inbox.find(&permit.resume)?.ok_or(JournalError::Conflict)?;
        let state = inbox.state(s, e);
        if !state.current || state.terminal {
            return Err(JournalError::Conflict);
        }
        let mut sources = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let row = sources.records.iter_mut().find(|record| {
            record
                .restore
                .as_ref()
                .is_some_and(|claim| claim.intent == permit.resume)
        });
        let Some(record) = row else {
            return Ok(None);
        };
        validate_record(record, &world)?;
        let claim = record.restore.as_mut().ok_or(JournalError::CorruptStore)?;
        let Some(installed) = claim.branch_result(permit)? else {
            return Ok(None);
        };
        if let Some(saved) = claim.branch_receipt_at_ms {
            return if saved <= observed_at_ms {
                Ok(Some((installed, saved, claim.branch_revocations())))
            } else {
                Err(JournalError::Conflict)
            };
        }
        claim.branch_receipt_at_ms = Some(observed_at_ms);
        let revoked = claim.branch_revocations();
        codec::save(&tx, &sources, sources.max_sessions)?;
        tx.commit()?;
        Ok(Some((installed, observed_at_ms, revoked)))
    }

    /// Project original material identity for a readonly physical inventory.
    /// This can include a failed or never-sealed capture and authorizes no GC.
    /// # Errors
    /// Changed context, source, native binding or missing original Full refuse.
    pub fn lifecycle_material_retirement_request(
        &self,
        source: &super::SourceWork,
        context: &AuthenticatedCenterContext,
    ) -> Result<crate::capture::CaptureMaterialRetirementRequest, JournalError> {
        let world = self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        let inbox = super::super::codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        super::super::authenticated(&inbox, source.request(), context)?;
        let sources = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let record = sources
            .records
            .iter()
            .find(|record| record.work == *source)
            .ok_or(JournalError::Conflict)?;
        super::snapshot::validate_record(&tx, &world, &inbox, &sources.config, record)?;
        super::full::validate_record(record, &world)?;
        let capture = record
            .capture
            .as_ref()
            .ok_or(JournalError::UnresolvedAction)?;
        let request = crate::capture::CaptureMaterialRetirementRequest::from_source(
            record.work.anchor.local.sandbox,
            record.work.anchor.native.generation,
            capture.full.clone(),
            record.work.requirement.clone(),
            capture.action.clone(),
            capture.worker.clone(),
            capture.completed,
        );
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(request)
    }

    /// Acquire the source and install the original core Resume in one `SQLite`
    /// commit. No load can start from an uncommitted claim or another key.
    /// # Errors
    /// Expired, incomplete, changed or already claimed sources refuse admission.
    pub fn admit_lifecycle_resume(
        &mut self,
        intent: &AcceptedLifecycleIntent,
        context: &AuthenticatedCenterContext,
        now_ms: i64,
        limits: crate::AdmissionLimits,
        compute: crate::templates::ComputeLimits,
        crashes: &mut impl crate::CrashInjector,
    ) -> Result<crate::LifecycleWorkState, JournalError> {
        self.admit_lifecycle_resume_with_branches(
            intent,
            context,
            now_ms,
            (limits, compute),
            None,
            crashes,
        )
    }

    pub(crate) fn admit_lifecycle_resume_with_branches(
        &mut self,
        intent: &AcceptedLifecycleIntent,
        context: &AuthenticatedCenterContext,
        now_ms: i64,
        capacity: (crate::AdmissionLimits, crate::templates::ComputeLimits),
        permit: Option<&BranchResumePermit>,
        crashes: &mut impl crate::CrashInjector,
    ) -> Result<crate::LifecycleWorkState, JournalError> {
        let (limits, compute) = capacity;
        let state = self.lifecycle_work_state(intent, context)?;
        let local = state.local.ok_or(JournalError::UnresolvedAction)?;
        let tx = crate::controller::transaction::WorldTransaction::begin(
            &mut self.journal.connection,
            &self.committed_world,
        )?;
        let world = tx.world();
        let mut inbox = super::super::codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        super::super::authenticated(&inbox, intent, context)?;
        let (s, e) = inbox.find(intent)?.ok_or(JournalError::Conflict)?;
        let mut sources = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let LifecycleOperation::Resume {
            source_incarnation,
            capture: id,
            target_incarnation,
            manifest_digest,
        } = intent.request.operation
        else {
            return Err(JournalError::Conflict);
        };
        let index = sources
            .records
            .iter()
            .position(|record| {
                record.work.request().request.binding.session == intent.request.binding.session
                    && matches!(record.work.request().request.operation,
                    LifecycleOperation::Unload { source_incarnation: old, capture: old_id }
                    if old == source_incarnation && old_id == id)
            })
            .ok_or(JournalError::Conflict)?;
        if let Some(original) = &sources.records[index].restore {
            return if original.intent == *intent
                && original
                    .branch_install
                    .as_deref()
                    .map(BranchInstallPlan::permit)
                    == permit
            {
                Ok(inbox.state(s, e))
            } else {
                Err(JournalError::Conflict)
            };
        }
        if !permits_new_restore_record(
            &sources.records[index],
            &state,
            inbox.sessions[s].incarnation,
            source_incarnation,
            target_incarnation,
        ) {
            return Err(JournalError::Conflict);
        }
        let generation = admitted_source_generation(
            &tx,
            &self.namespace,
            &world,
            &sources.records[index],
            local,
            manifest_digest,
            now_ms,
        )?;
        let install = confirmed_branch_install(&sources.records[index], intent, permit)?;
        check_runtime_capacity(&tx, &self.namespace, &world, local, limits, compute)?;
        // Existing claims replay above even after the allocator is exhausted.
        // A new identity is read and checked under this same write transaction.
        let operation =
            crate::controller::allocators::read(&tx, "operation", &local.sandbox.0.to_string())?
                .checked_add(1)
                .map(core::OperationId)
                .ok_or(JournalError::IdentifierExhausted)?;
        let target = InternalLocalBinding { operation, ..local };
        sources.records[index].restore = Some(RestoreClaim {
            intent: intent.clone(),
            local: target,
            generation,
            material_use: true,
            activation: None,
            branch_install: install,
            branch_installed: None,
            branch_receipt_at_ms: None,
            branch_cleanup: Vec::new(),
        });
        // The original core profile gate reads this exact saved claim inside
        // this transaction before accepting Resume. Neither write is visible
        // alone, including when SQLite's commit result is unknown.
        codec::save(&tx, &sources, sources.max_sessions)?;
        install_original_resume(
            &tx,
            &self.namespace,
            target,
            sources.records[index].work.anchor.credential,
        )?;
        inbox.sessions[s].entries[e].local_operation = Some(operation);
        inbox.sessions[s].local = Some(target);
        inbox.sessions[s].incarnation = Some(target_incarnation);
        super::super::codec::save(&tx, &inbox)?;
        let result = inbox.state(s, e);
        crashes.hit(crate::CrashPoint::BeforeCommit)?;
        tx.commit()?;
        crashes.hit(crate::CrashPoint::AfterCommit)?;
        Ok(result)
    }

    /// Return only the original persisted source and successor binding.
    /// # Errors
    /// No unconfirmed source, stale key, missing pin or foreign context can mint work.
    pub fn lifecycle_restore_work(
        &self,
        intent: &AcceptedLifecycleIntent,
        context: &AuthenticatedCenterContext,
    ) -> Result<RestoreWorkRequest, JournalError> {
        self.lifecycle_restore_observation_work(intent, context, true)
    }

    pub(crate) fn lifecycle_restore_observation_work(
        &self,
        intent: &AcceptedLifecycleIntent,
        context: &AuthenticatedCenterContext,
        require_branch_readback: bool,
    ) -> Result<RestoreWorkRequest, JournalError> {
        let world = self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        let inbox = super::super::codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        super::super::authenticated(&inbox, intent, context)?;
        inbox.find(intent)?.ok_or(JournalError::Conflict)?;
        // This is readonly responsibility, including after Destroy. It grants
        // neither a new load nor activation; those recheck current eligibility.
        let sources = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let record = sources
            .records
            .iter()
            .find(|r| r.restore.as_ref().is_some_and(|c| c.intent == *intent))
            .ok_or(JournalError::UnresolvedAction)?;
        validate_record(record, &world)?;
        let request = work(record)?;
        // The original branch receipt remains the publication authority. Once
        // it exists, ordinary parent queries need current parent facts only.
        let request = if !require_branch_readback
            && record
                .restore
                .as_ref()
                .is_some_and(|claim| claim.branch_receipt_at_ms.is_some())
        {
            request.for_parent_observation()
        } else {
            request
        };
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(request)
    }

    /// Re-issue only the same permit for original unknown activation. The host
    /// may finish its same candidate's guest initialization, never load again.
    /// # Errors
    /// Terminal/superseded work, another candidate or an uncommitted marker refuse.
    pub fn lifecycle_restore_activation_permit(
        &self,
        request: &RestoreWorkRequest,
        action: &WorkAction<core::EffectId>,
        context: &AuthenticatedCenterContext,
        now_ms: i64,
    ) -> Result<RestoreActivationPermit, JournalError> {
        if !self.startup_epoch_ready()? {
            return Err(JournalError::UnresolvedAction);
        }
        let world = self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        let inbox = super::super::codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        super::super::authenticated(&inbox, request.intent(), context)?;
        let (s, e) = inbox
            .find(request.intent())?
            .ok_or(JournalError::Conflict)?;
        let current = inbox.state(s, e);
        if !current.current || current.terminal {
            return Err(JournalError::Conflict);
        }
        let sources = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let record = sources
            .records
            .iter()
            .find(|record| {
                record
                    .restore
                    .as_ref()
                    .is_some_and(|claim| claim.intent == *request.intent())
            })
            .ok_or(JournalError::UnresolvedAction)?;
        validate_record(record, &world)?;
        if work(record)? != *request {
            return Err(JournalError::Conflict);
        }
        let claim = record.restore.as_ref().ok_or(JournalError::CorruptStore)?;
        let row = world
            .sandbox_record(claim.local.sandbox)
            .ok_or(JournalError::CorruptStore)?;
        let lifetime = crate::controller::admission::read_lifetime(
            &tx,
            &self.namespace,
            claim.local.sandbox,
            claim.local.owner,
        )
        .map_err(|_| JournalError::CorruptStore)?
        .ok_or(JournalError::CorruptStore)?;
        let credential = crate::controller::data_credentials::snapshot(
            &tx,
            &world,
            &self.namespace,
            claim.local.sandbox,
            true,
        )?;
        if row.terminal
            || row.phase != core::Phase::Starting
            || row.generation != claim.generation
            || row.current_operation.is_none_or(|operation| {
                operation.id != claim.local.operation
                    || operation.kind != core::OperationKind::Resume
            })
            || now_ms < 0
            || lifetime.started_at_ms.is_none_or(|start| now_ms < start)
            || now_ms >= lifetime.deadline_ms
            || now_ms >= lifetime.max_deadline_ms
            || credential.is_none_or(|(generation, digest)| {
                generation != claim.generation || digest == record.work.anchor.credential.1
            })
        {
            return Err(JournalError::Conflict);
        }
        if claim.activation.as_ref() != Some(action)
            || !matches!(
                world.effect_status(&action.command),
                Some(core::EffectStatus::Dispatched | core::EffectStatus::OutcomeUnknown)
            )
        {
            return Err(JournalError::UnresolvedAction);
        }
        let permit = RestoreActivationPermit::after_dispatch_commit(
            action.clone(),
            request.binding_digest()?,
        );
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(permit)
    }

    /// Locate the exact original work for a dispatched restore action,
    /// including readonly reconciliation after its request was superseded.
    /// # Errors
    /// Changed action origin, corrupt claims or missing material uses refuse.
    pub fn lifecycle_restore_action_work(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<Option<RestoreWorkRequest>, JournalError> {
        if !matches!(
            action.command.command(),
            core::Command::PrepareVm {
                source: Some(_),
                ..
            } | core::Command::ConfigureNetwork { .. }
                | core::Command::ApplyFilePolicy { .. }
                | core::Command::ActivateVm { .. }
        ) {
            return Ok(None);
        }
        let world = self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        let sources = codec::load(&tx)?;
        let record = sources.as_ref().and_then(|sources| {
            sources.records.iter().find(|r| {
                r.restore.as_ref().is_some_and(|claim| {
                    world
                        .logical_effect(&action.command.logical)
                        .is_some_and(|effect| {
                            effect.origin
                                == core::EffectOrigin::Operation(core::OperationKey {
                                    sandbox: claim.local.sandbox,
                                    operation: claim.local.operation,
                                })
                        })
                })
            })
        });
        let result = match record {
            Some(record) => {
                validate_record(record, &world)?;
                Some(work(record)?)
            }
            None => None,
        };
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(result)
    }
}

/// Pure mutual-exclusion & lineage admission guard for creating a new restore claim.
#[must_use]
pub(super) fn permits_new_restore_record(
    record: &SourceWorkRecord,
    state: &super::super::LifecycleWorkState,
    session_incarnation: Option<sandproof_protocol::lifecycle::IncarnationId>,
    source_incarnation: sandproof_protocol::lifecycle::IncarnationId,
    target_incarnation: sandproof_protocol::lifecycle::IncarnationId,
) -> bool {
    record.retirement.is_none()
        && state.current
        && !state.terminal
        && session_incarnation == Some(source_incarnation)
        && source_incarnation.checked_next().ok() == Some(target_incarnation)
}

/// Pure `MayHaveExecuted` & phase guard extracted from `permits_resume_input`.
#[must_use]
pub(super) fn permits_resume_claim(
    claim: &RestoreClaim,
    request: &core::ResumeRequest,
    row: &core::SandboxRecord,
    target_snapshot: Option<core::RestoreSource>,
) -> bool {
    claim.local.sandbox == request.sandbox
        && claim.local.operation == request.operation
        && request.actor == core::Actor::Tenant(claim.local.owner)
        && row.owner == claim.local.owner
        && !row.terminal
        && row.generation.checked_add(1) == Some(claim.generation)
        && row.phase == core::Phase::Paused
        && claim.material_use
        && claim.activation.is_none()
        && target_snapshot.is_some()
        && target_snapshot == row.durable_snapshot
}

/// The generic local request entry cannot manufacture a restore source. Its
/// exact durable claim must already be part of this same SQL transaction.
pub(in crate::controller) fn permits_resume_input(
    connection: &rusqlite::Connection,
    world: &core::World,
    request: &core::ResumeRequest,
) -> Result<bool, JournalError> {
    let Some(sources) = codec::load(connection)? else {
        return Ok(false);
    };
    let Some(row) = world.sandbox_record(request.sandbox) else {
        return Ok(false);
    };
    Ok(sources.records.iter().any(|record| {
        record.restore.as_ref().is_some_and(|claim| {
            let target_snapshot = record.capture.as_ref().and_then(|capture| {
                world
                    .operation_plan(core::OperationKey {
                        sandbox: request.sandbox,
                        operation: capture.operation,
                    })
                    .and_then(|plan| plan.target_snapshot)
            });
            permits_resume_claim(claim, request, row, target_snapshot)
        })
    }))
}
