//! Prepare historical candidates through the existing host gate and archive.
use crate::{
    ApplicationError, ControllerHost, HostLifecycle, JournalError, ReceiveError,
    checkpoint_material::{checked_fork_material, historical_fork_reader_work},
};
use sandproof_controller_service::{
    CheckpointReadMaterial,
    application::{
        HostBranchBatchKey, HostBranchBatchPhase, HostBranchClose, HostBranchParent,
        branching::{
            BranchControlAction,
            historical::{
                HistoricalPrepareCall, HistoricalPrepareReply, HistoricalPrepareResult,
                historical_guest_reply_digest,
            },
        },
    },
};
use sandproof_protocol::{
    ResourceId,
    checkpoint::host::ForkReadIntent,
    lifecycle::{AuthenticatedCenterContext, ContentDigest},
};
use serde_json::{Value, json};
use std::{fmt::Write, num::NonZeroU64, path::PathBuf};

const WHOLE_ROOT_CHECKPOINT_SCOPE: &str = "training-whole-root-v1";

#[derive(Clone)]
pub struct HistoricalPrepareBinding {
    pub runtime: ResourceId,
    pub runtime_generation: NonZeroU64,
    pub descriptor: sandproof_protocol::lifecycle::ContentDigest,
    pub max_material_bytes: NonZeroU64,
}

/// The native binding retains the original gate while both operations run.
pub trait HistoricalPrepareGuest {
    /// # Errors
    /// Transport errors do not establish the candidate outcome.
    fn exchange(&self, request: &[u8]) -> Result<Vec<u8>, JournalError>;
    /// # Errors
    /// Failed or uncertain transfer leaves the original material reader held.
    fn import(
        &self,
        material: &mut CheckpointReadMaterial,
        prepare: &Value,
    ) -> Result<(), JournalError>;
}

impl<H: ControllerHost + Send + 'static> HostLifecycle<H> {
    /// Read and validate the native listener generation from the original carrier.
    ///
    /// # Errors
    /// Foreign carriers and unregistered templates cannot continue.
    pub async fn historical_fork_carrier(
        &self,
        context: AuthenticatedCenterContext,
        material: ForkReadIntent,
        descriptor: ContentDigest,
    ) -> Result<HostBranchParent, ReceiveError> {
        let permit = self.work_permit(false).map_err(receive_error)?;
        self.execute_blocking(permit, move |app| {
            app.require_checkpoint_fork_carrier(&context, &material, descriptor)
        })
        .await
        .map_err(receive_error)
    }

    /// Drive the original historical batch while the native carrier gate is held.
    /// Activation arms routes only after every exact listener has been observed.
    ///
    /// # Errors
    /// Identity changes, unavailable gates and incomplete material refuse work.
    #[allow(
        clippy::too_many_lines,
        reason = "the original gate guard spans preparation, activation and exact cleanup"
    )]
    pub async fn prepare_historical_fork<G: HistoricalPrepareGuest + Send + 'static>(
        &self,
        context: AuthenticatedCenterContext,
        call: HistoricalPrepareCall,
        root: PathBuf,
        binding: HistoricalPrepareBinding,
        prepare: impl FnOnce(&H, &HostBranchParent) -> Result<Option<G>, ApplicationError>
        + Send
        + 'static,
    ) -> Result<HistoricalPrepareReply, ReceiveError> {
        if !call.valid_for(&context) {
            return Err(ReceiveError::Conflict);
        }
        let discard = matches!(
            call.branches.action,
            BranchControlAction::Release { branch: None }
        );
        let permit = self.work_permit(discard).map_err(receive_error)?;
        self.execute_blocking(permit, move |app| {
            let carrier =
                app.require_checkpoint_fork_carrier(&context, &call.material, binding.descriptor)?;
            if carrier.generation() != binding.runtime_generation.get() {
                return Err(ApplicationError::Conflict);
            }
            let request = &call.branches;
            let plans = binding.guest_plans(&call)?;
            let work = historical_fork_reader_work(&call.material)
                .map_err(|_| ApplicationError::Invalid)?;
            let key = HostBranchBatchKey {
                operation: request.operation.clone(),
                batch: request.batch.clone(),
            };
            let initial = matches!(request.action, BranchControlAction::Start {});
            let activate = !call.selected.is_empty();
            let (control, phase) = app
                .prepare_host_branch_control(
                    &request.parent,
                    &context,
                    &key,
                    &request.targets,
                    initial || discard,
                    prepare,
                )?
                .ok_or(ApplicationError::OutcomeUnknown)?;
            let result = if discard {
                if phase != HostBranchBatchPhase::Released {
                    app.change_host_branch_close(
                        &request.parent,
                        &context,
                        &key,
                        HostBranchClose::Begin(None),
                    )?;
                }
                if let Some(receipts) = discard_preparation(control.driver(), plans)? {
                    let reader = app.finish_checkpoint_reader(&context, &root, &work)?;
                    drop(control);
                    app.change_host_branch_close(
                        &request.parent,
                        &context,
                        &key,
                        HostBranchClose::ConfirmGone(None),
                    )?;
                    HistoricalPrepareResult::Discarded { receipts, reader }
                } else {
                    HistoricalPrepareResult::Pending {}
                }
            } else if activate {
                if !matches!(
                    phase,
                    HostBranchBatchPhase::Pending | HostBranchBatchPhase::Ready
                ) {
                    return Err(ApplicationError::Conflict);
                }
                let private = if phase == HostBranchBatchPhase::Pending {
                    Some(app.pending_host_branch_guest_plan(&request.parent, &context, &key)?)
                } else {
                    None
                };
                match activate_preparation(control.driver(), &call, plans, private.as_deref())? {
                    HistoricalPrepareResult::Prepared {
                        receipts: registrations,
                    } => {
                        app.publish_host_branch_batch(
                            &request.parent,
                            &context,
                            &key,
                            &request.targets,
                        )?;
                        crate::branching::arm_observed_routes(
                            app,
                            request,
                            &context,
                            &request.targets,
                        )?;
                        let reader = app.finish_checkpoint_reader(&context, &root, &work)?;
                        HistoricalPrepareResult::Routed {
                            registrations,
                            reader,
                        }
                    }
                    result => result,
                }
            } else {
                if phase != HostBranchBatchPhase::Pending {
                    return Err(ApplicationError::Conflict);
                }
                app.with_checkpoint_reader(&context, &root, &work, |graph| {
                    let material = checked_fork_material(graph, &call.material)?;
                    drive_preparation(control.driver(), plans, initial.then_some(material))
                })?
            };
            Ok(HistoricalPrepareReply {
                original: call,
                result,
            })
        })
        .await
        .map_err(receive_error)
    }
}

fn receive_error(error: ApplicationError) -> ReceiveError {
    match error {
        ApplicationError::Conflict | ApplicationError::Invalid => ReceiveError::Conflict,
        ApplicationError::QuotaExceeded => ReceiveError::Capacity,
        _ => ReceiveError::Unavailable,
    }
}

impl HistoricalPrepareBinding {
    /// Build the same candidate plans for protected preparation, activation and discard.
    ///
    /// # Errors
    /// Invalid native bindings or guest identifiers refuse the entire batch.
    pub fn guest_plans(
        &self,
        call: &HistoricalPrepareCall,
    ) -> Result<Vec<Value>, ApplicationError> {
        let claim = &call.material;
        let session = call.branches.parent.session.as_protocol_id().as_str();
        let runtime = self.runtime.as_str();
        let scope = claim.scope.as_str();
        let checkpoint = claim.checkpoint.as_str();
        if [session, runtime, scope, checkpoint]
            .into_iter()
            .any(|id| !crate::branching::guest_identifier(id))
            || self.max_material_bytes.get() > i64::MAX as u64
            || *claim.manifest.as_bytes() == [0; 32]
            || *claim.adoption.as_bytes() == [0; 32]
        {
            return Err(ApplicationError::Invalid);
        }
        let mut manifest = String::with_capacity(64);
        for byte in claim.manifest.as_bytes() {
            write!(manifest, "{byte:02x}").expect("writing to String cannot fail");
        }
        call.branches
            .targets
            .iter()
            .map(|target| {
                let branch = target.sandbox.as_str();
                if !crate::branching::guest_identifier(branch) || !branch.starts_with("branch-") {
                    return Err(ApplicationError::Invalid);
                }
                Ok(json!({
                    "kind": "prepare",
                    "operation_id": branch,
                    "candidate_id": branch,
                    "runtime_id": runtime,
                    "generation": self.runtime_generation,
                    "scope": scope,
                    "max_material_bytes": self.max_material_bytes,
                    "checkpoint_id": checkpoint,
                    "material_sha256": manifest,
                    "target": {
                        "session_id": session,
                        "kind": "branch",
                        "target_id": branch,
                        "generation": 1
                    }
                }))
            })
            .collect()
    }
}

fn drive_preparation(
    guest: &impl HistoricalPrepareGuest,
    plans: Vec<Value>,
    mut material: Option<&mut CheckpointReadMaterial>,
) -> Result<HistoricalPrepareResult, JournalError> {
    let operation = if material.is_some() {
        "checkpoint_prepare"
    } else {
        "checkpoint_observe"
    };
    let mut receipts = Vec::with_capacity(plans.len());
    for (ordinal, plan) in plans.into_iter().enumerate() {
        if let Some(material) = material.as_deref_mut() {
            guest.import(material, &plan)?;
        }
        let command = json!({"version": 1, "operation": operation, "plan": plan});
        let raw = guest.exchange(&serde_json::to_vec(&command)?)?;
        let reply: Value = serde_json::from_slice(&raw)?;
        if reply["version"] != 1 || reply["plan"] != plan {
            return Err(JournalError::InvalidHostEvidence);
        }
        let digest = historical_guest_reply_digest(&serde_json::to_vec(&reply)?);
        match reply["status"].as_str() {
            Some("prepared") if exact_prepared(&reply["receipt"], &plan) => {
                receipts.push(digest);
            }
            Some("unavailable")
                if material.is_some()
                    && reply == json!({"version": 1, "status": "unavailable", "plan": plan}) =>
            {
                return Ok(HistoricalPrepareResult::Unavailable {
                    ordinal,
                    receipt: digest,
                });
            }
            Some("unknown") => return Ok(HistoricalPrepareResult::Pending {}),
            _ => return Err(JournalError::InvalidHostEvidence),
        }
    }
    Ok(HistoricalPrepareResult::Prepared { receipts })
}

fn exact_prepared(receipt: &Value, plan: &Value) -> bool {
    let Some(scope) = plan["scope"].as_str() else {
        return false;
    };
    let workspace = if scope == WHOLE_ROOT_CHECKPOINT_SCOPE {
        "/"
    } else {
        "/work"
    };
    let process = &receipt["process"];
    let keeper = &receipt["keeper"];
    let valid_process = |record: &Value| {
        ["pid", "start_ticks", "pid_namespace"]
            .into_iter()
            .all(|field| record[field].as_u64().is_some_and(|value| value > 0))
    };
    receipt["material_sha256"] == plan["material_sha256"]
        && receipt["workspace"] == workspace
        && valid_process(process)
        && valid_process(keeper)
        && process["pid"] != keeper["pid"]
        && process["pid_namespace"] == keeper["pid_namespace"]
        && receipt["scope"]["device"].is_u64()
        && receipt["scope"]["inode"]
            .as_u64()
            .is_some_and(|value| value > 0)
        && receipt["material_occupancy"].is_array()
}

fn discard_preparation(
    guest: &impl HistoricalPrepareGuest,
    plans: Vec<Value>,
) -> Result<Option<Vec<sandproof_protocol::lifecycle::ContentDigest>>, ApplicationError> {
    let mut receipts = Vec::with_capacity(plans.len());
    let expected = plans.len();
    for plan in plans {
        let command = json!({"version": 1, "operation": "checkpoint_discard", "plan": plan});
        let encoded = serde_json::to_vec(&command).map_err(|_| ApplicationError::Invalid)?;
        let parsed = guest
            .exchange(&encoded)
            .ok()
            .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok());
        let reply = json!({"version": 1, "status": "discarded", "plan": plan});
        if parsed.as_ref() == Some(&reply) {
            let canonical = serde_json::to_vec(&reply).map_err(|_| ApplicationError::Invalid)?;
            receipts.push(historical_guest_reply_digest(&canonical));
        }
    }
    Ok((receipts.len() == expected).then_some(receipts))
}

fn activate_preparation(
    guest: &impl HistoricalPrepareGuest,
    call: &HistoricalPrepareCall,
    plans: Vec<Value>,
    branches: Option<&[sandproof_controller_service::application::HostGuestBranch]>,
) -> Result<HistoricalPrepareResult, ApplicationError> {
    let mut receipts = Vec::with_capacity(plans.len());
    for (ordinal, (plan, target)) in plans.into_iter().zip(&call.branches.targets).enumerate() {
        let prepared = call.selected[ordinal];
        let original = json!({
            "batch_id": call.branches.batch.batch, "ordinal": ordinal, "count": call.selected.len(),
            "plan": plan, "prepared": prepared, "port": target.port,
        });
        let mut command = json!({
            "version": 1, "operation": "checkpoint_fork_route", "original": original,
        });
        if let Some(branch) = branches.and_then(|branches| branches.get(ordinal)) {
            if branch.target() != target {
                return Err(ApplicationError::Conflict);
            }
            command["access_token"] = json!(branch.token());
        }
        let encoded = serde_json::to_vec(&command).map_err(|_| ApplicationError::Invalid)?;
        let raw = guest
            .exchange(&encoded)
            .map_err(|_| ApplicationError::OutcomeUnknown)?;
        let reply: Value =
            serde_json::from_slice(&raw).map_err(|_| ApplicationError::OutcomeUnknown)?;
        if reply["version"] != 1 || reply["original"] != original {
            return Err(ApplicationError::OutcomeUnknown);
        }
        let stable = serde_json::to_vec(&reply).map_err(|_| ApplicationError::Invalid)?;
        let digest = historical_guest_reply_digest(&stable);
        match reply["status"].as_str() {
            Some("routed")
                if reply["listener"]["pid"].as_u64().is_some_and(|pid| pid > 0)
                    && reply["listener"]["start_ticks"]
                        .as_u64()
                        .is_some_and(|ticks| ticks > 0)
                    && reply["listener"]["pid_namespace"]
                        .as_u64()
                        .is_some_and(|ns| ns > 0) =>
            {
                receipts.push(digest);
            }
            Some("failed") => {
                return Ok(HistoricalPrepareResult::Unavailable {
                    ordinal,
                    receipt: digest,
                });
            }
            _ => return Ok(HistoricalPrepareResult::Pending {}),
        }
    }
    let batch = &call.branches.batch.batch;
    let observe = serde_json::to_vec(&json!({"operation": "observe", "batch_id": batch}))
        .map_err(|_| ApplicationError::Invalid)?;
    let observation = guest
        .exchange(&observe)
        .map_err(|_| ApplicationError::OutcomeUnknown)?;
    let observation: Value =
        serde_json::from_slice(&observation).map_err(|_| ApplicationError::OutcomeUnknown)?;
    let branches: Vec<_> = call
        .branches
        .targets
        .iter()
        .map(|target| json!({"branch_id": target.sandbox, "port": target.port}))
        .collect();
    if observation
        != json!({
            "status": "ready", "batch_id": batch, "branches": branches, "released": [],
        })
    {
        return Ok(HistoricalPrepareResult::Pending {});
    }
    Ok(HistoricalPrepareResult::Prepared { receipts })
}

#[cfg(test)]
mod tests {
    use super::{WHOLE_ROOT_CHECKPOINT_SCOPE, exact_prepared, json};

    #[test]
    fn historical_prepare_requires_the_view_from_the_original_scope() {
        let digest = "9a".repeat(32);
        let mut plan = json!({"scope": "training-workspace", "material_sha256": digest});
        let mut receipt = json!({
            "workspace": "/work",
            "process": {"pid": 2, "start_ticks": 3, "pid_namespace": 4},
            "keeper": {"pid": 1, "start_ticks": 1, "pid_namespace": 4},
            "scope": {"device": 5, "inode": 6},
            "material_sha256": digest,
            "material_occupancy": [],
        });
        assert!(exact_prepared(&receipt, &plan));
        assert!(!exact_prepared(
            &receipt,
            &json!({"material_sha256": digest})
        ));
        plan["scope"] = json!(WHOLE_ROOT_CHECKPOINT_SCOPE);
        assert!(!exact_prepared(&receipt, &plan));
        receipt["workspace"] = json!("/");
        assert!(exact_prepared(&receipt, &plan));
        plan["scope"] = json!("whole-root-v1");
        assert!(!exact_prepared(&receipt, &plan));
        plan["scope"] = json!("training-workspace");
        assert!(!exact_prepared(&receipt, &plan));
    }
}
