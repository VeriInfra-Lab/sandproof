//! The one production host receiver. Lifecycle and data use the SAME original
//! application; cloned lifecycle handles retain one non-waiting work gate.
use crate::{
    HostLifecycle,
    data_gateway::{self, Gateway, TransferLimits},
};
use axum::{
    body::Body,
    http::{Request, Response},
};
use sandproof_api::admission::RequestAdmission;
use sandproof_controller_service::application::branching::BranchAccessIdentity;
use sandproof_controller_service::application::{ControllerApplication, ControllerHost};
use sandproof_internal::template::{ValidationEvidence, ValidationReceiver, ValidationRequest};
use sandproof_internal::{DataReceiver, LifecycleReceiver, ReceiveError};
use sandproof_protocol::lifecycle::{AuthenticatedCenterContext, LifecycleAccessIdentity};
use std::sync::Arc;

pub struct HostFacade<H: ControllerHost> {
    application: Arc<ControllerApplication<H>>,
    lifecycle: HostLifecycle<H>,
    gateway: Arc<Gateway>,
}
impl<H: ControllerHost> Clone for HostFacade<H> {
    fn clone(&self) -> Self {
        Self {
            application: Arc::clone(&self.application),
            lifecycle: self.lifecycle.clone(),
            gateway: Arc::clone(&self.gateway),
        }
    }
}
impl<H: ControllerHost + Send + 'static> HostFacade<H> {
    /// Protected assembly supplies the original fully checked application and
    /// derived finite internal request budget. No caller keys or host URLs.
    /// # Errors
    /// Refuses invalid explicit data-transfer limits before serving.
    pub fn new(
        application: Arc<ControllerApplication<H>>,
        transfers: TransferLimits,
        requests: Arc<RequestAdmission>,
    ) -> Result<Self, &'static str> {
        let gateway = Arc::new(Gateway::with_admission(transfers, requests)?);
        Ok(Self {
            lifecycle: HostLifecycle::new(Arc::clone(&application)),
            application,
            gateway,
        })
    }

    /// Attach the cleaner responsible for deleting pinned Mode 2 winners after Mode 1 commit.
    #[must_use]
    pub fn with_mode2_winner_cleaner(
        mut self,
        cleaner: Arc<dyn crate::Mode2WinnerCleaner>,
    ) -> Self {
        self.lifecycle = self.lifecycle.with_mode2_winner_cleaner(cleaner);
        self
    }

    /// Every background driver/reception clone shares the original work gate.
    /// This does not construct another worker or application.
    #[must_use]
    pub fn lifecycle(&self) -> HostLifecycle<H> {
        self.lifecycle.clone()
    }

    /// Drive one Mode 2 -> Mode 1 promote phase using the shared gateway and work gate.
    /// # Errors
    /// Rejects invalid signatures, conflicting states, invalid manifests, or unavailable guest/WAL.
    pub async fn drive_promote(
        &self,
        call: sandproof_internal::promote::HostPromoteCall,
        context: AuthenticatedCenterContext,
        fault_hook: impl Fn(&str) + Send + 'static,
    ) -> Result<sandproof_internal::promote::HostPromoteReply, ReceiveError> {
        self.lifecycle
            .drive_promote(Arc::clone(&self.gateway), call, context, fault_hook)
            .await
    }

    /// Query durable promote state from the host's `SQLite` WAL.
    /// # Errors
    /// Rejects foreign nodes, malformed promote keys, or busy/unreadable WAL.
    pub async fn query_promote(
        &self,
        query: sandproof_internal::promote::HostPromoteQuery,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_internal::promote::HostPromoteReply, ReceiveError> {
        self.lifecycle.query_promote(query, context).await
    }
}
impl<H: ControllerHost + Send + 'static> LifecycleReceiver for HostFacade<H> {
    async fn observe_resume(
        &self,
        intent: sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::ResumeObservation, ReceiveError> {
        self.lifecycle.observe_resume(intent, context).await
    }

    async fn observe_unload(
        &self,
        intent: sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::UnloadObservation, ReceiveError> {
        self.lifecycle.observe_unload(intent, context).await
    }

    async fn confirm_renewal(
        &self,
        result: sandproof_protocol::lifecycle::RenewalConfirmation,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::ConfirmedRenewal, ReceiveError> {
        self.lifecycle.confirm_renewal(result, context).await
    }
    async fn confirm_terminal(
        &self,
        result: sandproof_protocol::lifecycle::TerminalLifecycleObservation,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::ConfirmedLifecycleResult, ReceiveError> {
        self.lifecycle.confirm_terminal(result, context).await
    }
    async fn close_window(
        &self,
        request: sandproof_protocol::lifecycle::LifecycleWindowClose,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::ClosedLifecycleWindow, ReceiveError> {
        self.lifecycle.close_window(request, context).await
    }
    async fn observe_terminal(
        &self,
        intent: sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::TerminalLifecycleObservation, ReceiveError> {
        self.lifecycle.observe_terminal(intent, context).await
    }
    async fn observe_create(
        &self,
        intent: sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::CreateObservation, ReceiveError> {
        self.lifecycle.observe_create(intent, context).await
    }
    async fn observe_checkpoint_create(
        &self,
        request: sandproof_internal::lifecycle::CheckpointCreateObservationRequest,
        context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::CreateObservation, ReceiveError> {
        self.lifecycle
            .observe_checkpoint_create(request, context)
            .await
    }
    async fn record_lifecycle(
        &self,
        intent: sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::RecordedLifecycleIntent, ReceiveError> {
        self.lifecycle.record_lifecycle(intent, context).await
    }
    async fn promote_lifecycle(
        &self,
        call: sandproof_internal::promote::HostPromoteCall,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_internal::promote::HostPromoteReply, ReceiveError> {
        self.drive_promote(call, context, |_| {}).await
    }
    async fn query_promote(
        &self,
        query: sandproof_internal::promote::HostPromoteQuery,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_internal::promote::HostPromoteReply, ReceiveError> {
        self.query_promote(query, context).await
    }
}
impl<H: ControllerHost + Send + 'static> DataReceiver for HostFacade<H> {
    async fn receive_data(
        &self,
        identity: LifecycleAccessIdentity,
        context: AuthenticatedCenterContext,
        request: Request<Body>,
    ) -> Response<Body> {
        data_gateway::handle_internal(
            Arc::clone(&self.application),
            Arc::clone(&self.gateway),
            identity,
            context,
            request,
        )
        .await
    }

    async fn receive_branch_data(
        &self,
        identity: BranchAccessIdentity,
        context: AuthenticatedCenterContext,
        request: Request<Body>,
    ) -> Response<Body> {
        data_gateway::handle_internal_branch(
            Arc::clone(&self.application),
            Arc::clone(&self.gateway),
            identity,
            context,
            request,
        )
        .await
    }
}
impl<H: ControllerHost + Send + 'static> ValidationReceiver for HostFacade<H> {
    async fn validation_evidence(
        &self,
        request: ValidationRequest,
        context: AuthenticatedCenterContext,
    ) -> Result<ValidationEvidence, ReceiveError> {
        self.lifecycle.validation_evidence(request, context).await
    }
}

#[cfg(unix)]
pub type RestoreCarrierCheck<H> =
    fn(
        &H,
        &sandproof_controller_service::application::HostBranchParent,
        &sandproof_controller_service::capture::SourceProcessIdentity,
    ) -> Result<(), sandproof_controller_service::application::ApplicationError>;

#[cfg(unix)]
impl<H: ControllerHost + Send + 'static> HostFacade<H> {
    /// Relay one already authenticated replacement route using the original host budgets.
    pub async fn receive_restored_data(
        &self,
        root: std::path::PathBuf,
        identity: LifecycleAccessIdentity,
        route: sandproof_protocol::checkpoint::restore::RestoreRouteIdentity,
        context: AuthenticatedCenterContext,
        request: Request<Body>,
        verify: RestoreCarrierCheck<H>,
    ) -> Response<Body> {
        data_gateway::handle_internal_restored(
            Arc::clone(&self.application),
            Arc::clone(&self.gateway),
            data_gateway::RestoredRequest {
                root,
                identity,
                route,
                context,
            },
            request,
            verify,
        )
        .await
    }
}
