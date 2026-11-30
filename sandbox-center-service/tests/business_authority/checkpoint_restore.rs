use super::*;
use sandproof_center_service::checkpoint::CandidateEvidence;

fn evidence() -> ContentDigest {
    ContentDigest::from_sha256([23; 32])
}

fn prepared(plan: &sandproof_center_service::checkpoint::CheckpointPlan) -> HostDisposition {
    let Allocation::Restore { execution } = &plan.allocation else {
        panic!("expected Restore");
    };
    HostDisposition::Prepared {
        candidates: vec![CandidateEvidence {
            execution: execution.clone(),
            port: None,
            prepared: evidence(),
        }],
    }
}

fn queued_restore(
    fixture: &Engine,
    proxy: &reply_loss::ReplyLoss,
) -> (
    SharedBusinessAuthority,
    sandproof_protocol::internal::NodeIdentity,
    OperationKey,
) {
    let (authority, _, owner, expected) = running_with_fanout(fixture, proxy, 1);
    let (request, proposal, checkpoint) = save(&expected, 1, "save-b");
    let saved = authority
        .accept_checkpoint_operation(&owner, &request, proposal, NOW)
        .unwrap();
    let plan = authority
        .claim_checkpoint_dispatch(&saved.operation)
        .unwrap();
    let save_host = plan.host.clone();
    authority
        .observe_checkpoint_operation(
            &plan.host.clone(),
            &CheckpointReceipt {
                plan,
                disposition: HostDisposition::Adopted {
                    manifest: ContentDigest::from_sha256([5; 32]),
                    adoption: ContentDigest::from_sha256([11; 32]),
                    reserved_bytes: 100,
                    physical_parents: Vec::new(),
                },
            },
            NOW,
        )
        .unwrap();

    let mut replacement = expected.execution.clone();
    replacement.generation = 2.try_into().unwrap();
    let restore = Request {
        sequence: 2.try_into().unwrap(),
        action: Action::Restore {
            expected,
            checkpoint,
        },
        ..request
    };
    let accepted = authority
        .accept_checkpoint_operation(
            &owner,
            &restore,
            Allocation::Restore {
                execution: replacement,
            },
            NOW,
        )
        .unwrap();
    (authority, save_host, accepted.operation)
}

fn claimed_restore(
    fixture: &Engine,
    proxy: &reply_loss::ReplyLoss,
) -> (SharedBusinessAuthority, CheckpointReceipt) {
    let (authority, _, key) = queued_restore(fixture, proxy);
    let plan = authority.claim_checkpoint_dispatch(&key).unwrap();
    let disposition = prepared(&plan);
    (authority, CheckpointReceipt { plan, disposition })
}

#[test]
fn unknown_commit_replays_only_the_confirmed_replacement() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, mut receipt) = claimed_restore(&fixture, &proxy);
    let host = receipt.plan.host.clone();
    let before = fixture.durable_block().1;

    // The adapter reads the existing choice, then observation reaffirms it.
    proxy.lose_after(2);
    assert_eq!(
        authority.reconcile_restore_selection(&host, &receipt, NOW),
        Err(PortError::OutcomeUnknown)
    );
    let committed = fixture.durable_block().1;
    assert_ne!(committed, before);
    assert!(authority.public_snapshot().is_err());

    authority.recover().unwrap();
    assert_eq!(
        authority.reconcile_restore_selection(&host, &receipt, NOW),
        Ok(RecoverySelection::UseReplacement)
    );
    receipt.disposition = HostDisposition::CleaningUp {
        evidence: evidence(),
    };
    assert_eq!(
        authority.reconcile_restore_selection(&host, &receipt, NOW),
        Ok(RecoverySelection::UseReplacement)
    );
    assert_eq!(fixture.durable_block().1, committed);
    assert_eq!(
        authority.public_snapshot().unwrap().checkpoint_fences.len(),
        1
    );
}

#[test]
fn keep_source_rejects_late_preparation_and_target_end_stays_fenced() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, mut receipt) = claimed_restore(&fixture, &proxy);
    let host = receipt.plan.host.clone();
    receipt.disposition = HostDisposition::CleaningUp {
        evidence: evidence(),
    };
    assert_eq!(
        authority.reconcile_restore_selection(&host, &receipt, NOW),
        Ok(RecoverySelection::KeepSource)
    );
    let chosen = fixture.durable_block().1;
    receipt.disposition = prepared(&receipt.plan);
    assert_eq!(
        authority.reconcile_restore_selection(&host, &receipt, NOW),
        Ok(RecoverySelection::KeepSource)
    );
    assert_eq!(fixture.durable_block().1, chosen);
    assert_eq!(
        authority.observe_checkpoint_operation(&host, &receipt, NOW),
        Err(PortError::Conflict)
    );
    let fences = authority.public_snapshot().unwrap().checkpoint_fences;
    assert_eq!(fences.len(), 1);

    receipt.disposition = HostDisposition::Cleaned {
        reason: Failure::TargetEnded,
        evidence: evidence(),
    };
    authority
        .observe_checkpoint_operation(&host, &receipt, NOW)
        .unwrap();
    receipt.disposition = HostDisposition::CleaningUp {
        evidence: evidence(),
    };
    assert_eq!(
        authority.reconcile_restore_selection(&host, &receipt, NOW),
        Ok(RecoverySelection::TargetEnded)
    );
    assert_eq!(
        authority.public_snapshot().unwrap().checkpoint_fences,
        fences
    );
}

#[test]
fn foreign_plans_and_nonselection_evidence_never_write_a_choice() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, receipt) = claimed_restore(&fixture, &proxy);
    let host = receipt.plan.host.clone();
    let before = fixture.durable_block().1;
    let mut foreign_host = host.clone();
    foreign_host.node_id = "different-host".try_into().unwrap();
    assert_eq!(
        authority.reconcile_restore_selection(&foreign_host, &receipt, NOW),
        Err(PortError::Conflict)
    );

    let mut wrong_plan = receipt.clone();
    wrong_plan.plan.input_adoption = Some(ContentDigest::from_sha256([12; 32]));
    assert_eq!(
        authority.reconcile_restore_selection(&host, &wrong_plan, NOW),
        Err(PortError::Conflict)
    );
    wrong_plan = receipt.clone();
    wrong_plan.plan.allocation = Allocation::Save {
        checkpoint: "foreign".try_into().unwrap(),
        scope: "workspace".try_into().unwrap(),
        storage_bytes: 1,
    };
    assert_eq!(
        authority.reconcile_restore_selection(&host, &wrong_plan, NOW),
        Err(PortError::Invalid)
    );

    let mut wrong_disposition = receipt.clone();
    wrong_disposition.disposition = HostDisposition::Activated {
        candidates: Vec::new(),
        activation: evidence(),
    };
    assert_eq!(
        authority.reconcile_restore_selection(&host, &wrong_disposition, NOW),
        Err(PortError::Invalid)
    );
    assert_eq!(fixture.durable_block().1, before);
    assert_eq!(
        authority.checkpoint_restore_selection(&receipt.plan),
        Ok(RecoverySelection::Undecided)
    );
}

#[test]
fn uncommitted_preparation_keeps_both_routes_closed_until_the_next_choice() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, mut receipt) = claimed_restore(&fixture, &proxy);
    let host = receipt.plan.host.clone();
    let before = fixture.durable_block().1;

    proxy.refuse_after(2);
    assert_eq!(
        authority.reconcile_restore_selection(&host, &receipt, NOW),
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(fixture.durable_block().1, before);
    assert!(authority.public_snapshot().is_err());

    let _: () = redis::cmd("CONFIG")
        .arg("SET")
        .arg("maxmemory")
        .arg(engine::MEMORY)
        .query(&mut engine::connect(fixture.address))
        .unwrap();
    authority.recover().unwrap();
    assert_eq!(
        authority.checkpoint_restore_selection(&receipt.plan),
        Ok(RecoverySelection::Undecided)
    );
    assert_eq!(
        authority.public_snapshot().unwrap().checkpoint_fences.len(),
        1
    );

    receipt.disposition = HostDisposition::CleaningUp {
        evidence: evidence(),
    };
    assert_eq!(
        authority.reconcile_restore_selection(&host, &receipt, NOW),
        Ok(RecoverySelection::KeepSource)
    );
    let Action::Restore { checkpoint, .. } = &receipt.plan.request.action else {
        panic!("expected Restore");
    };
    let owner = &receipt.plan.operation.owner;
    assert!(
        authority
            .checkpoint_has_pending_readers(owner, checkpoint)
            .unwrap()
    );
    assert_eq!(
        authority.public_snapshot().unwrap().checkpoint_fences.len(),
        1
    );

    receipt.disposition = HostDisposition::Cleaned {
        reason: Failure::RestoreFailed,
        evidence: evidence(),
    };
    authority
        .observe_checkpoint_operation(&host, &receipt, NOW)
        .unwrap();
    assert!(
        !authority
            .checkpoint_has_pending_readers(owner, checkpoint)
            .unwrap()
    );
    assert!(
        authority
            .public_snapshot()
            .unwrap()
            .checkpoint_fences
            .is_empty()
    );
}

#[test]
fn registered_restore_dispatch_replays_original_without_another_start() {
    use sandproof_protocol::checkpoint::restore::RestorePoll;
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, host, key) = queued_restore(&fixture, &proxy);
    let (original, poll) = authority.checkpoint_restore_dispatch(&host, &key).unwrap();
    assert_eq!(poll, RestorePoll::Start);
    assert!(original.valid());
    assert_eq!(original.operation, key);
    assert_eq!(original.carrier.node, host);
    assert_eq!(
        authority.checkpoint_restore_dispatch(&host, &key),
        Ok((original, RestorePoll::Observe))
    );
}

#[test]
fn lost_restore_dispatch_claim_never_reissues_start() {
    use sandproof_protocol::checkpoint::restore::RestorePoll;
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, host, key) = queued_restore(&fixture, &proxy);
    // Work projection and carrier lookup reaffirm, then claim reaffirms.
    proxy.lose_after(3);
    assert_eq!(
        authority.checkpoint_restore_dispatch(&host, &key),
        Err(PortError::OutcomeUnknown)
    );
    assert!(authority.checkpoint_restore_dispatch(&host, &key).is_err());
    authority.recover().unwrap();
    let (original, poll) = authority.checkpoint_restore_dispatch(&host, &key).unwrap();
    assert_eq!(poll, RestorePoll::Observe);
    assert!(original.valid());
    assert_eq!(original.operation, key);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exhausted_restore_budget_has_no_original_dispatch_for_another_target() {
    use crate::lifecycle_public::{OWNER_KEY, send_public};
    use axum::http::StatusCode;

    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, host, original_key) = queued_restore(&fixture, &proxy);
    let owner = original_key.owner.clone();
    let parameters = cached_base_parameters(&authority);
    let second = authority
        .create_current(&owner, &parameters, validation_policy(), NOW)
        .unwrap();
    authority
        .accept_lifecycle_create_observation(&observed_ready(&second))
        .unwrap();
    let LifecycleOperation::Create {
        target_incarnation, ..
    } = second.request.operation
    else {
        panic!("expected Create intent");
    };
    let session = second.request.binding.session;
    let source = TargetExecution {
        target: TargetId::Original {
            session: session.clone(),
        },
        session,
        incarnation: target_incarnation,
        generation: 1.try_into().unwrap(),
    };
    let request = Request {
        protocol_version: sandproof_protocol::checkpoint::PROTOCOL_VERSION,
        window: 1.try_into().unwrap(),
        sequence: 3.try_into().unwrap(),
        action: Action::Restore {
            expected: TargetPrecondition {
                execution: source,
                version: second.accepted_version,
            },
            checkpoint: "save-b".try_into().unwrap(),
        },
    };
    let fences = authority.public_snapshot().unwrap().checkpoint_fences;
    let router = super::http::recovery_router(&authority);
    let response = send_public(
        &router,
        "POST",
        "/sandproof/lifecycle/checkpoint-operations",
        OWNER_KEY,
        Some(&serde_json::to_value(&request).unwrap()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let refused = operation(&owner, &request);
    assert_eq!(
        authority.checkpoint_restore_dispatch(&host, &refused),
        Err(PortError::NotFound)
    );
    assert_eq!(
        authority.public_snapshot().unwrap().checkpoint_fences,
        fences
    );
    assert_eq!(
        authority
            .checkpoint_work(&host, &original_key)
            .unwrap()
            .position,
        sandproof_center_service::checkpoint::WorkPosition::Queued
    );
}

#[path = "checkpoint_restore/background.rs"]
mod background;
