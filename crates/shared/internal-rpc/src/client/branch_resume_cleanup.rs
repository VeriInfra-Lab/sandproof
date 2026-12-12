use super::{InternalClient, TransportError, timeout};
use crate::branch_resume_cleanup::{BODY_BYTES, PATH};
use sandproof_controller_service::application::branching::{
    BranchResumeCleanup, BranchResumeCleanupReceipt,
};
use sandproof_controller_service::template_registry::evidence::encode_bounded;

impl InternalClient {
    /// Reconfirm the original close against its registered host.
    ///
    /// # Errors
    /// Foreign work and unreadable or mismatched replies cannot settle the close.
    pub async fn branch_resume_cleanup(
        &self,
        work: &BranchResumeCleanup,
    ) -> Result<Option<BranchResumeCleanupReceipt>, TransportError> {
        if work.resume.request.binding.node != self.endpoint.node {
            return Err(TransportError::Rejected);
        }
        let _permit = self
            .calls
            .try_acquire()
            .map_err(|_| TransportError::Overloaded)?;
        timeout(self.limits.request_timeout, async {
            let input = encode_bounded(work, BODY_BYTES).map_err(|_| TransportError::Rejected)?;
            let output = self
                .exchange_bytes(PATH, input, BODY_BYTES, BODY_BYTES)
                .await?;
            let reply: Option<BranchResumeCleanupReceipt> =
                serde_json::from_slice(&output).map_err(|_| TransportError::InvalidResponse)?;
            if reply
                .as_ref()
                .is_some_and(|receipt| receipt.cleanup != *work)
            {
                return Err(TransportError::InvalidResponse);
            }
            Ok(reply)
        })
        .await
        .map_err(|_| TransportError::Deadline)?
    }
}
