//! Private preparation on the registered host and the original native carrier.
use super::{BranchControlAction, BranchControlRequest};
use crate::CheckpointMaterialReaderReleased;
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
}

impl HistoricalPrepareCall {
    #[must_use]
    pub fn matches_node(&self, node: &NodeIdentity) -> bool {
        self.branches.matches_node(node)
            && self.material.node == *node
            && self.material.reader == self.branches.operation
            && self.material.destination == self.branches.parent
            && self.material.checkpoint.as_str() == self.branches.batch.checkpoint.as_str()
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
                HistoricalPrepareResult::Discarded { receipts, reader } => {
                    exact_receipts(receipts, call)
                        && reader.operation == call.material.reader
                        && reader.node == call.material.node
                        && reader.checkpoint.as_str() == call.material.checkpoint.as_str()
                        && reader.manifest == call.material.manifest
                        && reader.adoption == call.material.adoption
                }
                HistoricalPrepareResult::Unavailable { ordinal, receipt } => {
                    *ordinal < call.branches.targets.len() && *receipt.as_bytes() != [0; 32]
                }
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
    Discarded {
        receipts: Vec<ContentDigest>,
        reader: CheckpointMaterialReaderReleased,
    },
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
