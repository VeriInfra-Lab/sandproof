use super::*;
use sandproof_center_service::checkpoint::{
    Allocation, CandidateEvidence, CheckpointLimits, CheckpointOwnerRetention, CheckpointReceipt,
    ForkPlacement, ForkRouteRegistration, HostDisposition, RecoverySelection, RestoreSourceRelease,
    WorkPosition,
};
use sandproof_controller_service::application::branching::{BranchBatchIdentity, BranchTarget};
use sandproof_protocol::{
    TenantId,
    checkpoint::{
        Action, CheckpointId, Failure, ForkSource, Outcome, Request, TargetExecution, TargetId,
        TargetPrecondition,
    },
    lifecycle::{ContentDigest, LifecycleOperation, OperationKey},
};

#[path = "checkpoint_fork.rs"]
mod fork;
#[path = "checkpoint_http.rs"]
mod http;
#[path = "checkpoint_save_cleanup.rs"]
mod save_cleanup;

const NOW: u64 = 20;

#[path = "checkpoint/history_retirement.rs"]
mod history_retirement;
#[path = "checkpoint/scope_authority.rs"]
mod scope_authority;
#[path = "checkpoint/whole_root_authority.rs"]
mod whole_root_authority;

fn digest(value: u8) -> ContentDigest {
    ContentDigest::from_sha256([value; 32])
}

fn running(
    fixture: &Engine,
    proxy: &reply_loss::ReplyLoss,
) -> (SharedBusinessAuthority, usize, TenantId, TargetPrecondition) {
    running_with_fanout(fixture, proxy, 2)
}

fn running_with_fanout(
    fixture: &Engine,
    proxy: &reply_loss::ReplyLoss,
    fanout: u16,
) -> (SharedBusinessAuthority, usize, TenantId, TargetPrecondition) {
    running_with_limits(fixture, proxy, fanout, 8)
}

fn running_with_limits(
    fixture: &Engine,
    proxy: &reply_loss::ReplyLoss,
    fanout: u16,
    max_operations: u16,
) -> (SharedBusinessAuthority, usize, TenantId, TargetPrecondition) {
    let (mut authority, limit) = checkpoint_authority(
        fixture,
        proxy,
        max_operations,
        fanout,
        &["8"],
        Vec::new(),
        true,
    );
    let owner = "8".try_into().unwrap();
    let expected = running_target(&mut authority, &owner);
    (authority, limit, owner, expected)
}

fn checkpoint_authority(
    fixture: &Engine,
    proxy: &reply_loss::ReplyLoss,
    max_operations: u16,
    fanout: u16,
    owners: &[&str],
    owner_retention: Vec<CheckpointOwnerRetention>,
    native_fanout: bool,
) -> (SharedBusinessAuthority, usize) {
    checkpoint_authority_sized(
        fixture,
        proxy,
        owners,
        owner_retention,
        native_fanout,
        CheckpointFixtureCapacity {
            max_operations,
            fanout,
            freeze_budget: 0,
        },
    )
}

#[derive(Clone, Copy)]
struct CheckpointFixtureCapacity {
    max_operations: u16,
    fanout: u16,
    freeze_budget: usize,
}

fn checkpoint_authority_sized(
    fixture: &Engine,
    proxy: &reply_loss::ReplyLoss,
    owners: &[&str],
    owner_retention: Vec<CheckpointOwnerRetention>,
    native_fanout: bool,
    capacity: CheckpointFixtureCapacity,
) -> (SharedBusinessAuthority, usize) {
    let mut state = envelope_with_owners(owners);
    state.metadata = state
        .metadata
        .with_checkpoint_owner_retention(
            CheckpointLimits {
                max_operations: capacity.max_operations,
                max_storage_bytes_per_owner: 100,
                max_executions_per_owner: capacity.fanout,
                default_retention_ms: 3000,
                max_retention_ms: 4000,
                result_retention_ms: 2000,
            },
            vec!["base-r1".try_into().unwrap()],
            owner_retention,
        )
        .unwrap();
    if native_fanout {
        state.metadata = state
            .metadata
            .with_branch_batches(
                sandproof_center_service::BranchBatchLimits {
                    max_batches: 4,
                    max_branches_per_vm: 4,
                    first_port: 31_000,
                },
                vec!["base-r1".try_into().unwrap()],
            )
            .unwrap();
    }
    let limit = state.required_block_bytes() + capacity.freeze_budget;
    let (ledger, _) = RedisLedger::initialize(
        engine::endpoint(proxy.address),
        Engine::config(limit),
        fixture.lease(),
        &state,
    )
    .unwrap();
    (
        SharedBusinessAuthority::new(CenterAuthority::attach(ledger).unwrap()),
        limit,
    )
}

fn running_target(authority: &mut SharedBusinessAuthority, owner: &TenantId) -> TargetPrecondition {
    let parameters = cached_base_parameters(authority);
    running_target_with_parameters(authority, owner, &parameters)
}

fn running_target_with_parameters(
    authority: &mut SharedBusinessAuthority,
    owner: &TenantId,
    parameters: &sandproof_protocol::lifecycle::CreateParameters,
) -> TargetPrecondition {
    let create = authority
        .create_current(owner, parameters, validation_policy(), 0)
        .unwrap();
    authority
        .accept_lifecycle_create_observation(&observed_ready(&create))
        .unwrap();
    let LifecycleOperation::Create {
        target_incarnation, ..
    } = create.request.operation
    else {
        panic!("expected Create intent");
    };
    let session = create.request.binding.session;
    let execution = TargetExecution {
        target: TargetId::Original {
            session: session.clone(),
        },
        session,
        incarnation: target_incarnation,
        generation: 1.try_into().unwrap(),
    };
    TargetPrecondition {
        execution,
        version: create.accepted_version,
    }
}

fn save(
    expected: &TargetPrecondition,
    sequence: u64,
    id: &str,
) -> (Request, Allocation, CheckpointId) {
    let checkpoint: CheckpointId = id.try_into().unwrap();
    (
        Request {
            protocol_version: sandproof_protocol::checkpoint::PROTOCOL_VERSION,
            window: 1.try_into().unwrap(),
            sequence: sequence.try_into().unwrap(),
            action: Action::Checkpoint {
                expected: expected.clone(),
                retention_ms: None,
            },
        },
        Allocation::Save {
            checkpoint: checkpoint.clone(),
            scope: "workspace".try_into().unwrap(),
            storage_bytes: 100,
        },
        checkpoint,
    )
}

fn operation(owner: &TenantId, request: &Request) -> OperationKey {
    OperationKey {
        deployment: engine::deployment(),
        owner: owner.clone(),
        window: request.window,
        sequence: request.sequence,
    }
}

#[test]
fn registered_owners_have_independent_checkpoint_retention() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let owner: TenantId = "8".try_into().unwrap();
    let other: TenantId = "9".try_into().unwrap();
    let (mut authority, _) = checkpoint_authority(
        &fixture,
        &proxy,
        8,
        2,
        &["8", "9"],
        vec![CheckpointOwnerRetention {
            owner: owner.clone(),
            default_retention_ms: 300,
            max_retention_ms: 500,
        }],
        true,
    );
    let expected = running_target(&mut authority, &owner);
    let other_target = running_target(&mut authority, &other);
    let (request, allocation, _) = save(&expected, 1, "owner-short");
    let (mut too_long, too_long_allocation, _) = save(&expected, 2, "owner-too-long");
    too_long.action = Action::Checkpoint {
        expected,
        retention_ms: std::num::NonZeroU64::new(501),
    };
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &too_long, too_long_allocation, NOW),
        Err(PortError::Invalid)
    );
    let first = authority
        .accept_checkpoint_operation(&owner, &request, allocation, NOW)
        .unwrap();
    let (other_request, other_allocation, _) = save(&other_target, 1, "owner-default");
    let second = authority
        .accept_checkpoint_operation(&other, &other_request, other_allocation, NOW)
        .unwrap();
    assert_eq!(
        authority
            .claim_checkpoint_dispatch(&first.operation)
            .unwrap()
            .checkpoint_expires_at_ms,
        Some(NOW + 300),
    );
    assert_eq!(
        authority
            .claim_checkpoint_dispatch(&second.operation)
            .unwrap()
            .checkpoint_expires_at_ms,
        Some(NOW + 3000),
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one original operation and its duplicate, stale and quota cases"
)]
fn original_key_replays_before_quota_and_only_exact_adoption_publishes() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, _, owner, expected) = running(&fixture, &proxy);
    let (request, plan, checkpoint) = save(&expected, 1, "save-b");
    let (second, other_plan, _) = save(&expected, 2, "save-c");
    let accepted = authority
        .accept_checkpoint_operation(&owner, &request, plan, NOW)
        .unwrap();
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &request, other_plan.clone(), NOW + 1),
        Ok(accepted.clone())
    );
    let mut rewritten = request.clone();
    rewritten.protocol_version += 1;
    let fresh_version = Request {
        sequence: 9.try_into().unwrap(),
        ..rewritten.clone()
    };
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &fresh_version, other_plan.clone(), NOW),
        Err(PortError::Invalid)
    );
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &rewritten, other_plan.clone(), NOW),
        Err(PortError::Conflict)
    );
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &second, other_plan.clone(), NOW),
        Err(PortError::QuotaExceeded)
    );
    assert_eq!(
        authority.query_checkpoint(&owner, &checkpoint, NOW),
        Err(PortError::NotFound)
    );
    let foreign = "9".try_into().unwrap();
    let query = |owner, time| {
        authority.query_checkpoint_operation(owner, request.window, request.sequence, time)
    };
    assert_eq!(query(&foreign, NOW), Err(PortError::NotFound));
    assert_eq!(query(&owner, NOW).unwrap().outcome, Outcome::Pending {});
    let plan = authority
        .claim_checkpoint_dispatch(&accepted.operation)
        .unwrap();
    assert_eq!(
        authority.claim_checkpoint_dispatch(&accepted.operation),
        Err(PortError::Conflict)
    );
    assert_eq!(query(&owner, NOW).unwrap().outcome, Outcome::Reconciling {});
    let receipt = CheckpointReceipt {
        plan,
        disposition: HostDisposition::Adopted {
            manifest: ContentDigest::from_sha256([7; 32]),
            adoption: ContentDigest::from_sha256([11; 32]),
            reserved_bytes: 100,
            physical_parents: Vec::new(),
        },
    };
    let mut exceeded = receipt.clone();
    let HostDisposition::Adopted { reserved_bytes, .. } = &mut exceeded.disposition else {
        unreachable!()
    };
    *reserved_bytes = 101;
    assert_eq!(
        authority.observe_checkpoint_operation(&receipt.plan.host, &exceeded, NOW),
        Err(PortError::Conflict)
    );
    let mut stale = receipt.clone();
    let Action::Checkpoint { expected, .. } = &mut stale.plan.request.action else {
        unreachable!()
    };
    expected.execution.generation = 2.try_into().unwrap();
    assert_eq!(
        authority.observe_checkpoint_operation(&receipt.plan.host, &stale, NOW),
        Err(PortError::Conflict)
    );
    assert_eq!(
        authority.observe_checkpoint_operation(&wire::node("host-other"), &receipt, NOW),
        Err(PortError::Conflict)
    );
    assert_eq!(
        authority.query_checkpoint(&owner, &checkpoint, NOW),
        Err(PortError::NotFound)
    );
    authority
        .observe_checkpoint_operation(&receipt.plan.host, &receipt, NOW)
        .unwrap();
    let original = query(&owner, NOW).unwrap();
    let revision = fixture.revision();
    authority
        .observe_checkpoint_operation(&receipt.plan.host, &receipt, NOW + 20)
        .unwrap();
    // Every call freshly confirms Redis, but the duplicate does not replace the outcome.
    assert_ne!(fixture.revision(), revision);
    assert_eq!(query(&owner, NOW + 20).unwrap(), original);
    let saved = authority
        .query_checkpoint(&owner, &checkpoint, NOW + 20)
        .unwrap();
    assert_eq!(saved.checkpoint, checkpoint);
    assert_eq!(
        authority.query_checkpoint(&foreign, &checkpoint, NOW),
        Err(PortError::NotFound)
    );
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &second, other_plan, NOW),
        Err(PortError::QuotaExceeded)
    );
    assert_eq!(
        query(&owner, original.result_expires_at_ms.unwrap()),
        Err(PortError::NotFound)
    );
    assert!(
        authority
            .query_checkpoint(&owner, &checkpoint, NOW + 2000)
            .is_ok()
    );
    assert_eq!(
        authority.query_checkpoint(&owner, &checkpoint, saved.checkpoint_expires_at_ms),
        Err(PortError::NotFound)
    );
}

#[test]
fn unconfirmed_accept_either_preserves_absence_or_replays_reserved_original() {
    for commit in [false, true] {
        let fixture = Engine::new();
        let proxy = reply_loss::ReplyLoss::new(fixture.address);
        let (mut authority, _, owner, expected) = running(&fixture, &proxy);
        let (request, proposal, _) = save(&expected, 1, "save-b");
        let key = operation(&owner, &request);
        let before = fixture.durable_block().1;
        if commit {
            proxy.lose_after(1);
        } else {
            proxy.refuse_after(1);
        }
        assert_eq!(
            authority.accept_checkpoint_operation(&owner, &request, proposal.clone(), NOW),
            Err(PortError::OutcomeUnknown)
        );
        assert_eq!(
            authority.claim_checkpoint_dispatch(&key),
            Err(PortError::OutcomeUnknown)
        );
        assert_eq!(
            authority.query_checkpoint_operation(&owner, request.window, request.sequence, NOW),
            Err(PortError::OutcomeUnknown)
        );
        assert_eq!(fixture.durable_block().1 != before, commit);
        if !commit {
            let _: () = redis::cmd("CONFIG")
                .arg("SET")
                .arg("maxmemory")
                .arg(engine::MEMORY)
                .query(&mut engine::connect(fixture.address))
                .unwrap();
        }
        authority.recover().unwrap();
        let recovered =
            authority.query_checkpoint_operation(&owner, request.window, request.sequence, NOW);
        if commit {
            assert_eq!(recovered.unwrap().outcome, Outcome::Pending {});
        } else {
            assert_eq!(recovered, Err(PortError::NotFound));
        }
        assert_eq!(
            authority
                .accept_checkpoint_operation(&owner, &request, proposal, NOW)
                .unwrap()
                .operation,
            key
        );
        authority.claim_checkpoint_dispatch(&key).unwrap();
        let (second, allocation, _) = save(&expected, 2, "save-c");
        assert_eq!(
            authority.accept_checkpoint_operation(&owner, &second, allocation, NOW),
            Err(PortError::QuotaExceeded)
        );
    }
}

#[test]
fn claimed_plan_survives_redis_and_authority_restart_without_redispatch() {
    use save_cleanup::{CleanupHost, FixedClock};
    use std::sync::Arc;

    let mut fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, limit, owner, expected) = running(&fixture, &proxy);
    let (request, proposal, _) = save(&expected, 1, "save-b");
    let operation = authority
        .accept_checkpoint_operation(&owner, &request, proposal, NOW)
        .unwrap()
        .operation;
    proxy.lose_after(1);
    assert_eq!(
        authority.claim_checkpoint_dispatch(&operation),
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(
        authority.checkpoint_reconciliation(&operation),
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
    let authority = SharedBusinessAuthority::new(CenterAuthority::attach(ledger).unwrap());
    let plan = authority.checkpoint_reconciliation(&operation).unwrap();
    assert_eq!(
        authority.claim_checkpoint_dispatch(&operation),
        Err(PortError::Conflict)
    );
    let (second, proposal, _) = save(&expected, 2, "save-c");
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &second, proposal.clone(), NOW),
        Err(PortError::QuotaExceeded)
    );
    let (_, app, _) = templates::application(&authority, false);
    let app = app.with_clock(Arc::new(FixedClock));
    let host = CleanupHost::observe_recovered_claim();
    app.drive_checkpoint_save(&operation, &host).unwrap();
    assert_eq!(
        authority.checkpoint_reconciliation(&operation),
        Ok(plan.clone())
    );
    assert_eq!(
        authority
            .query_checkpoint_operation(&owner, request.window, request.sequence, NOW)
            .unwrap()
            .outcome,
        Outcome::CleaningUp {}
    );
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &second, proposal.clone(), NOW),
        Err(PortError::QuotaExceeded)
    );
    host.complete_guest_cleanup();
    app.drive_checkpoint_save(&operation, &host).unwrap();
    assert_eq!(
        authority
            .query_checkpoint_operation(&owner, request.window, request.sequence, NOW)
            .unwrap()
            .outcome,
        Outcome::Failed {
            reason: Failure::CaptureFailed
        }
    );
    assert!(
        authority
            .accept_checkpoint_operation(&owner, &second, proposal, NOW)
            .is_ok()
    );
    let receipt = CheckpointReceipt {
        plan,
        disposition: HostDisposition::Adopted {
            manifest: ContentDigest::from_sha256([3; 32]),
            adoption: ContentDigest::from_sha256([11; 32]),
            reserved_bytes: 100,
            physical_parents: Vec::new(),
        },
    };
    assert_eq!(
        authority.observe_checkpoint_operation(&receipt.plan.host, &receipt, NOW),
        Err(PortError::Conflict)
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one uninterrupted real Redis fault history"
)]
fn restore_requires_reconfirmed_decision_before_activation_and_keeps_old_route_fenced() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, _, owner, expected) = running(&fixture, &proxy);
    let (request, proposal, checkpoint) = save(&expected, 1, "save-b");
    let save_key = authority
        .accept_checkpoint_operation(&owner, &request, proposal, NOW)
        .unwrap()
        .operation;
    let plan = authority.claim_checkpoint_dispatch(&save_key).unwrap();
    let host = plan.host.clone();
    authority
        .observe_checkpoint_operation(
            &host,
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

    let mut candidate = expected.execution.clone();
    candidate.generation = 2.try_into().unwrap();
    let restore = Request {
        sequence: 2.try_into().unwrap(),
        action: Action::Restore {
            expected: expected.clone(),
            checkpoint: checkpoint.clone(),
        },
        ..request.clone()
    };
    let allocation = Allocation::Restore {
        execution: candidate.clone(),
    };
    let operation = authority
        .accept_checkpoint_operation(&owner, &restore, allocation.clone(), NOW)
        .unwrap()
        .operation;
    let fences = authority.public_snapshot().unwrap().checkpoint_fences;
    assert_eq!(fences, vec![(owner.clone(), expected.execution.clone())]);
    assert!(
        authority
            .checkpoint_has_pending_readers(&owner, &checkpoint)
            .unwrap()
    );
    let plan = authority.claim_checkpoint_dispatch(&operation).unwrap();
    let candidates = vec![CandidateEvidence {
        execution: candidate,
        port: None,
        prepared: digest(14),
    }];
    let mut receipt = CheckpointReceipt {
        plan,
        disposition: HostDisposition::Activated {
            candidates: candidates.clone(),
            activation: digest(15),
        },
    };
    assert_eq!(
        authority.observe_checkpoint_operation(&host, &receipt, NOW),
        Err(PortError::Conflict)
    );

    // Deletion orders against new readers without releasing the existing pin.
    let delete = Request {
        sequence: 3.try_into().unwrap(),
        action: Action::Delete {
            checkpoint: checkpoint.clone(),
        },
        ..request.clone()
    };
    let deleted = authority
        .logically_delete_checkpoint(&owner, &delete, NOW)
        .unwrap();
    assert_eq!(
        authority.logically_delete_checkpoint(&owner, &delete, NOW + 1),
        Ok(deleted)
    );
    assert_eq!(
        authority.query_checkpoint(&owner, &checkpoint, NOW),
        Err(PortError::NotFound)
    );
    assert!(
        authority
            .checkpoint_has_pending_readers(&owner, &checkpoint)
            .unwrap()
    );
    let another_restore = Request {
        sequence: 4.try_into().unwrap(),
        ..restore.clone()
    };
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &another_restore, allocation, NOW),
        Err(PortError::NotFound)
    );

    assert_eq!(
        authority.checkpoint_restore_selection(&receipt.plan),
        Ok(RecoverySelection::Undecided)
    );
    receipt.disposition = HostDisposition::Prepared {
        candidates: candidates.clone(),
    };
    proxy.lose_after(1);
    assert_eq!(
        authority.observe_checkpoint_operation(&host, &receipt, NOW),
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(
        authority.checkpoint_activation_decision(&operation),
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(
        authority.query_checkpoint_operation(&owner, restore.window, restore.sequence, NOW),
        Err(PortError::OutcomeUnknown)
    );
    assert!(authority.public_snapshot().is_err());

    assert_eq!(
        authority.checkpoint_restore_selection(&receipt.plan),
        Err(PortError::OutcomeUnknown)
    );
    authority.recover().unwrap();
    assert_eq!(
        authority.checkpoint_restore_selection(&receipt.plan),
        Ok(RecoverySelection::UseReplacement)
    );
    assert_eq!(
        authority.checkpoint_activation_decision(&operation),
        Ok(receipt.plan.clone())
    );
    assert_eq!(
        authority
            .query_checkpoint_operation(&owner, restore.window, restore.sequence, NOW)
            .unwrap()
            .outcome,
        Outcome::Reconciling {}
    );
    let work = authority.checkpoint_work(&host, &operation).unwrap();
    assert_eq!(
        work.position,
        WorkPosition::Selected {
            candidates: candidates.clone()
        }
    );
    let mut changed = candidates.clone();
    changed[0].prepared = digest(99);
    receipt.disposition = HostDisposition::Activated {
        candidates: changed,
        activation: digest(15),
    };
    assert_eq!(
        authority.observe_checkpoint_operation(&host, &receipt, NOW),
        Err(PortError::Conflict)
    );
    receipt.disposition = HostDisposition::Activated {
        candidates,
        activation: digest(15),
    };
    authority
        .observe_checkpoint_operation(&host, &receipt, NOW)
        .unwrap();
    let finished = authority
        .query_checkpoint_operation(&owner, restore.window, restore.sequence, NOW)
        .unwrap();
    assert!(matches!(finished.outcome, Outcome::Ready { .. }));
    assert_eq!(
        authority.public_snapshot().unwrap().checkpoint_fences,
        fences
    );
    assert!(
        authority
            .checkpoint_has_pending_readers(&owner, &checkpoint)
            .unwrap()
    );
    assert_eq!(
        authority.begin_checkpoint_material_retirement(&owner, &checkpoint, NOW),
        Err(PortError::Conflict)
    );
    let source_release = RestoreSourceRelease {
        operation: operation.clone(),
        execution: expected.execution.clone(),
        evidence: digest(16),
    };
    authority
        .confirm_checkpoint_restore_source_release(&host, &source_release)
        .unwrap();
    assert!(
        !authority
            .checkpoint_work(&host, &operation)
            .unwrap()
            .restore_source_retirement_pending
    );
    let release = sandproof_controller_service::CheckpointMaterialReaderReleased {
        operation: operation.clone(),
        node: host.clone(),
        checkpoint: checkpoint.as_str().try_into().unwrap(),
        manifest: receipt.plan.input_manifest.unwrap(),
        adoption: digest(11),
    };
    authority
        .confirm_checkpoint_reader_release(&host, &release)
        .unwrap();
    assert!(
        !authority
            .checkpoint_has_pending_readers(&owner, &checkpoint)
            .unwrap()
    );
    assert!(
        authority
            .begin_checkpoint_material_retirement(&owner, &checkpoint, NOW)
            .is_ok()
    );
    receipt.disposition = HostDisposition::Cleaned {
        reason: Failure::RestoreFailed,
        evidence: digest(4),
    };
    assert_eq!(
        authority.observe_checkpoint_operation(&host, &receipt, NOW),
        Err(PortError::Conflict)
    );
}

#[test]
fn original_save_adoption_after_destroy_publishes_and_releases_history_pin() {
    use sandproof_protocol::lifecycle::PublicDestroyRequest;

    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, _, owner, expected) = running(&fixture, &proxy);
    let (request, allocation, checkpoint) = save(&expected, 1, "save-before-destroy");
    let accepted = authority
        .accept_checkpoint_operation(&owner, &request, allocation, NOW)
        .unwrap();
    let plan = authority
        .claim_checkpoint_dispatch(&accepted.operation)
        .unwrap();
    let destroy = authority
        .accept_public_destroy(
            &owner,
            expected.execution.session,
            &PublicDestroyRequest {
                window: request.window,
                sequence: 2.try_into().unwrap(),
                expected_version: expected.version,
            },
        )
        .unwrap();
    let terminal = cleaned_observation(&destroy);
    authority
        .accept_lifecycle_terminal_observation(&terminal, 25)
        .unwrap();
    authority
        .confirm_terminal(&ConfirmedLifecycleResult {
            result: terminal.clone(),
        })
        .unwrap();
    assert_eq!(
        authority.begin_close(&terminal, 200),
        Err(PortError::Conflict)
    );
    assert_eq!(
        authority.query_checkpoint(&owner, &checkpoint, 200),
        Err(PortError::NotFound)
    );

    let host = plan.host.clone();
    let receipt = CheckpointReceipt {
        plan,
        disposition: HostDisposition::Adopted {
            manifest: digest(7),
            adoption: digest(11),
            reserved_bytes: 100,
            physical_parents: Vec::new(),
        },
    };
    authority
        .observe_checkpoint_operation(&host, &receipt, 200)
        .unwrap();
    assert_eq!(
        authority
            .query_checkpoint(&owner, &checkpoint, 200)
            .unwrap()
            .checkpoint,
        checkpoint
    );
    authority.begin_close(&terminal, 200).unwrap();
    authority
        .apply_close_ack(
            &ClosedLifecycleWindow {
                retired_through: terminal.request.retention.window,
                terminal,
            },
            200,
        )
        .unwrap();
    assert!(authority.query_checkpoint(&owner, &checkpoint, 201).is_ok());
}

fn close_public_window(
    authority: &mut SharedBusinessAuthority,
    owner: &TenantId,
    window: sandproof_protocol::lifecycle::RequestWindowId,
) {
    use sandproof_protocol::lifecycle::{PublicCreateRequest, PublicDestroyRequest};

    let create = authority
        .accept_public_create(
            owner,
            &PublicCreateRequest {
                window,
                sequence: 10.try_into().unwrap(),
                parameters: cached_base_parameters(authority),
            },
            validation_policy(),
            || Ok(0),
        )
        .unwrap();
    let destroy = authority
        .accept_public_destroy(
            owner,
            create.request.binding.session,
            &PublicDestroyRequest {
                window,
                sequence: 11.try_into().unwrap(),
                expected_version: create.accepted_version,
            },
        )
        .unwrap();
    let terminal = cleaned_observation(&destroy);
    authority
        .accept_lifecycle_terminal_observation(&terminal, 25)
        .unwrap();
    authority
        .confirm_terminal(&ConfirmedLifecycleResult {
            result: terminal.clone(),
        })
        .unwrap();
    authority.begin_close(&terminal, 200).unwrap();
    authority
        .apply_close_ack(
            &ClosedLifecycleWindow {
                retired_through: terminal.request.retention.window,
                terminal,
            },
            200,
        )
        .unwrap();
}

#[test]
fn advanced_window_replays_original_but_cannot_reserve_another_checkpoint() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, _, owner, expected) = running(&fixture, &proxy);
    let (request, allocation, _) = save(&expected, 1, "save-b");
    let accepted = authority
        .accept_checkpoint_operation(&owner, &request, allocation.clone(), NOW)
        .unwrap();
    close_public_window(&mut authority, &owner, request.window);
    assert_eq!(
        authority
            .snapshot()
            .unwrap()
            .center
            .public_request_window(&owner)
            .unwrap()
            .unwrap()
            .get(),
        3
    );
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &request, allocation.clone(), 200),
        Ok(accepted)
    );
    let fresh = Request {
        sequence: 12.try_into().unwrap(),
        ..request
    };
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &fresh, allocation, 200),
        Err(PortError::Conflict)
    );
}

#[path = "checkpoint_restore.rs"]
mod restore_adapter;

fn adopt_small(
    authority: &SharedBusinessAuthority,
    owner: &TenantId,
    expected: &TargetPrecondition,
    sequence: u64,
    id: &str,
    parents: Vec<sandproof_center_service::checkpoint::MaterialParent>,
) -> CheckpointId {
    let (request, mut allocation, checkpoint) = save(expected, sequence, id);
    let Allocation::Save { storage_bytes, .. } = &mut allocation else {
        unreachable!()
    };
    *storage_bytes = 30;
    let operation = authority
        .accept_checkpoint_operation_with_parents(owner, &request, allocation, parents.clone(), NOW)
        .unwrap()
        .operation;
    let plan = authority.claim_checkpoint_dispatch(&operation).unwrap();
    authority
        .observe_checkpoint_operation(
            &plan.host,
            &CheckpointReceipt {
                plan: plan.clone(),
                disposition: HostDisposition::Adopted {
                    manifest: digest(10),
                    adoption: digest(11),
                    reserved_bytes: 30,
                    physical_parents: parents,
                },
            },
            NOW,
        )
        .unwrap();
    checkpoint
}

#[test]
fn public_delete_checks_existing_key_before_fresh_protocol_version() {
    use sandproof_protocol::checkpoint::{Acceptance, Completion};

    // Exercise the public Delete body and result from the line 1 fixture
    // against the real authority, using the original window/sequence pair.
    let examples: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../shared/protocol/tests/checkpoint_examples.json"
    ))
    .unwrap();
    let delete = &examples["cases"]["delete_checkpoint"];
    let request: Request = serde_json::from_value(delete[0]["request"]["body"].clone()).unwrap();
    let accepted: Acceptance =
        serde_json::from_value(delete[0]["response"]["body"].clone()).unwrap();
    let Action::Delete { checkpoint } = &request.action else {
        panic!("expected public Delete fixture");
    };
    let unsupported: Request = serde_json::from_value(
        examples["cases"]["unsupported_version"][0]["request"]["body"].clone(),
    )
    .unwrap();
    assert_eq!(
        examples["cases"]["unsupported_version"][0]["response"]["status"],
        400
    );

    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, _, owner, expected) = running(&fixture, &proxy);
    adopt_small(
        &authority,
        &owner,
        &expected,
        1,
        checkpoint.as_str(),
        vec![],
    );
    let query =
        || authority.query_checkpoint_operation(&owner, request.window, request.sequence, NOW);
    let wrong_version = Request {
        protocol_version: unsupported.protocol_version,
        ..request.clone()
    };
    assert_eq!(
        authority.logically_delete_checkpoint(&owner, &wrong_version, NOW),
        Err(PortError::Invalid)
    );
    assert_eq!(query(), Err(PortError::NotFound));
    assert!(authority.query_checkpoint(&owner, checkpoint, NOW).is_ok());

    let original = authority
        .logically_delete_checkpoint(&owner, &request, NOW)
        .unwrap();
    assert_eq!(original.operation, operation(&owner, &request));
    assert_eq!(original.operation.window, accepted.operation.window);
    assert_eq!(original.operation.sequence, accepted.operation.sequence);
    assert_eq!(
        query().unwrap().outcome,
        Outcome::Ready {
            completion: Completion::Deleted {
                checkpoint: checkpoint.clone(),
            }
        }
    );
    let changed_checkpoint = Request {
        action: Action::Delete {
            checkpoint: "unrelated".try_into().unwrap(),
        },
        ..request.clone()
    };
    for changed in [&wrong_version, &changed_checkpoint] {
        assert_eq!(
            authority.logically_delete_checkpoint(&owner, changed, NOW),
            Err(PortError::Conflict)
        );
    }
    assert_eq!(
        authority.logically_delete_checkpoint(&owner, &request, NOW + 1),
        Ok(original)
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one uninterrupted Redis history with exact receipts"
)]
fn retirement_preserves_physical_chain_and_releases_only_confirmed_storage() {
    use sandproof_center_service::checkpoint::{
        MaterialKind, MaterialParent, MaterialRetirementReceipt,
    };

    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, _, owner, expected) = running(&fixture, &proxy);
    let a = adopt_small(&authority, &owner, &expected, 1, "save-a", vec![]);
    let b = adopt_small(
        &authority,
        &owner,
        &expected,
        2,
        "save-b",
        vec![MaterialParent {
            checkpoint: a.clone(),
            adoption: digest(11),
            kind: MaterialKind::ProcessImage,
        }],
    );
    let c = adopt_small(
        &authority,
        &owner,
        &expected,
        3,
        "save-c",
        vec![MaterialParent {
            checkpoint: b.clone(),
            adoption: digest(11),
            kind: MaterialKind::FileLayer,
        }],
    );
    let (request, proposal, _) = save(&expected, 4, "save-d");
    let expired = NOW + 3000;
    authority
        .refresh_node(&wire::node("host-a"), expired + 1000, resources(2))
        .unwrap();
    let (c_request, _, _) = save(&expected, 3, c.as_str());
    assert_eq!(
        authority.pending_checkpoint_material_retirements(expired),
        Ok(vec![operation(&owner, &c_request)])
    );
    assert_eq!(
        authority.begin_checkpoint_material_retirement(&owner, &a, expired),
        Err(PortError::Conflict)
    );
    assert_eq!(
        authority.begin_checkpoint_material_retirement(&owner, &b, expired),
        Err(PortError::Conflict)
    );
    let permit = authority
        .begin_checkpoint_material_retirement(&owner, &c, expired)
        .unwrap();
    assert_eq!(
        authority.begin_checkpoint_material_retirement(&owner, &b, expired),
        Err(PortError::Conflict)
    );
    let mut wrong = MaterialRetirementReceipt {
        retirement: permit.clone(),
        released_bytes: 30,
    };
    wrong.released_bytes = 29;
    assert_eq!(
        authority.confirm_checkpoint_material_retirement(&permit.host, &wrong),
        Err(PortError::Conflict)
    );
    wrong.released_bytes = 30;
    wrong.retirement.adoption = digest(99);
    assert_eq!(
        authority.confirm_checkpoint_material_retirement(&permit.host, &wrong),
        Err(PortError::Conflict)
    );
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &request, proposal, expired),
        Err(PortError::QuotaExceeded)
    );
    let receipt = MaterialRetirementReceipt {
        retirement: permit.clone(),
        released_bytes: 30,
    };
    proxy.lose_after(1);
    assert_eq!(
        authority.confirm_checkpoint_material_retirement(&permit.host, &receipt),
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(
        authority.begin_checkpoint_material_retirement(&owner, &b, expired),
        Err(PortError::OutcomeUnknown)
    );
    authority.recover().unwrap();
    assert_eq!(
        authority
            .checkpoint_work(&permit.host, &permit.saving_operation)
            .unwrap()
            .material_retirement
            .unwrap()
            .evidence,
        Some(receipt.digest().unwrap())
    );
    authority
        .confirm_checkpoint_material_retirement(&permit.host, &receipt)
        .unwrap();
    let b_permit = authority
        .begin_checkpoint_material_retirement(&owner, &b, expired)
        .unwrap();
    authority
        .confirm_checkpoint_material_retirement(
            &b_permit.host,
            &MaterialRetirementReceipt {
                retirement: b_permit.clone(),
                released_bytes: 30,
            },
        )
        .unwrap();
    assert!(
        authority
            .begin_checkpoint_material_retirement(&owner, &a, expired)
            .is_ok()
    );
    let (_, mut proposal, _) = save(&expected, 4, "save-d");
    let Allocation::Save { storage_bytes, .. } = &mut proposal else {
        unreachable!()
    };
    *storage_bytes = 70;
    assert!(
        authority
            .accept_checkpoint_operation(&owner, &request, proposal, expired)
            .is_ok()
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one uninterrupted Redis history with exact receipts"
)]
fn fork_evidence_requires_all_ordered_candidates_and_the_actual_carrier() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, _, owner, expected) = running(&fixture, &proxy);
    let (save_request, _, _) = save(&expected, 1, "save-a");
    let request = Request {
        action: Action::Fork {
            source: ForkSource::Target {
                expected: expected.clone(),
            },
            count: 2.try_into().unwrap(),
        },
        ..save_request
    };
    let branch: sandproof_protocol::SandboxId = "branch-test-0".try_into().unwrap();
    let execution = TargetExecution {
        target: TargetId::Branch {
            branch: branch.clone(),
        },
        ..expected.execution.clone()
    };
    let second: sandproof_protocol::SandboxId = "branch-test-1".try_into().unwrap();
    let second_execution = TargetExecution {
        target: TargetId::Branch {
            branch: second.clone(),
        },
        ..expected.execution.clone()
    };
    let placement = ForkPlacement {
        batch: BranchBatchIdentity {
            parent: expected.execution.session.clone(),
            incarnation: expected.execution.incarnation,
            checkpoint: "source".try_into().unwrap(),
            batch: "test".try_into().unwrap(),
        },
        version: expected.version,
        targets: vec![
            BranchTarget {
                sandbox: branch,
                port: 31_000.try_into().unwrap(),
            },
            BranchTarget {
                sandbox: second,
                port: 31_001.try_into().unwrap(),
            },
        ],
        branches: vec![execution.clone(), second_execution.clone()],
    };
    let mut wrong = placement.clone();
    wrong.version += 1;
    assert_eq!(
        authority.accept_checkpoint_operation(
            &owner,
            &request,
            Allocation::Fork { placement: wrong },
            NOW
        ),
        Err(PortError::Conflict)
    );
    let key = authority
        .accept_checkpoint_operation(
            &owner,
            &request,
            Allocation::Fork {
                placement: placement.clone(),
            },
            NOW,
        )
        .unwrap()
        .operation;
    assert_eq!(
        authority
            .accept_checkpoint_operation(
                &owner,
                &request,
                Allocation::Fork {
                    placement: placement.clone()
                },
                NOW + 1,
            )
            .unwrap()
            .operation,
        key
    );
    let plan = authority.claim_checkpoint_dispatch(&key).unwrap();
    let mut receipt = CheckpointReceipt {
        plan,
        disposition: HostDisposition::Prepared { candidates: vec![] },
    };
    let host = receipt.plan.host.clone();
    assert_eq!(
        authority.observe_checkpoint_operation(&host, &receipt, NOW),
        Err(PortError::Conflict)
    );
    let candidates = vec![
        CandidateEvidence {
            execution,
            port: Some(placement.targets[0].port),
            prepared: digest(8),
        },
        CandidateEvidence {
            execution: second_execution,
            port: Some(placement.targets[1].port),
            prepared: digest(9),
        },
    ];
    let mut reversed = candidates.clone();
    reversed.reverse();
    receipt.disposition = HostDisposition::Prepared {
        candidates: reversed,
    };
    assert_eq!(
        authority.observe_checkpoint_operation(&host, &receipt, NOW),
        Err(PortError::Conflict)
    );
    receipt.disposition = HostDisposition::Prepared {
        candidates: candidates.clone(),
    };
    authority
        .observe_checkpoint_operation(&host, &receipt, NOW)
        .unwrap();
    assert_eq!(
        authority.checkpoint_fork_placement(&host, &key, NOW),
        Err(PortError::NotFound)
    );
    receipt.disposition = HostDisposition::Activated {
        candidates: candidates.clone(),
        activation: digest(9),
    };
    assert_eq!(
        authority.observe_checkpoint_operation(&host, &receipt, NOW),
        Err(PortError::Conflict)
    );
    let routes = candidates
        .into_iter()
        .enumerate()
        .map(|(index, candidate)| ForkRouteRegistration {
            candidate,
            registration: digest(10 + u8::try_from(index).unwrap()),
        })
        .collect::<Vec<_>>();
    let mut wrong_generation = routes.clone();
    wrong_generation[0].candidate.execution.generation = 2.try_into().unwrap();
    receipt.disposition = HostDisposition::ForkRouted {
        routes: wrong_generation,
    };
    assert_eq!(
        authority.observe_checkpoint_operation(&host, &receipt, NOW),
        Err(PortError::Conflict)
    );
    assert_eq!(
        authority.checkpoint_fork_routes(&host, &key, NOW),
        Err(PortError::NotFound)
    );
    receipt.disposition = HostDisposition::ForkRouted {
        routes: routes.clone(),
    };
    proxy.lose_after(1);
    assert_eq!(
        authority.observe_checkpoint_operation(&host, &receipt, NOW),
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(
        authority.checkpoint_fork_routes(&host, &key, NOW),
        Err(PortError::OutcomeUnknown)
    );
    authority.recover().unwrap();
    authority
        .observe_checkpoint_operation(&host, &receipt, NOW + 1)
        .unwrap();
    assert_eq!(
        authority.checkpoint_fork_routes(&host, &key, NOW + 1),
        Ok((placement.clone(), routes))
    );
    assert_eq!(
        authority.checkpoint_fork_placement(&host, &key, NOW),
        Ok(placement)
    );
    assert_eq!(
        authority.checkpoint_fork_placement(&wire::node("other"), &key, NOW),
        Err(PortError::NotFound)
    );
}

struct JournalRetirement<'a> {
    journal: std::cell::RefCell<&'a mut sandproof_controller_service::ControllerJournal>,
    root: &'a std::path::Path,
    node: sandproof_protocol::internal::NodeIdentity,
    lose_next_receipt: std::cell::Cell<bool>,
    calls: std::cell::Cell<usize>,
}

impl sandproof_center_service::checkpoint::CheckpointRetirementHost for JournalRetirement<'_> {
    fn retire_material(
        &self,
        permit: &sandproof_center_service::checkpoint::MaterialRetirement,
    ) -> Result<
        Option<(
            sandproof_protocol::internal::NodeIdentity,
            sandproof_center_service::checkpoint::MaterialRetirementReceipt,
        )>,
        PortError,
    > {
        self.calls.set(self.calls.get() + 1);
        let receipt = self
            .journal
            .borrow_mut()
            .retire_checkpoint_materials(self.root, permit, i64::try_from(NOW).unwrap())
            .unwrap();
        if receipt.is_some() && self.lose_next_receipt.replace(false) {
            return Err(PortError::OutcomeUnknown);
        }
        Ok(receipt.map(|receipt| (self.node.clone(), receipt)))
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one Redis, SQLite and physical retirement history"
)]
fn original_host_retirement_receipt_survives_reply_loss_and_settles_center_upper_bound() {
    use sandproof_center_service::checkpoint::MaterialRetirementProgress;
    use sandproof_controller_service::{
        CheckpointMaterialBinding, CheckpointMaterialFile, CheckpointMaterialKind,
        CheckpointMaterialSource, CheckpointMaterialTarget, CheckpointMaterialWork,
        HostCheckpointMaterialLimits, HostCheckpointMaterialPlan,
        HostCheckpointMaterialReservation,
    };
    use std::{
        cell::{Cell, RefCell},
        io::Read,
        os::unix::fs::DirBuilderExt,
    };

    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, _, owner, expected) = running(&fixture, &proxy);
    let (request, proposal, checkpoint) = save(&expected, 1, "save-host");
    let operation = authority
        .accept_checkpoint_operation(&owner, &request, proposal, NOW)
        .unwrap()
        .operation;
    let original = authority.claim_checkpoint_dispatch(&operation).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let database = root.join("host.db");
    let material = root.join("materials");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&material)
        .unwrap();
    let mut journal = local::open_complete(&database, "0123456789abcdef").unwrap();
    journal
        .configure_checkpoint_materials(
            &material,
            HostCheckpointMaterialLimits {
                max_checkpoints: 2,
                max_bytes: 1024,
            },
        )
        .unwrap();
    let image = b"process".as_slice();
    let layer = b"layer".as_slice();
    let host_plan = HostCheckpointMaterialPlan {
        operation: operation.clone(),
        accepted_request: serde_json::to_vec(&request).unwrap(),
        checkpoint: checkpoint.as_str().try_into().unwrap(),
        source: CheckpointMaterialSource {
            node: original.host.clone(),
            session: expected.execution.session.clone(),
            target: CheckpointMaterialTarget::Root,
            incarnation: expected.execution.incarnation,
            generation: expected.execution.generation,
            capture: 1.try_into().unwrap(),
            writer: "capture-worker".try_into().unwrap(),
        },
        template_revision: original.template_revision.clone(),
        template: digest(1),
        scope: "workspace".try_into().unwrap(),
        tool: digest(2),
        whole_root_material: None,
        logical_parent: None,
        physical_parents: vec![],
        files: [
            ("image", CheckpointMaterialKind::ProcessImage, image),
            ("layer", CheckpointMaterialKind::FileLayer, layer),
        ]
        .into_iter()
        .map(|(name, kind, bytes)| CheckpointMaterialFile {
            name: name.try_into().unwrap(),
            kind,
            bytes: u64::try_from(bytes.len()).unwrap().try_into().unwrap(),
            sha256: ContentDigest::from_sha256(
                ring::digest::digest(&ring::digest::SHA256, bytes)
                    .as_ref()
                    .try_into()
                    .unwrap(),
            ),
        })
        .collect(),
    };
    assert_eq!(
        journal
            .reserve_checkpoint_materials(&material, &host_plan)
            .unwrap(),
        HostCheckpointMaterialReservation::Accepted
    );
    let mut image_input = image;
    let mut layer_input = layer;
    let mut bytes: [&mut dyn Read; 2] = [&mut image_input, &mut layer_input];
    journal
        .stage_checkpoint_materials(&material, &host_plan, &mut bytes)
        .unwrap();
    let adopted = journal
        .adopt_checkpoint_materials(&material, &host_plan)
        .unwrap();
    let adoption = adopted.digest().unwrap();
    let host = adopted.source.node;
    authority
        .observe_checkpoint_operation(
            &host,
            &CheckpointReceipt {
                plan: original,
                disposition: HostDisposition::Adopted {
                    manifest: adopted.manifest_sha256,
                    adoption,
                    reserved_bytes: adopted.reserved_bytes,
                    physical_parents: vec![],
                },
            },
            NOW,
        )
        .unwrap();

    let fork = Request {
        sequence: 2.try_into().unwrap(),
        action: Action::Fork {
            source: ForkSource::Checkpoint {
                checkpoint: checkpoint.clone(),
            },
            count: 1.try_into().unwrap(),
        },
        ..request.clone()
    };
    let sandbox: sandproof_protocol::SandboxId = "branch-historical-0".try_into().unwrap();
    let target = BranchTarget {
        sandbox: sandbox.clone(),
        port: 31_001.try_into().unwrap(),
    };
    let execution = TargetExecution {
        target: TargetId::Branch { branch: sandbox },
        ..expected.execution.clone()
    };
    let placement = ForkPlacement {
        batch: BranchBatchIdentity {
            parent: execution.session.clone(),
            incarnation: execution.incarnation,
            checkpoint: host_plan.checkpoint.clone(),
            batch: "historical".try_into().unwrap(),
        },
        version: expected.version,
        targets: vec![target.clone()],
        branches: vec![execution.clone()],
    };
    let fork_key = authority
        .accept_checkpoint_operation(&owner, &fork, Allocation::Fork { placement }, NOW)
        .unwrap()
        .operation;
    let mut fork_receipt = CheckpointReceipt {
        plan: authority.claim_checkpoint_dispatch(&fork_key).unwrap(),
        disposition: HostDisposition::Prepared {
            candidates: vec![CandidateEvidence {
                execution: execution.clone(),
                port: Some(target.port),
                prepared: digest(20),
            }],
        },
    };
    authority
        .observe_checkpoint_operation(&host, &fork_receipt, NOW)
        .unwrap();
    let Allocation::Fork { placement } = &fork_receipt.plan.allocation else {
        panic!("original Fork placement required");
    };
    let state = authority.snapshot().unwrap();
    let carrier = state
        .center
        .lifecycle_session(&owner, &placement.batch.parent)
        .unwrap();
    let current = carrier.operations().last().unwrap().intent();
    let LifecycleOperation::Create {
        target_incarnation, ..
    } = current.request.operation
    else {
        panic!("running fixture uses the original Create carrier");
    };
    assert_eq!(current.accepted_version, placement.version);
    assert_eq!(target_incarnation, placement.batch.incarnation);
    assert_eq!(current.request.binding.node, fork_receipt.plan.host);
    let destination = sandproof_protocol::lifecycle::LifecycleAccessIdentity {
        protocol_version: current.request.binding.protocol_version,
        center: current.center.clone(),
        node: current.request.binding.node.clone(),
        session: current.request.binding.session.clone(),
        operation: current.request.binding.key.clone(),
        accepted_version: current.accepted_version,
        incarnation: target_incarnation,
    };
    let reader = CheckpointMaterialWork {
        operation: fork_key.clone(),
        node: host.clone(),
        destination: Some(destination),
        material: CheckpointMaterialBinding {
            checkpoint: host_plan.checkpoint.clone(),
            manifest: adopted.manifest_sha256,
            adoption,
        },
    };
    journal
        .with_checkpoint_reader(&material, &reader, |_| Ok(()))
        .unwrap();
    let delete = Request {
        sequence: 3.try_into().unwrap(),
        action: Action::Delete {
            checkpoint: checkpoint.clone(),
        },
        ..request
    };
    authority
        .logically_delete_checkpoint(&owner, &delete, NOW)
        .unwrap();
    assert_eq!(
        authority.begin_checkpoint_material_retirement(&owner, &checkpoint, NOW),
        Err(PortError::Conflict)
    );
    assert!(
        authority
            .pending_checkpoint_material_retirements(NOW)
            .unwrap()
            .is_empty()
    );
    let released = journal
        .finish_checkpoint_reader(&material, &reader)
        .unwrap();
    assert!(
        authority
            .checkpoint_work(&host, &fork_key)
            .unwrap()
            .material_reader_held
    );
    assert_eq!(
        authority.confirm_checkpoint_reader_release(&host, &released),
        Err(PortError::Conflict)
    );
    fork_receipt.disposition = HostDisposition::ForkRouted {
        routes: vec![ForkRouteRegistration {
            candidate: CandidateEvidence {
                execution,
                port: Some(target.port),
                prepared: digest(20),
            },
            registration: digest(21),
        }],
    };
    authority
        .observe_checkpoint_operation(&host, &fork_receipt, NOW)
        .unwrap();
    let mut wrong_manifest = released.clone();
    wrong_manifest.manifest = digest(99);
    assert_eq!(
        authority.confirm_checkpoint_reader_release(&host, &wrong_manifest),
        Err(PortError::Conflict)
    );
    assert!(
        authority
            .checkpoint_work(&host, &fork_key)
            .unwrap()
            .material_reader_held
    );
    authority
        .confirm_checkpoint_reader_release(&host, &released)
        .unwrap();
    assert!(
        !authority
            .checkpoint_work(&host, &fork_key)
            .unwrap()
            .material_reader_held
    );
    let ready = vec![operation.clone()];
    assert_eq!(
        authority
            .pending_checkpoint_material_retirements(NOW)
            .unwrap(),
        ready
    );
    {
        let adapter = JournalRetirement {
            journal: RefCell::new(&mut journal),
            root: &material,
            node: host.clone(),
            lose_next_receipt: Cell::new(true),
            calls: Cell::new(0),
        };
        assert_eq!(
            authority.drive_checkpoint_material_retirement_for_save(&operation, NOW, &adapter),
            Err(PortError::OutcomeUnknown)
        );
    }
    assert_eq!(
        authority
            .pending_checkpoint_material_retirements(NOW)
            .unwrap(),
        ready
    );
    assert_eq!(std::fs::read_dir(&material).unwrap().count(), 0);
    let (next, proposal, _) = save(&expected, 4, "next");
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &next, proposal.clone(), NOW),
        Err(PortError::QuotaExceeded)
    );
    drop(journal);
    let mut reopened = local::open_complete(&database, "0123456789abcdef").unwrap();
    let adapter = JournalRetirement {
        journal: RefCell::new(&mut reopened),
        root: &material,
        node: host,
        lose_next_receipt: Cell::new(false),
        calls: Cell::new(0),
    };
    assert_eq!(
        authority.reconcile_checkpoint_material_retirement(&operation, &adapter),
        Ok(MaterialRetirementProgress::Settled)
    );
    assert_eq!(
        authority.reconcile_checkpoint_material_retirement(&operation, &adapter),
        Ok(MaterialRetirementProgress::Settled)
    );
    let late = adapter
        .journal
        .borrow_mut()
        .finish_checkpoint_reader(&material, &reader)
        .unwrap();
    assert_eq!(late, released);
    authority
        .confirm_checkpoint_reader_release(&adapter.node, &late)
        .unwrap();
    let mut foreign = late;
    foreign.operation = operation.clone();
    assert_eq!(
        authority.confirm_checkpoint_reader_release(&adapter.node, &foreign),
        Err(PortError::Conflict)
    );
    assert!(
        authority
            .pending_checkpoint_material_retirements(NOW)
            .unwrap()
            .is_empty()
    );
    assert_eq!(adapter.calls.get(), 1);
    assert!(
        authority
            .accept_checkpoint_operation(&owner, &next, proposal, NOW)
            .is_ok()
    );
}
