//! Durable freeze of the original batch members inside the existing ledger.
mod cleanup;

use super::{BatchError, BranchBatchLedger, BranchPhase, State};
pub(crate) use cleanup::ResumeInstall;
use sandproof_controller_service::application::branching::{BranchResumeSelection, BranchSnapshot};
use sandproof_protocol::{
    TenantId,
    checkpoint::restore::RestoreRouteIdentity,
    lifecycle::{AcceptedLifecycleIntent, ContentDigest, OperationKey, SessionId},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FrozenBranches {
    pub(crate) snapshot: BranchSnapshot,
    pub(crate) capture_receipt: Option<ContentDigest>,
    pub(crate) publication_receipt: Option<ContentDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) install: Option<ResumeInstall>,
}

impl FrozenBranches {
    pub(super) fn owns(&self, owner: &TenantId, session: &SessionId) -> bool {
        let binding = &self.snapshot.unload().request.binding;
        &binding.key.owner == owner && &binding.session == session
    }

    pub(super) fn holds(&self, operation: &OperationKey) -> bool {
        self.publication_receipt.is_none()
            && self
                .snapshot
                .members()
                .iter()
                .any(|member| &member.selector.operation == operation)
    }

    pub(super) fn valid(&self) -> bool {
        BranchSnapshot::from_observation(self.snapshot.unload(), self.snapshot.members().to_vec())
            .as_ref()
            == Some(&self.snapshot)
            && self.capture_receipt.is_none_or(nonzero)
            && self.publication_receipt.is_none_or(nonzero)
            && (self.publication_receipt.is_none() || self.capture_receipt.is_some())
            && self.install.as_ref().is_none_or(|install| {
                self.capture_receipt.is_some() && install.valid(&self.snapshot)
            })
    }
}

fn nonzero(digest: ContentDigest) -> bool {
    *digest.as_bytes() != [0; 32]
}

impl BranchBatchLedger {
    pub(crate) fn freeze(&mut self, snapshot: BranchSnapshot) -> Result<(), BatchError> {
        // An idle parent still needs the original protected capture and Resume permit.
        let binding = &snapshot.unload().request.binding;
        if let Some(row) = self
            .frozen
            .iter_mut()
            .find(|row| row.owns(&binding.key.owner, &binding.session))
        {
            if row.publication_receipt.is_none()
                || row.install.as_ref().is_some_and(ResumeInstall::pending)
            {
                return Err(BatchError::WrongPhase);
            }
            *row = FrozenBranches {
                snapshot,
                capture_receipt: None,
                publication_receipt: None,
                install: None,
            };
            return Ok(());
        }
        if self.frozen.len() >= usize::from(self.limits.max_batches) {
            return Err(BatchError::Capacity);
        }
        self.frozen.push(FrozenBranches {
            snapshot,
            capture_receipt: None,
            publication_receipt: None,
            install: None,
        });
        Ok(())
    }

    pub(crate) fn shields_frozen_batch(&self, operation: &OperationKey) -> bool {
        self.frozen.iter().any(|row| row.holds(operation))
    }

    pub(crate) fn valid_frozen_for(&self, center: &sandproof_center_core::CenterState) -> bool {
        self.frozen.iter().all(|row| {
            let unload = row.snapshot.unload();
            let binding = &unload.request.binding;
            let Some(parent) = center.lifecycle_session(&binding.key.owner, &binding.session)
            else {
                return false;
            };
            let Some(source) = parent.operations().iter().find(|op| op.intent() == unload) else {
                return false;
            };
            let captured = source
                .unloaded()
                .is_some_and(|observation| observation.outcome.unloaded().is_some());
            captured == row.capture_receipt.is_some()
                && row.install.as_ref().is_none_or(|install| {
                    parent
                        .operations()
                        .iter()
                        .any(|op| op.intent() == &install.permit.resume)
                        && self.valid_cleanup_members(install)
                })
                && if row.publication_receipt.is_some() {
                    parent.operations().iter().any(|op| {
                        row.snapshot.resume_incarnation(op.intent()).is_some()
                            && op.running().is_some()
                    })
                } else {
                    row.snapshot.members().iter().all(|member| {
                        self.find(&member.selector.operation).is_some_and(|batch| {
                            batch.identity == member.selector.batch
                                && batch.plan.contains(&member.target)
                        })
                    })
                }
        })
    }

    pub(crate) fn frozen_unload(
        &self,
        unload: &AcceptedLifecycleIntent,
    ) -> Option<&FrozenBranches> {
        self.frozen
            .iter()
            .find(|row| row.snapshot.unload() == unload)
    }

    pub(crate) fn frozen_resume(
        &self,
        resume: &AcceptedLifecycleIntent,
    ) -> Option<&FrozenBranches> {
        self.frozen
            .iter()
            .find(|row| row.snapshot.resume_incarnation(resume).is_some())
    }

    pub(crate) fn confirm_freeze(
        &mut self,
        unload: &AcceptedLifecycleIntent,
        receipt: ContentDigest,
    ) -> Result<(), BatchError> {
        let row = self
            .frozen
            .iter_mut()
            .find(|row| row.snapshot.unload() == unload)
            .ok_or(BatchError::Identity)?;
        if row.capture_receipt.is_some_and(|saved| saved != receipt) {
            return Err(BatchError::Conflict);
        }
        row.capture_receipt = Some(receipt);
        Ok(())
    }

    pub(crate) fn publish_resumed(
        &mut self,
        resume: &AcceptedLifecycleIntent,
        selection: &BranchResumeSelection,
        discard_proven: &[sandproof_controller_service::application::branching::BranchSnapshotMember],
        restored_routes: &[RestoreRouteIdentity],
        receipt: ContentDigest,
    ) -> Result<(), BatchError> {
        // Verify and release old identities before changing any batch's incarnation.
        for member in discard_proven {
            let row = self
                .find_mut(&member.selector.operation)
                .ok_or(BatchError::Identity)?;
            row.require_identity(&member.selector.batch)?;
            let State::Ready { branches } = &mut row.state else {
                return Err(BatchError::WrongPhase);
            };
            let ordinal = row
                .plan
                .iter()
                .position(|target| target == &member.target)
                .ok_or(BatchError::Identity)?;
            branches[ordinal] = BranchPhase::Released;
            row.forget_resumed_restore(&member.selector.branch);
        }
        for member in &selection.retained {
            let row = self
                .find_mut(&member.selector.operation)
                .ok_or(BatchError::Identity)?;
            if row.identity.incarnation != selection.target_incarnation {
                row.require_identity(&member.selector.batch)?;
                row.preserve_legacy_close_incarnations();
                row.original_incarnation
                    .get_or_insert(row.identity.incarnation);
                row.identity.incarnation = selection.target_incarnation;
            }
            if let Some(source) = &member.restored {
                let route = restored_routes
                    .iter()
                    .find(|route| route.operation == source.operation)
                    .ok_or(BatchError::Identity)?;
                row.remember_resumed_restore(&member.selector.branch, route.clone());
            }
        }
        let row = self
            .frozen
            .iter_mut()
            .find(|row| row.snapshot.resume_incarnation(resume).is_some())
            .ok_or(BatchError::Identity)?;
        row.publication_receipt = Some(receipt);
        Ok(())
    }
}
