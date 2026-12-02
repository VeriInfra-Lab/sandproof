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

struct FixedClock;
impl Clock for FixedClock {
    fn now_ms(&self) -> Result<i64, PortError> {
        Ok(i64::try_from(NOW).unwrap())
    }
}

#[derive(Default)]
struct CleanupHost<'a> {
    original: RefCell<Option<SaveDispatch>>,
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
            assert!(self.original.replace(Some(dispatch.clone())).is_none());
            return Err(PortError::OutcomeUnknown);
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

fn assert_ended_save_after_parent_history_retires(first_cleanup_confirmed: bool) {
    use sandproof_protocol::lifecycle::{
        ClosedLifecycleWindow, ConfirmedLifecycleResult, PublicDestroyRequest,
    };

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
    authority
        .confirm_terminal(&ConfirmedLifecycleResult {
            result: terminal.clone(),
        })
        .unwrap();
    let now = NOW + 4_000;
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
            .lifecycle_session(&owner, &session)
            .is_none()
    );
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
