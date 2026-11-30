//! Whole-machine branch decisions in the original business envelope.
use super::{Envelope, SharedBusinessAuthority, branching::map_error};
use crate::application::authority_error;
use sandproof_api::PortError;
use sandproof_center_core::{DecisionError, SessionPhase};
use sandproof_center_store::authority::{AuthorityError, AuthorityState};
use sandproof_controller_service::application::branching::{
    BranchFreezeReceipt, BranchResumeMemberReceipt, BranchResumePermit, BranchResumeReceipt,
    BranchResumeSelection, BranchSnapshot, BranchSnapshotMember,
};
use sandproof_protocol::{
    internal::NodeIdentity,
    lifecycle::{
        AcceptedLifecycleIntent, ContentDigest, CurrentResumeReadiness, LifecycleOperation,
        ResumeObservation, UnloadObservation,
    },
};

impl SharedBusinessAuthority {
    /// Commit the original complete capture and the authenticated host's
    /// matching drain receipt in the same transaction.
    ///
    /// # Errors
    /// An unbound, incomplete, conflicting or uncertain capture is not published.
    pub fn confirm_frozen_branch_unload(
        &self,
        node: &NodeIdentity,
        receipt: &BranchFreezeReceipt,
        now_ms: u64,
    ) -> Result<(), PortError> {
        let observation = &receipt.observation;
        let unload = &observation.request;
        if node != &unload.request.binding.node
            || !nonzero(&receipt.drained)
            || observation.outcome.unloaded().is_none()
        {
            return Err(PortError::Conflict);
        }
        let digest = receipt_digest(receipt)?;
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        authority.snapshot_envelope().map_err(authority_error)?;
        authority
            .decide(|current| {
                let frozen = current
                    .metadata
                    .branch_batches
                    .as_ref()
                    .and_then(|batches| batches.frozen_unload(unload))
                    .ok_or(DecisionError::NotFound)?;
                if frozen.capture_receipt == Some(digest) {
                    return Ok((current.clone(), ()));
                }
                if frozen.capture_receipt.is_some()
                    || frozen.snapshot.digest().ok() != Some(receipt.frozen_members)
                {
                    return Err(DecisionError::Conflict.into());
                }
                let center = current
                    .center
                    .accept_lifecycle_unload_observation(observation, now_ms)?;
                let mut next = current.with_center(center);
                next.metadata
                    .branch_batches
                    .as_mut()
                    .ok_or(DecisionError::Invalid)?
                    .confirm_freeze(unload, digest)
                    .map_err(map_error)?;
                Ok((next, ()))
            })
            .map_err(authority_error)
    }

    /// Read work against the same immutable source and the current ledger.
    ///
    /// # Errors
    /// Unknown, stale, foreign and already published work cannot grant permission.
    pub fn branch_resume_permit(
        &self,
        node: &NodeIdentity,
        resume: &AcceptedLifecycleIntent,
        now_ms: u64,
    ) -> Result<BranchResumePermit, PortError> {
        if node != &resume.request.binding.node {
            return Err(PortError::Conflict);
        }
        permit(&self.snapshot()?, resume, now_ms).map_err(authority_error)
    }

    /// Publish the exact new runtime and branch routes together, or leave
    /// the original operation and its charge pending.
    ///
    /// # Errors
    /// Changed membership, stale execution, expired lease, incomplete host
    /// evidence or unknown authority cannot advance publication.
    pub fn confirm_branch_resume(
        &self,
        node: &NodeIdentity,
        receipt: &BranchResumeReceipt,
        now: impl FnOnce() -> Result<u64, PortError>,
    ) -> Result<(), PortError> {
        let resume = &receipt.permit.resume;
        let observation = &receipt.observation;
        let CurrentResumeReadiness::Observed { facts } = &observation.readiness else {
            return Err(PortError::Conflict);
        };
        if node != &resume.request.binding.node
            || observation.request != *resume
            || observation.current_request != *resume
            || !complete_evidence(
                &receipt.retained_receipts,
                &receipt.permit.selection.retained,
            )
            || !complete_evidence(&receipt.discard_receipts, &receipt.permit.selection.discard)
        {
            return Err(PortError::Conflict);
        }
        let digest = receipt_digest(receipt)?;
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        authority.snapshot_envelope().map_err(authority_error)?;
        authority
            .decide(|current| {
                let frozen = current
                    .metadata
                    .branch_batches
                    .as_ref()
                    .and_then(|batches| batches.frozen_resume(resume))
                    .ok_or(DecisionError::NotFound)?;
                if let Some(saved) = frozen.publication_receipt {
                    return if saved == digest {
                        Ok((current.clone(), ()))
                    } else {
                        Err(DecisionError::Conflict.into())
                    };
                }
                let now_ms = now().map_err(super::to_authority)?;
                let selected = permit(current, resume, now_ms)?;
                if selected != receipt.permit
                    || now_ms < facts.observed_at_ms
                    || now_ms >= facts.end_at_ms
                {
                    return Err(DecisionError::Conflict.into());
                }
                let center = current
                    .center
                    .accept_lifecycle_resume_observation(observation)?;
                let mut next = current.with_center(center);
                next.metadata
                    .branch_batches
                    .as_mut()
                    .ok_or(DecisionError::Invalid)?
                    .publish_resumed(resume, &selected.selection, digest)
                    .map_err(map_error)?;
                Ok((next, ()))
            })
            .map_err(authority_error)
    }

    // Keep the original ordinary lifecycle paths fenced for a frozen intent.
    pub(super) fn commit_unload_observation(
        &self,
        observation: &UnloadObservation,
        now_ms: u64,
    ) -> Result<(), AuthorityError> {
        let unload = &observation.request;
        let mut authority = self
            .0
            .lock()
            .map_err(|_| AuthorityError::RecoveryRequired)?;
        let current = authority.snapshot_envelope()?;
        let frozen = current
            .metadata
            .branch_batches
            .as_ref()
            .and_then(|batches| batches.frozen_unload(unload));
        if observation.outcome.unloaded().is_some()
            && frozen.is_some_and(|row| row.capture_receipt.is_none())
        {
            return Err(DecisionError::Conflict.into());
        }
        let center = current
            .center
            .accept_lifecycle_unload_observation(observation, now_ms)?;
        if center == current.center {
            return Ok(());
        }
        let continued = frozen.is_some() && observation.outcome.continued().is_some();
        let mut next = current.with_center(center);
        if continued {
            next.metadata
                .branch_batches
                .as_mut()
                .ok_or(DecisionError::Invalid)?
                .continue_original(unload);
        }
        authority.decide(|_| Ok((next, ())))
    }

    pub(super) fn commit_resume_observation(
        &self,
        observation: &ResumeObservation,
    ) -> Result<(), AuthorityError> {
        let mut authority = self
            .0
            .lock()
            .map_err(|_| AuthorityError::RecoveryRequired)?;
        let current = authority.snapshot_envelope()?;
        guard_resume_publication(&current, observation)?;
        let center = current
            .center
            .accept_lifecycle_resume_observation(observation)?;
        if center == current.center {
            return Ok(());
        }
        authority.decide(|_| Ok((current.with_center(center), ())))
    }
}

pub(super) fn freeze_unload(
    mut next: Envelope,
    intent: AcceptedLifecycleIntent,
) -> Result<(Envelope, AcceptedLifecycleIntent), AuthorityError> {
    let LifecycleOperation::Unload {
        source_incarnation, ..
    } = intent.request.operation
    else {
        return Err(DecisionError::Invalid.into());
    };
    let ledger = next
        .metadata
        .branch_batches
        .as_mut()
        .ok_or(DecisionError::Conflict)?;
    let snapshot = ledger
        .observe_branch_snapshot(&intent, source_incarnation)
        .map_err(map_error)?;
    ledger.freeze(snapshot).map_err(map_error)?;
    Ok((next, intent))
}

pub(super) fn guard_resume_publication(
    current: &Envelope,
    observation: &ResumeObservation,
) -> Result<(), DecisionError> {
    if matches!(
        &observation.readiness,
        CurrentResumeReadiness::Observed { .. }
    ) && current
        .metadata
        .branch_batches
        .as_ref()
        .and_then(|batches| batches.frozen_resume(&observation.request))
        .is_some_and(|row| row.publication_receipt.is_none())
    {
        return Err(DecisionError::Conflict);
    }
    Ok(())
}

fn permit(
    current: &Envelope,
    resume: &AcceptedLifecycleIntent,
    now_ms: u64,
) -> Result<BranchResumePermit, AuthorityError> {
    let frozen = current
        .metadata
        .branch_batches
        .as_ref()
        .and_then(|batches| batches.frozen_resume(resume))
        .filter(|row| row.capture_receipt.is_some() && row.publication_receipt.is_none())
        .ok_or(DecisionError::NotFound)?;
    Ok(BranchResumePermit {
        resume: resume.clone(),
        frozen_members: frozen
            .snapshot
            .digest()
            .map_err(|_| DecisionError::Invalid)?,
        selection: select_branches(current, &frozen.snapshot, resume, now_ms)?,
    })
}

pub(super) fn select_branches(
    current: &Envelope,
    snapshot: &BranchSnapshot,
    resume: &AcceptedLifecycleIntent,
    now_ms: u64,
) -> Result<BranchResumeSelection, DecisionError> {
    let target = snapshot
        .resume_incarnation(resume)
        .ok_or(DecisionError::Conflict)?;
    let LifecycleOperation::Resume {
        manifest_digest, ..
    } = resume.request.operation
    else {
        return Err(DecisionError::Conflict);
    };
    let binding = &resume.request.binding;
    let parent = current
        .center
        .lifecycle_session(&binding.key.owner, &binding.session)
        .ok_or(DecisionError::NotFound)?;
    if parent.phase() != SessionPhase::Resuming
        || parent
            .operations()
            .last()
            .is_none_or(|row| row.intent() != resume)
    {
        return Err(DecisionError::Conflict);
    }
    let facts = parent
        .operations()
        .iter()
        .find(|row| row.intent() == snapshot.unload())
        .and_then(|row| row.unloaded())
        .and_then(|observation| observation.outcome.unloaded())
        .filter(|facts| facts.manifest_digest == manifest_digest)
        .ok_or(DecisionError::Conflict)?;
    if now_ms < facts.started_at_ms || !current.center.node_is_reachable(&binding.node, now_ms) {
        return Err(DecisionError::Conflict);
    }
    current
        .metadata
        .branch_batches
        .as_ref()
        .ok_or(DecisionError::Conflict)?
        .select_resumed_branches(snapshot, target, now_ms < facts.end_at_ms)
        .map_err(map_error)
}

fn nonzero(digest: &ContentDigest) -> bool {
    *digest.as_bytes() != [0; 32]
}

fn complete_evidence(
    receipts: &[BranchResumeMemberReceipt],
    members: &[BranchSnapshotMember],
) -> bool {
    receipts.len() == members.len()
        && receipts
            .iter()
            .zip(members)
            .all(|(receipt, member)| &receipt.member == member && nonzero(&receipt.durable_outcome))
}

fn receipt_digest(value: &impl serde::Serialize) -> Result<ContentDigest, PortError> {
    let encoded = serde_json::to_vec(value).map_err(|_| PortError::Invalid)?;
    let digest = ring::digest::digest(&ring::digest::SHA256, &encoded);
    Ok(ContentDigest::from_sha256(
        digest.as_ref().try_into().map_err(|_| PortError::Invalid)?,
    ))
}
