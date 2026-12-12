//! Values from the authenticated original host journal. Transport authentication
//! and confirmation of the corresponding durable host record belong to the adapter.

use super::{Allocation, HostDisposition, RecoverySelection};
use sandproof_controller_service::application::branching::{
    BranchBatchIdentity, BranchRelayPort, BranchTarget, valid_ready_targets,
};
use sandproof_protocol::{
    checkpoint::{CheckpointId, TargetExecution, TargetId},
    lifecycle::{ContentDigest, OperationKey},
};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU16;

/// The exact carrier and ordered per-branch resources allocated by the center.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForkPlacement {
    pub batch: BranchBatchIdentity,
    pub version: u64,
    pub targets: Vec<BranchTarget>,
    pub branches: Vec<TargetExecution>,
}

impl ForkPlacement {
    pub(super) fn valid(&self, count: NonZeroU16) -> bool {
        self.version != 0 && self.branches.len() == usize::from(count.get())
            && valid_ready_targets(&self.targets, &self.targets, count)
            && self.branches.iter().zip(&self.targets).all(|(branch, endpoint)| {
                matches!(&branch.target, TargetId::Branch { branch } if branch == &endpoint.sandbox
                    && branch.as_str().starts_with("branch-"))
                    && branch.session == self.batch.parent
                    && branch.incarnation == self.batch.incarnation
                    && branch.generation.get() == 1
                    && BranchRelayPort::new(endpoint.port.get()).is_some()
            })
    }
}

/// One observed private candidate and the digest of its original committed
/// prepare receipt. A complete set is in the original plan's ordinal order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateEvidence {
    pub execution: TargetExecution,
    pub port: Option<NonZeroU16>,
    pub prepared: ContentDigest,
}

/// Host route registration for the exact prepared candidate, including its
/// branch, carrier incarnation, target generation and allocated endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForkRouteRegistration {
    pub candidate: CandidateEvidence,
    pub registration: ContentDigest,
}

pub(super) fn nonzero(digest: ContentDigest) -> bool {
    *digest.as_bytes() != [0; 32]
}

pub(super) fn matches_candidates(
    allocation: &Allocation,
    candidates: &[CandidateEvidence],
) -> bool {
    if candidates
        .iter()
        .any(|candidate| !nonzero(candidate.prepared))
    {
        return false;
    }
    match allocation {
        Allocation::Save { .. } => false,
        Allocation::Restore { execution } => {
            matches!(candidates, [candidate] if candidate.execution == *execution && candidate.port.is_none())
        }
        Allocation::Fork { placement } => {
            candidates.len() == placement.branches.len()
                && candidates
                    .iter()
                    .zip(placement.branches.iter().zip(&placement.targets))
                    .all(|(candidate, (execution, endpoint))| {
                        candidate.execution == *execution && candidate.port == Some(endpoint.port)
                    })
        }
    }
}

/// The protected worker's single confirmed view, independent of public result expiry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkPosition {
    Queued,
    Claimed,
    Selected { candidates: Vec<CandidateEvidence> },
    CleaningUp { evidence: ContentDigest },
    Completed { disposition: HostDisposition },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointWork {
    pub plan: super::CheckpointPlan,
    pub position: WorkPosition,
    pub restore_selection: Option<RecoverySelection>,
    pub material_reader_held: bool,
    pub restore_source_retirement_pending: bool,
    pub material_retirement: Option<super::MaterialRetirementStatus>,
}

/// Stored host closure, with a manifest for receipts received by this version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReaderRelease {
    pub operation: OperationKey,
    pub checkpoint: CheckpointId,
    pub adoption: ContentDigest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<ContentDigest>,
    pub evidence: ContentDigest,
}

/// Host proof of the original source retirement after publishing a replacement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreSourceRelease {
    pub operation: OperationKey,
    pub execution: TargetExecution,
    pub evidence: ContentDigest,
}
