//! Exact branch-bearing lifecycle work available only to the registered center.
use sandproof_controller_service::application::branching::{
    BranchFreezeReceipt, BranchResumePermit, BranchResumeReceipt, BranchSnapshot,
};
use sandproof_protocol::lifecycle::{
    AcceptedLifecycleIntent, AuthenticatedCenterContext, LifecycleOperation,
};
use serde::{Deserialize, Serialize};

pub(crate) const PATH: &str = "/internal/v1/lifecycle/frozen";
pub(crate) const BODY_BYTES: usize = 128 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "work",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum FrozenLifecycleCall {
    Unload(BranchSnapshot),
    Resume(BranchResumePermit),
}

impl FrozenLifecycleCall {
    #[must_use]
    pub fn intent(&self) -> &AcceptedLifecycleIntent {
        match self {
            Self::Unload(roster) => roster.unload(),
            Self::Resume(permit) => &permit.resume,
        }
    }

    pub(crate) fn valid_for(&self, context: &AuthenticatedCenterContext) -> bool {
        matches!(
            (self, &self.intent().request.operation),
            (Self::Unload(_), LifecycleOperation::Unload { .. })
                | (Self::Resume(_), LifecycleOperation::Resume { .. })
        ) && self.intent().validate(context).is_ok()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "receipt",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum FrozenLifecycleReply {
    Unload(Option<Box<BranchFreezeReceipt>>),
    Resume(Option<Box<BranchResumeReceipt>>),
}

impl FrozenLifecycleReply {
    #[must_use]
    pub fn matches(&self, call: &FrozenLifecycleCall) -> bool {
        match (self, call) {
            (Self::Unload(receipt), FrozenLifecycleCall::Unload(roster)) => {
                receipt.as_ref().is_none_or(|receipt| {
                    receipt.observation.matches_request(roster.unload())
                        && roster.digest().ok() == Some(receipt.frozen_members)
                })
            }
            (Self::Resume(receipt), FrozenLifecycleCall::Resume(permit)) => {
                receipt.as_ref().is_none_or(|receipt| {
                    &receipt.permit == permit
                        && receipt.observation.matches_request(&permit.resume)
                        && receipt.observation.current_request == permit.resume
                })
            }
            _ => false,
        }
    }
}
