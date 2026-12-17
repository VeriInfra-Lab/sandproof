//! Coordinator orchestration for crash-safe Mode 2 -> Mode 1 winner promotion.
//!
//! All durable transitions delegate to `ControllerJournal::promote_*` (which
//! drives the verified `sandbox_controller_core::promote` state machine inside
//! `WorldTransaction`), while slow Mode 1 apply and Mode 2 winner deletion
//! callbacks execute outside the coordinator lock only after the required
//! durable precondition is persisted.

use super::{ApplicationError, ControllerApplication, ControllerHost, map_journal};
use crate::controller::PromoteJournalError;
use sandbox_controller_core::promote::{
    PromoteError, PromoteRecord, PromoteRecoveryAction, PromoteState,
    decide_promote_delete_mode2_winner,
};

fn map_promote_error(error: PromoteJournalError) -> ApplicationError {
    match error {
        PromoteJournalError::Journal(journal) => map_journal(journal),
        PromoteJournalError::Promote(promote) => match promote {
            PromoteError::InvalidWinner | PromoteError::InvalidMode1Version => {
                ApplicationError::Invalid
            }
            PromoteError::InvalidState
            | PromoteError::ConflictingWinner
            | PromoteError::Mode1NotCommitted => ApplicationError::Conflict,
        },
    }
}

impl<H: ControllerHost> ControllerApplication<H> {
    /// Load the durable `PromoteRecord` for `promote_key` (`Idle` if never started).
    ///
    /// # Errors
    /// Returns mapped journal/storage errors if the store is unreadable or corrupt.
    pub fn promote_record(&self, promote_key: &str) -> Result<PromoteRecord, ApplicationError> {
        let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        inner
            .journal
            .promote_load_record(promote_key)
            .map_err(map_journal)
    }

    /// Pin the Mode 2 winner `(branch_id, snapshot_id)` durably before Mode 1 apply.
    ///
    /// # Errors
    /// Returns [`ApplicationError::Invalid`] for zero IDs or
    /// [`ApplicationError::Conflict`] for a conflicting winner or invalid state.
    pub fn promote_pin_winner(
        &self,
        promote_key: &str,
        branch_id: u64,
        snapshot_id: u64,
    ) -> Result<PromoteRecord, ApplicationError> {
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        inner
            .journal
            .promote_pin_winner(promote_key, branch_id, snapshot_id)
            .map_err(map_promote_error)
    }

    /// Enter `Mode1Applying`, invoke `apply_mode1` outside the lock, and durably
    /// commit `Mode1Committed` at `mode1_version` while keeping Mode 2 winner pinned.
    ///
    /// Replays idempotently if already `Mode1Applying` or `Mode1Committed` at the
    /// same `mode1_version`.
    ///
    /// # Errors
    /// Returns [`ApplicationError::Invalid`] if `mode1_version == 0`,
    /// [`ApplicationError::Conflict`] on invalid state, or
    /// [`ApplicationError::Failed`] if `apply_mode1` returns an error.
    pub fn promote_apply_and_commit_mode1<F, E>(
        &self,
        promote_key: &str,
        mode1_version: u64,
        apply_mode1: F,
    ) -> Result<PromoteRecord, ApplicationError>
    where
        F: FnOnce(&PromoteRecord) -> Result<(), E>,
    {
        if mode1_version == 0 {
            return Err(ApplicationError::Invalid);
        }
        let applying = {
            let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            let current = inner
                .journal
                .promote_load_record(promote_key)
                .map_err(map_journal)?;
            if matches!(current.state, PromoteState::Mode1Committed) {
                return inner
                    .journal
                    .promote_commit_mode1(promote_key, mode1_version)
                    .map_err(map_promote_error);
            }
            inner
                .journal
                .promote_begin_mode1_apply(promote_key)
                .map_err(map_promote_error)?
        };
        if apply_mode1(&applying).is_err() {
            return Err(ApplicationError::Failed);
        }
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        inner
            .journal
            .promote_commit_mode1(promote_key, mode1_version)
            .map_err(map_promote_error)
    }

    /// Delete the Mode 2 winner ONLY after verifying the persisted record satisfies
    /// `decide_promote_delete_mode2_winner`, then durably settle to `Settled`.
    ///
    /// Replays idempotently without re-invoking `delete_mode2_winner` once `Settled`.
    ///
    /// # Errors
    /// Returns [`ApplicationError::Conflict`] if `Mode1Committed` is not durably
    /// persisted, or [`ApplicationError::Failed`] if `delete_mode2_winner` fails.
    pub fn promote_delete_mode2_winner<F, E>(
        &self,
        promote_key: &str,
        delete_mode2_winner: F,
    ) -> Result<PromoteRecord, ApplicationError>
    where
        F: FnOnce(&PromoteRecord) -> Result<(), E>,
    {
        let record = {
            let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            let current = inner
                .journal
                .promote_load_record(promote_key)
                .map_err(map_journal)?;
            if matches!(current.state, PromoteState::Settled)
                && current.mode1_durable
                && !current.winner_pinned_mode2
                && current.mode1_commit_version > 0
            {
                return inner
                    .journal
                    .promote_settle_delete_winner(promote_key)
                    .map_err(map_promote_error);
            }
            if !decide_promote_delete_mode2_winner(
                current.state,
                current.mode1_durable,
                current.winner_pinned_mode2,
            ) || current.mode1_commit_version == 0
            {
                return Err(ApplicationError::Conflict);
            }
            current
        };
        if delete_mode2_winner(&record).is_err() {
            return Err(ApplicationError::Failed);
        }
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        inner
            .journal
            .promote_settle_delete_winner(promote_key)
            .map_err(map_promote_error)
    }

    /// Inspect durable `SQLite` state and compute the deterministic crash-recovery action.
    ///
    /// # Errors
    /// Returns mapped journal/storage errors if the store is unreadable or corrupt.
    pub fn promote_recover_after_crash(
        &self,
        promote_key: &str,
    ) -> Result<(PromoteRecord, PromoteRecoveryAction), ApplicationError> {
        let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        inner
            .journal
            .promote_recover(promote_key)
            .map_err(map_journal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::tests_support::lifecycle_application as fixture;
    use crate::{CrashInjector, CrashPoint, JournalError};
    use fixture::fixture::{State, TestHost};
    use sandbox_controller_core::promote::promote_winner_recoverable;
    use std::path::Path;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    struct CrashAt(CrashPoint);

    impl CrashInjector for CrashAt {
        fn hit(&mut self, point: CrashPoint) -> Result<(), JournalError> {
            if point == self.0 {
                Err(JournalError::InjectedCrash(point))
            } else {
                Ok(())
            }
        }
    }

    fn fresh_app(db_path: &Path) -> ControllerApplication<TestHost> {
        let state = Arc::new(Mutex::new(State::default()));
        fixture::application(db_path, state, true)
    }

    fn reopen_app(db_path: &Path) -> ControllerApplication<TestHost> {
        let state = Arc::new(Mutex::new(State::default()));
        fixture::application(db_path, state, false)
    }

    #[test]
    fn crash_after_winner_pinned_reopens_resumes_mode1_apply_and_refuses_premature_delete() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("promote.db");
        let key = "sbx-promote-1";

        let app = fresh_app(&db);
        let pinned = app.promote_pin_winner(key, 101, 202).unwrap();
        assert_eq!(pinned.state, PromoteState::WinnerPinned);
        assert!(pinned.winner_pinned_mode2);
        assert!(!pinned.mode1_durable);
        drop(app); // Simulate SIGKILL right after WinnerPinned commit.

        let reopened = reopen_app(&db);
        let (rec, action) = reopened.promote_recover_after_crash(key).unwrap();
        assert_eq!(action, PromoteRecoveryAction::ResumeMode1Apply);
        assert!(rec.winner_pinned_mode2);
        assert!(!rec.mode1_durable);
        assert!(promote_winner_recoverable(rec));

        let delete_calls = AtomicUsize::new(0);
        let premature = reopened.promote_delete_mode2_winner(key, |_| {
            delete_calls.fetch_add(1, Ordering::SeqCst);
            Ok::<(), ()>(())
        });
        assert_eq!(premature, Err(ApplicationError::Conflict));
        assert_eq!(delete_calls.load(Ordering::SeqCst), 0);

        let committed = reopened
            .promote_apply_and_commit_mode1(key, 11, |_| Ok::<(), ()>(()))
            .unwrap();
        assert_eq!(committed.state, PromoteState::Mode1Committed);
        let settled = reopened
            .promote_delete_mode2_winner(key, |_| {
                delete_calls.fetch_add(1, Ordering::SeqCst);
                Ok::<(), ()>(())
            })
            .unwrap();
        assert_eq!(settled.state, PromoteState::Settled);
        assert_eq!(delete_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn crash_after_mode1_applying_reopens_preserves_pinned_winner_and_replays_to_settled() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("promote.db");
        let key = "sbx-promote-2";

        let app = fresh_app(&db);
        app.promote_pin_winner(key, 33, 44).unwrap();
        let apply_err = app.promote_apply_and_commit_mode1(key, 9, |_| Err("simulated crash"));
        assert_eq!(apply_err, Err(ApplicationError::Failed));
        drop(app); // Simulate SIGKILL while in Mode1Applying before Mode 1 commit.

        let reopened = reopen_app(&db);
        let (rec, action) = reopened.promote_recover_after_crash(key).unwrap();
        assert_eq!(rec.state, PromoteState::Mode1Applying);
        assert_eq!(action, PromoteRecoveryAction::ResumeMode1Apply);
        assert!(rec.winner_pinned_mode2);
        assert!(!rec.mode1_durable);

        let delete_calls = AtomicUsize::new(0);
        assert_eq!(
            reopened.promote_delete_mode2_winner(key, |_| {
                delete_calls.fetch_add(1, Ordering::SeqCst);
                Ok::<(), ()>(())
            }),
            Err(ApplicationError::Conflict)
        );
        assert_eq!(delete_calls.load(Ordering::SeqCst), 0);

        let committed = reopened
            .promote_apply_and_commit_mode1(key, 9, |_| Ok::<(), ()>(()))
            .unwrap();
        assert_eq!(committed.state, PromoteState::Mode1Committed);
        assert_eq!(committed.mode1_commit_version, 9);
        let settled = reopened
            .promote_delete_mode2_winner(key, |_| {
                delete_calls.fetch_add(1, Ordering::SeqCst);
                Ok::<(), ()>(())
            })
            .unwrap();
        assert_eq!(settled.state, PromoteState::Settled);
        assert_eq!(delete_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn crash_after_mode1_committed_reopens_resumes_delete_and_settles() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("promote.db");
        let key = "sbx-promote-3";

        let app = fresh_app(&db);
        app.promote_pin_winner(key, 77, 88).unwrap();
        let committed = app
            .promote_apply_and_commit_mode1(key, 42, |_| Ok::<(), ()>(()))
            .unwrap();
        assert_eq!(committed.state, PromoteState::Mode1Committed);
        assert!(committed.mode1_durable);
        assert!(committed.winner_pinned_mode2);
        drop(app); // Simulate SIGKILL right after Mode1Committed before Mode 2 delete.

        let reopened = reopen_app(&db);
        let (rec, action) = reopened.promote_recover_after_crash(key).unwrap();
        assert_eq!(rec.state, PromoteState::Mode1Committed);
        assert_eq!(action, PromoteRecoveryAction::ResumeDeleteMode2Winner);
        assert!(rec.mode1_durable);
        assert!(rec.winner_pinned_mode2);

        let delete_calls = AtomicUsize::new(0);
        let settled = reopened
            .promote_delete_mode2_winner(key, |pinned| {
                assert_eq!(pinned.winner_branch_id, 77);
                assert_eq!(pinned.winner_snapshot_id, 88);
                delete_calls.fetch_add(1, Ordering::SeqCst);
                Ok::<(), ()>(())
            })
            .unwrap();
        assert_eq!(settled.state, PromoteState::Settled);
        assert!(settled.mode1_durable);
        assert!(!settled.winner_pinned_mode2);
        assert_eq!(delete_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn crash_after_settled_reopens_and_replays_without_double_delete() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("promote.db");
        let key = "sbx-promote-4";

        let app = fresh_app(&db);
        app.promote_pin_winner(key, 50, 60).unwrap();
        app.promote_apply_and_commit_mode1(key, 3, |_| Ok::<(), ()>(()))
            .unwrap();
        let delete_calls = AtomicUsize::new(0);
        app.promote_delete_mode2_winner(key, |_| {
            delete_calls.fetch_add(1, Ordering::SeqCst);
            Ok::<(), ()>(())
        })
        .unwrap();
        drop(app); // Simulate SIGKILL after Settled.

        let reopened = reopen_app(&db);
        let (rec, action) = reopened.promote_recover_after_crash(key).unwrap();
        assert_eq!(rec.state, PromoteState::Settled);
        assert_eq!(action, PromoteRecoveryAction::AlreadySettled);
        assert!(rec.mode1_durable);
        assert!(!rec.winner_pinned_mode2);

        let replayed = reopened
            .promote_delete_mode2_winner(key, |_| {
                delete_calls.fetch_add(1, Ordering::SeqCst);
                Ok::<(), ()>(())
            })
            .unwrap();
        assert_eq!(replayed, rec);
        assert_eq!(delete_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn refuses_delete_mode2_winner_before_mode1_committed_or_when_not_durable() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("promote.db");
        let key = "sbx-promote-5";

        let app = fresh_app(&db);
        let delete_calls = AtomicUsize::new(0);
        assert_eq!(
            app.promote_delete_mode2_winner(key, |_| {
                delete_calls.fetch_add(1, Ordering::SeqCst);
                Ok::<(), ()>(())
            }),
            Err(ApplicationError::Conflict)
        );
        app.promote_pin_winner(key, 5, 6).unwrap();
        {
            let mut inner = app.inner.lock().unwrap();
            inner.journal.promote_begin_mode1_apply(key).unwrap();
            let err = inner
                .journal
                .promote_commit_mode1_with_crash(key, 1, &mut CrashAt(CrashPoint::BeforeCommit))
                .unwrap_err();
            assert!(matches!(
                err,
                PromoteJournalError::Journal(JournalError::InjectedCrash(CrashPoint::BeforeCommit))
            ));
        }
        assert_eq!(
            app.promote_record(key).unwrap().state,
            PromoteState::Mode1Applying
        );
        assert!(!app.promote_record(key).unwrap().mode1_durable);
        assert_eq!(
            app.promote_delete_mode2_winner(key, |_| {
                delete_calls.fetch_add(1, Ordering::SeqCst);
                Ok::<(), ()>(())
            }),
            Err(ApplicationError::Conflict)
        );
        assert_eq!(delete_calls.load(Ordering::SeqCst), 0);
    }
}
