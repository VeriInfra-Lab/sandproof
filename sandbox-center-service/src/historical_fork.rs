//! Historical checkpoint fork decisions for the existing center batch transaction.
//! The caller supplies an authenticated view of published material and the original
//! request key. These decisions create no journal, route, credential or host effect.
use sandproof_controller_service::application::branching::{
    BranchBatchIdentity, BranchRelayPort, BranchStartFailure, BranchTarget,
    MAX_HOT_FANOUT_BRANCHES, valid_ready_targets,
};
use sandproof_protocol::{
    ResourceId, TenantId,
    internal::NodeIdentity,
    lifecycle::{ContentDigest, IncarnationId, OperationKey, SessionId},
};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForkRequest {
    pub checkpoint: ResourceId,
    pub count: NonZeroU16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForkEnvironment {
    pub owner: TenantId,
    pub node: NodeIdentity,
    pub template_revision: ResourceId,
    pub trust_domain: ResourceId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedSource {
    pub checkpoint: ResourceId,
    pub material_digest: ContentDigest,
    pub original_session: SessionId,
    pub environment: ForkEnvironment,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForkExecution {
    pub session: SessionId,
    pub incarnation: IncarnationId,
    pub environment: ForkEnvironment,
}

/// Status of the original logical session, read from its authoritative view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OriginalParent {
    Running(ForkExecution),
    Paused,
    Destroyed,
    Uncertain,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForkPlacement {
    pub execution: ForkExecution,
    pub batch: ResourceId,
    pub targets: Vec<BranchTarget>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkAdmission {
    /// A new admission needs a confirmed reading of the still-published checkpoint.
    pub source: PublishedSource,
    pub original_parent: OriginalParent,
    pub placement: ForkPlacement,
    pub available_branches: usize,
    pub available_managed_vms: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForkError {
    Conflict,
    SourceUnavailable,
    Capacity,
    InvalidPlan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalForkPlan {
    operation: OperationKey,
    request: ForkRequest,
    source: PublishedSource,
    placement: ForkPlacement,
    managed_parent: bool,
}

impl HistoricalForkPlan {
    #[must_use]
    pub const fn operation(&self) -> &OperationKey {
        &self.operation
    }

    #[must_use]
    pub const fn source(&self) -> &PublishedSource {
        &self.source
    }

    #[must_use]
    pub const fn placement(&self) -> &ForkPlacement {
        &self.placement
    }

    #[must_use]
    pub const fn managed_parent(&self) -> bool {
        self.managed_parent
    }

    /// Use the execution's session for the existing branch selector and SDK
    /// routing. The capture's session is provenance, including when it resumes.
    #[must_use]
    pub fn batch_identity(&self) -> BranchBatchIdentity {
        BranchBatchIdentity {
            parent: self.placement.execution.session.clone(),
            incarnation: self.placement.execution.incarnation,
            checkpoint: self.request.checkpoint.clone(),
            batch: self.placement.batch.clone(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum AdmissionDecision<'a> {
    Replay(&'a HistoricalForkPlan),
    Reserve(Box<HistoricalForkPlan>),
}

/// Plan reservation of the material reader, batch and optional managed VM under
/// the original key. Run inside the existing center decision; commit them in one
/// transaction before dispatch. The callback computes a candidate from current
/// state and performs no external effects. A key used by another operation kind
/// must be refused by the caller. An unreadable original operation is an unknown
/// outcome and must never be passed as an absent original.
///
/// # Errors
/// Rejects changed replay parameters, incompatible execution, unavailable
/// source, uncertain parent placement, invalid targets or exhausted capacity.
pub fn plan_fork<'a>(
    operation: &OperationKey,
    request: &ForkRequest,
    original: Option<&'a HistoricalForkPlan>,
    admission: impl FnOnce() -> Result<ForkAdmission, ForkError>,
) -> Result<AdmissionDecision<'a>, ForkError> {
    if let Some(original) = original {
        return if &original.operation == operation && &original.request == request {
            Ok(AdmissionDecision::Replay(original))
        } else {
            Err(ForkError::Conflict)
        };
    }
    let ForkAdmission {
        source,
        original_parent,
        placement,
        available_branches,
        available_managed_vms,
    } = admission()?;
    if source.environment.owner != operation.owner
        || source.environment.node.deployment_id != operation.deployment
        || source.checkpoint != request.checkpoint
        || *source.material_digest.as_bytes() == [0; 32]
    {
        return Err(ForkError::SourceUnavailable);
    }
    let execution = &placement.execution;
    if execution.environment != source.environment {
        return Err(ForkError::InvalidPlan);
    }
    let managed_parent = match original_parent {
        OriginalParent::Running(parent)
            if parent == *execution && parent.session == source.original_session =>
        {
            false
        }
        OriginalParent::Paused | OriginalParent::Destroyed
            if execution.session != source.original_session =>
        {
            true
        }
        _ => return Err(ForkError::Conflict),
    };
    if request.count.get() > MAX_HOT_FANOUT_BRANCHES
        || usize::from(request.count.get()) > available_branches
        || (managed_parent && available_managed_vms == 0)
    {
        return Err(ForkError::Capacity);
    }
    if !valid_ready_targets(&placement.targets, &placement.targets, request.count)
        || !placement.targets.iter().all(|target| {
            target.sandbox.as_str().starts_with("branch-")
                && &target.sandbox != execution.session.as_protocol_id()
                && &target.sandbox != source.original_session.as_protocol_id()
                && BranchRelayPort::new(target.port.get()).is_some()
        })
    {
        return Err(ForkError::InvalidPlan);
    }
    Ok(AdmissionDecision::Reserve(Box::new(HistoricalForkPlan {
        operation: operation.clone(),
        request: request.clone(),
        source,
        placement,
        managed_parent,
    })))
}

/// Committed state from the existing batch record. The decision is applied
/// against this same view in the center transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchPhase {
    Pending,
    Ready,
    CleaningUp,
    Terminal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostOutcome<'a> {
    AllReady(&'a [BranchTarget]),
    TargetFailed {
        ordinal: usize,
        reason: BranchStartFailure,
    },
    ExecutionExited {
        source: ContentDigest,
    },
    /// All original ports and worker responsibilities have been released,
    /// including any in-doubt starts. A timeout or missing process is insufficient.
    BatchCleaned,
}

/// Canonical fields of the original plan as bound by a trusted host receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForkReceipt<'a> {
    pub operation: &'a OperationKey,
    pub source: &'a PublishedSource,
    pub placement: &'a ForkPlacement,
    pub outcome: HostOutcome<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchDecision {
    Hold,
    Publish,
    BeginCleanup(BranchStartFailure),
    /// Revoke routes for this execution and keep reservations until cleanup.
    FenceExecution {
        source: ContentDigest,
    },
    ConfirmCleanup,
}

/// Reconcile an authenticated host observation against its exact committed plan.
/// The caller verifies transport and the durable receipt before calling. Pass
/// the receipt's independently decoded binding and read current eligibility in
/// the CAS view. Only the actual placement's current execution can publish.
/// Use no receipt for transport loss or an incomplete observation.
///
/// # Errors
/// Receipt identity or target mismatch cannot make a transition.
pub fn reconcile_fork(
    plan: &HistoricalForkPlan,
    phase: BatchPhase,
    current_execution: Option<&ForkExecution>,
    receipt: Option<ForkReceipt<'_>>,
) -> Result<BatchDecision, ForkError> {
    let Some(receipt) = receipt else {
        return Ok(BatchDecision::Hold);
    };
    if receipt.operation != &plan.operation
        || receipt.source != &plan.source
        || receipt.placement != &plan.placement
    {
        return Err(ForkError::Conflict);
    }
    let decision = match (phase, receipt.outcome) {
        (BatchPhase::Pending, HostOutcome::AllReady(targets)) => {
            if !valid_ready_targets(&plan.placement.targets, targets, plan.request.count) {
                return Err(ForkError::InvalidPlan);
            }
            if current_execution == Some(&plan.placement.execution) {
                BatchDecision::Publish
            } else {
                BatchDecision::Hold
            }
        }
        (BatchPhase::Pending, HostOutcome::TargetFailed { ordinal, reason }) => {
            if ordinal >= plan.placement.targets.len() {
                return Err(ForkError::InvalidPlan);
            }
            BatchDecision::BeginCleanup(reason)
        }
        (_, HostOutcome::ExecutionExited { source }) if phase != BatchPhase::Terminal => {
            if *source.as_bytes() == [0; 32] {
                return Err(ForkError::InvalidPlan);
            }
            BatchDecision::FenceExecution { source }
        }
        (BatchPhase::CleaningUp, HostOutcome::BatchCleaned) => BatchDecision::ConfirmCleanup,
        _ => BatchDecision::Hold,
    };
    Ok(decision)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParentHolds {
    /// Includes pending, active and revoking branches for this managed execution.
    pub reserved_branches: usize,
    pub unresolved_operations: usize,
    /// Includes physical readers, writers, and other dependencies on this VM.
    /// The independently retained checkpoint is not itself a hold on this VM.
    pub required_references: usize,
}

/// Eligibility to record the existing VM cleanup intent, in the transaction
/// that also fences new reservations. The original allocation key must match;
/// the lifecycle cleanup receipt, not this decision, releases VM capacity.
#[must_use]
pub fn can_reclaim_parent(
    plan: &HistoricalForkPlan,
    allocation: &OperationKey,
    execution: &ForkExecution,
    holds: ParentHolds,
) -> bool {
    plan.managed_parent
        && allocation == &plan.operation
        && execution == &plan.placement.execution
        && holds.reserved_branches == 0
        && holds.unresolved_operations == 0
        && holds.required_references == 0
}

#[cfg(test)]
mod tests;

pub mod guest;

mod dispatch;
pub use dispatch::{HistoricalForkHost, HistoricalHostReceipt, HistoricalHostWork};
