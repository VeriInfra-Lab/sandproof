//! Monotone cleanup on the original RestoreClaim and acknowledged target.
use super::{ControllerJournal, RestoreClaim, SourceWorkRecord, codec, validate_record, work};
use crate::{
    JournalError,
    application::branching::{BranchResumeMemberReceipt, BranchResumePermit, BranchSnapshotMember},
    capture::{BranchCleanupItem, BranchCleanupWork, BranchInstallEvidence},
    controller::{branching::close_restored_members, transaction::WorldTransaction},
};
use sandbox_controller_core as core;
use sandproof_protocol::{
    WorkAction,
    lifecycle::{AuthenticatedCenterContext, ContentDigest},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reconfirmation {
    permit: BranchResumePermit,
    cleaned: Vec<BranchResumeMemberReceipt>,
}

/// The center can discard more of the same frozen roster, but never restore
/// an earlier discard, change member identity or reorder a partition.
fn is_cleanup_successor(previous: &BranchResumePermit, revised: &BranchResumePermit) -> bool {
    if previous.resume != revised.resume
        || previous.frozen_members != revised.frozen_members
        || previous.selection.target_incarnation != revised.selection.target_incarnation
        || revised.selection.retained.len() >= previous.selection.retained.len()
    {
        return false;
    }
    let mut discard = previous
        .selection
        .discard
        .iter()
        .chain(
            previous
                .selection
                .retained
                .iter()
                .filter(|member| !revised.selection.retained.contains(member)),
        )
        .collect::<Vec<_>>();
    discard.sort_unstable_by(|a, b| a.target.sandbox.as_str().cmp(b.target.sandbox.as_str()));
    discard.into_iter().eq(&revised.selection.discard)
        && previous
            .selection
            .retained
            .iter()
            .filter(|member| revised.selection.retained.contains(member))
            .eq(&revised.selection.retained)
}

impl RestoreClaim {
    fn original_branch_permit(&self) -> Option<&BranchResumePermit> {
        self.branch_install
            .as_ref()
            .map(|original| original.permit())
    }

    pub(super) fn branch_revocations(&self) -> Vec<BranchSnapshotMember> {
        let (Some(revised), Some(original), Some(_)) = (
            &self.branch_cleanup,
            self.original_branch_permit(),
            &self.branch_installed,
        ) else {
            return Vec::new();
        };
        revised
            .permit
            .selection
            .discard
            .iter()
            .filter(|member| original.selection.retained.contains(member))
            .cloned()
            .collect()
    }

    pub(super) fn branch_result(
        &self,
        permit: &BranchResumePermit,
    ) -> Result<Option<BranchInstallEvidence>, JournalError> {
        let original = self
            .original_branch_permit()
            .ok_or(JournalError::Conflict)?;
        let Some(revised) = &self.branch_cleanup else {
            return if permit == original {
                Ok(self.branch_installed.clone())
            } else {
                Err(JournalError::Conflict)
            };
        };
        if &revised.permit != permit {
            return Err(JournalError::Conflict);
        }
        let Some(installed) = &self.branch_installed else {
            return Ok(None);
        };
        if revised.cleaned.len() != self.branch_revocations().len() {
            return Ok(None);
        }
        let retained = permit
            .selection
            .retained
            .iter()
            .map(|member| {
                outcome_for(&original.selection.retained, &installed.retained, member)
                    .ok_or(JournalError::CorruptStore)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let discard = permit
            .selection
            .discard
            .iter()
            .map(|member| {
                outcome_for(&original.selection.discard, &installed.discard, member)
                    .or_else(|| {
                        revised
                            .cleaned
                            .iter()
                            .find(|entry| &entry.member == member)
                            .map(|entry| entry.durable_outcome)
                    })
                    .ok_or(JournalError::CorruptStore)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(BranchInstallEvidence {
            decision: sha(&revised.permit)?,
            retained,
            discard,
        }))
    }
}

fn sha(value: &impl Serialize) -> serde_json::Result<ContentDigest> {
    Ok(ContentDigest::from_sha256(
        Sha256::digest(serde_json::to_vec(value)?).into(),
    ))
}

fn outcome_for(
    members: &[BranchSnapshotMember],
    evidence: &[ContentDigest],
    member: &BranchSnapshotMember,
) -> Option<ContentDigest> {
    members
        .iter()
        .zip(evidence)
        .find_map(|(saved, digest)| (saved == member).then_some(*digest))
}

pub(super) fn validate(claim: &RestoreClaim) -> Result<(), JournalError> {
    let Some(revised) = &claim.branch_cleanup else {
        return Ok(());
    };
    let original = claim
        .original_branch_permit()
        .ok_or(JournalError::CorruptStore)?;
    let revoked = claim.branch_revocations();
    let ordered = revoked
        .iter()
        .filter(|member| revised.cleaned.iter().any(|entry| entry.member == **member));
    if !is_cleanup_successor(original, &revised.permit)
        || !ordered.eq(revised.cleaned.iter().map(|entry| &entry.member))
        || revised
            .cleaned
            .iter()
            .any(|entry| entry.durable_outcome.as_bytes() == &[0; 32])
    {
        return Err(JournalError::CorruptStore);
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
    let permit = claim
        .original_branch_permit()
        .ok_or(JournalError::CorruptStore)?;
    close_restored_members(
        tx,
        members,
        &claim.intent.request.binding.node,
        (claim.local.sandbox, claim.local.owner, claim.generation, vm),
        permit.selection.target_incarnation,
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
    permit: &BranchResumePermit,
    context: &AuthenticatedCenterContext,
) -> Result<Option<usize>, JournalError> {
    let inbox = super::super::super::codec::load(tx)?.ok_or(JournalError::UnsupportedStore)?;
    super::super::super::authenticated(&inbox, &permit.resume, context)?;
    let (s, e) = inbox.find(&permit.resume)?.ok_or(JournalError::Conflict)?;
    let state = inbox.state(s, e);
    if !state.current || state.terminal {
        return Err(JournalError::Conflict);
    }
    Ok(sources.records.iter().position(|record| {
        record
            .restore
            .as_ref()
            .is_some_and(|claim| claim.intent == permit.resume)
    }))
}

fn cleanup_work(
    record: &SourceWorkRecord,
    world: &core::World,
    permit: &BranchResumePermit,
) -> Result<Option<BranchCleanupWork>, JournalError> {
    validate_record(record, world)?;
    let claim = record.restore.as_ref().ok_or(JournalError::CorruptStore)?;
    let (Some(revised), Some(installed)) = (&claim.branch_cleanup, &claim.branch_installed) else {
        return Ok(None);
    };
    if permit != &revised.permit {
        return Err(JournalError::Conflict);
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
    let original = claim
        .original_branch_permit()
        .ok_or(JournalError::CorruptStore)?;
    let items = claim
        .branch_revocations()
        .into_iter()
        .filter(|member| !revised.cleaned.iter().any(|entry| &entry.member == member))
        .map(|member| {
            let installed_outcome =
                outcome_for(&original.selection.retained, &installed.retained, &member)
                    .ok_or(JournalError::CorruptStore)?;
            Ok(BranchCleanupItem {
                member,
                installed_outcome,
            })
        })
        .collect::<Result<Vec<_>, JournalError>>()?;
    if items.is_empty() {
        return Ok(None);
    }
    Ok(Some(BranchCleanupWork::new(
        action.clone(),
        work(record)?,
        items,
    )))
}

impl ControllerJournal {
    /// Save the latest restricted center decision before any guest effect.
    /// The exact initial activation can still reconcile on the same target.
    pub(crate) fn stage_branch_cleanup(
        &mut self,
        permit: &BranchResumePermit,
        context: &AuthenticatedCenterContext,
    ) -> Result<(BranchResumePermit, Vec<BranchSnapshotMember>), JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let mut sources = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let Some(index) = restore_index(&tx, &sources, permit, context)? else {
            return Ok((permit.clone(), Vec::new()));
        };
        let record = &mut sources.records[index];
        validate_record(record, &tx.world())?;
        let claim = record.restore.as_mut().ok_or(JournalError::CorruptStore)?;
        let original = claim
            .original_branch_permit()
            .cloned()
            .ok_or(JournalError::Conflict)?;
        let current = claim
            .branch_cleanup
            .as_ref()
            .map_or(&original, |revised| &revised.permit);
        if permit == current {
            return Ok((original, claim.branch_revocations()));
        }
        if !is_cleanup_successor(current, permit) {
            return Err(JournalError::Conflict);
        }
        let cleaned = claim
            .branch_cleanup
            .take()
            .map_or_else(Vec::new, |old| old.cleaned);
        claim.branch_cleanup = Some(Box::new(Reconfirmation {
            permit: permit.clone(),
            cleaned,
        }));
        claim.branch_receipt_at_ms = None;
        let revoked = claim.branch_revocations();
        fence(&tx, claim, &revoked, false)?;
        codec::save(&tx, &sources, sources.max_sessions)?;
        tx.commit()?;
        Ok((original, revoked))
    }

    pub(crate) fn branch_cleanup_work(
        &mut self,
        permit: &BranchResumePermit,
        context: &AuthenticatedCenterContext,
    ) -> Result<Option<BranchCleanupWork>, JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let sources = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let Some(index) = restore_index(&tx, &sources, permit, context)? else {
            return Ok(None);
        };
        cleanup_work(&sources.records[index], &tx.world(), permit)
    }

    pub(crate) fn finish_branch_cleanup(
        &mut self,
        permit: &BranchResumePermit,
        context: &AuthenticatedCenterContext,
        original: &BranchCleanupWork,
        receipts: Vec<BranchResumeMemberReceipt>,
    ) -> Result<(), JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let mut sources = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let index = restore_index(&tx, &sources, permit, context)?.ok_or(JournalError::Conflict)?;
        let record = &mut sources.records[index];
        if !receipts
            .iter()
            .map(|entry| &entry.member)
            .eq(original.items().iter().map(|item| &item.member))
            || receipts
                .iter()
                .any(|entry| entry.durable_outcome.as_bytes() == &[0; 32])
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        let current = cleanup_work(record, &tx.world(), permit)?;
        let claim = record.restore.as_ref().ok_or(JournalError::CorruptStore)?;
        if current.is_none()
            && claim.activation.as_ref() == Some(original.action())
            && work(record)? == *original.restore()
            && claim.branch_cleanup.as_ref().is_some_and(|revised| {
                &revised.permit == permit
                    && receipts
                        .iter()
                        .all(|receipt| revised.cleaned.contains(receipt))
            })
        {
            return Ok(());
        }
        if current.as_ref() != Some(original) {
            return Err(JournalError::InvalidHostEvidence);
        }
        let members = receipts
            .iter()
            .map(|receipt| receipt.member.clone())
            .collect::<Vec<_>>();
        let claim = record.restore.as_mut().ok_or(JournalError::CorruptStore)?;
        fence(&tx, claim, &members, true)?;
        let revised = claim
            .branch_cleanup
            .as_mut()
            .ok_or(JournalError::CorruptStore)?;
        revised.cleaned.extend(receipts);
        revised.cleaned.sort_unstable_by(|a, b| {
            a.member
                .target
                .sandbox
                .as_str()
                .cmp(b.member.target.sandbox.as_str())
        });
        codec::save(&tx, &sources, sources.max_sessions)?;
        tx.commit()
    }
}
