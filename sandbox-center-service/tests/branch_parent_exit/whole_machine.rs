//! Center publication order against a real Redis ledger. The host's protected
//! receipts are fixture inputs and no VM is launched here.
use super::*;
use sandproof_center_core::SessionPhase;
use sandproof_controller_service::application::branching::{
    BranchFreezeReceipt, BranchResumeCleanupReceipt, BranchResumeMemberReceipt, BranchResumePermit,
    BranchResumeReceipt,
};
use sandproof_protocol::lifecycle::{
    CurrentResumeReadiness, PublicResumeRequest, PublicUnloadRequest, ResumeObservation,
    UnloadObservation, UnloadOutcome, UnloadedFacts,
};

fn digest(value: u8) -> ContentDigest {
    ContentDigest::from_sha256([value; 32])
}

#[allow(
    clippy::too_many_lines,
    reason = "one original Redis lifecycle history"
)]
fn pending_resume(
    authority: &mut SharedBusinessAuthority,
    mut create_request: PublicCreateRequest,
    revoke_before_permit: bool,
) -> (BranchControlRequest, BranchResumeReceipt) {
    create_request.parameters.timeout_ms = 1000;
    let (create, _, original) = start_branches(authority, &create_request);
    let owner = &original.operation.owner;
    let session = &original.batch.parent;
    let node = &original.parent.node;
    let unload = PublicUnloadRequest {
        window: original.operation.window,
        sequence: 3.try_into().unwrap(),
        expected_version: create.request.accepted_version,
    };
    assert_eq!(
        authority.accept_public_unload(owner, session, &unload, &create, 25),
        Err(PortError::Conflict)
    );
    let accepted = authority
        .accept_frozen_branch_unload(owner, session, &unload, &create, 25)
        .unwrap();
    assert!(
        authority
            .public_snapshot()
            .unwrap()
            .branch_routes
            .is_empty()
    );
    assert_eq!(
        authority.accept_frozen_branch_unload(owner, session, &unload, &create, 26),
        Ok(accepted.clone())
    );
    let snapshot = authority
        .observe_lifecycle_branch_snapshot(&accepted)
        .unwrap();
    assert_eq!(snapshot.members().len(), 2);
    let LifecycleOperation::Unload {
        source_incarnation,
        capture,
    } = accepted.request.operation
    else {
        panic!("expected original Unload");
    };
    let CurrentCreateReadiness::Observed { facts } = create.readiness else {
        panic!("expected original Create observation");
    };
    let ordinary_continue = UnloadObservation {
        request: accepted.clone(),
        outcome: UnloadOutcome::OriginalContinued {
            facts: CurrentReadyFacts {
                observed_at_ms: 25,
                ..facts.clone()
            },
        },
    };
    assert!(
        authority
            .accept_lifecycle_unload_observation(&ordinary_continue, 25)
            .is_err()
    );
    assert!(
        authority
            .public_snapshot()
            .unwrap()
            .branch_routes
            .is_empty()
    );
    let capture = BranchFreezeReceipt {
        frozen_members: snapshot.digest().unwrap(),
        drained: digest(3),
        observation: UnloadObservation {
            request: accepted,
            outcome: UnloadOutcome::Unloaded {
                facts: UnloadedFacts {
                    source_incarnation,
                    capture,
                    manifest_digest: digest(2),
                    material_bytes: 7,
                    started_at_ms: facts.started_at_ms,
                    end_at_ms: facts.end_at_ms,
                    max_end_at_ms: facts.max_end_at_ms,
                    startup_deadline_ms: facts.startup_deadline_ms,
                },
            },
        },
    };
    assert!(
        authority
            .accept_lifecycle_unload_observation(&capture.observation, 26)
            .is_err()
    );
    let mut wrong = capture.clone();
    wrong.frozen_members = digest(99);
    assert_eq!(
        authority.confirm_frozen_branch_unload(node, &wrong, 26),
        Err(PortError::Conflict)
    );
    authority
        .confirm_frozen_branch_unload(node, &capture, 26)
        .unwrap();
    let resume = authority
        .accept_public_resume(
            owner,
            session,
            &PublicResumeRequest {
                window: original.operation.window,
                sequence: 4.try_into().unwrap(),
                expected_version: capture.observation.request.accepted_version,
            },
            || Ok(27),
        )
        .unwrap();
    let observation = ResumeObservation {
        request: resume.clone(),
        current_request: resume.clone(),
        readiness: CurrentResumeReadiness::Observed {
            facts: CurrentReadyFacts {
                observed_at_ms: 28,
                ..facts
            },
        },
    };
    assert!(
        authority
            .accept_lifecycle_resume_observation(&observation)
            .is_err()
    );
    if revoke_before_permit {
        authority
            .revoke_branch(owner, &original.targets[0].sandbox)
            .unwrap();
    }
    let permit = authority.branch_resume_permit(node, &resume, 29).unwrap();
    assert_eq!(
        permit.selection.retained.len(),
        snapshot.members().len() - usize::from(revoke_before_permit)
    );
    let receipt = answer(permit, observation);
    (original, receipt)
}

fn answer(permit: BranchResumePermit, observation: ResumeObservation) -> BranchResumeReceipt {
    let member_receipts = |members: &[sandproof_controller_service::application::branching::BranchSnapshotMember]| {
        members.iter().enumerate().map(|(index, member)| BranchResumeMemberReceipt {
            member: member.clone(),
            durable_outcome: digest(1 + u8::try_from(index).unwrap()),
        }).collect()
    };
    BranchResumeReceipt {
        retained_receipts: member_receipts(&permit.selection.retained),
        discard_receipts: member_receipts(&permit.selection.discard),
        permit,
        observation,
    }
}

#[test]
fn frozen_revoke_wins_requires_new_cleanup_and_publishes_only_survivor() {
    let engine = engine::Engine::new();
    let (mut authority, create) = support::authority(&engine);
    let (original, receipt) = pending_resume(&mut authority, create, true);
    let owner = &original.operation.owner;
    let node = &original.parent.node;
    let closed = &original.targets[0].sandbox;
    assert_eq!(
        authority.confirm_branch_release(&original.operation, &original.batch, closed),
        Err(PortError::Conflict)
    );
    assert_eq!(receipt.permit.selection.retained.len(), 1);
    assert_eq!(receipt.permit.selection.discard[0].target.sandbox, *closed);
    assert!(
        authority
            .branch_resume_cleanup_work(node, &receipt.permit.resume)
            .unwrap()
            .is_empty()
    );
    let mut incomplete = receipt.clone();
    incomplete.discard_receipts.clear();
    assert_eq!(
        authority.confirm_branch_resume(node, &incomplete, || Ok(30)),
        Err(PortError::Conflict)
    );
    assert!(
        authority
            .public_snapshot()
            .unwrap()
            .branch_routes
            .is_empty()
    );

    authority
        .confirm_branch_resume(node, &receipt, || Ok(30))
        .unwrap();
    let mut new_batch = original.batch.clone();
    new_batch.incarnation = receipt.permit.selection.target_incarnation;
    let projected = authority.public_snapshot().unwrap().branch_routes;
    assert_eq!(projected.len(), 1);
    assert_eq!(projected[0].batch, new_batch);
    assert_eq!(projected[0].branch, original.targets[1].sandbox);
    assert_eq!(
        authority.authorized_branch_target(&original.operation, &new_batch, closed, 30),
        Err(PortError::NotFound)
    );
    assert!(
        authority
            .authorized_branch_target(
                &original.operation,
                &original.batch,
                &original.targets[1].sandbox,
                30
            )
            .is_err()
    );
    assert_eq!(
        authority.authorized_branch_target(
            &original.operation,
            &new_batch,
            &original.targets[1].sandbox,
            30
        ),
        Ok(original.targets[1].clone())
    );
    let replacement = PublicBranchBatchRequest {
        window: original.operation.window,
        sequence: 5.try_into().unwrap(),
        expected_version: receipt.permit.resume.accepted_version,
        checkpoint: "training".try_into().unwrap(),
        count: 1.try_into().unwrap(),
    };
    authority
        .reserve_branch_batch(
            owner,
            new_batch.parent,
            replacement,
            "replacement".try_into().unwrap(),
            30,
        )
        .unwrap();
    let work = authority.pending_branch_work(30).unwrap();
    let new_start = work
        .iter()
        .find(|item| {
            matches!(
                item.action,
                sandproof_controller_service::application::branching::BranchControlAction::Start {}
            )
        })
        .unwrap();
    assert_eq!(new_start.targets[0].port, original.targets[0].port);
}

#[test]
fn frozen_resume_write_loss_replays_without_reviving_subsequent_close() {
    let engine = engine::Engine::new();
    let proxy = reply_loss::ReplyLoss::new(engine.address);
    let (mut authority, create) = support::authority_at(&engine, proxy.address);
    let (original, receipt) = pending_resume(&mut authority, create, false);
    let node = &original.parent.node;
    let owner = &original.operation.owner;
    proxy.lose_after(1);
    assert_eq!(
        authority.confirm_branch_resume(node, &receipt, || Ok(30)),
        Err(PortError::OutcomeUnknown)
    );
    assert!(authority.public_snapshot().is_err());
    authority.recover().unwrap();
    assert!(
        authority
            .branch_resume_publication(node, &receipt.permit.resume)
            .unwrap()
            .is_some()
    );
    assert_eq!(authority.public_snapshot().unwrap().branch_routes.len(), 2);
    let closed = &original.targets[0].sandbox;
    authority.revoke_branch(owner, closed).unwrap();
    authority
        .confirm_branch_resume(node, &receipt, || panic!("exact replay needs no new clock"))
        .unwrap();
    let routes = authority.public_snapshot().unwrap().branch_routes;
    assert_eq!(routes.len(), 1);
    assert_ne!(&routes[0].branch, closed);
    let next = authority.pending_branch_work(30).unwrap();
    assert_eq!(
        next[0].batch.incarnation,
        receipt.permit.selection.target_incarnation
    );
}

#[test]
fn frozen_resume_expiry_at_publication_cannot_resurrect_members() {
    let engine = engine::Engine::new();
    let (mut authority, create) = support::authority(&engine);
    let (original, receipt) = pending_resume(&mut authority, create, false);
    let node = &original.parent.node;
    let CurrentResumeReadiness::Observed { facts } = &receipt.observation.readiness else {
        panic!("expected original host readiness");
    };
    let mut wrong = receipt.clone();
    wrong.retained_receipts.swap(0, 1);
    assert_eq!(
        authority.confirm_branch_resume(node, &wrong, || Ok(30)),
        Err(PortError::Conflict)
    );
    assert_eq!(
        authority.confirm_branch_resume(node, &receipt, || Ok(facts.end_at_ms)),
        Err(PortError::Conflict)
    );
    assert_eq!(
        authority.branch_resume_permit(node, &receipt.permit.resume, facts.end_at_ms),
        Err(PortError::Conflict)
    );
    let view = authority.public_snapshot().unwrap();
    assert!(view.branch_routes.is_empty());
    let parent = view
        .state
        .lifecycle_session(&original.operation.owner, &original.batch.parent)
        .unwrap();
    assert_eq!(parent.phase(), SessionPhase::Resuming);
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one uninterrupted Redis restart and accounting history"
)]
fn appended_close_survives_redis_reopen_and_lost_confirmation() {
    let mut engine = engine::Engine::new();
    let proxy = reply_loss::ReplyLoss::new(engine.address);
    let (mut authority, create, limit) = support::authority_at_with_limit(&engine, proxy.address);
    let (original, install) = pending_resume(&mut authority, create, false);
    let node = &original.parent.node;
    let owner = &original.operation.owner;
    let resume = &install.permit.resume;
    let closed = &original.targets[0].sandbox;

    proxy.lose_after(1);
    assert_eq!(
        authority.revoke_branch(owner, closed),
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(
        authority.branch_resume_cleanup_work(node, resume),
        Err(PortError::OutcomeUnknown)
    );
    drop(authority);
    engine.stop();
    engine.start();
    let mut authority = support::reopen_at(&engine, proxy.address, limit);
    assert_eq!(
        authority.branch_resume_permit(node, resume, 30),
        Ok(install.permit.clone())
    );
    let work = authority.branch_resume_cleanup_work(node, resume).unwrap();
    assert_eq!(work.len(), 1);
    assert_eq!(&work[0].member.selector.operation, &original.operation);
    assert_eq!(&work[0].member.selector.branch, closed);
    authority.revoke_branch(owner, closed).unwrap();
    assert_eq!(
        authority.branch_resume_cleanup_work(node, resume).unwrap(),
        work
    );

    authority
        .confirm_branch_resume(node, &install, || Ok(31))
        .unwrap();
    let routes = authority.public_snapshot().unwrap().branch_routes;
    assert_eq!(routes.len(), 1);
    assert_ne!(&routes[0].branch, closed);
    let new_batch = &routes[0].batch;
    assert_eq!(
        authority.confirm_branch_release(&original.operation, new_batch, closed),
        Err(PortError::Conflict)
    );
    let replacement = PublicBranchBatchRequest {
        window: original.operation.window,
        sequence: 5.try_into().unwrap(),
        expected_version: resume.accepted_version,
        checkpoint: "training".try_into().unwrap(),
        count: 1.try_into().unwrap(),
    };
    assert_eq!(
        authority.reserve_branch_batch(
            owner,
            new_batch.parent.clone(),
            replacement.clone(),
            "replacement".try_into().unwrap(),
            32
        ),
        Err(PortError::QuotaExceeded)
    );

    let cleanup = BranchResumeCleanupReceipt {
        cleanup: work[0].clone(),
        removed: digest(66),
    };
    let mut wrong = cleanup.clone();
    wrong.cleanup.initial_decision = digest(99);
    assert_eq!(
        authority.confirm_branch_resume_cleanup(node, &wrong),
        Err(PortError::Conflict)
    );
    let mut wrong = cleanup.clone();
    let LifecycleOperation::Resume {
        target_incarnation, ..
    } = &mut wrong.cleanup.resume.request.operation
    else {
        panic!("expected Resume");
    };
    *target_incarnation = (target_incarnation.get() + 1).try_into().unwrap();
    assert_eq!(
        authority.confirm_branch_resume_cleanup(node, &wrong),
        Err(PortError::Conflict)
    );
    assert_eq!(
        authority.branch_resume_cleanup_work(node, resume).unwrap(),
        work
    );

    proxy.lose_after(1);
    assert_eq!(
        authority.confirm_branch_resume_cleanup(node, &cleanup),
        Err(PortError::OutcomeUnknown)
    );
    assert!(authority.public_snapshot().is_err());
    authority.recover().unwrap();
    assert!(
        authority
            .branch_resume_cleanup_work(node, resume)
            .unwrap()
            .is_empty()
    );
    authority
        .confirm_branch_resume_cleanup(node, &cleanup)
        .unwrap();
    let mut inconsistent = cleanup;
    inconsistent.removed = digest(67);
    assert_eq!(
        authority.confirm_branch_resume_cleanup(node, &inconsistent),
        Err(PortError::Conflict)
    );
    authority
        .reserve_branch_batch(
            owner,
            new_batch.parent.clone(),
            replacement,
            "replacement".try_into().unwrap(),
            32,
        )
        .unwrap();
    let next = authority
        .pending_branch_work(32)
        .unwrap()
        .into_iter()
        .find(|row| {
            matches!(
                row.action,
                sandproof_controller_service::application::branching::BranchControlAction::Start {}
            )
        })
        .unwrap();
    assert_eq!(next.targets[0].port, original.targets[0].port);
}

#[test]
fn appended_close_can_finish_before_publication_without_reinstalling_member() {
    let engine = engine::Engine::new();
    let (mut authority, create) = support::authority(&engine);
    let (original, mut install) = pending_resume(&mut authority, create, false);
    let node = &original.parent.node;
    let closed = &original.targets[0].sandbox;
    authority
        .revoke_branch(&original.operation.owner, closed)
        .unwrap();
    let cleanup = authority
        .branch_resume_cleanup_work(node, &install.permit.resume)
        .unwrap()
        .pop()
        .unwrap();
    authority
        .confirm_branch_resume_cleanup(
            node,
            &BranchResumeCleanupReceipt {
                cleanup,
                removed: digest(65),
            },
        )
        .unwrap();
    let mut incomplete = install.clone();
    incomplete.retained_receipts.clear();
    assert_eq!(
        authority.confirm_branch_resume(node, &incomplete, || Ok(31)),
        Err(PortError::Conflict)
    );
    install
        .retained_receipts
        .retain(|proof| &proof.member.selector.branch != closed);
    authority
        .confirm_branch_resume(node, &install, || Ok(31))
        .unwrap();
    let routes = authority.public_snapshot().unwrap().branch_routes;
    assert_eq!(routes.len(), 1);
    assert_ne!(&routes[0].branch, closed);
}

#[test]
fn revised_host_partition_confirms_same_appended_close_before_or_after_publication() {
    for publish_parent_first in [false, true] {
        let engine = engine::Engine::new();
        let (mut authority, create) = support::authority(&engine);
        let (original, install) = pending_resume(&mut authority, create, false);
        let node = &original.parent.node;
        let resume = &install.permit.resume;
        let closed = &original.targets[0].sandbox;
        authority
            .revoke_branch(&original.operation.owner, closed)
            .unwrap();
        let reduced = authority
            .branch_resume_cleanup_permit(node, resume)
            .unwrap();
        assert_eq!(reduced.resume, *resume);
        assert_eq!(&reduced.selection.discard[0].target.sandbox, closed);
        let work = authority.branch_resume_cleanup_work(node, resume).unwrap();
        let reconciled = answer(reduced.clone(), install.observation.clone());
        let mut old_partition = reconciled.clone();
        old_partition.permit.frozen_members = digest(67);
        assert_eq!(
            authority.confirm_branch_resume(node, &old_partition, || Ok(31)),
            Err(PortError::Conflict)
        );
        if publish_parent_first {
            authority
                .confirm_branch_resume(node, &install, || Ok(31))
                .unwrap();
            authority
                .confirm_branch_resume(node, &reconciled, || panic!("no second publication"))
                .unwrap();
        } else {
            authority
                .confirm_branch_resume(node, &reconciled, || Ok(31))
                .unwrap();
        }
        assert_eq!(
            authority.branch_resume_cleanup_permit(node, resume),
            Ok(reduced)
        );
        assert_eq!(authority.public_snapshot().unwrap().branch_routes.len(), 1);
        assert!(
            authority
                .branch_resume_cleanup_work(node, resume)
                .unwrap()
                .is_empty()
        );
        let exact = BranchResumeCleanupReceipt {
            cleanup: work[0].clone(),
            removed: reconciled.discard_receipts[0].durable_outcome,
        };
        authority
            .confirm_branch_resume_cleanup(node, &exact)
            .unwrap();
    }
}
