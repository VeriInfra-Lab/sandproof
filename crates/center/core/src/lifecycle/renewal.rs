//! Exact SDK result confirmation and rolling deletion of its prior checkpoint.
//! No current observation, authorization, deadline or reservation is changed.
use super::{CenterState, DecisionError, LifecycleOperationRecord, Sandbox};
use sandproof_protocol::lifecycle::{
    AcceptedLifecycleIntent, ConfirmedRenewal, ExpectedSession, LifecycleOperation,
    RenewalConfirmation,
};

fn saved_result(operation: &LifecycleOperationRecord) -> Option<RenewalConfirmation> {
    let facts = operation.running.as_ref()?;
    let result = RenewalConfirmation {
        request: operation.intent.clone(),
        effective_end_at_ms: i64::try_from(facts.end_at_ms).ok()?,
    };
    result.is_sdk_renewal().then_some(result)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RenewalConfirmationDecision {
    Idempotent,
    RecordInitial,
    CompactAndAdvance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct PreviousRenewalCheck {
    pub(crate) matches_result: bool,
    pub(crate) accepted_version: u64,
    pub(crate) old_record_found: bool,
    pub(crate) old_saved_matches_and_not_last: bool,
    pub(crate) old_has_sampled_time: bool,
}

pub(crate) fn valid_version_link_fields(
    prior_version: u64,
    expected: ExpectedSession,
    compacted_sdk_through: Option<u64>,
    confirmed_version: Option<u64>,
) -> bool {
    let ExpectedSession::Version(expected) = expected else {
        return false;
    };
    if expected == prior_version {
        return true;
    }
    match (compacted_sdk_through, confirmed_version) {
        (Some(through), Some(confirmed)) => {
            prior_version < expected && expected <= through && expected < confirmed
        }
        _ => false,
    }
}

pub(crate) fn sdk_confirmation_order_step(
    is_sdk_renew: bool,
    accepted_version: u64,
    confirmed_version: Option<u64>,
    unconfirmed_seen: bool,
) -> Option<bool> {
    if !is_sdk_renew {
        return Some(unconfirmed_seen);
    }
    if let Some(version) = confirmed_version {
        if accepted_version < version {
            return None;
        }
        if accepted_version > version {
            if unconfirmed_seen {
                return None;
            }
            return Some(true);
        }
        return Some(unconfirmed_seen);
    }
    if unconfirmed_seen {
        return None;
    }
    Some(true)
}

#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn valid_renewal_checkpoint_core(
    order_valid: bool,
    confirmed_version: Option<u64>,
    saved_matches: bool,
    compacted_sdk_through: Option<u64>,
    has_compacted_sampled_max: bool,
    through_present_in_operations: bool,
) -> bool {
    if !order_valid {
        return false;
    }
    let Some(confirmed) = confirmed_version else {
        return compacted_sdk_through.is_none() && !has_compacted_sampled_max;
    };
    if !saved_matches {
        return false;
    }
    match compacted_sdk_through {
        None => !has_compacted_sampled_max,
        Some(through) => {
            through >= 2
                && through < confirmed
                && has_compacted_sampled_max
                && !through_present_in_operations
        }
    }
}

#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn decide_confirm_renewal(
    confirmed_matches: bool,
    confirmation_matches: bool,
    result_version: u64,
    previous: Option<PreviousRenewalCheck>,
) -> Result<RenewalConfirmationDecision, DecisionError> {
    if !confirmed_matches {
        return Err(DecisionError::Invalid);
    }
    if !confirmation_matches {
        return Err(DecisionError::Conflict);
    }
    let Some(prev) = previous else {
        return Ok(RenewalConfirmationDecision::RecordInitial);
    };
    if prev.matches_result {
        return Ok(RenewalConfirmationDecision::Idempotent);
    }
    if prev.accepted_version >= result_version {
        return Err(DecisionError::Stale);
    }
    if !prev.old_record_found {
        return Err(DecisionError::Invalid);
    }
    if !prev.old_saved_matches_and_not_last {
        return Err(DecisionError::Conflict);
    }
    if !prev.old_has_sampled_time {
        return Err(DecisionError::Invalid);
    }
    Ok(RenewalConfirmationDecision::CompactAndAdvance)
}

impl Sandbox {
    /// Public operations may intervene after an applied SDK result. Inspect
    /// the original whole bounded history, not just the current operation.
    #[must_use]
    pub fn unconfirmed_sdk_renewal(&self) -> Option<&AcceptedLifecycleIntent> {
        let confirmed = self
            .confirmed_renewal
            .as_ref()
            .map(|result| result.request.accepted_version);
        let mut index = 0;
        while index < self.operations.len() {
            let intent = &self.operations[index].intent;
            if intent.request.binding.key.window.get() == 2
                && matches!(intent.request.operation, LifecycleOperation::Renew { .. })
                && confirmed.is_none_or(|version| intent.accepted_version > version)
            {
                return Some(intent);
            }
            index += 1;
        }
        None
    }

    pub(crate) fn valid_renewal_checkpoint(&self) -> bool {
        let order_valid = self.valid_sdk_confirmation_order();
        let confirmed_version = self
            .confirmed_renewal
            .as_ref()
            .map(|checkpoint| checkpoint.request.accepted_version);
        let saved_matches = self.confirmed_renewal.as_ref().is_some_and(|checkpoint| {
            self.find_operation(&checkpoint.request.request.binding.key)
                .is_some_and(|record| saved_result(record).as_ref() == Some(checkpoint))
        });
        let through_present_in_operations = self.compacted_sdk_through.is_some_and(|through| {
            self.operations
                .iter()
                .any(|record| record.intent.accepted_version == through)
        });
        valid_renewal_checkpoint_core(
            order_valid,
            confirmed_version,
            saved_matches,
            self.compacted_sdk_through,
            self.compacted_sampled_acceptance_max_ms.is_some(),
            through_present_in_operations,
        )
    }

    fn valid_sdk_confirmation_order(&self) -> bool {
        let confirmed = self
            .confirmed_renewal
            .as_ref()
            .map(|result| result.request.accepted_version);
        let mut unconfirmed = false;
        let mut index = 0;
        while index < self.operations.len() {
            let intent = &self.operations[index].intent;
            let is_sdk_renew = intent.request.binding.key.window.get() == 2
                && matches!(intent.request.operation, LifecycleOperation::Renew { .. });
            let Some(next_unconfirmed) = sdk_confirmation_order_step(
                is_sdk_renew,
                intent.accepted_version,
                confirmed,
                unconfirmed,
            ) else {
                return false;
            };
            unconfirmed = next_unconfirmed;
            index += 1;
        }
        true
    }

    /// A hole is permitted only before the retained complete confirmed SDK
    /// result and within versions actually removed by the rolling transition.
    /// The prune transition must additionally preserve which rows were removed;
    /// these structural checks do not assert arbitrary deleted histories valid.
    pub(crate) fn valid_version_link(
        &self,
        previous: &LifecycleOperationRecord,
        operation: &LifecycleOperationRecord,
    ) -> bool {
        valid_version_link_fields(
            previous.intent.accepted_version,
            operation.intent.request.binding.expected,
            self.compacted_sdk_through,
            self.confirmed_renewal
                .as_ref()
                .map(|checkpoint| checkpoint.request.accepted_version),
        )
    }
}

impl CenterState {
    /// Read only the exact application result already saved at this authority.
    /// A historical result here supplies neither current Ready nor permission.
    /// # Errors
    /// Unknown/unapplied/public results and changed complete inputs refuse.
    pub fn lifecycle_renewal_confirmation(
        &self,
        intent: &AcceptedLifecycleIntent,
    ) -> Result<RenewalConfirmation, DecisionError> {
        if !self.is_valid() {
            return Err(DecisionError::Invalid);
        }
        let binding = &intent.request.binding;
        let index = self.index(&binding.key.owner, binding.session.as_protocol_id())?;
        let operation = self.sandboxes[index]
            .find_operation(&binding.key)
            .ok_or(DecisionError::Stale)?;
        if operation.intent != *intent {
            return Err(DecisionError::Conflict);
        }
        saved_result(operation).ok_or(DecisionError::Unavailable)
    }

    /// Apply only the exact original Host's durable confirmation. Delete at
    /// most the previous full, applied SDK checkpoint; the new one stays full.
    /// The caller persists this transition with the original business CAS.
    /// # Errors
    /// Changed/unapplied/late results cannot acknowledge absence or roll back.
    pub fn confirm_lifecycle_renewal(
        &self,
        confirmed: &ConfirmedRenewal,
    ) -> Result<Self, DecisionError> {
        let result = &confirmed.result;
        let confirmed_matches = confirmed.matches(result);
        let confirmation_matches = if confirmed_matches {
            self.lifecycle_renewal_confirmation(&result.request)? == *result
        } else {
            false
        };
        let binding = &result.request.request.binding;
        let index = if confirmed_matches && confirmation_matches {
            self.index(&binding.key.owner, binding.session.as_protocol_id())?
        } else {
            0
        };
        let previous_check = if confirmed_matches && confirmation_matches {
            let original = &self.sandboxes[index];
            original.confirmed_renewal.as_ref().map(|previous| {
                let old = original.find_operation(&previous.request.request.binding.key);
                let old_saved_matches_and_not_last = old.is_some_and(|record| {
                    saved_result(record).as_ref() == Some(previous)
                        && original.operations.last() != Some(record)
                });
                let old_has_sampled_time =
                    old.is_some_and(|record| record.acceptance_time.sampled_at_ms().is_some());
                PreviousRenewalCheck {
                    matches_result: previous == result,
                    accepted_version: previous.request.accepted_version,
                    old_record_found: old.is_some(),
                    old_saved_matches_and_not_last,
                    old_has_sampled_time,
                }
            })
        } else {
            None
        };
        match decide_confirm_renewal(
            confirmed_matches,
            confirmation_matches,
            result.request.accepted_version,
            previous_check,
        )? {
            RenewalConfirmationDecision::Idempotent => return Ok(self.clone()),
            RenewalConfirmationDecision::RecordInitial
            | RenewalConfirmationDecision::CompactAndAdvance => {}
        }
        let original = &self.sandboxes[index];
        // Finish the immutable projection before borrowing the destination.
        // No reference into next crosses the ordered copy loop.
        let replacement = if let Some(previous) = &original.confirmed_renewal {
            let old = original
                .find_operation(&previous.request.request.binding.key)
                .ok_or(DecisionError::Invalid)?;
            let sampled = old
                .acceptance_time
                .sampled_at_ms()
                .ok_or(DecisionError::Invalid)?;
            let mut retained = Vec::new();
            let mut cursor = 0;
            while cursor < original.operations.len() {
                let operation = &original.operations[cursor];
                if operation.intent != old.intent {
                    retained.push(operation.clone());
                }
                cursor += 1;
            }
            let sampled_max = original
                .compacted_sampled_acceptance_max_ms
                .map_or(sampled, |old| old.max(sampled));
            Some((retained, old.intent.accepted_version, sampled_max))
        } else {
            None
        };
        let mut next = self.clone();
        let session = &mut next.sandboxes[index];
        if let Some((retained, through, sampled_max)) = replacement {
            session.operations = retained;
            session.compacted_sdk_through = Some(through);
            session.compacted_sampled_acceptance_max_ms = Some(sampled_max);
        }
        session.confirmed_renewal = Some(result.clone());
        if !next.is_valid() {
            return Err(DecisionError::Invalid);
        }
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_link_enforces_strict_monotone_compaction_holes() {
        assert!(!valid_version_link_fields(
            1,
            ExpectedSession::Absent,
            None,
            None
        ));
        assert!(valid_version_link_fields(
            1,
            ExpectedSession::Version(1),
            None,
            None
        ));
        assert!(!valid_version_link_fields(
            1,
            ExpectedSession::Version(2),
            None,
            None
        ));
        assert!(valid_version_link_fields(
            1,
            ExpectedSession::Version(2),
            Some(2),
            Some(3)
        ));
        assert!(!valid_version_link_fields(
            1,
            ExpectedSession::Version(3),
            Some(2),
            Some(3)
        ));
        assert!(!valid_version_link_fields(
            3,
            ExpectedSession::Version(2),
            Some(2),
            Some(4)
        ));
    }

    #[test]
    fn renewal_checkpoint_and_decide_confirm_enforce_order_and_progress() {
        assert_eq!(sdk_confirmation_order_step(true, 1, Some(2), false), None);
        assert_eq!(
            sdk_confirmation_order_step(true, 3, Some(2), false),
            Some(true)
        );
        assert_eq!(sdk_confirmation_order_step(true, 4, Some(2), true), None);

        assert!(valid_renewal_checkpoint_core(
            true,
            Some(3),
            true,
            Some(2),
            true,
            false
        ));
        assert!(!valid_renewal_checkpoint_core(
            true,
            Some(3),
            true,
            Some(2),
            true,
            true
        ));
        assert!(!valid_renewal_checkpoint_core(
            true,
            Some(3),
            true,
            Some(3),
            true,
            false
        ));

        assert_eq!(
            decide_confirm_renewal(true, true, 2, None),
            Ok(RenewalConfirmationDecision::RecordInitial)
        );
        assert_eq!(
            decide_confirm_renewal(
                true,
                true,
                3,
                Some(PreviousRenewalCheck {
                    matches_result: false,
                    accepted_version: 3,
                    old_record_found: true,
                    old_saved_matches_and_not_last: true,
                    old_has_sampled_time: true,
                })
            ),
            Err(DecisionError::Stale)
        );
        assert_eq!(
            decide_confirm_renewal(
                true,
                true,
                4,
                Some(PreviousRenewalCheck {
                    matches_result: false,
                    accepted_version: 3,
                    old_record_found: true,
                    old_saved_matches_and_not_last: true,
                    old_has_sampled_time: true,
                })
            ),
            Ok(RenewalConfirmationDecision::CompactAndAdvance)
        );
    }
}
