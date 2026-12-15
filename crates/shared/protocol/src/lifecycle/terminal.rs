//! Terminal query data; only the original physical/journal provider can supply
//! Cleaned. Intent reception, elapsed time and native slot release alone cannot.
use super::{AcceptedLifecycleIntent, ExpectedSession, LifecycleOperation, RetentionBinding};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalStatus {
    Pending,
    Cleaned,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalLifecycleObservation {
    pub request: AcceptedLifecycleIntent,
    pub status: TerminalStatus,
}

#[expect(
    clippy::fn_params_excessive_bools,
    reason = "flat Copy decision-input parameters for Aeneas proof extraction"
)]
pub(crate) fn terminal_matches_request_fields(
    request_matches: bool,
    is_destroy: bool,
    accepted_version: u64,
    center_deployment_matches_node: bool,
    retention: RetentionBinding,
    request_valid: bool,
    expected: ExpectedSession,
) -> bool {
    request_matches
        && is_destroy
        && accepted_version >= 2
        && matches!(expected, ExpectedSession::Version(v) if v >= 1)
        && super::authority::expected_accepted_version(expected) == Some(accepted_version)
        && center_deployment_matches_node
        && retention.valid_for(4096)
        && request_valid
}

impl TerminalLifecycleObservation {
    /// Complete request binding only. This does not prove that any resource
    /// was released, nor that the center has committed or confirmed the result.
    #[must_use]
    pub fn matches_request(&self, request: &AcceptedLifecycleIntent) -> bool {
        terminal_matches_request_fields(
            self.request == *request,
            matches!(request.request.operation, LifecycleOperation::Destroy {}),
            request.accepted_version,
            request.center.deployment == request.request.binding.node.deployment_id,
            request.retention,
            request
                .request
                .validate(&request.request.binding.node)
                .is_ok(),
            request.request.binding.expected,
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

    fn destroy_intent(expected: ExpectedSession, accepted_version: u64) -> AcceptedLifecycleIntent {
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
                operation: LifecycleOperation::Destroy {},
            },
        }
    }

    #[test]
    fn h12_terminal_rejects_absent_version_zero_invalid_request_and_foreign_center_deployment() {
        for (expected, accepted_version) in [
            (ExpectedSession::Absent, 1),
            (ExpectedSession::Version(0), 1),
        ] {
            let intent = destroy_intent(expected, accepted_version);
            let obs = TerminalLifecycleObservation {
                request: intent.clone(),
                status: TerminalStatus::Cleaned,
            };
            assert!(!obs.matches_request(&intent));
        }

        let mut bad_proto = destroy_intent(ExpectedSession::Version(1), 2);
        bad_proto.request.binding.protocol_version = 0;
        assert!(
            !TerminalLifecycleObservation {
                request: bad_proto.clone(),
                status: TerminalStatus::Cleaned,
            }
            .matches_request(&bad_proto)
        );

        let mut foreign_center = destroy_intent(ExpectedSession::Version(1), 2);
        foreign_center.center.deployment = "other-deployment".try_into().unwrap();
        assert!(
            !TerminalLifecycleObservation {
                request: foreign_center.clone(),
                status: TerminalStatus::Cleaned,
            }
            .matches_request(&foreign_center)
        );
    }
}
