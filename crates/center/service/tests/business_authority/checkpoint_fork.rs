use super::*;
use sandproof_center_service::historical_fork::guest::{
    GuestForkAction, GuestForkContext, GuestForkResult, discard_guest_fork, guest_fork_request,
    guest_fork_result,
};

use sandproof_center_service::business::{HistoricalForkObservation, HistoricalForkProvision};
use sandproof_controller_service::application::{ConnectCommand, branching::BranchStartFailure};
use sandproof_protocol::{
    checkpoint::{Completion, ForkSource},
    lifecycle::PublicDestroyRequest,
};
use std::num::{NonZeroU16, NonZeroU64};

#[path = "checkpoint_fork_corruption.rs"]
mod corruption;

pub(super) fn adopt(
    authority: &SharedBusinessAuthority,
    owner: &TenantId,
    expected: &TargetPrecondition,
) -> Request {
    let (request, allocation, checkpoint) = save(expected, 1, "history-b");
    let accepted = authority
        .accept_checkpoint_operation(owner, &request, allocation, NOW)
        .unwrap();
    let plan = authority
        .claim_checkpoint_dispatch(&accepted.operation)
        .unwrap();
    authority
        .observe_checkpoint_operation(
            &plan.host,
            &CheckpointReceipt {
                plan: plan.clone(),
                disposition: HostDisposition::Adopted {
                    manifest: ContentDigest::from_sha256([7; 32]),
                    adoption: ContentDigest::from_sha256([11; 32]),
                    reserved_bytes: 100,
                    physical_parents: vec![],
                },
            },
            NOW,
        )
        .unwrap();
    Request {
        sequence: 2.try_into().unwrap(),
        action: Action::Fork {
            source: ForkSource::Checkpoint { checkpoint },
            count: NonZeroU16::new(2).unwrap(),
        },
        ..request
    }
}

fn candidates(
    plan: &sandproof_center_service::checkpoint::CheckpointPlan,
) -> Vec<sandproof_center_service::checkpoint::CandidateEvidence> {
    let Allocation::Fork { placement } = &plan.allocation else {
        unreachable!()
    };
    placement
        .branches
        .iter()
        .zip(&placement.targets)
        .enumerate()
        .map(
            |(i, (execution, target))| sandproof_center_service::checkpoint::CandidateEvidence {
                execution: execution.clone(),
                port: Some(target.port),
                prepared: ContentDigest::from_sha256([u8::try_from(i + 1).unwrap(); 32]),
            },
        )
        .collect()
}

fn activated(
    plan: &sandproof_center_service::checkpoint::CheckpointPlan,
) -> HistoricalForkObservation {
    HistoricalForkObservation::Routed(
        candidates(plan)
            .into_iter()
            .enumerate()
            .map(|(ordinal, candidate)| {
                sandproof_center_service::checkpoint::ForkRouteRegistration {
                    candidate,
                    registration: ContentDigest::from_sha256(
                        [8 + u8::try_from(ordinal).unwrap(); 32],
                    ),
                }
            })
            .collect(),
    )
}

fn publish_historical_fork(
    authority: &SharedBusinessAuthority,
    plan: &sandproof_center_service::checkpoint::CheckpointPlan,
) {
    for observation in [
        HistoricalForkObservation::Prepared(candidates(plan)),
        activated(plan),
    ] {
        authority
            .observe_historical_fork(&plan.host, plan, &observation, NOW)
            .unwrap();
    }
}

fn provision() -> HistoricalForkProvision {
    HistoricalForkProvision {
        batch: "historical-b".try_into().unwrap(),
        trust_domain: "training".try_into().unwrap(),
        cold_create: None,
        retained_cold_creates: Vec::new(),
    }
}

#[test]
fn claimed_branch_restore_retains_generic_target_ended_settlement() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, _, owner, expected) = running_with_fanout(&fixture, &proxy, 4);
    let request = adopt(&authority, &owner, &expected);
    let fork = authority
        .accept_historical_fork(&owner, &request, &provision(), NOW)
        .unwrap();
    let plan = authority
        .claim_historical_fork_dispatch(&fork.operation, NOW)
        .unwrap();
    publish_historical_fork(&authority, &plan);
    let Allocation::Fork { placement } = &plan.allocation else {
        unreachable!()
    };
    let request = Request {
        sequence: 3.try_into().unwrap(),
        action: Action::Restore {
            expected: TargetPrecondition {
                execution: placement.branches[0].clone(),
                version: placement.version,
            },
            checkpoint: "history-b".try_into().unwrap(),
        },
        ..request
    };
    let accepted = authority
        .accept_checkpoint_restore(&owner, &request, NOW)
        .unwrap();
    let key = accepted.operation;
    let (_, poll) = authority
        .checkpoint_restore_dispatch(&plan.host, &key)
        .unwrap();
    assert_eq!(
        poll,
        sandproof_protocol::checkpoint::restore::RestorePoll::Start
    );
    let work = authority.checkpoint_work(&plan.host, &key).unwrap();
    assert_eq!(work.position, WorkPosition::Claimed);
    assert!(work.material_reader_held);
    let receipt = CheckpointReceipt {
        plan: work.plan,
        disposition: HostDisposition::Cleaned {
            reason: Failure::TargetEnded,
            evidence: digest(65),
        },
    };
    authority
        .observe_checkpoint_operation(&plan.host, &receipt, NOW)
        .unwrap();
    let result = authority
        .query_checkpoint_operation(&owner, key.window, key.sequence, NOW)
        .unwrap();
    assert_eq!(
        result.outcome,
        Outcome::Failed {
            reason: Failure::TargetEnded
        }
    );
    assert!(
        !authority
            .checkpoint_work(&plan.host, &key)
            .unwrap()
            .material_reader_held
    );
    authority
        .observe_checkpoint_operation(&plan.host, &receipt, NOW + 1)
        .unwrap();
    assert_eq!(
        authority
            .query_checkpoint_operation(&owner, key.window, key.sequence, NOW + 1)
            .unwrap(),
        result
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one historical sibling pair and one recovery across two Redis commit faults"
)]
fn branch_restore_uses_published_fork_member_and_leaves_sibling_authorized_after_ack_loss() {
    use sandproof_protocol::checkpoint::restore::{RestoreActivationReceipt, RestorePoll};

    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, _, owner, expected) = running_with_fanout(&fixture, &proxy, 4);
    let request = adopt(&authority, &owner, &expected);
    let fork = authority
        .accept_historical_fork(&owner, &request, &provision(), NOW)
        .unwrap();
    let plan = authority
        .claim_historical_fork_dispatch(&fork.operation, NOW)
        .unwrap();
    authority
        .observe_historical_fork(
            &plan.host,
            &plan,
            &HistoricalForkObservation::Prepared(candidates(&plan)),
            NOW,
        )
        .unwrap();
    authority
        .observe_historical_fork(&plan.host, &plan, &activated(&plan), NOW)
        .unwrap();
    let Allocation::Fork { placement } = &plan.allocation else {
        unreachable!()
    };
    let (_, app, _) = templates::application(&authority, false);
    let connect = |index: usize| {
        app.connect(
            owner.as_str(),
            placement.targets[index].sandbox.as_str(),
            ConnectCommand { timeout: None },
        )
    };
    let original = connect(0).unwrap();
    let sibling = connect(1).unwrap();
    let source = TargetPrecondition {
        execution: placement.branches[0].clone(),
        version: placement.version,
    };
    let request = Request {
        sequence: 3.try_into().unwrap(),
        action: Action::Restore {
            expected: source.clone(),
            checkpoint: "history-b".try_into().unwrap(),
        },
        ..request
    };
    let accepted = authority
        .accept_checkpoint_restore(&owner, &request, NOW)
        .unwrap();
    let sibling_request = Request {
        action: Action::Restore {
            expected: TargetPrecondition {
                execution: placement.branches[1].clone(),
                ..source.clone()
            },
            checkpoint: "history-b".try_into().unwrap(),
        },
        ..request.clone()
    };
    assert_eq!(
        authority.accept_checkpoint_restore(&owner, &sibling_request, NOW),
        Err(PortError::Conflict)
    );
    let route = |authority: &SharedBusinessAuthority, index: usize| {
        authority.authorized_branch_target(
            &fork.operation,
            &placement.batch,
            &placement.targets[index].sandbox,
            NOW,
        )
    };
    assert_eq!(route(&authority, 0), Err(PortError::Busy));
    assert_eq!(route(&authority, 1), Ok(placement.targets[1].clone()));
    proxy.lose_after(3);
    assert_eq!(
        authority.checkpoint_restore_dispatch(&plan.host, &accepted.operation),
        Err(PortError::OutcomeUnknown)
    );
    authority.recover().unwrap();
    let (dispatch, poll) = authority
        .checkpoint_restore_dispatch(&plan.host, &accepted.operation)
        .unwrap();
    assert_eq!(poll, RestorePoll::Observe);
    assert_eq!(dispatch.request, request);
    assert_eq!(dispatch.candidate.target, placement.branches[0].target);
    assert_eq!(dispatch.carrier.session, placement.batch.parent);
    assert_eq!(route(&authority, 0), Err(PortError::Busy));
    assert_eq!(route(&authority, 1), Ok(placement.targets[1].clone()));
    let restore_plan = authority
        .checkpoint_reconciliation(&accepted.operation)
        .unwrap();
    let prepared = digest(87);
    authority
        .reconcile_restore_selection(
            &plan.host,
            &CheckpointReceipt {
                plan: restore_plan.clone(),
                disposition: HostDisposition::Prepared {
                    candidates: vec![CandidateEvidence {
                        execution: dispatch.candidate.clone(),
                        port: None,
                        prepared,
                    }],
                },
            },
            NOW,
        )
        .unwrap();
    assert_eq!(connect(0), Err(PortError::Busy));
    assert_eq!(connect(1), Ok(sibling.clone()));
    proxy.lose_after(1);
    assert_eq!(
        authority.checkpoint_restore_activation_dispatch(&plan.host, &accepted.operation, NOW),
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(connect(0), Err(PortError::OutcomeUnknown));
    authority.recover().unwrap();
    let (permit, poll) = authority
        .checkpoint_restore_activation_dispatch(&plan.host, &accepted.operation, NOW)
        .unwrap();
    assert_eq!(poll, RestorePoll::Observe);
    assert_eq!(permit.dispatch, dispatch);
    assert_eq!(permit.prepared, prepared);
    assert!(
        placement
            .targets
            .iter()
            .all(|target| target.port != permit.port)
    );
    let receipt = RestoreActivationReceipt {
        permit,
        activated: digest(88),
        listener: digest(89),
        source_revoked: digest(90),
    };
    let mut wrong = receipt.clone();
    wrong.source_revoked = digest(0);
    assert_eq!(
        authority.publish_checkpoint_restore_activation(&plan.host, &wrong, NOW),
        Err(PortError::Conflict)
    );
    wrong = receipt.clone();
    wrong.permit.dispatch.candidate = placement.branches[1].clone();
    assert_eq!(
        authority.publish_checkpoint_restore_activation(&plan.host, &wrong, NOW),
        Err(PortError::Conflict)
    );
    assert_eq!(connect(0), Err(PortError::Busy));
    proxy.lose_after(1);
    assert_eq!(
        authority.publish_checkpoint_restore_activation(&plan.host, &receipt, NOW),
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(connect(0), Err(PortError::OutcomeUnknown));
    authority.recover().unwrap();
    authority
        .publish_checkpoint_restore_activation(&plan.host, &receipt, NOW + 1)
        .unwrap();
    let replacement = connect(0).unwrap();
    assert_ne!(replacement.envd_access_token, original.envd_access_token);
    assert!(app.resolve_data_route(&original.envd_access_token).is_err());
    let route = app
        .resolve_data_route(&replacement.envd_access_token)
        .unwrap()
        .restored
        .unwrap();
    assert_eq!(route.operation, accepted.operation);
    assert_eq!(route.execution, receipt.permit.dispatch.candidate);
    assert_eq!(route.port, receipt.permit.port);
    assert_eq!(connect(1), Ok(sibling.clone()));
    assert_eq!(
        app.resolve_data_route(&sibling.envd_access_token)
            .unwrap()
            .branch
            .unwrap()
            .branch,
        placement.targets[1].sandbox
    );
    finish_followup_restore(
        &authority,
        &restore_plan.host,
        &request,
        &source.execution,
        &route,
    );
    assert!(
        app.resolve_data_route(&replacement.envd_access_token)
            .is_err()
    );
    assert_eq!(connect(1), Ok(sibling));
}

fn finish_followup_restore(
    authority: &SharedBusinessAuthority,
    host: &sandproof_protocol::internal::NodeIdentity,
    request: &Request,
    retired: &sandproof_protocol::checkpoint::TargetExecution,
    previous: &sandproof_protocol::checkpoint::restore::RestoreRouteIdentity,
) {
    use sandproof_protocol::checkpoint::restore::{RestoreActivationReceipt, RestorePoll};

    let owner = &previous.operation.owner;
    let Action::Restore {
        expected,
        checkpoint,
    } = &request.action
    else {
        unreachable!();
    };
    let followup = Request {
        sequence: 4.try_into().unwrap(),
        action: Action::Restore {
            expected: TargetPrecondition {
                execution: previous.execution.clone(),
                version: expected.version + 1,
            },
            checkpoint: checkpoint.clone(),
        },
        ..request.clone()
    };

    require_preceding_source_release(authority, host, retired, previous, &followup);

    let stale = Request {
        action: request.action.clone(),
        ..followup.clone()
    };
    assert!(matches!(
        authority.accept_checkpoint_restore(owner, &stale, NOW + 2),
        Err(PortError::Conflict)
    ));
    let accepted = authority
        .accept_checkpoint_restore(owner, &followup, NOW + 2)
        .unwrap();
    let (dispatch, poll) = authority
        .checkpoint_restore_dispatch(host, &accepted.operation)
        .unwrap();
    assert_eq!(poll, RestorePoll::Start);
    assert_eq!(dispatch.source_route.as_ref(), Some(previous));
    assert_eq!(dispatch.candidate.generation.get(), 3);
    let mut foreign = dispatch.clone();
    foreign.source_route.as_mut().unwrap().execution.generation = retired.generation;
    assert!(!foreign.valid());
    let prepared = digest(92);
    let plan = authority
        .checkpoint_reconciliation(&accepted.operation)
        .unwrap();
    authority
        .reconcile_restore_selection(
            host,
            &CheckpointReceipt {
                plan,
                disposition: HostDisposition::Prepared {
                    candidates: vec![CandidateEvidence {
                        execution: dispatch.candidate.clone(),
                        port: None,
                        prepared,
                    }],
                },
            },
            NOW + 2,
        )
        .unwrap();
    let (permit, poll) = authority
        .checkpoint_restore_activation_dispatch(host, &accepted.operation, NOW + 2)
        .unwrap();
    assert_eq!(poll, RestorePoll::Start);
    assert_ne!(permit.port, previous.port);
    assert_eq!(permit.dispatch, dispatch);
    authority
        .publish_checkpoint_restore_activation(
            host,
            &RestoreActivationReceipt {
                permit,
                activated: digest(93),
                listener: digest(94),
                source_revoked: digest(95),
            },
            NOW + 2,
        )
        .unwrap();
}

fn require_preceding_source_release(
    authority: &SharedBusinessAuthority,
    host: &sandproof_protocol::internal::NodeIdentity,
    retired: &sandproof_protocol::checkpoint::TargetExecution,
    previous: &sandproof_protocol::checkpoint::restore::RestoreRouteIdentity,
    followup: &Request,
) {
    use sandproof_center_service::checkpoint::RestoreSourceRelease;

    assert!(matches!(
        authority.accept_checkpoint_restore(&previous.operation.owner, followup, NOW + 2),
        Err(PortError::Busy)
    ));
    assert!(matches!(
        authority.confirm_checkpoint_restore_source_release(
            host,
            &RestoreSourceRelease {
                operation: previous.operation.clone(),
                execution: previous.execution.clone(),
                evidence: digest(91),
            }
        ),
        Err(PortError::Conflict)
    ));
    authority
        .confirm_checkpoint_restore_source_release(
            host,
            &RestoreSourceRelease {
                operation: previous.operation.clone(),
                execution: retired.clone(),
                evidence: digest(91),
            },
        )
        .unwrap();
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "observe each phase of the same batch"
)]
fn historical_activation_and_sdk_routes_publish_in_the_same_cas() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, _, owner, expected) = running_with_fanout(&fixture, &proxy, 4);
    let request = adopt(&authority, &owner, &expected);
    let accepted = authority
        .accept_historical_fork(&owner, &request, &provision(), NOW)
        .unwrap();
    let plan = authority
        .claim_historical_fork_dispatch(&accepted.operation, NOW)
        .unwrap();
    let batch = &plan.historical.as_ref().unwrap().batch;
    let targets = &batch.placement().targets;
    let identity = batch.batch_identity();
    let guest = |ordinal, action| {
        guest_fork_request(
            &plan,
            ordinal,
            &GuestForkContext {
                runtime: &"runtime".try_into().unwrap(),
                generation: NonZeroU64::MIN,
                max_material_bytes: 100.try_into().unwrap(),
            },
            action,
        )
        .unwrap()
    };
    let first = guest(0, GuestForkAction::Prepare);
    let second = guest(1, GuestForkAction::Prepare);
    let prepared = serde_json::json!({
        "version": 1, "plan": first["plan"],
        "receipt": {"material_sha256": first["plan"]["material_sha256"], "workspace": "/work", "process": {"pid": 2}},
        "status": "prepared"
    });
    assert_eq!(
        guest_fork_result(&first, &prepared),
        GuestForkResult::Prepared
    );
    assert_eq!(
        guest_fork_result(&second, &prepared),
        GuestForkResult::Unknown
    );
    assert_eq!(guest(0, GuestForkAction::Discard)["plan"], first["plan"]);
    let route = |index: usize| {
        authority.authorized_branch_target(
            &accepted.operation,
            &identity,
            &targets[index].sandbox,
            NOW,
        )
    };
    let observe =
        |observation| authority.observe_historical_fork(&plan.host, &plan, &observation, NOW);
    assert_eq!(
        plan.input_adoption,
        Some(ContentDigest::from_sha256([11; 32]))
    );
    let Action::Fork { source, .. } = &request.action else {
        unreachable!()
    };
    let competing = Request {
        sequence: 3.try_into().unwrap(),
        action: Action::Fork {
            source: source.clone(),
            count: NonZeroU16::new(3).unwrap(),
        },
        ..request.clone()
    };
    assert_eq!(
        authority.accept_historical_fork(
            &owner,
            &competing,
            &HistoricalForkProvision {
                batch: "competing".try_into().unwrap(),
                ..provision()
            },
            NOW
        ),
        Err(PortError::QuotaExceeded)
    );
    assert_eq!(route(0), Err(PortError::NotFound));
    assert_eq!(
        authority.publish_branch_batch(&accepted.operation, &identity, targets, NOW),
        Err(PortError::Conflict)
    );
    assert_eq!(
        observe(HistoricalForkObservation::Prepared(
            candidates(&plan)[..1].to_vec()
        )),
        Err(PortError::Conflict)
    );
    assert_eq!(observe(activated(&plan)), Err(PortError::Conflict));
    observe(HistoricalForkObservation::Prepared(candidates(&plan))).unwrap();
    assert_eq!(
        observe(HistoricalForkObservation::MaterialCorrupt {
            evidence: digest(13),
        }),
        Err(PortError::Conflict)
    );
    assert_eq!(route(1), Err(PortError::NotFound));
    observe(activated(&plan)).unwrap();
    assert_eq!(route(0), Ok(targets[0].clone()));
    assert_eq!(route(1), Ok(targets[1].clone()));
    let view = authority
        .query_checkpoint_operation(&owner, request.window, request.sequence, NOW)
        .unwrap();
    let Outcome::Ready {
        completion: Completion::Forked { branches },
    } = view.outcome
    else {
        panic!("all branches must publish together");
    };
    assert_eq!(branches.len(), 2);
    let checkpoint = "history-b".try_into().unwrap();
    assert!(
        authority
            .checkpoint_has_pending_readers(&owner, &checkpoint)
            .unwrap()
    );
    for (index, target) in targets.iter().enumerate() {
        authority.revoke_branch(&owner, &target.sandbox).unwrap();
        assert_eq!(route(index), Err(PortError::NotFound));
        if index == 0 {
            assert_eq!(route(1), Ok(targets[1].clone()));
        }
        assert!(
            authority
                .checkpoint_has_pending_readers(&owner, &checkpoint)
                .unwrap()
        );
        authority
            .confirm_branch_release(&accepted.operation, &identity, &target.sandbox)
            .unwrap();
    }
    assert!(
        authority
            .checkpoint_has_pending_readers(&owner, &checkpoint)
            .unwrap()
    );
    authority
        .confirm_checkpoint_reader_release(
            &plan.host,
            &sandproof_controller_service::CheckpointMaterialReaderReleased {
                operation: plan.operation.clone(),
                node: plan.host.clone(),
                checkpoint: checkpoint.as_str().try_into().unwrap(),
                manifest: plan.input_manifest.unwrap(),
                adoption: plan.input_adoption.unwrap(),
            },
        )
        .unwrap();
    assert!(
        !authority
            .checkpoint_has_pending_readers(&owner, &checkpoint)
            .unwrap()
    );
    authority
        .accept_historical_fork(
            &owner,
            &competing,
            &HistoricalForkProvision {
                batch: "competing".try_into().unwrap(),
                ..provision()
            },
            NOW,
        )
        .unwrap();
    assert_eq!(route(0), Err(PortError::NotFound));
    assert_eq!(route(1), Err(PortError::NotFound));
}

#[test]
fn online_fork_honors_requested_count_and_replays_only_the_exact_request() {
    for branch_count in [1, 4] {
        let fixture = Engine::new();
        let proxy = reply_loss::ReplyLoss::new(fixture.address);
        let (authority, _, owner, expected) = running_with_fanout(&fixture, &proxy, 4);
        let original = adopt(&authority, &owner, &expected);
        let Action::Fork { source, .. } = &original.action else {
            unreachable!()
        };
        let with_count = |count| Request {
            action: Action::Fork {
                source: source.clone(),
                count: NonZeroU16::new(count).unwrap(),
            },
            ..original.clone()
        };
        let request = with_count(branch_count);
        let snapshot = || serde_json::to_vec(&authority.snapshot().unwrap()).unwrap();
        let before = snapshot();
        assert_eq!(
            authority.accept_historical_fork(&owner, &with_count(5), &provision(), NOW),
            Err(PortError::QuotaExceeded)
        );
        assert_eq!(snapshot(), before);

        let accepted = authority
            .accept_historical_fork(&owner, &request, &provision(), NOW)
            .unwrap();
        let reserved = authority.snapshot().unwrap();
        assert!(reserved.metadata.private_sandboxes().is_empty());
        let plan = authority
            .claim_historical_fork_dispatch(&accepted.operation, NOW)
            .unwrap();
        let historical = plan.historical.as_ref().unwrap();
        assert_eq!(historical.captured, expected.execution);
        assert!(!historical.batch.managed_parent());
        assert!(historical.managed_create.is_none());
        assert_eq!(
            historical.batch.placement().execution.session,
            expected.execution.session
        );
        assert_eq!(
            historical.batch.placement().execution.incarnation,
            expected.execution.incarnation
        );

        let dispatched = snapshot();
        let wrong_source = Request {
            action: Action::Fork {
                source: ForkSource::Checkpoint {
                    checkpoint: "different-b".try_into().unwrap(),
                },
                count: NonZeroU16::new(branch_count).unwrap(),
            },
            ..request.clone()
        };
        for conflicting in [&with_count(2), &wrong_source] {
            assert_eq!(
                authority.accept_historical_fork(&owner, conflicting, &provision(), NOW),
                Err(PortError::Conflict)
            );
        }
        assert_eq!(
            authority.accept_historical_fork(&owner, &request, &provision(), NOW),
            Ok(accepted)
        );
        assert_eq!(snapshot(), dispatched);

        publish_historical_fork(&authority, &plan);
        let view = authority
            .query_checkpoint_operation(&owner, request.window, request.sequence, NOW)
            .unwrap();
        let Outcome::Ready {
            completion: Completion::Forked { branches },
        } = view.outcome
        else {
            panic!("the original batch must publish together");
        };
        assert_eq!(branches.len(), usize::from(branch_count));
        assert!(branches.iter().all(|branch| {
            branch.execution.session == expected.execution.session
                && branch.execution.incarnation == expected.execution.incarnation
        }));
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "observe one offline allocation through physical cleanup"
)]
fn offline_fork_replays_one_carrier_and_failure_holds_capacity_until_cleaned() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, _, owner, expected) = running_with_fanout(&fixture, &proxy, 2);
    let request = adopt(&authority, &owner, &expected);
    let destroy = authority
        .accept_public_destroy(
            &owner,
            expected.execution.session.clone(),
            &PublicDestroyRequest {
                window: request.window,
                sequence: 3.try_into().unwrap(),
                expected_version: expected.version,
            },
        )
        .unwrap();
    authority
        .accept_lifecycle_terminal_observation(&cleaned_observation(&destroy), NOW)
        .unwrap();
    let retained = cached_base_parameters(&authority);
    let mut default = retained.clone();
    default.template_revision = "new-default".try_into().unwrap();
    let mismatch = HistoricalForkProvision {
        cold_create: Some(default.clone()),
        ..provision()
    };
    let before = serde_json::to_vec(&authority.snapshot().unwrap()).unwrap();
    assert_eq!(
        authority.accept_historical_fork(&owner, &request, &mismatch, NOW),
        Err(PortError::Conflict)
    );
    assert_eq!(
        serde_json::to_vec(&authority.snapshot().unwrap()).unwrap(),
        before
    );

    let mut foreign = retained.clone();
    foreign.template_digest[0] ^= 1;
    let unregistered = HistoricalForkProvision {
        cold_create: Some(default.clone()),
        retained_cold_creates: vec![foreign],
        ..provision()
    };
    assert_eq!(
        authority.accept_historical_fork(&owner, &request, &unregistered, NOW),
        Err(PortError::NotFound)
    );
    assert_eq!(
        serde_json::to_vec(&authority.snapshot().unwrap()).unwrap(),
        before
    );

    let provisioning = HistoricalForkProvision {
        cold_create: Some(default),
        retained_cold_creates: vec![retained.clone()],
        ..provision()
    };
    let accepted = authority
        .accept_historical_fork(&owner, &request, &provisioning, NOW)
        .unwrap();
    assert_eq!(
        authority.accept_historical_fork(&owner, &request, &provision(), NOW),
        Ok(accepted.clone())
    );
    assert!(
        authority
            .claim_historical_fork_dispatch(&accepted.operation, NOW)
            .is_err()
    );
    let snapshot = authority.snapshot().unwrap();
    let private = snapshot.metadata.private_sandboxes();
    assert_eq!(private.len(), 1);
    let session = sandproof_protocol::lifecycle::SessionId::from_protocol_id(private[0].clone());
    assert_ne!(session, expected.execution.session);
    let carrier = snapshot
        .center
        .lifecycle_session(&owner, &session)
        .unwrap()
        .operations()[0]
        .intent();
    assert!(matches!(
        &carrier.request.operation,
        sandproof_protocol::lifecycle::LifecycleOperation::Create { create, .. } if retained.binding_at(NOW).as_ref() == Some(create)
    ));
    authority
        .accept_lifecycle_create_observation(&observed_ready(carrier))
        .unwrap();
    let plan = authority
        .claim_historical_fork_dispatch(&accepted.operation, NOW)
        .unwrap();
    assert_eq!(
        plan.historical.as_ref().unwrap().managed_create.as_ref(),
        Some(&carrier.request.binding.key)
    );
    let fail = HistoricalForkObservation::Failed {
        ordinal: 1,
        reason: BranchStartFailure::GuestSetupFailed,
        evidence: ContentDigest::from_sha256([3; 32]),
    };
    let observe =
        |observation| authority.observe_historical_fork(&plan.host, &plan, &observation, NOW);
    observe(fail).unwrap();
    assert_eq!(
        observe(HistoricalForkObservation::Prepared(candidates(&plan))),
        Err(PortError::Conflict)
    );
    authority.reclaim_idle_historical_parent().unwrap();
    assert!(
        !authority
            .snapshot()
            .unwrap()
            .center
            .lifecycle_session(&owner, &session)
            .unwrap()
            .terminating()
    );
    let checkpoint = "history-b".try_into().unwrap();
    assert!(
        authority
            .checkpoint_has_pending_readers(&owner, &checkpoint)
            .unwrap()
    );
    let runtime = "runtime".try_into().unwrap();
    let guest = GuestForkContext {
        runtime: &runtime,
        generation: NonZeroU64::MIN,
        max_material_bytes: 100.try_into().unwrap(),
    };
    let discard = |request: &serde_json::Value| serde_json::json!({"version": 1, "plan": request["plan"], "status": "discarded"});
    let mut visited = Vec::new();
    let unknown = discard_guest_fork(&plan, &guest, |request| {
        visited.push(
            request["plan"]["target"]["target_id"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
        if visited.len() == 1 {
            Err(())
        } else {
            Ok(discard(request))
        }
    });
    assert!(unknown.is_none());
    assert_eq!(visited.len(), 2);
    assert!(
        authority
            .checkpoint_has_pending_readers(&owner, &checkpoint)
            .unwrap()
    );
    let wrong_incarnation = discard_guest_fork(&plan, &guest, |request| {
        let mut reply = discard(request);
        reply["plan"]["generation"] = 2.into();
        Ok::<_, ()>(reply)
    });
    assert!(wrong_incarnation.is_none());
    let mut other_plan = plan.clone();
    other_plan.input_adoption = Some(ContentDigest::from_sha256([4; 32]));
    let wrong_original =
        discard_guest_fork(&other_plan, &guest, |request| Ok::<_, ()>(discard(request))).unwrap();
    assert_eq!(
        observe(HistoricalForkObservation::Cleaned(wrong_original)),
        Err(PortError::Conflict)
    );
    let cleaned =
        discard_guest_fork(&plan, &guest, |request| Ok::<_, ()>(discard(request))).unwrap();
    observe(HistoricalForkObservation::Cleaned(cleaned)).unwrap();
    assert!(
        !authority
            .checkpoint_has_pending_readers(&owner, &checkpoint)
            .unwrap()
    );
    authority.reclaim_idle_historical_parent().unwrap();
    assert!(
        authority
            .snapshot()
            .unwrap()
            .center
            .lifecycle_session(&owner, &session)
            .unwrap()
            .terminating()
    );
    assert!(authority.query_checkpoint(&owner, &checkpoint, NOW).is_ok());
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "follow one managed carrier from original route publication to final release"
)]
fn managed_carrier_hides_root_but_sdk_connects_its_branch() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, _, owner, expected) = running_with_fanout(&fixture, &proxy, 2);
    let request = adopt(&authority, &owner, &expected);
    let destroy = authority
        .accept_public_destroy(
            &owner,
            expected.execution.session,
            &PublicDestroyRequest {
                window: request.window,
                sequence: 3.try_into().unwrap(),
                expected_version: expected.version,
            },
        )
        .unwrap();
    authority
        .accept_lifecycle_terminal_observation(&cleaned_observation(&destroy), NOW)
        .unwrap();
    let accepted = authority
        .accept_historical_fork(
            &owner,
            &request,
            &HistoricalForkProvision {
                cold_create: Some(cached_base_parameters(&authority)),
                ..provision()
            },
            NOW,
        )
        .unwrap();
    let snapshot = authority.snapshot().unwrap();
    let carrier = &snapshot.metadata.private_sandboxes()[0];
    let carrier_session =
        sandproof_protocol::lifecycle::SessionId::from_protocol_id(carrier.clone());
    let original = snapshot
        .center
        .lifecycle_session(&owner, &carrier_session)
        .unwrap()
        .operations()[0]
        .intent();
    authority
        .accept_lifecycle_create_observation(&observed_ready(original))
        .unwrap();
    let plan = authority
        .claim_historical_fork_dispatch(&accepted.operation, NOW)
        .unwrap();
    let targets = &plan.historical.as_ref().unwrap().batch.placement().targets;
    let (_, app, _) = templates::application(&authority, false);
    let connect = |id: &str| app.connect(owner.as_str(), id, ConnectCommand { timeout: None });
    assert_eq!(connect(carrier.as_str()), Err(PortError::NotFound));
    assert_eq!(
        connect(targets[0].sandbox.as_str()),
        Err(PortError::NotFound)
    );
    publish_historical_fork(&authority, &plan);
    let (placement, registered) = authority
        .checkpoint_fork_routes(&plan.host, &accepted.operation, NOW)
        .unwrap();
    assert_eq!(placement.targets, *targets);
    assert_eq!(registered.len(), targets.len());
    let sessions: Vec<_> = targets
        .iter()
        .map(|target| connect(target.sandbox.as_str()).unwrap())
        .collect();
    assert_ne!(sessions[0].envd_access_token, sessions[1].envd_access_token);
    for ((session, target), registration) in sessions.iter().zip(targets).zip(registered) {
        assert_eq!(session.sandbox_id, target.sandbox.as_str());
        assert!(!session.domain.is_empty());
        assert_eq!(registration.candidate.port, Some(target.port));
        let route = app.resolve_data_route(&session.envd_access_token).unwrap();
        assert_eq!(route.identity.session, carrier_session);
        assert_eq!(route.identity.node, plan.host);
        assert_eq!(route.branch.unwrap().branch, target.sandbox);
    }
    assert_eq!(connect(carrier.as_str()), Err(PortError::NotFound));
    assert_eq!(connect(targets[0].sandbox.as_str()).unwrap(), sessions[0]);
    app.kill(owner.as_str(), targets[0].sandbox.as_str())
        .unwrap();
    assert_eq!(
        connect(targets[0].sandbox.as_str()),
        Err(PortError::NotFound)
    );
    assert_release_preserves_sibling(&authority, targets, |ordinal: usize| {
        app.resolve_data_route(&sessions[ordinal].envd_access_token)
            .map(|_| ())
    });
    let last = &targets[1].sandbox;
    let close = Request {
        sequence: 4.try_into().unwrap(),
        action: Action::Close {
            expected: TargetPrecondition {
                execution: placement.branches[1].clone(),
                version: placement.version,
            },
        },
        ..request
    };
    authority
        .accept_checkpoint_branch_close(&owner, &close, NOW)
        .unwrap();
    assert_managed_carrier_waits_for_last_release(&authority, &owner, &carrier_session, last);
}

fn assert_release_preserves_sibling(
    authority: &SharedBusinessAuthority,
    targets: &[sandproof_controller_service::application::branching::BranchTarget],
    route: impl Fn(usize) -> Result<(), PortError>,
) {
    use sandproof_controller_service::application::branching::{
        BranchControlAction, BranchControlReply, BranchControlStatus,
    };

    assert_eq!(route(0), Err(PortError::NotFound));
    assert_eq!(route(1), Ok(()));
    let release = authority
        .pending_branch_work(NOW)
        .unwrap()
        .into_iter()
        .find(|work| {
            matches!(&work.action, BranchControlAction::Release { branch: Some(branch) }
            if branch == &targets[0].sandbox)
        })
        .unwrap();
    assert_eq!(release.targets, targets);
    let reply = BranchControlReply {
        original: release.clone(),
        status: BranchControlStatus::Released {},
    };
    authority
        .observe_branch_work(&release, &reply, NOW)
        .unwrap();
    assert_eq!(route(0), Err(PortError::NotFound));
    assert_eq!(route(1), Ok(()));
}

fn assert_managed_carrier_waits_for_last_release(
    authority: &SharedBusinessAuthority,
    owner: &TenantId,
    carrier: &sandproof_protocol::lifecycle::SessionId,
    last: &sandproof_protocol::SandboxId,
) {
    use sandproof_controller_service::application::branching::{
        BranchControlAction, BranchControlReply, BranchControlStatus,
    };
    let pending = || {
        authority.pending_branch_work(NOW).unwrap().into_iter()
        .find(|work| matches!(&work.action, BranchControlAction::Release { branch: Some(id) } if id == last))
    };
    let release = pending().unwrap();
    let state = || authority.snapshot().unwrap();
    authority.reclaim_idle_historical_parent().unwrap();
    assert!(
        !state()
            .center
            .lifecycle_session(owner, carrier)
            .unwrap()
            .terminating()
    );
    assert_eq!(pending(), Some(release.clone()));

    let reply = BranchControlReply {
        original: release.clone(),
        status: BranchControlStatus::Released {},
    };
    authority
        .observe_branch_work(&release, &reply, NOW)
        .unwrap();
    authority.reclaim_idle_historical_parent().unwrap();
    let snapshot = state();
    let terminating = snapshot.center.lifecycle_session(owner, carrier).unwrap();
    assert!(terminating.terminating());
    let terminal = cleaned_observation(terminating.operations().last().unwrap().intent());
    authority.reclaim_idle_historical_parent().unwrap();
    assert_eq!(
        state()
            .center
            .lifecycle_session(owner, carrier)
            .unwrap()
            .operations()
            .last()
            .unwrap()
            .intent(),
        terminating.operations().last().unwrap().intent()
    );
    SharedBusinessAuthority::clone(authority)
        .accept_lifecycle_terminal_observation(&terminal, NOW)
        .unwrap();
    assert!(
        state()
            .center
            .lifecycle_session(owner, carrier)
            .unwrap()
            .released()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(
    clippy::too_many_lines,
    reason = "follow the same public Close through reply loss and physical release"
)]
async fn public_checkpoint_close_replays_the_original_revocation_after_lost_reply() {
    use crate::lifecycle_public::{OTHER_KEY, OWNER_KEY, read_public, send_public};
    use axum::http::StatusCode;
    use sandproof_protocol::checkpoint::{Acceptance, OperationView};

    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, _, owner, expected) = running_with_fanout(&fixture, &proxy, 2);
    let fork = adopt(&authority, &owner, &expected);
    let accepted = authority
        .accept_historical_fork(&owner, &fork, &provision(), NOW)
        .unwrap();
    let plan = authority
        .claim_historical_fork_dispatch(&accepted.operation, NOW)
        .unwrap();
    publish_historical_fork(&authority, &plan);
    let Allocation::Fork { placement } = &plan.allocation else {
        unreachable!()
    };
    let target = &placement.targets[0].sandbox;
    let sibling = &placement.targets[1].sandbox;
    let router = super::http::recovery_router(&authority);
    let fork_view: OperationView = read_public(
        send_public(
            &router,
            "GET",
            "/sandproof/lifecycle/operations/1/2",
            OWNER_KEY,
            None,
        )
        .await,
    )
    .await;
    let Outcome::Ready {
        completion: Completion::Forked { branches },
    } = fork_view.outcome
    else {
        panic!("original Fork must be published before closing a branch");
    };
    let close = Request {
        sequence: 3.try_into().unwrap(),
        action: Action::Close {
            expected: branches[0].clone(),
        },
        ..fork
    };
    let input = serde_json::to_value(close).unwrap();
    let endpoint = "/sandproof/lifecycle/checkpoint-operations";
    let read = "/sandproof/lifecycle/operations/1/3";
    let default_router = super::http::checkpoint_router(&authority, false, false);
    assert_eq!(
        send_public(&default_router, "POST", endpoint, OWNER_KEY, Some(&input))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        send_public(&default_router, "GET", read, OWNER_KEY, None)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let mut wrong = input.clone();
    wrong["action"]["expected"]["version"] = (placement.version + 1).into();
    let mut wrong_generation = input.clone();
    wrong_generation["action"]["expected"]["execution"]["generation"] = 2.into();
    for (credential, form, code) in [
        (OWNER_KEY, &wrong, StatusCode::CONFLICT),
        (OWNER_KEY, &wrong_generation, StatusCode::CONFLICT),
        (OTHER_KEY, &input, StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            send_public(&router, "POST", endpoint, credential, Some(form))
                .await
                .status(),
            code
        );
    }
    assert!(
        authority
            .authorized_branch_target(&accepted.operation, &placement.batch, target, NOW)
            .is_ok()
    );

    proxy.lose_after(1);
    assert_eq!(
        send_public(&router, "POST", endpoint, OWNER_KEY, Some(&input))
            .await
            .status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        send_public(&default_router, "POST", endpoint, OWNER_KEY, Some(&input))
            .await
            .status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    authority.recover().unwrap();
    let view: OperationView =
        read_public(send_public(&router, "GET", read, OWNER_KEY, None).await).await;
    assert_eq!(
        view.outcome,
        Outcome::Ready {
            completion: Completion::Closed {
                branch: target.clone()
            }
        }
    );
    assert_eq!(
        send_public(&router, "GET", read, OTHER_KEY, None)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let repeated = send_public(&router, "POST", endpoint, OWNER_KEY, Some(&input)).await;
    assert_eq!(repeated.status(), StatusCode::ACCEPTED);
    assert_eq!(
        read_public::<Acceptance>(repeated).await.operation,
        view.operation
    );
    super::http::assert_recovery_replay_with_admission_off(
        &default_router,
        &input,
        &view.operation,
    )
    .await;
    let mut wrong_action = input.clone();
    wrong_action["action"] = serde_json::json!({"kind": "delete", "checkpoint": "history-b"});
    for changed in [&wrong, &wrong_action] {
        assert_eq!(
            send_public(&router, "POST", endpoint, OWNER_KEY, Some(changed))
                .await
                .status(),
            StatusCode::CONFLICT
        );
    }

    assert_eq!(
        authority.authorized_branch_target(&accepted.operation, &placement.batch, target, NOW),
        Err(PortError::NotFound)
    );
    assert!(
        authority
            .authorized_branch_target(&accepted.operation, &placement.batch, sibling, NOW)
            .is_ok()
    );
    assert_checkpoint_close_reuses_release_work(&authority, &accepted.operation, target, &view);
}

fn assert_checkpoint_close_reuses_release_work(
    authority: &SharedBusinessAuthority,
    original: &sandproof_protocol::lifecycle::OperationKey,
    target: &sandproof_protocol::SandboxId,
    view: &sandproof_protocol::checkpoint::OperationView,
) {
    use sandproof_controller_service::application::branching::{
        BranchControlAction, BranchControlReply, BranchControlStatus,
    };
    let released = authority.pending_branch_work(NOW).unwrap().into_iter().find(|work|
        matches!(&work.action, BranchControlAction::Release { branch: Some(branch) } if branch == target)
    ).unwrap();
    assert_eq!(&released.operation, original);
    let response = BranchControlReply {
        original: released.clone(),
        status: BranchControlStatus::Released {},
    };
    authority
        .observe_branch_work(&released, &response, NOW)
        .unwrap();
    assert_eq!(
        authority
            .query_checkpoint_operation(
                &view.operation.owner,
                view.operation.window,
                view.operation.sequence,
                NOW
            )
            .unwrap(),
        *view
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one original historical allocation through Full Resume and close"
)]
fn historical_fork_resume_preserves_original_reader_and_releases_exact_branch_charges() {
    use sandproof_controller_service::application::branching::{
        BranchFreezeReceipt, BranchResumeMemberReceipt, BranchResumeReceipt,
    };
    use sandproof_protocol::lifecycle::{
        CurrentCreateReadiness, CurrentReadyFacts, CurrentResumeReadiness, PublicResumeRequest,
        PublicUnloadRequest, ResumeObservation, UnloadObservation, UnloadOutcome, UnloadedFacts,
    };

    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, _) = checkpoint_authority_sized(
        &fixture,
        &proxy,
        &["8"],
        vec![],
        true,
        CheckpointFixtureCapacity {
            max_operations: 8,
            fanout: 4,
            freeze_budget: 32 * 1024,
        },
    );
    let owner = "8".try_into().unwrap();
    let expected = running_target(&mut authority, &owner);
    let session = &expected.execution.session;
    let create = authority
        .snapshot()
        .unwrap()
        .center
        .lifecycle_session(&owner, session)
        .unwrap()
        .operations()[0]
        .intent()
        .clone();
    let create = observed_ready(&create);

    let request = adopt(&authority, &owner, &expected);
    let fork = authority
        .accept_historical_fork(&owner, &request, &provision(), NOW)
        .unwrap();
    let plan = authority
        .claim_historical_fork_dispatch(&fork.operation, NOW)
        .unwrap();
    authority
        .observe_historical_fork(
            &plan.host,
            &plan,
            &HistoricalForkObservation::Prepared(candidates(&plan)),
            NOW,
        )
        .unwrap();
    authority
        .observe_historical_fork(&plan.host, &plan, &activated(&plan), NOW)
        .unwrap();
    let history = &plan.historical.as_ref().unwrap().batch;
    let targets = &history.placement().targets;
    let original = history.batch_identity();
    authority
        .confirm_checkpoint_reader_release(
            &plan.host,
            &sandproof_controller_service::CheckpointMaterialReaderReleased {
                operation: fork.operation.clone(),
                node: plan.host.clone(),
                checkpoint: "history-b".try_into().unwrap(),
                manifest: plan.input_manifest.unwrap(),
                adoption: plan.input_adoption.unwrap(),
            },
        )
        .unwrap();
    let charges = |authority: &SharedBusinessAuthority| {
        let state = serde_json::to_value(authority.snapshot().unwrap()).unwrap();
        let rows = state["metadata"]["checkpoints"]["records"]
            .as_array()
            .unwrap();
        rows.iter()
            .find_map(|row| row["historical_executions"].as_u64())
            .unwrap_or(2)
    };
    assert_eq!(charges(&authority), 2);

    let unload = authority
        .accept_frozen_branch_unload(
            &owner,
            session,
            &PublicUnloadRequest {
                window: request.window,
                sequence: 3.try_into().unwrap(),
                expected_version: create.request.accepted_version,
            },
            &create,
            NOW,
        )
        .unwrap();
    let roster = authority
        .observe_lifecycle_branch_snapshot(&unload)
        .unwrap();
    let LifecycleOperation::Unload {
        source_incarnation,
        capture,
    } = unload.request.operation
    else {
        panic!("original Unload required");
    };
    let CurrentCreateReadiness::Observed { facts } = create.readiness else {
        panic!("original readiness required");
    };
    let manifest_digest = ContentDigest::from_sha256([22; 32]);
    authority
        .confirm_frozen_branch_unload(
            &plan.host,
            &BranchFreezeReceipt {
                frozen_members: roster.digest().unwrap(),
                drained: ContentDigest::from_sha256([21; 32]),
                observation: UnloadObservation {
                    request: unload.clone(),
                    outcome: UnloadOutcome::Unloaded {
                        facts: UnloadedFacts {
                            source_incarnation,
                            capture,
                            manifest_digest,
                            material_bytes: 5,
                            started_at_ms: facts.started_at_ms,
                            end_at_ms: facts.end_at_ms,
                            max_end_at_ms: facts.max_end_at_ms,
                            startup_deadline_ms: facts.startup_deadline_ms,
                        },
                    },
                },
            },
            NOW + 1,
        )
        .unwrap();
    authority
        .revoke_branch(&owner, &targets[0].sandbox)
        .unwrap();
    assert_eq!(charges(&authority), 2);
    let resume = authority
        .accept_public_resume(
            &owner,
            session,
            &PublicResumeRequest {
                window: request.window,
                sequence: 4.try_into().unwrap(),
                expected_version: unload.accepted_version,
            },
            || Ok(NOW + 2),
        )
        .unwrap();
    let permit = authority
        .branch_resume_permit(&plan.host, &resume, NOW + 3)
        .unwrap();
    assert_eq!(permit.selection.retained[0].target, targets[1]);
    assert_eq!(permit.selection.discard[0].target, targets[0]);
    let evidence = |member| BranchResumeMemberReceipt {
        member,
        durable_outcome: ContentDigest::from_sha256([23; 32]),
    };
    authority
        .confirm_branch_resume(
            &plan.host,
            &BranchResumeReceipt {
                retained_receipts: vec![evidence(permit.selection.retained[0].clone())],
                discard_receipts: vec![evidence(permit.selection.discard[0].clone())],
                restored_routes: Vec::new(),
                permit,
                observation: ResumeObservation {
                    request: resume.clone(),
                    current_request: resume,
                    readiness: CurrentResumeReadiness::Observed {
                        facts: CurrentReadyFacts {
                            observed_at_ms: NOW + 3,
                            ..facts
                        },
                    },
                },
            },
            || Ok(NOW + 3),
        )
        .unwrap();
    let routes = authority.public_snapshot().unwrap().branch_routes;
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].branch, targets[1].sandbox);
    assert_ne!(routes[0].batch.incarnation, original.incarnation);
    assert_eq!(charges(&authority), 1);
    assert_eq!(
        authority.authorized_branch_target(
            &fork.operation,
            &original,
            &targets[1].sandbox,
            NOW + 3
        ),
        Err(PortError::Conflict)
    );
    authority
        .revoke_branch(&owner, &targets[1].sandbox)
        .unwrap();
    assert_eq!(
        authority.confirm_branch_release(&fork.operation, &original, &targets[1].sandbox),
        Err(PortError::Conflict)
    );
    authority
        .confirm_branch_release(&fork.operation, &routes[0].batch, &targets[1].sandbox)
        .unwrap();
    assert_eq!(charges(&authority), 0);
    assert!(
        authority
            .query_checkpoint_operation(&owner, request.window, request.sequence, NOW + 4)
            .is_ok()
    );
}

#[test]
fn frozen_manifest_selects_exact_settled_branch_restore_and_keeps_sibling() {
    check_selected_branch_resume(false);
}

#[test]
fn selected_branch_close_during_resume_publishes_only_the_sibling() {
    check_selected_branch_resume(true);
}

#[allow(
    clippy::too_many_lines,
    reason = "one exact Redis history through freeze, resume and close"
)]
fn check_selected_branch_resume(close_during_resume: bool) {
    use sandproof_center_service::checkpoint::RestoreSourceRelease;
    use sandproof_controller_service::{
        CheckpointMaterialReaderReleased,
        application::branching::{
            BranchControlAction, BranchControlReply, BranchControlStatus, BranchFreezeReceipt,
            BranchResumeCleanupReceipt, BranchResumeMemberReceipt, BranchResumeReceipt,
        },
    };
    use sandproof_protocol::{
        checkpoint::restore::{RestoreActivationReceipt, RestoreRouteIdentity},
        lifecycle::{
            CurrentCreateReadiness, CurrentReadyFacts, CurrentResumeReadiness, LifecycleOperation,
            PublicResumeRequest, PublicUnloadRequest, ResumeObservation, UnloadObservation,
            UnloadOutcome, UnloadedFacts,
        },
    };

    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, _) = checkpoint_authority_sized(
        &fixture,
        &proxy,
        &["8"],
        vec![],
        true,
        CheckpointFixtureCapacity {
            max_operations: 8,
            fanout: 4,
            freeze_budget: 32 * 1024,
        },
    );
    let owner = "8".try_into().unwrap();
    let expected = running_target(&mut authority, &owner);
    let work = adopt(&authority, &owner, &expected);
    let fork = authority
        .accept_historical_fork(&owner, &work, &provision(), NOW)
        .unwrap();
    let plan = authority
        .claim_historical_fork_dispatch(&fork.operation, NOW)
        .unwrap();
    authority
        .observe_historical_fork(
            &plan.host,
            &plan,
            &HistoricalForkObservation::Prepared(candidates(&plan)),
            NOW,
        )
        .unwrap();
    authority
        .observe_historical_fork(&plan.host, &plan, &activated(&plan), NOW)
        .unwrap();
    let Allocation::Fork { placement } = &plan.allocation else {
        panic!("expected sibling pair");
    };
    let source = placement.branches[0].clone();
    let parent = &placement.batch.parent;
    let create = authority
        .snapshot()
        .unwrap()
        .center
        .lifecycle_session(&owner, parent)
        .unwrap()
        .operations()[0]
        .intent()
        .clone();
    let observation = observed_ready(&create);
    let unload_request = PublicUnloadRequest {
        window: work.window,
        sequence: 4.try_into().unwrap(),
        expected_version: create.accepted_version,
    };
    let unload = |now_ms| {
        authority.accept_frozen_branch_unload(&owner, parent, &unload_request, &observation, now_ms)
    };
    let restore = Request {
        sequence: 3.try_into().unwrap(),
        action: Action::Restore {
            expected: TargetPrecondition {
                execution: source.clone(),
                version: placement.version,
            },
            checkpoint: "history-b".try_into().unwrap(),
        },
        ..work
    };
    let accepted = authority
        .accept_checkpoint_restore(&owner, &restore, NOW)
        .unwrap();
    assert_eq!(unload(NOW), Err(PortError::Conflict));
    let (dispatch, _) = authority
        .checkpoint_restore_dispatch(&plan.host, &accepted.operation)
        .unwrap();
    let restore_plan = authority
        .checkpoint_reconciliation(&accepted.operation)
        .unwrap();
    let prepared = digest(87);
    authority
        .reconcile_restore_selection(
            &plan.host,
            &CheckpointReceipt {
                plan: restore_plan,
                disposition: HostDisposition::Prepared {
                    candidates: vec![CandidateEvidence {
                        execution: dispatch.candidate.clone(),
                        port: None,
                        prepared,
                    }],
                },
            },
            NOW,
        )
        .unwrap();
    let (permit, _) = authority
        .checkpoint_restore_activation_dispatch(&plan.host, &accepted.operation, NOW)
        .unwrap();
    let activate = RestoreActivationReceipt {
        permit,
        activated: digest(88),
        listener: digest(89),
        source_revoked: digest(90),
    };
    authority
        .publish_checkpoint_restore_activation(&plan.host, &activate, NOW)
        .unwrap();
    assert_eq!(unload(NOW), Err(PortError::Conflict));
    let mut release = RestoreSourceRelease {
        operation: accepted.operation.clone(),
        execution: placement.branches[1].clone(),
        evidence: digest(91),
    };
    assert_eq!(
        authority.confirm_checkpoint_restore_source_release(&plan.host, &release),
        Err(PortError::Conflict)
    );
    assert_eq!(unload(NOW), Err(PortError::Conflict));
    release.execution = source;
    authority
        .confirm_checkpoint_restore_source_release(&plan.host, &release)
        .unwrap();
    assert_eq!(unload(NOW), Err(PortError::Conflict));
    authority
        .confirm_checkpoint_reader_release(
            &plan.host,
            &CheckpointMaterialReaderReleased {
                operation: accepted.operation.clone(),
                node: plan.host.clone(),
                checkpoint: "history-b".try_into().unwrap(),
                manifest: dispatch.manifest,
                adoption: dispatch.adoption,
            },
        )
        .unwrap();

    let saved = authority
        .query_checkpoint(&owner, &"history-b".try_into().unwrap(), NOW)
        .unwrap();
    let now = saved.checkpoint_expires_at_ms;
    let node = authority.snapshot().unwrap().center.nodes()[0].clone();
    authority
        .refresh_node(&node.identity, 5_000, node.free)
        .unwrap();
    assert_eq!(
        authority.query_checkpoint(&owner, &saved.checkpoint, now),
        Err(PortError::NotFound)
    );
    assert_eq!(
        authority.query_checkpoint_operation(
            &owner,
            accepted.operation.window,
            accepted.operation.sequence,
            now
        ),
        Err(PortError::NotFound)
    );
    let intent = unload(now).unwrap();
    let roster = authority
        .observe_lifecycle_branch_snapshot(&intent)
        .unwrap();
    let members = roster.members();
    assert_eq!(members.len(), 2);
    assert_eq!(members[0].target, placement.targets[0]);
    let live = RestoreRouteIdentity {
        operation: accepted.operation,
        execution: dispatch.candidate,
        port: activate.permit.port,
        listener: activate.listener,
    };
    assert_eq!(members[0].restored.as_ref(), Some(&live));
    assert_eq!(members[0].effective_port(), live.port);
    assert_ne!(members[0].effective_port(), members[0].target.port);
    assert_eq!(members[1].target, placement.targets[1]);
    assert_eq!(members[1].restored, None);
    assert_eq!(
        authority
            .observe_lifecycle_branch_snapshot(&intent)
            .unwrap(),
        roster
    );

    let LifecycleOperation::Unload {
        source_incarnation,
        capture,
    } = intent.request.operation
    else {
        unreachable!();
    };
    let CurrentCreateReadiness::Observed { facts } = observation.readiness else {
        unreachable!();
    };
    authority
        .confirm_frozen_branch_unload(
            &plan.host,
            &BranchFreezeReceipt {
                frozen_members: roster.digest().unwrap(),
                drained: digest(92),
                observation: UnloadObservation {
                    request: intent.clone(),
                    outcome: UnloadOutcome::Unloaded {
                        facts: UnloadedFacts {
                            source_incarnation,
                            capture,
                            manifest_digest: digest(93),
                            material_bytes: 5,
                            started_at_ms: facts.started_at_ms,
                            end_at_ms: facts.end_at_ms,
                            max_end_at_ms: facts.max_end_at_ms,
                            startup_deadline_ms: facts.startup_deadline_ms,
                        },
                    },
                },
            },
            now + 1,
        )
        .unwrap();
    let resume = authority
        .accept_public_resume(
            &owner,
            parent,
            &PublicResumeRequest {
                window: restore.window,
                sequence: 5.try_into().unwrap(),
                expected_version: intent.accepted_version,
            },
            || Ok(now + 2),
        )
        .unwrap();
    let permit = authority
        .branch_resume_permit(&plan.host, &resume, now + 3)
        .unwrap();
    assert_eq!(permit.selection.retained.as_slice(), members);
    assert!(
        authority
            .public_snapshot()
            .unwrap()
            .branch_routes
            .is_empty()
    );
    let mut receipt = BranchResumeReceipt {
        retained_receipts: members
            .iter()
            .cloned()
            .map(|member| BranchResumeMemberReceipt {
                member,
                durable_outcome: digest(94),
            })
            .collect(),
        discard_receipts: Vec::new(),
        restored_routes: Vec::new(),
        permit,
        observation: ResumeObservation {
            request: resume.clone(),
            current_request: resume.clone(),
            readiness: CurrentResumeReadiness::Observed {
                facts: CurrentReadyFacts {
                    observed_at_ms: now + 3,
                    ..facts
                },
            },
        },
    };
    let mut successor = live.clone();
    successor.execution.incarnation = receipt.permit.selection.target_incarnation;
    successor.listener = digest(96);
    let confirm = |authority: &SharedBusinessAuthority,
                   receipt: &BranchResumeReceipt,
                   routes: &[RestoreRouteIdentity]| {
        authority.confirm_branch_resume_selected(&plan.host, receipt, routes, || Ok(now + 3))
    };
    let mut partial = receipt.clone();
    partial.retained_receipts.pop();
    assert_eq!(
        confirm(&authority, &partial, std::slice::from_ref(&successor)),
        Err(PortError::Conflict)
    );
    assert_eq!(
        confirm(&authority, &receipt, std::slice::from_ref(&live)),
        Err(PortError::Conflict)
    );
    let mut old_port = successor.clone();
    old_port.port = members[0].target.port;
    assert_eq!(
        confirm(&authority, &receipt, &[old_port]),
        Err(PortError::Conflict)
    );
    assert_eq!(confirm(&authority, &receipt, &[]), Err(PortError::Conflict));
    assert!(
        authority
            .public_snapshot()
            .unwrap()
            .branch_routes
            .is_empty()
    );

    if close_during_resume {
        authority
            .revoke_branch(&owner, &members[0].selector.branch)
            .unwrap();
        assert_eq!(confirm(&authority, &receipt, &[]), Err(PortError::Conflict));
        let cleanup = authority
            .branch_resume_cleanup_work(&plan.host, &resume)
            .unwrap();
        assert_eq!(cleanup.len(), 1);
        assert_eq!(cleanup[0].member, members[0]);
        let mut wrong = cleanup[0].clone();
        wrong.member = members[1].clone();
        assert_eq!(
            authority.confirm_branch_resume_cleanup(
                &plan.host,
                &BranchResumeCleanupReceipt {
                    cleanup: wrong,
                    removed: digest(97),
                }
            ),
            Err(PortError::Conflict)
        );
        authority
            .confirm_branch_resume_cleanup(
                &plan.host,
                &BranchResumeCleanupReceipt {
                    cleanup: cleanup[0].clone(),
                    removed: digest(97),
                },
            )
            .unwrap();
        receipt.retained_receipts.remove(0);
        confirm(&authority, &receipt, &[]).unwrap();
        let view = authority.public_snapshot().unwrap();
        assert!(view.restored_routes.is_empty());
        assert_eq!(view.branch_routes.len(), 1);
        assert_eq!(view.branch_routes[0].branch, members[1].selector.branch);
        return;
    }

    confirm(&authority, &receipt, std::slice::from_ref(&successor)).unwrap();
    let view = authority.public_snapshot().unwrap();
    assert_eq!(view.restored_routes, vec![successor.clone()]);
    assert_eq!(view.branch_routes.len(), 2);
    let current = &view.branch_routes[0];
    assert_ne!(
        current.batch.incarnation,
        members[0].selector.batch.incarnation
    );
    assert_eq!(
        authority
            .authorized_branch_target(&current.operation, &current.batch, &current.branch, now + 3)
            .unwrap()
            .port,
        successor.port
    );
    assert!(
        authority
            .authorized_branch_target(
                &current.operation,
                &members[0].selector.batch,
                &current.branch,
                now + 3
            )
            .is_err()
    );

    let close = Request {
        protocol_version: sandproof_protocol::checkpoint::PROTOCOL_VERSION,
        window: restore.window,
        sequence: 6.try_into().unwrap(),
        action: Action::Close {
            expected: TargetPrecondition {
                execution: successor.execution.clone(),
                version: resume.accepted_version + successor.execution.generation.get() - 1,
            },
        },
    };
    let accepted = authority
        .accept_checkpoint_branch_close(&owner, &close, now + 4)
        .unwrap();
    let view = authority.public_snapshot().unwrap();
    assert!(view.restored_routes.is_empty());
    assert_eq!(view.branch_routes.len(), 1);
    assert_eq!(view.branch_routes[0].branch, members[1].selector.branch);
    let release = authority.pending_branch_work(now + 4).unwrap().into_iter().find(|work| {
        matches!(&work.action, BranchControlAction::Release { branch: Some(branch) } if branch == &current.branch)
    }).unwrap();
    assert_eq!(release.batch, current.batch);
    let mut stale = release.clone();
    stale.parent.incarnation = members[0].selector.batch.incarnation;
    assert_eq!(
        authority.observe_branch_work(
            &stale,
            &BranchControlReply {
                original: stale.clone(),
                status: BranchControlStatus::Released {},
            },
            now + 4
        ),
        Err(PortError::Conflict)
    );
    authority
        .observe_branch_work(
            &release,
            &BranchControlReply {
                original: release.clone(),
                status: BranchControlStatus::Released {},
            },
            now + 4,
        )
        .unwrap();
    assert_eq!(
        authority
            .accept_checkpoint_branch_close(&owner, &close, now + 5)
            .unwrap(),
        accepted
    );
}
