//! Mandatory production ports share one original facade and trusted cache.
mod checkpoint_preparation;
mod checkpoint_restore;
pub(super) use checkpoint_restore::start_restore_freeze_evidence;
#[cfg(feature = "fork-acceptance-fault")]
mod historical_fork_acceptance;

use super::cache::TemplateCache;
use axum::{
    body::Body,
    http::{Request, Response},
};
use sandproof_controller_service::application::branching::{
    BranchAccessIdentity, BranchControlReply, BranchControlRequest,
    historical::{HistoricalPrepareCall, HistoricalPrepareReply},
};
use sandproof_controller_service::templates::ComputeLimits;
use sandproof_host_service::HostFacade;
use sandproof_internal::{
    CacheReceiver, DataReceiver, LifecycleReceiver, ReceiveError, ValidationReceiver,
    cache::{CacheAvailability, CacheRequest},
    lifecycle::CheckpointCreateObservationRequest,
    status::{HostStatus, StatusReceiver, StatusRequest},
    template::{ValidationEvidence, ValidationRequest},
};
use sandproof_node::{NativeBranchControl, NodeHost};
use sandproof_protocol::{
    internal::NodeIdentity,
    lifecycle::{
        AcceptedLifecycleIntent, AuthenticatedCenterContext, CreateObservation,
        LifecycleAccessIdentity, RecordedLifecycleIntent,
    },
};
use std::sync::Arc;

pub(super) struct RegisteredHost {
    pub(super) facade: HostFacade<NodeHost>,
    pub(super) templates: Arc<TemplateCache>,
    pub(super) compute: ComputeLimits,
    pub(super) node: NodeIdentity,
    pub(super) retention_slots: u16,
    pub(super) native_namespace: String,
    pub(super) checkpoint_save: Option<super::configuration::CheckpointSaveFile>,
    pub(super) checkpoint_preparation: Option<super::configuration::CheckpointPreparationFile>,
}
impl RegisteredHost {
    async fn historical_fork_binding(
        &self,
        context: &AuthenticatedCenterContext,
        claim: &sandproof_protocol::checkpoint::host::ForkReadIntent,
        config: &super::configuration::CheckpointSaveFile,
        preparation: &super::configuration::CheckpointPreparationFile,
    ) -> Result<sandproof_host_service::HistoricalPrepareBinding, ReceiveError> {
        let descriptor = preparation
            .readers
            .iter()
            .find(|reader| reader.revision == claim.template_revision)
            .map(|reader| reader.descriptor)
            .or_else(|| {
                (preparation.readers.is_empty()
                    && config.revision == claim.template_revision
                    && config.scope == claim.scope)
                    .then_some(config.isolated_validation.descriptor_digest)
            })
            .ok_or(ReceiveError::Unavailable)?;
        let carrier = self
            .facade
            .lifecycle()
            .historical_fork_carrier(context.clone(), claim.clone(), descriptor)
            .await?;
        let runtime = NodeHost::checkpoint_runtime_id(&self.native_namespace, carrier.vm());
        Ok(sandproof_host_service::HistoricalPrepareBinding {
            runtime: runtime
                .as_str()
                .try_into()
                .map_err(|_| ReceiveError::Conflict)?,
            runtime_generation: std::num::NonZeroU64::new(carrier.generation())
                .ok_or(ReceiveError::Conflict)?,
            descriptor,
            max_material_bytes: config.max_bytes,
        })
    }
}

impl LifecycleReceiver for RegisteredHost {
    async fn branch_control(
        &self,
        request: BranchControlRequest,
        context: AuthenticatedCenterContext,
    ) -> Result<BranchControlReply, ReceiveError> {
        use sandproof_controller_service::application::branching::BranchControlAction;
        let checkpoint = self
            .checkpoint_save
            .as_ref()
            .filter(|config| {
                config.historical_fork
                    && request.batch.checkpoint != config.native_pin
                    && request.operation.owner.as_str()
                        == config.isolated_validation.tenant.get().to_string()
                    && matches!(
                        request.action,
                        BranchControlAction::Observe {}
                            | BranchControlAction::Release { branch: Some(_) }
                    )
            })
            .map_or_else(
                || request.batch.checkpoint.clone(),
                |config| config.native_pin.clone(),
            );
        let count = request.targets.len();
        self.facade
            .lifecycle()
            .drive_branch_control(
                request,
                context,
                move |host, parent| {
                    host.prepare_branch_control(
                        parent.sandbox(),
                        parent.vm(),
                        parent.generation(),
                        &checkpoint,
                        count,
                    )
                },
                NativeBranchControl::exchange,
            )
            .await
    }

    async fn historical_prepare(
        &self,
        call: HistoricalPrepareCall,
        context: AuthenticatedCenterContext,
    ) -> Result<HistoricalPrepareReply, ReceiveError> {
        use sandproof_controller_service::application::branching::historical::HistoricalPrepareResult;

        let claim = &call.material;
        let config = self
            .checkpoint_save
            .as_ref()
            .filter(|config| {
                config.historical_fork
                    && config.isolated_validation.tenant.get().to_string()
                        == claim.reader.owner.as_str()
            })
            .cloned()
            .ok_or(ReceiveError::Unavailable)?;
        let preparation = self
            .checkpoint_preparation
            .as_ref()
            .filter(|preparation| preparation.root == config.root)
            .ok_or(ReceiveError::Unavailable)?;
        let binding = self
            .historical_fork_binding(&context, claim, &config, preparation)
            .await?;
        if !matches!(
            call.branches.action,
            sandproof_controller_service::application::branching::BranchControlAction::Release { .. }
        ) {
            let result = self
                .historical_preparation_state(&context, &call, &config.root, &binding)
                .await?;
            if call.selected.is_empty() {
                return Ok(HistoricalPrepareReply {
                    original: call,
                    result,
                });
            }
            if !matches!(result, HistoricalPrepareResult::Prepared { ref receipts } if *receipts == call.selected)
            {
                return Err(ReceiveError::Conflict);
            }
        }
        #[cfg(feature = "fork-acceptance-fault")]
        let fault = {
            if !call.valid_for(&context) {
                return Err(ReceiveError::Conflict);
            }
            let plans = binding
                .guest_plans(&call)
                .map_err(|_| ReceiveError::Conflict)?;
            historical_fork_acceptance::PartialStart::select(&config.root, &call, plans)
                .map_err(|_| ReceiveError::Unavailable)?
        };
        let count = call.branches.targets.len();
        let scope = call.material.scope.clone();
        let preparation_has_readers = !preparation.readers.is_empty();
        self.facade
            .lifecycle()
            .prepare_historical_fork(context, call, config.root, binding, move |host, parent| {
                let native = if preparation_has_readers {
                    host.prepare_historical_branch_control(
                        parent,
                        &config.native_pin,
                        &scope,
                        count,
                    )?
                } else {
                    host.prepare_branch_control(
                        parent.sandbox(),
                        parent.vm(),
                        parent.generation(),
                        &config.native_pin,
                        count,
                    )?
                };
                Ok(native.map(|driver| {
                    NativeSaveGuest(
                        driver,
                        std::time::Duration::from_millis(config.stream_timeout_ms.get()),
                        #[cfg(feature = "fork-acceptance-fault")]
                        fault,
                    )
                }))
            })
            .await
    }

    async fn checkpoint_restore(
        &self,
        call: sandproof_internal::checkpoint_restore::RestorePreparationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<
        Option<sandproof_protocol::checkpoint::restore::RestorePreparationReceipt>,
        ReceiveError,
    > {
        Box::pin(self.receive_checkpoint_restore(call, context)).await
    }

    async fn checkpoint_restore_activation(
        &self,
        call: sandproof_internal::checkpoint_restore::RestoreActivationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<
        Option<sandproof_protocol::checkpoint::restore::RestoreActivationReceipt>,
        ReceiveError,
    > {
        Box::pin(self.receive_checkpoint_restore_activation(call, context)).await
    }

    async fn checkpoint_restore_phase(
        &self,
        call: sandproof_internal::checkpoint_restore::RestorePhaseCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<sandproof_internal::checkpoint_restore::RestorePhaseReceipt>, ReceiveError>
    {
        Box::pin(self.receive_checkpoint_restore_phase(call, context)).await
    }

    async fn checkpoint_retirement(
        &self,
        permit: sandproof_internal::checkpoint_retirement::CheckpointMaterialRetirement,
        context: AuthenticatedCenterContext,
    ) -> Result<
        Option<sandproof_internal::checkpoint_retirement::CheckpointMaterialRetired>,
        ReceiveError,
    > {
        use sandproof_controller_service::application::ApplicationError;
        let config = self
            .checkpoint_save
            .as_ref()
            .filter(|config| {
                permit.saving_operation.owner.as_str()
                    == config.isolated_validation.tenant.get().to_string()
            })
            .ok_or(ReceiveError::Unavailable)?;
        self.facade
            .lifecycle()
            .retire_checkpoint_materials(context, config.root.clone(), permit)
            .await
            .map_err(|error| match error {
                ApplicationError::Conflict
                | ApplicationError::Invalid
                | ApplicationError::NotFound => ReceiveError::Conflict,
                _ => ReceiveError::Unavailable,
            })
    }

    async fn checkpoint_save_outcome(
        &self,
        call: sandproof_protocol::checkpoint::host::SaveCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<sandproof_protocol::checkpoint::host::SaveOutcome>, ReceiveError> {
        let intent = &call.dispatch.intent;
        let config = self
            .checkpoint_save
            .as_ref()
            .filter(|config| {
                config.revision == intent.template_revision
                    && config.scope == intent.scope
                    && config.isolated_validation.tenant.get().to_string()
                        == intent.operation.owner.as_str()
                    && intent.storage_bytes <= config.max_bytes
            })
            .cloned()
            .ok_or(ReceiveError::Unavailable)?;
        self.facade
            .lifecycle()
            .drive_checkpoint_save_outcome(
                context,
                call.dispatch,
                config.root.clone(),
                call.observe,
                config.isolated_validation.descriptor_digest,
                move |host, parent| {
                    use sandproof_controller_service::application::ApplicationError;

                    let control = host
                        .prepare_checkpoint_save_control(
                            parent,
                            &config.native_pin,
                            config.local_descriptor_digest.into_bytes(),
                        )?
                        .ok_or(ApplicationError::Conflict)?;
                    let runtime = control
                        .runtime_id()
                        .try_into()
                        .map_err(|_| ApplicationError::Conflict)?;
                    let generation = parent
                        .generation()
                        .try_into()
                        .map_err(|_| ApplicationError::Conflict)?;
                    let guest = NativeSaveGuest(
                        control,
                        std::time::Duration::from_millis(config.stream_timeout_ms.get()),
                        #[cfg(feature = "fork-acceptance-fault")]
                        None,
                    );
                    if !call.observe {
                        guest.require_checkpoint_probe(&runtime, generation)?;
                    }
                    Ok((
                        guest,
                        sandproof_host_service::CheckpointGuestBinding {
                            revision: config.revision,
                            scope: config.scope,
                            template: config.template,
                            tool: config.tool,
                            runtime,
                            generation,
                        },
                    ))
                },
            )
            .await
            .map_err(|error| match error {
                sandproof_controller_service::application::ApplicationError::Conflict => {
                    ReceiveError::Conflict
                }
                sandproof_controller_service::application::ApplicationError::QuotaExceeded => {
                    ReceiveError::Capacity
                }
                _ => ReceiveError::Unavailable,
            })
    }

    async fn frozen_lifecycle(
        &self,
        call: sandproof_internal::frozen_lifecycle::FrozenLifecycleCall,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_internal::frozen_lifecycle::FrozenLifecycleReply, ReceiveError> {
        use sandproof_internal::frozen_lifecycle::{FrozenLifecycleCall, FrozenLifecycleReply};
        let lifecycle = self.facade.lifecycle();
        match call {
            FrozenLifecycleCall::Unload(roster) => lifecycle
                .drive_frozen_branch_unload(roster, context)
                .await
                .map(|receipt| FrozenLifecycleReply::Unload(receipt.map(Box::new))),
            FrozenLifecycleCall::Resume(permit) => lifecycle
                .drive_frozen_branch_resume(permit, context, self.compute)
                .await
                .map(|receipt| FrozenLifecycleReply::Resume(receipt.map(Box::new))),
        }
        .map_err(|error| match error {
            sandproof_controller_service::application::ApplicationError::Conflict => {
                ReceiveError::Conflict
            }
            sandproof_controller_service::application::ApplicationError::QuotaExceeded => {
                ReceiveError::Capacity
            }
            _ => ReceiveError::Unavailable,
        })
    }

    async fn branch_resume_cleanup(
        &self,
        work: sandproof_controller_service::application::branching::BranchResumeCleanup,
        context: AuthenticatedCenterContext,
    ) -> Result<
        Option<sandproof_controller_service::application::branching::BranchResumeCleanupReceipt>,
        ReceiveError,
    > {
        self.facade
            .lifecycle()
            .drive_branch_resume_cleanup(work, context)
            .await
            .map_err(|error| match error {
                sandproof_controller_service::application::ApplicationError::Conflict => {
                    ReceiveError::Conflict
                }
                sandproof_controller_service::application::ApplicationError::QuotaExceeded => {
                    ReceiveError::Capacity
                }
                _ => ReceiveError::Unavailable,
            })
    }

    async fn checkpoint_preparation(
        &self,
        call: sandproof_internal::checkpoint_preparation::PreparationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_internal::checkpoint_preparation::PreparationReply, ReceiveError> {
        self.receive_checkpoint_preparation(call, context).await
    }

    async fn observe_resume(
        &self,
        intent: sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::ResumeObservation, ReceiveError> {
        self.facade.observe_resume(intent, context).await
    }

    async fn observe_unload(
        &self,
        intent: AcceptedLifecycleIntent,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::UnloadObservation, ReceiveError> {
        self.facade.observe_unload(intent, context).await
    }
    async fn confirm_renewal(
        &self,
        result: sandproof_protocol::lifecycle::RenewalConfirmation,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::ConfirmedRenewal, ReceiveError> {
        self.facade.confirm_renewal(result, context).await
    }
    async fn confirm_terminal(
        &self,
        result: sandproof_protocol::lifecycle::TerminalLifecycleObservation,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::ConfirmedLifecycleResult, ReceiveError> {
        self.facade.confirm_terminal(result, context).await
    }
    async fn close_window(
        &self,
        request: sandproof_protocol::lifecycle::LifecycleWindowClose,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::ClosedLifecycleWindow, ReceiveError> {
        self.facade.close_window(request, context).await
    }
    async fn observe_terminal(
        &self,
        intent: AcceptedLifecycleIntent,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::TerminalLifecycleObservation, ReceiveError> {
        self.facade.observe_terminal(intent, context).await
    }
    async fn record_lifecycle(
        &self,
        intent: AcceptedLifecycleIntent,
        context: AuthenticatedCenterContext,
    ) -> Result<RecordedLifecycleIntent, ReceiveError> {
        self.facade.record_lifecycle(intent, context).await
    }
    async fn observe_create(
        &self,
        intent: AcceptedLifecycleIntent,
        context: AuthenticatedCenterContext,
    ) -> Result<CreateObservation, ReceiveError> {
        self.facade.observe_create(intent, context).await
    }
    async fn observe_checkpoint_create(
        &self,
        request: CheckpointCreateObservationRequest,
        context: AuthenticatedCenterContext,
    ) -> Result<CreateObservation, ReceiveError> {
        self.facade
            .observe_checkpoint_create(request, context)
            .await
    }
    async fn promote_lifecycle(
        &self,
        call: sandproof_internal::promote::HostPromoteCall,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_internal::promote::HostPromoteReply, ReceiveError> {
        self.facade
            .drive_promote(call, context, sandproof_node::promote_fault_point)
            .await
    }
    async fn query_promote(
        &self,
        query: sandproof_internal::promote::HostPromoteQuery,
        context: AuthenticatedCenterContext,
    ) -> Result<sandproof_internal::promote::HostPromoteReply, ReceiveError> {
        self.facade.query_promote(query, context).await
    }
}
impl DataReceiver for RegisteredHost {
    async fn receive_restored_data(
        &self,
        identity: LifecycleAccessIdentity,
        route: sandproof_protocol::checkpoint::restore::RestoreRouteIdentity,
        context: AuthenticatedCenterContext,
        request: Request<Body>,
    ) -> Response<Body> {
        let Some(config) = self.checkpoint_save.as_ref().filter(|config| {
            config.isolated_validation.tenant.get().to_string() == route.operation.owner.as_str()
        }) else {
            return sandproof_data_transport::response(axum::http::StatusCode::UNAUTHORIZED);
        };
        let Some(preparation) = self
            .checkpoint_preparation
            .as_ref()
            .filter(|preparation| preparation.root == config.root)
        else {
            return sandproof_data_transport::response(axum::http::StatusCode::UNAUTHORIZED);
        };
        self.facade
            .receive_restored_data(
                preparation.root.clone(),
                identity,
                route,
                context,
                request,
                |host, carrier, process| {
                    host.checkpoint_candidate_control(carrier, process)
                        .map(|_| ())
                },
            )
            .await
    }

    async fn receive_data(
        &self,
        identity: LifecycleAccessIdentity,
        context: AuthenticatedCenterContext,
        request: Request<Body>,
    ) -> Response<Body> {
        self.facade.receive_data(identity, context, request).await
    }

    async fn receive_branch_data(
        &self,
        identity: BranchAccessIdentity,
        context: AuthenticatedCenterContext,
        request: Request<Body>,
    ) -> Response<Body> {
        self.facade
            .receive_branch_data(identity, context, request)
            .await
    }
}
impl ValidationReceiver for RegisteredHost {
    async fn validation_evidence(
        &self,
        request: ValidationRequest,
        context: AuthenticatedCenterContext,
    ) -> Result<ValidationEvidence, ReceiveError> {
        self.facade.validation_evidence(request, context).await
    }
}
impl CacheReceiver for RegisteredHost {
    async fn cache_template(
        &self,
        request: CacheRequest,
    ) -> Result<CacheAvailability, ReceiveError> {
        // Cancellation of an HTTP caller does not release a live download's
        // permit or its exact temporary responsibility.
        Arc::clone(&self.templates).receive(request).await
    }
}
impl StatusReceiver for RegisteredHost {
    async fn status(&self, request: StatusRequest) -> Result<HostStatus, ReceiveError> {
        request
            .validate(&self.node)
            .map_err(|_| ReceiveError::Conflict)?;
        let (observed_at_ms, free, free_execution_slots) = self
            .facade
            .lifecycle()
            .free_capacity(self.node.clone(), self.compute)
            .await
            .map_err(|_| ReceiveError::Unavailable)?;
        Ok(HostStatus {
            node: self.node.clone(),
            retention_slots: self.retention_slots,
            observed_at_ms,
            free,
            free_execution_slots: Some(free_execution_slots),
        })
    }
}

struct NativeSaveGuest(
    NativeBranchControl,
    std::time::Duration,
    #[cfg(feature = "fork-acceptance-fault")] Option<historical_fork_acceptance::PartialStart>,
);

impl NativeSaveGuest {
    fn require_checkpoint_probe(
        &self,
        runtime_id: &sandproof_protocol::ResourceId,
        generation: std::num::NonZeroU64,
    ) -> Result<(), sandproof_controller_service::application::ApplicationError> {
        use sandproof_controller_service::application::ApplicationError;
        use sandproof_host_service::CheckpointGuestPort;
        use serde_json::json;

        let runtime = json!({"runtime_id": runtime_id, "generation": generation});
        let request = serde_json::to_vec(&json!({
            "operation": "checkpoint_probe", "version": 1, "runtime": runtime,
        }))
        .map_err(|_| ApplicationError::Invalid)?;
        let reply = self.capture(&request)?;
        if serde_json::from_slice::<serde_json::Value>(&reply).ok()
            != Some(json!({"version": 1, "runtime": runtime, "status": "available"}))
        {
            return Err(ApplicationError::Conflict);
        }
        Ok(())
    }
}

impl sandproof_host_service::CheckpointGuestPort for NativeSaveGuest {
    type Stream = sandbox_runtime::HotFanoutMaterialStream;

    fn capture(
        &self,
        request: &[u8],
    ) -> Result<Vec<u8>, sandproof_controller_service::application::ApplicationError> {
        use sandproof_controller_service::application::{
            ApplicationError,
            branching::{BranchProviderReply, BranchProviderRequest},
        };
        let BranchProviderReply::Guest(reply) =
            self.0.exchange(BranchProviderRequest::Guest(request))?
        else {
            return Err(ApplicationError::OutcomeUnknown);
        };
        Ok(reply)
    }

    fn capture_diagnostic(
        &self,
        request: &[u8],
    ) -> Result<Vec<u8>, sandproof_controller_service::application::ApplicationError> {
        self.0
            .exchange_checkpoint(request, std::time::Duration::from_secs(1))
    }

    fn open_material(
        &self,
        request: &[u8],
    ) -> Result<(Vec<u8>, Self::Stream), sandproof_controller_service::JournalError> {
        let mut stream = self
            .0
            .open_checkpoint_material(request, self.1)
            .map_err(|_| sandproof_controller_service::JournalError::UnresolvedAction)?;
        let header = stream.reply()?;
        Ok((header, stream))
    }

    fn capture_failure_cleanup(
        &self,
        request: &[u8],
        manifest: &[u8],
    ) -> Result<Vec<u8>, sandproof_controller_service::application::ApplicationError> {
        use sandproof_controller_service::application::ApplicationError;
        use std::io::Write as _;

        let len = u32::try_from(manifest.len())
            .ok()
            .filter(|len| (1..=32_768).contains(len))
            .ok_or(ApplicationError::Invalid)?;
        let mut stream = self.0.open_checkpoint_material(request, self.1)?;
        stream
            .write_all(&len.to_be_bytes())
            .map_err(|_| ApplicationError::OutcomeUnknown)?;
        stream
            .write_all(manifest)
            .map_err(|_| ApplicationError::OutcomeUnknown)?;
        stream.reply().map_err(|_| ApplicationError::OutcomeUnknown)
    }

    fn original_process_exited(
        &self,
        source: &sandproof_controller_service::capture::SourceProcessIdentity,
    ) -> bool {
        use sandproof_controller_service::application::branching::{
            BranchProviderReply, BranchProviderRequest,
        };

        matches!(
            self.0
                .exchange(BranchProviderRequest::ConfirmParentExit(source)),
            Ok(BranchProviderReply::ParentExited)
        )
    }
}

impl sandproof_host_service::HistoricalPrepareGuest for NativeSaveGuest {
    fn exchange(
        &self,
        request: &[u8],
    ) -> Result<Vec<u8>, sandproof_controller_service::JournalError> {
        use sandproof_host_service::CheckpointGuestPort;
        let capture = |value: &[u8]| {
            self.capture(value)
                .map_err(|_| sandproof_controller_service::JournalError::UnresolvedAction)
        };
        #[cfg(feature = "fork-acceptance-fault")]
        if let Some(fault) = &self.2 {
            return fault.exchange(request, capture);
        }
        capture(request)
    }

    fn import(
        &self,
        material: &mut sandproof_controller_service::CheckpointReadMaterial,
        prepare: &serde_json::Value,
    ) -> Result<(), sandproof_controller_service::JournalError> {
        sandproof_host_service::checkpoint_material::send_historical_fork_material(
            material,
            prepare,
            |request| {
                self.0
                    .open_checkpoint_material(request, self.1)
                    .map_err(|_| sandproof_controller_service::JournalError::UnresolvedAction)
            },
            |mut stream| Ok(stream.reply()?),
        )
    }
}
