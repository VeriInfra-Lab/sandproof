//! Private save dispatch on the authenticated center–host boundary.

use super::{Action, CheckpointId, PROTOCOL_VERSION, Request, TargetId};
use crate::{
    ResourceId,
    internal::NodeIdentity,
    lifecycle::{ContentDigest, OperationKey},
};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

/// Exact Redis-accepted intent. Authentication of the sender and the host's
/// live execution check are required independently of these fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveIntent {
    pub operation: OperationKey,
    pub request: Request,
    pub node: NodeIdentity,
    pub checkpoint: CheckpointId,
    pub template_revision: ResourceId,
    pub scope: ResourceId,
    pub storage_bytes: NonZeroU64,
    pub lifecycle_version: u64,
    pub checkpoint_expires_at_ms: u64,
}

impl SaveIntent {
    #[must_use]
    pub fn valid(&self) -> bool {
        let Action::Checkpoint { expected, .. } = &self.request.action else {
            return false;
        };
        self.operation.deployment == self.node.deployment_id
            && self.operation.window == self.request.window
            && self.operation.sequence == self.request.sequence
            && self.request.protocol_version == PROTOCOL_VERSION
            && !matches!(&expected.execution.target, TargetId::Original { session }
                if *session != expected.execution.session)
    }
}

/// Only constructed after the original host journal has confirmed adoption.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveAdoption {
    pub intent: SaveIntent,
    pub manifest: ContentDigest,
    pub adoption: ContentDigest,
    pub reserved_bytes: NonZeroU64,
}

/// Original parent route selected by the center, plus the exact save intent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveDispatch {
    pub intent: SaveIntent,
    pub parent: crate::lifecycle::LifecycleAccessIdentity,
}

impl SaveDispatch {
    #[must_use]
    pub fn valid(&self) -> bool {
        let Action::Checkpoint { expected, .. } = &self.intent.request.action else {
            return false;
        };
        self.intent.valid()
            && self.parent.node == self.intent.node
            && self.parent.session == expected.execution.session
            && self.parent.incarnation == expected.execution.incarnation
            && self.parent.operation.owner == self.intent.operation.owner
            && self.parent.operation != self.intent.operation
            && self.parent.accepted_version == self.intent.lifecycle_version
    }
}

pub const SAVE_PATH: &str = "/internal/checkpoint-save";
pub const SAVE_BODY_BYTES: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveCall {
    pub dispatch: SaveDispatch,
    pub observe: bool,
}

/// Protected assembly input for a single-tenant Gate A validation deployment.
/// This grant conveys no production release approval.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IsolatedSaveValidation {
    pub deployment: crate::DeploymentId,
    pub tenant: NonZeroU64,
    pub descriptor_digest: ContentDigest,
}
