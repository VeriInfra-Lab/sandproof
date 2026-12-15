//! A retained result from the original journal, not a capture execution request.
use super::{
    AcceptedLifecycleIntent, CaptureId, ContentDigest, CurrentReadyFacts, ExpectedSession,
    IncarnationId, LifecycleOperation, RetentionBinding,
};
use serde::{Deserialize, Serialize};

/// The provider must establish durable material custody, exact execution exit
/// and safe running-slot release before constructing this result. Matching
/// these public fields alone establishes none of those physical facts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnloadedFacts {
    pub source_incarnation: IncarnationId,
    pub capture: CaptureId,
    pub manifest_digest: ContentDigest,
    /// Checked total bytes of the complete bundle already held by the journal.
    pub material_bytes: u64,
    pub started_at_ms: u64,
    pub end_at_ms: u64,
    pub max_end_at_ms: u64,
    pub startup_deadline_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnloadObservation {
    pub request: AcceptedLifecycleIntent,
    pub outcome: UnloadOutcome,
}

/// One retained original result. Pending never means absence of effects.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum UnloadOutcome {
    Pending,
    Unloaded {
        facts: UnloadedFacts,
    },
    /// The original journal must establish the durable failed-Pause result,
    /// ended capture responsibility and confirmed continuation of the SAME
    /// native VM/epoch/generation. A current Running lookup is insufficient.
    OriginalContinued {
        facts: CurrentReadyFacts,
    },
}
impl UnloadOutcome {
    #[must_use]
    pub const fn unloaded(&self) -> Option<&UnloadedFacts> {
        match self {
            Self::Unloaded { facts } => Some(facts),
            _ => None,
        }
    }
    #[must_use]
    pub const fn continued(&self) -> Option<&CurrentReadyFacts> {
        match self {
            Self::OriginalContinued { facts } => Some(facts),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat Copy decision-input struct for Aeneas proof extraction"
)]
pub(crate) struct UnloadExpectation {
    pub request_matches: bool,
    pub is_unload: bool,
    pub source_incarnation: IncarnationId,
    pub capture: CaptureId,
    pub accepted_version: u64,
    pub center_deployment_matches_node: bool,
    pub expected: ExpectedSession,
    pub retention: RetentionBinding,
    pub request_valid: bool,
}

pub(crate) fn unload_matches_request_fields(
    expectation: UnloadExpectation,
    outcome: &UnloadOutcome,
) -> bool {
    expectation.request_matches
        && expectation.is_unload
        && expectation.accepted_version >= 2
        && matches!(expectation.expected, ExpectedSession::Version(v) if v >= 1)
        && super::authority::expected_accepted_version(expectation.expected)
            == Some(expectation.accepted_version)
        && expectation.center_deployment_matches_node
        && expectation.retention.valid_for(4096)
        && expectation.request_valid
        && match outcome {
            UnloadOutcome::Pending => true,
            UnloadOutcome::Unloaded { facts } => {
                facts.material_bytes > 0
                    && facts.source_incarnation == expectation.source_incarnation
                    && facts.capture == expectation.capture
                    && facts.started_at_ms <= facts.startup_deadline_ms
                    && facts.started_at_ms < facts.end_at_ms
                    && facts.end_at_ms <= facts.max_end_at_ms
            }
            UnloadOutcome::OriginalContinued { facts } => {
                facts.started_at_ms <= facts.startup_deadline_ms
                    && facts.started_at_ms <= facts.observed_at_ms
                    && facts.observed_at_ms < facts.end_at_ms
                    && facts.end_at_ms <= facts.max_end_at_ms
            }
        }
}

impl UnloadObservation {
    /// Complete envelope and value shape only. The authenticated original
    /// journal supplies the material/exit facts; the center checks its ledger.
    #[must_use]
    pub fn matches_request(&self, original: &AcceptedLifecycleIntent) -> bool {
        let LifecycleOperation::Unload {
            source_incarnation,
            capture,
        } = &original.request.operation
        else {
            return false;
        };
        unload_matches_request_fields(
            UnloadExpectation {
                request_matches: self.request == *original,
                is_unload: true,
                source_incarnation: *source_incarnation,
                capture: *capture,
                accepted_version: original.accepted_version,
                center_deployment_matches_node: original.center.deployment
                    == original.request.binding.node.deployment_id,
                expected: original.request.binding.expected,
                retention: original.retention,
                request_valid: original
                    .request
                    .validate(&original.request.binding.node)
                    .is_ok(),
            },
            &self.outcome,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::internal::{NodeIdentity, PositiveCounter};
    use crate::lifecycle::{
        CenterIdentity, LifecycleRequest, OperationBinding, OperationKey, PROTOCOL_VERSION,
        RequestSequence, RequestWindowId, SessionId,
    };

    fn unload_intent(expected: ExpectedSession, accepted_version: u64) -> AcceptedLifecycleIntent {
        let node = NodeIdentity {
            deployment_id: "deployment".try_into().unwrap(),
            node_id: "host".try_into().unwrap(),
            node_generation: PositiveCounter::try_from(1).unwrap(),
        };
        AcceptedLifecycleIntent {
            center: CenterIdentity {
                deployment: node.deployment_id.clone(),
                center: "center".try_into().unwrap(),
            },
            retention: RetentionBinding {
                slot: 1,
                window: 1.try_into().unwrap(),
            },
            accepted_version,
            request: LifecycleRequest {
                binding: OperationBinding {
                    protocol_version: PROTOCOL_VERSION,
                    node: node.clone(),
                    session: SessionId::try_from("session-1").unwrap(),
                    key: OperationKey {
                        deployment: node.deployment_id,
                        owner: "owner".try_into().unwrap(),
                        window: RequestWindowId::try_from(1).unwrap(),
                        sequence: RequestSequence::try_from(2).unwrap(),
                    },
                    expected,
                },
                operation: LifecycleOperation::Unload {
                    source_incarnation: 1.try_into().unwrap(),
                    capture: 1.try_into().unwrap(),
                },
            },
        }
    }

    #[test]
    fn h12_unload_rejects_absent_version_zero_invalid_request_and_foreign_center_deployment() {
        for (expected, accepted_version) in [
            (ExpectedSession::Absent, 1),
            (ExpectedSession::Version(0), 1),
        ] {
            let intent = unload_intent(expected, accepted_version);
            assert!(
                !UnloadObservation {
                    request: intent.clone(),
                    outcome: UnloadOutcome::Pending,
                }
                .matches_request(&intent)
            );
        }

        let mut bad_proto = unload_intent(ExpectedSession::Version(1), 2);
        bad_proto.request.binding.protocol_version = 0;
        assert!(
            !UnloadObservation {
                request: bad_proto.clone(),
                outcome: UnloadOutcome::Pending,
            }
            .matches_request(&bad_proto)
        );

        let mut foreign_center = unload_intent(ExpectedSession::Version(1), 2);
        foreign_center.center.deployment = "other-deployment".try_into().unwrap();
        assert!(
            !UnloadObservation {
                request: foreign_center.clone(),
                outcome: UnloadOutcome::Pending,
            }
            .matches_request(&foreign_center)
        );
    }
}
