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

/// Material identity conveyed with a durable historical fork read claim.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForkReadIntent {
    pub reader: OperationKey,
    pub checkpoint: CheckpointId,
    pub captured: super::TargetExecution,
    pub node: NodeIdentity,
    pub template_revision: ResourceId,
    pub scope: ResourceId,
    pub manifest: ContentDigest,
    pub adoption: ContentDigest,
}
