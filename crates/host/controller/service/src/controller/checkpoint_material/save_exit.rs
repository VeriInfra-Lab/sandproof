//! Bind the exact physical backing release to the original failure transaction.
use super::{ControllerJournal, JournalError, bound_root, capture, digest};
use crate::{HostSaveBacking, HostSlotContext};
use rusqlite::{Connection, OptionalExtension, params};
use sandproof_protocol::checkpoint::host::{SaveDispatch, SaveExitCleanup};
use std::path::Path;

pub(super) const SQL: &str = "CREATE TABLE IF NOT EXISTS host_checkpoint_save_exit (
    operation BLOB PRIMARY KEY NOT NULL REFERENCES host_checkpoint_capture(operation),
    dispatch BLOB NOT NULL CHECK(length(dispatch)<=8192),
    backing BLOB NOT NULL CHECK(length(backing)<=2048),
    released INTEGER NOT NULL CHECK(released IN (0,1))
);
CREATE INDEX IF NOT EXISTS host_checkpoint_save_exit_backing ON host_checkpoint_save_exit(backing)
WHERE released=0";

pub(super) fn register(
    tx: &Connection,
    operation: &[u8],
    dispatch: &SaveDispatch,
    backing: &HostSaveBacking,
) -> Result<(), JournalError> {
    if !backing.valid()
        || !dispatch.valid()
        || dispatch.intent.scope.as_str() != sandproof_protocol::checkpoint::host::WHOLE_ROOT_SCOPE
    {
        return Err(JournalError::Conflict);
    }
    tx.execute(
        "INSERT INTO host_checkpoint_save_exit VALUES(?1,?2,?3,0)",
        params![
            operation,
            serde_json::to_vec(dispatch)?,
            serde_json::to_vec(backing)?
        ],
    )?;
    Ok(())
}

pub(in crate::controller) fn confirm(
    tx: &Connection,
    context: HostSlotContext,
    released: &HostSaveBacking,
) -> Result<(), JournalError> {
    if released.slot != context || !released.valid() {
        return Err(JournalError::Conflict);
    }
    tx.execute(
        "UPDATE host_checkpoint_save_exit AS e SET released=1
         WHERE e.backing=?1 AND e.released=0
           AND EXISTS(SELECT 1 FROM host_checkpoint_material_failed AS f
                      WHERE e.operation=f.operation AND f.plan IS NOT NULL)
           AND NOT EXISTS(SELECT 1 FROM host_checkpoint_capture_release AS g
                          WHERE e.operation=g.operation)
           AND NOT EXISTS(SELECT 1 FROM host_checkpoint_material AS m
                          WHERE e.operation=m.operation)",
        [serde_json::to_vec(released)?],
    )?;
    Ok(())
}

pub(super) fn released(tx: &Connection, operation: &[u8]) -> Result<bool, JournalError> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_save_exit WHERE operation=?1 AND released=1)",
        [operation],
        |row| row.get(0),
    )?)
}

impl ControllerJournal {
    pub(crate) fn checkpoint_save_exit(
        &self,
        root: &Path,
        dispatch: &SaveDispatch,
    ) -> Result<Option<SaveExitCleanup>, JournalError> {
        self.world()?;
        let conn = &self.journal.connection;
        bound_root(conn, root)?;
        let operation = capture::key(&dispatch.intent)?;
        let row: Option<(Vec<u8>, Vec<u8>)> = conn.query_row(
            "SELECT dispatch,backing FROM host_checkpoint_save_exit WHERE operation=?1 AND released=1",
            [&operation],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?;
        let Some((original, backing)) = row else {
            return Ok(None);
        };
        if serde_json::to_vec(dispatch)? != original {
            return Err(JournalError::Conflict);
        }
        let original: HostSaveBacking = serde_json::from_slice(&backing)?;
        if !original.valid() || serde_json::to_vec(&original)? != backing {
            return Err(JournalError::CorruptStore);
        }
        let cleanup = self
            .checkpoint_capture_cleanup(root, &dispatch.intent)?
            .filter(|cleanup| cleanup.guest.is_none())
            .ok_or(JournalError::CorruptStore)?;
        let hash = |domain: &str| -> Result<_, JournalError> {
            Ok(digest(&serde_json::to_vec(&(
                domain, dispatch, &original, &cleanup,
            ))?))
        };
        Ok(Some(SaveExitCleanup {
            intent: dispatch.intent.clone(),
            parent: dispatch.parent.clone(),
            source_exit: hash("checkpoint-host-save-source-exit-v1")?,
            storage_released: hash("checkpoint-host-save-storage-released-v1")?,
            staging_retired: hash("checkpoint-host-save-staging-retired-v1")?,
            prior_host_cleanup: Some(cleanup),
        }))
    }
}
