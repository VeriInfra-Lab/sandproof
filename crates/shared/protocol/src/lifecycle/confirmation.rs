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
    retention: RetentionBinding,
    expected: ExpectedSession,
) -> bool {
    matches!(status, TerminalStatus::Cleaned)
        && super::terminal::terminal_matches_request_fields(
            true,
            is_destroy,
            accepted_version,
            retention,
            expected,
        )
}

pub(crate) fn confirmed_result_matches_fields(
    result_matches: bool,
    status: TerminalStatus,
    is_destroy: bool,
    accepted_version: u64,
    retention: RetentionBinding,
    expected: ExpectedSession,
) -> bool {
    result_matches
        && is_terminal_result_fields(status, is_destroy, accepted_version, retention, expected)
}

pub(crate) fn closed_window_matches_fields(
    terminal_matches: bool,
    status: TerminalStatus,
    is_destroy: bool,
    accepted_version: u64,
    retention: RetentionBinding,
    expected: ExpectedSession,
    retired_through: RetentionWindowId,
) -> bool {
    is_terminal_result_fields(status, is_destroy, accepted_version, retention, expected)
        && terminal_matches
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
            result.request.retention,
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
            self.terminal.request.retention,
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
            request.terminal.request.retention,
            request.terminal.request.request.binding.expected,
            self.retired_through,
        )
    }
}
