//! Per-target requests for the original incarnation-pinned guest control channel.
use crate::checkpoint::CheckpointPlan;
use sandproof_protocol::{ResourceId, lifecycle::ContentDigest};
use serde_json::{Value, json};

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

/// A worker derives this only after the protected material reader has
/// imported the verified files and obtained the guest's own material digest.
/// Runtime id is the verified boot-scoped listener id from the native driver.
#[must_use]
pub fn guest_fork_request(
    plan: &CheckpointPlan,
    ordinal: usize,
    runtime: &ResourceId,
    imported_guest_digest: ContentDigest,
    action: GuestForkAction,
) -> Option<Value> {
    let history = plan.historical.as_ref()?;
    let placement = history.batch.placement();
    let target = placement.targets.get(ordinal)?;
    let branch = target.sandbox.as_str();
    let session = placement.execution.session.as_protocol_id().as_str();
    let checkpoint = history.batch.source().checkpoint.as_str();
    let runtime = runtime.as_str();
    if [runtime, branch, session, checkpoint]
        .into_iter()
        .any(|id| {
            id.len() > 64
                || !id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
        || *imported_guest_digest.as_bytes() == [0; 32]
    {
        return None;
    }
    let operation = match action {
        GuestForkAction::Prepare => "checkpoint_prepare",
        GuestForkAction::Observe => "checkpoint_observe",
        GuestForkAction::Discard => "checkpoint_discard",
    };
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut digest = String::with_capacity(64);
    for byte in imported_guest_digest.as_bytes() {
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
            "generation": placement.execution.incarnation.get(),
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
