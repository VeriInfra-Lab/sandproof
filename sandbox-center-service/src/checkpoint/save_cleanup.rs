//! Redis transition for the original Save failure and its independent guest closure.

use super::{CheckpointLedger, CheckpointPlan, HostDisposition, Progress, Record, SaveExitAnchor};
use sandproof_center_core::{CenterState, DecisionError, SessionPhase};
use sandproof_controller_service::application::branching::{
    BranchBatchIdentity, BranchControlAction, BranchControlRequest, BranchTarget,
};
use sandproof_protocol::{
    checkpoint::{
        Action, Failure, TargetId,
        host::{SaveCleanup, SaveDispatch, SaveExitCleanup},
    },
    internal::NodeIdentity,
    lifecycle::{
        ContentDigest, LifecycleAccessIdentity, LifecycleOperation, OperationKey,
        TerminalLifecycleObservation, TerminalStatus,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SaveBranchExit {
    operation: OperationKey,
    batch: BranchBatchIdentity,
    target: BranchTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    released_on: Option<LifecycleAccessIdentity>,
}

impl SaveBranchExit {
    fn matches_release(&self, request: &BranchControlRequest) -> bool {
        self.operation == request.operation
            && self.batch == request.batch
            && request.targets.contains(&self.target)
            && matches!(&request.action, BranchControlAction::Release { branch: Some(branch) }
                if branch == &self.target.sandbox)
    }
}

fn digest(evidence: impl Serialize) -> Result<ContentDigest, DecisionError> {
    let bytes = serde_json::to_vec(&evidence).map_err(|_| DecisionError::Invalid)?;
    Ok(ContentDigest::from_sha256(Sha256::digest(bytes).into()))
}

fn host_cleanup_digest(receipt: &SaveCleanup) -> Result<ContentDigest, DecisionError> {
    digest((
        "save-host-cleanup",
        &receipt.intent,
        receipt.manifest,
        receipt.host_cleanup,
    ))
}

impl Record {
    pub(crate) fn with_save_exit_cleanup(
        &self,
        host: &NodeIdentity,
        receipt: &SaveExitCleanup,
        now_ms: u64,
        result_retention_ms: u64,
    ) -> Result<Option<Self>, DecisionError> {
        let original = crate::checkpoint_dispatch::save_intent(&self.plan)
            .map_err(|_| DecisionError::Conflict)?;
        if &original.node != host || !receipt.matches(&original) {
            return Err(DecisionError::Conflict);
        }
        let prior = receipt
            .prior_host_cleanup
            .as_ref()
            .ok_or(DecisionError::Conflict)?;
        let disposition = HostDisposition::Cleaned {
            reason: Failure::TargetEnded,
            evidence: digest(("save-source-exit-closure-v1", receipt))?,
        };
        match &self.progress {
            Progress::Claimed {
                exit_anchor: Some(anchor),
                ..
            } if anchor.parent == receipt.parent && anchor.confirmed_exit() => {
                // A lost first reply can be recovered from the authenticated
                // old host. Preserve its host-only fact before terminal CAS.
                return self.with_save_cleanup(host, prior, now_ms, result_retention_ms);
            }
            Progress::SaveCleaningUp {
                evidence,
                exit_anchor: Some(anchor),
            } if host_cleanup_digest(prior)? == *evidence
                && anchor.parent == receipt.parent
                && anchor.confirmed_exit() => {}
            Progress::Finished {
                disposition: previous,
                ..
            } if *previous == disposition => {
                return Ok(None);
            }
            _ => return Err(DecisionError::Conflict),
        }
        let mut next = self.clone();
        next.progress = Progress::Finished {
            disposition,
            result_expires_at_ms: now_ms
                .checked_add(result_retention_ms)
                .ok_or(DecisionError::Invalid)?,
        };
        Ok(Some(next))
    }

    pub(crate) fn with_save_cleanup(
        &self,
        host: &NodeIdentity,
        receipt: &SaveCleanup,
        now_ms: u64,
        result_retention_ms: u64,
    ) -> Result<Option<Self>, DecisionError> {
        let original = crate::checkpoint_dispatch::save_intent(&self.plan)
            .map_err(|_| DecisionError::Conflict)?;
        if &original.node != host || !receipt.matches(&original) {
            return Err(DecisionError::Conflict);
        }
        let evidence = host_cleanup_digest(receipt)?;
        let final_disposition = || {
            receipt
                .guest
                .as_ref()
                .map(|guest| {
                    Ok(HostDisposition::Cleaned {
                        reason: Failure::CaptureFailed,
                        evidence: digest(("save-guest-closure", evidence, guest))?,
                    })
                })
                .transpose()
        };
        let progress = match &self.progress {
            Progress::Claimed { exit_anchor, .. } => Progress::SaveCleaningUp {
                evidence,
                exit_anchor: exit_anchor.clone(),
            },
            Progress::SaveCleaningUp {
                evidence: original, ..
            } if *original == evidence => {
                let Some(disposition) = final_disposition()? else {
                    return Ok(None);
                };
                Progress::Finished {
                    disposition,
                    result_expires_at_ms: now_ms
                        .checked_add(result_retention_ms)
                        .ok_or(DecisionError::Invalid)?,
                }
            }
            Progress::Finished { disposition, .. }
                if final_disposition()?.as_ref() == Some(disposition) =>
            {
                return Ok(None);
            }
            _ => return Err(DecisionError::Conflict),
        };
        let mut next = self.clone();
        next.progress = progress;
        Ok(Some(next))
    }
}

impl SaveExitAnchor {
    fn confirmed_exit(&self) -> bool {
        self.destroy.is_some()
            || self
                .branch
                .as_ref()
                .is_some_and(|branch| branch.released_on.is_some())
    }

    fn same_execution_route(&self, route: &LifecycleAccessIdentity) -> bool {
        route.protocol_version == self.parent.protocol_version
            && route.center == self.parent.center
            && route.node == self.parent.node
            && route.operation.owner == self.parent.operation.owner
            && route.operation.deployment == self.parent.operation.deployment
            && route.session == self.parent.session
            && route.incarnation == self.parent.incarnation
            && route.accepted_version >= self.parent.accepted_version
    }

    pub(super) fn valid_for(&self, plan: &CheckpointPlan) -> bool {
        let Ok(intent) = crate::checkpoint_dispatch::save_intent(plan) else {
            return false;
        };
        let Action::Checkpoint { expected, .. } = &intent.request.action else {
            return false;
        };
        let correct_target = match (&expected.execution.target, &self.branch) {
            (TargetId::Original { session }, None) => session == &self.parent.session,
            (TargetId::Branch { branch }, Some(actual)) => {
                actual.target.sandbox == *branch
                    && actual.batch.parent == self.parent.session
                    && actual.batch.incarnation == self.parent.incarnation
                    && actual.operation.owner == self.parent.operation.owner
                    && actual.operation.deployment == self.parent.operation.deployment
                    && actual.released_on.as_ref().is_none_or(|route| {
                        expected.execution.generation.get() == 1 && self.same_execution_route(route)
                    })
            }
            _ => false,
        };
        let dispatch = SaveDispatch {
            intent,
            source_route: plan.source_route.clone(),
            parent: self.parent.clone(),
        };
        correct_target
            && dispatch.valid()
            && self.destroy.as_ref().is_none_or(|destroy| {
                let request = &destroy.request;
                let binding = &request.request.binding;
                destroy.status == TerminalStatus::Cleaned
                    && destroy.matches_request(request)
                    && request.accepted_version > self.parent.accepted_version
                    && request.center == self.parent.center
                    && binding.node == self.parent.node
                    && binding.session == self.parent.session
                    && binding.key.owner == self.parent.operation.owner
                    && binding.key.deployment == self.parent.operation.deployment
            })
    }
}

impl Record {
    pub(crate) fn save_exit_observe_dispatch(&self) -> Option<SaveDispatch> {
        let anchor = self.save_exit_anchor()?;
        if !anchor.confirmed_exit() {
            return None;
        }
        Some(SaveDispatch {
            intent: crate::checkpoint_dispatch::save_intent(&self.plan).ok()?,
            source_route: self.plan.source_route.clone(),
            parent: anchor.parent.clone(),
        })
    }

    fn save_exit_anchor(&self) -> Option<&SaveExitAnchor> {
        match &self.progress {
            Progress::Claimed { exit_anchor, .. }
            | Progress::SaveCleaningUp { exit_anchor, .. } => exit_anchor.as_deref(),
            _ => None,
        }
    }

    fn save_exit_anchor_mut(&mut self) -> Option<&mut SaveExitAnchor> {
        match &mut self.progress {
            Progress::Claimed { exit_anchor, .. }
            | Progress::SaveCleaningUp { exit_anchor, .. } => exit_anchor.as_deref_mut(),
            _ => None,
        }
    }
}

impl CheckpointLedger {
    pub(crate) fn new_save_exit_anchor(
        center: &CenterState,
        batches: Option<&crate::branch_batch::BranchBatchLedger>,
        plan: &CheckpointPlan,
    ) -> Option<Box<SaveExitAnchor>> {
        let Action::Checkpoint { expected, .. } = &plan.request.action else {
            return None;
        };
        let dispatch = crate::checkpoint_dispatch::save_dispatch(center, plan).ok()?;
        let branch = match &expected.execution.target {
            TargetId::Original { session } if session == &dispatch.parent.session => None,
            TargetId::Original { .. } => return None,
            TargetId::Branch { branch } => {
                let mut matches = batches?.batches().iter().filter_map(|row| {
                    let (operation, batch, _) = row.recorded_plan();
                    if operation.owner != plan.operation.owner
                        || batch.parent != dispatch.parent.session
                        || batch.incarnation != dispatch.parent.incarnation
                    {
                        return None;
                    }
                    Some((operation, batch, row.target(branch)?))
                });
                let (operation, batch, target) = matches.next()?;
                if matches.next().is_some() {
                    return None;
                }
                Some(SaveBranchExit {
                    operation: operation.clone(),
                    batch: batch.clone(),
                    target: target.clone(),
                    released_on: None,
                })
            }
        };
        Some(Box::new(SaveExitAnchor {
            parent: dispatch.parent,
            destroy: None,
            branch,
        }))
    }

    pub(crate) fn retain_save_branch_release(&mut self, request: &BranchControlRequest) {
        for index in 0..self.records.len() {
            let row = &self.records[index];
            let Some(anchor) = row.save_exit_anchor() else {
                continue;
            };
            let Action::Checkpoint { expected, .. } = &row.plan.request.action else {
                continue;
            };
            // A branch release RPC identifies the original member in the
            // batch. It carries no independent logical Restore generation.
            if anchor.confirmed_exit()
                || expected.execution.generation.get() != 1
                || self.execution_generation(&row.plan.operation.owner, &expected.execution) != 1
                || !anchor.same_execution_route(&request.parent)
                || !anchor
                    .branch
                    .as_ref()
                    .is_some_and(|branch| branch.matches_release(request))
            {
                continue;
            }
            if let Some(branch) = self.records[index]
                .save_exit_anchor_mut()
                .and_then(|anchor| anchor.branch.as_mut())
            {
                branch.released_on = Some(request.parent.clone());
            }
        }
    }

    pub(crate) fn retain_save_source_exit(
        &mut self,
        center: &CenterState,
        result: &TerminalLifecycleObservation,
    ) -> bool {
        if result.status != TerminalStatus::Cleaned
            || !matches!(
                result.request.request.operation,
                LifecycleOperation::Destroy {}
            )
        {
            return false;
        }
        let mut changed = false;
        for index in 0..self.records.len() {
            let row = &self.records[index];
            let Some(anchor) = row.save_exit_anchor() else {
                continue;
            };
            if anchor.confirmed_exit()
                || anchor.parent.session != result.request.request.binding.session
                || original_save_source_ended(center, self, &row.plan, &anchor.parent).ok()
                    != Some(result)
            {
                continue;
            }
            if let Some(anchor) = self.records[index].save_exit_anchor_mut() {
                anchor.destroy = Some(result.clone());
                changed = true;
            }
        }
        changed
    }
}

fn original_save_source_ended<'a>(
    center: &'a CenterState,
    ledger: &CheckpointLedger,
    plan: &CheckpointPlan,
    parent: &LifecycleAccessIdentity,
) -> Result<&'a TerminalLifecycleObservation, DecisionError> {
    let Action::Checkpoint { expected, .. } = &plan.request.action else {
        return Err(DecisionError::Conflict);
    };
    let owner = &plan.operation.owner;
    if parent.session != expected.execution.session
        || ledger.execution_generation(owner, &expected.execution)
            != expected.execution.generation.get()
    {
        return Err(DecisionError::Conflict);
    }
    original_lifecycle_source_ended(center, parent)
}

pub(super) fn original_lifecycle_source_ended<'a>(
    center: &'a CenterState,
    parent: &LifecycleAccessIdentity,
) -> Result<&'a TerminalLifecycleObservation, DecisionError> {
    let session = center
        .lifecycle_session(&parent.operation.owner, &parent.session)
        .ok_or(DecisionError::Conflict)?;
    let (last, before) = session
        .operations()
        .split_last()
        .ok_or(DecisionError::Conflict)?;
    // The Save claim already bound the exact operation at its accepted
    // version. Renewal compaction may have removed that operation by now.
    let origin = session
        .current_execution_origin()
        .ok_or(DecisionError::Conflict)?;
    let mut current_execution = before.iter().skip_while(|entry| entry.intent() != origin);
    let first = current_execution.next().ok_or(DecisionError::Conflict)?;
    let matches_binding = |entry: &sandproof_center_core::LifecycleOperationRecord| {
        let intent = entry.intent();
        intent.center == parent.center && intent.request.binding.node == parent.node
    };
    if !matches_binding(first)
        || first.running().is_none()
        || origin.accepted_version > parent.accepted_version
        || !matches!(&origin.request.operation,
            LifecycleOperation::Create { target_incarnation, .. }
                | LifecycleOperation::Resume { target_incarnation, .. }
                if *target_incarnation == parent.incarnation)
        || !current_execution.all(|entry| {
            matches_binding(entry)
                && matches!(&entry.intent().request.operation,
            LifecycleOperation::Renew { incarnation, .. } if *incarnation == parent.incarnation)
        })
        || !matches_binding(last)
        || last.intent().accepted_version <= parent.accepted_version
        || !matches!(
            last.intent().request.operation,
            LifecycleOperation::Destroy {}
        )
        || !last.terminal().is_some_and(|result| {
            result.status == TerminalStatus::Cleaned && &result.request == last.intent()
        })
        || session.phase() != SessionPhase::Cleaned
    {
        return Err(DecisionError::Conflict);
    }
    last.terminal().ok_or(DecisionError::Conflict)
}

#[cfg(test)]
mod tests {
    use super::{ContentDigest, Progress};

    #[test]
    fn legacy_host_cleanup_does_not_gain_a_parent_anchor() {
        let evidence = ContentDigest::from_sha256([7; 32]);
        let current = Progress::SaveCleaningUp {
            evidence,
            exit_anchor: None,
        };
        let old = serde_json::json!({
            "state": "save_cleaning_up",
            "evidence": evidence,
        });
        assert_eq!(serde_json::to_value(&current).unwrap(), old);
        assert_eq!(serde_json::from_value::<Progress>(old).unwrap(), current);
    }
}
