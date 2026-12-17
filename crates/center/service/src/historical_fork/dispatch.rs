//! Advance the exact Redis plan through an authenticated host adapter.
use crate::{
    CenterApplication, HostPort, RegisteredHosts, TemplateProvider,
    business::{HistoricalForkObservation, SharedBusinessAuthority},
    checkpoint::{
        Allocation, CandidateEvidence, CheckpointPlan, ForkRouteRegistration, WorkPosition,
    },
};
use sandproof_api::PortError;
use sandproof_protocol::{
    checkpoint::{Action, ForkSource, host::ForkReadIntent},
    internal::NodeIdentity,
    lifecycle::{LifecycleAccessIdentity, OperationKey},
};

pub struct HistoricalHostReceipt {
    pub authenticated_node: NodeIdentity,
    pub original: CheckpointPlan,
    pub observation: HistoricalForkObservation,
    pub reader: Option<sandproof_controller_service::CheckpointMaterialReaderReleased>,
}

pub enum HistoricalHostWork<'a> {
    Prepare(&'a ForkReadIntent),
    Observe(&'a ForkReadIntent),
    Activate(&'a ForkReadIntent, &'a [CandidateEvidence]),
    Discard(&'a ForkReadIntent),
}

/// The implementation selects the registered endpoint and verifies its
/// authenticated identity, native carrier, and protected local journal.
/// Activate and Discard reconcile one original host plan idempotently.
pub trait HistoricalForkHost {
    /// # Errors
    /// An unknown transport or journal result keeps the original responsibility.
    fn drive_fork(
        &self,
        original: &CheckpointPlan,
        work: HistoricalHostWork<'_>,
    ) -> Result<Option<HistoricalHostReceipt>, PortError>;
}

impl<H: HostPort, T: TemplateProvider> CenterApplication<SharedBusinessAuthority, H, T> {
    /// Drive one persisted fork. The preparation permission from Redis is
    /// consumed at most once. Uncertain sends are followed by observation.
    ///
    /// # Errors
    /// Unknown or conflicting evidence cannot publish or release a batch.
    pub fn drive_historical_fork(
        &self,
        operation: &OperationKey,
        host: &impl HistoricalForkHost,
    ) -> Result<(), PortError> {
        let authority = self
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .clone();
        let now = self.now()?;
        let (plan, initial) = match authority.claim_historical_fork_dispatch(operation, now) {
            Ok(plan) => (plan, true),
            Err(PortError::Conflict) => (authority.historical_fork_plan(operation)?, false),
            Err(error) => return Err(error),
        };
        let current = authority.checkpoint_work(&plan.host, operation)?;
        if current.plan != plan {
            return Err(PortError::Conflict);
        }
        if !current.material_reader_held {
            return Ok(());
        }
        let claim = || read_intent(&plan, authority.historical_fork_destination(&plan, now)?);
        let material;
        let work = match &current.position {
            WorkPosition::Claimed if initial => {
                material = claim()?;
                HistoricalHostWork::Prepare(&material)
            }
            WorkPosition::Claimed => {
                material = claim()?;
                HistoricalHostWork::Observe(&material)
            }
            WorkPosition::Selected { candidates } => {
                material = claim()?;
                HistoricalHostWork::Activate(&material, candidates)
            }
            WorkPosition::CleaningUp { .. } => {
                material = claim()?;
                HistoricalHostWork::Discard(&material)
            }
            WorkPosition::Queued | WorkPosition::Completed { .. } => return Ok(()),
        };
        let Some(reply) = host.drive_fork(&plan, work)? else {
            return Ok(());
        };
        settle_reply(&authority, &plan, &reply, self.now()?)
    }
}

fn settle_reply(
    authority: &SharedBusinessAuthority,
    plan: &CheckpointPlan,
    reply: &HistoricalHostReceipt,
    now: u64,
) -> Result<(), PortError> {
    if reply.original != *plan {
        return Err(PortError::Conflict);
    }
    authority.observe_historical_fork_with_reader(
        &reply.authenticated_node,
        plan,
        &reply.observation,
        reply.reader.as_ref(),
        now,
    )
}

fn read_intent(
    plan: &CheckpointPlan,
    destination: LifecycleAccessIdentity,
) -> Result<ForkReadIntent, PortError> {
    let history = plan.historical.as_ref().ok_or(PortError::Invalid)?;
    let Action::Fork {
        source: ForkSource::Checkpoint { checkpoint },
        ..
    } = &plan.request.action
    else {
        return Err(PortError::Invalid);
    };
    Ok(ForkReadIntent {
        destination,
        reader: plan.operation.clone(),
        checkpoint: checkpoint.clone(),
        captured: history.captured.clone(),
        node: plan.host.clone(),
        template_revision: plan.template_revision.clone(),
        scope: history.scope.clone(),
        manifest: plan.input_manifest.ok_or(PortError::Invalid)?,
        adoption: plan.input_adoption.ok_or(PortError::Invalid)?,
    })
}

impl HistoricalForkHost for RegisteredHosts {
    #[allow(
        clippy::too_many_lines,
        reason = "bind each registered action to its exact reply and ordered center evidence"
    )]
    fn drive_fork(
        &self,
        original: &CheckpointPlan,
        work: HistoricalHostWork<'_>,
    ) -> Result<Option<HistoricalHostReceipt>, PortError> {
        use sandproof_controller_service::application::branching::{
            BranchControlAction, BranchControlRequest, BranchStartFailure,
            historical::{
                HistoricalPrepareCall, HistoricalPrepareResult, historical_guest_reply_digest,
            },
        };

        let Allocation::Fork { placement } = &original.allocation else {
            return Err(PortError::Invalid);
        };
        let (material, action, selected) = match work {
            HistoricalHostWork::Prepare(material) => {
                (material, BranchControlAction::Start {}, &[][..])
            }
            HistoricalHostWork::Observe(material) => {
                (material, BranchControlAction::Observe {}, &[][..])
            }
            HistoricalHostWork::Discard(material) => (
                material,
                BranchControlAction::Release { branch: None },
                &[][..],
            ),
            HistoricalHostWork::Activate(material, selected) => {
                (material, BranchControlAction::Start {}, selected)
            }
        };
        let client = self.client(&original.host)?;
        let call = HistoricalPrepareCall {
            branches: BranchControlRequest {
                parent: material.destination.clone(),
                operation: original.operation.clone(),
                batch: placement.batch.clone(),
                targets: placement.targets.clone(),
                action: action.clone(),
            },
            material: material.clone(),
            original_prepare: historical_guest_reply_digest(
                &serde_json::to_vec(original).map_err(|_| PortError::Invalid)?,
            ),
            selected: selected
                .iter()
                .map(|candidate| candidate.prepared)
                .collect(),
        };
        let result = self
            .runtime
            .block_on(client.historical_prepare(&call))
            .map_err(|_| PortError::OutcomeUnknown)?
            .result;
        let mut reader = None;
        let observation = match (action, result) {
            (_, HistoricalPrepareResult::Pending {}) => return Ok(None),
            (
                BranchControlAction::Start {} | BranchControlAction::Observe {},
                HistoricalPrepareResult::Prepared { receipts },
            ) => HistoricalForkObservation::Prepared(
                placement
                    .branches
                    .iter()
                    .zip(&placement.targets)
                    .zip(receipts)
                    .map(|((execution, endpoint), prepared)| CandidateEvidence {
                        execution: execution.clone(),
                        port: Some(endpoint.port),
                        prepared,
                    })
                    .collect(),
            ),
            (
                BranchControlAction::Start {},
                HistoricalPrepareResult::Routed {
                    registrations,
                    reader: closed,
                },
            ) if registrations.len() == selected.len() => {
                reader = Some(closed);
                HistoricalForkObservation::Routed(
                    selected
                        .iter()
                        .cloned()
                        .zip(registrations)
                        .map(|(candidate, registration)| ForkRouteRegistration {
                            candidate,
                            registration,
                        })
                        .collect(),
                )
            }
            (
                BranchControlAction::Start {} | BranchControlAction::Observe {},
                HistoricalPrepareResult::MaterialCorrupt { receipt },
            ) if selected.is_empty() => {
                // The registered client has matched the receipt and full echoed call.
                let bytes = serde_json::to_vec(&receipt).map_err(|_| PortError::OutcomeUnknown)?;
                HistoricalForkObservation::MaterialCorrupt {
                    evidence: historical_guest_reply_digest(&bytes),
                }
            }
            (
                BranchControlAction::Start {} | BranchControlAction::Observe {},
                HistoricalPrepareResult::Unavailable { ordinal, receipt },
            ) => HistoricalForkObservation::Failed {
                ordinal,
                reason: BranchStartFailure::GuestSetupFailed,
                evidence: receipt,
            },
            (
                BranchControlAction::Release { branch: None },
                HistoricalPrepareResult::Discarded {
                    receipts,
                    reader: closed,
                },
            ) => {
                reader = Some(closed);
                HistoricalForkObservation::Cleaned(
                    super::guest::GuestForkCleanup::registered_discard(original, &receipts)
                        .ok_or(PortError::Conflict)?,
                )
            }
            _ => return Err(PortError::Conflict),
        };
        Ok(Some(HistoricalHostReceipt {
            authenticated_node: original.host.clone(),
            original: original.clone(),
            observation,
            reader,
        }))
    }
}
