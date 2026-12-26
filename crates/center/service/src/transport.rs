//! Registered mTLS network adapter. Public strings never choose destinations.
use crate::HostPort;
use sandproof_api::PortError;
use sandproof_internal::InternalClient;
use sandproof_protocol::internal::NodeIdentity;
use std::{collections::BTreeSet, time::Duration};
use tokio::runtime::Handle;

#[derive(Clone)]
pub struct RegisteredHost {
    pub identity: NodeIdentity,
    pub client: InternalClient,
}
#[derive(Clone)]
pub struct RegisteredHosts {
    hosts: Vec<RegisteredHost>,
    pub(crate) runtime: Handle,
}
impl RegisteredHosts {
    /// Send one original checkpoint work call to its registered host.
    ///
    /// # Errors
    /// A failed call is an unknown result. The authority may read the same
    /// immutable plan; this adapter never retries Prepare.
    pub async fn checkpoint_preparation(
        &self,
        call: &sandproof_internal::checkpoint_preparation::PreparationCall,
    ) -> Result<sandproof_internal::checkpoint_preparation::PreparationReply, PortError> {
        self.client(&call.plan.carrier.node)?
            .checkpoint_preparation(call)
            .await
            .map_err(|_| PortError::OutcomeUnknown)
    }

    /// Protected candidate preparation, never a public address/URL selector.
    /// # Errors
    /// Unknown results remain replayable for the SAME immutable cache request.
    pub fn cache_template(
        &self,
        request: &sandproof_internal::cache::CacheRequest,
        deadline: Duration,
    ) -> Result<sandproof_internal::cache::CacheAvailability, PortError> {
        let client = self.client(&request.node)?;
        self.runtime.block_on(async {
            tokio::time::timeout(deadline, client.cache_template(request))
                .await
                .map_err(|_| PortError::OutcomeUnknown)?
                .map_err(|_| PortError::OutcomeUnknown)
        })
    }
    /// # Errors
    /// Refuses unbounded, duplicate or cross-deployment registration.
    pub fn new(hosts: Vec<RegisteredHost>, runtime: Handle) -> Result<Self, PortError> {
        let Some(first) = hosts.first() else {
            return Err(PortError::Invalid);
        };
        if hosts.len() > 256
            || hosts
                .iter()
                .any(|host| host.identity != *host.client.node_identity())
            || hosts
                .iter()
                .any(|host| host.identity.deployment_id != first.identity.deployment_id)
            || hosts
                .iter()
                .map(|host| host.identity.node_id.as_str())
                .collect::<BTreeSet<_>>()
                .len()
                != hosts.len()
        {
            return Err(PortError::Invalid);
        }
        Ok(Self { hosts, runtime })
    }
    pub(crate) fn client(&self, node: &NodeIdentity) -> Result<InternalClient, PortError> {
        self.hosts
            .iter()
            .find(|host| host.identity == *node)
            .map(|host| host.client.clone())
            .ok_or(PortError::Busy)
    }
    /// Registered read-only physical status, sharing the existing client budget.
    /// # Errors
    /// Unknown transport is not evidence of resource absence or VM termination.
    pub async fn status(
        &self,
        node: &NodeIdentity,
    ) -> Result<sandproof_internal::status::HostStatus, PortError> {
        self.client(node)?
            .status()
            .await
            .map_err(|_| PortError::Busy)
    }
}
impl HostPort for RegisteredHosts {
    fn frozen_lifecycle(
        &self,
        call: &sandproof_internal::frozen_lifecycle::FrozenLifecycleCall,
        deadline: Duration,
    ) -> Result<sandproof_internal::frozen_lifecycle::FrozenLifecycleReply, PortError> {
        let client = self.client(&call.intent().request.binding.node)?;
        self.runtime.block_on(async {
            tokio::time::timeout(deadline, client.frozen_lifecycle(call))
                .await
                .map_err(|_| PortError::OutcomeUnknown)?
                .map_err(|_| PortError::OutcomeUnknown)
        })
    }

    fn branch_resume_cleanup(
        &self,
        work: &sandproof_controller_service::application::branching::BranchResumeCleanup,
        deadline: Duration,
    ) -> Result<
        Option<sandproof_controller_service::application::branching::BranchResumeCleanupReceipt>,
        PortError,
    > {
        let client = self.client(&work.resume.request.binding.node)?;
        self.runtime.block_on(async {
            tokio::time::timeout(deadline, client.branch_resume_cleanup(work))
                .await
                .map_err(|_| PortError::OutcomeUnknown)?
                .map_err(|_| PortError::OutcomeUnknown)
        })
    }

    fn confirm_lifecycle_renewal(
        &self,
        result: &sandproof_protocol::lifecycle::RenewalConfirmation,
        deadline: Duration,
    ) -> Result<sandproof_protocol::lifecycle::ConfirmedRenewal, PortError> {
        let client = self.client(&result.request.request.binding.node)?;
        self.runtime.block_on(async {
            tokio::time::timeout(deadline, client.confirm_lifecycle_renewal(result))
                .await
                .map_err(|_| PortError::OutcomeUnknown)?
                .map_err(|_| PortError::OutcomeUnknown)
        })
    }
    fn confirm_lifecycle_terminal(
        &self,
        result: &sandproof_protocol::lifecycle::TerminalLifecycleObservation,
        deadline: Duration,
    ) -> Result<sandproof_protocol::lifecycle::ConfirmedLifecycleResult, PortError> {
        let client = self.client(&result.request.request.binding.node)?;
        self.runtime.block_on(async {
            tokio::time::timeout(deadline, client.confirm_lifecycle_terminal(result))
                .await
                .map_err(|_| PortError::OutcomeUnknown)?
                .map_err(|_| PortError::OutcomeUnknown)
        })
    }
    fn close_lifecycle_window(
        &self,
        request: &sandproof_protocol::lifecycle::LifecycleWindowClose,
        deadline: Duration,
    ) -> Result<sandproof_protocol::lifecycle::ClosedLifecycleWindow, PortError> {
        let client = self.client(&request.terminal.request.request.binding.node)?;
        self.runtime.block_on(async {
            tokio::time::timeout(deadline, client.close_lifecycle_window(request))
                .await
                .map_err(|_| PortError::OutcomeUnknown)?
                .map_err(|_| PortError::OutcomeUnknown)
        })
    }
    fn observe_lifecycle_unload(
        &self,
        intent: &sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        deadline: Duration,
    ) -> Result<sandproof_protocol::lifecycle::UnloadObservation, PortError> {
        let client = self.client(&intent.request.binding.node)?;
        self.runtime.block_on(async {
            tokio::time::timeout(deadline, client.observe_lifecycle_unload(intent))
                .await
                .map_err(|_| PortError::OutcomeUnknown)?
                .map_err(|_| PortError::OutcomeUnknown)
        })
    }
    fn observe_lifecycle_terminal(
        &self,
        intent: &sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        deadline: Duration,
    ) -> Result<sandproof_protocol::lifecycle::TerminalLifecycleObservation, PortError> {
        let client = self.client(&intent.request.binding.node)?;
        self.runtime.block_on(async {
            tokio::time::timeout(deadline, client.observe_lifecycle_terminal(intent))
                .await
                .map_err(|_| PortError::OutcomeUnknown)?
                .map_err(|_| PortError::OutcomeUnknown)
        })
    }
    fn observe_lifecycle_create(
        &self,
        intent: &sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        deadline: Duration,
    ) -> Result<sandproof_protocol::lifecycle::CreateObservation, PortError> {
        let client = self.client(&intent.request.binding.node)?;
        self.runtime.block_on(async {
            tokio::time::timeout(deadline, client.observe_lifecycle_create(intent))
                .await
                .map_err(|_| {
                    crate::application::diagnostics::emit(
                        crate::application::diagnostics::Stage::CreateObservationDeadline,
                        crate::application::diagnostics::Failure::Port(PortError::Busy),
                    );
                    PortError::Busy
                })?
                .map_err(|error| {
                    crate::application::diagnostics::emit(
                        crate::application::diagnostics::Stage::CreateObservationTransport,
                        crate::application::diagnostics::Failure::Transport(error),
                    );
                    PortError::Busy
                })
        })
    }
    fn observe_checkpoint_create(
        &self,
        original: &sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        selected: &sandproof_protocol::checkpoint::restore::RestoreRouteIdentity,
        deadline: Duration,
    ) -> Result<sandproof_protocol::lifecycle::CreateObservation, PortError> {
        let client = self.client(&original.request.binding.node)?;
        self.runtime.block_on(async {
            tokio::time::timeout(
                deadline,
                client.observe_checkpoint_create(original, selected),
            )
            .await
            .map_err(|_| PortError::Busy)?
            .map_err(|_| PortError::Busy)
        })
    }
    fn observe_lifecycle_resume(
        &self,
        intent: &sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        deadline: Duration,
    ) -> Result<sandproof_protocol::lifecycle::ResumeObservation, PortError> {
        let client = self.client(&intent.request.binding.node)?;
        self.runtime.block_on(async {
            tokio::time::timeout(deadline, client.observe_lifecycle_resume(intent))
                .await
                .map_err(|_| {
                    crate::application::diagnostics::emit(
                        crate::application::diagnostics::Stage::ResumeObservationDeadline,
                        crate::application::diagnostics::Failure::Port(PortError::Busy),
                    );
                    PortError::Busy
                })?
                .map_err(|error| {
                    crate::application::diagnostics::emit(
                        crate::application::diagnostics::Stage::ResumeObservationTransport,
                        crate::application::diagnostics::Failure::Transport(error),
                    );
                    PortError::Busy
                })
        })
    }
    fn record_lifecycle(
        &self,
        intent: &sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        deadline: Duration,
    ) -> Result<sandproof_protocol::lifecycle::RecordedLifecycleIntent, PortError> {
        let client = self.client(&intent.request.binding.node)?;
        self.runtime.block_on(async {
            tokio::time::timeout(deadline, client.record_lifecycle(intent))
                .await
                .map_err(|_| PortError::OutcomeUnknown)?
                .map_err(|_| PortError::OutcomeUnknown)
        })
    }

    fn promote_lifecycle(
        &self,
        call: &sandproof_internal::promote::HostPromoteCall,
        deadline: Duration,
    ) -> Result<sandproof_internal::promote::HostPromoteReply, PortError> {
        let client = self.client(&call.node)?;
        self.runtime.block_on(async {
            tokio::time::timeout(deadline, client.promote_lifecycle(call))
                .await
                .map_err(|_| PortError::OutcomeUnknown)?
                .map_err(|error| match error {
                    sandproof_internal::TransportError::Overloaded => PortError::Busy,
                    _ => PortError::OutcomeUnknown,
                })
        })
    }

    fn query_promote(
        &self,
        query: &sandproof_internal::promote::HostPromoteQuery,
        deadline: Duration,
    ) -> Result<sandproof_internal::promote::HostPromoteReply, PortError> {
        let client = self.client(&query.node)?;
        self.runtime.block_on(async {
            tokio::time::timeout(deadline, client.query_promote(query))
                .await
                .map_err(|_| PortError::Busy)?
                .map_err(|_| PortError::Busy)
        })
    }
}

impl crate::CheckpointSaveHost for RegisteredHosts {
    fn send_save(
        &self,
        request: &sandproof_protocol::checkpoint::host::SaveDispatch,
    ) -> Result<Option<sandproof_protocol::checkpoint::host::SaveAdoption>, PortError> {
        self.call_checkpoint_save(request, false)
    }

    fn observe_save(
        &self,
        request: &sandproof_protocol::checkpoint::host::SaveDispatch,
    ) -> Result<Option<sandproof_protocol::checkpoint::host::SaveAdoption>, PortError> {
        self.call_checkpoint_save(request, true)
    }

    fn save_outcome(
        &self,
        request: &sandproof_protocol::checkpoint::host::SaveDispatch,
        initial: bool,
    ) -> Result<Option<sandproof_protocol::checkpoint::host::SaveOutcome>, PortError> {
        let client = self.client(&request.intent.node)?;
        self.runtime
            .block_on(client.checkpoint_save_outcome(
                &sandproof_protocol::checkpoint::host::SaveCall {
                    dispatch: request.clone(),
                    observe: !initial,
                },
            ))
            .map_err(|_| PortError::OutcomeUnknown)
    }
}

impl RegisteredHosts {
    fn call_checkpoint_save(
        &self,
        request: &sandproof_protocol::checkpoint::host::SaveDispatch,
        observe: bool,
    ) -> Result<Option<sandproof_protocol::checkpoint::host::SaveAdoption>, PortError> {
        let client = self.client(&request.intent.node)?;
        self.runtime
            .block_on(
                client.checkpoint_save(&sandproof_protocol::checkpoint::host::SaveCall {
                    dispatch: request.clone(),
                    observe,
                }),
            )
            .map_err(|_| PortError::OutcomeUnknown)
    }
}

impl crate::checkpoint::CheckpointRestoreHost for RegisteredHosts {
    fn restore_activation(
        &self,
        permit: &sandproof_protocol::checkpoint::restore::RestoreActivationPermit,
        poll: sandproof_protocol::checkpoint::restore::RestorePoll,
    ) -> Result<Option<sandproof_protocol::checkpoint::restore::RestoreActivationReceipt>, PortError>
    {
        use sandproof_internal::checkpoint_restore::{
            RestoreActivationAction, RestoreActivationCall,
        };
        use sandproof_protocol::checkpoint::restore::RestorePoll;
        let client = self.client(&permit.dispatch.carrier.node)?;
        let action = match poll {
            RestorePoll::Start => RestoreActivationAction::Activate,
            RestorePoll::Observe => RestoreActivationAction::Observe,
        };
        self.runtime
            .block_on(
                client.checkpoint_restore_activation(&RestoreActivationCall {
                    permit: permit.clone(),
                    action,
                }),
            )
            .map_err(|_| PortError::OutcomeUnknown)
    }
    fn restore_ended_before_prepare(
        &self,
        dispatch: &sandproof_protocol::checkpoint::restore::RestoreDispatch,
    ) -> Result<Option<sandproof_protocol::checkpoint::restore::RestorePreparationReceipt>, PortError>
    {
        use sandproof_internal::checkpoint_restore::{
            RestorePreparationAction, RestorePreparationCall,
        };
        let client = self.client(&dispatch.carrier.node)?;
        self.runtime
            .block_on(client.checkpoint_restore(&RestorePreparationCall {
                dispatch: dispatch.clone(),
                action: RestorePreparationAction::ObserveEndedBeforePrepare,
            }))
            .map_err(|_| PortError::OutcomeUnknown)
    }

    fn finish_fenced_restore_after_terminal(
        &self,
        dispatch: &sandproof_protocol::checkpoint::restore::RestoreDispatch,
        terminal: &sandproof_protocol::lifecycle::TerminalLifecycleObservation,
    ) -> Result<Option<sandproof_protocol::checkpoint::restore::RestorePreparationReceipt>, PortError>
    {
        use sandproof_internal::checkpoint_restore::{
            RestorePreparationAction, RestorePreparationCall,
        };
        let client = self.client(&dispatch.carrier.node)?;
        self.runtime
            .block_on(client.checkpoint_restore(&RestorePreparationCall {
                dispatch: dispatch.clone(),
                action: RestorePreparationAction::FinishFencedAfterTerminal {
                    terminal: Box::new(terminal.clone()),
                },
            }))
            .map_err(|_| PortError::OutcomeUnknown)
    }

    fn finish_dispatched_restore_after_terminal(
        &self,
        dispatch: &sandproof_protocol::checkpoint::restore::RestoreDispatch,
        terminal: &sandproof_protocol::lifecycle::TerminalLifecycleObservation,
        expected_prepared: Option<sandproof_protocol::lifecycle::ContentDigest>,
    ) -> Result<Option<sandproof_protocol::checkpoint::restore::RestorePreparationReceipt>, PortError>
    {
        use sandproof_internal::checkpoint_restore::{
            RestorePreparationAction, RestorePreparationCall,
        };
        let client = self.client(&dispatch.carrier.node)?;
        self.runtime
            .block_on(client.checkpoint_restore(&RestorePreparationCall {
                dispatch: dispatch.clone(),
                action: RestorePreparationAction::FinishDispatchedAfterTerminal {
                    terminal: Box::new(terminal.clone()),
                    expected_prepared,
                },
            }))
            .map_err(|_| PortError::OutcomeUnknown)
    }

    fn restore_preparation(
        &self,
        dispatch: &sandproof_protocol::checkpoint::restore::RestoreDispatch,
        poll: sandproof_protocol::checkpoint::restore::RestorePoll,
    ) -> Result<Option<sandproof_protocol::checkpoint::restore::RestorePreparationReceipt>, PortError>
    {
        use sandproof_internal::checkpoint_restore::{
            RestorePreparationAction, RestorePreparationCall,
        };
        use sandproof_protocol::checkpoint::restore::RestorePoll;
        let client = self.client(&dispatch.carrier.node)?;
        let action = match poll {
            RestorePoll::Start => RestorePreparationAction::Prepare,
            RestorePoll::Observe => RestorePreparationAction::Observe,
        };
        self.runtime
            .block_on(client.checkpoint_restore(&RestorePreparationCall {
                dispatch: dispatch.clone(),
                action,
            }))
            .map_err(|_| PortError::OutcomeUnknown)
    }
}
