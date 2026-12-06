use super::{ApplicationError, ControllerHost, HostLifecycle, JournalError};
use sandproof_controller_service::{
    application::{
        CheckpointPreparation, CheckpointPreparationAction, CheckpointPreparationIo,
        CheckpointPreparationRequest, CheckpointPreparationStatus, HostBranchParent,
        branching::historical::{HistoricalMaterialCorruption, HistoricalPrepareCall},
    },
    capture::SourceProcessIdentity,
};
use sandproof_protocol::{
    ResourceId,
    lifecycle::{AuthenticatedCenterContext, ContentDigest, LifecycleAccessIdentity},
};
use std::num::NonZeroU64;
use std::ops::ControlFlow;
use std::path::PathBuf;

/// Owned preparation inputs carried together to the protected blocking worker.
pub struct CheckpointPreparationJob {
    pub context: AuthenticatedCenterContext,
    pub root: PathBuf,
    pub original: CheckpointPreparation,
    pub action: CheckpointPreparationAction,
    pub reader_profiles: Vec<sandproof_controller_service::CheckpointCarrierReader>,
}

impl<H: ControllerHost + Send + 'static> HostLifecycle<H> {
    /// Confirm the original carrier and template over the bounded host work lane.
    ///
    /// # Errors
    /// A changed carrier, unrecognized template, or overload refuses.
    pub async fn checkpoint_preparation_carrier(
        &self,
        context: AuthenticatedCenterContext,
        destination: LifecycleAccessIdentity,
        revision: ResourceId,
        descriptor: ContentDigest,
    ) -> Result<HostBranchParent, ApplicationError> {
        let permit = self.work_permit(true)?;
        self.execute_blocking(permit, move |app| {
            app.require_checkpoint_preparation_carrier(
                &context,
                &destination,
                &revision,
                descriptor,
            )
        })
        .await
    }

    /// Resolve a published Restore carrier over the bounded host work lane.
    /// # Errors
    /// Changed carrier, expiry, unrecognized template or overload refuses.
    pub async fn checkpoint_retirement_carrier(
        &self,
        context: AuthenticatedCenterContext,
        destination: LifecycleAccessIdentity,
        revision: ResourceId,
        descriptor: ContentDigest,
    ) -> Result<HostBranchParent, ApplicationError> {
        let permit = self.work_permit(true)?;
        self.execute_blocking(permit, move |app| {
            app.require_checkpoint_retirement_carrier(&context, &destination, &revision, descriptor)
        })
        .await
    }

    /// Load the scope and single-candidate bytes of the exact adopted material.
    ///
    /// # Errors
    /// Refuses unavailable or foreign original material.
    pub async fn checkpoint_restore_material_bounds(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        work: sandproof_controller_service::CheckpointMaterialWork,
        revision: ResourceId,
    ) -> Result<(ResourceId, NonZeroU64), ApplicationError> {
        let permit = self.work_permit(true)?;
        self.execute_blocking(permit, move |app| {
            app.checkpoint_restore_material_bounds(&context, &root, &work, &revision)
        })
        .await
    }

    /// Read the original durable terminal observation over the bounded host lane.
    ///
    /// # Errors
    /// No work is granted by refusal, overload, or an unknown result.
    pub async fn restore_ended_before_prepare(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        dispatch: sandproof_protocol::checkpoint::restore::RestoreDispatch,
    ) -> Result<Option<sandproof_protocol::lifecycle::TerminalLifecycleObservation>, ApplicationError>
    {
        let permit = self.work_permit(true)?;
        self.execute_blocking(permit, move |app| {
            app.restore_ended_before_prepare(&context, &root, &dispatch)
        })
        .await
    }

    /// Finish the exact already retired carrier's fenced reader.
    ///
    /// # Errors
    /// Uncertain native retirement or changed input preserves the reader.
    pub async fn finish_fenced_restore_after_terminal(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        dispatch: sandproof_protocol::checkpoint::restore::RestoreDispatch,
        terminal: sandproof_protocol::lifecycle::TerminalLifecycleObservation,
        project: impl FnOnce(
            &sandproof_controller_service::FencedRestorePlanInput,
        ) -> Result<CheckpointPreparation, JournalError>
        + Send
        + 'static,
    ) -> Result<Option<sandproof_controller_service::FencedRestoreTerminalReceipt>, ApplicationError>
    {
        let permit = self.work_permit(true)?;
        self.execute_blocking(permit, move |app| {
            app.finish_fenced_restore_after_terminal(&root, &dispatch, &terminal, &context, project)
        })
        .await
    }

    /// Finish the already dispatched Restore under the original host journal.
    ///
    /// # Errors
    /// Overload or insufficient native and original-plan evidence does not release the reader.
    pub async fn finish_dispatched_restore_after_terminal(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        dispatch: sandproof_protocol::checkpoint::restore::RestoreDispatch,
        observation: (
            sandproof_protocol::lifecycle::TerminalLifecycleObservation,
            Option<ContentDigest>,
        ),
        project: impl FnOnce(
            &sandproof_controller_service::FencedRestorePlanInput,
        ) -> Result<CheckpointPreparation, JournalError>
        + Send
        + 'static,
    ) -> Result<
        Option<sandproof_controller_service::DispatchedRestoreTerminalReceipt>,
        ApplicationError,
    > {
        let permit = self.work_permit(true)?;
        let (terminal, expected_prepared) = observation;
        self.execute_blocking(permit, move |app| {
            app.finish_dispatched_restore_after_terminal(
                &root,
                &dispatch,
                (&terminal, expected_prepared),
                &context,
                project,
            )
        })
        .await
    }

    /// Run original checkpoint candidate work on the bounded blocking worker.
    ///
    /// # Errors
    /// Refuses overload and preserves the original claim on uncertain work.
    pub async fn drive_checkpoint_preparation<B: Send + 'static>(
        &self,
        job: CheckpointPreparationJob,
        connect: impl Fn(&H, &HostBranchParent, &SourceProcessIdentity) -> Result<B, ApplicationError>
        + Send
        + 'static,
        guest: impl FnOnce(
            &B,
            u64,
            CheckpointPreparationIo<'_>,
        ) -> Result<
            ControlFlow<ContentDigest, Vec<Option<ContentDigest>>>,
            JournalError,
        > + Send
        + 'static,
    ) -> Result<CheckpointPreparationStatus, ApplicationError> {
        let permit = self.work_permit(job.action == CheckpointPreparationAction::Read)?;
        self.execute_blocking(permit, move |app| {
            app.drive_checkpoint_preparation(
                &CheckpointPreparationRequest {
                    context: &job.context,
                    root: &job.root,
                    original: &job.original,
                    action: job.action,
                    reader_profiles: &job.reader_profiles,
                },
                connect,
                guest,
            )
        })
        .await
    }

    /// Drive the original registered historical Fork with a typed corruption result.
    /// # Errors
    /// Refuses overloaded, foreign or uncertain work.
    pub async fn drive_historical_checkpoint_preparation<B: Send + 'static>(
        &self,
        job: CheckpointPreparationJob,
        call: HistoricalPrepareCall,
        connect: impl Fn(&H, &HostBranchParent, &SourceProcessIdentity) -> Result<B, ApplicationError>
        + Send
        + 'static,
        guest: impl FnOnce(
            &B,
            u64,
            CheckpointPreparationIo<'_>,
        ) -> Result<
            ControlFlow<ContentDigest, Vec<Option<ContentDigest>>>,
            JournalError,
        > + Send
        + 'static,
    ) -> Result<
        ControlFlow<Box<HistoricalMaterialCorruption>, CheckpointPreparationStatus>,
        ApplicationError,
    > {
        let permit = self.work_permit(job.action == CheckpointPreparationAction::Read)?;
        self.execute_blocking(permit, move |app| {
            app.drive_historical_checkpoint_preparation(
                &CheckpointPreparationRequest {
                    context: &job.context,
                    root: &job.root,
                    original: &job.original,
                    action: job.action,
                    reader_profiles: &job.reader_profiles,
                },
                &call,
                connect,
                guest,
            )
        })
        .await
    }
}
