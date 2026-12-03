use super::{ApplicationError, ControllerHost, HostLifecycle, JournalError};
use sandproof_controller_service::{
    application::{
        CheckpointPreparation, CheckpointPreparationAction, CheckpointPreparationIo,
        CheckpointPreparationStatus, HostBranchParent,
    },
    capture::SourceProcessIdentity,
};
use sandproof_protocol::lifecycle::{AuthenticatedCenterContext, ContentDigest};
use std::path::PathBuf;

impl<H: ControllerHost + Send + 'static> HostLifecycle<H> {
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
