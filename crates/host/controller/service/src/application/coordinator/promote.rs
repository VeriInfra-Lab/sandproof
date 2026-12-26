//! Coordinator orchestration for crash-safe Mode 2 -> Mode 1 winner promotion.
//!
//! All durable transitions delegate to `ControllerJournal::promote_*` (which
//! drives the verified `sandbox_controller_core::promote` state machine inside
//! `WorldTransaction`), while slow Mode 1 apply and Mode 2 winner deletion
//! callbacks execute outside the coordinator lock only after the required
//! durable precondition is persisted.

use super::{ApplicationError, ControllerApplication, ControllerHost, map_journal};
use crate::controller::{PromoteBindingMetadata, PromoteJournalError};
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

    /// Load the durable `PromoteRecord` and optional diff binding metadata for `promote_key`.
    ///
    /// # Errors
    /// Returns mapped journal/storage errors if the store is unreadable or corrupt.
    pub fn promote_record_with_metadata(
        &self,
        promote_key: &str,
    ) -> Result<(PromoteRecord, Option<PromoteBindingMetadata>), ApplicationError> {
        let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        inner
            .journal
            .promote_load_with_metadata(promote_key)
            .map_err(map_journal)
    }

    /// Pin the Mode 2 winner `(branch_id, snapshot_id)` together with verified
    /// diff binding metadata `(diff_digest, diff_bytes)`.
    ///
    /// # Errors
    /// Returns [`ApplicationError::Invalid`] for zero IDs or
    /// [`ApplicationError::Conflict`] on conflicting winner/metadata or invalid state.
    pub fn promote_pin_winner_with_digest(
        &self,
        promote_key: &str,
        branch_id: u64,
        snapshot_id: u64,
        diff_digest: [u8; 32],
        diff_bytes: u64,
    ) -> Result<(PromoteRecord, PromoteBindingMetadata), ApplicationError> {
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        inner
            .journal
            .promote_pin_winner_with_digest(
                promote_key,
                branch_id,
                snapshot_id,
                diff_digest,
                diff_bytes,
            )
            .map_err(map_promote_error)
    }

    /// Transition `WinnerPinned` -> `Mode1Applying` only if persisted metadata
    /// matches `(expected_digest, expected_bytes)`.
    ///
    /// # Errors
    /// Returns [`ApplicationError::Conflict`] on metadata mismatch or invalid state.
    pub fn promote_begin_mode1_apply_checked(
        &self,
        promote_key: &str,
        expected_digest: [u8; 32],
        expected_bytes: u64,
    ) -> Result<(PromoteRecord, PromoteBindingMetadata), ApplicationError> {
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        inner
            .journal
            .promote_begin_mode1_apply_checked(promote_key, expected_digest, expected_bytes)
            .map_err(map_promote_error)
    }

    /// Atomically persist `diff_applied = true` while in `Mode1Applying` for
    /// matching `(expected_digest, expected_bytes)`.
    ///
    /// # Errors
    /// Returns [`ApplicationError::Conflict`] on metadata mismatch or invalid state.
    pub fn promote_mark_diff_applied(
        &self,
        promote_key: &str,
        expected_digest: [u8; 32],
        expected_bytes: u64,
    ) -> Result<(PromoteRecord, PromoteBindingMetadata), ApplicationError> {
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        inner
            .journal
            .promote_mark_diff_applied(promote_key, expected_digest, expected_bytes)
            .map_err(map_promote_error)
    }

    /// Commit Mode 1 at `mode1_version` only after verifying metadata matches
    /// `(expected_digest, expected_bytes)` and `diff_applied == true`.
    ///
    /// # Errors
    /// Returns [`ApplicationError::Invalid`] if `mode1_version == 0` or
    /// [`ApplicationError::Conflict`] on metadata mismatch, unapplied diff, or invalid state.
    pub fn promote_commit_verified_mode1(
        &self,
        promote_key: &str,
        mode1_version: u64,
        expected_digest: [u8; 32],
        expected_bytes: u64,
    ) -> Result<(PromoteRecord, PromoteBindingMetadata), ApplicationError> {
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        inner
            .journal
            .promote_commit_verified_mode1(
                promote_key,
                mode1_version,
                expected_digest,
                expected_bytes,
            )
            .map_err(map_promote_error)
    }

    /// Verify `diff_applied` when metadata exists, run `promote_delete_mode2_winner`,
    /// and reload `(PromoteRecord, Option<PromoteBindingMetadata>)` under lock.
    ///
    /// # Errors
    /// Returns [`ApplicationError::Conflict`] if preconditions fail (including
    /// `diff_applied == false` when metadata exists) or [`ApplicationError::Failed`]
    /// if `delete_mode2_winner` fails.
    pub fn promote_settle_with_metadata<F, E>(
        &self,
        promote_key: &str,
        delete_mode2_winner: F,
    ) -> Result<(PromoteRecord, Option<PromoteBindingMetadata>), ApplicationError>
    where
        F: FnOnce(&PromoteRecord) -> Result<(), E>,
    {
        {
            let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            let (_, meta) = inner
                .journal
                .promote_load_with_metadata(promote_key)
                .map_err(map_journal)?;
            if let Some(meta) = meta
                && !meta.diff_applied
            {
                return Err(ApplicationError::Conflict);
            }
        }
        let _settled = self.promote_delete_mode2_winner(promote_key, delete_mode2_winner)?;
        let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        let (record, meta) = inner
            .journal
            .promote_load_with_metadata(promote_key)
            .map_err(map_journal)?;
        if let Some(meta) = meta
            && !meta.diff_applied
        {
            return Err(ApplicationError::Conflict);
        }
        Ok((record, meta))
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

    #[test]
    fn verified_metadata_rejects_altered_digest_or_bytes_on_replay() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("promote-meta-conflict.db");
        let key = "sess-1:1:1";
        let digest = [0x42; 32];
        let other_digest = [0x99; 32];

        let app = fresh_app(&db);
        let (rec, meta) = app
            .promote_pin_winner_with_digest(key, 10, 20, digest, 512)
            .unwrap();
        assert_eq!(rec.state, PromoteState::WinnerPinned);
        assert_eq!(
            meta,
            PromoteBindingMetadata {
                diff_digest: digest,
                diff_bytes: 512,
                diff_applied: false,
            }
        );

        assert_eq!(
            app.promote_pin_winner_with_digest(key, 10, 20, other_digest, 512),
            Err(ApplicationError::Conflict)
        );
        assert_eq!(
            app.promote_pin_winner_with_digest(key, 10, 20, digest, 513),
            Err(ApplicationError::Conflict)
        );
        assert_eq!(
            app.promote_pin_winner_with_digest(key, 11, 20, digest, 512),
            Err(ApplicationError::Conflict)
        );
        assert_eq!(
            app.promote_begin_mode1_apply_checked(key, other_digest, 512),
            Err(ApplicationError::Conflict)
        );
        assert_eq!(
            app.promote_begin_mode1_apply_checked(key, digest, 513),
            Err(ApplicationError::Conflict)
        );
    }

    #[test]
    fn verified_commit_refuses_before_diff_applied() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("promote-meta-unapplied.db");
        let key = "sess-1:1:2";
        let digest = [0x55; 32];

        let app = fresh_app(&db);
        app.promote_pin_winner_with_digest(key, 12, 24, digest, 256)
            .unwrap();
        app.promote_begin_mode1_apply_checked(key, digest, 256)
            .unwrap();

        assert_eq!(
            app.promote_commit_verified_mode1(key, 7, digest, 256),
            Err(ApplicationError::Conflict)
        );
        assert_eq!(
            app.promote_record(key).unwrap().state,
            PromoteState::Mode1Applying
        );
    }

    #[test]
    fn verified_flow_succeeds_and_preserves_diff_applied_across_reopen_and_replay() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("promote-meta-happy.db");
        let key = "sess-1:2:9";
        let digest = [0xAB; 32];

        let app = fresh_app(&db);
        let (pinned, pin_meta) = app
            .promote_pin_winner_with_digest(key, 100, 200, digest, 1024)
            .unwrap();
        assert_eq!(pinned.state, PromoteState::WinnerPinned);
        assert!(!pin_meta.diff_applied);

        // Replaying pin in WinnerPinned is idempotent.
        let (replayed_pin, replayed_pin_meta) = app
            .promote_pin_winner_with_digest(key, 100, 200, digest, 1024)
            .unwrap();
        assert_eq!(replayed_pin.state, PromoteState::WinnerPinned);
        assert!(!replayed_pin_meta.diff_applied);

        let (applying, apply_meta) = app
            .promote_begin_mode1_apply_checked(key, digest, 1024)
            .unwrap();
        assert_eq!(applying.state, PromoteState::Mode1Applying);
        assert!(!apply_meta.diff_applied);

        let (still_applying, marked_meta) =
            app.promote_mark_diff_applied(key, digest, 1024).unwrap();
        assert_eq!(still_applying.state, PromoteState::Mode1Applying);
        assert!(marked_meta.diff_applied);

        // Pinning again once in Mode1Applying must be rejected (InvalidState -> Conflict),
        // while resuming Mode1Applying via begin_mode1_apply_checked preserves diff_applied.
        assert_eq!(
            app.promote_pin_winner_with_digest(key, 100, 200, digest, 1024),
            Err(ApplicationError::Conflict)
        );
        let (resumed_applying, resumed_meta) = app
            .promote_begin_mode1_apply_checked(key, digest, 1024)
            .unwrap();
        assert_eq!(resumed_applying.state, PromoteState::Mode1Applying);
        assert!(resumed_meta.diff_applied);

        let (committed, commit_meta) = app
            .promote_commit_verified_mode1(key, 99, digest, 1024)
            .unwrap();
        assert_eq!(committed.state, PromoteState::Mode1Committed);
        assert_eq!(committed.mode1_commit_version, 99);
        assert!(commit_meta.diff_applied);
        drop(app);

        let reopened = reopen_app(&db);
        let (loaded_rec, loaded_meta) = reopened.promote_record_with_metadata(key).unwrap();
        assert_eq!(loaded_rec.state, PromoteState::Mode1Committed);
        assert_eq!(
            loaded_meta,
            Some(PromoteBindingMetadata {
                diff_digest: digest,
                diff_bytes: 1024,
                diff_applied: true,
            })
        );

        let delete_calls = AtomicUsize::new(0);
        let (settled, settle_meta) = reopened
            .promote_settle_with_metadata(key, |_| {
                delete_calls.fetch_add(1, Ordering::SeqCst);
                Ok::<(), ()>(())
            })
            .unwrap();
        assert_eq!(settled.state, PromoteState::Settled);
        assert_eq!(delete_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            settle_meta,
            Some(PromoteBindingMetadata {
                diff_digest: digest,
                diff_bytes: 1024,
                diff_applied: true,
            })
        );

        // Replay after Settled preserves diff_applied and does not delete twice.
        let (replayed_settled, replayed_settle_meta) = reopened
            .promote_settle_with_metadata(key, |_| {
                delete_calls.fetch_add(1, Ordering::SeqCst);
                Ok::<(), ()>(())
            })
            .unwrap();
        assert_eq!(replayed_settled, settled);
        assert_eq!(replayed_settle_meta, settle_meta);
        assert_eq!(delete_calls.load(Ordering::SeqCst), 1);
    }
}
