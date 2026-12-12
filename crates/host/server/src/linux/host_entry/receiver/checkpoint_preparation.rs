mod restore_detail;

use super::RegisteredHost;
use sandproof_controller_service::application::branching::historical::{
    HistoricalPrepareCall, HistoricalPrepareResult, historical_guest_reply_digest,
};
use sandproof_controller_service::{
    CheckpointMaterialBinding, CheckpointMaterialWork, CheckpointReadMaterial, JournalError,
    application::{
        ApplicationError, CheckpointPreparation, CheckpointPreparationAction,
        CheckpointPreparationDomain, CheckpointPreparationIo, CheckpointPreparationStatus,
        HostBranchParent,
    },
    capture::SourceProcessIdentity,
};
use sandproof_host_service::checkpoint_material::{
    CheckpointPreparationJob, import_guest_request, verify_guest_import, write_guest_import,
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
use std::ops::ControlFlow;
use std::{
    io::Write,
    num::{NonZeroU32, NonZeroU64},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

impl RegisteredHost {
    pub(super) async fn receive_checkpoint_preparation(
        &self,
        call: PreparationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<PreparationReply, ReceiveError> {
        // Dispatch and advancement belong to the original Restore/Fork domain routes.
        if call.action != PreparationAction::Read {
            return Err(ReceiveError::Unavailable);
        }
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
            domain: match original.kind {
                sandproof_internal::checkpoint_preparation::PreparationKind::Fork => {
                    CheckpointPreparationDomain::Fork
                }
                sandproof_internal::checkpoint_preparation::PreparationKind::Restore => {
                    CheckpointPreparationDomain::Restore
                }
            },
            restore_branch: None,
            source_route: None,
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
        let result = self
            .checkpoint_preparation(
                context,
                config.root.clone(),
                plan,
                CheckpointPreparationAction::Read,
                |_, _, _| Err(JournalError::Conflict),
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
            CheckpointPreparationStatus::RestoreRefused(_) => return Err(ReceiveError::Conflict),
        };
        Ok(PreparationReply {
            original: call,
            result,
        })
    }

    pub(super) async fn historical_preparation_state(
        &self,
        context: &AuthenticatedCenterContext,
        call: &HistoricalPrepareCall,
        root: &std::path::Path,
        binding: &sandproof_host_service::HistoricalPrepareBinding,
    ) -> Result<HistoricalPrepareResult, ReceiveError> {
        use sandproof_controller_service::application::branching::BranchControlAction;
        let config = self
            .checkpoint_preparation
            .as_ref()
            .filter(|configuration| configuration.root == root)
            .ok_or(ReceiveError::Unavailable)?;
        let guest_plans = binding
            .guest_plans(call)
            .map_err(|_| ReceiveError::Conflict)?;
        let original = historical_preparation_plan(call, binding, &guest_plans)?;
        let action = match (&call.branches.action, call.selected.is_empty()) {
            (BranchControlAction::Start {}, true) => CheckpointPreparationAction::Prepare,
            (BranchControlAction::Observe {}, true) => CheckpointPreparationAction::Observe,
            (BranchControlAction::Start {}, false) => CheckpointPreparationAction::Read,
            _ => return Err(ReceiveError::Conflict),
        };
        let timeout = Duration::from_millis(config.stream_timeout_ms.get());
        let claim = call.material.clone();
        let diagnostics = self
            .checkpoint_save
            .as_ref()
            .filter(|save| {
                permits_historical_restore_detail(
                    save.revision.as_str(),
                    call.material.template_revision.as_str(),
                    call.material.scope.as_str(),
                    save.root == root
                        && save.scope == call.material.scope
                        && binding.descriptor == save.isolated_validation.descriptor_digest,
                )
            })
            .and_then(|_| root.parent())
            .map(|parent| parent.join("fork-restore-raw"));
        let failure = Arc::new(Mutex::new(None));
        let recorded_failure = Arc::clone(&failure);
        let runtime = original.runtime_id.clone();
        let job = self
            .checkpoint_preparation_job(context.clone(), root.to_owned(), original, action)
            .map_err(|_| ReceiveError::Conflict)?;
        let observed = self
            .facade
            .lifecycle()
            .drive_historical_checkpoint_preparation(
                job,
                call.clone(),
                checkpoint_candidate_connector(runtime),
                move |driver, _, permission| {
                    run_historical_candidates(
                        driver,
                        &guest_plans,
                        timeout,
                        permission,
                        (&claim, &recorded_failure),
                        diagnostics.as_deref(),
                    )
                    .map(ControlFlow::Continue)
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
        let status = match observed {
            ControlFlow::Continue(status) => status,
            ControlFlow::Break(receipt) => {
                if !receipt.matches(call) {
                    return Err(ReceiveError::Conflict);
                }
                return Ok(HistoricalPrepareResult::MaterialCorrupt { receipt });
            }
        };
        let failure = failure
            .lock()
            .map_err(|_| ReceiveError::Unavailable)?
            .take();
        Ok(failure.unwrap_or(match status {
            CheckpointPreparationStatus::Prepared(receipts) => {
                HistoricalPrepareResult::Prepared { receipts }
            }
            _ => HistoricalPrepareResult::Pending {},
        }))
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
        ) -> Result<
            ControlFlow<ContentDigest, Vec<Option<ContentDigest>>>,
            JournalError,
        > + Send
        + 'static,
    ) -> Result<CheckpointPreparationStatus, ApplicationError> {
        let runtime = plan.runtime_id.clone();
        let job = self.checkpoint_preparation_job(context, root, plan, action)?;
        self.facade
            .lifecycle()
            .drive_checkpoint_preparation(job, checkpoint_candidate_connector(runtime), guest)
            .await
    }

    fn checkpoint_preparation_job(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        plan: CheckpointPreparation,
        action: CheckpointPreparationAction,
    ) -> Result<CheckpointPreparationJob, ApplicationError> {
        if plan.reader.node != self.node {
            return Err(ApplicationError::Conflict);
        }
        let readers = self
            .checkpoint_preparation
            .as_ref()
            .map(|config| config.readers.clone())
            .unwrap_or_default();
        Ok(CheckpointPreparationJob {
            context,
            root,
            original: plan,
            action,
            reader_profiles: readers,
        })
    }
}

fn historical_preparation_plan(
    call: &HistoricalPrepareCall,
    binding: &sandproof_host_service::HistoricalPrepareBinding,
    guest_plans: &[Value],
) -> Result<CheckpointPreparation, ReceiveError> {
    use sandproof_host_service::checkpoint_material::historical_fork_reader_work;

    let candidate_plans = guest_plans
        .iter()
        .map(|plan| {
            let bytes = serde_json::to_vec(plan).map_err(|_| ReceiveError::Conflict)?;
            Ok(ContentDigest::from_sha256(Sha256::digest(bytes).into()))
        })
        .collect::<Result<_, ReceiveError>>()?;
    Ok(CheckpointPreparation {
        domain: CheckpointPreparationDomain::Fork,
        restore_branch: None,
        source_route: None,
        reader: historical_fork_reader_work(&call.material).map_err(|_| ReceiveError::Conflict)?,
        original_prepare: call.original_prepare,
        runtime_id: binding.runtime.clone(),
        runtime_generation: binding.runtime_generation,
        candidate_plans,
    })
}

fn checkpoint_candidate_connector(
    runtime: sandproof_protocol::ResourceId,
) -> impl Fn(
    &NodeHost,
    &HostBranchParent,
    &SourceProcessIdentity,
) -> Result<NativeBranchControl, ApplicationError> {
    move |host, carrier, source| {
        let driver = host.checkpoint_candidate_control(carrier, source)?;
        if driver.runtime_id() != runtime.as_str() {
            return Err(ApplicationError::Conflict);
        }
        Ok(driver)
    }
}

fn permits_historical_restore_detail(
    registered_revision: &str,
    claim_revision: &str,
    claim_scope: &str,
    exact_reader: bool,
) -> bool {
    if !exact_reader || claim_revision != registered_revision {
        return false;
    }
    match registered_revision {
        "workcheckpoint-memcg-restore-detail-v1" | "workcheckpoint-memcg-work-mode-v1" => {
            matches!(
                claim_scope,
                "workspace" | "training-workspace" | "training-workspace-v1"
            )
        }
        "wholecheckpoint-stable-memcg-capture-diag-v5"
        | "wholecheckpoint-stable-memcg-capture-diag-v6"
        | "wholecheckpoint-stable-memcg-b-only-v7" => {
            claim_scope == sandproof_protocol::checkpoint::host::WHOLE_ROOT_SCOPE
        }
        _ => false,
    }
}

fn run_historical_candidates(
    guest: &NativeBranchControl,
    plans: &[Value],
    timeout: Duration,
    permission: CheckpointPreparationIo<'_>,
    (claim, failure): (
        &sandproof_protocol::checkpoint::host::ForkReadIntent,
        &Mutex<Option<HistoricalPrepareResult>>,
    ),
    diagnostics: Option<&Path>,
) -> Result<Vec<Option<ContentDigest>>, JournalError> {
    let (mut source, permit) = match permission {
        CheckpointPreparationIo::Prepare(materials, permit) => (
            Some(
                sandproof_host_service::checkpoint_material::checked_fork_material(
                    materials, claim,
                )?,
            ),
            permit,
        ),
        CheckpointPreparationIo::Observe(_, permit) => (None, permit),
    };
    let deadline = Instant::now() + timeout;
    let mut evidence = vec![None; plans.len()];
    for (ordinal, plan) in plans.iter().enumerate() {
        let imported = if let Some(material) = source.as_deref_mut() {
            remaining(deadline)
                .and_then(|time| import(guest, material, plan, time))
                .is_ok()
        } else {
            observe_import(guest, plan, deadline).is_ok()
        };
        let plan_hash = Sha256::digest(serde_json::to_vec(plan)?);
        let hash = ContentDigest::from_sha256(plan_hash.into());
        let command = if imported && permit(ordinal, &hash)? {
            let _ = writeln!(
                std::io::stderr().lock(),
                "checkpoint_fork_prepare plan={plan_hash:x} ordinal={ordinal} state=dispatch_permitted"
            );
            "checkpoint_prepare"
        } else {
            "checkpoint_observe"
        };
        match candidate_observation(guest, plan, command, deadline) {
            Ok(CandidateObservation::Prepared(digest)) => {
                let _ = writeln!(
                    std::io::stderr().lock(),
                    "checkpoint_fork_prepare plan={plan_hash:x} ordinal={ordinal} state=observed_prepared command={command}"
                );
                evidence[ordinal] = Some(digest);
            }
            Ok(CandidateObservation::Unavailable(receipt)) => {
                let reason = remaining(deadline).ok().and_then(|timeout| {
                    observe_prepare_failure(guest, plan, timeout.min(Duration::from_secs(1)))
                });
                let _ = writeln!(
                    std::io::stderr().lock(),
                    "checkpoint_fork_prepare plan={plan_hash:x} ordinal={ordinal} state=observed_unavailable command={command} stage={:?} errno={:?} exit_status={:?}",
                    reason.as_ref().map(|reason| &reason.stage),
                    reason.as_ref().and_then(|reason| reason.errno),
                    reason.as_ref().and_then(|reason| reason.exit_status),
                );
                if let Some(directory) = diagnostics {
                    restore_detail::record_restore_detail(
                        guest, plan, hash, ordinal, deadline, directory,
                    );
                }
                *failure.lock().map_err(|_| JournalError::UnresolvedAction)? =
                    Some(HistoricalPrepareResult::Unavailable { ordinal, receipt });
                break;
            }
            Ok(CandidateObservation::Unknown) | Err(_) if command == "checkpoint_prepare" => {
                let _ = writeln!(
                    std::io::stderr().lock(),
                    "checkpoint_fork_prepare plan={plan_hash:x} ordinal={ordinal} state=dispatch_unconfirmed"
                );
            }
            Ok(CandidateObservation::Unknown) | Err(_) => {}
        }
    }
    Ok(evidence)
}

fn observe_prepare_failure(
    guest: &NativeBranchControl,
    plan: &Value,
    timeout: Duration,
) -> Option<GuestPrepareFailure> {
    let request = serde_json::to_vec(&json!({
        "version": 1, "operation": "checkpoint_observe_fork_prepare_failure", "plan": plan,
    }))
    .ok()?;
    let reply = guest.exchange_checkpoint(&request, timeout).ok()?;
    verified_prepare_failure(&reply, plan)
}

fn verified_prepare_failure(reply: &[u8], plan: &Value) -> Option<GuestPrepareFailure> {
    let reply: GuestPrepareFailureReply = serde_json::from_slice(reply).ok()?;
    let failure = reply.failure?;
    (reply.version == 1
        && reply.plan == *plan
        && failure
            .errno
            .is_none_or(|errno| (1..=4095).contains(&errno))
        && failure
            .exit_status
            .is_none_or(|status| (-255..=255).contains(&status)))
    .then_some(failure)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GuestPrepareFailureReply {
    version: u16,
    plan: Value,
    failure: Option<GuestPrepareFailure>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GuestPrepareFailure {
    stage: PrepareFailureStage,
    errno: Option<u16>,
    exit_status: Option<i16>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PrepareFailureStage {
    ImportCapability,
    ImportMaterial,
    PrepareCapability,
    PrepareImportRead,
    PrepareMaterialMount,
    PrepareCandidateScope,
    PrepareCriuRestore,
    PrepareCandidateObserve,
    PrepareReceiptStore,
    PrepareExecution,
}

fn observe_import(
    guest: &NativeBranchControl,
    plan: &Value,
    deadline: Instant,
) -> Result<(), JournalError> {
    let request = serde_json::to_vec(&json!({
        "version":1, "operation":"checkpoint_material_observe", "plan":plan
    }))?;
    let reply = guest
        .exchange_checkpoint(&request, remaining(deadline)?.min(Duration::from_secs(8)))
        .map_err(|_| JournalError::UnresolvedAction)?;
    verify_guest_import(&reply, plan)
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
            let workspace = match plan["scope"].as_str() {
                Some(sandproof_protocol::checkpoint::host::WHOLE_ROOT_SCOPE) => "/",
                Some("workspace" | "training-workspace" | "training-workspace-v1") => "/work",
                _ => return Err(JournalError::InvalidHostEvidence),
            };
            if fact.workspace != workspace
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
    fn fork_restore_diagnostics_require_the_exact_whole_root_reader() {
        let v5 = "wholecheckpoint-stable-memcg-capture-diag-v5";
        let v6 = "wholecheckpoint-stable-memcg-capture-diag-v6";
        let v7 = "wholecheckpoint-stable-memcg-b-only-v7";
        let v4 = "wholecheckpoint-stable-memcg-capture-diag-v4";
        let scope = sandproof_protocol::checkpoint::host::WHOLE_ROOT_SCOPE;
        assert!(permits_historical_restore_detail(v5, v5, scope, true));
        assert!(permits_historical_restore_detail(v6, v6, scope, true));
        assert!(permits_historical_restore_detail(v7, v7, scope, true));
        assert!(!permits_historical_restore_detail(v6, v7, scope, true));
        assert!(!permits_historical_restore_detail(v7, v6, scope, true));
        assert!(!permits_historical_restore_detail(v7, v7, scope, false));
        assert!(!permits_historical_restore_detail(v6, v5, scope, true));
        assert!(!permits_historical_restore_detail(v5, v6, scope, true));
        assert!(!permits_historical_restore_detail(v6, v6, scope, false));
        assert!(!permits_historical_restore_detail(v5, v4, scope, true));
        assert!(!permits_historical_restore_detail(v4, v5, scope, true));
        assert!(!permits_historical_restore_detail(
            v5,
            v5,
            "training-workspace",
            true
        ));
        assert!(!permits_historical_restore_detail(v5, v5, scope, false));
        assert!(!permits_historical_restore_detail(
            "ordinary", v5, scope, true
        ));
    }

    #[test]
    fn fork_restore_diagnostics_require_the_exact_legacy_reader() {
        let detail = "workcheckpoint-memcg-restore-detail-v1";
        let work_mode = "workcheckpoint-memcg-work-mode-v1";
        for (revision, other_revision) in [(detail, work_mode), (work_mode, detail)] {
            for scope in ["workspace", "training-workspace", "training-workspace-v1"] {
                assert!(permits_historical_restore_detail(
                    revision, revision, scope, true
                ));
                assert!(!permits_historical_restore_detail(
                    revision, revision, scope, false
                ));
                assert!(!permits_historical_restore_detail(
                    revision,
                    other_revision,
                    scope,
                    true
                ));
            }
            assert!(!permits_historical_restore_detail(
                revision,
                revision,
                sandproof_protocol::checkpoint::host::WHOLE_ROOT_SCOPE,
                true
            ));
        }
    }

    #[test]
    fn fork_prepare_failure_observation_is_exact_and_bounded() {
        let plan = json!({"kind": "prepare", "operation_id": "original"});
        let mut reply = json!({
            "version": 1, "plan": plan,
            "failure": {"stage": "prepare_criu_restore", "errno": null, "exit_status": 1},
        });
        let read = |response: &Value| {
            verified_prepare_failure(&serde_json::to_vec(response).unwrap(), &plan)
        };
        let failure = read(&reply).unwrap();
        assert!(matches!(
            failure.stage,
            PrepareFailureStage::PrepareCriuRestore
        ));
        assert_eq!(failure.exit_status, Some(1));

        reply["failure"]["exit_status"] = json!(256);
        assert!(read(&reply).is_none());
        reply["failure"]["exit_status"] = json!(1);
        reply["failure"]["message"] = json!("private error text");
        assert!(read(&reply).is_none());
        reply["failure"].as_object_mut().unwrap().remove("message");
        reply["plan"]["operation_id"] = json!("other");
        assert!(read(&reply).is_none());
    }

    #[test]
    fn prepared_fact_requires_the_complete_guest_plan_and_process_identity() {
        let plan = json!({"kind":"prepare", "operation_id":"original", "material_sha256":"digest", "scope":"training-workspace"});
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
        let mut whole = plan.clone();
        whole["scope"] = json!(sandproof_protocol::checkpoint::host::WHOLE_ROOT_SCOPE);
        let mut whole_reply = reply.clone();
        whole_reply["plan"] = whole.clone();
        let check_whole = |reply: &Value, plan: &Value| {
            verify_candidate_observation(&serde_json::to_vec(reply).unwrap(), plan)
        };
        assert!(check_whole(&whole_reply, &whole).is_err());
        whole_reply["receipt"]["workspace"] = json!("/");
        assert!(matches!(
            check_whole(&whole_reply, &whole),
            Ok(CandidateObservation::Prepared(_))
        ));
        whole["scope"] = json!("whole-root-v1");
        whole_reply["plan"] = whole.clone();
        assert!(check_whole(&whole_reply, &whole).is_err());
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
