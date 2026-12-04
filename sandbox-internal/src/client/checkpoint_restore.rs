use super::{InternalClient, TransportError, timeout};
use crate::checkpoint_restore::{
    ACTIVATION_PATH, BODY_BYTES, PATH, RestoreActivationCall, RestorePreparationCall,
};
use sandproof_controller_service::template_registry::evidence::encode_bounded;
use sandproof_protocol::checkpoint::restore::{
    RestoreActivationReceipt, RestorePreparationReceipt,
};

impl InternalClient {
    /// # Errors
    /// An unavailable or different host receipt grants no publication authority.
    pub async fn checkpoint_restore_activation(
        &self,
        call: &RestoreActivationCall,
    ) -> Result<Option<RestoreActivationReceipt>, TransportError> {
        if !call.matches_node(&self.endpoint.node) {
            return Err(TransportError::Rejected);
        }
        let _permit = self
            .calls
            .try_acquire()
            .map_err(|_| TransportError::Overloaded)?;
        timeout(self.limits.request_timeout, async {
            let input = encode_bounded(call, BODY_BYTES).map_err(|_| TransportError::Rejected)?;
            let output = self
                .exchange_bytes(ACTIVATION_PATH, input, BODY_BYTES, BODY_BYTES)
                .await?;
            let reply = serde_json::from_slice::<Option<RestoreActivationReceipt>>(&output)
                .map_err(|_| TransportError::InvalidResponse)?;
            if reply.as_ref().is_some_and(|value| !call.accepts(value)) {
                return Err(TransportError::InvalidResponse);
            }
            Ok(reply)
        })
        .await
        .map_err(|_| TransportError::Deadline)?
    }
    /// Send or read the same immutable restore work on its registered host.
    ///
    /// # Errors
    /// A failed call supplies no evidence that preparation did not occur.
    pub async fn checkpoint_restore(
        &self,
        call: &RestorePreparationCall,
    ) -> Result<Option<RestorePreparationReceipt>, TransportError> {
        if !call.matches_node(&self.endpoint.node) {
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
            let reply: Option<RestorePreparationReceipt> =
                serde_json::from_slice(&output).map_err(|_| TransportError::InvalidResponse)?;
            if reply.as_ref().is_some_and(|reply| !call.accepts(reply)) {
                return Err(TransportError::InvalidResponse);
            }
            Ok(reply)
        })
        .await
        .map_err(|_| TransportError::Deadline)?
    }
}

impl InternalClient {
    /// Apply or observe a confirmed selection/publication on the same host.
    ///
    /// # Errors
    /// Unknown transport results leave the original operation responsible.
    pub async fn checkpoint_restore_phase(
        &self,
        call: &crate::checkpoint_restore::RestorePhaseCall,
    ) -> Result<Option<crate::checkpoint_restore::RestorePhaseReceipt>, TransportError> {
        use crate::checkpoint_restore::{PHASE_PATH, RestorePhaseReceipt};
        if !call.matches_node(&self.endpoint.node) {
            return Err(TransportError::Rejected);
        }
        let _permit = self
            .calls
            .try_acquire()
            .map_err(|_| TransportError::Overloaded)?;
        timeout(self.limits.request_timeout, async {
            let input = encode_bounded(call, BODY_BYTES).map_err(|_| TransportError::Rejected)?;
            let output = self
                .exchange_bytes(PHASE_PATH, input, BODY_BYTES, BODY_BYTES)
                .await?;
            let reply: Option<RestorePhaseReceipt> =
                serde_json::from_slice(&output).map_err(|_| TransportError::InvalidResponse)?;
            if reply.as_ref().is_some_and(|reply| !call.accepts(reply)) {
                return Err(TransportError::InvalidResponse);
            }
            Ok(reply)
        })
        .await
        .map_err(|_| TransportError::Deadline)?
    }
}
