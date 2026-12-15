//! Persist only the original current Unload result; no inferred completion.
use crate::{CenterState, DecisionError};
use sandproof_protocol::lifecycle::{UnloadObservation, UnloadOutcome};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnloadObservationDecision {
    NoOp,
    RecordNew,
}

#[allow(clippy::fn_params_excessive_bools, clippy::too_many_arguments)]
pub(crate) fn decide_unload_observation(
    matches_request: bool,
    terminating: bool,
    is_pending: bool,
    has_saved: bool,
    saved_matches: bool,
    valid_lifetime: bool,
    accepted_ms: u64,
    prior_end_at_ms: u64,
    now_ms: u64,
) -> Result<UnloadObservationDecision, DecisionError> {
    if !matches_request || terminating {
        return Err(DecisionError::Stale);
    }
    if is_pending {
        return Ok(UnloadObservationDecision::NoOp);
    }
    if has_saved {
        return if saved_matches {
            Ok(UnloadObservationDecision::NoOp)
        } else {
            Err(DecisionError::Conflict)
        };
    }
    if !valid_lifetime || now_ms < accepted_ms || now_ms >= prior_end_at_ms {
        return Err(DecisionError::Stale);
    }
    Ok(UnloadObservationDecision::RecordNew)
}

pub(crate) fn unload_outcome_lifetime_valid(
    outcome: &UnloadOutcome,
    prior_started_at_ms: u64,
    prior_end_at_ms: u64,
    prior_max_end_at_ms: u64,
    prior_startup_deadline_ms: u64,
    _accepted_ms: u64,
    _now_ms: u64,
) -> bool {
    match outcome {
        UnloadOutcome::Pending => false,
        UnloadOutcome::Unloaded { facts } => {
            facts.started_at_ms == prior_started_at_ms
                && facts.end_at_ms == prior_end_at_ms
                && facts.max_end_at_ms == prior_max_end_at_ms
                && facts.startup_deadline_ms == prior_startup_deadline_ms
        }
        UnloadOutcome::OriginalContinued { facts } => {
            facts.started_at_ms == prior_started_at_ms
                && facts.end_at_ms == prior_end_at_ms
                && facts.max_end_at_ms == prior_max_end_at_ms
                && facts.startup_deadline_ms == prior_startup_deadline_ms
                && facts.observed_at_ms >= prior_started_at_ms
                && facts.observed_at_ms < prior_end_at_ms
        }
    }
}

impl CenterState {
    /// # Errors
    /// Foreign/stale results, changed lifetime/material and expired sessions
    /// cannot publish Unloaded. A lost commit is recovered from this same row.
    pub fn accept_lifecycle_unload_observation(
        &self,
        observation: &UnloadObservation,
        now_ms: u64,
    ) -> Result<Self, DecisionError> {
        if !self.is_valid() {
            return Err(DecisionError::Invalid);
        }
        let binding = &observation.request.request.binding;
        let index = self.index(&binding.key.owner, binding.session.as_protocol_id())?;
        let session = &self.sandboxes[index];
        let current = session.operations.last().ok_or(DecisionError::Invalid)?;
        let matches_request = observation.matches_request(current.intent());
        let terminating = session.terminating();
        let is_pending = matches!(observation.outcome, UnloadOutcome::Pending);
        let saved = current.unloaded.as_ref();
        if !matches_request || terminating || is_pending || saved.is_some() {
            match decide_unload_observation(
                matches_request,
                terminating,
                is_pending,
                saved.is_some(),
                saved == Some(observation),
                false,
                0,
                0,
                now_ms,
            )? {
                UnloadObservationDecision::NoOp => return Ok(self.clone()),
                UnloadObservationDecision::RecordNew => {}
            }
        }
        let prior = session.last_running().ok_or(DecisionError::Invalid)?;
        let accepted = current
            .acceptance_time
            .sampled_at_ms()
            .ok_or(DecisionError::Invalid)?;
        let valid_lifetime = unload_outcome_lifetime_valid(
            &observation.outcome,
            prior.started_at_ms,
            prior.end_at_ms,
            prior.max_end_at_ms,
            prior.startup_deadline_ms,
            accepted,
            now_ms,
        );
        match decide_unload_observation(
            matches_request,
            terminating,
            is_pending,
            false,
            false,
            valid_lifetime,
            accepted,
            prior.end_at_ms,
            now_ms,
        )? {
            UnloadObservationDecision::NoOp => return Ok(self.clone()),
            UnloadObservationDecision::RecordNew => {}
        }
        let mut next = self.clone();
        next.sandboxes[index]
            .operations
            .last_mut()
            .ok_or(DecisionError::Invalid)?
            .unloaded = Some(observation.clone());
        if !next.is_valid() {
            return Err(DecisionError::Invalid);
        }
        Ok(next)
    }
}
