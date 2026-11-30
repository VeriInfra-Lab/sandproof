//! The registered production host's in-place restore calls.

use super::RegisteredHost;
use sandproof_controller_service::{
    JournalError,
    application::{
        ApplicationError, CheckpointPreparationAction, CheckpointPreparationStatus,
        CheckpointRestoreIngress,
    },
};
use sandproof_host_service::checkpoint_material::restore::{
    RegisteredRestorePlan, RestoreGuestObservation, RestoreGuestProcess, RestoreQualifiedRoute,
};
use sandproof_node::{
    NativeBranchControl, NodeHost,
    branch_recovery::{RecoveryAction, RecoveryProgress},
};
use sandproof_protocol::{
    checkpoint::{TargetId, restore::RestorePreparationReceipt},
    lifecycle::{AuthenticatedCenterContext, ContentDigest},
};
use std::path::PathBuf;

#[expect(dead_code, reason = "protected restore dispatcher assembly")]
impl RegisteredHost {
    /// Start, observe or read the original preparation. Only confirmed
    /// `SQLite` evidence is projected to the center's prepared receipt.
    pub(crate) async fn checkpoint_restore_prepare(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        progress: RecoveryProgress,
        action: CheckpointPreparationAction,
    ) -> Result<Option<RestorePreparationReceipt>, ApplicationError> {
        original
            .require_preparation(&progress)
            .map_err(|_| ApplicationError::Conflict)?;
        self.restore_control(
            context.clone(),
            root.clone(),
            original.clone(),
            CheckpointRestoreIngress::Drained,
            |_, _, _| Ok(()),
        )
        .await?;
        let callback_plan = original.clone();
        let confirmed = self
            .checkpoint_preparation(
                context,
                root,
                original.preparation().clone(),
                action,
                move |mut guest, generation, io| {
                    callback_plan.prepare_io(&progress, generation, io, &mut guest)
                },
            )
            .await?;
        original
            .receipt(confirmed)
            .map_err(|_| ApplicationError::OutcomeUnknown)
    }

    /// Read C from the original VM under its helper gate.
    pub(crate) async fn checkpoint_restore_source(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
    ) -> Result<Option<RestoreGuestProcess>, ApplicationError> {
        self.restore_control(
            context,
            root,
            original,
            CheckpointRestoreIngress::Read,
            |plan, mut guest, _| plan.guest().observe_source(&mut guest),
        )
        .await
    }

    /// Reserve coexistence and close only the original ingress. A busy drain
    /// can be observed later under the same key before issuing the first freeze.
    pub(crate) async fn checkpoint_restore_close_ingress(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        progress: RecoveryProgress,
        source: RestoreGuestProcess,
        observe_only: bool,
    ) -> Result<(), ApplicationError> {
        if original.guest().recovery_plan() != progress.plan()
            || progress.next_action() != Some(RecoveryAction::CloseRoutes)
        {
            return Err(ApplicationError::Conflict);
        }
        let plan = original.clone();
        let ingress = CheckpointRestoreIngress::Close(Box::new(move |mut guest| {
            plan.guest()
                .reserve_coexistence(source, observe_only, &mut guest)
        }));
        self.restore_control(context, root, original, ingress, |_, _, _| Ok(()))
            .await
    }

    /// Discard B only in the confirmed KeepSource phase. Exact guest discard
    /// may still be unknown. Local material closure remains a separate action.
    pub(crate) async fn checkpoint_restore_discard(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        progress: RecoveryProgress,
    ) -> Result<bool, ApplicationError> {
        self.restore_control(
            context,
            root,
            original,
            CheckpointRestoreIngress::Drained,
            move |plan, mut guest, _| plan.guest().discard(&progress, &mut guest),
        )
        .await
    }

    /// Apply a physical phase or observe a lost reply through the VMM gate.
    /// Route publication, data-plane drain and capacity settlement require
    /// their independent original receipts.
    pub(crate) async fn checkpoint_restore_effect(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        progress: RecoveryProgress,
        source: RestoreGuestProcess,
        observe_only: bool,
    ) -> Result<Option<RestoreGuestObservation>, ApplicationError> {
        self.restore_control(
            context,
            root,
            original,
            CheckpointRestoreIngress::Drained,
            move |plan, mut guest, local| {
                let prepared = if matches!(
                    progress.next_action(),
                    Some(RecoveryAction::ActivateCandidate | RecoveryAction::RetireSource)
                ) {
                    Some(prepared_digest(local)?)
                } else {
                    None
                };
                plan.guest().drive_registered_effect(
                    &progress,
                    source,
                    prepared,
                    observe_only,
                    &mut guest,
                )
            },
        )
        .await
    }

    /// Verify the selected worker and exact application endpoint after the
    /// center's confirmed decision. A qualified C reopens only its own native
    /// ingress. B qualification keeps C fenced; it grants no public route.
    pub(crate) async fn checkpoint_restore_route_qualification(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        active: RecoveryProgress,
        source: RestoreGuestProcess,
    ) -> Result<Option<RestoreQualifiedRoute>, ApplicationError> {
        let (action, selection_effect) = match active.next_action() {
            Some(action @ RecoveryAction::ContinueSource) => (action, false),
            Some(action @ RecoveryAction::ActivateCandidate) => (action, true),
            _ => return Err(ApplicationError::Conflict),
        };
        let ingress = if selection_effect {
            CheckpointRestoreIngress::Drained
        } else {
            CheckpointRestoreIngress::ReopenSource
        };
        self.restore_control(
            context,
            root,
            original,
            ingress,
            move |plan, mut guest, local| {
                use sandproof_host_service::checkpoint_material::restore::RestoreGuestEffect;
                use sandproof_node::branch_recovery::{ActionOutcome, RecoveryReceipt};

                let prepared = selection_effect
                    .then(|| prepared_digest(local))
                    .transpose()?;
                let Some(effect) = plan
                    .guest()
                    .drive_registered_effect(&active, source, prepared, true, &mut guest)?
                else {
                    return if selection_effect {
                        Ok(None)
                    } else {
                        Err(JournalError::UnresolvedAction)
                    };
                };
                let process = match effect.effect {
                    RestoreGuestEffect::SourceContinuing => source,
                    RestoreGuestEffect::CandidateActive(candidate) => candidate,
                    _ => return Err(JournalError::InvalidHostEvidence),
                };
                let ready = active
                    .with_receipt(&RecoveryReceipt {
                        expected: active.clone(),
                        action,
                        outcome: ActionOutcome::Confirmed,
                    })
                    .map_err(|_| JournalError::Conflict)?;
                let route = plan
                    .guest()
                    .observe_ready_route(&ready, process, &mut guest)?;
                if !selection_effect && route.is_none() {
                    return Err(JournalError::UnresolvedAction);
                }
                Ok(route)
            },
        )
        .await
    }

    async fn restore_control<T: Send + 'static>(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        ingress: CheckpointRestoreIngress<NativeBranchControl>,
        apply: impl FnOnce(
            RegisteredRestorePlan,
            &NativeBranchControl,
            CheckpointPreparationStatus,
        ) -> Result<T, JournalError>
        + Send
        + 'static,
    ) -> Result<T, ApplicationError> {
        // The current carrier data gateway owns only the original session
        // endpoint. A branch must use its own durable selector and relay port.
        if !matches!(
            &original.guest().recovery_plan().source.execution.target,
            TargetId::Original { .. }
        ) {
            return Err(ApplicationError::Conflict);
        }
        let runtime = original.preparation().runtime_id.clone();
        if original.preparation().reader.node != self.node {
            return Err(ApplicationError::Conflict);
        }
        self.facade
            .lifecycle()
            .with_checkpoint_restore_control(
                context,
                root,
                original.preparation().clone(),
                ingress,
                move |host: &NodeHost, carrier, source| {
                    let driver = host.checkpoint_candidate_control(carrier, source)?;
                    if driver.runtime_id() != runtime.as_str() {
                        return Err(ApplicationError::Conflict);
                    }
                    Ok(driver)
                },
                move |guest, status| apply(original, guest, status),
            )
            .await
    }
}

fn prepared_digest(local: CheckpointPreparationStatus) -> Result<ContentDigest, JournalError> {
    let CheckpointPreparationStatus::Prepared(evidence) = local else {
        return Err(JournalError::UnresolvedAction);
    };
    let [digest] = evidence.as_slice() else {
        return Err(JournalError::InvalidHostEvidence);
    };
    Ok(*digest)
}
