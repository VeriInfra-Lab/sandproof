//! Whole-machine branch decisions in the original business envelope.
use super::{Envelope, SharedBusinessAuthority, branching::map_error};
use crate::{
    application::authority_error,
    branch_batch::{FrozenBranches, ResumeInstall},
};
use sandproof_api::PortError;
use sandproof_center_core::{DecisionError, SessionPhase};
use sandproof_center_store::authority::{AuthorityError, AuthorityState};
use sandproof_controller_service::application::branching::{
    BranchFreezeReceipt, BranchResumeCleanup, BranchResumeCleanupReceipt,
    BranchResumeMemberReceipt, BranchResumePermit, BranchResumeReceipt, BranchResumeSelection,
    BranchSnapshot, BranchSnapshotMember,
};
use sandproof_protocol::{
    checkpoint::restore::RestoreRouteIdentity,
    internal::NodeIdentity,
    lifecycle::{
        AcceptedLifecycleIntent, ContentDigest, CurrentResumeReadiness, LifecycleOperation,
        ResumeObservation, UnloadObservation,
    },
};

impl SharedBusinessAuthority {
    pub(crate) fn persisted_frozen_unload(
        &self,
        intent: &AcceptedLifecycleIntent,
    ) -> Result<Option<BranchSnapshot>, PortError> {
        Ok(self
            .snapshot()?
            .metadata
            .branch_batches
            .as_ref()
            .and_then(|batches| batches.frozen_unload(intent))
            .map(|row| row.snapshot.clone()))
    }

    pub(crate) fn has_frozen_resume(
        &self,
        intent: &AcceptedLifecycleIntent,
    ) -> Result<bool, PortError> {
        Ok(self
            .snapshot()?
            .metadata
            .branch_batches
            .as_ref()
            .is_some_and(|batches| batches.frozen_resume(intent).is_some()))
    }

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

    /// Persist the first install permission before handing it to the host.
    /// Later closes keep this permission byte-for-byte and append removal work.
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
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let current = authority.snapshot_envelope().map_err(authority_error)?;
        let selection = permit(&current, resume, now_ms).map_err(authority_error)?;
        if selection.expired {
            return Err(PortError::Conflict);
        }
        if let Some(install) = selection.install {
            return Ok(install.permit.clone());
        }
        let plan = selection.current;
        let digest = plan.digest().map_err(|_| PortError::Invalid)?;
        authority
            .decide(|_| {
                let mut next = current;
                next.metadata
                    .branch_batches
                    .as_mut()
                    .ok_or(DecisionError::NotFound)?
                    .install_resume(ResumeInstall::new(plan.clone(), digest))
                    .map_err(map_error)?;
                Ok((next, plan))
            })
            .map_err(authority_error)
    }

    /// Read the durable publication outcome after losing the host or center reply.
    ///
    /// # Errors
    /// Foreign, superseded or uncertain authority cannot confirm publication.
    pub fn branch_resume_publication(
        &self,
        node: &NodeIdentity,
        resume: &AcceptedLifecycleIntent,
    ) -> Result<Option<ContentDigest>, PortError> {
        if node != &resume.request.binding.node {
            return Err(PortError::Conflict);
        }
        let current = self.snapshot()?;
        require_resume_target(&current, resume).map_err(|error| authority_error(error.into()))?;
        let frozen = current
            .metadata
            .branch_batches
            .as_ref()
            .and_then(|batches| batches.frozen_resume(resume))
            .ok_or(PortError::NotFound)?;
        Ok(frozen.publication_receipt)
    }

    /// Give the original host its monotone retained/discard projection for
    /// this activation. The first install permit remains unchanged.
    ///
    /// # Errors
    /// Missing, superseded, foreign and uncertain authority cannot issue work.
    pub fn branch_resume_cleanup_permit(
        &self,
        node: &NodeIdentity,
        resume: &AcceptedLifecycleIntent,
    ) -> Result<BranchResumePermit, PortError> {
        let current = self.snapshot()?;
        let frozen = cleanup_source(&current, node, resume)?;
        let install = frozen.install.as_ref().ok_or(PortError::NotFound)?;
        Ok(install.cleanup_permit(&frozen.snapshot))
    }

    /// Read only the still-pending appended removals on this original target.
    ///
    /// # Errors
    /// Missing, superseded, foreign and uncertain authority cannot issue work.
    pub fn branch_resume_cleanup_work(
        &self,
        node: &NodeIdentity,
        resume: &AcceptedLifecycleIntent,
    ) -> Result<Vec<BranchResumeCleanup>, PortError> {
        let current = self.snapshot()?;
        let frozen = cleanup_source(&current, node, resume)?;
        Ok(frozen.install.as_ref().ok_or(PortError::NotFound)?.work())
    }

    /// Settle only the original appended close, once the new generation has
    /// given positive evidence of actual removal.
    ///
    /// # Errors
    /// Unknown, wrong generation, wrong member and contradictory evidence
    /// leave responsibility with the original close.
    pub fn confirm_branch_resume_cleanup(
        &self,
        node: &NodeIdentity,
        receipt: &BranchResumeCleanupReceipt,
    ) -> Result<(), PortError> {
        let resume = &receipt.cleanup.resume;
        if node != &resume.request.binding.node || !nonzero(&receipt.removed) {
            return Err(PortError::Conflict);
        }
        let digest = receipt_digest(receipt)?;
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        authority.snapshot_envelope().map_err(authority_error)?;
        authority
            .decide(|current| {
                require_resume_target(current, resume)?;
                let mut next = current.clone();
                next.metadata
                    .branch_batches
                    .as_mut()
                    .ok_or(DecisionError::NotFound)?
                    .settle_resume_close(&receipt.cleanup, digest)
                    .map_err(map_error)?;
                if let Some(old) = &receipt.cleanup.member.restored {
                    next.metadata
                        .checkpoints
                        .as_mut()
                        .ok_or(DecisionError::Conflict)?
                        .transfer_resumed_branch_port(old, digest)?;
                }
                next.metadata.reconcile_historical_branch_executions();
                Ok((next, ()))
            })
            .map_err(authority_error)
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
        self.confirm_branch_resume_inner(node, receipt, &[], now, false)
    }

    pub(crate) fn confirm_branch_resume_ready(
        &self,
        node: &NodeIdentity,
        receipt: &BranchResumeReceipt,
        now: impl FnOnce() -> Result<u64, PortError>,
    ) -> Result<(), PortError> {
        self.confirm_branch_resume_inner(node, receipt, &[], now, true)
    }

    /// Publish selected members using exact target-parent listener identities
    /// provided by the authenticated host's whole-machine Resume readback.
    ///
    /// # Errors
    /// Missing, mismatched, stale or incomplete successor evidence leaves
    /// publication and current route authorization pending.
    pub fn confirm_branch_resume_selected(
        &self,
        node: &NodeIdentity,
        receipt: &BranchResumeReceipt,
        restored_routes: &[RestoreRouteIdentity],
        now: impl FnOnce() -> Result<u64, PortError>,
    ) -> Result<(), PortError> {
        self.confirm_branch_resume_inner(node, receipt, restored_routes, now, true)
    }

    fn confirm_branch_resume_inner(
        &self,
        node: &NodeIdentity,
        receipt: &BranchResumeReceipt,
        restored_routes: &[RestoreRouteIdentity],
        now: impl FnOnce() -> Result<u64, PortError>,
        require_settled_closes: bool,
    ) -> Result<(), PortError> {
        let resume = &receipt.permit.resume;
        let observation = &receipt.observation;
        let CurrentResumeReadiness::Observed { facts } = &observation.readiness else {
            return Err(PortError::Conflict);
        };
        if node != &resume.request.binding.node
            || observation.request != *resume
            || observation.current_request != *resume
            || !complete_evidence(&receipt.discard_receipts, &receipt.permit.selection.discard)
        {
            return Err(PortError::Conflict);
        }
        let digest = if restored_routes.is_empty() {
            receipt_digest(receipt)?
        } else {
            receipt_digest(&("branch-resume-selected-v1", receipt, restored_routes))?
        };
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
                if frozen.publication_receipt == Some(digest) {
                    return Ok((current.clone(), ()));
                }
                let install = frozen.install.as_ref().ok_or(DecisionError::Conflict)?;
                let reconciled = receipt.permit != install.permit
                    && receipt.permit == install.cleanup_permit(&frozen.snapshot);
                if frozen.publication_receipt.is_some() {
                    if !reconciled {
                        return Err(DecisionError::Conflict.into());
                    }
                    require_resume_target(current, resume)?;
                    let mut next = current.clone();
                    settle_reconciled_receipts(&mut next, receipt, install, digest)?;
                    next.metadata.reconcile_historical_branch_executions();
                    return Ok((next, ()));
                }
                if require_settled_closes && install.pending() {
                    return Err(DecisionError::Conflict.into());
                }
                let now_ms = now().map_err(super::to_authority)?;
                let selected = permit(current, resume, now_ms)?;
                if (!reconciled && install.permit != receipt.permit)
                    || selected.expired
                    || now_ms < facts.observed_at_ms
                    || now_ms >= facts.end_at_ms
                    || !valid_install_receipts(receipt, &selected.current.selection, install)
                {
                    return Err(DecisionError::Conflict.into());
                }
                resumed_routes(restored_routes, &selected.current.selection)?;
                let center = current
                    .center
                    .accept_lifecycle_resume_observation(observation)?;
                let mut next = current.with_center(center);
                if reconciled {
                    settle_reconciled_receipts(&mut next, receipt, install, digest)?;
                }
                next.metadata
                    .branch_batches
                    .as_mut()
                    .ok_or(DecisionError::NotFound)?
                    .publish_resumed(
                        resume,
                        &selected.current.selection,
                        &install.permit.selection.discard,
                        restored_routes,
                        digest,
                    )
                    .map_err(map_error)?;
                transfer_member_ports(
                    &mut next,
                    install
                        .permit
                        .selection
                        .discard
                        .iter()
                        .chain(&selected.current.selection.retained),
                    digest,
                )?;
                next.metadata.reconcile_historical_branch_executions();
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
        if frozen.is_some_and(|row| row.capture_receipt.is_none())
            && (observation.outcome.unloaded().is_some()
                || observation.outcome.continued().is_some())
        {
            // A base-VM observation cannot prove that all old branch pins thawed.
            return Err(DecisionError::Conflict.into());
        }
        let center = current
            .center
            .accept_lifecycle_unload_observation(observation, now_ms)?;
        if center == current.center {
            return Ok(());
        }
        authority.decide(|_| Ok((current.with_center(center), ())))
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
    let snapshot = observe_current_branch_snapshot(&next, &intent, source_incarnation)?;
    next.metadata
        .branch_batches
        .as_mut()
        .ok_or(DecisionError::Conflict)?
        .freeze(snapshot)
        .map_err(map_error)?;
    Ok((next, intent))
}

pub(super) fn observe_current_branch_snapshot(
    current: &Envelope,
    unload: &AcceptedLifecycleIntent,
    incarnation: sandproof_protocol::lifecycle::IncarnationId,
) -> Result<BranchSnapshot, DecisionError> {
    let batches = current
        .metadata
        .branch_batches
        .as_ref()
        .ok_or(DecisionError::Conflict)?;
    let original = batches
        .observe_branch_snapshot(unload, incarnation)
        .map_err(map_error)?;
    let Some(checkpoints) = current.metadata.checkpoints.as_ref() else {
        return Ok(original);
    };
    let mut members = original.members().to_vec();
    for member in &mut members {
        member.restored = checkpoints.frozen_branch_route(
            &member.selector,
            &unload.request.binding.node,
            batches.resumed_for_member(&member.selector),
        )?;
    }
    BranchSnapshot::from_observation(unload, members).ok_or(DecisionError::Conflict)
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

struct ResumeCandidates<'a> {
    current: BranchResumePermit,
    install: Option<&'a ResumeInstall>,
    expired: bool,
}

fn permit<'a>(
    current: &'a Envelope,
    resume: &AcceptedLifecycleIntent,
    now_ms: u64,
) -> Result<ResumeCandidates<'a>, AuthorityError> {
    let frozen = current
        .metadata
        .branch_batches
        .as_ref()
        .and_then(|batches| batches.frozen_resume(resume))
        .filter(|row| row.capture_receipt.is_some() && row.publication_receipt.is_none())
        .ok_or(DecisionError::NotFound)?;
    let (selection, expired) = select_branches_at(current, &frozen.snapshot, resume, now_ms)?;
    Ok(ResumeCandidates {
        current: BranchResumePermit {
            resume: resume.clone(),
            frozen_members: frozen
                .snapshot
                .digest()
                .map_err(|_| DecisionError::Invalid)?,
            selection,
        },
        install: frozen
            .install
            .as_ref()
            .filter(|install| &install.permit.resume == resume),
        expired,
    })
}

pub(super) fn select_branches(
    current: &Envelope,
    snapshot: &BranchSnapshot,
    resume: &AcceptedLifecycleIntent,
    now_ms: u64,
) -> Result<BranchResumeSelection, DecisionError> {
    select_branches_at(current, snapshot, resume, now_ms).map(|(selection, _)| selection)
}

fn select_branches_at(
    current: &Envelope,
    snapshot: &BranchSnapshot,
    resume: &AcceptedLifecycleIntent,
    now_ms: u64,
) -> Result<(BranchResumeSelection, bool), DecisionError> {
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
    let expired = now_ms >= facts.end_at_ms;
    let batches = current
        .metadata
        .branch_batches
        .as_ref()
        .ok_or(DecisionError::Conflict)?;
    let selection = batches
        .select_resumed_branches(snapshot, target, !expired)
        .map_err(map_error)?;
    if let Some(checkpoints) = current.metadata.checkpoints.as_ref() {
        for member in &selection.retained {
            if checkpoints.frozen_branch_route(
                &member.selector,
                &binding.node,
                batches.resumed_for_member(&member.selector),
            )? != member.restored
            {
                return Err(DecisionError::Conflict);
            }
        }
    }
    Ok((selection, expired))
}

fn cleanup_source<'a>(
    current: &'a Envelope,
    node: &NodeIdentity,
    resume: &AcceptedLifecycleIntent,
) -> Result<&'a FrozenBranches, PortError> {
    if node != &resume.request.binding.node {
        return Err(PortError::Conflict);
    }
    require_resume_target(current, resume).map_err(|error| authority_error(error.into()))?;
    current
        .metadata
        .branch_batches
        .as_ref()
        .and_then(|batches| batches.frozen_resume(resume))
        .filter(|row| {
            row.install
                .as_ref()
                .is_some_and(|install| &install.permit.resume == resume)
        })
        .ok_or(PortError::NotFound)
}

fn settle_reconciled_receipts(
    next: &mut Envelope,
    receipt: &BranchResumeReceipt,
    install: &ResumeInstall,
    digest: ContentDigest,
) -> Result<(), AuthorityError> {
    let batches = next
        .metadata
        .branch_batches
        .as_mut()
        .ok_or(DecisionError::NotFound)?;
    for proof in &receipt.discard_receipts {
        if install.has_close(&proof.member) {
            let close = BranchResumeCleanupReceipt {
                cleanup: install.request(&proof.member),
                removed: proof.durable_outcome,
            };
            let digest = receipt_digest(&close).map_err(super::to_authority)?;
            batches
                .settle_resume_close(&close.cleanup, digest)
                .map_err(map_error)?;
        }
    }
    transfer_member_ports(
        next,
        receipt.discard_receipts.iter().map(|proof| &proof.member),
        digest,
    )?;
    Ok(())
}

fn transfer_member_ports<'a>(
    next: &mut Envelope,
    members: impl Iterator<Item = &'a BranchSnapshotMember>,
    digest: ContentDigest,
) -> Result<(), DecisionError> {
    for old in members.filter_map(|member| member.restored.as_ref()) {
        next.metadata
            .checkpoints
            .as_mut()
            .ok_or(DecisionError::Conflict)?
            .transfer_resumed_branch_port(old, digest)?;
    }
    Ok(())
}

fn require_resume_target(
    current: &Envelope,
    resume: &AcceptedLifecycleIntent,
) -> Result<(), DecisionError> {
    let binding = &resume.request.binding;
    let parent = current
        .center
        .lifecycle_session(&binding.key.owner, &binding.session)
        .ok_or(DecisionError::NotFound)?;
    if parent.current_execution_origin() != Some(resume)
        || !matches!(
            parent.phase(),
            SessionPhase::Resuming | SessionPhase::Running | SessionPhase::Renewing
        )
    {
        return Err(DecisionError::Conflict);
    }
    Ok(())
}

fn resumed_routes(
    supplied: &[RestoreRouteIdentity],
    selection: &BranchResumeSelection,
) -> Result<(), DecisionError> {
    let origins = selection
        .retained
        .iter()
        .filter_map(|member| member.restored.as_ref());
    if origins.clone().count() != supplied.len() {
        return Err(DecisionError::Conflict);
    }
    for (original, route) in origins.zip(supplied) {
        let mut expected = original.execution.clone();
        expected.incarnation = selection.target_incarnation;
        if route.operation != original.operation
            || route.execution != expected
            || route.port != original.port
            || route.listener == original.listener
            || !nonzero(&route.listener)
        {
            return Err(DecisionError::Conflict);
        }
    }
    Ok(())
}

fn valid_install_receipts(
    receipt: &BranchResumeReceipt,
    current: &BranchResumeSelection,
    install: &ResumeInstall,
) -> bool {
    let original = &install.permit.selection;
    // A revoked member may already have disappeared before the install readback.
    // Only the center's durable appended close can account for an omitted member.
    let mut retained = receipt.retained_receipts.iter().peekable();
    for member in &original.retained {
        let confirmed = retained
            .peek()
            .is_some_and(|proof| &proof.member == member && nonzero(&proof.durable_outcome));
        if confirmed {
            retained.next();
        }
        if current.retained.contains(member) {
            if !confirmed {
                return false;
            }
        } else if !install.has_close(member) {
            return false;
        }
    }
    retained.next().is_none()
        && current
            .retained
            .iter()
            .all(|member| original.retained.contains(member))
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
