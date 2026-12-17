//! Exact terminal confirmation and finite retained-position retirement.
//! These carriers are not proof tokens. The original journal must check its
//! own durable confirmation and all remaining resource/material responsibility.
use super::{
    ExpectedSession, LifecycleOperation, RetentionBinding, RetentionWindowId,
    TerminalLifecycleObservation, TerminalStatus,
};
use serde::{Deserialize, Serialize};

pub(crate) fn is_terminal_result_fields(
    status: TerminalStatus,
    is_destroy: bool,
    accepted_version: u64,
    center_deployment_matches_node: bool,
    retention: RetentionBinding,
    request_valid: bool,
    expected: ExpectedSession,
) -> bool {
    matches!(status, TerminalStatus::Cleaned)
        && super::terminal::terminal_matches_request_fields(
            true,
            is_destroy,
            accepted_version,
            center_deployment_matches_node,
            retention,
            request_valid,
            expected,
        )
}

#[allow(clippy::too_many_arguments)]
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "flat Copy decision-input parameters for Aeneas proof extraction"
)]
pub(crate) fn confirmed_result_matches_fields(
    result_matches: bool,
    status: TerminalStatus,
    is_destroy: bool,
    accepted_version: u64,
    center_deployment_matches_node: bool,
    retention: RetentionBinding,
    request_valid: bool,
    expected: ExpectedSession,
) -> bool {
    result_matches
        && is_terminal_result_fields(
            status,
            is_destroy,
            accepted_version,
            center_deployment_matches_node,
            retention,
            request_valid,
            expected,
        )
}

#[allow(clippy::too_many_arguments)]
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "flat Copy decision-input parameters for Aeneas proof extraction"
)]
pub(crate) fn closed_window_matches_fields(
    terminal_matches: bool,
    status: TerminalStatus,
    is_destroy: bool,
    accepted_version: u64,
    center_deployment_matches_node: bool,
    retention: RetentionBinding,
    request_valid: bool,
    expected: ExpectedSession,
    retired_through: RetentionWindowId,
) -> bool {
    is_terminal_result_fields(
        status,
        is_destroy,
        accepted_version,
        center_deployment_matches_node,
        retention,
        request_valid,
        expected,
    ) && terminal_matches
        && retired_through == retention.window
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmedLifecycleResult {
    pub result: TerminalLifecycleObservation,
}
impl ConfirmedLifecycleResult {
    #[must_use]
    pub fn matches(&self, result: &TerminalLifecycleObservation) -> bool {
        confirmed_result_matches_fields(
            self.result == *result,
            result.status,
            matches!(
                result.request.request.operation,
                LifecycleOperation::Destroy {}
            ),
            result.request.accepted_version,
            result.request.center.deployment == result.request.request.binding.node.deployment_id,
            result.request.retention,
            result
                .request
                .request
                .validate(&result.request.request.binding.node)
                .is_ok(),
            result.request.request.binding.expected,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LifecycleWindowClose {
    pub terminal: TerminalLifecycleObservation,
}
impl LifecycleWindowClose {
    /// Shape only. A caller cannot establish journal confirmation by sending
    /// this value, and closing never supplies missing physical cleanup facts.
    #[must_use]
    pub fn is_terminal_result(&self) -> bool {
        is_terminal_result_fields(
            self.terminal.status,
            matches!(
                self.terminal.request.request.operation,
                LifecycleOperation::Destroy {}
            ),
            self.terminal.request.accepted_version,
            self.terminal.request.center.deployment
                == self.terminal.request.request.binding.node.deployment_id,
            self.terminal.request.retention,
            self.terminal
                .request
                .request
                .validate(&self.terminal.request.request.binding.node)
                .is_ok(),
            self.terminal.request.request.binding.expected,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClosedLifecycleWindow {
    pub terminal: TerminalLifecycleObservation,
    pub retired_through: RetentionWindowId,
}
impl ClosedLifecycleWindow {
    /// Only the exact recent terminal stamp can acknowledge a repeated close.
    /// A newer frontier, absent row or echoed request alone cannot do so.
    #[must_use]
    pub fn matches(&self, request: &LifecycleWindowClose) -> bool {
        closed_window_matches_fields(
            self.terminal == request.terminal,
            request.terminal.status,
            matches!(
                request.terminal.request.request.operation,
                LifecycleOperation::Destroy {}
            ),
            request.terminal.request.accepted_version,
            request.terminal.request.center.deployment
                == request.terminal.request.request.binding.node.deployment_id,
            request.terminal.request.retention,
            request
                .terminal
                .request
                .request
                .validate(&request.terminal.request.request.binding.node)
                .is_ok(),
            request.terminal.request.request.binding.expected,
            self.retired_through,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::internal::{NodeIdentity, PositiveCounter};
    use crate::lifecycle::{
        AcceptedLifecycleIntent, CenterIdentity, LifecycleRequest, OperationBinding, OperationKey,
        PROTOCOL_VERSION, RequestSequence, RequestWindowId, SessionId,
    };

    fn destroy_observation(
        expected: ExpectedSession,
        accepted_version: u64,
    ) -> TerminalLifecycleObservation {
        let node = NodeIdentity {
            deployment_id: "deployment".try_into().unwrap(),
            node_id: "host".try_into().unwrap(),
            node_generation: PositiveCounter::try_from(1).unwrap(),
        };
        TerminalLifecycleObservation {
            request: AcceptedLifecycleIntent {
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
            },
            status: TerminalStatus::Cleaned,
        }
    }

    #[test]
    fn h12_confirmation_and_window_close_reject_absent_version_zero_and_invalid_envelope() {
        for (expected, accepted_version) in [
            (ExpectedSession::Absent, 1),
            (ExpectedSession::Version(0), 1),
        ] {
            let obs = destroy_observation(expected, accepted_version);
            let close = LifecycleWindowClose {
                terminal: obs.clone(),
            };
            assert!(!close.is_terminal_result());
            assert!(
                !ConfirmedLifecycleResult {
                    result: obs.clone(),
                }
                .matches(&obs)
            );
            assert!(
                !ClosedLifecycleWindow {
                    terminal: obs,
                    retired_through: 1.try_into().unwrap(),
                }
                .matches(&close)
            );
        }

        let mut bad_proto = destroy_observation(ExpectedSession::Version(1), 2);
        bad_proto.request.request.binding.protocol_version = 0;
        let bad_close = LifecycleWindowClose {
            terminal: bad_proto.clone(),
        };
        assert!(!bad_close.is_terminal_result());
        assert!(
            !ConfirmedLifecycleResult {
                result: bad_proto.clone(),
            }
            .matches(&bad_proto)
        );
        assert!(
            !ClosedLifecycleWindow {
                terminal: bad_proto,
                retired_through: 1.try_into().unwrap(),
            }
            .matches(&bad_close)
        );

        let mut foreign_center = destroy_observation(ExpectedSession::Version(1), 2);
        foreign_center.request.center.deployment = "other-deployment".try_into().unwrap();
        let foreign_close = LifecycleWindowClose {
            terminal: foreign_center.clone(),
        };
        assert!(!foreign_close.is_terminal_result());
        assert!(
            !ConfirmedLifecycleResult {
                result: foreign_center.clone(),
            }
            .matches(&foreign_center)
        );
        assert!(
            !ClosedLifecycleWindow {
                terminal: foreign_center,
                retired_through: 1.try_into().unwrap(),
            }
            .matches(&foreign_close)
        );
    }
}
