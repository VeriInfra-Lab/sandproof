use super::{InternalClient, TransportError, timeout};
use crate::frozen_lifecycle::{BODY_BYTES, FrozenLifecycleCall, FrozenLifecycleReply, PATH};
use sandproof_controller_service::template_registry::evidence::encode_bounded;

impl InternalClient {
    /// Submit one original frozen lifecycle call to its registered host.
    ///
    /// # Errors
    /// Foreign work and unreadable or mismatched replies cannot settle the operation.
    pub async fn frozen_lifecycle(
        &self,
        work: &FrozenLifecycleCall,
    ) -> Result<FrozenLifecycleReply, TransportError> {
        if work.intent().request.binding.node != self.endpoint.node {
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
            let reply: FrozenLifecycleReply =
                serde_json::from_slice(&output).map_err(|_| TransportError::InvalidResponse)?;
            if !reply.matches(work) {
                return Err(TransportError::InvalidResponse);
            }
            Ok(reply)
        })
        .await
        .map_err(|_| TransportError::Deadline)?
    }
}
