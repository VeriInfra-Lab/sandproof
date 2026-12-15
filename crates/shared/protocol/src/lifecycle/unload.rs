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
pub(crate) struct UnloadExpectation {
    pub request_matches: bool,
    pub is_unload: bool,
    pub source_incarnation: IncarnationId,
    pub capture: CaptureId,
    pub accepted_version: u64,
    pub expected: ExpectedSession,
    pub retention: RetentionBinding,
}

pub(crate) fn unload_matches_request_fields(
    expectation: UnloadExpectation,
    outcome: &UnloadOutcome,
) -> bool {
    expectation.request_matches
        && expectation.is_unload
        && expectation.accepted_version > 0
        && super::authority::expected_accepted_version(expectation.expected)
            == Some(expectation.accepted_version)
        && expectation.retention.valid_for(4096)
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
                expected: original.request.binding.expected,
                retention: original.retention,
            },
            &self.outcome,
        )
    }
}
