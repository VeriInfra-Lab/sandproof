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

    /// Load the read-only scope of the exact adopted material.
    ///
    /// # Errors
    /// Refuses unavailable or foreign original material.
    pub async fn checkpoint_material_scope(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        work: sandproof_controller_service::CheckpointMaterialWork,
        revision: ResourceId,
    ) -> Result<ResourceId, ApplicationError> {
        let permit = self.work_permit(true)?;
        self.execute_blocking(permit, move |app| {
            app.checkpoint_material_scope(&context, &root, &work, &revision)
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
