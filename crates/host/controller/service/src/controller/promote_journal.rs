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

const PROMOTE_METADATA_SQL: &str = "CREATE TABLE IF NOT EXISTS promote_metadata(
    promote_key TEXT PRIMARY KEY NOT NULL CHECK(length(promote_key)>0 AND length(promote_key)<=256),
    diff_digest BLOB NOT NULL CHECK(length(diff_digest)=32),
    diff_bytes INTEGER NOT NULL CHECK(diff_bytes>=0),
    diff_applied INTEGER NOT NULL CHECK(diff_applied IN (0,1))
);";

const MAX_PROMOTE_KEY_BYTES: usize = 256;

/// Verified diff binding metadata persisted alongside a [`PromoteRecord`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromoteBindingMetadata {
    pub diff_digest: [u8; 32],
    pub diff_bytes: u64,
    pub diff_applied: bool,
}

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

fn from_sql_digest(bytes: Vec<u8>) -> Result<[u8; 32], JournalError> {
    bytes.try_into().map_err(|_| JournalError::CorruptStore)
}

fn table_exists(connection: &Connection, table_name: &str) -> Result<bool, JournalError> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [table_name],
        |row| row.get(0),
    )?)
}

fn ensure_promote_tables_tx(tx: &WorldTransaction<'_>) -> Result<(), JournalError> {
    tx.execute_batch(PROMOTE_RECORDS_SQL)
        .map_err(JournalError::from)?;
    tx.execute_batch(PROMOTE_METADATA_SQL)
        .map_err(JournalError::from)?;
    Ok(())
}

fn load_record_conn(
    connection: &Connection,
    promote_key: &str,
) -> Result<PromoteRecord, JournalError> {
    validate_promote_key(promote_key)?;
    if !table_exists(connection, "promote_records")? {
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

fn load_metadata_conn(
    connection: &Connection,
    promote_key: &str,
) -> Result<Option<PromoteBindingMetadata>, JournalError> {
    validate_promote_key(promote_key)?;
    if !table_exists(connection, "promote_metadata")? {
        return Ok(None);
    }
    let row: Option<(Vec<u8>, i64, i64)> = connection
        .query_row(
            "SELECT diff_digest,diff_bytes,diff_applied FROM promote_metadata WHERE promote_key=?1",
            [promote_key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((digest_blob, diff_bytes, diff_applied)) = row else {
        return Ok(None);
    };
    Ok(Some(PromoteBindingMetadata {
        diff_digest: from_sql_digest(digest_blob)?,
        diff_bytes: from_sql_u64(diff_bytes)?,
        diff_applied: from_sql_bool(diff_applied)?,
    }))
}

fn save_metadata_tx(
    tx: &WorldTransaction<'_>,
    promote_key: &str,
    meta: PromoteBindingMetadata,
) -> Result<(), JournalError> {
    tx.execute(
        "INSERT INTO promote_metadata(promote_key,diff_digest,diff_bytes,diff_applied)
         VALUES (?1,?2,?3,?4)
         ON CONFLICT(promote_key) DO UPDATE SET
            diff_digest=excluded.diff_digest,
            diff_bytes=excluded.diff_bytes,
            diff_applied=excluded.diff_applied",
        params![
            promote_key,
            meta.diff_digest.as_slice(),
            as_sql_u64(meta.diff_bytes)?,
            i64::from(meta.diff_applied),
        ],
    )?;
    Ok(())
}

fn require_matching_metadata(
    meta: Option<PromoteBindingMetadata>,
    expected_digest: [u8; 32],
    expected_bytes: u64,
) -> Result<PromoteBindingMetadata, PromoteJournalError> {
    let Some(existing_meta) = meta else {
        return Err(PromoteError::ConflictingWinner.into());
    };
    if existing_meta.diff_digest != expected_digest || existing_meta.diff_bytes != expected_bytes {
        return Err(PromoteError::ConflictingWinner.into());
    }
    Ok(existing_meta)
}

fn transition_promote_record(
    journal: &mut ControllerJournal,
    promote_key: &str,
    crashes: &mut impl CrashInjector,
    step: impl FnOnce(PromoteRecord) -> Result<PromoteRecord, PromoteError>,
) -> Result<PromoteRecord, PromoteJournalError> {
    validate_promote_key(promote_key)?;
    let tx = WorldTransaction::begin(&mut journal.journal.connection, &journal.committed_world)?;
    ensure_promote_tables_tx(&tx)?;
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

    /// Load the durable `PromoteRecord` and optional diff binding metadata for
    /// `promote_key`.
    ///
    /// # Errors
    /// Rejects invalid keys, store identity mismatches, or corrupt persisted rows.
    pub fn promote_load_with_metadata(
        &self,
        promote_key: &str,
    ) -> Result<(PromoteRecord, Option<PromoteBindingMetadata>), JournalError> {
        self.committed_world
            .ensure_ready(&self.journal.connection)?;
        let record = load_record_conn(&self.journal.connection, promote_key)?;
        let meta = load_metadata_conn(&self.journal.connection, promote_key)?;
        Ok((record, meta))
    }

    /// Pin a Mode 2 winner `(branch_id, snapshot_id)` together with verified diff
    /// binding metadata `(diff_digest, diff_bytes)` atomically in `SQLite`.
    ///
    /// # Errors
    /// Propagates storage errors and ordered `PromoteError` rejections.
    pub fn promote_pin_winner_with_digest(
        &mut self,
        promote_key: &str,
        branch_id: u64,
        snapshot_id: u64,
        diff_digest: [u8; 32],
        diff_bytes: u64,
    ) -> Result<(PromoteRecord, PromoteBindingMetadata), PromoteJournalError> {
        validate_promote_key(promote_key)?;
        if branch_id == 0 || snapshot_id == 0 {
            return Err(PromoteError::InvalidWinner.into());
        }
        let _ = as_sql_u64(diff_bytes)?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        ensure_promote_tables_tx(&tx)?;
        let current = load_record_conn(&tx, promote_key)?;
        let meta = load_metadata_conn(&tx, promote_key)?;
        match current.state {
            PromoteState::Idle => {
                if meta.is_some() {
                    return Err(JournalError::CorruptStore.into());
                }
                let next = begin_promote_pin_winner(current, branch_id, snapshot_id)?;
                let next_meta = PromoteBindingMetadata {
                    diff_digest,
                    diff_bytes,
                    diff_applied: false,
                };
                save_record_tx(&tx, promote_key, next)?;
                save_metadata_tx(&tx, promote_key, next_meta)?;
                tx.commit()?;
                Ok((next, next_meta))
            }
            PromoteState::WinnerPinned | PromoteState::Mode1Applying => {
                let Some(existing_meta) = meta else {
                    return Err(PromoteError::ConflictingWinner.into());
                };
                if current.winner_branch_id == branch_id
                    && current.winner_snapshot_id == snapshot_id
                    && current.winner_pinned_mode2
                    && !current.mode1_durable
                    && existing_meta.diff_digest == diff_digest
                    && existing_meta.diff_bytes == diff_bytes
                {
                    tx.commit()?;
                    Ok((current, existing_meta))
                } else {
                    Err(PromoteError::ConflictingWinner.into())
                }
            }
            PromoteState::Mode1Committed | PromoteState::Settled => {
                Err(PromoteError::InvalidState.into())
            }
        }
    }

    /// Transition `WinnerPinned` -> `Mode1Applying` after verifying persisted
    /// metadata matches `(expected_digest, expected_bytes)`.
    ///
    /// # Errors
    /// Propagates storage errors and ordered `PromoteError` rejections.
    pub fn promote_begin_mode1_apply_checked(
        &mut self,
        promote_key: &str,
        expected_digest: [u8; 32],
        expected_bytes: u64,
    ) -> Result<(PromoteRecord, PromoteBindingMetadata), PromoteJournalError> {
        validate_promote_key(promote_key)?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        ensure_promote_tables_tx(&tx)?;
        let current = load_record_conn(&tx, promote_key)?;
        let meta = load_metadata_conn(&tx, promote_key)?;
        let existing_meta = require_matching_metadata(meta, expected_digest, expected_bytes)?;
        let next = begin_promote_mode1_apply(current)?;
        save_record_tx(&tx, promote_key, next)?;
        tx.commit()?;
        Ok((next, existing_meta))
    }

    /// Atomically mark `diff_applied = true` while in `Mode1Applying` for the
    /// matching `(expected_digest, expected_bytes)`.
    ///
    /// # Errors
    /// Propagates storage errors and ordered `PromoteError` rejections.
    pub fn promote_mark_diff_applied(
        &mut self,
        promote_key: &str,
        expected_digest: [u8; 32],
        expected_bytes: u64,
    ) -> Result<(PromoteRecord, PromoteBindingMetadata), PromoteJournalError> {
        validate_promote_key(promote_key)?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        ensure_promote_tables_tx(&tx)?;
        let current = load_record_conn(&tx, promote_key)?;
        let meta = load_metadata_conn(&tx, promote_key)?;
        if current.state != PromoteState::Mode1Applying {
            return Err(PromoteError::InvalidState.into());
        }
        let existing_meta = require_matching_metadata(meta, expected_digest, expected_bytes)?;
        let next_meta = PromoteBindingMetadata {
            diff_applied: true,
            ..existing_meta
        };
        save_metadata_tx(&tx, promote_key, next_meta)?;
        tx.commit()?;
        Ok((current, next_meta))
    }

    /// Durably commit Mode 1 at `mode1_version` only after verifying metadata
    /// matches `(expected_digest, expected_bytes)` and `diff_applied == true`.
    ///
    /// # Errors
    /// Propagates storage errors and ordered `PromoteError` rejections.
    pub fn promote_commit_verified_mode1(
        &mut self,
        promote_key: &str,
        mode1_version: u64,
        expected_digest: [u8; 32],
        expected_bytes: u64,
    ) -> Result<(PromoteRecord, PromoteBindingMetadata), PromoteJournalError> {
        validate_promote_key(promote_key)?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        ensure_promote_tables_tx(&tx)?;
        let current = load_record_conn(&tx, promote_key)?;
        let meta = load_metadata_conn(&tx, promote_key)?;
        let existing_meta = require_matching_metadata(meta, expected_digest, expected_bytes)?;
        if !existing_meta.diff_applied {
            return Err(PromoteError::InvalidState.into());
        }
        let next = commit_promote_mode1(current, mode1_version)?;
        save_record_tx(&tx, promote_key, next)?;
        tx.commit()?;
        Ok((next, existing_meta))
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
