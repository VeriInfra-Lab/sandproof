use super::*;
use sandproof_center_service::CheckpointSaveHost;
use sandproof_controller_service::application::Clock;
use sandproof_protocol::checkpoint::host::{
    SaveAdoption, SaveCleanup, SaveDispatch, SaveGuestCleanup, SaveOutcome,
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
        Ok(Some(SaveOutcome::Cleanup(self.receipt())))
    }
}

impl CleanupHost<'_> {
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
