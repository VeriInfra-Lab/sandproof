//! Explicit component-fixture capabilities, never production assembly.
use crate::checkpoint_preparation::{PreparationCall, PreparationReply};
use crate::status::{HostStatus, StatusReceiver, StatusRequest};
use crate::{CacheReceiver, DataReceiver, LifecycleReceiver, ReceiveError, ValidationReceiver};
use crate::{
    cache::{CacheAvailability, CacheRequest},
    template::{ValidationEvidence, ValidationRequest},
};
use axum::body::Body;
use hyper::{Request, Response};
use sandproof_controller_service::application::branching::{
    BranchAccessIdentity, BranchControlReply, BranchControlRequest, BranchResumeCleanup,
    BranchResumeCleanupReceipt,
};
use sandproof_protocol::lifecycle::{AuthenticatedCenterContext, LifecycleAccessIdentity};

/// Select this wrapper only for a component test with no artifact capability.
/// It delegates the original algorithms and explicitly rejects the new RPC;
/// the final host product must instead supply its mandatory real cache port.
pub struct RejectTemplateCache<H>(H);
impl<H> RejectTemplateCache<H> {
    #[must_use]
    pub const fn new(handler: H) -> Self {
        Self(handler)
    }
}
impl<H: LifecycleReceiver> LifecycleReceiver for RejectTemplateCache<H> {
    async fn branch_control(
        &self,
        request: BranchControlRequest,
        context: AuthenticatedCenterContext,
    ) -> Result<BranchControlReply, ReceiveError> {
        self.0.branch_control(request, context).await
    }

    async fn frozen_lifecycle(
        &self,
        call: crate::frozen_lifecycle::FrozenLifecycleCall,
        context: AuthenticatedCenterContext,
    ) -> Result<crate::frozen_lifecycle::FrozenLifecycleReply, ReceiveError> {
        self.0.frozen_lifecycle(call, context).await
    }

    async fn branch_resume_cleanup(
        &self,
        work: BranchResumeCleanup,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<BranchResumeCleanupReceipt>, ReceiveError> {
        self.0.branch_resume_cleanup(work, context).await
    }

    async fn checkpoint_preparation(
        &self,
        call: PreparationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<PreparationReply, ReceiveError> {
        self.0.checkpoint_preparation(call, context).await
    }

    async fn checkpoint_restore(
        &self,
        call: crate::checkpoint_restore::RestorePreparationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<
        Option<sandproof_protocol::checkpoint::restore::RestorePreparationReceipt>,
        ReceiveError,
    > {
        self.0.checkpoint_restore(call, context).await
    }

    async fn checkpoint_restore_phase(
        &self,
        call: crate::checkpoint_restore::RestorePhaseCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<crate::checkpoint_restore::RestorePhaseReceipt>, ReceiveError> {
        self.0.checkpoint_restore_phase(call, context).await
    }

    async fn checkpoint_restore_activation(
        &self,
        call: crate::checkpoint_restore::RestoreActivationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<
        Option<sandproof_protocol::checkpoint::restore::RestoreActivationReceipt>,
        ReceiveError,
    > {
        self.0.checkpoint_restore_activation(call, context).await
    }

    async fn historical_prepare(
        &self,
        call: sandproof_controller_service::application::branching::historical::HistoricalPrepareCall,
        context: AuthenticatedCenterContext,
    ) -> Result<
        sandproof_controller_service::application::branching::historical::HistoricalPrepareReply,
        ReceiveError,
    > {
        self.0.historical_prepare(call, context).await
    }

    async fn checkpoint_retirement(
        &self,
        permit: crate::checkpoint_retirement::CheckpointMaterialRetirement,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<crate::checkpoint_retirement::CheckpointMaterialRetired>, ReceiveError> {
        self.0.checkpoint_retirement(permit, context).await
    }

    async fn checkpoint_save(
        &self,
        call: sandproof_protocol::checkpoint::host::SaveCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<sandproof_protocol::checkpoint::host::SaveAdoption>, ReceiveError> {
        self.0.checkpoint_save(call, context).await
    }

    async fn checkpoint_save_outcome(
        &self,
        call: sandproof_protocol::checkpoint::host::SaveCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<sandproof_protocol::checkpoint::host::SaveOutcome>, ReceiveError> {
        self.0.checkpoint_save_outcome(call, context).await
    }

    async fn observe_resume(
        &self,
        intent: sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::ResumeObservation, ReceiveError> {
        self.0.observe_resume(intent, context).await
    }

    async fn observe_unload(
        &self,
        intent: sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::UnloadObservation, ReceiveError> {
        self.0.observe_unload(intent, context).await
    }

    async fn confirm_renewal(
        &self,
        result: sandproof_protocol::lifecycle::RenewalConfirmation,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::ConfirmedRenewal, ReceiveError> {
        self.0.confirm_renewal(result, context).await
    }
    async fn confirm_terminal(
        &self,
        result: sandproof_protocol::lifecycle::TerminalLifecycleObservation,
        context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::ConfirmedLifecycleResult, ReceiveError> {
        self.0.confirm_terminal(result, context).await
    }
    async fn close_window(
        &self,
        request: sandproof_protocol::lifecycle::LifecycleWindowClose,
        context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::ClosedLifecycleWindow, ReceiveError> {
        self.0.close_window(request, context).await
    }
    async fn observe_terminal(
        &self,
        intent: sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::TerminalLifecycleObservation, ReceiveError> {
        self.0.observe_terminal(intent, context).await
    }
    async fn observe_create(
        &self,
        intent: sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::CreateObservation, ReceiveError> {
        self.0.observe_create(intent, context).await
    }
    async fn observe_checkpoint_create(
        &self,
        request: crate::lifecycle::CheckpointCreateObservationRequest,
        context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::CreateObservation, ReceiveError> {
        self.0.observe_checkpoint_create(request, context).await
    }
    async fn record_lifecycle(
        &self,
        intent: sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::RecordedLifecycleIntent, ReceiveError> {
        self.0.record_lifecycle(intent, context).await
    }
}
impl<H: DataReceiver> DataReceiver for RejectTemplateCache<H> {
    async fn receive_data(
        &self,
        identity: LifecycleAccessIdentity,
        context: AuthenticatedCenterContext,
        request: Request<Body>,
    ) -> Response<Body> {
        self.0.receive_data(identity, context, request).await
    }

    async fn receive_branch_data(
        &self,
        identity: BranchAccessIdentity,
        context: AuthenticatedCenterContext,
        request: Request<Body>,
    ) -> Response<Body> {
        self.0.receive_branch_data(identity, context, request).await
    }

    async fn receive_restored_data(
        &self,
        parent: LifecycleAccessIdentity,
        route: sandproof_protocol::checkpoint::restore::RestoreRouteIdentity,
        context: AuthenticatedCenterContext,
        request: Request<Body>,
    ) -> Response<Body> {
        self.0
            .receive_restored_data(parent, route, context, request)
            .await
    }
}
impl<H: ValidationReceiver> ValidationReceiver for RejectTemplateCache<H> {
    async fn validation_evidence(
        &self,
        request: ValidationRequest,
        context: AuthenticatedCenterContext,
    ) -> Result<ValidationEvidence, ReceiveError> {
        self.0.validation_evidence(request, context).await
    }
}
impl<H: Send + Sync + 'static> CacheReceiver for RejectTemplateCache<H> {
    async fn cache_template(&self, _: CacheRequest) -> Result<CacheAvailability, ReceiveError> {
        Err(ReceiveError::Unavailable)
    }
}
// Component fixtures explicitly do not claim physical/time observation.
impl<H: Send + Sync + 'static> StatusReceiver for RejectTemplateCache<H> {
    async fn status(&self, _: StatusRequest) -> Result<HostStatus, ReceiveError> {
        Err(ReceiveError::Unavailable)
    }
}
