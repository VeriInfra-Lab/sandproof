use super::*;
use sandproof_center_service::historical_fork::guest::{
    GuestForkAction, GuestForkContext, GuestForkResult, discard_guest_fork, guest_fork_request,
    guest_fork_result,
};

use sandproof_center_service::business::{HistoricalForkObservation, HistoricalForkProvision};
use sandproof_controller_service::application::branching::BranchStartFailure;
use sandproof_protocol::{
    checkpoint::{Completion, ForkSource},
    lifecycle::PublicDestroyRequest,
};
use std::num::{NonZeroU16, NonZeroU64};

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

fn provision() -> HistoricalForkProvision {
    HistoricalForkProvision {
        batch: "historical-b".try_into().unwrap(),
        trust_domain: "training".try_into().unwrap(),
        cold_create: None,
    }
}

#[test]
fn branch_restore_uses_published_fork_member_and_leaves_sibling_authorized_after_ack_loss() {
    use sandproof_protocol::checkpoint::restore::RestorePoll;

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
                ..source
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
    let provisioning = HistoricalForkProvision {
        cold_create: Some(cached_base_parameters(&authority)),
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
fn managed_carrier_hides_root_but_sdk_connects_its_branch() {
    use sandproof_controller_service::application::ConnectCommand;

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
    app.kill(owner.as_str(), last.as_str()).unwrap();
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
