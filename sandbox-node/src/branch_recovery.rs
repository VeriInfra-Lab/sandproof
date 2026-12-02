//! Ordering for in-place checkpoint recovery (#1183).
//!
//! The center and host adapters own persistence, authorization and effects.
//! This component orders their receipts. It has no independent ledger or route
//! authority and is not connected to the product data paths.

use sandproof_protocol::checkpoint::{CheckpointId, TargetPrecondition};
use sandproof_protocol::internal::NodeIdentity;
use sandproof_protocol::lifecycle::OperationKey;
use std::num::NonZeroU64;

/// An original plan with one candidate generation allocated by the center.
/// The center must bind the full normalized request to the key before creating
/// this plan. All identities must be resolved by the trusted control plane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryPlan {
    pub key: OperationKey,
    pub node: NodeIdentity,
    pub source: TargetPrecondition,
    pub checkpoint: CheckpointId,
    /// A new execution generation of the same target in the same parent VM.
    pub candidate_generation: NonZeroU64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdmissionRejection {
    StaleTarget,
    CheckpointUnreadable,
    IncompatibleCheckpoint,
    CoexistenceBudget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryFailure {
    FreezeFailed,
    PreparationFailed,
    SelectionDeclined,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    Source,
    Candidate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryResult {
    Pending,
    Rejected(AdmissionRejection),
    Failed(RecoveryFailure),
    Restored(NonZeroU64),
    TargetEnded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    AwaitingAdmission,
    Reserved,
    RoutesClosed,
    SourceFrozen,
    CandidatePrepared,
    PrecommitFailure(RecoveryFailure),
    SourceSelected(RecoveryFailure),
    CandidateDiscarded(RecoveryFailure),
    SourceContinuing(RecoveryFailure),
    SourcePublished(RecoveryFailure),
    CandidateSelected,
    SourceFenced,
    CandidateActivated,
    CandidatePublished,
    SourceRetired,
    Rejected(AdmissionRejection),
    Failed(RecoveryFailure),
    Restored,
    TargetEnded,
}

/// A durable position reconstructed by the trusted adapters. A receipt advances
/// it by one step. Cloning or inspecting a position grants no permission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryProgress {
    plan: RecoveryPlan,
    phase: Phase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryAction {
    /// Atomically check parent/current C, B readability and compatibility,
    /// and acquire the B reader pin, exclusive target intent and coexistence
    /// reservation. Reject before touching C if any precondition fails.
    VerifyAndReserve,
    /// Close admission for C and confirm B has no business route.
    CloseRoutes,
    /// Drain admitted requests and then reversibly freeze the exact C, keeping
    /// its process and filesystem identity. Both routes stay closed, including
    /// after a definitive freeze failure or loss of observation.
    DrainAndFreezeSource,
    /// Reconstruct and verify B privately, under the original candidate ID.
    PrepareCandidate,
    /// Consult/submit the unique durable center decision under the original
    /// key. An absent or ambiguous read is not a decision. Candidate can be
    /// selected only with current eligibility and durable private preparation.
    ResolveSelection { prefer: Selection },
    /// Confirm no candidate, including any partial work, can still execute or
    /// retain resources. Serialize with any in-flight `PrepareCandidate`.
    DiscardCandidate,
    /// Confirm and continue the exact C while keeping ingress closed.
    ContinueSource,
    /// Publish only C under the current target compare and resolved decision.
    PublishSource,
    /// Revoke old-generation credentials and ensure old in-flight streams and
    /// writers cannot enter or modify B. Keep C quarantined.
    FenceSource,
    /// Make the selected candidate ready while keeping ingress closed.
    ActivateCandidate,
    /// Publish only B under the current target compare and resolved decision.
    PublishCandidate,
    /// Confirm C's exact execution and writers have stopped. This must never
    /// run while the decision is unknown or the source was selected.
    RetireSource,
    /// Settle the original pin and reservations only after the losing side has
    /// been disposed of and the selected side is published. Preserve any
    /// references that back the selected execution or other readers.
    SettleReservations,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionOutcome {
    Confirmed,
    Rejected(AdmissionRejection),
    FreezeFailed,
    PreparationFailed,
    Decided(Selection),
    /// The center confirmed the original target ended and its cleanup settled.
    TargetEnded,
    Unknown,
}

/// The adapters must bind observations to the exact original plan and the
/// expected position. A caller-supplied receipt is never trusted as evidence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryReceipt {
    pub expected: RecoveryProgress,
    pub action: RecoveryAction,
    pub outcome: ActionOutcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryError {
    InvalidCandidateGeneration,
    DeploymentMismatch,
    StaleReceipt,
    UnexpectedOutcome,
}

impl RecoveryProgress {
    /// Create the initial position before admission. Retries must load the
    /// existing position using the original key instead of calling this again.
    ///
    /// # Errors
    /// Requires a matching deployment and a newer target generation.
    pub fn new(plan: RecoveryPlan) -> Result<Self, RecoveryError> {
        if plan.key.deployment != plan.node.deployment_id {
            return Err(RecoveryError::DeploymentMismatch);
        }
        if plan.candidate_generation <= plan.source.execution.generation {
            return Err(RecoveryError::InvalidCandidateGeneration);
        }
        Ok(Self {
            plan,
            phase: Phase::AwaitingAdmission,
        })
    }

    #[must_use]
    pub const fn plan(&self) -> &RecoveryPlan {
        &self.plan
    }

    #[must_use]
    pub const fn result(&self) -> RecoveryResult {
        match self.phase {
            Phase::Rejected(reason) => RecoveryResult::Rejected(reason),
            Phase::Failed(reason) => RecoveryResult::Failed(reason),
            Phase::Restored => RecoveryResult::Restored(self.plan.candidate_generation),
            Phase::TargetEnded => RecoveryResult::TargetEnded,
            _ => RecoveryResult::Pending,
        }
    }

    /// Logical result is independent of current target availability. A public
    /// query must also read the current authorized route, which can change
    /// after this operation reaches a terminal state.
    #[must_use]
    pub const fn next_action(&self) -> Option<RecoveryAction> {
        use Phase as P;
        use RecoveryAction as A;
        Some(match self.phase {
            P::AwaitingAdmission => A::VerifyAndReserve,
            P::Reserved => A::CloseRoutes,
            P::RoutesClosed => A::DrainAndFreezeSource,
            P::SourceFrozen => A::PrepareCandidate,
            P::CandidatePrepared => A::ResolveSelection {
                prefer: Selection::Candidate,
            },
            P::PrecommitFailure(_) => A::ResolveSelection {
                prefer: Selection::Source,
            },
            P::SourceSelected(_) => A::DiscardCandidate,
            P::CandidateDiscarded(_) => A::ContinueSource,
            P::SourceContinuing(_) => A::PublishSource,
            P::SourcePublished(_) | P::SourceRetired => A::SettleReservations,
            P::CandidateSelected => A::FenceSource,
            P::SourceFenced => A::ActivateCandidate,
            P::CandidateActivated => A::PublishCandidate,
            P::CandidatePublished => A::RetireSource,
            P::Rejected(_) | P::Failed(_) | P::Restored | P::TargetEnded => return None,
        })
    }

    /// Return the next position without storing it. Use a conditional durable
    /// update of the exact expected position. A lost or ambiguous receipt never
    /// advances the operation, and equal-phase receipts from a different
    /// candidate, target, host or original request are rejected.
    ///
    /// # Errors
    /// The receipt must match the complete expected position and its action.
    pub fn with_receipt(&self, receipt: &RecoveryReceipt) -> Result<Self, RecoveryError> {
        use ActionOutcome as O;
        use Phase as P;
        if self != &receipt.expected {
            return Err(RecoveryError::StaleReceipt);
        }
        if self.next_action() != Some(receipt.action) {
            return Err(RecoveryError::UnexpectedOutcome);
        }
        let phase = match (self.phase, receipt.outcome) {
            (phase, O::Unknown) => phase,
            (P::AwaitingAdmission, O::Confirmed) => P::Reserved,
            (P::AwaitingAdmission, O::Rejected(reason)) => P::Rejected(reason),
            (P::Reserved, O::Confirmed) => P::RoutesClosed,
            (P::RoutesClosed, O::Confirmed) => P::SourceFrozen,
            (P::RoutesClosed, O::FreezeFailed) => {
                P::PrecommitFailure(RecoveryFailure::FreezeFailed)
            }
            (P::SourceFrozen, O::Confirmed) => P::CandidatePrepared,
            (P::SourceFrozen, O::PreparationFailed) => {
                P::PrecommitFailure(RecoveryFailure::PreparationFailed)
            }
            (P::PrecommitFailure(reason), O::Decided(Selection::Source)) => {
                P::SourceSelected(reason)
            }
            (P::CandidatePrepared, O::Decided(Selection::Source)) => {
                P::SourceSelected(RecoveryFailure::SelectionDeclined)
            }
            (P::CandidatePrepared, O::Decided(Selection::Candidate)) => P::CandidateSelected,
            (P::CandidatePrepared | P::PrecommitFailure(_), O::TargetEnded) => P::TargetEnded,
            (P::SourceSelected(reason), O::Confirmed) => P::CandidateDiscarded(reason),
            (P::CandidateDiscarded(reason), O::Confirmed) => P::SourceContinuing(reason),
            (P::SourceContinuing(reason), O::Confirmed) => P::SourcePublished(reason),
            (P::SourcePublished(reason), O::Confirmed) => P::Failed(reason),
            (P::CandidateSelected, O::Confirmed) => P::SourceFenced,
            (P::SourceFenced, O::Confirmed) => P::CandidateActivated,
            (P::CandidateActivated, O::Confirmed) => P::CandidatePublished,
            (P::CandidatePublished, O::Confirmed) => P::SourceRetired,
            (P::SourceRetired, O::Confirmed) => P::Restored,
            _ => return Err(RecoveryError::UnexpectedOutcome),
        };
        Ok(Self {
            plan: self.plan.clone(),
            phase,
        })
    }
}

/// Port over the existing center and host authorities. No work may execute for
/// a stale position. Replays of the current position must observe/reconcile the
/// same effect and resource identity, even after restart or an unknown commit.
/// In particular, publish actions must conditionally authorize only the selected
/// generation, and `SettleReservations` must defer to the actual reference ledger.
pub trait RecoveryBackend {
    type Error;

    /// Load the durable position for the original key as resolved by the
    /// trusted stores. Conflicting request parameters must already be rejected
    /// by the original acceptance transaction.
    ///
    /// # Errors
    /// Returns an error if the original position cannot be authoritatively read.
    fn load(&mut self, key: &OperationKey) -> Result<RecoveryProgress, Self::Error>;

    /// Execute or observe one action under the exact expected position. Use
    /// guarded, replay-safe effects and persist progression with a compare of
    /// the full expected position. A decision receipt comes only from the
    /// authoritative center decision, never from a timeout or lack of response.
    /// Before returning success, read back the durable position. A stale worker
    /// must re-read rather than apply effects against a changed gate.
    ///
    /// # Errors
    /// Returns an error if the durable result cannot be confirmed.
    fn reconcile(
        &mut self,
        expected: &RecoveryProgress,
        action: RecoveryAction,
    ) -> Result<RecoveryProgress, Self::Error>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReconcileError<E> {
    Backend(E),
    WrongOperation,
}

/// Resume at most one action or replay the terminal result. An uncertain
/// backend return is reconciled by calling again with the same original key.
///
/// # Errors
/// Returns a backend error or rejects a position for a different operation.
pub fn reconcile_once<B: RecoveryBackend>(
    backend: &mut B,
    key: &OperationKey,
) -> Result<RecoveryProgress, ReconcileError<B::Error>> {
    let current = backend.load(key).map_err(ReconcileError::Backend)?;
    if &current.plan().key != key {
        return Err(ReconcileError::WrongOperation);
    }
    let Some(action) = current.next_action() else {
        return Ok(current);
    };
    let next = backend
        .reconcile(&current, action)
        .map_err(ReconcileError::Backend)?;
    if next.plan() != current.plan() {
        return Err(ReconcileError::WrongOperation);
    }
    Ok(next)
}

#[cfg(test)]
mod tests;
