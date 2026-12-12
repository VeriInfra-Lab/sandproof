//! Extra close work attached to the original immutable Resume installation.
use super::{BatchError, BranchBatchLedger, BranchPhase, BranchSnapshot, State, nonzero};
use sandproof_controller_service::application::branching::{
    BranchResumeCleanup, BranchResumePermit, BranchSnapshotMember,
};
use sandproof_protocol::{
    SandboxId, TenantId,
    lifecycle::{ContentDigest, OperationKey},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResumeInstall {
    pub(crate) permit: BranchResumePermit,
    decision: ContentDigest,
    cleanup: Vec<AppendedClose>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AppendedClose {
    branch: SandboxId,
    receipt: Option<ContentDigest>,
}

impl ResumeInstall {
    pub(crate) fn new(permit: BranchResumePermit, decision: ContentDigest) -> Self {
        Self {
            permit,
            decision,
            cleanup: Vec::new(),
        }
    }

    pub(super) fn valid(&self, snapshot: &BranchSnapshot) -> bool {
        snapshot.resume_incarnation(&self.permit.resume)
            == Some(self.permit.selection.target_incarnation)
            && snapshot.digest().ok() == Some(self.permit.frozen_members)
            && self.permit.digest().ok() == Some(self.decision)
            && self.permit.selection.retained.len() + self.permit.selection.discard.len()
                == snapshot.members().len()
            && snapshot
                .members()
                .iter()
                .filter(|member| self.permit.selection.retained.contains(member))
                .eq(&self.permit.selection.retained)
            && snapshot
                .members()
                .iter()
                .filter(|member| self.permit.selection.discard.contains(member))
                .eq(&self.permit.selection.discard)
            && self
                .permit
                .selection
                .retained
                .iter()
                .all(|member| !self.permit.selection.discard.contains(member))
            && self.cleanup.iter().enumerate().all(|(index, row)| {
                self.member(&row.branch).is_some()
                    && row.receipt.is_none_or(nonzero)
                    && self.cleanup[..index]
                        .iter()
                        .all(|earlier| earlier.branch != row.branch)
            })
    }

    fn member(&self, sandbox: &SandboxId) -> Option<&BranchSnapshotMember> {
        self.permit
            .selection
            .retained
            .iter()
            .find(|member| &member.selector.branch == sandbox)
    }

    pub(crate) fn has_close(&self, member: &BranchSnapshotMember) -> bool {
        self.cleanup
            .iter()
            .any(|row| row.branch == member.selector.branch)
            && self.member(&member.selector.branch) == Some(member)
    }

    pub(crate) fn pending(&self) -> bool {
        self.cleanup.iter().any(|row| row.receipt.is_none())
    }

    fn pending_members(&self) -> impl Iterator<Item = &BranchSnapshotMember> {
        self.cleanup
            .iter()
            .filter(|row| row.receipt.is_none())
            .filter_map(|row| self.member(&row.branch))
    }

    pub(crate) fn cleanup_permit(&self, snapshot: &BranchSnapshot) -> BranchResumePermit {
        let mut permit = self.permit.clone();
        permit
            .selection
            .retained
            .retain(|member| !self.has_close(member));
        permit.selection.discard = snapshot
            .members()
            .iter()
            .filter(|member| !permit.selection.retained.contains(member))
            .cloned()
            .collect();
        permit
    }

    pub(crate) fn request(&self, member: &BranchSnapshotMember) -> BranchResumeCleanup {
        BranchResumeCleanup {
            resume: self.permit.resume.clone(),
            frozen_members: self.permit.frozen_members,
            initial_decision: self.decision,
            member: member.clone(),
        }
    }

    pub(crate) fn work(&self) -> Vec<BranchResumeCleanup> {
        self.pending_members()
            .map(|member| self.request(member))
            .collect()
    }
}

impl BranchBatchLedger {
    pub(crate) fn append_resume_close(&mut self, owner: &TenantId, sandbox: &SandboxId) {
        for frozen in &mut self.frozen {
            if frozen.publication_receipt.is_some() {
                continue;
            }
            let Some(install) = &mut frozen.install else {
                continue;
            };
            if &install.permit.resume.request.binding.key.owner == owner
                && install.member(sandbox).is_some()
                && !install.cleanup.iter().any(|row| &row.branch == sandbox)
            {
                install.cleanup.push(AppendedClose {
                    branch: sandbox.clone(),
                    receipt: None,
                });
            }
        }
    }

    pub(crate) fn shields_resume_close(
        &self,
        operation: &OperationKey,
        sandbox: Option<&SandboxId>,
    ) -> bool {
        self.frozen
            .iter()
            .filter_map(|row| row.install.as_ref())
            .flat_map(ResumeInstall::pending_members)
            .any(|member| {
                &member.selector.operation == operation
                    && sandbox.is_none_or(|branch| &member.selector.branch == branch)
            })
    }

    pub(super) fn valid_cleanup_members(&self, install: &ResumeInstall) -> bool {
        install.pending_members().all(|member| {
            self.find(&member.selector.operation).is_some_and(|batch| {
                batch.plan.contains(&member.target)
                    && batch.target(&member.selector.branch).is_none()
                    && batch.holds(&member.target)
            })
        })
    }

    pub(crate) fn install_resume(&mut self, install: ResumeInstall) -> Result<(), BatchError> {
        let row = self
            .frozen
            .iter_mut()
            .find(|row| {
                row.snapshot
                    .resume_incarnation(&install.permit.resume)
                    .is_some()
            })
            .ok_or(BatchError::Identity)?;
        if row.install.is_some() || row.publication_receipt.is_some() {
            return Err(BatchError::Conflict);
        }
        row.install = Some(install);
        Ok(())
    }

    pub(crate) fn settle_resume_close(
        &mut self,
        cleanup: &BranchResumeCleanup,
        receipt: ContentDigest,
    ) -> Result<(), BatchError> {
        let install = self
            .frozen
            .iter_mut()
            .find_map(|row| {
                row.install
                    .as_mut()
                    .filter(|install| install.permit.resume == cleanup.resume)
            })
            .ok_or(BatchError::Identity)?;
        if !install.has_close(&cleanup.member) || install.request(&cleanup.member) != *cleanup {
            return Err(BatchError::Conflict);
        }
        let row = install
            .cleanup
            .iter_mut()
            .find(|row| row.branch == cleanup.member.selector.branch)
            .ok_or(BatchError::Identity)?;
        if let Some(saved) = row.receipt {
            return if saved == receipt {
                Ok(())
            } else {
                Err(BatchError::Conflict)
            };
        }
        row.receipt = Some(receipt);

        let member = &cleanup.member;
        let batch = self
            .find_mut(&member.selector.operation)
            .ok_or(BatchError::Identity)?;
        let State::Ready { branches } = &mut batch.state else {
            return Err(BatchError::WrongPhase);
        };
        let ordinal = batch
            .plan
            .iter()
            .position(|target| target == &member.target)
            .ok_or(BatchError::Identity)?;
        if branches[ordinal] != BranchPhase::Revoking {
            return Err(BatchError::Conflict);
        }
        branches[ordinal] = BranchPhase::Released;
        batch.forget_resumed_restore(&member.selector.branch);
        Ok(())
    }
}
