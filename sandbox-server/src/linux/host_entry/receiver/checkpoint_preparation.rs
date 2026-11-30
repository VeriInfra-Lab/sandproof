use super::RegisteredHost;
use sandproof_controller_service::{
    JournalError,
    application::{
        ApplicationError, CheckpointPreparation, CheckpointPreparationAction,
        CheckpointPreparationIo, CheckpointPreparationStatus,
    },
};
use sandproof_node::{NativeBranchControl, NodeHost};
use sandproof_protocol::lifecycle::{AuthenticatedCenterContext, ContentDigest};
use std::path::PathBuf;

impl RegisteredHost {
    /// Protected restore and fork dispatchers use their original confirmed
    /// plans and the configured material root here.
    #[expect(
        dead_code,
        reason = "restore and fork private receiver routes are supplied by their owners"
    )]
    pub(crate) async fn checkpoint_preparation(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        plan: CheckpointPreparation,
        action: CheckpointPreparationAction,
        guest: impl FnOnce(
            &NativeBranchControl,
            u64,
            CheckpointPreparationIo<'_>,
        ) -> Result<Vec<Option<ContentDigest>>, JournalError>
        + Send
        + 'static,
    ) -> Result<CheckpointPreparationStatus, ApplicationError> {
        if plan.reader.node != self.node {
            return Err(ApplicationError::Conflict);
        }
        let runtime = plan.runtime_id.clone();
        self.facade
            .lifecycle()
            .drive_checkpoint_preparation(
                context,
                root,
                plan,
                action,
                move |host: &NodeHost, carrier, source| {
                    let driver = host.checkpoint_candidate_control(carrier, source)?;
                    if driver.runtime_id() != runtime.as_str() {
                        return Err(ApplicationError::Conflict);
                    }
                    Ok(driver)
                },
                guest,
            )
            .await
    }
}
