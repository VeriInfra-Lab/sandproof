//! Append-only cleanup on the original `RestoreClaim` and acknowledged target.
use super::{ControllerJournal, RestoreClaim, SourceWorkRecord, codec, validate_record, work};
use crate::{
    JournalError,
    application::branching::{
        BranchResumeCleanup, BranchResumeCleanupReceipt, BranchResumePermit, BranchSnapshotMember,
    },
    capture::{BranchCleanupItem, BranchCleanupWork, BranchInstallEvidence},
    controller::{branching::close_restored_members, transaction::WorldTransaction},
};
use sandbox_controller_core as core;
use sandproof_protocol::{
    WorkAction,
    lifecycle::{AcceptedLifecycleIntent, AuthenticatedCenterContext, ContentDigest},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AppendedClose {
    request: BranchResumeCleanup,
    removed: Option<ContentDigest>,
}

impl RestoreClaim {
    pub(super) fn branch_revocations(&self) -> Vec<BranchSnapshotMember> {
        if self.branch_installed.is_none() {
            return Vec::new();
        }
        self.branch_cleanup
            .iter()
            .map(|close| close.request.member.clone())
            .collect()
    }

    pub(super) fn branch_result(
        &self,
        permit: &BranchResumePermit,
    ) -> Result<Option<BranchInstallEvidence>, JournalError> {
        if self.branch_install.as_ref().map(|plan| plan.permit()) != Some(permit) {
            return Err(JournalError::Conflict);
        }
        if self
            .branch_cleanup
            .iter()
            .any(|close| close.removed.is_none())
        {
            return Ok(None);
        }
        Ok(self.branch_installed.clone())
    }

    fn check_cleanup(&self, request: &BranchResumeCleanup) -> Result<(), JournalError> {
        let permit = self
            .branch_install
            .as_ref()
            .ok_or(JournalError::Conflict)?
            .permit();
        if request.resume != permit.resume
            || request.frozen_members != permit.frozen_members
            || request.initial_decision != permit.digest()?
            || !permit.selection.retained.contains(&request.member)
        {
            return Err(JournalError::Conflict);
        }
        Ok(())
    }
}

pub(super) fn validate(claim: &RestoreClaim) -> Result<(), JournalError> {
    let mut prior: Option<&str> = None;
    for close in &claim.branch_cleanup {
        let branch = close.request.member.target.sandbox.as_str();
        if claim.check_cleanup(&close.request).is_err()
            || prior.is_some_and(|name| name >= branch)
            || close.removed.is_some_and(|proof| {
                proof.as_bytes() == &[0; 32] || claim.branch_installed.is_none()
            })
        {
            return Err(JournalError::CorruptStore);
        }
        prior = Some(branch);
    }
    Ok(())
}

fn activation_target(
    claim: &RestoreClaim,
) -> Result<(&WorkAction<core::EffectId>, core::VmId), JournalError> {
    let action = claim
        .activation
        .as_ref()
        .ok_or(JournalError::UnresolvedAction)?;
    let core::Command::ActivateVm {
        sandbox,
        generation,
        vm,
        ..
    } = *action.command.command()
    else {
        return Err(JournalError::CorruptStore);
    };
    if sandbox != claim.local.sandbox || generation != claim.generation {
        return Err(JournalError::CorruptStore);
    }
    Ok((action, vm))
}

fn fence(
    tx: &WorldTransaction<'_>,
    claim: &RestoreClaim,
    members: &[BranchSnapshotMember],
    confirm: bool,
) -> Result<(), JournalError> {
    if members.is_empty() {
        return Ok(());
    }
    let (_, vm) = activation_target(claim)?;
    let plan = claim
        .branch_install
        .as_ref()
        .ok_or(JournalError::CorruptStore)?;
    close_restored_members(
        tx,
        members,
        &claim.intent.request.binding.node,
        (claim.local.sandbox, claim.local.owner, claim.generation, vm),
        plan.permit().selection.target_incarnation,
        confirm,
    )
}

pub(super) fn fence_revocations(
    tx: &WorldTransaction<'_>,
    claim: &RestoreClaim,
) -> Result<(), JournalError> {
    fence(tx, claim, &claim.branch_revocations(), false)
}

fn restore_index(
    tx: &WorldTransaction<'_>,
    sources: &codec::Sources,
    resume: &AcceptedLifecycleIntent,
    context: &AuthenticatedCenterContext,
) -> Result<usize, JournalError> {
    let inbox = super::super::super::codec::load(tx)?.ok_or(JournalError::UnsupportedStore)?;
    super::super::super::authenticated(&inbox, resume, context)?;
    let (s, e) = inbox.find(resume)?.ok_or(JournalError::Conflict)?;
    let state = inbox.state(s, e);
    if !state.current || state.terminal {
        return Err(JournalError::Conflict);
    }
    sources
        .records
        .iter()
        .position(|record| {
            record
                .restore
                .as_ref()
                .is_some_and(|claim| &claim.intent == resume)
        })
        .ok_or(JournalError::UnresolvedAction)
}

fn cleanup_work(
    record: &SourceWorkRecord,
    world: &core::World,
    request: &BranchResumeCleanup,
) -> Result<Option<BranchCleanupWork>, JournalError> {
    validate_record(record, world)?;
    let claim = record.restore.as_ref().ok_or(JournalError::CorruptStore)?;
    let close = claim
        .branch_cleanup
        .iter()
        .find(|close| &close.request == request)
        .ok_or(JournalError::Conflict)?;
    let Some(installed) = &claim.branch_installed else {
        return Ok(None);
    };
    if close.removed.is_some() {
        return Ok(None);
    }
    let (action, vm) = activation_target(claim)?;
    if !world
        .sandbox_record(claim.local.sandbox)
        .is_some_and(|row| {
            !row.terminal
                && row.phase == core::Phase::Running
                && row.generation == claim.generation
                && row.current_vm == Some(vm)
                && row
                    .current_operation
                    .is_some_and(|op| op.id == claim.local.operation)
        })
    {
        return Ok(None);
    }
    let plan = claim
        .branch_install
        .as_ref()
        .ok_or(JournalError::CorruptStore)?;
    let installed_outcome = plan
        .permit()
        .selection
        .retained
        .iter()
        .zip(&installed.retained)
        .find_map(|(member, digest)| (*member == request.member).then_some(*digest))
        .ok_or(JournalError::CorruptStore)?;
    Ok(Some(BranchCleanupWork::new(
        action.clone(),
        work(record)?.with_branch_revocations(Vec::new()),
        BranchCleanupItem {
            member: request.member.clone(),
            installed_outcome,
        },
    )))
}

impl ControllerJournal {
    pub(crate) fn stage_branch_cleanup(
        &mut self,
        request: &BranchResumeCleanup,
        context: &AuthenticatedCenterContext,
    ) -> Result<(), JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let mut sources = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let index = restore_index(&tx, &sources, &request.resume, context)?;
        let record = &mut sources.records[index];
        validate_record(record, &tx.world())?;
        let claim = record.restore.as_mut().ok_or(JournalError::CorruptStore)?;
        claim.check_cleanup(request)?;
        if claim
            .branch_cleanup
            .iter()
            .any(|close| &close.request == request)
        {
            return Ok(());
        }
        claim.branch_cleanup.push(AppendedClose {
            request: request.clone(),
            removed: None,
        });
        claim.branch_cleanup.sort_unstable_by(|a, b| {
            a.request
                .member
                .target
                .sandbox
                .as_str()
                .cmp(b.request.member.target.sandbox.as_str())
        });
        claim.branch_receipt_at_ms = None;
        if claim.branch_installed.is_some() {
            fence(&tx, claim, std::slice::from_ref(&request.member), false)?;
        }
        codec::save(&tx, &sources, sources.max_sessions)?;
        tx.commit()
    }

    pub(crate) fn branch_cleanup_work(
        &mut self,
        request: &BranchResumeCleanup,
        context: &AuthenticatedCenterContext,
    ) -> Result<Option<BranchCleanupWork>, JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let sources = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let index = restore_index(&tx, &sources, &request.resume, context)?;
        cleanup_work(&sources.records[index], &tx.world(), request)
    }

    pub(crate) fn observed_branch_cleanup(
        &mut self,
        request: &BranchResumeCleanup,
        context: &AuthenticatedCenterContext,
    ) -> Result<Option<BranchResumeCleanupReceipt>, JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let sources = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let index = restore_index(&tx, &sources, &request.resume, context)?;
        let record = &sources.records[index];
        validate_record(record, &tx.world())?;
        let claim = record.restore.as_ref().ok_or(JournalError::CorruptStore)?;
        let close = claim
            .branch_cleanup
            .iter()
            .find(|close| &close.request == request)
            .ok_or(JournalError::Conflict)?;
        Ok(close.removed.map(|removed| BranchResumeCleanupReceipt {
            cleanup: request.clone(),
            removed,
        }))
    }

    pub(crate) fn finish_branch_cleanup(
        &mut self,
        receipt: &BranchResumeCleanupReceipt,
        context: &AuthenticatedCenterContext,
        original: &BranchCleanupWork,
    ) -> Result<(), JournalError> {
        let request = &receipt.cleanup;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let mut sources = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let index = restore_index(&tx, &sources, &request.resume, context)?;
        let record = &mut sources.records[index];
        let current = cleanup_work(record, &tx.world(), request)?;
        let claim = record.restore.as_mut().ok_or(JournalError::CorruptStore)?;
        let saved = claim
            .branch_cleanup
            .iter()
            .find(|close| &close.request == request)
            .ok_or(JournalError::Conflict)?;
        if saved.removed == Some(receipt.removed)
            && original.item().member == request.member
            && claim.activation.as_ref() == Some(original.action())
        {
            return Ok(());
        }
        if current.as_ref() != Some(original) || receipt.removed.as_bytes() == &[0; 32] {
            return Err(JournalError::InvalidHostEvidence);
        }
        fence(&tx, claim, std::slice::from_ref(&request.member), true)?;
        claim
            .branch_cleanup
            .iter_mut()
            .find(|close| &close.request == request)
            .ok_or(JournalError::CorruptStore)?
            .removed = Some(receipt.removed);
        codec::save(&tx, &sources, sources.max_sessions)?;
        tx.commit()
    }
}
