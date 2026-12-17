//! Explicit projection of one original application's current Create query.
//! There are no native IDs, credentials, paths or invented host sequence here.
use super::request::LifecycleOperationKind;
use super::{
    AcceptedLifecycleIntent, ExpectedSession, IncarnationId, LifecycleOperation, RetentionBinding,
};
use serde::{Deserialize, Serialize};

/// A durable refusal of the original Create before native admission. This is
/// never inferred from Busy, an absent mapping, a timeout or an I/O failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CreateRefusalReason {
    Capacity,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurrentReadyFacts {
    pub started_at_ms: u64,
    pub end_at_ms: u64,
    pub max_end_at_ms: u64,
    pub startup_deadline_ms: u64,
    pub observed_at_ms: u64,
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn facts_match_renewed(
    facts: &CurrentReadyFacts,
    is_create_original: bool,
    target_incarnation: IncarnationId,
    create_startup_deadline_ms: u64,
    create_max_lifetime_ms: u64,
    is_renew_current: bool,
    renew_incarnation: IncarnationId,
    renew_end_at_ms: i64,
    renew_extend_only: bool,
) -> bool {
    if !is_create_original || !is_renew_current || renew_end_at_ms < 0 {
        return false;
    }
    // Nonnegative i64 values fit exactly in u64.
    #[allow(clippy::cast_sign_loss, reason = "negative lifetime rejected above")]
    let end = renew_end_at_ms as u64;
    renew_incarnation == target_incarnation
        && facts.startup_deadline_ms == create_startup_deadline_ms
        && facts.started_at_ms <= facts.startup_deadline_ms
        && facts.started_at_ms.checked_add(create_max_lifetime_ms) == Some(facts.max_end_at_ms)
        && facts.started_at_ms <= facts.observed_at_ms
        && facts.observed_at_ms < facts.end_at_ms
        && facts.end_at_ms <= facts.max_end_at_ms
        && if renew_extend_only {
            facts.end_at_ms >= end
        } else {
            facts.end_at_ms == end
        }
}

pub(crate) fn facts_match_create(
    facts: &CurrentReadyFacts,
    is_create: bool,
    startup_deadline_ms: u64,
    timeout_ms: u64,
    max_lifetime_ms: u64,
) -> bool {
    is_create
        && facts.startup_deadline_ms == startup_deadline_ms
        && facts.started_at_ms <= facts.startup_deadline_ms
        && facts.started_at_ms.checked_add(timeout_ms) == Some(facts.end_at_ms)
        && facts.started_at_ms.checked_add(max_lifetime_ms) == Some(facts.max_end_at_ms)
        && facts.started_at_ms <= facts.observed_at_ms
        && facts.observed_at_ms < facts.end_at_ms
        && facts.end_at_ms <= facts.max_end_at_ms
}

impl CurrentReadyFacts {
    /// Preserve the original execution and total lifetime after a normalized
    /// update. Actual application of the current Renew is a separate journal
    /// provider obligation; merely satisfying these values cannot prove it.
    #[must_use]
    pub fn matches_renewed(
        &self,
        original: &AcceptedLifecycleIntent,
        current: &AcceptedLifecycleIntent,
    ) -> bool {
        let LifecycleOperation::Create {
            create,
            target_incarnation,
        } = &original.request.operation
        else {
            return false;
        };
        let LifecycleOperation::Renew {
            incarnation,
            end_at_ms,
            extend_only,
        } = &current.request.operation
        else {
            return false;
        };
        facts_match_renewed(
            self,
            true,
            *target_incarnation,
            create.startup_deadline_ms,
            create.max_lifetime_ms,
            true,
            *incarnation,
            *end_at_ms,
            *extend_only,
        )
    }
    /// Shape and original-lifetime checks, not proof of physical observation.
    #[must_use]
    pub fn matches_create(&self, intent: &AcceptedLifecycleIntent) -> bool {
        let LifecycleOperation::Create { create, .. } = &intent.request.operation else {
            return false;
        };
        facts_match_create(
            self,
            true,
            create.startup_deadline_ms,
            create.timeout_ms,
            create.max_lifetime_ms,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum CurrentCreateReadiness {
    NotCurrent,
    NotRunning,
    Expired,
    Pending,
    /// Bound to this observation's full original request. The same durable
    /// refusal remains queryable while its current Destroy is being settled.
    Refused {
        reason: CreateRefusalReason,
    },
    Observed {
        facts: CurrentReadyFacts,
    },
}

/// Historical success and current readiness are independent. False historical
/// success does not mean no execution/effect, and none of these values releases.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateObservation {
    pub request: AcceptedLifecycleIntent,
    pub current_request: AcceptedLifecycleIntent,
    pub historical_create_succeeded: bool,
    pub readiness: CurrentCreateReadiness,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat Copy decision-input struct for Aeneas proof extraction"
)]
pub(crate) struct CreateObservationFields {
    pub request_matches: bool,
    pub original_deployment_matches: bool,
    pub original_target_incarnation: Option<IncarnationId>,
    pub original_startup_deadline_ms: u64,
    pub original_timeout_ms: u64,
    pub original_max_lifetime_ms: u64,
    pub original_accepted_version: u64,
    pub original_expected: ExpectedSession,
    pub original_retention: RetentionBinding,
    pub original_request_valid: bool,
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
    pub historical_create_succeeded: bool,
}

pub(crate) fn create_refusal_matches_fields(fields: CreateObservationFields) -> bool {
    if fields.historical_create_succeeded
        || fields.original_accepted_version != 1
        || super::authority::expected_accepted_version(fields.original_expected) != Some(1)
        || !matches!(fields.original_expected, ExpectedSession::Absent)
        || !fields.original_request_valid
    {
        return false;
    }
    fields.current_matches_original
        || (matches!(fields.current_op_kind, LifecycleOperationKind::Destroy)
            && fields.current_accepted_version > fields.original_accepted_version
            && super::authority::expected_accepted_version(fields.current_expected)
                == Some(fields.current_accepted_version)
            && fields.current_key_differs)
}

#[expect(
    clippy::too_many_lines,
    reason = "flat decision table for Aeneas proof extraction"
)]
pub(crate) fn create_observation_matches_fields(
    fields: CreateObservationFields,
    readiness: &CurrentCreateReadiness,
) -> bool {
    let Some(target_incarnation) = fields.original_target_incarnation else {
        return false;
    };
    if !fields.request_matches
        || !fields.original_request_valid
        || !fields.original_deployment_matches
        || fields.original_accepted_version == 0
        || super::authority::expected_accepted_version(fields.original_expected)
            != Some(fields.original_accepted_version)
        || !fields.original_retention.valid_for(4096)
        || !fields.current_envelope_matches
        || !fields.current_request_valid
        || fields.current_accepted_version < fields.original_accepted_version
        || super::authority::expected_accepted_version(fields.current_expected)
            != Some(fields.current_accepted_version)
    {
        return false;
    }
    if matches!(readiness, CurrentCreateReadiness::Refused { .. }) {
        return create_refusal_matches_fields(fields);
    }
    if !fields.current_matches_original {
        if matches!(fields.current_op_kind, LifecycleOperationKind::Unload)
            && !matches!(readiness, CurrentCreateReadiness::NotCurrent)
        {
            return continued_request_fields(
                Some(target_incarnation),
                fields.current_unload_source_incarnation,
                fields.original_accepted_version,
                fields.original_expected,
                fields.current_accepted_version,
                fields.current_expected,
                fields.current_key_differs,
            ) && match readiness {
                CurrentCreateReadiness::Observed { facts } => {
                    fields.historical_create_succeeded
                        && continued_facts(facts)
                        && facts.startup_deadline_ms == fields.original_startup_deadline_ms
                        && facts
                            .started_at_ms
                            .checked_add(fields.original_max_lifetime_ms)
                            == Some(facts.max_end_at_ms)
                }
                CurrentCreateReadiness::NotRunning
                | CurrentCreateReadiness::Expired
                | CurrentCreateReadiness::Pending => true,
                _ => false,
            };
        }
        if matches!(fields.current_op_kind, LifecycleOperationKind::Renew) {
            let Some(renew_incarnation) = fields.current_renew_incarnation else {
                return false;
            };
            if fields.current_accepted_version <= fields.original_accepted_version
                || !fields.current_key_differs
                || renew_incarnation != target_incarnation
            {
                return false;
            }
            return match readiness {
                CurrentCreateReadiness::Observed { facts } => {
                    fields.historical_create_succeeded
                        && facts_match_renewed(
                            facts,
                            true,
                            target_incarnation,
                            fields.original_startup_deadline_ms,
                            fields.original_max_lifetime_ms,
                            true,
                            renew_incarnation,
                            fields.current_renew_end_at_ms,
                            fields.current_renew_extend_only,
                        )
                }
                CurrentCreateReadiness::NotRunning
                | CurrentCreateReadiness::Expired
                | CurrentCreateReadiness::Pending => true,
                CurrentCreateReadiness::NotCurrent | CurrentCreateReadiness::Refused { .. } => {
                    false
                }
            };
        }
        return fields.current_accepted_version > fields.original_accepted_version
            && fields.current_key_differs
            && matches!(readiness, CurrentCreateReadiness::NotCurrent);
    }
    match readiness {
        CurrentCreateReadiness::NotCurrent | CurrentCreateReadiness::Refused { .. } => false,
        CurrentCreateReadiness::Observed { facts } => {
            fields.historical_create_succeeded
                && facts_match_create(
                    facts,
                    true,
                    fields.original_startup_deadline_ms,
                    fields.original_timeout_ms,
                    fields.original_max_lifetime_ms,
                )
        }
        CurrentCreateReadiness::NotRunning
        | CurrentCreateReadiness::Expired
        | CurrentCreateReadiness::Pending => true,
    }
}

impl CreateObservation {
    /// Full caller/response binding and finite value checks only. The sender,
    /// actual readonly call and all own checks require their original providers.
    #[must_use]
    pub fn matches_request(&self, original: &AcceptedLifecycleIntent) -> bool {
        let requested = &original.request.binding;
        let current = &self.current_request.request.binding;
        let (
            original_target_incarnation,
            original_startup_deadline_ms,
            original_timeout_ms,
            original_max_lifetime_ms,
        ) = match &original.request.operation {
            LifecycleOperation::Create {
                create,
                target_incarnation,
            } => (
                Some(*target_incarnation),
                create.startup_deadline_ms,
                create.timeout_ms,
                create.max_lifetime_ms,
            ),
            _ => (None, 0, 0, 0),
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
            && current.node == requested.node
            && current.session == requested.session
            && current.key.owner == requested.key.owner
            && current.key.deployment == requested.key.deployment;
        create_observation_matches_fields(
            CreateObservationFields {
                request_matches: self.request == *original,
                original_deployment_matches: original.center.deployment
                    == requested.node.deployment_id,
                original_target_incarnation,
                original_startup_deadline_ms,
                original_timeout_ms,
                original_max_lifetime_ms,
                original_accepted_version: original.accepted_version,
                original_expected: original.request.binding.expected,
                original_retention: original.retention,
                original_request_valid: original.request.validate(&requested.node).is_ok(),
                current_matches_original: self.current_request == *original,
                current_envelope_matches,
                current_request_valid: self
                    .current_request
                    .request
                    .validate(&requested.node)
                    .is_ok(),
                current_accepted_version: self.current_request.accepted_version,
                current_expected: current.expected,
                current_key_differs: current.key != requested.key,
                current_op_kind,
                current_unload_source_incarnation,
                current_renew_incarnation,
                current_renew_end_at_ms,
                current_renew_extend_only,
                historical_create_succeeded: self.historical_create_succeeded,
            },
            &self.readiness,
        )
    }
}

#[cfg(test)]
#[path = "observation_tests.rs"]
mod tests;

pub(crate) fn continued_request_fields(
    origin_target_incarnation: Option<IncarnationId>,
    current_unload_source_incarnation: Option<IncarnationId>,
    origin_accepted_version: u64,
    origin_expected: ExpectedSession,
    current_accepted_version: u64,
    current_expected: ExpectedSession,
    key_differs: bool,
) -> bool {
    let Some(target) = origin_target_incarnation else {
        return false;
    };
    let Some(source_incarnation) = current_unload_source_incarnation else {
        return false;
    };
    target == source_incarnation
        && current_accepted_version > origin_accepted_version
        && key_differs
        && super::authority::expected_accepted_version(current_expected)
            == Some(current_accepted_version)
        && super::authority::expected_accepted_version(origin_expected)
            == Some(origin_accepted_version)
}

pub(super) fn continued_facts(facts: &CurrentReadyFacts) -> bool {
    facts.started_at_ms <= facts.startup_deadline_ms
        && facts.started_at_ms <= facts.observed_at_ms
        && facts.observed_at_ms < facts.end_at_ms
        && facts.end_at_ms <= facts.max_end_at_ms
}
