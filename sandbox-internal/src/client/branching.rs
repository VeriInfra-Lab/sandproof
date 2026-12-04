use super::{InternalClient, TransportError, timeout};
use sandproof_controller_service::application::branching::{
    BRANCH_CONTROL_BODY_BYTES, BRANCH_CONTROL_PATH, BranchControlReply, BranchControlRequest,
};
use sandproof_controller_service::template_registry::evidence::encode_bounded;

impl InternalClient {
    /// Enter the original host plan on the fixed mutually authenticated endpoint.
    /// # Errors
    /// Changed, invalid or unknown results cannot confirm readiness or cleanup.
    pub async fn branch_control(
        &self,
        request: &BranchControlRequest,
    ) -> Result<BranchControlReply, TransportError> {
        if !request.matches_node(&self.endpoint.node) {
            return Err(TransportError::Rejected);
        }
        let _permit = self
            .calls
            .try_acquire()
            .map_err(|_| TransportError::Overloaded)?;
        let work = async {
            let encoded = encode_bounded(request, BRANCH_CONTROL_BODY_BYTES)
                .map_err(|_| TransportError::Rejected)?;
            let bytes = self
                .exchange_bytes(
                    BRANCH_CONTROL_PATH,
                    encoded,
                    BRANCH_CONTROL_BODY_BYTES,
                    BRANCH_CONTROL_BODY_BYTES,
                )
                .await?;
            let reply: BranchControlReply =
                serde_json::from_slice(&bytes).map_err(|_| TransportError::InvalidResponse)?;
            if !reply.matches(request) {
                return Err(TransportError::InvalidResponse);
            }
            Ok(reply)
        };
        timeout(self.limits.request_timeout, work)
            .await
            .map_err(|_| TransportError::Deadline)?
    }
}

impl InternalClient {
    /// Invoke only the bound host over the registered mutually authenticated channel.
    ///
    /// # Errors
    /// Invalid or unknown replies cannot publish a save.
    pub async fn checkpoint_save(
        &self,
        call: &sandproof_protocol::checkpoint::host::SaveCall,
    ) -> Result<Option<sandproof_protocol::checkpoint::host::SaveAdoption>, TransportError> {
        use sandproof_protocol::checkpoint::host::SaveOutcome;
        match self.checkpoint_save_outcome(call).await? {
            Some(SaveOutcome::Adopted(receipt)) => Ok(Some(receipt)),
            Some(SaveOutcome::Cleanup(_) | SaveOutcome::SourceExited(_)) => {
                Err(TransportError::InvalidResponse)
            }
            None => Ok(None),
        }
    }

    /// Read the original adoption or durable cleanup through registered mTLS.
    ///
    /// # Errors
    /// Malformed or different work supplies no evidence.
    pub async fn checkpoint_save_outcome(
        &self,
        call: &sandproof_protocol::checkpoint::host::SaveCall,
    ) -> Result<Option<sandproof_protocol::checkpoint::host::SaveOutcome>, TransportError> {
        use sandproof_protocol::checkpoint::host::{SAVE_BODY_BYTES, SAVE_PATH, SaveOutcome};
        let intent = &call.dispatch.intent;
        if !call.dispatch.valid() || intent.node != self.endpoint.node {
            return Err(TransportError::Rejected);
        }
        let _permit = self
            .calls
            .try_acquire()
            .map_err(|_| TransportError::Overloaded)?;
        let work = async {
            let input =
                encode_bounded(call, SAVE_BODY_BYTES).map_err(|_| TransportError::Rejected)?;
            let output = self
                .exchange_bytes(SAVE_PATH, input, SAVE_BODY_BYTES, SAVE_BODY_BYTES)
                .await?;
            let reply: Option<SaveOutcome> =
                serde_json::from_slice(&output).map_err(|_| TransportError::InvalidResponse)?;
            if reply.as_ref().is_some_and(|r| !r.matches(intent)) {
                return Err(TransportError::InvalidResponse);
            }
            Ok(reply)
        };
        timeout(self.limits.request_timeout, work)
            .await
            .map_err(|_| TransportError::Deadline)?
    }
}

impl InternalClient {
    /// Prepare or observe the exact historical host batch over registered mTLS.
    ///
    /// # Errors
    /// Unknown or different responses provide no candidate evidence.
    pub async fn historical_prepare(
        &self,
        request: &sandproof_controller_service::application::branching::historical::HistoricalPrepareCall,
    ) -> Result<
        sandproof_controller_service::application::branching::historical::HistoricalPrepareReply,
        TransportError,
    > {
        use sandproof_controller_service::application::branching::historical::{
            HISTORICAL_PREPARE_BYTES, HISTORICAL_PREPARE_PATH, HistoricalPrepareReply,
        };
        if !request.matches_node(&self.endpoint.node) {
            return Err(TransportError::Rejected);
        }
        let _permit = self
            .calls
            .try_acquire()
            .map_err(|_| TransportError::Overloaded)?;
        let work = async {
            let encoded = encode_bounded(request, HISTORICAL_PREPARE_BYTES)
                .map_err(|_| TransportError::Rejected)?;
            let bytes = self
                .exchange_bytes(
                    HISTORICAL_PREPARE_PATH,
                    encoded,
                    HISTORICAL_PREPARE_BYTES,
                    HISTORICAL_PREPARE_BYTES,
                )
                .await?;
            let reply: HistoricalPrepareReply =
                serde_json::from_slice(&bytes).map_err(|_| TransportError::InvalidResponse)?;
            if !reply.matches(request) {
                return Err(TransportError::InvalidResponse);
            }
            Ok(reply)
        };
        timeout(self.limits.request_timeout, work)
            .await
            .map_err(|_| TransportError::Deadline)?
    }
}
