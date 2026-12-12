//! Original in-place recovery intent on the protected center/host boundary.

use super::{Action, Request, TargetExecution, TargetId};
use crate::{
    ResourceId,
    lifecycle::{ContentDigest, LifecycleAccessIdentity, OperationKey},
};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreDispatch {
    pub operation: OperationKey,
    pub request: Request,
    pub carrier: LifecycleAccessIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_route: Option<RestoreRouteIdentity>,
    pub candidate: TargetExecution,
    pub template_revision: ResourceId,
    pub manifest: ContentDigest,
    pub adoption: ContentDigest,
    /// Digest of the full original Redis plan, independent of its work position.
    pub original_prepare: ContentDigest,
}

impl RestoreDispatch {
    /// Checks identity equality only. Both authorities independently verify
    /// their own durable lifecycle and checkpoint records.
    #[must_use]
    pub fn matches_terminal(
        &self,
        terminal: &crate::lifecycle::TerminalLifecycleObservation,
    ) -> bool {
        let carrier = &self.carrier;
        let binding = &terminal.request.request.binding;
        matches!(&self.candidate.target, TargetId::Original { .. })
            && terminal.status == crate::lifecycle::TerminalStatus::Cleaned
            && terminal.matches_request(&terminal.request)
            && terminal.request.center == carrier.center
            && binding.node == carrier.node
            && binding.session == carrier.session
            && binding.key.owner == self.operation.owner
            && binding.key.deployment == self.operation.deployment
            && terminal.request.accepted_version > carrier.accepted_version
    }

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
            && match self.source_route.as_ref() {
                Some(route) => route.matches_branch_source(source, &self.operation),
                None => {
                    !matches!(source.target, TargetId::Branch { .. })
                        || source.generation.get() == 1
                }
            }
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

/// A host projects this from confirmed original preparation or a durable
/// guest capacity refusal observed before opening the host reader and fence.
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
    /// The original guest durably rejected coexistence and the host verified
    /// that no reader, fence, or preparation was established for this key.
    AdmissionRefused {
        evidence: ContentDigest,
    },
    /// The original host confirmed Destroy and found no original preparation
    /// rights or durable work in its open checkpoint history.
    EndedBeforePrepare {
        terminal: Box<crate::lifecycle::TerminalLifecycleObservation>,
    },
    /// The original native carrier retired and the exact fenced reader closed.
    EndedFencedBeforePrepare {
        terminal: Box<crate::lifecycle::TerminalLifecycleObservation>,
        reader: ContentDigest,
        evidence: ContentDigest,
    },
    /// An issued Prepare's reader closed after the exact native carrier retired.
    /// A missing Prepare digest records an issued request with unknown result.
    EndedDispatchedAfterTerminal {
        terminal: Box<crate::lifecycle::TerminalLifecycleObservation>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prepared: Option<ContentDigest>,
        reader: ContentDigest,
        evidence: ContentDigest,
    },
    /// Original host has durably fenced preparation after a known failure.
    /// Final cleanup and source readiness are reported independently.
    CleaningUp {
        evidence: ContentDigest,
    },
}

/// Original selected recovery and its single protected listener assignment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreActivationPermit {
    pub dispatch: RestoreDispatch,
    pub prepared: ContentDigest,
    pub port: NonZeroU16,
}

impl RestoreActivationPermit {
    #[must_use]
    pub fn valid(&self) -> bool {
        self.dispatch.valid() && *self.prepared.as_bytes() != [0; 32]
    }
}

/// Once the original host verifies all effects, this receipt may select the SDK route.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreActivationReceipt {
    pub permit: RestoreActivationPermit,
    pub activated: ContentDigest,
    pub listener: ContentDigest,
    pub source_revoked: ContentDigest,
}

impl RestoreActivationReceipt {
    #[must_use]
    pub fn matches(&self, permit: &RestoreActivationPermit) -> bool {
        self.permit == *permit
            && [self.activated, self.listener, self.source_revoked]
                .iter()
                .all(|value| *value.as_bytes() != [0; 32])
    }
}

/// Protected SDK route identity. The host resolves the credential in its original ledger.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreRouteIdentity {
    pub operation: OperationKey,
    pub execution: TargetExecution,
    pub port: NonZeroU16,
    pub listener: ContentDigest,
}

impl RestoreRouteIdentity {
    /// Match the earlier selected listener to a new operation on this exact branch.
    #[must_use]
    pub fn matches_branch_source(&self, source: &TargetExecution, next: &OperationKey) -> bool {
        matches!(source.target, TargetId::Branch { .. })
            && source.generation.get() > 1
            && self.execution == *source
            && self.operation != *next
            && self.operation.owner == next.owner
            && self.operation.deployment == next.deployment
            && *self.listener.as_bytes() != [0; 32]
    }

    #[must_use]
    pub fn matches_parent(&self, parent: &LifecycleAccessIdentity) -> bool {
        self.operation.owner == parent.operation.owner
            && self.operation.deployment == parent.operation.deployment
            && self.operation != parent.operation
            && self.execution.session == parent.session
            && self.execution.incarnation == parent.incarnation
            && *self.listener.as_bytes() != [0; 32]
            && !matches!(&self.execution.target, TargetId::Original { session } if *session != parent.session)
    }
}
