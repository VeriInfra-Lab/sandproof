//! Registered center-to-host checkpoint preparation. This DTO carries no
//! filesystem path, socket address, guest command selector or access token.
use sandproof_protocol::{
    ResourceId,
    internal::NodeIdentity,
    lifecycle::{AuthenticatedCenterContext, ContentDigest, LifecycleAccessIdentity, OperationKey},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fmt::Write as _, num::NonZeroU64};

pub(crate) const PATH: &str = "/internal/v1/checkpoint/preparation";
pub(crate) const BODY_BYTES: usize = 96 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PreparationAction {
    Prepare,
    Observe,
    Read,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PreparationKind {
    Restore,
    Fork,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GuestTargetKind {
    Session,
    Branch,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GuestTarget {
    pub session_id: ResourceId,
    pub kind: GuestTargetKind,
    pub target_id: ResourceId,
    pub generation: NonZeroU64,
}

/// Ordinal-specific data from the original allocation. Common guest plan
/// fields are derived from the bound call to prevent two independent values.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PreparationCandidate {
    pub operation_id: ResourceId,
    pub candidate_id: ResourceId,
    pub target: GuestTarget,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PreparationPlan {
    pub kind: PreparationKind,
    pub operation: OperationKey,
    pub carrier: LifecycleAccessIdentity,
    pub original_prepare: ContentDigest,
    pub checkpoint: ResourceId,
    pub manifest: ContentDigest,
    pub adoption: ContentDigest,
    pub runtime_id: ResourceId,
    pub runtime_generation: NonZeroU64,
    pub scope: ResourceId,
    pub max_material_bytes: NonZeroU64,
    pub candidates: Vec<PreparationCandidate>,
}

fn present(digest: &ContentDigest) -> bool {
    *digest.as_bytes() != [0; 32]
}

fn private_id(id: &ResourceId) -> bool {
    let id = id.as_str();
    id.len() <= 64
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl PreparationPlan {
    pub(crate) fn matches_node(&self, node: &NodeIdentity) -> bool {
        use sandproof_controller_service::application::branching::MAX_HOT_FANOUT_BRANCHES;
        self.carrier.node == *node
            && self.operation.deployment == node.deployment_id
            && self.carrier.operation.deployment == node.deployment_id
            && self.carrier.operation.owner == self.operation.owner
            && self.carrier.operation != self.operation
            && [&self.original_prepare, &self.manifest, &self.adoption]
                .into_iter()
                .all(present)
            && private_id(&self.runtime_id)
            && self.max_material_bytes.get() <= i64::MAX.unsigned_abs()
            && (1..=usize::from(MAX_HOT_FANOUT_BRANCHES)).contains(&self.candidates.len())
            && (self.kind != PreparationKind::Restore || self.candidates.len() == 1)
            && self.candidates_valid()
    }

    fn candidates_valid(&self) -> bool {
        let mut operations = HashSet::new();
        let mut candidates = HashSet::new();
        let mut targets = HashSet::new();
        self.candidates.iter().all(|candidate| {
            let target = &candidate.target;
            target.session_id.as_str() == self.carrier.session.as_protocol_id().as_str()
                && match (self.kind, target.kind) {
                    (PreparationKind::Fork, GuestTargetKind::Branch) => {
                        target.generation.get() == 1
                    }
                    (PreparationKind::Fork, GuestTargetKind::Session) => false,
                    (PreparationKind::Restore, GuestTargetKind::Session) => {
                        target.target_id == target.session_id && target.generation.get() > 1
                    }
                    (PreparationKind::Restore, GuestTargetKind::Branch) => {
                        target.generation.get() > 1
                    }
                }
                && private_id(&candidate.operation_id)
                && private_id(&candidate.candidate_id)
                && operations.insert(&candidate.operation_id)
                && candidates.insert(&candidate.candidate_id)
                && targets.insert(&target.target_id)
        })
    }

    /// The one guest prepare plan echoed by imports, prepare and observation.
    #[must_use]
    pub fn guest_plan(&self, candidate: &PreparationCandidate) -> serde_json::Value {
        let mut digest = String::with_capacity(64);
        for byte in self.manifest.as_bytes() {
            write!(digest, "{byte:02x}").expect("writing to String cannot fail");
        }
        serde_json::json!({
            "kind": "prepare", "operation_id": candidate.operation_id, "candidate_id": candidate.candidate_id,
            "runtime_id": self.runtime_id, "generation": self.runtime_generation,
            "checkpoint_id": self.checkpoint, "target": candidate.target, "scope": self.scope,
            "max_material_bytes": self.max_material_bytes, "material_sha256": digest,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PreparationCall {
    pub action: PreparationAction,
    pub plan: PreparationPlan,
}

impl PreparationCall {
    pub(crate) fn valid_for(&self, context: &AuthenticatedCenterContext) -> bool {
        self.plan.carrier.validate(context).is_ok()
            && self.plan.matches_node(context.expected_node())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(
    rename_all = "snake_case",
    tag = "status",
    content = "evidence",
    deny_unknown_fields
)]
pub enum PreparationStatus {
    Absent,
    Unknown(Vec<Option<ContentDigest>>),
    Prepared(Vec<ContentDigest>),
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PreparationReply {
    pub original: PreparationCall,
    pub result: PreparationStatus,
}

impl PreparationReply {
    pub(crate) fn matches(&self, call: &PreparationCall) -> bool {
        let count = call.plan.candidates.len();
        self.original == *call
            && match &self.result {
                PreparationStatus::Absent => call.action != PreparationAction::Prepare,
                PreparationStatus::Unknown(results) => {
                    results.len() == count
                        && results.iter().any(Option::is_none)
                        && results.iter().flatten().all(present)
                }
                PreparationStatus::Prepared(results) => {
                    results.len() == count && results.iter().all(present)
                }
            }
    }
}

/// Fingerprint the complete original prepared guest reply after the caller's
/// process, material and scope validation. Both restore and fork reuse this
/// encoding for write and readback, independent of the current action.
///
/// # Errors
/// Reports an encoding failure.
pub fn prepared_guest_reply_digest(
    plan: &serde_json::Value,
    receipt: &serde_json::Value,
) -> Result<ContentDigest, serde_json::Error> {
    let bytes = serde_json::to_vec(&serde_json::json!({
        "version": 1, "plan": plan, "status": "prepared", "receipt": receipt,
    }))?;
    Ok(ContentDigest::from_sha256(Sha256::digest(bytes).into()))
}
