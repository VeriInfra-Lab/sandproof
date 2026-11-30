//! The registered production host's in-place restore calls.

use super::RegisteredHost;
use sandproof_controller_service::{
    JournalError,
    application::{ApplicationError, CheckpointPreparationAction, CheckpointPreparationStatus},
};
use sandproof_host_service::checkpoint_material::restore::{
    RegisteredRestorePlan, RestoreGuestObservation, RestoreGuestProcess,
};
use sandproof_node::{
    NativeBranchControl, NodeHost,
    branch_recovery::{RecoveryAction, RecoveryProgress},
};
use sandproof_protocol::{
    checkpoint::restore::RestorePreparationReceipt, lifecycle::AuthenticatedCenterContext,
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
        self.restore_control(context, root, original, |plan, mut guest, _| {
            plan.guest().observe_source(&mut guest)
        })
        .await
    }

    /// Discard B only in the confirmed `KeepSource` phase. Exact guest discard
    /// may still be unknown. Local material closure remains a separate action.
    pub(crate) async fn checkpoint_restore_discard(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        progress: RecoveryProgress,
    ) -> Result<bool, ApplicationError> {
        self.restore_control(context, root, original, move |plan, mut guest, _| {
            plan.guest().discard(&progress, &mut guest)
        })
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
        self.restore_control(context, root, original, move |plan, mut guest, local| {
            let prepared = if matches!(
                progress.next_action(),
                Some(RecoveryAction::ActivateCandidate | RecoveryAction::RetireSource)
            ) {
                let CheckpointPreparationStatus::Prepared(evidence) = local else {
                    return Err(JournalError::UnresolvedAction);
                };
                let [digest] = evidence.as_slice() else {
                    return Err(JournalError::InvalidHostEvidence);
                };
                Some(*digest)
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
        })
        .await
    }

    async fn restore_control<T: Send + 'static>(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        apply: impl FnOnce(
            RegisteredRestorePlan,
            &NativeBranchControl,
            CheckpointPreparationStatus,
        ) -> Result<T, JournalError>
        + Send
        + 'static,
    ) -> Result<T, ApplicationError> {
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
