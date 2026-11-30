//! Per-target requests for the original incarnation-pinned guest control channel.
use crate::checkpoint::CheckpointPlan;
use sandproof_protocol::{ResourceId, lifecycle::ContentDigest};
use serde_json::{Value, json};
use std::num::NonZeroU64;

const HEX: &[u8; 16] = b"0123456789abcdef";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestForkAction {
    Prepare,
    Observe,
    Discard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestForkResult {
    Unknown,
    Prepared,
    Unavailable,
    Discarded,
}

/// The boot-scoped listener identity and the authorized import limit, both
/// verified by the native carrier driver.
pub struct GuestForkContext<'a> {
    pub runtime: &'a ResourceId,
    pub generation: NonZeroU64,
    pub max_material_bytes: NonZeroU64,
}

/// Build the same destination plan for import, prepare, observe and discard.
/// The guest verifies the exact manifest from the original `SQLite` reader.
#[must_use]
pub fn guest_fork_request(
    plan: &CheckpointPlan,
    ordinal: usize,
    context: &GuestForkContext<'_>,
    action: GuestForkAction,
) -> Option<Value> {
    let history = plan.historical.as_ref()?;
    let placement = history.batch.placement();
    let target = placement.targets.get(ordinal)?;
    let branch = target.sandbox.as_str();
    let session = placement.execution.session.as_protocol_id().as_str();
    let checkpoint = history.batch.source().checkpoint.as_str();
    let runtime = context.runtime.as_str();
    let scope = history.scope.as_str();
    let manifest = plan.input_manifest?;
    if [runtime, branch, session, checkpoint, scope]
        .into_iter()
        .any(|id| {
            id.len() > 64
                || !id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
        || *manifest.as_bytes() == [0; 32]
        || context.max_material_bytes.get() > i64::MAX as u64
    {
        return None;
    }
    let operation = match action {
        GuestForkAction::Prepare => "checkpoint_prepare",
        GuestForkAction::Observe => "checkpoint_observe",
        GuestForkAction::Discard => "checkpoint_discard",
    };
    let mut digest = String::with_capacity(64);
    for byte in manifest.as_bytes() {
        digest.push(char::from(HEX[usize::from(byte >> 4)]));
        digest.push(char::from(HEX[usize::from(byte & 15)]));
    }
    Some(json!({
        "version": 1,
        "operation": operation,
        "plan": {
            "kind": "prepare",
            "operation_id": branch,
            "candidate_id": branch,
            "runtime_id": runtime,
            "generation": context.generation.get(),
            "scope": scope,
            "max_material_bytes": context.max_material_bytes.get(),
            "checkpoint_id": checkpoint,
            "material_sha256": digest,
            "target": {
                "session_id": session,
                "kind": "branch",
                "target_id": branch,
                "generation": 1
            }
        }
    }))
}

/// The existing guest adapter echoes the full original plan. A private
/// Prepared permits no data route and a lost/invalid reply supplies no effect.
#[must_use]
pub fn guest_fork_result(request: &Value, reply: &Value) -> GuestForkResult {
    if !matches!(request.get("version").and_then(Value::as_u64), Some(1))
        || request.get("version") != reply.get("version")
        || request.get("plan").is_none()
        || request.get("plan") != reply.get("plan")
    {
        return GuestForkResult::Unknown;
    }
    match (
        request.get("operation").and_then(Value::as_str),
        reply.get("status").and_then(Value::as_str),
    ) {
        (Some("checkpoint_prepare" | "checkpoint_observe"), Some("prepared"))
            if reply.get("receipt").is_some_and(|receipt| {
                receipt.get("material_sha256") == request["plan"].get("material_sha256")
                    && receipt.get("process").is_some_and(Value::is_object)
                    && receipt.get("workspace").and_then(Value::as_str) == Some("/work")
            }) =>
        {
            GuestForkResult::Prepared
        }
        (Some("checkpoint_prepare"), Some("unavailable")) => GuestForkResult::Unavailable,
        (Some("checkpoint_discard"), Some("discarded")) => GuestForkResult::Discarded,
        _ => GuestForkResult::Unknown,
    }
}

/// One exact discard acknowledgement for every original candidate. This value
/// can only be obtained by checking the private guest replies against the
/// original ordered plan. The host still owns physical and reader settlement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestForkCleanup {
    original: Box<CheckpointPlan>,
    digest: ContentDigest,
}

impl GuestForkCleanup {
    pub(crate) fn registered_discard(
        original: &CheckpointPlan,
        receipts: &[ContentDigest],
    ) -> Option<Self> {
        let expected = original
            .historical
            .as_ref()?
            .batch
            .placement()
            .targets
            .len();
        if expected == 0
            || expected != receipts.len()
            || receipts.iter().any(|r| *r.as_bytes() == [0; 32])
        {
            return None;
        }
        let encoded = serde_json::to_vec(receipts).ok()?;
        let digest = ring::digest::digest(&ring::digest::SHA256, &encoded);
        Some(Self {
            original: Box::new(original.clone()),
            digest: ContentDigest::from_sha256(digest.as_ref().try_into().ok()?),
        })
    }

    pub(crate) fn matches(&self, plan: &CheckpointPlan) -> bool {
        self.original.as_ref() == plan
    }
    pub(crate) const fn digest(&self) -> ContentDigest {
        self.digest
    }
}

/// Reconcile all original candidate scopes, including ordinals whose prepare
/// may not have been sent. The worker must hold the original VMM gate for
/// `exchange`. Transport loss or a mismatched reply keeps the batch unresolved.
/// Already discarded scopes are safe to query again through the same plan.
pub fn discard_guest_fork<E>(
    original: &CheckpointPlan,
    context: &GuestForkContext<'_>,
    mut exchange: impl FnMut(&Value) -> Result<Value, E>,
) -> Option<GuestForkCleanup> {
    let history = original.historical.as_ref()?;
    let count = history.batch.placement().targets.len();
    if count == 0 {
        return None;
    }
    let mut complete = true;
    let mut acknowledged = Vec::with_capacity(count);
    for ordinal in 0..count {
        let request = guest_fork_request(original, ordinal, context, GuestForkAction::Discard)?;
        if let Ok(reply) = exchange(&request)
            && guest_fork_result(&request, &reply) == GuestForkResult::Discarded
        {
            let canonical = serde_json::to_vec(&reply).ok()?;
            acknowledged.push(
                sandproof_controller_service::application::branching::historical::
                    historical_guest_reply_digest(&canonical),
            );
        } else {
            complete = false;
        }
    }
    if !complete {
        return None;
    }
    GuestForkCleanup::registered_discard(original, &acknowledged)
}
