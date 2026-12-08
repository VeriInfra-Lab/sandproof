//! Transport for the original registered restore work, with no caller-supplied VM identity.
use sandproof_protocol::checkpoint::restore::{RestoreActivationPermit, RestoreActivationReceipt};
use sandproof_protocol::{
    ResourceId,
    checkpoint::restore::{RestoreDispatch, RestorePreparationReceipt, RestorePreparationStatus},
    internal::NodeIdentity,
    lifecycle::{AuthenticatedCenterContext, ContentDigest, TerminalLifecycleObservation},
};
use serde::{Deserialize, Serialize};
use std::{fmt::Write as _, num::NonZeroU16};

pub(crate) const PATH: &str = "/internal/checkpoint-restore-prepare";
pub(crate) const ACTIVATION_PATH: &str = "/internal/checkpoint-restore-activate";
pub(crate) const RESTORED_DATA_PATH: &str = "/internal/restored-data";
pub(crate) const BODY_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreActivationAction {
    Activate,
    Observe,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreActivationCall {
    pub permit: RestoreActivationPermit,
    pub action: RestoreActivationAction,
}

impl RestoreActivationCall {
    pub(crate) fn matches_node(&self, node: &NodeIdentity) -> bool {
        self.permit.valid() && self.permit.dispatch.carrier.node == *node
    }

    pub(crate) fn accepts(&self, reply: &RestoreActivationReceipt) -> bool {
        reply.matches(&self.permit)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RestorePreparationAction {
    Prepare,
    Observe,
    Read,
    ObserveEndedBeforePrepare,
    FinishFencedAfterTerminal {
        terminal: Box<TerminalLifecycleObservation>,
    },
    FinishDispatchedAfterTerminal {
        terminal: Box<TerminalLifecycleObservation>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_prepared: Option<ContentDigest>,
    },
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
        self.dispatch.valid()
            && self.dispatch.carrier.node == *node
            && match &self.action {
                RestorePreparationAction::FinishFencedAfterTerminal { terminal } => {
                    self.dispatch.matches_terminal(terminal)
                }
                RestorePreparationAction::FinishDispatchedAfterTerminal {
                    terminal,
                    expected_prepared,
                } => {
                    self.dispatch.matches_terminal(terminal)
                        && expected_prepared.is_none_or(present)
                }
                _ => true,
            }
    }

    pub(crate) fn valid_for(&self, context: &AuthenticatedCenterContext) -> bool {
        self.matches_node(context.expected_node())
            && self.dispatch.carrier.validate(context).is_ok()
    }

    pub(crate) fn accepts(&self, reply: &RestorePreparationReceipt) -> bool {
        reply.dispatch == self.dispatch
            && match reply.status {
                RestorePreparationStatus::Prepared { prepared }
                | RestorePreparationStatus::AdmissionRefused { evidence: prepared }
                | RestorePreparationStatus::CleaningUp { evidence: prepared } => {
                    matches!(
                        self.action,
                        RestorePreparationAction::Prepare
                            | RestorePreparationAction::Observe
                            | RestorePreparationAction::Read
                    ) && *prepared.as_bytes() != [0; 32]
                }
                RestorePreparationStatus::EndedBeforePrepare { ref terminal } => {
                    self.action == RestorePreparationAction::ObserveEndedBeforePrepare
                        && self.dispatch.matches_terminal(terminal)
                }
                RestorePreparationStatus::EndedFencedBeforePrepare {
                    ref terminal,
                    reader,
                    evidence,
                } => {
                    matches!(
                        &self.action,
                        RestorePreparationAction::FinishFencedAfterTerminal { terminal: expected }
                            if terminal == expected && self.dispatch.matches_terminal(terminal)
                    ) && present(reader)
                        && present(evidence)
                }
                RestorePreparationStatus::EndedDispatchedAfterTerminal {
                    ref terminal,
                    prepared,
                    reader,
                    evidence,
                } => {
                    matches!(
                        &self.action,
                        RestorePreparationAction::FinishDispatchedAfterTerminal {
                            terminal: expected,
                            expected_prepared,
                        } if terminal == expected
                            && self.dispatch.matches_terminal(terminal)
                            && expected_prepared.is_none_or(|digest| Some(digest) == prepared)
                    ) && prepared.is_none_or(present)
                        && present(reader)
                        && present(evidence)
                }
            }
    }
}

pub(crate) const PHASE_PATH: &str = "/internal/checkpoint-restore-phase";

/// These actions follow the center's confirmed original selection.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RestorePhaseAction {
    KeepSource {
        refusal: ContentDigest,
    },
    RetireSource {
        prepared: ContentDigest,
        port: NonZeroU16,
        listener: ContentDigest,
        observe_only: bool,
    },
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

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RestorePhaseStatus {
    SourceResumed {
        refusal: ContentDigest,
        listener: ContentDigest,
        reader: sandproof_controller_service::CheckpointMaterialReaderReleased,
    },
    SourceRetired {
        prepared: ContentDigest,
        port: NonZeroU16,
        listener: ContentDigest,
        evidence: ContentDigest,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reader: Option<sandproof_controller_service::CheckpointMaterialReaderReleased>,
    },
}

impl RestorePhaseCall {
    /// Derive an exact retirement command from a publication read back by the
    /// registered center. The listener proof is distinct from the activation
    /// proof. This constructor does not itself confirm a Redis publication.
    #[must_use]
    pub fn retire_published(
        receipt: &RestoreActivationReceipt,
        observe_only: bool,
    ) -> Option<Self> {
        let permit = &receipt.permit;
        if !permit.valid() || !valid_port(permit.port) || !receipt.matches(permit) {
            return None;
        }
        Some(Self {
            dispatch: permit.dispatch.clone(),
            action: RestorePhaseAction::RetireSource {
                prepared: permit.prepared,
                port: permit.port,
                listener: receipt.listener,
                observe_only,
            },
        })
    }

    pub(crate) fn matches_node(&self, node: &NodeIdentity) -> bool {
        self.dispatch.valid()
            && self.dispatch.carrier.node == *node
            && match self.action {
                RestorePhaseAction::KeepSource { refusal } => present(refusal),
                RestorePhaseAction::RetireSource {
                    prepared,
                    port,
                    listener,
                    ..
                } => present(prepared) && valid_port(port) && present(listener),
            }
    }

    pub(crate) fn valid_for(&self, context: &AuthenticatedCenterContext) -> bool {
        self.matches_node(context.expected_node())
            && self.dispatch.carrier.validate(context).is_ok()
    }

    /// The protected response must acknowledge this exact operation and cut.
    #[must_use]
    pub fn accepts(&self, reply: &RestorePhaseReceipt) -> bool {
        if reply.dispatch != self.dispatch {
            return false;
        }
        match (&self.action, &reply.status) {
            (
                RestorePhaseAction::KeepSource { refusal },
                RestorePhaseStatus::SourceResumed {
                    refusal: original,
                    listener,
                    reader,
                },
            ) => {
                refusal == original
                    && present(*refusal)
                    && present(*listener)
                    && self.matches_reader_release(reader)
            }
            (
                RestorePhaseAction::RetireSource {
                    prepared,
                    port,
                    listener,
                    ..
                },
                RestorePhaseStatus::SourceRetired {
                    prepared: observed,
                    port: actual,
                    listener: active,
                    evidence,
                    reader,
                },
            ) => {
                prepared == observed
                    && port == actual
                    && listener == active
                    && present(*evidence)
                    && reader
                        .as_ref()
                        .is_none_or(|reader| self.matches_reader_release(reader))
            }
            _ => false,
        }
    }

    fn matches_reader_release(
        &self,
        reader: &sandproof_controller_service::CheckpointMaterialReaderReleased,
    ) -> bool {
        let sandproof_protocol::checkpoint::Action::Restore { checkpoint, .. } =
            &self.dispatch.request.action
        else {
            return false;
        };
        reader.operation == self.dispatch.operation
            && reader.node == self.dispatch.carrier.node
            && reader.checkpoint.as_str() == checkpoint.as_str()
            && reader.manifest == self.dispatch.manifest
            && reader.adoption == self.dispatch.adoption
    }
}

fn present(digest: ContentDigest) -> bool {
    *digest.as_bytes() != [0; 32]
}

fn valid_port(port: NonZeroU16) -> bool {
    sandproof_controller_service::application::branching::BranchRelayPort::new(port.get()).is_some()
}
