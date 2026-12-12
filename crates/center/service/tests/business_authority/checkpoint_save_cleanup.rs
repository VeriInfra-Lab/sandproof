use super::*;
use sandproof_center_service::CheckpointSaveHost;
use sandproof_controller_service::application::Clock;
use sandproof_protocol::checkpoint::host::{
    SaveAdoption, SaveCleanup, SaveDispatch, SaveExitCleanup, SaveGuestCleanup, SaveOutcome,
};
use std::{
    cell::{Cell, RefCell},
    sync::Arc,
};

pub(super) struct FixedClock;
impl Clock for FixedClock {
    fn now_ms(&self) -> Result<i64, PortError> {
        Ok(i64::try_from(NOW).unwrap())
    }
}

#[derive(Default)]
pub(super) struct CleanupHost<'a> {
    original: RefCell<Option<SaveDispatch>>,
    recovered_claim: bool,
    complete: Cell<bool>,
    source_exited: Cell<bool>,
    lose_commit_reply: Cell<Option<&'a reply_loss::ReplyLoss>>,
}

impl CheckpointSaveHost for CleanupHost<'_> {
    fn send_save(&self, _: &SaveDispatch) -> Result<Option<SaveAdoption>, PortError> {
        unreachable!()
    }

    fn observe_save(&self, _: &SaveDispatch) -> Result<Option<SaveAdoption>, PortError> {
        unreachable!()
    }

    fn save_outcome(
        &self,
        dispatch: &SaveDispatch,
        initial: bool,
    ) -> Result<Option<SaveOutcome>, PortError> {
        if initial {
            assert!(
                !self.recovered_claim,
                "a recovered claim cannot dispatch again"
            );
            assert!(self.original.replace(Some(dispatch.clone())).is_none());
            return Err(PortError::OutcomeUnknown);
        }
        if self.recovered_claim && self.original.borrow().is_none() {
            self.original.replace(Some(dispatch.clone()));
        }
        assert_eq!(self.original.borrow().as_ref(), Some(dispatch));
        if let Some(proxy) = self.lose_commit_reply.take() {
            proxy.lose_after(1);
        }
        if self.source_exited.get() {
            return Ok(Some(SaveOutcome::SourceExited(Box::new(
                self.exit_receipt(),
            ))));
        }
        Ok(Some(SaveOutcome::Cleanup(self.receipt())))
    }
}

impl CleanupHost<'_> {
    pub(super) fn observe_recovered_claim() -> Self {
        Self {
            recovered_claim: true,
            ..Self::default()
        }
    }

    pub(super) fn complete_guest_cleanup(&self) {
        self.complete.set(true);
    }

    fn exit_receipt(&self) -> SaveExitCleanup {
        let dispatch = self.original.borrow();
        let original = dispatch.as_ref().unwrap();
        SaveExitCleanup {
            intent: original.intent.clone(),
            parent: original.parent.clone(),
            source_exit: digest(6),
            storage_released: digest(7),
            staging_retired: digest(8),
            prior_host_cleanup: Some(self.receipt()),
        }
    }

    fn receipt(&self) -> SaveCleanup {
        SaveCleanup {
            intent: self.original.borrow().as_ref().unwrap().intent.clone(),
            manifest: digest(2),
            host_cleanup: digest(3),
            guest: self.complete.get().then(|| SaveGuestCleanup {
                staging_retired: digest(4),
                source_continues: digest(5),
            }),
        }
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one Redis history and the two lost CAS replies"
)]
fn save_cleanup_retains_quota_until_original_guest_closure() {
    let mut fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, limit, owner, expected) = running(&fixture, &proxy);
    let (request, allocation, checkpoint) = save(&expected, 1, "failed-save");
    let (next, next_allocation, _) = save(&expected, 2, "next-save");
    let original = authority
        .accept_checkpoint_operation(&owner, &request, allocation, NOW)
        .unwrap()
        .operation;
    let (_, app, _) = templates::application(&authority, false);
    let app = app.with_clock(Arc::new(FixedClock));
    let host = CleanupHost::default();
    assert_eq!(
        app.drive_checkpoint_save(&original, &host),
        Err(PortError::OutcomeUnknown)
    );
    host.lose_commit_reply.set(Some(&proxy));
    assert_eq!(
        app.drive_checkpoint_save(&original, &host),
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(
        authority.query_checkpoint_operation(&owner, request.window, request.sequence, NOW),
        Err(PortError::OutcomeUnknown)
    );

    drop(app);
    drop(authority);
    fixture.stop();
    fixture.start();
    let (redis, _) = RedisLedger::open(
        engine::endpoint(proxy.address),
        Engine::config(limit),
        fixture.lease(),
    )
    .unwrap();
    let mut authority = SharedBusinessAuthority::new(CenterAuthority::attach(redis).unwrap());
    let (_, app, _) = templates::application(&authority, false);
    let app = app.with_clock(Arc::new(FixedClock));
    let query = |authority: &SharedBusinessAuthority| {
        authority.query_checkpoint_operation(&owner, request.window, request.sequence, NOW)
    };
    assert_eq!(query(&authority).unwrap().outcome, Outcome::CleaningUp {});
    app.drive_checkpoint_save(&original, &host).unwrap();
    assert_eq!(
        authority.query_checkpoint(&owner, &checkpoint, NOW),
        Err(PortError::NotFound)
    );
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &next, next_allocation.clone(), NOW),
        Err(PortError::QuotaExceeded)
    );

    host.complete.set(true);
    let receipt = host.receipt();
    let mut foreign_node = receipt.intent.node.clone();
    foreign_node.node_generation = 2.try_into().unwrap();
    assert_eq!(
        authority.observe_checkpoint_save_cleanup(&foreign_node, &receipt, NOW),
        Err(PortError::Conflict)
    );
    let mut changed = receipt.clone();
    changed.manifest = digest(99);
    assert_eq!(
        authority.observe_checkpoint_save_cleanup(&receipt.intent.node, &changed, NOW),
        Err(PortError::Conflict)
    );
    changed.manifest = receipt.manifest;
    changed.host_cleanup = digest(98);
    assert_eq!(
        authority.observe_checkpoint_save_cleanup(&receipt.intent.node, &changed, NOW),
        Err(PortError::Conflict)
    );
    let mut missing_source = receipt.clone();
    missing_source.guest.as_mut().unwrap().source_continues = digest(0);
    assert_eq!(
        authority.observe_checkpoint_save_cleanup(&receipt.intent.node, &missing_source, NOW),
        Err(PortError::Conflict)
    );
    let legacy = CheckpointReceipt {
        plan: authority.checkpoint_reconciliation(&original).unwrap(),
        disposition: HostDisposition::Cleaned {
            reason: Failure::CaptureFailed,
            evidence: digest(77),
        },
    };
    assert_eq!(
        authority.observe_checkpoint_operation(&receipt.intent.node, &legacy, NOW),
        Err(PortError::Conflict)
    );

    host.lose_commit_reply.set(Some(&proxy));
    assert_eq!(
        app.drive_checkpoint_save(&original, &host),
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(query(&authority), Err(PortError::OutcomeUnknown));
    authority.recover().unwrap();
    let terminal = query(&authority).unwrap();
    assert_eq!(
        terminal.outcome,
        Outcome::Failed {
            reason: Failure::CaptureFailed
        }
    );
    authority
        .observe_checkpoint_save_cleanup(&receipt.intent.node, &receipt, NOW + 1)
        .unwrap();
    assert_eq!(query(&authority), Ok(terminal));
    let mut changed_final = receipt.clone();
    changed_final.guest.as_mut().unwrap().staging_retired = digest(42);
    assert_eq!(
        authority.observe_checkpoint_save_cleanup(&receipt.intent.node, &changed_final, NOW),
        Err(PortError::Conflict)
    );
    assert!(
        authority
            .accept_checkpoint_operation(&owner, &next, next_allocation, NOW)
            .is_ok()
    );
}

#[test]
fn first_complete_save_cleanup_is_durable_before_terminal_result() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, _, owner, expected) = running(&fixture, &proxy);
    let (request, allocation, _) = save(&expected, 1, "failed-before-readback");
    let key = authority
        .accept_checkpoint_operation(&owner, &request, allocation, NOW)
        .unwrap()
        .operation;
    let (_, app, _) = templates::application(&authority, false);
    let app = app.with_clock(Arc::new(FixedClock));
    let host = CleanupHost::default();
    assert_eq!(
        app.drive_checkpoint_save(&key, &host),
        Err(PortError::OutcomeUnknown)
    );
    host.complete.set(true);
    let outcome = || {
        authority
            .query_checkpoint_operation(&owner, request.window, request.sequence, NOW)
            .unwrap()
            .outcome
    };
    app.drive_checkpoint_save(&key, &host).unwrap();
    assert_eq!(outcome(), Outcome::CleaningUp {});
    app.drive_checkpoint_save(&key, &host).unwrap();
    assert_eq!(
        outcome(),
        Outcome::Failed {
            reason: Failure::CaptureFailed
        }
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one original Save, exact Destroy and Redis restart"
)]
fn ended_save_requires_exact_destroy_and_replays_after_lost_cas_reply() {
    use sandproof_protocol::lifecycle::{
        PublicDestroyRequest, TerminalLifecycleObservation, TerminalStatus,
    };

    let mut fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, limit, owner, expected) = running(&fixture, &proxy);
    let retained = adopt_small(&authority, &owner, &expected, 1, "retained-sibling", vec![]);
    let (request, mut allocation, failed) = save(&expected, 2, "ended-save");
    let Allocation::Save { storage_bytes, .. } = &mut allocation else {
        unreachable!()
    };
    *storage_bytes = 70;
    let accepted = authority
        .accept_checkpoint_operation(&owner, &request, allocation.clone(), NOW)
        .unwrap();
    let (_, app, _) = templates::application(&authority, false);
    let app = app.with_clock(Arc::new(FixedClock));
    let host = CleanupHost::default();
    assert_eq!(
        app.drive_checkpoint_save(&accepted.operation, &host),
        Err(PortError::OutcomeUnknown)
    );
    let receipt = host.exit_receipt();
    let node = receipt.intent.node.clone();
    assert_eq!(
        authority.observe_checkpoint_save_exit_cleanup(&node, &receipt, NOW),
        Err(PortError::Conflict)
    );
    app.drive_checkpoint_save(&accepted.operation, &host)
        .unwrap();
    assert_eq!(
        authority.observe_checkpoint_save_exit_cleanup(&node, &receipt, NOW),
        Err(PortError::Conflict)
    );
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
    assert_eq!(
        authority.observe_checkpoint_save_exit_cleanup(&node, &receipt, NOW),
        Err(PortError::Conflict)
    );
    authority
        .accept_lifecycle_terminal_observation(
            &TerminalLifecycleObservation {
                request: destroy,
                status: TerminalStatus::Cleaned,
            },
            NOW,
        )
        .unwrap();
    let mut foreign = node.clone();
    foreign.node_generation = 2.try_into().unwrap();
    assert_eq!(
        authority.observe_checkpoint_save_exit_cleanup(&foreign, &receipt, NOW),
        Err(PortError::Conflict)
    );
    let mut wrong_parent = receipt.clone();
    wrong_parent.parent.incarnation = 2.try_into().unwrap();
    let mut wrong_generation = receipt.clone();
    let Action::Checkpoint { expected, .. } = &mut wrong_generation.intent.request.action else {
        unreachable!()
    };
    expected.execution.generation = 2.try_into().unwrap();
    let mut wrong_cleanup = receipt.clone();
    wrong_cleanup.prior_host_cleanup.as_mut().unwrap().manifest = digest(91);
    let mut incomplete = receipt.clone();
    incomplete.staging_retired = digest(0);
    for wrong in [
        &wrong_parent,
        &wrong_generation,
        &wrong_cleanup,
        &incomplete,
    ] {
        assert_eq!(
            authority.observe_checkpoint_save_exit_cleanup(&node, wrong, NOW),
            Err(PortError::Conflict)
        );
    }
    let plan = authority
        .checkpoint_reconciliation(&accepted.operation)
        .unwrap();
    let generic = CheckpointReceipt {
        plan: plan.clone(),
        disposition: HostDisposition::Cleaned {
            reason: Failure::TargetEnded,
            evidence: digest(9),
        },
    };
    assert_eq!(
        authority.observe_checkpoint_operation(&node, &generic, NOW),
        Err(PortError::Conflict)
    );
    let query = |authority: &SharedBusinessAuthority| {
        authority.query_checkpoint_operation(&owner, request.window, request.sequence, NOW + 1)
    };
    assert_eq!(query(&authority).unwrap().outcome, Outcome::CleaningUp {});
    host.source_exited.set(true);
    host.lose_commit_reply.set(Some(&proxy));
    assert_eq!(
        app.drive_checkpoint_save(&accepted.operation, &host),
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(query(&authority), Err(PortError::OutcomeUnknown));
    drop((app, authority));
    fixture.stop();
    fixture.start();
    let (redis, _) = RedisLedger::open(
        engine::endpoint(proxy.address),
        Engine::config(limit),
        fixture.lease(),
    )
    .unwrap();
    let authority = SharedBusinessAuthority::new(CenterAuthority::attach(redis).unwrap());
    let terminal = query(&authority).unwrap();
    assert_eq!(
        terminal.outcome,
        Outcome::Failed {
            reason: Failure::TargetEnded
        }
    );
    authority
        .observe_checkpoint_save_exit_cleanup(&node, &receipt, NOW + 1)
        .unwrap();
    assert_eq!(query(&authority), Ok(terminal));
    let mut changed_replay = receipt;
    changed_replay.source_exit = digest(99);
    assert_eq!(
        authority.observe_checkpoint_save_exit_cleanup(&node, &changed_replay, NOW + 1),
        Err(PortError::Conflict)
    );
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &request, allocation, NOW + 1),
        Ok(accepted)
    );
    assert_eq!(
        authority.query_checkpoint(&owner, &failed, NOW + 1),
        Err(PortError::NotFound)
    );
    assert!(
        authority
            .query_checkpoint(&owner, &retained, NOW + 1)
            .is_ok()
    );
    let late_adoption = CheckpointReceipt {
        plan,
        disposition: HostDisposition::Adopted {
            manifest: digest(7),
            adoption: digest(8),
            reserved_bytes: 70,
            physical_parents: Vec::new(),
        },
    };
    assert_eq!(
        authority.observe_checkpoint_operation(&node, &late_adoption, NOW + 1),
        Err(PortError::Conflict)
    );
}

#[test]
fn ended_save_observes_original_key_after_parent_history_retires() {
    assert_ended_save_after_parent_history_retires(true);
}

#[test]
fn ended_save_recovers_lost_first_host_cleanup_after_parent_history_retires() {
    assert_ended_save_after_parent_history_retires(false);
}

fn retire_save_parent_history(
    authority: &SharedBusinessAuthority,
    owner: &TenantId,
    session: &sandproof_protocol::lifecycle::SessionId,
    terminal: sandproof_protocol::lifecycle::TerminalLifecycleObservation,
    now: u64,
) {
    use sandproof_protocol::lifecycle::{ClosedLifecycleWindow, ConfirmedLifecycleResult};

    authority
        .confirm_terminal(&ConfirmedLifecycleResult {
            result: terminal.clone(),
        })
        .unwrap();
    authority.begin_close(&terminal, now).unwrap();
    authority
        .apply_close_ack(
            &ClosedLifecycleWindow {
                retired_through: terminal.request.retention.window,
                terminal,
            },
            now,
        )
        .unwrap();
    assert!(
        authority
            .snapshot()
            .unwrap()
            .center
            .lifecycle_session(owner, session)
            .is_none()
    );
}

fn assert_ended_save_after_parent_history_retires(first_cleanup_confirmed: bool) {
    use sandproof_protocol::lifecycle::PublicDestroyRequest;

    struct At(u64);
    impl Clock for At {
        fn now_ms(&self) -> Result<i64, PortError> {
            i64::try_from(self.0).map_err(|_| PortError::Invalid)
        }
    }

    let mut fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, limit, owner, expected) = running(&fixture, &proxy);
    let (request, allocation, failed) = save(&expected, 1, "save-parent-retirement");
    let accepted = authority
        .accept_checkpoint_operation(&owner, &request, allocation, NOW)
        .unwrap();
    let (_, app, _) = templates::application(&authority, false);
    let app = app.with_clock(Arc::new(FixedClock));
    let host = CleanupHost::default();
    assert_eq!(
        app.drive_checkpoint_save(&accepted.operation, &host),
        Err(PortError::OutcomeUnknown)
    );
    if first_cleanup_confirmed {
        app.drive_checkpoint_save(&accepted.operation, &host)
            .unwrap();
    }
    let session = expected.execution.session;
    let destroy = authority
        .accept_public_destroy(
            &owner,
            session.clone(),
            &PublicDestroyRequest {
                window: request.window,
                sequence: 2.try_into().unwrap(),
                expected_version: expected.version,
            },
        )
        .unwrap();
    let terminal = cleaned_observation(&destroy);
    authority
        .accept_lifecycle_terminal_observation(&terminal, NOW)
        .unwrap();
    let now = NOW + 4_000;
    retire_save_parent_history(&authority, &owner, &session, terminal, now);
    drop((app, authority));
    fixture.stop();
    fixture.start();
    let (redis, _) = RedisLedger::open(
        engine::endpoint(proxy.address),
        Engine::config(limit),
        fixture.lease(),
    )
    .unwrap();
    let authority = SharedBusinessAuthority::new(CenterAuthority::attach(redis).unwrap());
    let (_, app, _) = templates::application(&authority, false);
    let app = app.with_clock(Arc::new(At(now)));
    let query = || {
        authority
            .query_checkpoint_operation(&owner, request.window, request.sequence, now)
            .unwrap()
    };
    let before = if first_cleanup_confirmed {
        Outcome::CleaningUp {}
    } else {
        Outcome::Reconciling {}
    };
    assert_eq!(query().outcome, before);
    host.source_exited.set(true);
    app.drive_checkpoint_save(&accepted.operation, &host)
        .unwrap();
    if !first_cleanup_confirmed {
        assert_eq!(query().outcome, Outcome::CleaningUp {});
        app.drive_checkpoint_save(&accepted.operation, &host)
            .unwrap();
    }
    assert_eq!(
        query().outcome,
        Outcome::Failed {
            reason: Failure::TargetEnded
        }
    );
    let proof = host.exit_receipt();
    authority
        .observe_checkpoint_save_exit_cleanup(&proof.intent.node, &proof, now + 1)
        .unwrap();
    assert_eq!(
        authority.query_checkpoint(&owner, &failed, now),
        Err(PortError::NotFound)
    );
}

#[test]
fn ended_branch_save_requires_the_original_member_release() {
    use sandproof_controller_service::application::branching::{
        BranchControlAction, BranchControlReply, BranchControlStatus, PublicBranchBatchRequest,
    };

    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, _, owner, mut expected) = running_with_fanout(&fixture, &proxy, 3);
    let batch = authority
        .reserve_branch_batch(
            &owner,
            expected.execution.session.clone(),
            PublicBranchBatchRequest {
                window: 1.try_into().unwrap(),
                sequence: 1.try_into().unwrap(),
                expected_version: expected.version,
                checkpoint: "save-fork-source".try_into().unwrap(),
                count: 3.try_into().unwrap(),
            },
            "failed-branch-save".try_into().unwrap(),
            NOW,
        )
        .unwrap();
    let start = authority.pending_branch_work(NOW).unwrap().remove(0);
    authority
        .publish_branch_batch(&batch.operation, &start.batch, &start.targets, NOW)
        .unwrap();
    let branch = &start.targets[0].sandbox;
    expected.execution.target = TargetId::Branch {
        branch: branch.clone(),
    };
    let (request, allocation, _) = save(&expected, 2, "failed-branch-member");
    let operation = authority
        .accept_checkpoint_operation(&owner, &request, allocation, NOW)
        .unwrap()
        .operation;
    let (_, app, _) = templates::application(&authority, false);
    let app = app.with_clock(Arc::new(FixedClock));
    let host = CleanupHost::default();
    assert_eq!(
        app.drive_checkpoint_save(&operation, &host),
        Err(PortError::OutcomeUnknown)
    );
    app.drive_checkpoint_save(&operation, &host).unwrap();
    let mut receipt = host.exit_receipt();
    let close = |member: &sandproof_protocol::SandboxId| {
        authority.revoke_branch(&owner, member).unwrap();
        let request = authority.pending_branch_work(NOW).unwrap().into_iter().find(|work| {
            matches!(&work.action, BranchControlAction::Release { branch: Some(id) } if id == member)
        }).unwrap();
        let reply = BranchControlReply {
            original: request.clone(),
            status: BranchControlStatus::Released {},
        };
        authority
            .observe_branch_work(&request, &reply, NOW)
            .unwrap();
    };
    close(&start.targets[1].sandbox);
    assert_eq!(
        authority.observe_checkpoint_save_exit_cleanup(&receipt.intent.node, &receipt, NOW),
        Err(PortError::Conflict)
    );
    close(branch);
    let original_incarnation = receipt.parent.incarnation;
    receipt.parent.incarnation = (original_incarnation.get() + 1).try_into().unwrap();
    assert_eq!(
        authority.observe_checkpoint_save_exit_cleanup(&receipt.intent.node, &receipt, NOW),
        Err(PortError::Conflict)
    );
    host.source_exited.set(true);
    app.drive_checkpoint_save(&operation, &host).unwrap();
    assert_eq!(
        authority
            .query_checkpoint_operation(&owner, request.window, request.sequence, NOW)
            .unwrap()
            .outcome,
        Outcome::Failed {
            reason: Failure::TargetEnded
        }
    );
    assert!(
        authority
            .authorized_branch_target(
                &batch.operation,
                &start.batch,
                &start.targets[2].sandbox,
                NOW
            )
            .is_ok()
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "exact Create, Unload, Resume, failed Save and Destroy share one Redis history"
)]
fn ended_resumed_save_requires_destroy_of_the_resumed_incarnation() {
    use sandproof_protocol::lifecycle::{
        CurrentCreateReadiness, CurrentResumeReadiness, PublicDestroyRequest, PublicResumeRequest,
        PublicUnloadRequest, ResumeObservation, UnloadObservation, UnloadOutcome, UnloadedFacts,
    };

    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let owner = "8".try_into().unwrap();
    let (mut authority, _) =
        checkpoint_authority(&fixture, &proxy, 8, 2, &["8"], Vec::new(), false);
    let mut expected = running_target(&mut authority, &owner);
    let session = expected.execution.session.clone();
    let binding = authority.snapshot().unwrap();
    let record = binding.center.lifecycle_session(&owner, &session).unwrap();
    let create = record.current_execution_origin().unwrap();
    let observed = observed_ready(create);
    let unload = authority
        .accept_public_unload(
            &owner,
            &session,
            &PublicUnloadRequest {
                window: 1.try_into().unwrap(),
                sequence: 2.try_into().unwrap(),
                expected_version: expected.version,
            },
            &observed,
            NOW,
        )
        .unwrap();
    let LifecycleOperation::Unload {
        source_incarnation,
        capture,
    } = unload.request.operation.clone()
    else {
        unreachable!()
    };
    let CurrentCreateReadiness::Observed { mut facts } = observed.readiness else {
        unreachable!()
    };
    authority
        .accept_lifecycle_unload_observation(
            &UnloadObservation {
                request: unload,
                outcome: UnloadOutcome::Unloaded {
                    facts: UnloadedFacts {
                        source_incarnation,
                        capture,
                        manifest_digest: digest(13),
                        material_bytes: 7,
                        started_at_ms: facts.started_at_ms,
                        end_at_ms: facts.end_at_ms,
                        max_end_at_ms: facts.max_end_at_ms,
                        startup_deadline_ms: facts.startup_deadline_ms,
                    },
                },
            },
            NOW,
        )
        .unwrap();
    let resume = authority
        .accept_public_resume(
            &owner,
            &session,
            &PublicResumeRequest {
                window: 1.try_into().unwrap(),
                sequence: 3.try_into().unwrap(),
                expected_version: 2,
            },
            || Ok(NOW),
        )
        .unwrap();
    let LifecycleOperation::Resume {
        target_incarnation, ..
    } = resume.request.operation
    else {
        unreachable!()
    };
    assert_ne!(source_incarnation, target_incarnation);
    expected.version = resume.accepted_version;
    expected.execution.incarnation = target_incarnation;
    facts.observed_at_ms = NOW;
    authority
        .accept_lifecycle_resume_observation(&ResumeObservation {
            request: resume.clone(),
            current_request: resume,
            readiness: CurrentResumeReadiness::Observed { facts },
        })
        .unwrap();
    let (request, allocation, _) = save(&expected, 4, "failed-resumed-save");
    let operation = authority
        .accept_checkpoint_operation(&owner, &request, allocation, NOW)
        .unwrap()
        .operation;
    let (_, app, _) = templates::application(&authority, false);
    let app = app.with_clock(Arc::new(FixedClock));
    let host = CleanupHost::default();
    assert_eq!(
        app.drive_checkpoint_save(&operation, &host),
        Err(PortError::OutcomeUnknown)
    );
    app.drive_checkpoint_save(&operation, &host).unwrap();
    let destroy = authority
        .accept_public_destroy(
            &owner,
            session,
            &PublicDestroyRequest {
                window: request.window,
                sequence: 5.try_into().unwrap(),
                expected_version: expected.version,
            },
        )
        .unwrap();
    authority
        .accept_lifecycle_terminal_observation(&cleaned_observation(&destroy), NOW)
        .unwrap();
    let mut old = host.exit_receipt();
    assert_eq!(old.parent.incarnation, target_incarnation);
    assert_eq!(old.parent.operation.sequence.get(), 3);
    old.parent.incarnation = source_incarnation;
    assert_eq!(
        authority.observe_checkpoint_save_exit_cleanup(&old.intent.node, &old, NOW),
        Err(PortError::Conflict)
    );
    assert_eq!(
        authority
            .query_checkpoint_operation(&owner, request.window, request.sequence, NOW)
            .unwrap()
            .outcome,
        Outcome::CleaningUp {}
    );
    host.source_exited.set(true);
    app.drive_checkpoint_save(&operation, &host).unwrap();
    assert_eq!(
        authority
            .query_checkpoint_operation(&owner, request.window, request.sequence, NOW)
            .unwrap()
            .outcome,
        Outcome::Failed {
            reason: Failure::TargetEnded
        }
    );
}
