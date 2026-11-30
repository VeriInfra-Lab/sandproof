//! Original in-place recovery intent on the protected center/host boundary.

use super::{Action, Request, TargetExecution, TargetId};
use crate::{
    ResourceId,
    lifecycle::{ContentDigest, LifecycleAccessIdentity, OperationKey},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreDispatch {
    pub operation: OperationKey,
    pub request: Request,
    pub carrier: LifecycleAccessIdentity,
    pub candidate: TargetExecution,
    pub template_revision: ResourceId,
    pub manifest: ContentDigest,
    pub adoption: ContentDigest,
    /// Digest of the full original Redis plan, independent of its work position.
    pub original_prepare: ContentDigest,
}

impl RestoreDispatch {
    #[must_use]
    pub fn valid(&self) -> bool {
        let Action::Restore { expected, .. } = &self.request.action else {
            return false;
        };
        let source = &expected.execution;
        self.request.protocol_version == super::PROTOCOL_VERSION
            && self.carrier.protocol_version == crate::lifecycle::PROTOCOL_VERSION
            && self.carrier.accepted_version != 0
            && self.operation.window == self.request.window
            && self.operation.sequence == self.request.sequence
            && self.operation.deployment == self.carrier.node.deployment_id
            && self.operation.deployment == self.carrier.center.deployment
            && self.operation.deployment == self.carrier.operation.deployment
            && self.operation.owner == self.carrier.operation.owner
            && self.operation != self.carrier.operation
            && source.session == self.carrier.session
            && source.incarnation == self.carrier.incarnation
            && self.candidate.session == source.session
            && self.candidate.incarnation == source.incarnation
            && self.candidate.target == source.target
            && self.candidate.generation > source.generation
            && !matches!(&source.target, TargetId::Original { session } if *session != source.session)
            && [&self.manifest, &self.adoption, &self.original_prepare]
                .iter()
                .all(|digest| *digest.as_bytes() != [0; 32])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestorePoll {
    /// The Redis dispatch claim was confirmed for this caller.
    Start,
    /// Query original host state only. A miss does not grant another Start.
    Observe,
}

/// A host projects this only from the confirmed original preparation row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestorePreparationReceipt {
    pub dispatch: RestoreDispatch,
    pub status: RestorePreparationStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RestorePreparationStatus {
    Prepared {
        prepared: ContentDigest,
    },
    /// Original host has durably fenced preparation after a known failure.
    /// Final cleanup and source readiness are reported independently.
    CleaningUp {
        evidence: ContentDigest,
    },
}
