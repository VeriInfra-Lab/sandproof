use super::RegisteredHost;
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
    },
};
use sandproof_node::{NativeBranchControl, NodeHost};
use sandproof_protocol::lifecycle::{AuthenticatedCenterContext, ContentDigest};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    num::{NonZeroU32, NonZeroU64},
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
        let kind = original.kind;
        let candidate_plans = plans
            .iter()
            .map(|plan| {
                let bytes =
                    serde_json::to_vec(&(kind, plan)).map_err(|_| ReceiveError::Conflict)?;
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
        let runtime = plan.runtime_id.clone();
        let timeout = Duration::from_millis(config.stream_timeout_ms.get());
        let action = match call.action {
            PreparationAction::Prepare => CheckpointPreparationAction::Prepare,
            PreparationAction::Observe => CheckpointPreparationAction::Observe,
            PreparationAction::Read => CheckpointPreparationAction::Read,
        };
        let result = self
            .facade
            .lifecycle()
            .drive_checkpoint_preparation(
                context,
                config.root.clone(),
                plan,
                action,
                move |host: &NodeHost, carrier, source| {
                    let driver = host.checkpoint_candidate_control(carrier, source)?;
                    if driver.runtime_id() != runtime.as_str() {
                        return Err(ApplicationError::Conflict);
                    }
                    Ok(driver)
                },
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
    let request = serde_json::to_vec(&json!({"version":1, "operation":command, "plan":plan}))?;
    let timeout = remaining(deadline)?.min(Duration::from_secs(8));
    let reply = guest
        .exchange_checkpoint(&request, timeout)
        .map_err(|_| JournalError::UnresolvedAction)?;
    verify_candidate_result(&reply, plan)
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
    #[serde(rename = "pid")]
    _pid: NonZeroU32,
    #[serde(rename = "start_ticks")]
    _start_ticks: NonZeroU64,
    #[serde(rename = "pid_namespace")]
    _pid_namespace: NonZeroU64,
}

fn verify_candidate_result(
    reply: &[u8],
    plan: &Value,
) -> Result<Option<ContentDigest>, JournalError> {
    let reply: GuestReply = serde_json::from_slice(reply)?;
    if reply.version != 1 || reply.plan != *plan {
        return Err(JournalError::InvalidHostEvidence);
    }
    match (reply.status, reply.receipt) {
        (GuestStatus::Prepared, Some(receipt))
            if receipt["workspace"] == "/work"
                && receipt["material_sha256"] == plan["material_sha256"] =>
        {
            serde_json::from_value::<Process>(receipt["process"].clone())?;
            let bytes = serde_json::to_vec(&(plan, &receipt))?;
            Ok(Some(ContentDigest::from_sha256(
                Sha256::digest(bytes).into(),
            )))
        }
        (GuestStatus::Unknown | GuestStatus::Unavailable, None) => Ok(None),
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
                "process":{"pid":11,"start_ticks":1200,"pid_namespace":19}
            }
        });
        let check =
            |reply: &Value| verify_candidate_result(&serde_json::to_vec(reply).unwrap(), &plan);
        assert!(check(&reply).unwrap().is_some());
        reply["receipt"]["process"]["start_ticks"] = json!(0);
        assert!(check(&reply).is_err());
        reply["receipt"]["process"]["start_ticks"] = json!(1200);
        reply["plan"]["operation_id"] = json!("other");
        assert!(check(&reply).is_err());
        let unknown = json!({"version":1,"plan":plan,"status":"unknown"});
        assert_eq!(check(&unknown).unwrap(), None);
    }
}
