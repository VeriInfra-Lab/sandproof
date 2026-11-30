//! Private SDK allocation in the original host journal.

use super::{ControllerJournal, PreparationBinding, RestoreFenceStatus, WorldTransaction};
use crate::{
    JournalError,
    application::{HostBranchParent, branching::BranchRelayPort},
    controller::branching::host_branch_port_held,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

const TABLE: &str = "host_checkpoint_restore_sdk";
const SQL: &str = "CREATE TABLE host_checkpoint_restore_sdk (
    operation BLOB PRIMARY KEY NOT NULL REFERENCES host_checkpoint_restore_fence(operation),
    binding BLOB NOT NULL CHECK(length(binding)<=16384),
    sandbox BLOB NOT NULL CHECK(length(sandbox)=8),
    generation BLOB NOT NULL CHECK(length(generation)=8),
    port INTEGER NOT NULL CHECK(port BETWEEN 31000 AND 31099),
    credential TEXT NOT NULL UNIQUE CHECK(length(credential)=64),
    UNIQUE(sandbox,generation,port)
)";

/// A secret-bearing assignment for the protected native listener only.
/// It has no Debug, serialization or public response projection.
pub struct RestoreSdkAssignment {
    port: BranchRelayPort,
    credential: String,
}

impl RestoreSdkAssignment {
    #[must_use]
    pub const fn port(&self) -> BranchRelayPort {
        self.port
    }

    #[must_use]
    pub fn credential(&self) -> &str {
        &self.credential
    }
}

fn schema(connection: &Connection) -> Result<bool, JournalError> {
    let sql: Option<String> = connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name=?1",
            [TABLE],
            |row| row.get(0),
        )
        .optional()?;
    match sql.as_deref() {
        Some(SQL) => Ok(true),
        Some(_) => Err(JournalError::CorruptStore),
        None => Ok(false),
    }
}

pub(super) fn configure(connection: &Connection) -> Result<bool, JournalError> {
    if schema(connection)? {
        return Ok(false);
    }
    connection.execute_batch(SQL)?;
    Ok(true)
}

pub(super) fn has_assignment(
    connection: &Connection,
    operation: &[u8],
) -> Result<bool, JournalError> {
    if !schema(connection)? {
        return Err(JournalError::UnsupportedStore);
    }
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_restore_sdk WHERE operation=?1)",
        [operation],
        |row| row.get(0),
    )?)
}

pub(in crate::controller) fn restore_sdk_port_held(
    connection: &Connection,
    carrier: &HostBranchParent,
    port: BranchRelayPort,
) -> Result<bool, JournalError> {
    if !schema(connection)? {
        return Ok(false);
    }
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_restore_sdk WHERE sandbox=?1 AND generation=?2 AND port=?3)",
        params![carrier.sandbox().0.to_be_bytes(), carrier.generation().to_be_bytes(), port.get()],
        |row| row.get(0),
    )?)
}

impl ControllerJournal {
    pub(crate) fn checkpoint_restore_sdk(
        &mut self,
        root: &Path,
        original: &PreparationBinding<'_>,
        allocate: Option<(BranchRelayPort, String)>,
    ) -> Result<Option<RestoreSdkAssignment>, JournalError> {
        if self.bind_checkpoint_restore_fence(root, original, None)? != RestoreFenceStatus::Closed {
            return Err(JournalError::Conflict);
        }
        let (operation, binding) = original.key_and_bytes()?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        if !schema(&tx)? {
            return Err(JournalError::UnsupportedStore);
        }
        let prior: Option<(Vec<u8>, u16, String)> = tx.query_row(
            "SELECT binding,port,credential FROM host_checkpoint_restore_sdk WHERE operation=?1",
            [&operation],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional()?;
        if let Some((previous, port, credential)) = prior {
            let port = BranchRelayPort::new(port).ok_or(JournalError::CorruptStore)?;
            if previous != binding
                || allocate
                    .as_ref()
                    .is_some_and(|(requested, _)| *requested != port)
            {
                return Err(JournalError::Conflict);
            }
            if !valid(&credential) || host_branch_port_held(&tx, original.carrier, port)? {
                return Err(JournalError::CorruptStore);
            }
            return Ok(Some(RestoreSdkAssignment { port, credential }));
        }
        let Some((port, credential)) = allocate else {
            return Ok(None);
        };
        if !valid(&credential) {
            return Err(JournalError::InvalidHostEvidence);
        }
        let sandbox = original.carrier.sandbox().0.to_be_bytes();
        let generation = original.carrier.generation().to_be_bytes();
        if restore_sdk_port_held(&tx, original.carrier, port)?
            || host_branch_port_held(&tx, original.carrier, port)?
            || original
                .branch
                .is_some_and(|branch| branch.port == port.get())
        {
            return Err(JournalError::MaintenanceCapacity);
        }
        tx.execute(
            "INSERT INTO host_checkpoint_restore_sdk VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                operation,
                binding,
                sandbox,
                generation,
                port.get(),
                credential
            ],
        )?;
        tx.commit()?;
        Ok(Some(RestoreSdkAssignment { port, credential }))
    }
}

fn valid(credential: &str) -> bool {
    credential.len() == 64
        && credential
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
