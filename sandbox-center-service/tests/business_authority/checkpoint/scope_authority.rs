use super::*;
use sandproof_center_service::checkpoint::CheckpointPlan;

const LEGACY: &str = "training-workspace";
const WHOLE_ROOT: &str = "training-whole-root-v1";

fn scoped_save(
    expected: &TargetPrecondition,
    sequence: u64,
    scope: &str,
    id: &str,
) -> (Request, Allocation, CheckpointId) {
    let (request, mut proposal, checkpoint) = save(expected, sequence, id);
    let Allocation::Save {
        scope: proposed, ..
    } = &mut proposal
    else {
        unreachable!();
    };
    *proposed = scope.try_into().unwrap();
    (request, proposal, checkpoint)
}

fn adopted(plan: CheckpointPlan) -> CheckpointReceipt {
    CheckpointReceipt {
        plan,
        disposition: HostDisposition::Adopted {
            manifest: digest(5),
            adoption: digest(11),
            reserved_bytes: 100,
            physical_parents: Vec::new(),
        },
    }
}

fn attach_with_legacy_scope(
    fixture: &Engine,
    proxy: &reply_loss::ReplyLoss,
    limit: usize,
) -> SharedBusinessAuthority {
    let (ledger, _) = RedisLedger::open(
        engine::endpoint(proxy.address),
        Engine::config(limit),
        fixture.lease(),
    )
    .unwrap();
    let mut original =
        CenterAuthority::<BusinessEnvelope<RegistryMetadata>>::attach(ledger).unwrap();
    original
        .decide(|old| {
            let mut stored = serde_json::to_value(old).unwrap();
            stored["metadata"]["checkpoints"]["records"][0]["plan"]["allocation"]["scope"] =
                WHOLE_ROOT.into();
            Ok((serde_json::from_value(stored).unwrap(), ()))
        })
        .unwrap();
    SharedBusinessAuthority::new(original)
}

#[test]
fn legacy_receipt_cannot_publish_an_old_claim_or_admit_a_new_one_as_whole_root() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, limit, owner, expected) = running(&fixture, &proxy);
    let (request, legacy, checkpoint) = scoped_save(&expected, 1, LEGACY, "scope-test");
    for scope in [WHOLE_ROOT, "whole-root-v1", "whole-root"] {
        let (_, unverified, _) = scoped_save(&expected, 1, scope, "scope-test");
        assert_eq!(
            authority.accept_checkpoint_operation(&owner, &request, unverified, NOW),
            Err(PortError::Conflict)
        );
    }
    assert_eq!(
        authority.query_checkpoint_operation(&owner, request.window, request.sequence, NOW),
        Err(PortError::NotFound)
    );

    // Reproduce a pending row written by the previous implementation, which
    // accepted an arbitrary protected scope. Use the real Redis CAS and reopen.
    let accepted = authority
        .accept_checkpoint_operation(&owner, &request, legacy, NOW)
        .unwrap();
    authority
        .claim_checkpoint_dispatch(&accepted.operation)
        .unwrap();
    drop(authority);
    let authority = attach_with_legacy_scope(&fixture, &proxy, limit);
    let plan = authority
        .checkpoint_reconciliation(&accepted.operation)
        .unwrap();
    assert!(
        matches!(&plan.allocation, Allocation::Save { scope, .. } if scope.as_str() == WHOLE_ROOT)
    );
    let receipt = adopted(plan);
    assert_eq!(
        authority.observe_checkpoint_operation(&receipt.plan.host, &receipt, NOW),
        Err(PortError::Conflict)
    );
    assert_eq!(
        authority.query_checkpoint(&owner, &checkpoint, NOW),
        Err(PortError::NotFound)
    );
    assert_eq!(
        authority
            .query_checkpoint_operation(&owner, request.window, request.sequence, NOW)
            .unwrap()
            .outcome,
        Outcome::Reconciling {}
    );
    let (next, proposal, _) = scoped_save(&expected, 2, LEGACY, "next");
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &next, proposal, NOW),
        Err(PortError::QuotaExceeded)
    );
}

#[test]
fn unverified_old_save_cannot_claim_its_initial_dispatch() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, limit, owner, expected) = running(&fixture, &proxy);
    let (request, legacy, _) = scoped_save(&expected, 1, LEGACY, "old-unclaimed");
    let accepted = authority
        .accept_checkpoint_operation(&owner, &request, legacy, NOW)
        .unwrap();
    drop(authority);

    let authority = attach_with_legacy_scope(&fixture, &proxy, limit);
    assert_eq!(
        authority
            .claim_checkpoint_dispatch(&accepted.operation)
            .unwrap_err(),
        PortError::Conflict
    );
    assert_eq!(
        authority
            .checkpoint_reconciliation(&accepted.operation)
            .unwrap_err(),
        PortError::NotFound
    );
}

#[test]
fn old_unverified_adoption_is_not_a_whole_root_public_result() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, limit, owner, expected) = running(&fixture, &proxy);
    let (request, allocation, checkpoint) = scoped_save(&expected, 1, LEGACY, "old-published");
    let accepted = authority
        .accept_checkpoint_operation(&owner, &request, allocation, NOW)
        .unwrap();
    let plan = authority
        .claim_checkpoint_dispatch(&accepted.operation)
        .unwrap();
    let receipt = adopted(plan);
    authority
        .observe_checkpoint_operation(&receipt.plan.host, &receipt, NOW)
        .unwrap();
    drop(authority);

    let authority = attach_with_legacy_scope(&fixture, &proxy, limit);
    assert_eq!(
        authority.query_checkpoint(&owner, &checkpoint, NOW),
        Err(PortError::NotFound)
    );
    assert_eq!(
        authority.query_checkpoint_page(&owner, None, 10, NOW),
        Ok(Vec::new())
    );
    assert_eq!(
        authority
            .query_checkpoint_operation(&owner, request.window, request.sequence, NOW)
            .unwrap()
            .outcome,
        Outcome::Reconciling {}
    );
}

fn assert_foreign_save_identity_rejected(
    authority: &SharedBusinessAuthority,
    receipt: &CheckpointReceipt,
) {
    let mut wrong = receipt.clone();
    wrong.plan.template_revision = "other-r2".try_into().unwrap();
    assert_eq!(
        authority.observe_checkpoint_operation(&wrong.plan.host, &wrong, NOW),
        Err(PortError::Conflict)
    );
    wrong = receipt.clone();
    let Action::Checkpoint {
        expected: wrong_target,
        ..
    } = &mut wrong.plan.request.action
    else {
        unreachable!();
    };
    wrong_target.execution.generation = 2.try_into().unwrap();
    assert_eq!(
        authority.observe_checkpoint_operation(&wrong.plan.host, &wrong, NOW),
        Err(PortError::Conflict)
    );
}

#[test]
fn lost_save_confirmation_and_upgrade_keep_the_original_workspace_restore_identity() {
    use sandproof_protocol::checkpoint::Completion;
    let mut fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, limit, owner, expected) = running(&fixture, &proxy);
    let (request, proposal, checkpoint) = scoped_save(&expected, 1, LEGACY, "workspace-b");
    let accepted = authority
        .accept_checkpoint_operation(&owner, &request, proposal, NOW)
        .unwrap();
    let plan = authority
        .claim_checkpoint_dispatch(&accepted.operation)
        .unwrap();
    let receipt = adopted(plan);
    assert_foreign_save_identity_rejected(&authority, &receipt);
    proxy.lose_after(1);
    assert_eq!(
        authority.observe_checkpoint_operation(&receipt.plan.host, &receipt, NOW),
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(
        authority.query_checkpoint(&owner, &checkpoint, NOW),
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

    let (_, changed_default, _) = scoped_save(&expected, 1, WHOLE_ROOT, "workspace-b");
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &request, changed_default, NOW),
        Ok(accepted)
    );
    let saved = authority
        .query_checkpoint(&owner, &checkpoint, NOW)
        .unwrap();
    assert_eq!(saved.scope.as_str(), LEGACY);
    assert_eq!(saved.template_revision.as_str(), "base-r1");
    assert_eq!(
        authority
            .query_checkpoint_operation(&owner, request.window, request.sequence, NOW)
            .unwrap()
            .outcome,
        Outcome::Ready {
            completion: Completion::Saved { checkpoint: saved }
        }
    );
    let restore = Request {
        sequence: 2.try_into().unwrap(),
        action: Action::Restore {
            expected: expected.clone(),
            checkpoint: checkpoint.clone(),
        },
        ..request
    };
    let replacement = TargetExecution {
        generation: 2.try_into().unwrap(),
        ..expected.execution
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
    let reader = authority
        .claim_checkpoint_dispatch(&accepted.operation)
        .unwrap();
    assert_eq!(reader.template_revision, receipt.plan.template_revision);
    assert_eq!(
        (reader.input_manifest, reader.input_adoption),
        (Some(digest(5)), Some(digest(11)))
    );
    assert!(
        authority
            .checkpoint_has_pending_readers(&owner, &checkpoint)
            .unwrap()
    );
}
