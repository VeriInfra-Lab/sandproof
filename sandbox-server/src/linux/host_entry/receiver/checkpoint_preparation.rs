use super::RegisteredHost;
use sandproof_controller_service::application::branching::historical::{
    HistoricalPrepareResult, historical_guest_reply_digest,
};
use sandproof_controller_service::{
    CheckpointMaterialBinding, CheckpointMaterialWork, CheckpointReadMaterial, JournalError,
    application::{
        ApplicationError, CheckpointPreparation, CheckpointPreparationAction,
        CheckpointPreparationIo, CheckpointPreparationStatus,
    },
};
use sandproof_host_service::checkpoint_material::{
    import_guest_request, verify_guest_import, write_guest_import,
};
use sandproof_internal::{
    ReceiveError,
    checkpoint_preparation::{
        PreparationAction, PreparationCall, PreparationReply, PreparationStatus,
        prepared_guest_reply_digest,
    },
};
use sandproof_node::{NativeBranchControl, NodeHost};
use sandproof_protocol::lifecycle::{AuthenticatedCenterContext, ContentDigest};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    num::{NonZeroU32, NonZeroU64},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

impl RegisteredHost {
    pub(super) async fn receive_checkpoint_preparation(
        &self,
        call: PreparationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<PreparationReply, ReceiveError> {
        let config = self
            .checkpoint_preparation
            .as_ref()
            .ok_or(ReceiveError::Unavailable)?;
        let original = &call.plan;
        if original.carrier.node != self.node {
            return Err(ReceiveError::Conflict);
        }
        let plans: Vec<_> = original
            .candidates
            .iter()
            .map(|candidate| original.guest_plan(candidate))
            .collect();
        let candidate_plans = plans
            .iter()
            .map(|plan| {
                let bytes = serde_json::to_vec(plan).map_err(|_| ReceiveError::Conflict)?;
                Ok(ContentDigest::from_sha256(Sha256::digest(bytes).into()))
            })
            .collect::<Result<_, ReceiveError>>()?;
        let plan = CheckpointPreparation {
            reader: CheckpointMaterialWork {
                operation: original.operation.clone(),
                node: original.carrier.node.clone(),
                material: CheckpointMaterialBinding {
                    checkpoint: original.checkpoint.clone(),
                    manifest: original.manifest,
                    adoption: original.adoption,
                },
                destination: Some(original.carrier.clone()),
            },
            original_prepare: original.original_prepare,
            runtime_id: original.runtime_id.clone(),
            runtime_generation: original.runtime_generation,
            candidate_plans,
        };
        let timeout = Duration::from_millis(config.stream_timeout_ms.get());
        let action = match call.action {
            PreparationAction::Prepare => CheckpointPreparationAction::Prepare,
            PreparationAction::Observe => CheckpointPreparationAction::Observe,
            PreparationAction::Read => CheckpointPreparationAction::Read,
        };
        let result = self
            .checkpoint_preparation(
                context,
                config.root.clone(),
                plan,
                action,
                move |driver, _, permission| run_candidates(driver, &plans, timeout, permission),
            )
            .await
            .map_err(|error| match error {
                ApplicationError::Conflict
                | ApplicationError::Invalid
                | ApplicationError::NotFound => ReceiveError::Conflict,
                ApplicationError::QuotaExceeded => ReceiveError::Capacity,
                _ => ReceiveError::Unavailable,
            })?;
        let result = match result {
            CheckpointPreparationStatus::Absent => PreparationStatus::Absent,
            CheckpointPreparationStatus::Unknown(slots) => PreparationStatus::Unknown(slots),
            CheckpointPreparationStatus::Prepared(slots) => PreparationStatus::Prepared(slots),
        };
        Ok(PreparationReply {
            original: call,
            result,
        })
    }

    pub(super) async fn historical_preparation_state(
        &self,
        context: &AuthenticatedCenterContext,
        call: &sandproof_controller_service::application::branching::historical::HistoricalPrepareCall,
        root: &std::path::Path,
        binding: &sandproof_host_service::HistoricalPrepareBinding,
        native_generation: u64,
    ) -> Result<(CheckpointPreparationStatus, Option<HistoricalPrepareResult>), ReceiveError> {
        use sandproof_controller_service::application::branching::BranchControlAction;
        use sandproof_host_service::checkpoint_material::historical_fork_reader_work;
        let config = self
            .checkpoint_preparation
            .as_ref()
            .filter(|configuration| configuration.root == root)
            .ok_or(ReceiveError::Unavailable)?;
        let generation = NonZeroU64::new(native_generation).ok_or(ReceiveError::Conflict)?;
        let guest_plans = binding
            .guest_plans(call)
            .map_err(|_| ReceiveError::Conflict)?;
        let candidate_plans = guest_plans
            .iter()
            .map(|plan| {
                let bytes = serde_json::to_vec(plan).map_err(|_| ReceiveError::Conflict)?;
                Ok(ContentDigest::from_sha256(Sha256::digest(bytes).into()))
            })
            .collect::<Result<_, ReceiveError>>()?;
        let original = CheckpointPreparation {
            reader: historical_fork_reader_work(&call.material)
                .map_err(|_| ReceiveError::Conflict)?,
            original_prepare: call.original_prepare,
            runtime_id: binding.runtime.clone(),
            runtime_generation: generation,
            candidate_plans,
        };
        let action = match (&call.branches.action, call.selected.is_empty()) {
            (BranchControlAction::Start {}, true) => CheckpointPreparationAction::Prepare,
            (BranchControlAction::Observe {}, true) => CheckpointPreparationAction::Observe,
            (BranchControlAction::Start {}, false) => CheckpointPreparationAction::Read,
            _ => return Err(ReceiveError::Conflict),
        };
        let timeout = Duration::from_millis(config.stream_timeout_ms.get());
        let claim = call.material.clone();
        let failure = Arc::new(Mutex::new(None));
        let recorded_failure = Arc::clone(&failure);
        let status = self
            .checkpoint_preparation(
                context.clone(),
                root.to_owned(),
                original,
                action,
                move |driver, _, permission| {
                    run_historical_candidates(
                        driver,
                        &guest_plans,
                        timeout,
                        permission,
                        &claim,
                        &recorded_failure,
                    )
                },
            )
            .await
            .map_err(|error| match error {
                ApplicationError::Conflict
                | ApplicationError::Invalid
                | ApplicationError::NotFound => ReceiveError::Conflict,
                ApplicationError::QuotaExceeded => ReceiveError::Capacity,
                _ => ReceiveError::Unavailable,
            })?;
        let failure = failure
            .lock()
            .map_err(|_| ReceiveError::Unavailable)?
            .take();
        Ok((status, failure))
    }

    // Restore and fork orchestration can call the same host authority after
    // validating their original, domain-specific dispatcher position.
    pub(crate) async fn checkpoint_preparation(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        plan: CheckpointPreparation,
        action: CheckpointPreparationAction,
        guest: impl FnOnce(
            &NativeBranchControl,
            u64,
            CheckpointPreparationIo<'_>,
        ) -> Result<Vec<Option<ContentDigest>>, JournalError>
        + Send
        + 'static,
    ) -> Result<CheckpointPreparationStatus, ApplicationError> {
        if plan.reader.node != self.node {
            return Err(ApplicationError::Conflict);
        }
        let runtime = plan.runtime_id.clone();
        self.facade
            .lifecycle()
            .drive_checkpoint_preparation(
                context,
                root,
                plan,
                action,
                move |host: &NodeHost, carrier, source| {
                    let driver = host.checkpoint_candidate_control(carrier, source)?;
                    if driver.runtime_id() != runtime.as_str() {
                        return Err(ApplicationError::Conflict);
                    }
                    Ok(driver)
                },
                guest,
            )
            .await
    }
}

fn run_historical_candidates(
    guest: &NativeBranchControl,
    plans: &[Value],
    timeout: Duration,
    permission: CheckpointPreparationIo<'_>,
    claim: &sandproof_protocol::checkpoint::host::ForkReadIntent,
    failure: &Mutex<Option<HistoricalPrepareResult>>,
) -> Result<Vec<Option<ContentDigest>>, JournalError> {
    let mut source = match permission {
        CheckpointPreparationIo::Prepare(materials) => Some(
            sandproof_host_service::checkpoint_material::checked_fork_material(materials, claim)?,
        ),
        CheckpointPreparationIo::Observe(_) => None,
    };
    let deadline = Instant::now() + timeout;
    let mut evidence = vec![None; plans.len()];
    for (ordinal, plan) in plans.iter().enumerate() {
        let command = if let Some(material) = source.as_deref_mut() {
            if remaining(deadline)
                .and_then(|time| import(guest, material, plan, time))
                .is_ok()
            {
                "checkpoint_prepare"
            } else {
                // An exact refusal persisted by the receiver is recoverable
                // after an import loses its transport acknowledgement.
                "checkpoint_observe"
            }
        } else {
            "checkpoint_observe"
        };
        match candidate_observation(guest, plan, command, deadline) {
            Ok(CandidateObservation::Prepared(digest)) => evidence[ordinal] = Some(digest),
            Ok(CandidateObservation::Unavailable(receipt)) => {
                *failure.lock().map_err(|_| JournalError::UnresolvedAction)? =
                    Some(HistoricalPrepareResult::Unavailable { ordinal, receipt });
                break;
            }
            Ok(CandidateObservation::Unknown) | Err(_) => {}
        }
    }
    Ok(evidence)
}

fn run_candidates(
    guest: &NativeBranchControl,
    plans: &[Value],
    timeout: Duration,
    permission: CheckpointPreparationIo<'_>,
) -> Result<Vec<Option<ContentDigest>>, JournalError> {
    let deadline = Instant::now() + timeout;
    match permission {
        CheckpointPreparationIo::Prepare(materials) => {
            let [source] = materials else {
                return Err(JournalError::UnsupportedInput);
            };
            Ok(plans
                .iter()
                .map(|plan| {
                    remaining(deadline)
                        .and_then(|timeout| import(guest, source, plan, timeout))
                        .and_then(|()| {
                            candidate_result(guest, plan, "checkpoint_prepare", deadline)
                        })
                        .ok()
                        .flatten()
                })
                .collect())
        }
        CheckpointPreparationIo::Observe(_) => Ok(plans
            .iter()
            .map(|plan| {
                candidate_result(guest, plan, "checkpoint_observe", deadline)
                    .ok()
                    .flatten()
            })
            .collect()),
    }
}

fn import(
    guest: &NativeBranchControl,
    material: &mut CheckpointReadMaterial,
    plan: &Value,
    timeout: Duration,
) -> Result<(), JournalError> {
    let request = import_guest_request(material, plan)?;
    let mut stream = guest
        .open_checkpoint_material(&request, timeout)
        .map_err(|_| JournalError::UnresolvedAction)?;
    write_guest_import(material, &mut stream)?;
    verify_guest_import(&stream.reply()?, plan)
}

fn remaining(deadline: Instant) -> Result<Duration, JournalError> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|timeout| !timeout.is_zero())
        .ok_or(JournalError::UnresolvedAction)
}

fn candidate_result(
    guest: &NativeBranchControl,
    plan: &Value,
    command: &'static str,
    deadline: Instant,
) -> Result<Option<ContentDigest>, JournalError> {
    Ok(
        match candidate_observation(guest, plan, command, deadline)? {
            CandidateObservation::Prepared(digest) => Some(digest),
            CandidateObservation::Unavailable(_) | CandidateObservation::Unknown => None,
        },
    )
}

fn candidate_observation(
    guest: &NativeBranchControl,
    plan: &Value,
    command: &'static str,
    deadline: Instant,
) -> Result<CandidateObservation, JournalError> {
    let request = serde_json::to_vec(&json!({"version":1, "operation":command, "plan":plan}))?;
    let timeout = remaining(deadline)?.min(Duration::from_secs(8));
    let reply = guest
        .exchange_checkpoint(&request, timeout)
        .map_err(|_| JournalError::UnresolvedAction)?;
    verify_candidate_observation(&reply, plan)
}

enum CandidateObservation {
    Prepared(ContentDigest),
    Unavailable(ContentDigest),
    Unknown,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GuestReply {
    version: u16,
    plan: Value,
    status: GuestStatus,
    receipt: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum GuestStatus {
    Prepared,
    Unknown,
    Unavailable,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Process {
    pid: NonZeroU32,
    #[serde(rename = "start_ticks")]
    _start_ticks: NonZeroU64,
    pid_namespace: NonZeroU64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreparedScope {
    #[serde(rename = "device")]
    _device: u64,
    #[serde(rename = "inode")]
    _inode: NonZeroU64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreparedReceipt {
    workspace: String,
    material_sha256: String,
    process: Process,
    keeper: Process,
    #[serde(rename = "scope")]
    _scope: PreparedScope,
    material_occupancy: Vec<Value>,
}

fn verify_candidate_observation(
    reply: &[u8],
    plan: &Value,
) -> Result<CandidateObservation, JournalError> {
    let reply: GuestReply = serde_json::from_slice(reply)?;
    if reply.version != 1 || reply.plan != *plan {
        return Err(JournalError::InvalidHostEvidence);
    }
    match (reply.status, reply.receipt) {
        (GuestStatus::Prepared, Some(receipt)) => {
            let fact: PreparedReceipt = serde_json::from_value(receipt.clone())?;
            if fact.workspace != "/work"
                || plan["material_sha256"].as_str() != Some(fact.material_sha256.as_str())
                || fact.process.pid == fact.keeper.pid
                || fact.process.pid_namespace != fact.keeper.pid_namespace
                || !(1..=32).contains(&fact.material_occupancy.len())
            {
                return Err(JournalError::InvalidHostEvidence);
            }
            // This is the same complete, canonical guest reply fingerprint
            // used by the historical fork dispatcher.
            Ok(CandidateObservation::Prepared(prepared_guest_reply_digest(
                plan, &receipt,
            )?))
        }
        (GuestStatus::Unknown, None) => Ok(CandidateObservation::Unknown),
        (GuestStatus::Unavailable, None) => Ok(CandidateObservation::Unavailable(
            historical_guest_reply_digest(&serde_json::to_vec(
                &json!({"version":1, "plan":plan, "status":"unavailable"}),
            )?),
        )),
        _ => Err(JournalError::InvalidHostEvidence),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepared_fact_requires_the_complete_guest_plan_and_process_identity() {
        let plan = json!({"kind":"prepare", "operation_id":"original", "material_sha256":"digest"});
        let mut reply = json!({
            "version":1,"plan":plan,"status":"prepared",
            "receipt":{
                "workspace":"/work", "material_sha256":"digest",
                "process":{"pid":11,"start_ticks":1200,"pid_namespace":19},
                "keeper":{"pid":10,"start_ticks":1100,"pid_namespace":19},
                "scope":{"device":0,"inode":9},
                "material_occupancy":[{"mount_id":20}]
            }
        });
        let inspect = |reply: &Value| {
            verify_candidate_observation(&serde_json::to_vec(reply).unwrap(), &plan)
        };
        let check = |reply: &Value| {
            inspect(reply).map(|value| match value {
                CandidateObservation::Prepared(digest) => Some(digest),
                _ => None,
            })
        };
        let full_reply = serde_json::to_vec(&reply).unwrap();
        let expected = ContentDigest::from_sha256(Sha256::digest(full_reply).into());
        assert_eq!(check(&reply).unwrap(), Some(expected));
        reply["receipt"]["process"]["start_ticks"] = json!(0);
        assert!(check(&reply).is_err());
        reply["receipt"]["process"]["start_ticks"] = json!(1200);
        reply["receipt"]["keeper"]["pid_namespace"] = json!(20);
        assert!(check(&reply).is_err());
        reply["receipt"]["keeper"]["pid_namespace"] = json!(19);
        reply["plan"]["operation_id"] = json!("other");
        assert!(check(&reply).is_err());
        let unknown = json!({"version":1,"plan":plan,"status":"unknown"});
        assert!(matches!(
            inspect(&unknown).unwrap(),
            CandidateObservation::Unknown
        ));
        let refused = json!({"version":1,"plan":plan,"status":"unavailable"});
        assert!(matches!(
            inspect(&refused).unwrap(),
            CandidateObservation::Unavailable(_)
        ));
    }
}
