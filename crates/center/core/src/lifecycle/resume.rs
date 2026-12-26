//! Resume is a new operation on the original session, never a new Create.
//! The source and target are derived from the committed predecessor, not wire
//! input. Keeping its result and reservation in this row makes replay stable.
use super::{
    CenterState, DecisionError, LifecycleOperationRecord, LifecycleSubmission, Sandbox,
    SessionPhase,
};
use sandproof_protocol::lifecycle::{
    CaptureId, CurrentResumeReadiness, ExpectedSession, LifecycleOperation, ResumeObservation,
};

pub(crate) fn next_capture_step(maximum: u64, operation: &LifecycleOperation) -> u64 {
    if let LifecycleOperation::Unload { capture, .. } = operation {
        let value = capture.get();
        if value > maximum { value } else { maximum }
    } else {
        maximum
    }
}

pub(crate) fn next_capture_value(maximum: u64) -> Result<u64, DecisionError> {
    maximum.checked_add(1).ok_or(DecisionError::Exhausted)
}

pub(super) fn next_capture(
    history: &[LifecycleOperationRecord],
) -> Result<CaptureId, DecisionError> {
    let mut maximum = 0u64;
    for operation in history {
        maximum = next_capture_step(maximum, &operation.intent.request.operation);
    }
    let value = next_capture_value(maximum)?;
    CaptureId::try_from(value).map_err(|_| DecisionError::Exhausted)
}

pub(super) fn running_incarnation(operation: &LifecycleOperation) -> Option<super::IncarnationId> {
    match operation {
        LifecycleOperation::Create {
            target_incarnation, ..
        }
        | LifecycleOperation::Resume {
            target_incarnation, ..
        } => Some(*target_incarnation),
        LifecycleOperation::Renew { incarnation, .. } => Some(*incarnation),
        _ => None,
    }
}

pub(super) fn lost_origin_valid(history: &[LifecycleOperationRecord]) -> bool {
    let Some(current) = history.last() else {
        return false;
    };
    let eligible = match current.intent.request.operation {
        LifecycleOperation::Resume { .. } | LifecycleOperation::Renew { .. } => true,
        LifecycleOperation::Unload { .. } => current.unloaded.as_ref().is_some_and(|saved| {
            saved.matches_request(&current.intent) && saved.outcome.continued().is_some()
        }),
        _ => false,
    };
    if !eligible {
        return false;
    }
    history
        .iter()
        .rev()
        .find(|op| {
            matches!(
                op.intent.request.operation,
                LifecycleOperation::Create { .. } | LifecycleOperation::Resume { .. }
            )
        })
        .is_some_and(|op| {
            matches!(
                op.intent.request.operation,
                LifecycleOperation::Resume { .. }
            )
        })
}

pub(super) fn renewed_facts_match(
    history: &[LifecycleOperationRecord],
    first: &super::AcceptedLifecycleIntent,
    current: &super::AcceptedLifecycleIntent,
    facts: &super::CurrentReadyFacts,
) -> bool {
    let index = history.iter().rposition(|op| {
        matches!(
            op.intent.request.operation,
            LifecycleOperation::Create { .. } | LifecycleOperation::Resume { .. }
        )
    });
    let Some(index) = index else {
        return false;
    };
    let origin = &history[index].intent;
    if matches!(origin.request.operation, LifecycleOperation::Create { .. }) {
        return facts.matches_renewed(first, current);
    }
    index
        .checked_sub(1)
        .and_then(|i| history.get(i))
        .and_then(|op| op.unloaded.as_ref())
        .and_then(|o| o.outcome.unloaded())
        .is_some_and(|source| facts.matches_resumed_renewal(origin, current, source))
}

fn applied_renewal_after_origin(
    history: &[LifecycleOperationRecord],
    origin: &super::AcceptedLifecycleIntent,
) -> Option<usize> {
    let mut index = history.len();
    while index > 0 {
        index -= 1;
        let operation = &history[index];
        if operation.intent == *origin {
            break;
        }
        if matches!(
            operation.intent.request.operation,
            LifecycleOperation::Renew { .. }
        ) && operation.running.is_some()
        {
            return Some(index);
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResumeObservationDecision {
    MarkStateLost,
    RecordRunning,
    KeepExisting,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn permits_resume_admission(
    phase: SessionPhase,
    terminating: bool,
    has_unloaded_source: bool,
    sampled_at_ms: u64,
    end_at_ms: u64,
    max_end_at_ms: u64,
    now_ms: u64,
    node_reachable: bool,
    op_count: usize,
    ops_limit: usize,
) -> Result<(), DecisionError> {
    if phase != SessionPhase::Unloaded || terminating || !has_unloaded_source {
        return Err(DecisionError::Conflict);
    }
    if now_ms < sampled_at_ms || now_ms >= end_at_ms || now_ms >= max_end_at_ms {
        return Err(DecisionError::Stale);
    }
    if !node_reachable {
        return Err(DecisionError::Unavailable);
    }
    if op_count >= ops_limit {
        return Err(DecisionError::Capacity);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResumeNodeSnapshot {
    pub(crate) mode: crate::NodeMode,
    pub(crate) healthy_until_ms: u64,
    pub(crate) protocol_version: u16,
    pub(crate) free: sandproof_protocol::internal::lifecycle::Resources,
    pub(crate) free_execution_slots: u64,
}

pub(crate) fn resume_node_reachable(
    snapshot: Option<ResumeNodeSnapshot>,
    now_ms: u64,
    expected_protocol_version: u16,
) -> bool {
    let Some(node) = snapshot else {
        return false;
    };
    matches!(
        node.mode,
        crate::NodeMode::Accepting | crate::NodeMode::Draining
    ) && node.healthy_until_ms > now_ms
        && node.protocol_version == expected_protocol_version
}

pub(crate) fn resume_node_fits_free(
    snapshot: Option<ResumeNodeSnapshot>,
    required: sandproof_protocol::internal::lifecycle::Resources,
) -> bool {
    let Some(node) = snapshot else {
        return false;
    };
    let disk_bytes = 0u64;
    required.instances <= node.free_execution_slots
        && required.cpu <= node.free.cpu
        && required.memory_bytes <= node.free.memory_bytes
        && disk_bytes <= node.free.disk_bytes
}

pub(crate) fn resumed_renew_facts_match_prior(
    base_matches: bool,
    prior: &super::CurrentReadyFacts,
    facts: &super::CurrentReadyFacts,
    end_at_ms: i64,
    extend_only: bool,
) -> Result<bool, DecisionError> {
    if end_at_ms < 0 {
        return Err(DecisionError::Invalid);
    }
    #[allow(clippy::cast_sign_loss, reason = "negative end_at_ms rejected above")]
    let target_end = end_at_ms as u64;
    let expected = if extend_only {
        if prior.end_at_ms >= target_end {
            prior.end_at_ms
        } else {
            target_end
        }
    } else {
        target_end
    };
    Ok(base_matches
        && facts.started_at_ms == prior.started_at_ms
        && facts.max_end_at_ms == prior.max_end_at_ms
        && facts.startup_deadline_ms == prior.startup_deadline_ms
        && facts.end_at_ms == expected)
}

#[allow(clippy::fn_params_excessive_bools, clippy::too_many_arguments)]
pub(crate) fn decide_resume_observation(
    terminating: bool,
    current_matches: bool,
    origin_matches: bool,
    is_state_lost: bool,
    lost_origin_ok: bool,
    current_resume_state_lost: bool,
    facts_match: bool,
    has_saved_running: bool,
    saved_lifetime_matches: bool,
) -> Result<ResumeObservationDecision, DecisionError> {
    if terminating || !current_matches || !origin_matches {
        return Err(DecisionError::Stale);
    }
    if is_state_lost {
        if !lost_origin_ok {
            return Err(DecisionError::Unavailable);
        }
        return Ok(ResumeObservationDecision::MarkStateLost);
    }
    if current_resume_state_lost || !facts_match {
        return Err(DecisionError::Conflict);
    }
    if has_saved_running {
        if !saved_lifetime_matches {
            return Err(DecisionError::Conflict);
        }
        return Ok(ResumeObservationDecision::KeepExisting);
    }
    Ok(ResumeObservationDecision::RecordRunning)
}

impl CenterState {
    pub(super) fn accept_lifecycle_resume(
        &self,
        index: usize,
        submission: &LifecycleSubmission,
        version: u64,
        now_ms: u64,
    ) -> Result<(Self, super::AcceptedLifecycleIntent), DecisionError> {
        let previous = &self.sandboxes[index];
        let prior = previous.operations.last().ok_or(DecisionError::Invalid)?;
        let source = prior.unloaded.as_ref().and_then(|o| o.outcome.unloaded());
        let has_unloaded_source = source.is_some();
        let sampled_at_ms_opt = prior.acceptance_time.sampled_at_ms();
        if previous.phase() == SessionPhase::Unloaded
            && !previous.terminating()
            && has_unloaded_source
            && sampled_at_ms_opt.is_none()
        {
            return Err(DecisionError::Invalid);
        }
        let sampled_at_ms = sampled_at_ms_opt.unwrap_or(0);
        let end_at_ms = source.map_or(0, |s| s.end_at_ms);
        let max_end_at_ms = source.map_or(0, |s| s.max_end_at_ms);
        let snapshot = self
            .nodes
            .iter()
            .find(|node| node.identity == prior.intent.request.binding.node)
            .map(|node| ResumeNodeSnapshot {
                mode: node.mode,
                healthy_until_ms: node.healthy_until_ms,
                protocol_version: node.protocol_version,
                free: node.free,
                free_execution_slots: node.effective_free_execution_slots(),
            });
        let node_reachable = self.node_is_reachable(&prior.intent.request.binding.node, now_ms)
            && resume_node_reachable(
                snapshot,
                now_ms,
                sandproof_protocol::internal::INTERNAL_PROTOCOL_VERSION,
            );
        permits_resume_admission(
            previous.phase(),
            previous.terminating(),
            has_unloaded_source,
            sampled_at_ms,
            end_at_ms,
            max_end_at_ms,
            now_ms,
            node_reachable,
            previous.operations.len(),
            usize::from(self.bounds.operations_per_sandbox) - 1,
        )?;
        let source = source.ok_or(DecisionError::Conflict)?;
        let Some(LifecycleOperation::Create { create, .. }) = previous
            .operations
            .first()
            .map(|op| &op.intent.request.operation)
        else {
            return Err(DecisionError::Invalid);
        };
        if !resume_node_fits_free(snapshot, create.resources) {
            return Err(DecisionError::Capacity);
        }
        let target_incarnation = source
            .source_incarnation
            .checked_next()
            .map_err(|_| DecisionError::Exhausted)?;
        let number = self
            .operation_highwater
            .checked_add(1)
            .ok_or(DecisionError::Exhausted)?;
        let remaining = self
            .sandboxes
            .iter()
            .filter(|r| !r.released() && !r.terminating())
            .count() as u64;
        number
            .checked_add(remaining)
            .ok_or(DecisionError::Exhausted)?;
        let mut intent = prior.intent.clone();
        intent.request.binding.key = submission.key().clone();
        intent.request.binding.expected = ExpectedSession::Version(prior.intent.accepted_version);
        intent.request.operation = LifecycleOperation::Resume {
            source_incarnation: source.source_incarnation,
            capture: source.capture,
            target_incarnation,
            manifest_digest: source.manifest_digest,
        };
        intent.accepted_version = version;
        let mut next = self.clone();
        next.operation_highwater = number;
        next.sandboxes[index]
            .operations
            .push(LifecycleOperationRecord::followup(
                submission,
                prior,
                intent.clone(),
                number,
                now_ms,
            ));
        // Includes newly reacquired CPU/RAM/slot responsibility; historical
        // Unloaded must not suppress the current candidate's reservation.
        if !next.is_valid() {
            return Err(DecisionError::Capacity);
        }
        Ok((next, intent))
    }

    /// Save only a fully bound observation of the same current restore.
    /// # Errors
    /// Old results cannot revive a terminated session or reset its lifetime.
    pub fn accept_lifecycle_resume_observation(
        &self,
        observation: &ResumeObservation,
    ) -> Result<Self, DecisionError> {
        if !self.is_valid() {
            return Err(DecisionError::Invalid);
        }
        let binding = &observation.request.request.binding;
        let index = self.index(&binding.key.owner, binding.session.as_protocol_id())?;
        let session = &self.sandboxes[index];
        let current = session.operations.last().ok_or(DecisionError::Invalid)?;
        let origin = session
            .current_execution_origin()
            .ok_or(DecisionError::Invalid)?;
        let terminating = session.terminating();
        let current_matches = observation.current_request == current.intent;
        let origin_matches = observation.matches_request(origin);
        let lost_origin_ok = lost_origin_valid(&session.operations);
        let saved = current.running();
        let (is_state_lost, facts_match, observed_facts, saved_lifetime_matches) =
            match &observation.readiness {
                CurrentResumeReadiness::StateLost => (true, false, None, false),
                CurrentResumeReadiness::Observed { facts } => {
                    let facts_match = if !terminating && current_matches && origin_matches {
                        resumed_observed_facts_match(session, current, origin, facts)?
                    } else {
                        false
                    };
                    let saved_matches = saved.is_some_and(|s| {
                        s.started_at_ms == facts.started_at_ms
                            && s.end_at_ms == facts.end_at_ms
                            && s.max_end_at_ms == facts.max_end_at_ms
                            && s.startup_deadline_ms == facts.startup_deadline_ms
                    });
                    (false, facts_match, Some(facts), saved_matches)
                }
                _ => {
                    if terminating || !current_matches || !origin_matches {
                        return Err(DecisionError::Stale);
                    }
                    return Err(DecisionError::Unavailable);
                }
            };
        let mut next = self.clone();
        let target = next.sandboxes[index]
            .operations
            .last_mut()
            .ok_or(DecisionError::Invalid)?;
        match decide_resume_observation(
            terminating,
            current_matches,
            origin_matches,
            is_state_lost,
            lost_origin_ok,
            current.resume_state_lost,
            facts_match,
            saved.is_some(),
            saved_lifetime_matches,
        )? {
            ResumeObservationDecision::MarkStateLost => {
                // The wire guard cannot establish this journal's immutable
                // OriginalContinued result. Never infer it from an Unload key.
                target.resume_state_lost = true;
            }
            ResumeObservationDecision::RecordRunning => {
                let facts = observed_facts.ok_or(DecisionError::Invalid)?;
                target.running = Some(facts.clone());
            }
            ResumeObservationDecision::KeepExisting => {}
        }
        if !next.is_valid() {
            return Err(DecisionError::Invalid);
        }
        Ok(next)
    }
}

fn resumed_observed_facts_match(
    session: &Sandbox,
    current: &LifecycleOperationRecord,
    origin: &super::AcceptedLifecycleIntent,
    facts: &super::CurrentReadyFacts,
) -> Result<bool, DecisionError> {
    let is_unload = matches!(
        current.intent.request.operation,
        LifecycleOperation::Unload { .. }
    );
    let is_continued = is_unload
        && current
            .unloaded
            .as_ref()
            .is_some_and(|saved| saved.outcome.continued().is_some());
    if is_unload && !is_continued {
        return Err(DecisionError::Stale);
    }
    let source = resume_source(session).ok_or(DecisionError::Invalid)?;
    // A continued Unload preserves the latest applied lifetime,
    // including a renewal of this same resumed execution. The
    // captured source remains immutable; it is not a new deadline.
    let lifetime = if is_continued {
        match applied_renewal_after_origin(&session.operations, origin) {
            Some(index) => &session.operations[index].intent,
            None => &current.intent,
        }
    } else {
        &current.intent
    };
    let matches = if matches!(lifetime.request.operation, LifecycleOperation::Renew { .. }) {
        facts.matches_resumed_renewal(origin, lifetime, source)
    } else {
        facts.matches_resumed(origin, source)
    };
    if let LifecycleOperation::Renew {
        end_at_ms,
        extend_only,
        ..
    } = current.intent.request.operation
        && current.running().is_none()
    {
        let prior = session.last_running().ok_or(DecisionError::Invalid)?;
        return resumed_renew_facts_match_prior(matches, prior, facts, end_at_ms, extend_only);
    }
    Ok(matches)
}

pub(super) fn resume_source(
    session: &Sandbox,
) -> Option<&sandproof_protocol::lifecycle::UnloadedFacts> {
    let origin = session.current_execution_origin()?;
    let index = session
        .operations
        .iter()
        .position(|op| op.intent() == origin)?;
    let prior = index.checked_sub(1)?;
    session
        .operations
        .get(prior)?
        .unloaded
        .as_ref()?
        .outcome
        .unloaded()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NodeMode;
    use sandproof_protocol::internal::INTERNAL_PROTOCOL_VERSION;
    use sandproof_protocol::internal::lifecycle::Resources;

    #[test]
    fn resume_node_eligibility_checks_mode_protocol_health_and_free() {
        let free = Resources {
            instances: 1,
            cpu: 2,
            memory_bytes: 1024,
            disk_bytes: 0,
        };
        let required = Resources {
            instances: 1,
            cpu: 2,
            memory_bytes: 1024,
            disk_bytes: 4096,
        };
        let draining_snap = ResumeNodeSnapshot {
            mode: NodeMode::Draining,
            healthy_until_ms: 500,
            protocol_version: INTERNAL_PROTOCOL_VERSION,
            free,
            free_execution_slots: 1,
        };
        let draining = Some(draining_snap);
        assert!(resume_node_reachable(
            draining,
            499,
            INTERNAL_PROTOCOL_VERSION
        ));
        assert!(!resume_node_reachable(
            draining,
            500,
            INTERNAL_PROTOCOL_VERSION
        ));
        assert!(resume_node_fits_free(draining, required));

        // Full retention lanes (free.instances = 0 for new Create) must still
        // permit Resume when a physical execution slot is free.
        let full_lane_paused = Some(ResumeNodeSnapshot {
            free: Resources {
                instances: 0,
                ..free
            },
            free_execution_slots: 1,
            ..draining_snap
        });
        assert!(resume_node_fits_free(full_lane_paused, required));

        // Physically full execution slots (free_execution_slots = 0) must still
        // reject Resume even when CPU and RAM have headroom.
        let physically_full = Some(ResumeNodeSnapshot {
            free: Resources {
                instances: 0,
                ..free
            },
            free_execution_slots: 0,
            ..draining_snap
        });
        assert!(!resume_node_fits_free(physically_full, required));

        let bad_proto = Some(ResumeNodeSnapshot {
            protocol_version: INTERNAL_PROTOCOL_VERSION + 1,
            ..draining_snap
        });
        assert!(!resume_node_reachable(
            bad_proto,
            100,
            INTERNAL_PROTOCOL_VERSION
        ));

        let offline = Some(ResumeNodeSnapshot {
            mode: NodeMode::Unreachable,
            ..draining_snap
        });
        assert!(!resume_node_reachable(
            offline,
            100,
            INTERNAL_PROTOCOL_VERSION
        ));

        let low_mem = Some(ResumeNodeSnapshot {
            free: Resources {
                memory_bytes: 512,
                ..free
            },
            ..draining_snap
        });
        assert!(!resume_node_fits_free(low_mem, required));
    }

    #[test]
    fn next_capture_and_resumed_renew_preserve_lineage_and_bounds() {
        assert_eq!(next_capture_step(2, &LifecycleOperation::Destroy {}), 2);
        assert_eq!(
            next_capture_step(
                2,
                &LifecycleOperation::Unload {
                    source_incarnation: 1.try_into().unwrap(),
                    capture: 5.try_into().unwrap(),
                }
            ),
            5
        );
        assert_eq!(next_capture_value(5), Ok(6));
        assert_eq!(next_capture_value(u64::MAX), Err(DecisionError::Exhausted));

        let prior = super::super::CurrentReadyFacts {
            started_at_ms: 100,
            end_at_ms: 500,
            max_end_at_ms: 1000,
            startup_deadline_ms: 150,
            observed_at_ms: 200,
        };
        let mut facts = prior.clone();
        assert_eq!(
            resumed_renew_facts_match_prior(true, &prior, &facts, 300, true),
            Ok(true)
        );
        facts.end_at_ms = 300;
        assert_eq!(
            resumed_renew_facts_match_prior(true, &prior, &facts, 300, true),
            Ok(false)
        );
        assert_eq!(
            resumed_renew_facts_match_prior(true, &prior, &facts, 300, false),
            Ok(true)
        );
        assert_eq!(
            resumed_renew_facts_match_prior(true, &prior, &facts, -1, false),
            Err(DecisionError::Invalid)
        );
    }
}
