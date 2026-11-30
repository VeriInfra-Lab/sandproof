//! Durable ingress exclusion for the original in-place restore.
use super::{ControllerJournal, PreparationBinding, WorldTransaction, bound_root, ownership};
use crate::JournalError;
use rusqlite::{Connection, OptionalExtension, params};
use sandbox_controller_core::{Generation, SandboxId};
use sandproof_protocol::lifecycle::ContentDigest;

const TABLE: &str = "host_checkpoint_restore_fence";
const SQL: &str = "CREATE TABLE host_checkpoint_restore_fence (
    operation BLOB PRIMARY KEY NOT NULL REFERENCES host_checkpoint_material_reader(operation),
    sandbox BLOB NOT NULL CHECK(length(sandbox)=8),
    generation BLOB NOT NULL CHECK(length(generation)=8),
    binding BLOB NOT NULL CHECK(length(binding)<=16384),
    reservation BLOB NOT NULL CHECK(length(reservation)=32),
    source_open INTEGER NOT NULL DEFAULT 0 CHECK(source_open IN (0,1))
)";
const ACTIVE: &str = "host_checkpoint_restore_fence_active";
const ACTIVE_SQL: &str = "CREATE UNIQUE INDEX host_checkpoint_restore_fence_active
    ON host_checkpoint_restore_fence(sandbox,generation) WHERE source_open=0";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RestoreFenceStatus {
    Absent,
    Closed,
    SourceOpen,
}

pub(super) fn configure(connection: &Connection) -> Result<bool, JournalError> {
    if has_schema(connection)? {
        return Ok(false);
    }
    connection.execute_batch(SQL)?;
    connection.execute_batch(ACTIVE_SQL)?;
    Ok(true)
}

fn has_schema(connection: &Connection) -> Result<bool, JournalError> {
    let mut found = 0;
    for (name, sql) in [(TABLE, SQL), (ACTIVE, ACTIVE_SQL)] {
        let schema: Option<String> = connection
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name=?1",
                [name],
                |row| row.get(0),
            )
            .optional()?;
        match schema.as_deref() {
            Some(actual) if actual == sql => found += 1,
            Some(_) => return Err(JournalError::CorruptStore),
            None => {}
        }
    }
    match found {
        0 => Ok(false),
        2 => Ok(true),
        _ => Err(JournalError::CorruptStore),
    }
}

pub(super) fn matches_bound_reader(
    connection: &Connection,
    operation: &[u8],
    exact: &[u8],
) -> Result<bool, JournalError> {
    if !has_schema(connection)? {
        return Ok(false);
    }
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_restore_fence WHERE operation=?1 AND binding=?2 AND source_open=0)",
        params![operation, exact],
        |row| row.get(0),
    )?)
}

fn ingress_closed(
    connection: &Connection,
    sandbox: SandboxId,
    generation: Generation,
) -> Result<bool, JournalError> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_restore_fence WHERE sandbox=?1 AND generation=?2 AND source_open=0)",
        params![sandbox.0.to_be_bytes(), generation.to_be_bytes()],
        |row| row.get(0),
    )?)
}

impl ControllerJournal {
    pub(crate) fn checkpoint_restore_ingress_closed(
        &self,
        sandbox: SandboxId,
        generation: Generation,
    ) -> Result<bool, JournalError> {
        let connection = &self.journal.connection;
        self.committed_world.ensure_ready(connection)?;
        if !has_schema(connection)? {
            return Ok(false);
        }
        ingress_closed(connection, sandbox, generation)
    }

    pub(crate) fn bind_checkpoint_restore_fence(
        &mut self,
        root: &std::path::Path,
        binding: &PreparationBinding<'_>,
        reservation: Option<ContentDigest>,
    ) -> Result<RestoreFenceStatus, JournalError> {
        let (operation, exact) = binding.key_and_bytes()?;
        let sandbox = binding.carrier.sandbox();
        let generation = binding.carrier.generation();
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        bound_root(&tx, root)?;
        if !has_schema(&tx)? {
            return Err(JournalError::UnsupportedStore);
        }
        let previous: Option<(Vec<u8>, bool)> = tx
            .query_row(
                "SELECT binding,source_open FROM host_checkpoint_restore_fence WHERE operation=?1",
                [&operation],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match previous {
            Some((original, source_open)) if original == exact => {
                if source_open && ingress_closed(&tx, sandbox, generation)? {
                    return Err(JournalError::Conflict);
                }
                return Ok(if source_open {
                    RestoreFenceStatus::SourceOpen
                } else {
                    RestoreFenceStatus::Closed
                });
            }
            Some(_) => return Err(JournalError::Conflict),
            None => {}
        }
        if ingress_closed(&tx, sandbox, generation)? {
            return Err(JournalError::Conflict);
        }
        let Some(reservation) = reservation.filter(|digest| *digest.as_bytes() != [0; 32]) else {
            return Ok(RestoreFenceStatus::Absent);
        };
        let (_, _, inserted) = ownership::pin_reader(&tx, root, &binding.original.reader)?;
        if !inserted {
            return Err(JournalError::Conflict);
        }
        tx.execute(
            "INSERT INTO host_checkpoint_restore_fence (operation,sandbox,generation,binding,reservation) VALUES (?1,?2,?3,?4,?5)",
            params![operation, sandbox.0.to_be_bytes(), generation.to_be_bytes(), exact, reservation.as_bytes()],
        )?;
        tx.commit()?;
        Ok(RestoreFenceStatus::Closed)
    }

    pub(crate) fn reopen_checkpoint_restore_source(
        &mut self,
        binding: &PreparationBinding<'_>,
    ) -> Result<(), JournalError> {
        let (operation, exact) = binding.key_and_bytes()?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        if super::restore_sdk::has_assignment(&tx, &operation)? {
            return Err(JournalError::Conflict);
        }
        if tx.execute(
            "UPDATE host_checkpoint_restore_fence SET source_open=1 WHERE operation=?1 AND binding=?2 AND source_open=0",
            params![operation, exact],
        )? != 1 {
            return Err(JournalError::Conflict);
        }
        tx.commit()
    }
}
