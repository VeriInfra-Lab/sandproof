//! Bind historical material and existing lifecycle and branch reservations in one CAS.
use super::{
    Envelope, SharedBusinessAuthority,
    branching::{branch_plan, live_branch_incarnation, map_error},
    checkpoint::{key, require_fork_carrier},
    to_authority,
};
use crate::{
    application::authority_error,
    checkpoint::{
        Allocation, CandidateEvidence, CheckpointPlan, CheckpointReceipt, ForkRouteRegistration,
        HistoricalAllocation, HostDisposition, WorkPosition,
    },
    historical_fork::{
        AdmissionDecision, ForkAdmission, ForkEnvironment, ForkExecution, ForkPlacement,
        ForkRequest, OriginalParent, ParentHolds, PublishedSource, can_reclaim_parent, plan_fork,
    },
};
use sandproof_api::PortError;
use sandproof_center_core::{DecisionError, LifecycleSubmission, SessionPhase};
use sandproof_center_store::authority::AuthorityState;
use sandproof_controller_service::application::branching::{
    BranchStartFailure, PublicBranchBatchRequest, historical::historical_guest_reply_digest,
};
use sandproof_protocol::{
    ResourceId, TenantId,
    checkpoint::{Acceptance, Action, Failure, ForkSource, Request, TargetExecution, TargetId},
    internal::NodeIdentity,
    lifecycle::{
        ContentDigest, CreateParameters, LifecycleAccessIdentity, LifecycleOperation, OperationKey,
    },
};

/// Only a protected provisioner supplies the VM shape, template and trust
/// domain. The public checkpoint request has no fields for these inputs.
pub struct HistoricalForkProvision {
    pub batch: ResourceId,
    pub trust_domain: ResourceId,
    pub cold_create: Option<CreateParameters>,
    pub retained_cold_creates: Vec<CreateParameters>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoricalForkObservation {
    Prepared(Vec<CandidateEvidence>),
    Routed(Vec<ForkRouteRegistration>),
    Failed {
        ordinal: usize,
        reason: BranchStartFailure,
        evidence: ContentDigest,
    },
    MaterialCorrupt {
        evidence: ContentDigest,
    },
    Cleaned(crate::historical_fork::guest::GuestForkCleanup),
}

impl SharedBusinessAuthority {
    pub(crate) fn historical_fork_plan(
        &self,
        operation: &OperationKey,
    ) -> Result<CheckpointPlan, PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let current = authority.snapshot_envelope().map_err(authority_error)?;
        current
            .metadata
            .checkpoints
            .as_ref()
            .and_then(|ledger| ledger.find(operation))
            .map(crate::checkpoint::Record::plan)
            .filter(|plan| plan.historical.is_some())
            .cloned()
            .ok_or(PortError::NotFound)
    }

    pub(crate) fn historical_fork_destination(
        &self,
        plan: &CheckpointPlan,
        now_ms: u64,
    ) -> Result<LifecycleAccessIdentity, PortError> {
        let history = plan.historical.as_ref().ok_or(PortError::Invalid)?;
        let batch = history.batch.batch_identity();
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let current = authority.snapshot_envelope().map_err(authority_error)?;
        let record = current
            .center
            .lifecycle_session(&plan.operation.owner, &batch.parent)
            .ok_or(PortError::NotFound)?;
        let destination =
            crate::projection::route_for_record(&current.center, record, now_ms)?.identity;
        if destination.node != plan.host || destination.incarnation != batch.incarnation {
            return Err(PortError::Conflict);
        }
        Ok(destination)
    }

    /// Accept a historical fork and persist B's read hold, N original relay
    /// reservations and (if offline) the original lifecycle Create atomically.
    ///
    /// # Errors
    /// Unknown Redis, a foreign/ineligible carrier, unavailable material or
    /// exhausted budget cannot authorize any new allocation.
    #[allow(
        clippy::too_many_lines,
        reason = "one authority transaction for source, carrier and batch"
    )]
    pub fn accept_historical_fork(
        &self,
        owner: &TenantId,
        request: &Request,
        provision: &HistoricalForkProvision,
        now_ms: u64,
    ) -> Result<Acceptance, PortError> {
        let Action::Fork {
            source: ForkSource::Checkpoint { checkpoint },
            count,
        } = &request.action
        else {
            return Err(PortError::Invalid);
        };
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        authority.snapshot_envelope().map_err(authority_error)?;
        authority.decide(|current| {
            let operation = key(current, owner, request.window, request.sequence);
            let ledger = current.metadata.checkpoints.as_ref().ok_or(DecisionError::NotFound)?;
            if let Some(original) = ledger.find(&operation) {
                if original.plan().request != *request || original.plan().historical.is_none() {
                    return Err(DecisionError::Conflict.into());
                }
                if original.view(now_ms).is_none() {
                    return Err(DecisionError::NotFound.into());
                }
                return Ok((current.clone(), Acceptance { operation }));
            }
            if current.center.has_lifecycle_key(&operation) || current.metadata.has_training_key(&operation) {
                return Err(DecisionError::Conflict.into());
            }
            if request.protocol_version != sandproof_protocol::checkpoint::PROTOCOL_VERSION {
                return Err(DecisionError::Invalid.into());
            }
            if current.center.public_request_window(owner)? != Some(request.window) {
                return Err(DecisionError::Stale.into());
            }
            let (saved, manifest, adoption, node) =
                ledger.checkpoint(owner, checkpoint, now_ms).ok_or(DecisionError::NotFound)?;
            if !current.center.node_is_reachable(node, now_ms) {
                return Err(DecisionError::Unavailable.into());
            }
            if *adoption.as_bytes() == [0; 32] {
                return Err(DecisionError::Conflict.into());
            }
            let mut next = current.clone();
            let environment = ForkEnvironment {
                owner: owner.clone(),
                node: node.clone(),
                template_revision: saved.template_revision.clone(),
                trust_domain: provision.trust_domain.clone(),
            };
            let original = current.center.lifecycle_session(owner, &saved.captured.session);
            let (parent, placed, managed_create, version) = match original.map(sandproof_center_core::Sandbox::phase) {
                Some(SessionPhase::Running | SessionPhase::Renewing) => {
                    let original = original.ok_or(DecisionError::NotFound)?;
                    let origin = original.current_execution_origin().ok_or(DecisionError::Conflict)?;
                    let initial = original.operations().first().ok_or(DecisionError::Conflict)?.intent();
                    if &origin.request.binding.node != node
                        || !matches!(&initial.request.operation, LifecycleOperation::Create { create, .. }
                            if create.template_revision == saved.template_revision)
                    {
                        return Err(DecisionError::Conflict.into());
                    }
                    let incarnation = live_branch_incarnation(current, owner, &saved.captured.session, now_ms, None)
                        .map_err(to_authority)?;
                    let placed = ForkExecution {
                        session: saved.captured.session.clone(),
                        incarnation,
                        environment: environment.clone(),
                    };
                    (OriginalParent::Running(placed.clone()), placed, None, original.current_version().ok_or(DecisionError::Conflict)?)
                }
                phase @ (Some(SessionPhase::Unloaded | SessionPhase::Cleaned) | None) => {
                    // Session IDs are allocated monotonically and never reused.
                    // A published B proves a retired capture session once existed.
                    let mut carriers = provision.cold_create.iter()
                        .chain(&provision.retained_cold_creates);
                    let parameters = carriers.by_ref()
                        .find(|candidate| candidate.template_revision == saved.template_revision)
                        .ok_or(if provision.cold_create.is_none() && provision.retained_cold_creates.is_empty() {
                            DecisionError::Unavailable
                        } else {
                            DecisionError::Conflict
                        })?;
                    if carriers.any(|candidate| candidate.template_revision == saved.template_revision) {
                        return Err(DecisionError::Conflict.into());
                    }
                    let artifact = current.metadata.artifact_binding(&parameters.template_revision, &parameters.template_digest)
                        .map_err(to_authority)?;
                    let tenant = owner.as_str().parse::<u64>().map_err(|_| DecisionError::Invalid)?;
                    if artifact.owner.is_some_and(|registered| registered != tenant) {
                        return Err(DecisionError::Conflict.into());
                    }
                    let create_key = current.center.next_sdk_operation_key(owner)?;
                    let submission = LifecycleSubmission::Create { key: create_key.clone(), parameters: parameters.clone() };
                    let (center, accepted) = current.center.accept_lifecycle_on_node(owner, &submission, node, now_ms)?;
                    let LifecycleOperation::Create { target_incarnation, .. } = accepted.request.operation else {
                        return Err(DecisionError::Conflict.into());
                    };
                    next = next.with_center(center);
                    let placed = ForkExecution {
                        session: accepted.request.binding.session,
                        incarnation: target_incarnation,
                        environment: environment.clone(),
                    };
                    let parent = if phase == Some(SessionPhase::Unloaded) {
                        OriginalParent::Paused
                    } else {
                        OriginalParent::Destroyed
                    };
                    (parent, placed, Some(create_key), accepted.accepted_version)
                }
                _ => return Err(DecisionError::Conflict.into()),
            };
            let branches = next.metadata.branch_batches.as_ref().ok_or(DecisionError::Unavailable)?;
            if !branches.templates().contains(&saved.template_revision) {
                return Err(DecisionError::Conflict.into());
            }
            let ports = branches.available_ports(&placed.session, usize::from(count.get())).map_err(map_error)?;
            let targets = branch_plan(&provision.batch, ports)?;
            let checkpoint = checkpoint.as_str().try_into().map_err(|_| DecisionError::Invalid)?;
            let fork_request = ForkRequest { checkpoint, count: *count };
            let AdmissionDecision::Reserve(batch) = plan_fork(&operation, &fork_request, None, || Ok(ForkAdmission {
                source: PublishedSource {
                    checkpoint: fork_request.checkpoint.clone(),
                    material_digest: manifest,
                    original_session: saved.captured.session.clone(),
                    environment,
                },
                original_parent: parent,
                placement: ForkPlacement {
                    execution: placed.clone(),
                    batch: provision.batch.clone(),
                    targets: targets.clone(),
                },
                available_branches: targets.len(),
                available_managed_vms: usize::from(managed_create.is_some()),
            })).map_err(|_| DecisionError::Conflict)? else {
                return Err(DecisionError::Conflict.into());
            };
            let identity = batch.batch_identity();
            let allocation = Allocation::Fork { placement: crate::checkpoint::ForkPlacement {
                batch: identity.clone(),
                version,
                targets: targets.clone(),
                branches: targets.iter().map(|target| TargetExecution {
                    target: TargetId::Branch { branch: target.sandbox.clone() },
                    session: placed.session.clone(),
                    incarnation: placed.incarnation,
                    generation: std::num::NonZeroU64::MIN,
                }).collect(),
            }};
            let plan = CheckpointPlan {
                operation: operation.clone(),
                request: request.clone(),
                host: node.clone(),
                allocation,
                lifecycle_version: None,
                source_route: None,
                template_revision: saved.template_revision,
                input_manifest: Some(manifest),
                input_adoption: Some(adoption),
                checkpoint_expires_at_ms: None,
                physical_parents: Vec::new(),
                historical: Some(HistoricalAllocation {
                    batch: *batch, captured: saved.captured, scope: saved.scope, managed_create
                }),
            };
            if current.metadata.cache_cutoffs.iter().any(|cache| {
                ledger.uses_cutoff_cache(&current.center, &current.metadata, cache, &plan)
            }) {
                return Err(DecisionError::Conflict.into());
            }
            next.metadata.branch_batches.as_mut().ok_or(DecisionError::Unavailable)?
                .start(operation.clone(), identity, PublicBranchBatchRequest {
                    window: operation.window,
                    sequence: operation.sequence,
                    expected_version: version,
                    checkpoint: fork_request.checkpoint,
                    count: *count,
                }, targets).map_err(map_error)?;
            next.metadata.checkpoints.as_mut().ok_or(DecisionError::Unavailable)?
                .reserve(&next.center, plan, now_ms)?;
            Ok((next, Acceptance { operation }))
        }).map_err(authority_error)
    }

    /// Commit an exact protected host result and the original SDK batch
    /// publication or cleanup in one CAS. A transport loss is no observation.
    ///
    /// # Errors
    /// Stale identity, a partial target set or a late activation cannot publish.
    pub fn observe_historical_fork(
        &self,
        host: &NodeIdentity,
        plan: &CheckpointPlan,
        observation: &HistoricalForkObservation,
        now_ms: u64,
    ) -> Result<(), PortError> {
        self.observe_historical_fork_with_reader(host, plan, observation, None, now_ms)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "bind disposition, SDK batch and original reader to a single Redis transaction"
    )]
    pub(crate) fn observe_historical_fork_with_reader(
        &self,
        host: &NodeIdentity,
        plan: &CheckpointPlan,
        observation: &HistoricalForkObservation,
        reader: Option<&sandproof_controller_service::CheckpointMaterialReaderReleased>,
        now_ms: u64,
    ) -> Result<(), PortError> {
        let history = plan.historical.as_ref().ok_or(PortError::Invalid)?;
        if host != &plan.host {
            return Err(PortError::Conflict);
        }
        let (discard_reader, reader) =
            if matches!(observation, HistoricalForkObservation::Cleaned(_)) {
                (reader, None)
            } else {
                (
                    None,
                    reader
                        .map(|receipt| historical_reader_release(host, plan, observation, receipt))
                        .transpose()?,
                )
            };
        let operation = &plan.operation;
        let identity = history.batch.batch_identity();
        let targets = &history.batch.placement().targets;
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        authority.snapshot_envelope().map_err(authority_error)?;
        authority
            .decide(|current| {
                let ledger = current
                    .metadata
                    .checkpoints
                    .as_ref()
                    .ok_or(DecisionError::NotFound)?;
                let record = ledger.find(operation).ok_or(DecisionError::NotFound)?;
                let corruption = record.historical_material_corruption();
                let disposition = historical_disposition(
                    plan,
                    observation,
                    targets.len(),
                    corruption,
                    discard_reader,
                )
                .map_err(to_authority)?;
                let receipt = CheckpointReceipt {
                    plan: plan.clone(),
                    disposition,
                };
                if record.is_duplicate(&receipt)? {
                    if match observation {
                        HistoricalForkObservation::MaterialCorrupt { evidence } => {
                            corruption != Some(*evidence)
                        }
                        HistoricalForkObservation::Failed { .. } => corruption.is_some(),
                        _ => false,
                    } {
                        return Err(DecisionError::Conflict.into());
                    }
                    if let Some(reader) = &reader {
                        let mut next = current.clone();
                        next.metadata
                            .checkpoints
                            .as_mut()
                            .and_then(|ledger| ledger.find_mut(operation))
                            .ok_or(DecisionError::NotFound)?
                            .release_reader(host, reader)?;
                        return Ok((next, ()));
                    }
                    return Ok((current.clone(), ()));
                }
                if matches!(
                    observation,
                    HistoricalForkObservation::Prepared(_) | HistoricalForkObservation::Routed(_)
                ) {
                    let Allocation::Fork { placement } = &plan.allocation else {
                        return Err(DecisionError::Conflict.into());
                    };
                    require_fork_carrier(current, plan, placement, now_ms).map_err(to_authority)?;
                }
                let mut next = current.clone();
                let batch = next
                    .metadata
                    .branch_batches
                    .as_mut()
                    .and_then(|ledger| ledger.find_mut(operation))
                    .ok_or(DecisionError::NotFound)?;
                let (_, binding, planned_targets) = batch.recorded_plan();
                if binding != &identity || planned_targets != targets {
                    return Err(DecisionError::Conflict.into());
                }
                match observation {
                    HistoricalForkObservation::Prepared(_) => {}
                    HistoricalForkObservation::Routed(_) => {
                        batch.publish(&identity, targets).map_err(map_error)?;
                    }
                    HistoricalForkObservation::Failed { reason, .. } => {
                        batch.begin_cleanup(*reason);
                    }
                    HistoricalForkObservation::MaterialCorrupt { .. } => {
                        if !matches!(record.work().position, WorkPosition::Claimed) {
                            return Err(DecisionError::Conflict.into());
                        }
                        batch
                            .begin_historical_material_cleanup()
                            .map_err(map_error)?;
                    }
                    HistoricalForkObservation::Cleaned(_) => {
                        batch.confirm_cleanup(&identity).map_err(map_error)?;
                    }
                }
                let expires = now_ms
                    .checked_add(ledger.limits().result_retention_ms)
                    .ok_or(DecisionError::Invalid)?;
                let record = next
                    .metadata
                    .checkpoints
                    .as_mut()
                    .and_then(|ledger| ledger.find_mut(operation))
                    .ok_or(DecisionError::NotFound)?;
                record.observe(&receipt, expires);
                if let HistoricalForkObservation::MaterialCorrupt { evidence } = observation {
                    record.record_historical_material_corruption(*evidence);
                }
                if let Some(reader) = &reader {
                    record.release_reader(host, reader)?;
                }
                Ok((next, ()))
            })
            .map_err(authority_error)
    }
    /// Settle one never-dispatched fork whose exact carrier was reclaimed by
    /// the original lifecycle. The ready or cleanup host path owns all claimed work.
    ///
    /// # Errors
    /// Unknown authority cannot release any material or branch reservation.
    pub(crate) fn settle_unstarted_historical_fork(&self, now_ms: u64) -> Result<(), PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let snapshot = authority.snapshot_envelope().map_err(authority_error)?;
        if unstarted_carrier_ended(&snapshot).is_none() {
            return Ok(());
        }
        authority
            .decide(|current| {
                let Some((plan, terminal)) = unstarted_carrier_ended(current) else {
                    return Ok((current.clone(), ()));
                };
                let ledger = current
                    .metadata
                    .checkpoints
                    .as_ref()
                    .ok_or(DecisionError::NotFound)?;
                let expires = now_ms
                    .checked_add(ledger.limits().result_retention_ms)
                    .ok_or(DecisionError::Invalid)?;
                let receipt = CheckpointReceipt {
                    plan: plan.clone(),
                    disposition: HostDisposition::Cleaned {
                        reason: Failure::TargetEnded,
                        evidence: ContentDigest::from_sha256(
                            ring::digest::digest(
                                &ring::digest::SHA256,
                                &serde_json::to_vec(terminal)
                                    .map_err(|_| DecisionError::Invalid)?,
                            )
                            .as_ref()
                            .try_into()
                            .map_err(|_| DecisionError::Invalid)?,
                        ),
                    },
                };
                let mut next = current.clone();
                next.metadata
                    .checkpoints
                    .as_mut()
                    .and_then(|ledger| ledger.find_mut(&plan.operation))
                    .ok_or(DecisionError::NotFound)?
                    .observe(&receipt, expires);
                Ok((next, ()))
            })
            .map_err(authority_error)
    }

    /// Queue at most one original Destroy per control round. Only a carrier
    /// allocated by this fork may be reclaimed, after its holds are gone.
    ///
    /// # Errors
    /// Unknown storage or mismatched original ownership cannot queue Destroy.
    pub fn reclaim_idle_historical_parent(&self) -> Result<(), PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let snapshot = authority.snapshot_envelope().map_err(authority_error)?;
        if reclaim_candidate(&snapshot).is_none() {
            return Ok(());
        }
        authority
            .decide(|current| {
                let Some((owner, session, version)) = reclaim_candidate(current) else {
                    return Ok((current.clone(), ()));
                };
                let submission = LifecycleSubmission::Destroy {
                    key: current.center.next_sdk_operation_key(owner)?,
                    session: session.clone(),
                    expected_version: version,
                };
                let (center, _) = current.center.accept_lifecycle(owner, &submission, 0)?;
                Ok((current.with_center(center), ()))
            })
            .map_err(authority_error)
    }
}

fn reclaim_candidate(
    current: &Envelope,
) -> Option<(&TenantId, &sandproof_protocol::lifecycle::SessionId, u64)> {
    let checkpoints = current.metadata.checkpoints.as_ref()?;
    let batches = current.metadata.branch_batches.as_ref()?;
    checkpoints.managed_parents().find_map(|history| {
        let execution = &history.batch.placement().execution;
        let owner = &execution.environment.owner;
        let carrier = current.center.lifecycle_session(owner, &execution.session)?;
        let original = carrier.operations().first()?.intent();
        let current_origin = carrier.current_execution_origin()?;
        if carrier.terminating()
            || history.managed_create.as_ref() != Some(&original.request.binding.key)
            || current_origin != original
            || !matches!(&original.request.operation, LifecycleOperation::Create { target_incarnation, .. }
                if *target_incarnation == execution.incarnation)
        {
            return None;
        }
        let holds = ParentHolds {
            reserved_branches: usize::from(batches.blocks_parent_unload(&execution.session)),
            unresolved_operations: usize::from(checkpoints.blocks_session(owner, &execution.session)),
            required_references: 0,
        };
        can_reclaim_parent(&history.batch, history.batch.operation(), execution, holds)
            .then_some((owner, &execution.session, carrier.current_version()?))
    })
}

fn unstarted_carrier_ended(
    current: &Envelope,
) -> Option<(
    &CheckpointPlan,
    &sandproof_protocol::lifecycle::TerminalLifecycleObservation,
)> {
    let checkpoints = current.metadata.checkpoints.as_ref()?;
    let batches = current.metadata.branch_batches.as_ref()?;
    checkpoints.queued_historical_plans().find_map(|plan| {
        let history = plan.historical.as_ref()?;
        let session = &history.batch.placement().execution.session;
        let carrier = current
            .center
            .lifecycle_session(&plan.operation.owner, session)?;
        if !carrier.released() || batches.find(&plan.operation)?.reserved() != 0 {
            return None;
        }
        Some((plan, carrier.operations().last()?.terminal()?))
    })
}

fn historical_reader_release(
    host: &NodeIdentity,
    plan: &CheckpointPlan,
    observation: &HistoricalForkObservation,
    receipt: &sandproof_controller_service::CheckpointMaterialReaderReleased,
) -> Result<crate::checkpoint::ReaderRelease, PortError> {
    if &receipt.node != host
        || receipt.operation != plan.operation
        || !matches!(observation, HistoricalForkObservation::Routed(_))
    {
        return Err(PortError::Conflict);
    }
    Ok(crate::checkpoint::ReaderRelease {
        operation: receipt.operation.clone(),
        checkpoint: receipt
            .checkpoint
            .as_str()
            .try_into()
            .map_err(|_| PortError::Invalid)?,
        adoption: receipt.adoption,
        manifest: Some(receipt.manifest),
        evidence: receipt.digest().map_err(|_| PortError::Invalid)?,
    })
}

fn historical_disposition(
    plan: &CheckpointPlan,
    observation: &HistoricalForkObservation,
    count: usize,
    corruption: Option<ContentDigest>,
    discard_reader: Option<&sandproof_controller_service::CheckpointMaterialReaderReleased>,
) -> Result<HostDisposition, PortError> {
    Ok(match observation {
        HistoricalForkObservation::Prepared(candidates) => HostDisposition::Prepared {
            candidates: candidates.clone(),
        },
        HistoricalForkObservation::Routed(routes) => HostDisposition::ForkRouted {
            routes: routes.clone(),
        },
        HistoricalForkObservation::Failed {
            ordinal, evidence, ..
        } if *ordinal < count => HostDisposition::CleaningUp {
            evidence: *evidence,
        },
        HistoricalForkObservation::Failed { .. } => return Err(PortError::Invalid),
        HistoricalForkObservation::MaterialCorrupt { evidence } => HostDisposition::CleaningUp {
            evidence: *evidence,
        },
        HistoricalForkObservation::Cleaned(evidence) if evidence.matches(plan) => {
            match corruption {
                Some(corruption) => HostDisposition::Cleaned {
                    reason: Failure::CheckpointUnavailable,
                    evidence: corruption_cleanup(
                        plan,
                        corruption,
                        evidence.digest(),
                        discard_reader.ok_or(PortError::Conflict)?,
                    )?,
                },
                None => HostDisposition::Cleaned {
                    reason: Failure::ForkFailed,
                    evidence: evidence.digest(),
                },
            }
        }
        HistoricalForkObservation::Cleaned(_) => return Err(PortError::Conflict),
    })
}

fn corruption_cleanup(
    plan: &CheckpointPlan,
    corruption: ContentDigest,
    discard: ContentDigest,
    reader: &sandproof_controller_service::CheckpointMaterialReaderReleased,
) -> Result<ContentDigest, PortError> {
    let Action::Fork {
        source: ForkSource::Checkpoint { checkpoint },
        ..
    } = &plan.request.action
    else {
        return Err(PortError::Invalid);
    };
    if reader.operation != plan.operation
        || reader.node != plan.host
        || reader.checkpoint.as_str() != checkpoint.as_str()
        || plan.input_manifest != Some(reader.manifest)
        || plan.input_adoption != Some(reader.adoption)
    {
        return Err(PortError::Conflict);
    }
    let reader = reader.digest().map_err(|_| PortError::Invalid)?;
    let bytes =
        serde_json::to_vec(&(corruption, discard, reader)).map_err(|_| PortError::Invalid)?;
    Ok(historical_guest_reply_digest(&bytes))
}
