use super::{ApplicationError, ControllerHost, HostLifecycle, JournalError};
use sandproof_controller_service::{
    application::{
        CheckpointPreparation, CheckpointPreparationAction, CheckpointPreparationIo,
        CheckpointPreparationStatus, HostBranchParent,
    },
    capture::SourceProcessIdentity,
};
use sandproof_protocol::{
    ResourceId,
    lifecycle::{AuthenticatedCenterContext, ContentDigest, LifecycleAccessIdentity},
};
use std::path::PathBuf;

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

    /// Run original checkpoint candidate work on the bounded blocking worker.
    ///
    /// # Errors
    /// Refuses overload and preserves the original claim on uncertain work.
    pub async fn drive_checkpoint_preparation<B: Send + 'static>(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: CheckpointPreparation,
        action: CheckpointPreparationAction,
        connect: impl Fn(&H, &HostBranchParent, &SourceProcessIdentity) -> Result<B, ApplicationError>
        + Send
        + 'static,
        guest: impl FnOnce(
            &B,
            u64,
            CheckpointPreparationIo<'_>,
        ) -> Result<Vec<Option<ContentDigest>>, JournalError>
        + Send
        + 'static,
    ) -> Result<CheckpointPreparationStatus, ApplicationError> {
        let permit = self.work_permit(action != CheckpointPreparationAction::Prepare)?;
        self.execute_blocking(permit, move |app| {
            app.drive_checkpoint_preparation(&context, &root, &original, action, connect, guest)
        })
        .await
    }
}
