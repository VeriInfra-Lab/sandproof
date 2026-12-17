//! Pure cross-layer Mode 2 -> Mode 1 winner promotion state machine.
//!
//! Enforces atomic commit ordering and crash zero-loss invariants without any
//! I/O, Tokio, or FFI dependencies so Charon and Aeneas can extract every
//! state transition and invariant predicate directly.

/// Durable lifecycle state of a cross-layer Mode 2 -> Mode 1 winner promotion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromoteState {
    Idle,
    WinnerPinned,
    Mode1Applying,
    Mode1Committed,
    Settled,
}

/// Durable promotion state record persisted in the controller store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromoteRecord {
    pub state: PromoteState,
    pub winner_branch_id: u64,
    pub winner_snapshot_id: u64,
    pub mode1_commit_version: u64,
    pub winner_pinned_mode2: bool,
    pub mode1_durable: bool,
}

/// Ordered guard rejections for cross-layer promotion transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromoteError {
    InvalidState,
    InvalidWinner,
    InvalidMode1Version,
    Mode1NotCommitted,
    ConflictingWinner,
}

/// Deterministic recovery action computed from a persisted `PromoteRecord` after crash/restart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromoteRecoveryAction {
    NothingToRecover,
    ResumeMode1Apply,
    ResumeDeleteMode2Winner,
    AlreadySettled,
}

/// Return the initial `Idle` promotion record with zeroed winner/version fields.
#[must_use]
pub const fn promote_record_idle() -> PromoteRecord {
    PromoteRecord {
        state: PromoteState::Idle,
        winner_branch_id: 0,
        winner_snapshot_id: 0,
        mode1_commit_version: 0,
        winner_pinned_mode2: false,
        mode1_durable: false,
    }
}

/// Pin a Mode 2 winner `(branch_id, snapshot_id)` before applying to Mode 1.
///
/// Rejects zero identifiers with [`PromoteError::InvalidWinner`], replays matching
/// `WinnerPinned` records idempotently, and rejects conflicting winners with
/// [`PromoteError::ConflictingWinner`].
///
/// # Errors
/// Returns [`PromoteError::InvalidWinner`], [`PromoteError::ConflictingWinner`],
/// or [`PromoteError::InvalidState`].
pub fn begin_promote_pin_winner(
    rec: PromoteRecord,
    branch_id: u64,
    snapshot_id: u64,
) -> Result<PromoteRecord, PromoteError> {
    if branch_id == 0 || snapshot_id == 0 {
        return Err(PromoteError::InvalidWinner);
    }
    match rec.state {
        PromoteState::Idle => {
            let mut next = promote_record_idle();
            next.state = PromoteState::WinnerPinned;
            next.winner_branch_id = branch_id;
            next.winner_snapshot_id = snapshot_id;
            next.winner_pinned_mode2 = true;
            Ok(next)
        }
        PromoteState::WinnerPinned => {
            if rec.winner_branch_id == branch_id
                && rec.winner_snapshot_id == snapshot_id
                && rec.winner_pinned_mode2
                && !rec.mode1_durable
            {
                Ok(rec)
            } else {
                Err(PromoteError::ConflictingWinner)
            }
        }
        PromoteState::Mode1Applying | PromoteState::Mode1Committed | PromoteState::Settled => {
            Err(PromoteError::InvalidState)
        }
    }
}

/// Enter `Mode1Applying` once the Mode 2 winner is pinned and non-zero.
///
/// Replays idempotently if already in `Mode1Applying` with a valid pinned winner.
///
/// # Errors
/// Returns [`PromoteError::InvalidState`] if the winner is not pinned or the
/// record is not in `WinnerPinned` / `Mode1Applying`.
pub fn begin_promote_mode1_apply(rec: PromoteRecord) -> Result<PromoteRecord, PromoteError> {
    match rec.state {
        PromoteState::WinnerPinned => {
            if rec.winner_pinned_mode2 && rec.winner_branch_id > 0 && rec.winner_snapshot_id > 0 {
                Ok(PromoteRecord {
                    state: PromoteState::Mode1Applying,
                    winner_branch_id: rec.winner_branch_id,
                    winner_snapshot_id: rec.winner_snapshot_id,
                    mode1_commit_version: rec.mode1_commit_version,
                    winner_pinned_mode2: rec.winner_pinned_mode2,
                    mode1_durable: rec.mode1_durable,
                })
            } else {
                Err(PromoteError::InvalidState)
            }
        }
        PromoteState::Mode1Applying => {
            if rec.winner_pinned_mode2 && rec.winner_branch_id > 0 && rec.winner_snapshot_id > 0 {
                Ok(rec)
            } else {
                Err(PromoteError::InvalidState)
            }
        }
        PromoteState::Idle | PromoteState::Mode1Committed | PromoteState::Settled => {
            Err(PromoteError::InvalidState)
        }
    }
}

/// Commit Mode 1 durability at `mode1_version` while keeping Mode 2 winner pinned.
///
/// # Errors
/// Returns [`PromoteError::InvalidMode1Version`] if `mode1_version == 0`, or
/// [`PromoteError::InvalidState`] for any non-matching or non-applying state.
pub fn commit_promote_mode1(
    rec: PromoteRecord,
    mode1_version: u64,
) -> Result<PromoteRecord, PromoteError> {
    if mode1_version == 0 {
        return Err(PromoteError::InvalidMode1Version);
    }
    match rec.state {
        PromoteState::Mode1Applying => {
            if rec.winner_pinned_mode2 && rec.winner_branch_id > 0 && rec.winner_snapshot_id > 0 {
                Ok(PromoteRecord {
                    state: PromoteState::Mode1Committed,
                    winner_branch_id: rec.winner_branch_id,
                    winner_snapshot_id: rec.winner_snapshot_id,
                    mode1_commit_version: mode1_version,
                    winner_pinned_mode2: rec.winner_pinned_mode2,
                    mode1_durable: true,
                })
            } else {
                Err(PromoteError::InvalidState)
            }
        }
        PromoteState::Mode1Committed => {
            if rec.mode1_durable
                && rec.mode1_commit_version == mode1_version
                && rec.winner_branch_id > 0
                && rec.winner_snapshot_id > 0
            {
                Ok(rec)
            } else {
                Err(PromoteError::InvalidState)
            }
        }
        PromoteState::Idle | PromoteState::WinnerPinned | PromoteState::Settled => {
            Err(PromoteError::InvalidState)
        }
    }
}

/// Pure deletion guard: Mode 2 winner may be deleted ONLY once Mode 1 is
/// durably committed (`Mode1Committed`) and the Mode 2 winner is still pinned.
#[must_use]
pub fn decide_promote_delete_mode2_winner(
    state: PromoteState,
    mode1_durable: bool,
    winner_pinned_mode2: bool,
) -> bool {
    match state {
        PromoteState::Mode1Committed => mode1_durable && winner_pinned_mode2,
        PromoteState::Idle
        | PromoteState::WinnerPinned
        | PromoteState::Mode1Applying
        | PromoteState::Settled => false,
    }
}

/// Settle promotion after deleting the Mode 2 winner, or replay `Settled` idempotently.
///
/// # Errors
/// Returns [`PromoteError::Mode1NotCommitted`] if Mode 1 has not durably committed
/// or the deletion guard is not satisfied.
pub fn settle_promote_delete_winner(rec: PromoteRecord) -> Result<PromoteRecord, PromoteError> {
    if matches!(rec.state, PromoteState::Settled)
        && rec.mode1_durable
        && !rec.winner_pinned_mode2
        && rec.mode1_commit_version > 0
    {
        return Ok(rec);
    }
    if decide_promote_delete_mode2_winner(rec.state, rec.mode1_durable, rec.winner_pinned_mode2)
        && rec.mode1_commit_version > 0
    {
        Ok(PromoteRecord {
            state: PromoteState::Settled,
            winner_branch_id: rec.winner_branch_id,
            winner_snapshot_id: rec.winner_snapshot_id,
            mode1_commit_version: rec.mode1_commit_version,
            winner_pinned_mode2: false,
            mode1_durable: true,
        })
    } else {
        Err(PromoteError::Mode1NotCommitted)
    }
}

/// Determine the exact recovery step from a persisted `PromoteRecord` after crash/restart.
#[must_use]
pub fn recover_promote_after_crash(rec: PromoteRecord) -> PromoteRecoveryAction {
    match rec.state {
        PromoteState::Idle => PromoteRecoveryAction::NothingToRecover,
        PromoteState::WinnerPinned | PromoteState::Mode1Applying => {
            PromoteRecoveryAction::ResumeMode1Apply
        }
        PromoteState::Mode1Committed => PromoteRecoveryAction::ResumeDeleteMode2Winner,
        PromoteState::Settled => PromoteRecoveryAction::AlreadySettled,
    }
}

/// Core crash zero-loss invariant: at every reachable promotion state, either
/// no promotion started (`Idle`), the Mode 2 winner is pinned, or Mode 1 is durable.
#[must_use]
pub fn promote_winner_recoverable(rec: PromoteRecord) -> bool {
    match rec.state {
        PromoteState::Idle => true,
        PromoteState::WinnerPinned | PromoteState::Mode1Applying => {
            rec.winner_pinned_mode2 && rec.winner_branch_id > 0 && rec.winner_snapshot_id > 0
        }
        PromoteState::Mode1Committed => {
            rec.mode1_durable && rec.winner_pinned_mode2 && rec.mode1_commit_version > 0
        }
        PromoteState::Settled => {
            rec.mode1_durable && !rec.winner_pinned_mode2 && rec.mode1_commit_version > 0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_happy_path_and_idempotent_replays() {
        let idle = promote_record_idle();
        assert!(promote_winner_recoverable(idle));
        assert_eq!(
            recover_promote_after_crash(idle),
            PromoteRecoveryAction::NothingToRecover
        );
        assert!(!decide_promote_delete_mode2_winner(
            idle.state,
            idle.mode1_durable,
            idle.winner_pinned_mode2
        ));

        let pinned = begin_promote_pin_winner(idle, 11, 22).unwrap();
        assert_eq!(pinned.state, PromoteState::WinnerPinned);
        assert!(pinned.winner_pinned_mode2);
        assert!(!pinned.mode1_durable);
        assert!(promote_winner_recoverable(pinned));
        assert_eq!(begin_promote_pin_winner(pinned, 11, 22), Ok(pinned));
        assert_eq!(
            recover_promote_after_crash(pinned),
            PromoteRecoveryAction::ResumeMode1Apply
        );

        let applying = begin_promote_mode1_apply(pinned).unwrap();
        assert_eq!(applying.state, PromoteState::Mode1Applying);
        assert!(applying.winner_pinned_mode2);
        assert!(promote_winner_recoverable(applying));
        assert_eq!(begin_promote_mode1_apply(applying), Ok(applying));
        assert_eq!(
            recover_promote_after_crash(applying),
            PromoteRecoveryAction::ResumeMode1Apply
        );

        let committed = commit_promote_mode1(applying, 7).unwrap();
        assert_eq!(committed.state, PromoteState::Mode1Committed);
        assert!(committed.mode1_durable);
        assert!(committed.winner_pinned_mode2);
        assert_eq!(committed.mode1_commit_version, 7);
        assert!(promote_winner_recoverable(committed));
        assert_eq!(commit_promote_mode1(committed, 7), Ok(committed));
        assert!(decide_promote_delete_mode2_winner(
            committed.state,
            committed.mode1_durable,
            committed.winner_pinned_mode2
        ));
        assert_eq!(
            recover_promote_after_crash(committed),
            PromoteRecoveryAction::ResumeDeleteMode2Winner
        );

        let settled = settle_promote_delete_winner(committed).unwrap();
        assert_eq!(settled.state, PromoteState::Settled);
        assert!(settled.mode1_durable);
        assert!(!settled.winner_pinned_mode2);
        assert_eq!(settled.mode1_commit_version, 7);
        assert!(promote_winner_recoverable(settled));
        assert_eq!(settle_promote_delete_winner(settled), Ok(settled));
        assert_eq!(
            recover_promote_after_crash(settled),
            PromoteRecoveryAction::AlreadySettled
        );
    }

    #[test]
    fn rejections_and_guards_at_every_stage() {
        let idle = promote_record_idle();
        assert_eq!(
            begin_promote_pin_winner(idle, 0, 1),
            Err(PromoteError::InvalidWinner)
        );
        assert_eq!(
            begin_promote_pin_winner(idle, 1, 0),
            Err(PromoteError::InvalidWinner)
        );
        assert_eq!(
            begin_promote_mode1_apply(idle),
            Err(PromoteError::InvalidState)
        );
        assert_eq!(
            commit_promote_mode1(idle, 1),
            Err(PromoteError::InvalidState)
        );
        assert_eq!(
            settle_promote_delete_winner(idle),
            Err(PromoteError::Mode1NotCommitted)
        );

        let pinned = begin_promote_pin_winner(idle, 10, 20).unwrap();
        assert_eq!(
            begin_promote_pin_winner(pinned, 10, 21),
            Err(PromoteError::ConflictingWinner)
        );
        assert_eq!(
            begin_promote_pin_winner(pinned, 11, 20),
            Err(PromoteError::ConflictingWinner)
        );
        assert_eq!(
            commit_promote_mode1(pinned, 1),
            Err(PromoteError::InvalidState)
        );
        assert_eq!(
            settle_promote_delete_winner(pinned),
            Err(PromoteError::Mode1NotCommitted)
        );

        let applying = begin_promote_mode1_apply(pinned).unwrap();
        assert_eq!(
            begin_promote_pin_winner(applying, 10, 20),
            Err(PromoteError::InvalidState)
        );
        assert_eq!(
            commit_promote_mode1(applying, 0),
            Err(PromoteError::InvalidMode1Version)
        );
        assert_eq!(
            settle_promote_delete_winner(applying),
            Err(PromoteError::Mode1NotCommitted)
        );

        let committed = commit_promote_mode1(applying, 5).unwrap();
        assert_eq!(
            begin_promote_pin_winner(committed, 10, 20),
            Err(PromoteError::InvalidState)
        );
        assert_eq!(
            begin_promote_mode1_apply(committed),
            Err(PromoteError::InvalidState)
        );
        assert_eq!(
            commit_promote_mode1(committed, 6),
            Err(PromoteError::InvalidState)
        );

        let settled = settle_promote_delete_winner(committed).unwrap();
        assert_eq!(
            begin_promote_pin_winner(settled, 10, 20),
            Err(PromoteError::InvalidState)
        );
        assert_eq!(
            begin_promote_mode1_apply(settled),
            Err(PromoteError::InvalidState)
        );
        assert_eq!(
            commit_promote_mode1(settled, 5),
            Err(PromoteError::InvalidState)
        );
    }

    #[test]
    fn delete_guard_iff_and_corrupt_record_rejection() {
        for state in [
            PromoteState::Idle,
            PromoteState::WinnerPinned,
            PromoteState::Mode1Applying,
            PromoteState::Mode1Committed,
            PromoteState::Settled,
        ] {
            for mode1_durable in [false, true] {
                for winner_pinned_mode2 in [false, true] {
                    let expected = state == PromoteState::Mode1Committed
                        && mode1_durable
                        && winner_pinned_mode2;
                    assert_eq!(
                        decide_promote_delete_mode2_winner(
                            state,
                            mode1_durable,
                            winner_pinned_mode2
                        ),
                        expected
                    );
                }
            }
        }

        let unpinned_committed = PromoteRecord {
            state: PromoteState::Mode1Committed,
            winner_branch_id: 1,
            winner_snapshot_id: 2,
            mode1_commit_version: 3,
            winner_pinned_mode2: false,
            mode1_durable: true,
        };
        assert!(!promote_winner_recoverable(unpinned_committed));
        assert_eq!(
            settle_promote_delete_winner(unpinned_committed),
            Err(PromoteError::Mode1NotCommitted)
        );
    }
}
