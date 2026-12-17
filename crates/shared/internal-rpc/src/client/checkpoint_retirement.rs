use super::{InternalClient, TransportError, timeout};
use crate::checkpoint_retirement::{
    BODY_BYTES, CheckpointMaterialRetired, CheckpointMaterialRetirement, PATH,
};
use sandproof_controller_service::template_registry::evidence::encode_bounded;

impl InternalClient {
    /// Drive or read the outcome of the original physical retirement permit.
    ///
    /// # Errors
    /// Transport uncertainty or a mismatched receipt leaves the permit open.
    pub async fn checkpoint_retirement(
        &self,
        permit: &CheckpointMaterialRetirement,
    ) -> Result<Option<CheckpointMaterialRetired>, TransportError> {
        if permit.host != self.endpoint.node {
            return Err(TransportError::Rejected);
        }
        let _permit = self
            .calls
            .try_acquire()
            .map_err(|_| TransportError::Overloaded)?;
        timeout(self.limits.request_timeout, async {
            let input = encode_bounded(permit, BODY_BYTES).map_err(|_| TransportError::Rejected)?;
            let output = self
                .exchange_bytes(PATH, input, BODY_BYTES, BODY_BYTES)
                .await?;
            let receipt: Option<CheckpointMaterialRetired> =
                serde_json::from_slice(&output).map_err(|_| TransportError::InvalidResponse)?;
            if receipt
                .as_ref()
                .is_some_and(|receipt| receipt.retirement != *permit)
            {
                return Err(TransportError::InvalidResponse);
            }
            Ok(receipt)
        })
        .await
        .map_err(|_| TransportError::Deadline)?
    }
}
