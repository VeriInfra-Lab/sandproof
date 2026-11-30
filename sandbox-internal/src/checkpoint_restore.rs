//! Transport for the original registered restore work, with no caller-supplied VM identity.
use sandproof_protocol::{
    ResourceId,
    checkpoint::restore::{RestoreDispatch, RestorePreparationReceipt, RestorePreparationStatus},
    internal::NodeIdentity,
    lifecycle::{AuthenticatedCenterContext, ContentDigest},
};
use serde::{Deserialize, Serialize};
use std::{fmt::Write as _, num::NonZeroU16};

pub(crate) const PATH: &str = "/internal/checkpoint-restore-prepare";
pub(crate) const BODY_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RestorePreparationAction {
    Prepare,
    Observe,
    Read,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestorePreparationCall {
    pub dispatch: RestoreDispatch,
    pub action: RestorePreparationAction,
}

impl RestorePreparationCall {
    /// Deterministic private guest names for the original immutable restore plan.
    #[must_use]
    pub fn guest_ids(&self) -> Option<(ResourceId, ResourceId)> {
        let mut suffix = String::new();
        for byte in &self.dispatch.original_prepare.as_bytes()[..31] {
            write!(suffix, "{byte:02x}").expect("writing to String cannot fail");
        }
        Some((
            format!("r-{suffix}").try_into().ok()?,
            format!("c-{suffix}").try_into().ok()?,
        ))
    }

    pub(crate) fn matches_node(&self, node: &NodeIdentity) -> bool {
        self.dispatch.valid() && self.dispatch.carrier.node == *node
    }

    pub(crate) fn valid_for(&self, context: &AuthenticatedCenterContext) -> bool {
        self.matches_node(context.expected_node())
            && self.dispatch.carrier.validate(context).is_ok()
    }

    pub(crate) fn accepts(&self, reply: &RestorePreparationReceipt) -> bool {
        reply.dispatch == self.dispatch
            && match reply.status {
                RestorePreparationStatus::Prepared { prepared }
                | RestorePreparationStatus::CleaningUp { evidence: prepared } => {
                    *prepared.as_bytes() != [0; 32]
                }
            }
    }
}

pub(crate) const PHASE_PATH: &str = "/internal/checkpoint-restore-phase";

/// The registered center sends these only after reading the exact durable
/// selection or publication for the original operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RestorePhaseAction {
    ActivateSelected {
        prepared: ContentDigest,
        port: NonZeroU16,
    },
    ObserveSelected {
        prepared: ContentDigest,
    },
    RetireSource {
        prepared: ContentDigest,
        port: NonZeroU16,
        activation: ContentDigest,
        observe_only: bool,
    },
}

impl RestorePhaseAction {
    #[must_use]
    pub const fn prepared(self) -> ContentDigest {
        match self {
            Self::ActivateSelected { prepared, .. }
            | Self::ObserveSelected { prepared }
            | Self::RetireSource { prepared, .. } => prepared,
        }
    }

    fn valid(self) -> bool {
        present(self.prepared())
            && match self {
                Self::ActivateSelected { port, .. } => valid_port(port),
                Self::ObserveSelected { .. } => true,
                Self::RetireSource {
                    port, activation, ..
                } => valid_port(port) && present(activation),
            }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestorePhaseCall {
    pub dispatch: RestoreDispatch,
    pub action: RestorePhaseAction,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestorePhaseReceipt {
    pub dispatch: RestoreDispatch,
    pub status: RestorePhaseStatus,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RestorePhaseStatus {
    CandidateReady {
        prepared: ContentDigest,
        port: NonZeroU16,
        activation: ContentDigest,
    },
    SourceRetired {
        prepared: ContentDigest,
        port: NonZeroU16,
        activation: ContentDigest,
        evidence: ContentDigest,
    },
}

impl RestorePhaseCall {
    pub(crate) fn matches_node(&self, node: &NodeIdentity) -> bool {
        self.action.valid() && self.dispatch.valid() && self.dispatch.carrier.node == *node
    }

    pub(crate) fn valid_for(&self, context: &AuthenticatedCenterContext) -> bool {
        self.matches_node(context.expected_node())
            && self.dispatch.carrier.validate(context).is_ok()
    }

    /// The protected response must acknowledge this exact operation and cut.
    #[must_use]
    pub fn accepts(&self, reply: &RestorePhaseReceipt) -> bool {
        if reply.dispatch != self.dispatch || !self.action.valid() {
            return false;
        }
        match (self.action, reply.status) {
            (
                action @ (RestorePhaseAction::ActivateSelected { .. }
                | RestorePhaseAction::ObserveSelected { .. }),
                RestorePhaseStatus::CandidateReady {
                    prepared,
                    port,
                    activation,
                },
            ) => {
                action.prepared() == prepared
                    && valid_port(port)
                    && present(activation)
                    && !matches!(action, RestorePhaseAction::ActivateSelected { port: wanted, .. } if wanted != port)
            }
            (
                RestorePhaseAction::RetireSource {
                    prepared: expected,
                    port: wanted,
                    activation: published,
                    ..
                },
                RestorePhaseStatus::SourceRetired {
                    prepared,
                    port,
                    activation,
                    evidence,
                },
            ) => {
                expected == prepared
                    && wanted == port
                    && published == activation
                    && present(evidence)
            }
            _ => false,
        }
    }
}

fn present(digest: ContentDigest) -> bool {
    *digest.as_bytes() != [0; 32]
}

fn valid_port(port: NonZeroU16) -> bool {
    sandproof_controller_service::application::branching::BranchRelayPort::new(port.get()).is_some()
}
