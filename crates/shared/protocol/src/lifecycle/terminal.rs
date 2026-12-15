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

pub(crate) fn terminal_matches_request_fields(
    request_matches: bool,
    is_destroy: bool,
    accepted_version: u64,
    retention: RetentionBinding,
    expected: ExpectedSession,
) -> bool {
    request_matches
        && is_destroy
        && accepted_version > 0
        && retention.valid_for(4096)
        && super::authority::expected_accepted_version(expected) == Some(accepted_version)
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
            request.retention,
            request.request.binding.expected,
        )
    }
}
