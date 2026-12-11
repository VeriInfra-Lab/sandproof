use super::{Allocation, CheckpointLedger, Failure, HostDisposition, Progress, Record};
use sandproof_center_core::{CenterState, DecisionError};
use sandproof_controller_service::application::branching::BranchRelayPort;
use sandproof_protocol::{
    checkpoint::{
        TargetExecution, TargetId,
        restore::{RestoreActivationPermit, RestoreActivationReceipt, RestoreRouteIdentity},
    },
    internal::NodeIdentity,
    lifecycle::{
        ContentDigest, LifecycleOperation, OperationKey, SessionId, TerminalLifecycleObservation,
        TerminalStatus,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::num::NonZeroU16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Activation {
    permit: RestoreActivationPermit,
    receipt: Option<RestoreActivationReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    carrier_exit: Option<TerminalLifecycleObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resumed_port_transfer: Option<ContentDigest>,
}

impl Record {
    pub(super) fn restore_carrier_exited(&self) -> bool {
        self.restore_activation
            .as_ref()
            .is_some_and(|claim| claim.carrier_exit.is_some())
    }

    pub(super) fn retired_restore_activation(
        &self,
    ) -> Option<(&RestoreActivationPermit, &TerminalLifecycleObservation)> {
        let claim = self.restore_activation.as_ref()?;
        let terminal = claim.carrier_exit.as_ref()?;
        claim
            .permit
            .dispatch
            .matches_terminal(terminal)
            .then_some((&claim.permit, terminal))
    }

    pub(crate) fn activation_permit(&self) -> Option<&RestoreActivationPermit> {
        self.restore_activation.as_ref().map(|claim| &claim.permit)
    }

    pub(crate) fn holds_restore_port(&self, parent: &SessionId, port: NonZeroU16) -> bool {
        !self.restore_carrier_exited()
            && self.activation_permit().is_some_and(|permit| {
                &permit.dispatch.candidate.session == parent && permit.port == port
            })
            && self
                .restore_activation
                .as_ref()
                .is_some_and(|claim| claim.resumed_port_transfer.is_none())
    }

    pub(crate) fn claim_restore_activation(
        &mut self,
        permit: &RestoreActivationPermit,
    ) -> Result<(), DecisionError> {
        let Progress::Decided { candidates } = &self.progress else {
            return Err(DecisionError::Conflict);
        };
        let [candidate] = candidates.as_slice() else {
            return Err(DecisionError::Conflict);
        };
        if self.restore_activation.is_some()
            || candidate.prepared != permit.prepared
            || candidate.execution != permit.dispatch.candidate
        {
            return Err(DecisionError::Conflict);
        }
        self.restore_activation = Some(Activation {
            permit: permit.clone(),
            receipt: None,
            carrier_exit: None,
            resumed_port_transfer: None,
        });
        Ok(())
    }

    pub(crate) fn published_restore_activation(&self) -> Option<&RestoreActivationReceipt> {
        self.restore_activation.as_ref()?.receipt.as_ref()
    }

    pub(crate) fn publish_restore_activation(
        &mut self,
        receipt: &RestoreActivationReceipt,
        expires: u64,
    ) -> Result<(), DecisionError> {
        let claim = self
            .restore_activation
            .as_mut()
            .ok_or(DecisionError::Conflict)?;
        let Progress::Decided { candidates } = &self.progress else {
            return Err(DecisionError::Conflict);
        };
        if claim.receipt.is_some() || !receipt.matches(&claim.permit) {
            return Err(DecisionError::Conflict);
        }
        self.progress = Progress::Finished {
            disposition: HostDisposition::Activated {
                candidates: candidates.clone(),
                activation: receipt.activated,
            },
            result_expires_at_ms: expires,
        };
        claim.receipt = Some(receipt.clone());
        Ok(())
    }

    pub(super) fn valid_restore_activation(&self) -> bool {
        self.restore_activation.as_ref().is_none_or(|claim| {
            let permit = &claim.permit;
            let dispatch = &permit.dispatch;
            let plan = &self.plan;
            permit.valid() && BranchRelayPort::new(permit.port.get()).is_some()
                && claim.resumed_port_transfer.is_none_or(|digest| {
                    *digest.as_bytes() != [0; 32] && claim.receipt.is_some()
                        && matches!(permit.dispatch.candidate.target, TargetId::Branch { .. })
                        && !self.source_retirement_pending() && !self.reader_held()
                })
                && dispatch.operation == plan.operation && dispatch.request == plan.request
                && dispatch.carrier.node == plan.host
                && Some(dispatch.carrier.accepted_version) == plan.lifecycle_version
                && dispatch.source_route == plan.source_route
                && dispatch.template_revision == plan.template_revision
                && Some(dispatch.manifest) == plan.input_manifest && Some(dispatch.adoption) == plan.input_adoption
                && super::restore::prepare_digest(plan) == Ok(dispatch.original_prepare)
                && matches!(&plan.allocation, Allocation::Restore { execution } if *execution == dispatch.candidate)
                && match (&claim.receipt, &claim.carrier_exit, &self.progress) {
                    (None, None, Progress::Decided { candidates }) => candidates.as_slice().first()
                        .is_some_and(|candidate| candidates.len() == 1 && candidate.prepared == permit.prepared),
                    (Some(receipt), None, Progress::Finished { disposition: HostDisposition::Activated { candidates, activation }, .. }) => {
                        receipt.matches(permit) && *activation == receipt.activated && candidates.as_slice().first()
                            .is_some_and(|candidate| candidates.len() == 1 && candidate.prepared == permit.prepared)
                    }
                    (None, Some(exit), Progress::Finished { disposition: HostDisposition::Cleaned { reason: Failure::TargetEnded, evidence }, .. }) => {
                        matches_carrier_exit(permit, exit) && carrier_exit_digest(permit, exit) == Ok(*evidence)
                    }
                    _ => false,
                }
        })
    }

    fn settle_carrier_exit(
        &mut self,
        terminal: &TerminalLifecycleObservation,
        incarnation: sandproof_protocol::lifecycle::IncarnationId,
        expires: u64,
    ) -> Result<bool, DecisionError> {
        if !self.decided() {
            return Ok(false);
        }
        let Some(claim) = &mut self.restore_activation else {
            return Ok(false);
        };
        if claim.permit.dispatch.carrier.incarnation != incarnation
            || !matches_carrier_exit(&claim.permit, terminal)
        {
            return Ok(false);
        }
        let evidence = carrier_exit_digest(&claim.permit, terminal)?;
        claim.carrier_exit = Some(terminal.clone());
        self.progress = Progress::Finished {
            disposition: HostDisposition::Cleaned {
                reason: Failure::TargetEnded,
                evidence,
            },
            result_expires_at_ms: expires,
        };
        Ok(true)
    }
}

fn matches_carrier_exit(
    permit: &RestoreActivationPermit,
    terminal: &TerminalLifecycleObservation,
) -> bool {
    let carrier = &permit.dispatch.carrier;
    let binding = &terminal.request.request.binding;
    terminal.status == TerminalStatus::Cleaned
        && terminal.matches_request(&terminal.request)
        && terminal.request.center == carrier.center
        && binding.node == carrier.node
        && binding.session == carrier.session
        && binding.key.owner == permit.dispatch.operation.owner
        && binding.key.deployment == permit.dispatch.operation.deployment
        && terminal.request.accepted_version > carrier.accepted_version
}

fn carrier_exit_digest(
    permit: &RestoreActivationPermit,
    terminal: &TerminalLifecycleObservation,
) -> Result<ContentDigest, DecisionError> {
    let bytes = serde_json::to_vec(&(permit, terminal)).map_err(|_| DecisionError::Invalid)?;
    Ok(ContentDigest::from_sha256(Sha256::digest(bytes).into()))
}

impl CheckpointLedger {
    pub(crate) fn settle_restore_carrier_exit(
        &mut self,
        center: &CenterState,
        terminal: &TerminalLifecycleObservation,
        now_ms: u64,
    ) -> Result<bool, DecisionError> {
        let binding = &terminal.request.request.binding;
        let Some(carrier) = center.lifecycle_session(&binding.key.owner, &binding.session) else {
            return Ok(false);
        };
        if carrier
            .operations()
            .last()
            .and_then(sandproof_center_core::LifecycleOperationRecord::terminal)
            != Some(terminal)
        {
            return Ok(false);
        }
        let Some(origin) = carrier.current_execution_origin() else {
            return Ok(false);
        };
        let (LifecycleOperation::Create {
            target_incarnation: incarnation,
            ..
        }
        | LifecycleOperation::Resume {
            target_incarnation: incarnation,
            ..
        }) = origin.request.operation
        else {
            return Err(DecisionError::Invalid);
        };
        let expires = now_ms.saturating_add(self.limits().result_retention_ms);
        let mut settled = false;
        for row in &mut self.records {
            settled |= row.settle_carrier_exit(terminal, incarnation, expires)?;
        }
        Ok(settled)
    }

    /// Snapshot the prior published route only after its old writer was retired.
    pub(crate) fn released_branch_source_route(
        &self,
        operation: &OperationKey,
        source: &TargetExecution,
        host: &NodeIdentity,
    ) -> Option<RestoreRouteIdentity> {
        let mut matching = self.records.iter().filter_map(|row| {
            let receipt = row.published_restore_activation()?;
            let dispatch = &receipt.permit.dispatch;
            let route = RestoreRouteIdentity {
                operation: dispatch.operation.clone(),
                execution: dispatch.candidate.clone(),
                port: receipt.permit.port,
                listener: receipt.listener,
            };
            (row.source_release
                .as_ref()
                .is_some_and(|release| row.valid_source_release(release))
                && dispatch.carrier.node == *host
                && route.matches_branch_source(source, operation))
            .then_some(route)
        });
        let original = matching.next()?;
        matching.next().is_none().then_some(original)
    }

    /// Resolve the actual published member, including settlement of both
    /// its prior execution and its material reader, before whole-VM capture.
    pub(crate) fn frozen_branch_route(
        &self,
        selector: &sandproof_controller_service::application::branching::BranchAccessSelector,
        host: &NodeIdentity,
        resumed: Option<&RestoreRouteIdentity>,
    ) -> Result<Option<RestoreRouteIdentity>, DecisionError> {
        let mut source = TargetExecution {
            session: selector.batch.parent.clone(),
            incarnation: selector.batch.incarnation,
            target: TargetId::Branch {
                branch: selector.branch.clone(),
            },
            generation: std::num::NonZeroU64::MIN,
        };
        source.generation = self
            .execution_generation(&selector.operation.owner, &source)
            .try_into()
            .map_err(|_| DecisionError::Conflict)?;
        if let Some(resumed) = resumed {
            if source.generation < resumed.execution.generation {
                return Ok(Some(resumed.clone()));
            }
            if source.generation == resumed.execution.generation {
                return Err(DecisionError::Conflict);
            }
        }
        if source.generation == std::num::NonZeroU64::MIN {
            return Ok(None);
        }
        let route = self
            .released_branch_source_route(&selector.operation, &source, host)
            .ok_or(DecisionError::Conflict)?;
        let record = self.find(&route.operation).ok_or(DecisionError::Conflict)?;
        if record.reader_held() {
            return Err(DecisionError::Conflict);
        }
        Ok(Some(route))
    }

    /// Transfer the old permit's port hold to the confirmed batch publication.
    /// The activation receipt and public result still identify the original Restore.
    pub(crate) fn transfer_resumed_branch_port(
        &mut self,
        route: &RestoreRouteIdentity,
        publication: ContentDigest,
    ) -> Result<(), DecisionError> {
        let row = self
            .find_mut(&route.operation)
            .ok_or(DecisionError::Conflict)?;
        if row.source_retirement_pending() || row.reader_held() {
            return Err(DecisionError::Conflict);
        }
        let claim = row
            .restore_activation
            .as_mut()
            .ok_or(DecisionError::Conflict)?;
        let receipt = claim.receipt.as_ref().ok_or(DecisionError::Conflict)?;
        let original = &receipt.permit.dispatch.candidate;
        if receipt.permit.port != route.port
            || original.session != route.execution.session
            || original.target != route.execution.target
            || original.generation != route.execution.generation
            || !matches!(original.target, TargetId::Branch { .. })
        {
            return Err(DecisionError::Conflict);
        }
        if claim.resumed_port_transfer.is_none() {
            if *original != route.execution || receipt.listener != route.listener {
                return Err(DecisionError::Conflict);
            }
            claim.resumed_port_transfer = Some(publication);
        }
        Ok(())
    }

    pub(crate) fn restored_routes(&self, center: &CenterState) -> Vec<RestoreRouteIdentity> {
        self.records
            .iter()
            .filter_map(|row| {
                let claim = row.restore_activation.as_ref()?;
                if claim.resumed_port_transfer.is_some() {
                    return None;
                }
                let receipt = claim.receipt.as_ref()?;
                let dispatch = &receipt.permit.dispatch;
                let execution = &dispatch.candidate;
                let carrier =
                    center.lifecycle_session(&dispatch.operation.owner, &execution.session)?;
                let origin = carrier.current_execution_origin()?;
                (self.execution_generation(&dispatch.operation.owner, execution)
                    == execution.generation.get()
                    && origin.request.binding.node == dispatch.carrier.node)
                    .then(|| RestoreRouteIdentity {
                        operation: dispatch.operation.clone(),
                        execution: execution.clone(),
                        port: receipt.permit.port,
                        listener: receipt.listener,
                    })
            })
            .collect()
    }
}
