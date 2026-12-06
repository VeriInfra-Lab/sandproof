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
#[allow(
    clippy::too_many_lines,
    reason = "one original Restore across two durable unknown commits"
)]
fn original_destroy_settles_activation_claim_lost_before_host_send() {
    use sandproof_controller_service::CheckpointMaterialReaderReleased;
    use sandproof_protocol::{
        checkpoint::{
            Failure, Outcome,
            restore::{RestoreActivationReceipt, RestorePoll},
        },
        lifecycle::{PublicDestroyRequest, TerminalStatus},
    };

    let mut fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, receipt) = claimed_restore(&fixture, &proxy);
    let host = &receipt.plan.host;
    let key = &receipt.plan.operation;
    authority
        .reconcile_restore_selection(host, &receipt, NOW)
        .unwrap();
    let limit = authority.snapshot().unwrap().required_block_bytes();
    proxy.lose_after(1);
    assert_eq!(
        authority.checkpoint_restore_activation_dispatch(host, key, NOW),
        Err(PortError::OutcomeUnknown)
    );
    drop(authority);
    fixture.stop();
    fixture.start();
    let (ledger, _) = RedisLedger::open(
        engine::endpoint(proxy.address),
        Engine::config(limit),
        fixture.lease(),
    )
    .unwrap();
    let mut authority = SharedBusinessAuthority::new(CenterAuthority::attach(ledger).unwrap());
    let (permit, poll) = authority
        .checkpoint_restore_activation_dispatch(host, key, NOW)
        .unwrap();
    assert_eq!(poll, RestorePoll::Observe);
    let destroy = authority
        .accept_public_destroy(
            &key.owner,
            permit.dispatch.carrier.session.clone(),
            &PublicDestroyRequest {
                window: key.window,
                sequence: 3.try_into().unwrap(),
                expected_version: permit.dispatch.carrier.accepted_version,
            },
        )
        .unwrap();
    let terminal = cleaned_observation(&destroy);
    let mut pending = terminal.clone();
    pending.status = TerminalStatus::Pending;
    authority
        .accept_lifecycle_terminal_observation(&pending, NOW)
        .unwrap();
    assert_eq!(
        authority
            .checkpoint_work(host, key)
            .unwrap()
            .restore_selection,
        Some(RecoverySelection::UseReplacement)
    );
    let mut foreign = terminal.clone();
    foreign.request.request.binding.node = wire::node("host-other");
    assert!(
        authority
            .accept_lifecycle_terminal_observation(&foreign, NOW)
            .is_err()
    );
    proxy.lose_after(1);
    assert!(
        authority
            .accept_lifecycle_terminal_observation(&terminal, NOW)
            .is_err()
    );
    assert_eq!(
        authority.checkpoint_work(host, key),
        Err(PortError::OutcomeUnknown)
    );
    authority.recover().unwrap();
    let query = |authority: &SharedBusinessAuthority| {
        authority
            .query_checkpoint_operation(&key.owner, key.window, key.sequence, NOW)
            .unwrap()
    };
    let failed = query(&authority);
    assert_eq!(failed.operation, *key);
    assert_eq!(
        failed.outcome,
        Outcome::Failed {
            reason: Failure::TargetEnded
        }
    );
    authority
        .accept_lifecycle_terminal_observation(&terminal, NOW + 1)
        .unwrap();
    assert_eq!(query(&authority), failed);
    assert_eq!(
        authority.checkpoint_restore_activation_dispatch(host, key, NOW),
        Err(PortError::Conflict)
    );
    let late = RestoreActivationReceipt {
        permit,
        activated: evidence(),
        listener: evidence(),
        source_revoked: evidence(),
    };
    assert!(
        authority
            .publish_checkpoint_restore_activation(host, &late, NOW)
            .is_err()
    );
    assert!(
        authority
            .public_snapshot()
            .unwrap()
            .restored_routes
            .is_empty()
    );
    assert!(
        authority
            .checkpoint_work(host, key)
            .unwrap()
            .material_reader_held
    );
    let Action::Restore { checkpoint, .. } = &receipt.plan.request.action else {
        unreachable!()
    };
    let released = CheckpointMaterialReaderReleased {
        operation: key.clone(),
        node: host.clone(),
        checkpoint: checkpoint.as_str().try_into().unwrap(),
        manifest: receipt.plan.input_manifest.unwrap(),
        adoption: receipt.plan.input_adoption.unwrap(),
    };
    let mut wrong = released.clone();
    wrong.manifest = evidence();
    assert_eq!(
        authority.confirm_checkpoint_reader_release(host, &wrong),
        Err(PortError::Conflict)
    );
    authority
        .confirm_checkpoint_reader_release(host, &released)
        .unwrap();
    assert!(
        !authority
            .checkpoint_work(host, key)
            .unwrap()
            .material_reader_held
    );
    assert_eq!(query(&authority), failed);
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
    assert_eq!(
        authority.observe_checkpoint_operation(&host, &receipt, NOW),
        Err(PortError::Conflict)
    );
    assert_keep_source_after_lost_resume(&fixture, &proxy, &mut authority, &receipt);
}

fn assert_keep_source_after_lost_resume(
    fixture: &Engine,
    proxy: &reply_loss::ReplyLoss,
    authority: &mut SharedBusinessAuthority,
    receipt: &CheckpointReceipt,
) {
    use sandproof_internal::checkpoint_restore::{
        RestorePhaseAction, RestorePhaseCall, RestorePhaseReceipt, RestorePhaseStatus,
    };
    let host = &receipt.plan.host;
    let owner = &receipt.plan.operation.owner;
    let Action::Restore { checkpoint, .. } = &receipt.plan.request.action else {
        panic!("expected Restore");
    };
    let (dispatch, _) = authority
        .checkpoint_restore_dispatch(host, &receipt.plan.operation)
        .unwrap();
    let call = RestorePhaseCall {
        dispatch: dispatch.clone(),
        action: RestorePhaseAction::KeepSource {
            refusal: evidence(),
        },
    };
    let reader = sandproof_controller_service::CheckpointMaterialReaderReleased {
        operation: dispatch.operation.clone(),
        node: host.clone(),
        checkpoint: checkpoint.as_str().try_into().unwrap(),
        adoption: dispatch.adoption,
        manifest: dispatch.manifest,
    };
    let resumed = |reader| RestorePhaseReceipt {
        dispatch: dispatch.clone(),
        status: RestorePhaseStatus::SourceResumed {
            refusal: evidence(),
            listener: evidence(),
            reader,
        },
    };
    let mut foreign = reader.clone();
    foreign.operation.sequence = 99.try_into().unwrap();
    assert_eq!(
        authority.confirm_checkpoint_restore_keep_source(host, &call, &resumed(foreign), NOW),
        Err(PortError::Conflict)
    );
    let reply = resumed(reader);
    let mut stale = call.clone();
    stale.dispatch.carrier.incarnation = 99.try_into().unwrap();
    let mut stale_reply = reply.clone();
    stale_reply.dispatch = stale.dispatch.clone();
    assert_eq!(
        authority.confirm_checkpoint_restore_keep_source(host, &stale, &stale_reply, NOW),
        Err(PortError::Conflict)
    );
    assert_eq!(
        authority.public_snapshot().unwrap().checkpoint_fences.len(),
        1
    );
    let before_resume = fixture.durable_block().1;
    // Let the reaffirmation through and lose only the terminal CAS reply.
    proxy.lose_after(1);
    assert_eq!(
        authority.confirm_checkpoint_restore_keep_source(host, &call, &reply, NOW),
        Err(PortError::OutcomeUnknown)
    );
    assert!(authority.public_snapshot().is_err());
    assert_ne!(fixture.durable_block().1, before_resume);
    authority.recover().unwrap();
    authority
        .confirm_checkpoint_restore_keep_source(host, &call, &reply, NOW)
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

#[test]
fn claimed_restore_destroy_orders_late_preparation_without_releasing_its_reader() {
    use sandproof_protocol::{
        checkpoint::{Outcome, restore::RestorePoll},
        lifecycle::PublicDestroyRequest,
    };

    for prepared_first in [false, true] {
        let fixture = Engine::new();
        let proxy = reply_loss::ReplyLoss::new(fixture.address);
        let (mut authority, host, key) = queued_restore(&fixture, &proxy);
        let (dispatch, poll) = authority.checkpoint_restore_dispatch(&host, &key).unwrap();
        assert_eq!(poll, RestorePoll::Start);
        let plan = authority.checkpoint_work(&host, &key).unwrap().plan;
        let receipt = CheckpointReceipt {
            disposition: prepared(&plan),
            plan,
        };

        if prepared_first {
            authority
                .observe_checkpoint_operation(&host, &receipt, NOW)
                .unwrap();
        }
        let destroy = authority
            .accept_public_destroy(
                &key.owner,
                dispatch.carrier.session,
                &PublicDestroyRequest {
                    window: key.window,
                    sequence: 3.try_into().unwrap(),
                    expected_version: dispatch.carrier.accepted_version,
                },
            )
            .unwrap();
        let terminal = cleaned_observation(&destroy);

        proxy.lose_after(1);
        assert!(
            authority
                .accept_lifecycle_terminal_observation(&terminal, NOW)
                .is_err()
        );
        authority.recover().unwrap();
        authority
            .accept_lifecycle_terminal_observation(&terminal, NOW)
            .unwrap();

        let work = authority.checkpoint_work(&host, &key).unwrap();
        assert!(work.material_reader_held);
        if prepared_first {
            assert_eq!(
                work.restore_selection,
                Some(RecoverySelection::UseReplacement)
            );
            assert!(
                authority
                    .checkpoint_restore_activation_dispatch(&host, &key, NOW)
                    .is_err()
            );
        } else {
            assert_eq!(work.restore_selection, Some(RecoverySelection::Undecided));
            assert_eq!(
                authority
                    .query_checkpoint_operation(&key.owner, key.window, key.sequence, NOW)
                    .unwrap()
                    .outcome,
                Outcome::Reconciling {}
            );
            assert!(
                authority
                    .observe_checkpoint_operation(&host, &receipt, NOW)
                    .is_err()
            );
            assert!(!matches!(
                authority.checkpoint_restore_dispatch(&host, &key),
                Ok((_, RestorePoll::Start))
            ));
        }
        assert!(
            authority
                .public_snapshot()
                .unwrap()
                .restored_routes
                .is_empty()
        );
    }
}

#[test]
fn dispatched_restore_center_settles_claimed_responses_by_original_key() {
    for prepared in [None, Some(evidence())] {
        check_dispatched_restore_center_settlement(false, prepared);
    }
}

#[test]
fn dispatched_restore_center_releases_finished_reader_without_changing_result() {
    check_dispatched_restore_center_settlement(true, Some(evidence()));
}

#[allow(
    clippy::too_many_lines,
    reason = "checks both durable settlement forms, close and restart against the same fixture"
)]
fn check_dispatched_restore_center_settlement(
    finished_first: bool,
    host_prepared: Option<ContentDigest>,
) {
    use sandproof_center_service::checkpoint::DispatchedRestoreExit;
    use sandproof_controller_service::{
        CheckpointMaterialReaderReleased, DispatchedRestoreTerminalReceipt,
        FencedRestoreTerminalReceipt,
    };
    use sandproof_protocol::{
        checkpoint::{Failure, Outcome, restore::RestorePoll},
        lifecycle::PublicDestroyRequest,
    };

    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, host, key) = queued_restore(&fixture, &proxy);
    let (dispatch, poll) = authority.checkpoint_restore_dispatch(&host, &key).unwrap();
    assert_eq!(poll, RestorePoll::Start);
    let plan = authority.checkpoint_work(&host, &key).unwrap().plan;
    let selection = CheckpointReceipt {
        disposition: prepared(&plan),
        plan,
    };
    if finished_first {
        authority
            .reconcile_restore_selection(&host, &selection, NOW)
            .unwrap();
        let (permit, _) = authority
            .checkpoint_restore_activation_dispatch(&host, &key, NOW)
            .unwrap();
        assert_eq!(permit.dispatch, dispatch);
    }
    let destroy = authority
        .accept_public_destroy(
            &key.owner,
            dispatch.carrier.session.clone(),
            &PublicDestroyRequest {
                window: key.window,
                sequence: 3.try_into().unwrap(),
                expected_version: dispatch.carrier.accepted_version,
            },
        )
        .unwrap();
    let terminal = cleaned_observation(&destroy);
    let Action::Restore { checkpoint, .. } = &dispatch.request.action else {
        unreachable!();
    };
    let proof = DispatchedRestoreTerminalReceipt {
        prepared: host_prepared,
        settlement: FencedRestoreTerminalReceipt {
            terminal: terminal.clone(),
            evidence: ContentDigest::from_sha256([51; 32]),
            reader: CheckpointMaterialReaderReleased {
                operation: key.clone(),
                node: host.clone(),
                checkpoint: checkpoint.as_str().try_into().unwrap(),
                manifest: dispatch.manifest,
                adoption: dispatch.adoption,
            },
        },
    };
    let settle = |authority: &SharedBusinessAuthority, proof: &DispatchedRestoreTerminalReceipt| {
        authority.confirm_checkpoint_dispatched_restore_exit(&host, &dispatch, proof, NOW)
    };
    let query = |authority: &SharedBusinessAuthority| {
        authority
            .query_checkpoint_operation(&key.owner, key.window, key.sequence, NOW)
            .unwrap()
    };
    let still_held = |authority: &SharedBusinessAuthority| {
        authority
            .checkpoint_work(&host, &key)
            .unwrap()
            .material_reader_held
    };
    assert_eq!(
        authority
            .checkpoint_dispatched_restore_exit(&host, &key)
            .unwrap(),
        None
    );
    assert_eq!(settle(&authority, &proof), Err(PortError::Conflict));
    assert!(still_held(&authority));

    authority
        .accept_lifecycle_terminal_observation(&terminal, NOW)
        .unwrap();
    assert_eq!(
        authority
            .checkpoint_dispatched_restore_exit(&host, &key)
            .unwrap(),
        Some(DispatchedRestoreExit {
            dispatch: dispatch.clone(),
            terminal,
            expected_prepared: finished_first.then(evidence),
        })
    );
    let before = query(&authority);
    assert_eq!(
        before.outcome,
        if finished_first {
            Outcome::Failed {
                reason: Failure::TargetEnded,
            }
        } else {
            Outcome::Reconciling {}
        }
    );
    let saved = authority
        .query_checkpoint(&key.owner, checkpoint, NOW)
        .unwrap();
    let mut wrong = proof.clone();
    let mut other_destroy = destroy;
    other_destroy.request.binding.key.sequence = 4.try_into().unwrap();
    wrong.settlement.terminal = cleaned_observation(&other_destroy);
    assert_eq!(settle(&authority, &wrong), Err(PortError::Conflict));
    wrong = proof.clone();
    wrong.settlement.reader.manifest = evidence();
    assert_eq!(settle(&authority, &wrong), Err(PortError::Conflict));
    let mut wrong_dispatch = dispatch.clone();
    wrong_dispatch.original_prepare = ContentDigest::from_sha256([54; 32]);
    assert_eq!(
        authority.confirm_checkpoint_dispatched_restore_exit(&host, &wrong_dispatch, &proof, NOW),
        Err(PortError::Conflict)
    );
    if finished_first {
        wrong = proof.clone();
        wrong.prepared = None;
        assert_eq!(settle(&authority, &wrong), Err(PortError::Conflict));
    }
    assert!(still_held(&authority));
    assert_eq!(query(&authority), before);

    settle(&authority, &proof).unwrap();
    let after = query(&authority);
    assert_eq!(
        after.outcome,
        Outcome::Failed {
            reason: Failure::TargetEnded
        }
    );
    if finished_first {
        assert_eq!(after, before);
    }
    assert!(!still_held(&authority));
    assert_eq!(
        authority
            .query_checkpoint(&key.owner, checkpoint, NOW)
            .unwrap(),
        saved
    );
    assert!(
        authority
            .query_checkpoint(&key.owner, checkpoint, saved.checkpoint_expires_at_ms)
            .is_err()
    );
    let limit = authority.snapshot().unwrap().required_block_bytes();
    drop(authority);
    let (ledger, _) = RedisLedger::open(
        engine::endpoint(proxy.address),
        Engine::config(limit),
        fixture.lease(),
    )
    .unwrap();
    let mut authority = SharedBusinessAuthority::new(CenterAuthority::attach(ledger).unwrap());
    assert_eq!(
        authority
            .checkpoint_dispatched_restore_exit(&host, &key)
            .unwrap(),
        None
    );
    let (revision, payload) = fixture.durable_block();
    settle(&authority, &proof).unwrap();
    let (replayed, same_payload) = fixture.durable_block();
    assert_eq!(
        replayed,
        revision + 1,
        "only the original authority reaffirm"
    );
    assert_eq!(same_payload, payload);

    wrong = proof;
    wrong.settlement.evidence = ContentDigest::from_sha256([55; 32]);
    assert_eq!(settle(&authority, &wrong), Err(PortError::Conflict));
    assert_eq!(query(&authority), after);
    assert!(
        authority
            .public_snapshot()
            .unwrap()
            .restored_routes
            .is_empty()
    );
}
