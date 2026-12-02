//! Redis transition for the original Save failure and its independent guest closure.

use super::{CheckpointLedger, CheckpointPlan, HostDisposition, Progress, Record, SaveExitAnchor};
use sandproof_center_core::{CenterState, DecisionError};
use sandproof_protocol::{
    checkpoint::{
        Action, Failure, TargetId,
        host::{SaveCleanup, SaveDispatch, SaveExitCleanup},
    },
    internal::NodeIdentity,
    lifecycle::{ContentDigest, LifecycleOperation, TerminalLifecycleObservation, TerminalStatus},
};
use serde::Serialize;
use sha2::{Digest, Sha256};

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
            } if anchor.parent == receipt.parent && anchor.destroy.is_some() => {
                // A lost first reply can be recovered from the authenticated
                // old host. Preserve its host-only fact before terminal CAS.
                return self.with_save_cleanup(host, prior, now_ms, result_retention_ms);
            }
            Progress::SaveCleaningUp {
                evidence,
                exit_anchor: Some(anchor),
            } if host_cleanup_digest(prior)? == *evidence
                && anchor.parent == receipt.parent
                && anchor.destroy.is_some() => {}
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
            Progress::Claimed { exit_anchor } => Progress::SaveCleaningUp {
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
    pub(super) fn valid_for(&self, plan: &CheckpointPlan) -> bool {
        let Ok(intent) = crate::checkpoint_dispatch::save_intent(plan) else {
            return false;
        };
        let dispatch = SaveDispatch {
            intent,
            parent: self.parent.clone(),
        };
        dispatch.valid()
            && self.destroy.as_ref().is_none_or(|destroy| {
                let request = &destroy.request;
                let binding = &request.request.binding;
                destroy.status == TerminalStatus::Cleaned
                    && matches!(request.request.operation, LifecycleOperation::Destroy {})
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
        anchor.destroy.as_ref()?;
        Some(SaveDispatch {
            intent: crate::checkpoint_dispatch::save_intent(&self.plan).ok()?,
            parent: anchor.parent.clone(),
        })
    }

    fn save_exit_anchor(&self) -> Option<&SaveExitAnchor> {
        match &self.progress {
            Progress::Claimed { exit_anchor } | Progress::SaveCleaningUp { exit_anchor, .. } => {
                exit_anchor.as_deref()
            }
            _ => None,
        }
    }

    fn save_exit_anchor_mut(&mut self) -> Option<&mut SaveExitAnchor> {
        match &mut self.progress {
            Progress::Claimed { exit_anchor } | Progress::SaveCleaningUp { exit_anchor, .. } => {
                exit_anchor.as_deref_mut()
            }
            _ => None,
        }
    }
}

impl CheckpointLedger {
    pub(crate) fn new_save_exit_anchor(
        center: &CenterState,
        plan: &CheckpointPlan,
    ) -> Option<Box<SaveExitAnchor>> {
        if !matches!(&plan.request.action, Action::Checkpoint { expected, .. }
            if matches!(expected.execution.target, TargetId::Original { .. }))
        {
            return None;
        }
        let dispatch = crate::checkpoint_dispatch::save_dispatch(center, plan).ok()?;
        Some(Box::new(SaveExitAnchor {
            parent: dispatch.parent,
            destroy: None,
        }))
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
            if anchor.destroy.is_some()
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
    center: &'a sandproof_center_core::CenterState,
    ledger: &CheckpointLedger,
    plan: &CheckpointPlan,
    parent: &sandproof_protocol::lifecycle::LifecycleAccessIdentity,
) -> Result<&'a TerminalLifecycleObservation, DecisionError> {
    let Action::Checkpoint { expected, .. } = &plan.request.action else {
        return Err(DecisionError::Conflict);
    };
    let TargetId::Original { session: target } = &expected.execution.target else {
        return Err(DecisionError::Conflict);
    };
    let owner = &plan.operation.owner;
    if target != &expected.execution.session
        || ledger.execution_generation(owner, &expected.execution)
            != expected.execution.generation.get()
        || crate::checkpoint_dispatch::save_dispatch(center, plan)
            .map_err(|_| DecisionError::Conflict)?
            .parent
            != *parent
    {
        return Err(DecisionError::Conflict);
    }
    let session = center
        .lifecycle_session(owner, target)
        .ok_or(DecisionError::Conflict)?;
    let (last, before) = session
        .operations()
        .split_last()
        .ok_or(DecisionError::Conflict)?;
    let (first, renewals) = before.split_first().ok_or(DecisionError::Conflict)?;
    // This narrow path covers the original carrier and exact same-incarnation
    // renewals. Unload or Resume requires its own physical lineage receipt.
    let matches_binding = |entry: &sandproof_center_core::LifecycleOperationRecord| {
        let intent = entry.intent();
        intent.center == parent.center && intent.request.binding.node == parent.node
    };
    if !matches_binding(first)
        || first.running().is_none()
        || !matches!(&first.intent().request.operation,
            LifecycleOperation::Create { target_incarnation, .. } if *target_incarnation == parent.incarnation)
        || !renewals.iter().all(|entry| {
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
        || session.phase() != sandproof_center_core::SessionPhase::Cleaned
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
