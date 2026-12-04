//! Shared public messages for persistent training checkpoints.
//!
//! A decoded message carries no authorization or durable evidence. The center
//! binds it to the authenticated operation key and owns publication.

use crate::{
    ContractError, ResourceId, SandboxId,
    lifecycle::{IncarnationId, OperationKey, RequestSequence, RequestWindowId, SessionId},
};
use serde::{Deserialize, Serialize};
use std::num::{NonZeroU16, NonZeroU64};

pub mod host;

pub const PROTOCOL_VERSION: u16 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CheckpointId(ResourceId);

impl CheckpointId {
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl TryFrom<&str> for CheckpointId {
    type Error = ContractError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        ResourceId::try_from(value).map(Self)
    }
}

/// Stable logical target. A branch uses the original SDK sandbox ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TargetId {
    Original { session: SessionId },
    Branch { branch: SandboxId },
}

/// Binds a logical target to the exact parent VM and target execution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetExecution {
    pub target: TargetId,
    pub session: SessionId,
    pub incarnation: IncarnationId,
    pub generation: NonZeroU64,
}

/// Compare against the current ledger version for a fresh request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetPrecondition {
    pub execution: TargetExecution,
    pub version: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ForkSource {
    Target { expected: TargetPrecondition },
    Checkpoint { checkpoint: CheckpointId },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Checkpoint {
        expected: TargetPrecondition,
        retention_ms: Option<NonZeroU64>,
    },
    Restore {
        expected: TargetPrecondition,
        checkpoint: CheckpointId,
    },
    Fork {
        source: ForkSource,
        count: NonZeroU16,
    },
    Close {
        expected: TargetPrecondition,
    },
    Delete {
        checkpoint: CheckpointId,
    },
}

/// Save the complete normalized request. Test the protocol version for fresh
/// admission only, after checking the authenticated key for an existing entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub protocol_version: u16,
    pub window: RequestWindowId,
    pub sequence: RequestSequence,
    pub action: Action,
}

/// A confirmed acceptance and original query reference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Acceptance {
    pub operation: OperationKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaveMethod {
    Physical,
}

/// Public metadata of a published checkpoint. Physical location and route
/// credentials remain private.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub checkpoint: CheckpointId,
    pub captured: TargetExecution,
    pub template_revision: ResourceId,
    pub scope: ResourceId,
    pub save_method: SaveMethod,
    pub checkpoint_expires_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Completion {
    Saved { checkpoint: Checkpoint },
    Restored { current: TargetPrecondition },
    Forked { branches: Vec<TargetPrecondition> },
    Closed { branch: SandboxId },
    Deleted { checkpoint: CheckpointId },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    CheckpointUnavailable,
    UnsupportedScope,
    CaptureFailed,
    RestoreFailed,
    ForkFailed,
    TargetEnded,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Pending {},
    Reconciling {},
    CleaningUp {},
    Ready { completion: Completion },
    Failed { reason: Failure },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationView {
    pub operation: OperationKey,
    pub outcome: Outcome,
    /// Deadline of the retained operation result, when assigned by the ledger.
    pub result_expires_at_ms: Option<u64>,
}

/// Enabled management operations for this immutable template revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointCapabilities {
    pub checkpoint_scope: Option<ResourceId>,
    pub restore: bool,
    pub fork_from_target: bool,
    pub fork_from_checkpoint: bool,
}

/// Current context for a managed target. Device configuration and current
/// branch count are runtime facts distinct from the registered capabilities.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetView {
    pub current: TargetPrecondition,
    pub template_revision: ResourceId,
    pub capabilities: CheckpointCapabilities,
    pub vsock_configured: bool,
    pub active_branches: u16,
    pub instance_expires_at_ms: u64,
}

pub const DEFAULT_PAGE_SIZE: u16 = 32;
pub const MAX_PAGE_SIZE: u16 = 64;

/// Results are freshly filtered for the authenticated owner. A continuation
/// cursor is issued and verified by the public boundary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointPage {
    pub items: Vec<Checkpoint>,
    pub next_cursor: Option<String>,
}

pub mod restore;
