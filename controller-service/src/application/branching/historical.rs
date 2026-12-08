//! Private preparation on the registered host and the original native carrier.
use super::{BranchControlAction, BranchControlRequest};
use crate::CheckpointMaterialReaderReleased;
use sandbox_controller_core as core;
use sandproof_protocol::{
    checkpoint::host::ForkReadIntent,
    internal::NodeIdentity,
    lifecycle::{AuthenticatedCenterContext, ContentDigest},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const HISTORICAL_PREPARE_PATH: &str = "/internal/checkpoint-fork-prepare";
pub const HISTORICAL_PREPARE_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalPrepareCall {
    pub branches: BranchControlRequest,
    pub material: ForkReadIntent,
    pub original_prepare: ContentDigest,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected: Vec<ContentDigest>,
}

impl HistoricalPrepareCall {
    #[must_use]
    pub fn matches_node(&self, node: &NodeIdentity) -> bool {
        self.branches.matches_node(node)
            && self.material.node == *node
            && self.material.reader == self.branches.operation
            && self.material.destination == self.branches.parent
            && self.material.checkpoint.as_str() == self.branches.batch.checkpoint.as_str()
            && *self.original_prepare.as_bytes() != [0; 32]
            && (self.selected.is_empty()
                || (matches!(self.branches.action, BranchControlAction::Start {})
                    && exact_receipts(&self.selected, self)))
            && matches!(
                self.branches.action,
                BranchControlAction::Start {}
                    | BranchControlAction::Observe {}
                    | BranchControlAction::Release { branch: None }
            )
    }

    #[must_use]
    pub fn valid_for(&self, context: &AuthenticatedCenterContext) -> bool {
        self.branches.valid_for(context) && self.matches_node(context.expected_node())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalPrepareReply {
    pub original: HistoricalPrepareCall,
    pub result: HistoricalPrepareResult,
}

impl HistoricalPrepareReply {
    #[must_use]
    pub fn matches(&self, call: &HistoricalPrepareCall) -> bool {
        self.original == *call
            && match &self.result {
                HistoricalPrepareResult::Prepared { receipts } => exact_receipts(receipts, call),
                HistoricalPrepareResult::Routed {
                    registrations,
                    reader,
                } => {
                    !call.selected.is_empty()
                        && exact_receipts(registrations, call)
                        && exact_reader(reader, call)
                }
                HistoricalPrepareResult::Discarded { receipts, reader } => {
                    exact_receipts(receipts, call) && exact_reader(reader, call)
                }
                HistoricalPrepareResult::Unavailable { ordinal, receipt } => {
                    *ordinal < call.branches.targets.len() && *receipt.as_bytes() != [0; 32]
                }
                HistoricalPrepareResult::MaterialCorrupt { receipt } => receipt.matches(call),
                HistoricalPrepareResult::Pending {} => true,
            }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum HistoricalPrepareResult {
    Pending {},
    Prepared {
        receipts: Vec<ContentDigest>,
    },
    Unavailable {
        ordinal: usize,
        receipt: ContentDigest,
    },
    MaterialCorrupt {
        receipt: Box<HistoricalMaterialCorruption>,
    },
    Routed {
        registrations: Vec<ContentDigest>,
        reader: CheckpointMaterialReaderReleased,
    },
    Discarded {
        receipts: Vec<ContentDigest>,
        reader: CheckpointMaterialReaderReleased,
    },
}

/// The registered host's durable observation of a changed sealed artifact.
/// This is not a reader release or a material retirement receipt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalMaterialCorruption {
    pub material: ForkReadIntent,
    pub original_prepare: ContentDigest,
    pub carrier: HistoricalCorruptionCarrier,
    pub reader_binding: ContentDigest,
    pub evidence: ContentDigest,
}

/// The native identity in a corruption receipt, available to wire consumers
/// without granting them a resolved native parent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalCorruptionCarrier {
    node: NodeIdentity,
    sandbox: core::SandboxId,
    owner: core::TenantId,
    vm: core::VmId,
    generation: core::Generation,
}

#[cfg(feature = "durable")]
impl From<&crate::application::HostBranchParent> for HistoricalCorruptionCarrier {
    fn from(parent: &crate::application::HostBranchParent) -> Self {
        Self {
            node: parent.node().clone(),
            sandbox: parent.sandbox(),
            owner: parent.owner(),
            vm: parent.vm(),
            generation: parent.generation(),
        }
    }
}

impl HistoricalMaterialCorruption {
    #[must_use]
    pub fn matches(&self, call: &HistoricalPrepareCall) -> bool {
        self.material == call.material
            && self.original_prepare == call.original_prepare
            && self.carrier.node == call.material.node
            && call.selected.is_empty()
            && matches!(
                call.branches.action,
                BranchControlAction::Start {} | BranchControlAction::Observe {}
            )
            && [self.reader_binding, self.evidence]
                .iter()
                .all(|digest| *digest.as_bytes() != [0; 32])
    }
}

fn exact_reader(reader: &CheckpointMaterialReaderReleased, call: &HistoricalPrepareCall) -> bool {
    reader.operation == call.material.reader
        && reader.node == call.material.node
        && reader.checkpoint.as_str() == call.material.checkpoint.as_str()
        && reader.manifest == call.material.manifest
        && reader.adoption == call.material.adoption
}

fn exact_receipts(receipts: &[ContentDigest], call: &HistoricalPrepareCall) -> bool {
    receipts.len() == call.branches.targets.len()
        && receipts
            .iter()
            .all(|receipt| *receipt.as_bytes() != [0; 32])
}

/// Bind exactly the checked private response bytes from the pinned VMM.
#[must_use]
pub fn historical_guest_reply_digest(bytes: &[u8]) -> ContentDigest {
    ContentDigest::from_sha256(Sha256::digest(bytes).into())
}
