//! Current execution observations for the original retained Resume request.
use super::request::LifecycleOperationKind;
use super::{
    AcceptedLifecycleIntent, CaptureId, CurrentReadyFacts, ExpectedSession, IncarnationId,
    LifecycleOperation, RetentionBinding, UnloadedFacts,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum CurrentResumeReadiness {
    NotCurrent,
    NotRunning,
    Expired,
    Pending,
    /// The provider must establish that the same possibly activated candidate
    /// has died. Missing replies, a timeout or an absent observation do not.
    StateLost,
    Observed {
        facts: CurrentReadyFacts,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResumeObservation {
    pub request: AcceptedLifecycleIntent,
    pub current_request: AcceptedLifecycleIntent,
    pub readiness: CurrentResumeReadiness,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat Copy decision-input struct for Aeneas proof extraction"
)]
pub(crate) struct ResumeObservationFields {
    pub request_matches: bool,
    pub original_target_incarnation: Option<IncarnationId>,
    pub original_request_valid: bool,
    pub original_deployment_matches: bool,
    pub original_accepted_version: u64,
    pub original_expected: ExpectedSession,
    pub original_retention: RetentionBinding,
    pub current_matches_original: bool,
    pub current_envelope_matches: bool,
    pub current_request_valid: bool,
    pub current_accepted_version: u64,
    pub current_expected: ExpectedSession,
    pub current_key_differs: bool,
    pub current_op_kind: LifecycleOperationKind,
    pub current_unload_source_incarnation: Option<IncarnationId>,
    pub current_renew_incarnation: Option<IncarnationId>,
    pub current_renew_end_at_ms: i64,
    pub current_renew_extend_only: bool,
}

pub(crate) fn resume_observation_matches_fields(
    fields: ResumeObservationFields,
    readiness: &CurrentResumeReadiness,
) -> bool {
    if !fields.request_matches {
        return false;
    }
    let Some(target_incarnation) = fields.original_target_incarnation else {
        return false;
    };
    if !fields.original_request_valid
        || !fields.original_deployment_matches
        || fields.original_accepted_version == 0
        || super::authority::expected_accepted_version(fields.original_expected)
            != Some(fields.original_accepted_version)
        || !fields.original_retention.valid_for(4096)
        || !fields.current_envelope_matches
        || !fields.current_request_valid
        || super::authority::expected_accepted_version(fields.current_expected)
            != Some(fields.current_accepted_version)
    {
        return false;
    }
    if !fields.current_matches_original {
        if matches!(fields.current_op_kind, LifecycleOperationKind::Unload)
            && !matches!(readiness, CurrentResumeReadiness::NotCurrent)
        {
            return super::observation::continued_request_fields(
                Some(target_incarnation),
                fields.current_unload_source_incarnation,
                fields.original_accepted_version,
                fields.original_expected,
                fields.current_accepted_version,
                fields.current_expected,
                fields.current_key_differs,
            ) && match readiness {
                CurrentResumeReadiness::Observed { facts } => current_facts(facts),
                CurrentResumeReadiness::NotRunning
                | CurrentResumeReadiness::Expired
                | CurrentResumeReadiness::Pending
                | CurrentResumeReadiness::StateLost => true,
                CurrentResumeReadiness::NotCurrent => false,
            };
        }
        if matches!(fields.current_op_kind, LifecycleOperationKind::Renew) {
            let Some(incarnation) = fields.current_renew_incarnation else {
                return false;
            };
            return fields.current_accepted_version > fields.original_accepted_version
                && fields.current_key_differs
                && incarnation == target_incarnation
                && match readiness {
                    CurrentResumeReadiness::Observed { facts } => {
                        if fields.current_renew_end_at_ms < 0 {
                            false
                        } else {
                            // Nonnegative i64 values fit exactly in u64.
                            #[allow(
                                clippy::cast_sign_loss,
                                reason = "negative lifetime rejected above"
                            )]
                            let end = fields.current_renew_end_at_ms as u64;
                            current_facts(facts)
                                && if fields.current_renew_extend_only {
                                    facts.end_at_ms >= end
                                } else {
                                    facts.end_at_ms == end
                                }
                        }
                    }
                    CurrentResumeReadiness::NotCurrent => false,
                    _ => true,
                };
        }
        return fields.current_accepted_version > fields.original_accepted_version
            && fields.current_key_differs
            && matches!(readiness, CurrentResumeReadiness::NotCurrent);
    }
    match readiness {
        CurrentResumeReadiness::NotCurrent => false,
        CurrentResumeReadiness::Observed { facts } => current_facts(facts),
        CurrentResumeReadiness::NotRunning
        | CurrentResumeReadiness::Expired
        | CurrentResumeReadiness::Pending
        | CurrentResumeReadiness::StateLost => true,
    }
}

impl ResumeObservation {
    /// Complete wire binding and value shape only. The original journal and
    /// actual candidate observation supply readiness, loss and material facts.
    #[must_use]
    pub fn matches_request(&self, original: &AcceptedLifecycleIntent) -> bool {
        let binding = &original.request.binding;
        let current = &self.current_request.request.binding;
        let original_target_incarnation = match &original.request.operation {
            LifecycleOperation::Resume {
                target_incarnation, ..
            } => Some(*target_incarnation),
            _ => None,
        };
        let (current_op_kind, _, _, _) = self.current_request.request.validation_inputs();
        let (
            current_unload_source_incarnation,
            current_renew_incarnation,
            current_renew_end_at_ms,
            current_renew_extend_only,
        ) = match &self.current_request.request.operation {
            LifecycleOperation::Unload {
                source_incarnation, ..
            } => (Some(*source_incarnation), None, 0, false),
            LifecycleOperation::Renew {
                incarnation,
                end_at_ms,
                extend_only,
            } => (None, Some(*incarnation), *end_at_ms, *extend_only),
            _ => (None, None, 0, false),
        };
        let current_envelope_matches = self.current_request.center == original.center
            && self.current_request.retention == original.retention
            && current.node == binding.node
            && current.session == binding.session
            && current.key.owner == binding.key.owner
            && current.key.deployment == binding.key.deployment;
        resume_observation_matches_fields(
            ResumeObservationFields {
                request_matches: self.request == *original,
                original_target_incarnation,
                original_request_valid: original.request.validate(&binding.node).is_ok(),
                original_deployment_matches: original.center.deployment
                    == binding.node.deployment_id,
                original_accepted_version: original.accepted_version,
                original_expected: binding.expected,
                original_retention: original.retention,
                current_matches_original: self.current_request == *original,
                current_envelope_matches,
                current_request_valid: self.current_request.request.validate(&binding.node).is_ok(),
                current_accepted_version: self.current_request.accepted_version,
                current_expected: current.expected,
                current_key_differs: current.key != binding.key,
                current_op_kind,
                current_unload_source_incarnation,
                current_renew_incarnation,
                current_renew_end_at_ms,
                current_renew_extend_only,
            },
            &self.readiness,
        )
    }
}

pub(crate) fn current_facts(facts: &CurrentReadyFacts) -> bool {
    facts.started_at_ms <= facts.startup_deadline_ms
        && facts.started_at_ms <= facts.observed_at_ms
        && facts.observed_at_ms < facts.end_at_ms
        && facts.end_at_ms <= facts.max_end_at_ms
}

pub(crate) fn facts_match_resume_source(
    facts: &CurrentReadyFacts,
    expected_source_incarnation: IncarnationId,
    expected_capture: CaptureId,
    digest_matches: bool,
    source: &UnloadedFacts,
) -> bool {
    source.source_incarnation == expected_source_incarnation
        && source.capture == expected_capture
        && digest_matches
        && facts.started_at_ms == source.started_at_ms
        && facts.max_end_at_ms == source.max_end_at_ms
        && facts.startup_deadline_ms == source.startup_deadline_ms
}

pub(crate) fn facts_match_resumed(
    facts: &CurrentReadyFacts,
    is_resume: bool,
    expected_source_incarnation: IncarnationId,
    expected_capture: CaptureId,
    digest_matches: bool,
    source: &UnloadedFacts,
) -> bool {
    is_resume
        && facts_match_resume_source(
            facts,
            expected_source_incarnation,
            expected_capture,
            digest_matches,
            source,
        )
        && facts.end_at_ms == source.end_at_ms
        && current_facts(facts)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResumedRenewalFields {
    pub original_kind: LifecycleOperationKind,
    pub expected_source_incarnation: IncarnationId,
    pub expected_capture: CaptureId,
    pub expected_target_incarnation: IncarnationId,
    pub digest_matches: bool,
    pub current_kind: LifecycleOperationKind,
    pub renew_incarnation: IncarnationId,
    pub renew_end_at_ms: i64,
    pub renew_extend_only: bool,
}

pub(crate) fn facts_match_resumed_renewal(
    facts: &CurrentReadyFacts,
    fields: ResumedRenewalFields,
    source: &UnloadedFacts,
) -> bool {
    if !matches!(fields.original_kind, LifecycleOperationKind::Resume)
        || !matches!(fields.current_kind, LifecycleOperationKind::Renew)
        || fields.renew_end_at_ms < 0
    {
        return false;
    }
    // Nonnegative i64 values fit exactly in u64.
    #[allow(clippy::cast_sign_loss, reason = "negative lifetime rejected above")]
    let end = fields.renew_end_at_ms as u64;
    facts_match_resume_source(
        facts,
        fields.expected_source_incarnation,
        fields.expected_capture,
        fields.digest_matches,
        source,
    ) && fields.renew_incarnation == fields.expected_target_incarnation
        && current_facts(facts)
        && if fields.renew_extend_only {
            facts.end_at_ms >= end
        } else {
            facts.end_at_ms == end
        }
}

impl CurrentReadyFacts {
    /// A resumed execution keeps the complete original lifetime. The source
    /// must come from the authority's preceding Unloaded, not response input.
    #[must_use]
    pub fn matches_resumed(
        &self,
        original: &AcceptedLifecycleIntent,
        source: &UnloadedFacts,
    ) -> bool {
        let LifecycleOperation::Resume {
            source_incarnation,
            capture,
            manifest_digest,
            ..
        } = &original.request.operation
        else {
            return false;
        };
        facts_match_resumed(
            self,
            true,
            *source_incarnation,
            *capture,
            source.manifest_digest == *manifest_digest,
            source,
        )
    }

    /// The original resumed execution may be renewed without changing its
    /// source, start or total limit. Actual monotonic renewal admission and
    /// application still belong to the center and original local journal.
    #[must_use]
    pub fn matches_resumed_renewal(
        &self,
        original: &AcceptedLifecycleIntent,
        current: &AcceptedLifecycleIntent,
        source: &UnloadedFacts,
    ) -> bool {
        let LifecycleOperation::Resume {
            source_incarnation,
            capture,
            target_incarnation,
            manifest_digest,
        } = &original.request.operation
        else {
            return false;
        };
        let LifecycleOperation::Renew {
            incarnation,
            end_at_ms,
            extend_only,
        } = current.request.operation
        else {
            return false;
        };
        facts_match_resumed_renewal(
            self,
            ResumedRenewalFields {
                original_kind: LifecycleOperationKind::Resume,
                expected_source_incarnation: *source_incarnation,
                expected_capture: *capture,
                expected_target_incarnation: *target_incarnation,
                digest_matches: source.manifest_digest == *manifest_digest,
                current_kind: LifecycleOperationKind::Renew,
                renew_incarnation: incarnation,
                renew_end_at_ms: end_at_ms,
                renew_extend_only: extend_only,
            },
            source,
        )
    }
}

#[cfg(test)]
#[path = "resume_tests.rs"]
mod tests;
