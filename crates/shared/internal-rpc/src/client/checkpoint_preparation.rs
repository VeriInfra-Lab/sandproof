use super::{InternalClient, TransportError, timeout};
use crate::checkpoint_preparation::{BODY_BYTES, PATH, PreparationCall, PreparationReply};
use sandproof_controller_service::template_registry::evidence::encode_bounded;

impl InternalClient {
    /// Perform one protected call against the original registered node.
    /// An uncertain Prepare is queryable with the same plan and Read/Observe.
    ///
    /// # Errors
    /// Foreign requests, overload, transport and mismatched replies cannot
    /// confirm whether the original work ran.
    pub async fn checkpoint_preparation(
        &self,
        call: &PreparationCall,
    ) -> Result<PreparationReply, TransportError> {
        if !call.plan.matches_node(&self.endpoint.node) {
            return Err(TransportError::Rejected);
        }
        let _permit = self
            .calls
            .try_acquire()
            .map_err(|_| TransportError::Overloaded)?;
        timeout(self.limits.request_timeout, async {
            let input = encode_bounded(call, BODY_BYTES).map_err(|_| TransportError::Rejected)?;
            let output = self
                .exchange_bytes(PATH, input, BODY_BYTES, BODY_BYTES)
                .await?;
            let reply: PreparationReply =
                serde_json::from_slice(&output).map_err(|_| TransportError::InvalidResponse)?;
            if !reply.matches(call) {
                return Err(TransportError::InvalidResponse);
            }
            Ok(reply)
        })
        .await
        .map_err(|_| TransportError::Deadline)?
    }
}
