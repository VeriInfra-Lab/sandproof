"""Record the actual lock, ownership, refusal, and first-send call sites."""
import hashlib
from pathlib import Path
import sys

root = Path(sys.argv[1])

branch = "crates/host/controller/service/src/application/coordinator/branching.rs"
gateway = "crates/host/service/src/data_gateway.rs"
wait = "crates/host/service/src/data_gateway/gate_wait.rs"
decision = "crates/host/service/src/data_gateway/pre_dispatch.rs"
admission = "crates/shared/api/src/admission.rs"
drain = "crates/host/controller/service/src/application/data_drain.rs"
revocation = "crates/shared/data-transport/src/revocation.rs"


def source(path):
    return (root / path).read_text()


def section(path, begin, end):
    text = source(path)
    start = text.index(begin)
    return text[start:text.index(end, start + len(begin))]


def ordered(text, anchors):
    cursor = 0
    for anchor in anchors:
        cursor = text.index(anchor, cursor) + len(anchor)


authorization = section(branch, "pub fn lifecycle_branch_data_authorization_after_observe", "pub fn with_host_branch_dispatch")
ordered(authorization, [
    "self.inner.lock()", ".checkpoint_restore_branch_ingress_closed(&identity.selector)",
    "return Err(ApplicationError::Busy.into())", ".host_branch_data_route(", "observation_guard::metadata_matches((",
    "original.identity == *identity", "original.context == *context", "original.kind == kind",
    "original.route.parent() == route.parent()", "original.route.port() == route.port()",
    "!same_secret(", "return Err(ApplicationError::NotFound.into())", ".branch_data_pins",
    "return Err(HostBranchAuthorizationError::ObservationPending(original))",
    "*pins.revoked.borrow()", ".acquire_data_gate(", "pins.revoked.subscribe()",
    "pins.drain.with_parent(&parent_drain)",
])
dispatch = section(branch, "pub fn with_host_branch_dispatch", "pub fn change_host_branch_close")
ordered(dispatch, ["self.inner.lock()", ".checkpoint_restore_branch_ingress_closed(&permit.identity.selector)",
                   "return Err(ApplicationError::Busy)", ".host_branch_data_route(", "*permit.revoked.borrow()",
                   "current.parent()", "current.port()", "same_secret(", "launch(&inner.host, &current)"])
loop = section(wait, "pub(super) async fn authorize_data", "pub(super) async fn launch_authorized")
ordered(loop, ["let original = pending.clone()", "spawn_blocking", "let _lease = lease;",
               "authorize(kind, original.as_ref())", "timeout_at(deadline, check)",
               ".map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?", "Ok(Ok(grant))",
               "Completion::Granted(grant)", "Arc::ptr_eq(original, &observation)",
               "Completion::ObservationPending(observation)",
               "decide(completion, initial, wait.expired(), same_observation)",
               "Decision::Grant(grant) => return Ok(grant)", "Decision::RejectLate",
               "Decision::WaitForObservation(original)", "pending = Some(original)",
               "wait.retry().await", "PortError::DataGateBusy"])
for forbidden in ("try_launch(", "forward_via_relay(", "spawn_host_branch_data_relay(", "prepare_body("):
    if forbidden in loop:
        raise ValueError(f"dispatch or body operation in authorization loop: {forbidden}")
handler = section(gateway, "async fn handle_prepared", "async fn forward_via_relay")
ordered(handler, ["admit_request(", "authorize_data(", "Ok(grant)", "replace_guest_credential(",
                  "gateway.acquire(", "until_revoked(", "prepare_body(", "launch_authorized(",
                  "forward_via_relay("])
assert handler.count("forward_via_relay(") == 1
retry = section(wait, "pub(super) async fn launch_authorized", "enum LaunchFailure")
ordered(retry, ["try_launch(", "Ok(launched) => return Ok(launched)",
                "Err(LaunchFailure::GateBusy)", "until_revoked(", "false).await", "same_channel("])
launch = section(wait, "async fn try_launch", "#[cfg(test)]")
ordered(launch, ["spawn_blocking", "let _lease = request_lease", "Instant::now() >= deadline",
                 "launch(&permit, control)", "Ok(child) => Ok((permit, drain::RelayProcess::new(child)))",
                 "Err(PortError::DataGateBusy) => Err(LaunchFailure::GateBusy)"])
assert launch.count("launch(&permit, control)") == 1
ordered(source(admission), ["pub struct RequestLease", "OwnedSemaphorePermit"])
assert source(wait).count("pre_dispatch::{Completion, Decision, decide}") == 1
for name in (branch, gateway, wait, decision, admission, drain, revocation):
    print(hashlib.sha256((root / name).read_bytes()).hexdigest(), name)
