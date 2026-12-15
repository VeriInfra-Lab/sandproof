//! Durable `SQLite` persistence for cross-layer Mode 2 -> Mode 1 winner promotion.
//!
//! All state transitions execute inside `WorldTransaction` using the exact pure
//! functions in `sandbox_controller_core::promote`, committing atomically before
//! any host deletion or post-commit action is allowed to proceed.

use super::{ControllerJournal, transaction::WorldTransaction};
use crate::{CrashInjector, CrashPoint, JournalError, NeverCrash};
use rusqlite::{Connection, OptionalExtension, params};
use sandbox_controller_core::promote::{
    PromoteError, PromoteRecord, PromoteRecoveryAction, PromoteState, begin_promote_mode1_apply,
    begin_promote_pin_winner, commit_promote_mode1, promote_record_idle,
    promote_winner_recoverable, recover_promote_after_crash, settle_promote_delete_winner,
};

const PROMOTE_RECORDS_SQL: &str = "CREATE TABLE IF NOT EXISTS promote_records(
    promote_key TEXT PRIMARY KEY NOT NULL CHECK(length(promote_key)>0 AND length(promote_key)<=256),
    state TEXT NOT NULL CHECK(state IN ('idle','winner_pinned','mode1_applying','mode1_committed','settled')),
    winner_branch_id INTEGER NOT NULL CHECK(winner_branch_id>=0),
    winner_snapshot_id INTEGER NOT NULL CHECK(winner_snapshot_id>=0),
    mode1_commit_version INTEGER NOT NULL CHECK(mode1_commit_version>=0),
    winner_pinned_mode2 INTEGER NOT NULL CHECK(winner_pinned_mode2 IN (0,1)),
    mode1_durable INTEGER NOT NULL CHECK(mode1_durable IN (0,1))
);";

const MAX_PROMOTE_KEY_BYTES: usize = 256;

/// Combined storage and pure promotion transition errors.
#[derive(Debug)]
pub enum PromoteJournalError {
    Journal(JournalError),
    Promote(PromoteError),
}

impl From<JournalError> for PromoteJournalError {
    fn from(error: JournalError) -> Self {
        Self::Journal(error)
    }
}

impl From<PromoteError> for PromoteJournalError {
    fn from(error: PromoteError) -> Self {
        Self::Promote(error)
    }
}

fn validate_promote_key(promote_key: &str) -> Result<(), JournalError> {
    if promote_key.is_empty() || promote_key.len() > MAX_PROMOTE_KEY_BYTES {
        return Err(JournalError::Conflict);
    }
    Ok(())
}

fn state_to_db(state: PromoteState) -> &'static str {
    match state {
        PromoteState::Idle => "idle",
        PromoteState::WinnerPinned => "winner_pinned",
        PromoteState::Mode1Applying => "mode1_applying",
        PromoteState::Mode1Committed => "mode1_committed",
        PromoteState::Settled => "settled",
    }
}

fn state_from_db(raw: &str) -> Result<PromoteState, JournalError> {
    match raw {
        "idle" => Ok(PromoteState::Idle),
        "winner_pinned" => Ok(PromoteState::WinnerPinned),
        "mode1_applying" => Ok(PromoteState::Mode1Applying),
        "mode1_committed" => Ok(PromoteState::Mode1Committed),
        "settled" => Ok(PromoteState::Settled),
        _ => Err(JournalError::CorruptStore),
    }
}

fn as_sql_u64(value: u64) -> Result<i64, JournalError> {
    i64::try_from(value).map_err(|_| JournalError::Conflict)
}

fn from_sql_u64(value: i64) -> Result<u64, JournalError> {
    u64::try_from(value).map_err(|_| JournalError::CorruptStore)
}

fn from_sql_bool(value: i64) -> Result<bool, JournalError> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(JournalError::CorruptStore),
    }
}

fn table_exists(connection: &Connection) -> Result<bool, JournalError> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='promote_records')",
        [],
        |row| row.get(0),
    )?)
}

fn load_record_conn(
    connection: &Connection,
    promote_key: &str,
) -> Result<PromoteRecord, JournalError> {
    validate_promote_key(promote_key)?;
    if !table_exists(connection)? {
        return Ok(promote_record_idle());
    }
    let row: Option<(String, i64, i64, i64, i64, i64)> = connection
        .query_row(
            "SELECT state,winner_branch_id,winner_snapshot_id,mode1_commit_version,winner_pinned_mode2,mode1_durable
             FROM promote_records WHERE promote_key=?1",
            [promote_key],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()?;
    let Some((state, branch_id, snapshot_id, mode1_ver, pinned, durable)) = row else {
        return Ok(promote_record_idle());
    };
    let record = PromoteRecord {
        state: state_from_db(&state)?,
        winner_branch_id: from_sql_u64(branch_id)?,
        winner_snapshot_id: from_sql_u64(snapshot_id)?,
        mode1_commit_version: from_sql_u64(mode1_ver)?,
        winner_pinned_mode2: from_sql_bool(pinned)?,
        mode1_durable: from_sql_bool(durable)?,
    };
    if !promote_winner_recoverable(record) {
        return Err(JournalError::CorruptStore);
    }
    Ok(record)
}

fn save_record_tx(
    tx: &WorldTransaction<'_>,
    promote_key: &str,
    record: PromoteRecord,
) -> Result<(), JournalError> {
    tx.execute(
        "INSERT INTO promote_records(
            promote_key,state,winner_branch_id,winner_snapshot_id,
            mode1_commit_version,winner_pinned_mode2,mode1_durable
         ) VALUES (?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT(promote_key) DO UPDATE SET
            state=excluded.state,
            winner_branch_id=excluded.winner_branch_id,
            winner_snapshot_id=excluded.winner_snapshot_id,
            mode1_commit_version=excluded.mode1_commit_version,
            winner_pinned_mode2=excluded.winner_pinned_mode2,
            mode1_durable=excluded.mode1_durable",
        params![
            promote_key,
            state_to_db(record.state),
            as_sql_u64(record.winner_branch_id)?,
            as_sql_u64(record.winner_snapshot_id)?,
            as_sql_u64(record.mode1_commit_version)?,
            i64::from(record.winner_pinned_mode2),
            i64::from(record.mode1_durable),
        ],
    )?;
    Ok(())
}

fn transition_promote_record(
    journal: &mut ControllerJournal,
    promote_key: &str,
    crashes: &mut impl CrashInjector,
    step: impl FnOnce(PromoteRecord) -> Result<PromoteRecord, PromoteError>,
) -> Result<PromoteRecord, PromoteJournalError> {
    validate_promote_key(promote_key)?;
    let tx = WorldTransaction::begin(&mut journal.journal.connection, &journal.committed_world)?;
    tx.execute_batch(PROMOTE_RECORDS_SQL)
        .map_err(JournalError::from)?;
    let current = load_record_conn(&tx, promote_key)?;
    let next = step(current)?;
    save_record_tx(&tx, promote_key, next)?;
    crashes.hit(CrashPoint::BeforeCommit)?;
    tx.commit()?;
    crashes.hit(CrashPoint::AfterCommit)?;
    Ok(next)
}

impl ControllerJournal {
    /// Load the durable `PromoteRecord` for `promote_key`, defaulting to `Idle`
    /// if no promotion has started yet.
    ///
    /// # Errors
    /// Rejects invalid keys, store identity mismatches, or corrupt persisted rows.
    pub fn promote_load_record(&self, promote_key: &str) -> Result<PromoteRecord, JournalError> {
        self.committed_world
            .ensure_ready(&self.journal.connection)?;
        load_record_conn(&self.journal.connection, promote_key)
    }

    /// Compute the deterministic crash-recovery action for `promote_key` from durable `SQLite` state.
    ///
    /// # Errors
    /// Rejects invalid keys, store identity mismatches, or corrupt persisted rows.
    pub fn promote_recover(
        &self,
        promote_key: &str,
    ) -> Result<(PromoteRecord, PromoteRecoveryAction), JournalError> {
        let record = self.promote_load_record(promote_key)?;
        let action = recover_promote_after_crash(record);
        Ok((record, action))
    }

    /// Pin a Mode 2 winner `(branch_id, snapshot_id)` atomically in `SQLite`.
    ///
    /// # Errors
    /// Propagates storage errors and ordered `PromoteError` rejections.
    pub fn promote_pin_winner(
        &mut self,
        promote_key: &str,
        branch_id: u64,
        snapshot_id: u64,
    ) -> Result<PromoteRecord, PromoteJournalError> {
        self.promote_pin_winner_with_crash(promote_key, branch_id, snapshot_id, &mut NeverCrash)
    }

    /// Pin a Mode 2 winner with an explicit crash injection hook for tests.
    ///
    /// # Errors
    /// Propagates storage errors, injected crashes, and `PromoteError` rejections.
    pub fn promote_pin_winner_with_crash(
        &mut self,
        promote_key: &str,
        branch_id: u64,
        snapshot_id: u64,
        crashes: &mut impl CrashInjector,
    ) -> Result<PromoteRecord, PromoteJournalError> {
        transition_promote_record(self, promote_key, crashes, |rec| {
            begin_promote_pin_winner(rec, branch_id, snapshot_id)
        })
    }

    /// Transition `WinnerPinned` -> `Mode1Applying` (or replay idempotently) in `SQLite`.
    ///
    /// # Errors
    /// Propagates storage errors and ordered `PromoteError` rejections.
    pub fn promote_begin_mode1_apply(
        &mut self,
        promote_key: &str,
    ) -> Result<PromoteRecord, PromoteJournalError> {
        self.promote_begin_mode1_apply_with_crash(promote_key, &mut NeverCrash)
    }

    /// Transition `WinnerPinned` -> `Mode1Applying` with an explicit crash injection hook.
    ///
    /// # Errors
    /// Propagates storage errors, injected crashes, and `PromoteError` rejections.
    pub fn promote_begin_mode1_apply_with_crash(
        &mut self,
        promote_key: &str,
        crashes: &mut impl CrashInjector,
    ) -> Result<PromoteRecord, PromoteJournalError> {
        transition_promote_record(self, promote_key, crashes, begin_promote_mode1_apply)
    }

    /// Durably commit Mode 1 at `mode1_version` while keeping Mode 2 winner pinned.
    ///
    /// # Errors
    /// Propagates storage errors and ordered `PromoteError` rejections.
    pub fn promote_commit_mode1(
        &mut self,
        promote_key: &str,
        mode1_version: u64,
    ) -> Result<PromoteRecord, PromoteJournalError> {
        self.promote_commit_mode1_with_crash(promote_key, mode1_version, &mut NeverCrash)
    }

    /// Durably commit Mode 1 with an explicit crash injection hook.
    ///
    /// # Errors
    /// Propagates storage errors, injected crashes, and `PromoteError` rejections.
    pub fn promote_commit_mode1_with_crash(
        &mut self,
        promote_key: &str,
        mode1_version: u64,
        crashes: &mut impl CrashInjector,
    ) -> Result<PromoteRecord, PromoteJournalError> {
        transition_promote_record(self, promote_key, crashes, |rec| {
            commit_promote_mode1(rec, mode1_version)
        })
    }

    /// Settle promotion after deleting the Mode 2 winner, or replay `Settled` idempotently.
    ///
    /// # Errors
    /// Propagates storage errors and ordered `PromoteError` rejections.
    pub fn promote_settle_delete_winner(
        &mut self,
        promote_key: &str,
    ) -> Result<PromoteRecord, PromoteJournalError> {
        self.promote_settle_delete_winner_with_crash(promote_key, &mut NeverCrash)
    }

    /// Settle promotion with an explicit crash injection hook.
    ///
    /// # Errors
    /// Propagates storage errors, injected crashes, and `PromoteError` rejections.
    pub fn promote_settle_delete_winner_with_crash(
        &mut self,
        promote_key: &str,
        crashes: &mut impl CrashInjector,
    ) -> Result<PromoteRecord, PromoteJournalError> {
        transition_promote_record(self, promote_key, crashes, settle_promote_delete_winner)
    }
}
