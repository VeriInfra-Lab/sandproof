//! Reconfirmation belongs to the original acknowledged target activation.
use super::RestoreWorkRequest;
use crate::application::branching::BranchSnapshotMember;
use sandbox_controller_core::EffectId;
use sandproof_protocol::{WorkAction, lifecycle::ContentDigest};
use serde::{Deserialize, Serialize};

/// This binding stays stable if a later center decision drops more siblings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchCleanupItem {
    pub member: BranchSnapshotMember,
    pub installed_outcome: ContentDigest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchCleanupWork {
    action: WorkAction<EffectId>,
    restore: RestoreWorkRequest,
    items: Vec<BranchCleanupItem>,
}

impl BranchCleanupWork {
    #[cfg(feature = "durable")]
    pub(crate) const fn new(
        action: WorkAction<EffectId>,
        restore: RestoreWorkRequest,
        items: Vec<BranchCleanupItem>,
    ) -> Self {
        Self {
            action,
            restore,
            items,
        }
    }

    #[must_use]
    pub const fn action(&self) -> &WorkAction<EffectId> {
        &self.action
    }
    #[must_use]
    pub const fn restore(&self) -> &RestoreWorkRequest {
        &self.restore
    }
    #[must_use]
    pub fn items(&self) -> &[BranchCleanupItem] {
        &self.items
    }
}
