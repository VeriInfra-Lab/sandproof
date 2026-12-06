//! Private save dispatch on the authenticated center–host boundary.

use super::{Action, CheckpointId, PROTOCOL_VERSION, Request, TargetId};
use crate::{
    ResourceId,
    internal::NodeIdentity,
    lifecycle::{ContentDigest, OperationKey},
};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

/// Logical root target from the host's original accepted Create record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitialWorkspaceTarget {
    pub create: OperationKey,
    pub session: crate::lifecycle::SessionId,
    /// The original accepted Create's absolute startup deadline. A legacy
    /// credential without it can only be used for observation and cleanup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_deadline_ms: Option<NonZeroU64>,
}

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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub physical_parents: Vec<MaterialParent>,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialKind {
    ProcessImage,
    FileLayer,
}

/// Physical dependency on the exact adopted parent of the given kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialParent {
    pub checkpoint: CheckpointId,
    pub adoption: ContentDigest,
    pub kind: MaterialKind,
}

/// The only standard whole-root scope. Legacy workspace labels keep their identities.
pub const WHOLE_ROOT_SCOPE: &str = "training-whole-root-v1";

/// Immutable provenance of the actual standard whole-root material.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WholeRootSaveMaterial {
    /// Global Create descriptor, never the host-local path projection.
    pub template: ContentDigest,
    pub base: ContentDigest,
    pub tool: ContentDigest,
    pub writer_runtime: ContentDigest,
    pub mount_rules: ContentDigest,
    pub capture_policy: ContentDigest,
}

impl WholeRootSaveMaterial {
    #[must_use]
    pub fn valid(self) -> bool {
        [
            self.template,
            self.base,
            self.tool,
            self.writer_runtime,
            self.mount_rules,
            self.capture_policy,
        ]
        .into_iter()
        .all(|digest| *digest.as_bytes() != [0; 32])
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
    pub physical_parents: Vec<MaterialParent>,
    /// Produced only from the bound version of the actual adopted manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whole_root_material: Option<WholeRootSaveMaterial>,
}

/// Preserve the existing successful JSON shape on the registered Save path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SaveOutcome {
    Adopted(SaveAdoption),
    Cleanup(SaveCleanup),
    SourceExited(Box<SaveExitCleanup>),
}

impl SaveOutcome {
    #[must_use]
    pub fn matches(&self, intent: &SaveIntent) -> bool {
        match self {
            Self::Adopted(receipt) => {
                receipt.intent == *intent
                    && receipt.reserved_bytes <= intent.storage_bytes
                    && match receipt.whole_root_material {
                        None => intent.scope.as_str() != WHOLE_ROOT_SCOPE,
                        Some(material) => {
                            intent.scope.as_str() == WHOLE_ROOT_SCOPE
                                && material.valid()
                                && receipt.physical_parents.is_empty()
                        }
                    }
            }
            Self::Cleanup(receipt) => receipt.matches(intent),
            Self::SourceExited(receipt) => receipt.matches(intent),
        }
    }
}

/// Original authenticated host's durable failure and optional guest closure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveCleanup {
    pub intent: SaveIntent,
    pub manifest: ContentDigest,
    pub host_cleanup: ContentDigest,
    pub guest: Option<SaveGuestCleanup>,
}

impl SaveCleanup {
    #[must_use]
    pub fn matches(&self, intent: &SaveIntent) -> bool {
        let nonzero = |evidence: ContentDigest| *evidence.as_bytes() != [0; 32];
        self.intent == *intent
            && nonzero(self.manifest)
            && nonzero(self.host_cleanup)
            && self.guest.as_ref().is_none_or(|guest| {
                nonzero(guest.staging_retired) && nonzero(guest.source_continues)
            })
    }
}

/// Original host's committed exit cleanup. The three facts bind the same Save
/// key and execution as the host's exclusive, durable terminal decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveExitCleanup {
    pub intent: SaveIntent,
    pub parent: crate::lifecycle::LifecycleAccessIdentity,
    pub source_exit: ContentDigest,
    pub storage_released: ContentDigest,
    pub staging_retired: ContentDigest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_host_cleanup: Option<SaveCleanup>,
}

impl SaveExitCleanup {
    #[must_use]
    pub fn matches(&self, intent: &SaveIntent) -> bool {
        self.intent == *intent
            && [
                self.source_exit,
                self.storage_released,
                self.staging_retired,
            ]
            .into_iter()
            .all(|digest| *digest.as_bytes() != [0; 32])
            && self
                .prior_host_cleanup
                .as_ref()
                .is_none_or(|cleanup| cleanup.guest.is_none() && cleanup.matches(intent))
    }
}

/// Both observations must be verified under the original capture identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveGuestCleanup {
    pub staging_retired: ContentDigest,
    pub source_continues: ContentDigest,
}

/// Original parent route selected by the center, plus the exact save intent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveDispatch {
    pub intent: SaveIntent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_route: Option<super::restore::RestoreRouteIdentity>,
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
            && match self.source_route.as_ref() {
                Some(route) => {
                    route.matches_branch_source(&expected.execution, &self.intent.operation)
                }
                None => {
                    !matches!(expected.execution.target, super::TargetId::Branch { .. })
                        || expected.execution.generation.get() == 1
                }
            }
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

/// Material identity conveyed with a durable historical fork read claim.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForkReadIntent {
    pub destination: crate::lifecycle::LifecycleAccessIdentity,
    pub reader: OperationKey,
    pub checkpoint: CheckpointId,
    pub captured: super::TargetExecution,
    pub node: NodeIdentity,
    pub template_revision: ResourceId,
    pub scope: ResourceId,
    pub manifest: ContentDigest,
    pub adoption: ContentDigest,
}
