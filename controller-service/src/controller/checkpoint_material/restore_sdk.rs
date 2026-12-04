//! Private SDK allocation in the original host journal.

use super::{
    ControllerJournal, PreparationBinding, RestoreFenceStatus, WorldTransaction, bound_root,
};
use crate::{
    JournalError,
    application::{
        HostBranchParent,
        branching::{BranchAccessSelector, BranchRelayPort},
    },
    capture::SourceProcessIdentity,
    controller::branching::host_branch_port_held,
};
use rusqlite::{Connection, OptionalExtension, params};
use sandproof_protocol::checkpoint::restore::RestoreRouteIdentity;
use serde::Serialize;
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
const ROUTES: &str = "host_checkpoint_restore_sdk_route";
const ROUTE_SQL: &str = "CREATE TABLE host_checkpoint_restore_sdk_route (
    operation BLOB PRIMARY KEY NOT NULL REFERENCES host_checkpoint_restore_sdk(operation) ON DELETE CASCADE,
    route BLOB NOT NULL CHECK(length(route) BETWEEN 1 AND 16384)
)";

#[derive(Serialize)]
struct RouteBinding {
    route: RestoreRouteIdentity,
    carrier: HostBranchParent,
    process: SourceProcessIdentity,
    branch: Option<BranchAccessSelector>,
}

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
    exact_schema(connection, TABLE, SQL)
}

fn exact_schema(
    connection: &Connection,
    table: &str,
    expected: &str,
) -> Result<bool, JournalError> {
    let sql: Option<String> = connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name=?1",
            [table],
            |row| row.get(0),
        )
        .optional()?;
    match sql.as_deref() {
        Some(sql) if sql == expected => Ok(true),
        Some(_) => Err(JournalError::CorruptStore),
        None => Ok(false),
    }
}

pub(super) fn configure(connection: &Connection) -> Result<bool, JournalError> {
    let sdk = schema(connection)?;
    let routes = exact_schema(connection, ROUTES, ROUTE_SQL)?;
    if !sdk {
        if routes {
            return Err(JournalError::CorruptStore);
        }
        connection.execute_batch(SQL)?;
    }
    if !routes {
        connection.execute_batch(ROUTE_SQL)?;
    }
    Ok(!sdk || !routes)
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
    /// Preserve the exact selected listener before its evidence can leave the host.
    pub(crate) fn confirm_checkpoint_sdk_route(
        &mut self,
        root: &Path,
        original: &PreparationBinding<'_>,
        route: &RestoreRouteIdentity,
    ) -> Result<(), JournalError> {
        let work = &original.original.reader;
        let destination = work.destination.as_ref().ok_or(JournalError::Conflict)?;
        if original.original.domain != super::CheckpointPreparationDomain::Restore
            || route.operation != work.operation
            || !route.matches_parent(destination)
            || match (&route.execution.target, original.branch) {
                (sandproof_protocol::checkpoint::TargetId::Original { .. }, None) => false,
                (sandproof_protocol::checkpoint::TargetId::Branch { branch }, Some(scope)) => {
                    *branch != scope.selector.branch
                }
                _ => true,
            }
        {
            return Err(JournalError::Conflict);
        }
        let (operation, binding) = original.key_and_bytes()?;
        let encoded = serde_json::to_vec(&RouteBinding {
            route: route.clone(),
            carrier: original.carrier.clone(),
            process: original.process.clone(),
            branch: original.branch.map(|scope| scope.selector.clone()),
        })?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        bound_root(&tx, root)?;
        if !schema(&tx)? || !exact_schema(&tx, ROUTES, ROUTE_SQL)? {
            return Err(JournalError::UnsupportedStore);
        }
        let matches: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM host_checkpoint_restore_sdk s
             JOIN host_checkpoint_restore_fence f ON f.operation=s.operation
             WHERE s.operation=?1 AND s.binding=?2 AND f.binding=s.binding
             AND s.port=?3 AND s.sandbox=f.sandbox AND s.generation=f.generation AND f.source_open=0)",
            params![operation, binding, route.port.get()],
            |row| row.get(0),
        )?;
        if !matches {
            return Err(JournalError::Conflict);
        }
        let prior: Option<Vec<u8>> = tx
            .query_row(
                "SELECT route FROM host_checkpoint_restore_sdk_route WHERE operation=?1",
                [&operation],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(prior) = prior {
            return if prior == encoded {
                Ok(())
            } else {
                Err(JournalError::ConflictingReceipt)
            };
        }
        tx.execute(
            "INSERT INTO host_checkpoint_restore_sdk_route(operation,route) VALUES (?1,?2)",
            params![operation, encoded],
        )?;
        tx.commit()
    }

    /// Read a confirmed route, never a speculative SDK assignment.
    pub(crate) fn checkpoint_restored_sdk_route(
        &self,
        root: &Path,
        route: &RestoreRouteIdentity,
        carrier: &HostBranchParent,
        process: &SourceProcessIdentity,
        branch: Option<&BranchAccessSelector>,
    ) -> Result<RestoreSdkAssignment, JournalError> {
        let connection = &self.journal.connection;
        self.committed_world.ensure_ready(connection)?;
        bound_root(connection, root)?;
        if !schema(connection)? || !exact_schema(connection, ROUTES, ROUTE_SQL)? {
            return Err(JournalError::UnsupportedStore);
        }
        let (saved, credential): (Vec<u8>, String) = connection
            .query_row(
                "SELECT r.route,s.credential FROM host_checkpoint_restore_sdk_route r
             JOIN host_checkpoint_restore_sdk s ON s.operation=r.operation
             JOIN host_checkpoint_restore_fence f ON f.operation=s.operation
             WHERE r.operation=?1 AND s.sandbox=?2 AND s.generation=?3 AND s.port=?4
             AND f.sandbox=s.sandbox AND f.generation=s.generation
             AND f.binding=s.binding AND f.source_open=0",
                params![
                    serde_json::to_vec(&route.operation)?,
                    carrier.sandbox().0.to_be_bytes(),
                    carrier.generation().to_be_bytes(),
                    route.port.get()
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(JournalError::Conflict)?;
        let expected = serde_json::to_vec(&RouteBinding {
            route: route.clone(),
            carrier: carrier.clone(),
            process: process.clone(),
            branch: branch.cloned(),
        })?;
        let port = BranchRelayPort::new(route.port.get()).ok_or(JournalError::Conflict)?;
        if saved != expected
            || !valid(&credential)
            || host_branch_port_held(connection, carrier, port)?
        {
            return Err(JournalError::Conflict);
        }
        self.committed_world.check_identity(connection)?;
        Ok(RestoreSdkAssignment { port, credential })
    }

    pub(crate) fn checkpoint_restore_sdk(
        &mut self,
        root: &Path,
        original: &PreparationBinding<'_>,
        allocate: Option<(BranchRelayPort, String)>,
    ) -> Result<Option<RestoreSdkAssignment>, JournalError> {
        if self.bind_checkpoint_restore_fence(root, original, None, None)?
            != RestoreFenceStatus::Closed
        {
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
