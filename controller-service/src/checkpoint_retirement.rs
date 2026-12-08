//! Shared protected retirement values. The center can use them without the
//! durable host feature. Only the original host journal produces a receipt.

use sandproof_protocol::{
    ResourceId,
    internal::NodeIdentity,
    lifecycle::{ContentDigest, OperationKey, TerminalLifecycleObservation},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The exact center cutoff, keyed by the original save even for expiry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CheckpointMaterialCutoff {
    Deleted { operation: OperationKey },
    Expired { at_ms: u64 },
}

/// Private retirement permit from the authenticated center.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointMaterialRetirement {
    pub saving_operation: OperationKey,
    pub host: NodeIdentity,
    pub checkpoint: ResourceId,
    pub manifest: ContentDigest,
    pub adoption: ContentDigest,
    pub cutoff: CheckpointMaterialCutoff,
}

/// The original host's durable outcome after exact physical retirement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointMaterialRetired {
    pub retirement: CheckpointMaterialRetirement,
    pub released_bytes: u64,
}

impl CheckpointMaterialRetired {
    /// Digest of the original stable receipt encoding.
    ///
    /// # Errors
    /// Returns the receipt encoding error without replacing the evidence.
    pub fn digest(&self) -> Result<ContentDigest, serde_json::Error> {
        Ok(ContentDigest::from_sha256(
            Sha256::digest(serde_json::to_vec(self)?).into(),
        ))
    }
}

/// Receipt for closure of one original material reader in the host journal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointMaterialReaderReleased {
    pub operation: OperationKey,
    pub node: NodeIdentity,
    pub checkpoint: ResourceId,
    pub manifest: ContentDigest,
    pub adoption: ContentDigest,
}

impl CheckpointMaterialReaderReleased {
    /// Digest of the original stable receipt encoding.
    ///
    /// # Errors
    /// Returns the receipt encoding error.
    pub fn digest(&self) -> Result<ContentDigest, serde_json::Error> {
        Ok(ContentDigest::from_sha256(
            Sha256::digest(serde_json::to_vec(self)?).into(),
        ))
    }
}

/// A physical retirement and exact host reader closure for the original key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FencedRestoreTerminalReceipt {
    pub terminal: TerminalLifecycleObservation,
    pub reader: CheckpointMaterialReaderReleased,
    pub evidence: ContentDigest,
}

/// Terminal proof for a Prepare that acquired dispatch permission before the
/// original native carrier retired.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DispatchedRestoreTerminalReceipt {
    pub settlement: FencedRestoreTerminalReceipt,
    /// The exact durable Prepare result, or None if its reply remains unknown.
    pub prepared: Option<ContentDigest>,
}
