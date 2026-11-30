//! Transport for the original registered restore work, with no caller-supplied VM identity.
use sandproof_protocol::{
    ResourceId,
    checkpoint::restore::{RestoreDispatch, RestorePreparationReceipt, RestorePreparationStatus},
    internal::NodeIdentity,
    lifecycle::AuthenticatedCenterContext,
};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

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
