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
use sandproof_protocol::{
    checkpoint::{TargetExecution, TargetId, restore::RestoreRouteIdentity},
    lifecycle::{ContentDigest, LifecycleAccessIdentity, OperationKey},
};
use serde::{Deserialize, Serialize};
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

const RETIREMENTS: &str = "host_checkpoint_restore_source_retired";
const RETIREMENT_SQL: &str = "CREATE TABLE host_checkpoint_restore_source_retired (
    operation BLOB PRIMARY KEY NOT NULL REFERENCES host_checkpoint_restore_sdk_route(operation),
    evidence BLOB NOT NULL CHECK(length(evidence)=32)
)";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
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
    let retired = exact_schema(connection, RETIREMENTS, RETIREMENT_SQL)?;
    if retired && !routes {
        return Err(JournalError::CorruptStore);
    }
    if !sdk {
        if routes {
            return Err(JournalError::CorruptStore);
        }
        connection.execute_batch(SQL)?;
    }
    if !routes {
        connection.execute_batch(ROUTE_SQL)?;
    }
    if !retired {
        connection.execute_batch(RETIREMENT_SQL)?;
    }
    Ok(!sdk || !routes || !retired)
}

pub(super) fn matches_retired_source(
    connection: &Connection,
    operation: &[u8],
) -> Result<bool, JournalError> {
    if !exact_schema(connection, RETIREMENTS, RETIREMENT_SQL)? {
        return Err(JournalError::UnsupportedStore);
    }
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_restore_source_retired WHERE operation=?1 AND evidence!=zeroblob(32))",
        [operation],
        |row| row.get(0),
    )?)
}

pub(super) fn matches_retired_branch_binding(
    connection: &Connection,
    binding: &PreparationBinding<'_>,
) -> Result<bool, JournalError> {
    let (Some(route), Some(branch)) = (&binding.original.source_route, binding.branch) else {
        return Err(JournalError::Conflict);
    };
    let operation = serde_json::to_vec(&route.operation)?;
    if !matches_retired_source(connection, &operation)? {
        return Ok(false);
    }
    let expected = serde_json::to_vec(&RouteBinding {
        route: route.clone(),
        carrier: binding.carrier.clone(),
        process: binding.process.clone(),
        branch: Some(branch.selector.clone()),
    })?;
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_restore_sdk_route r
         JOIN host_checkpoint_restore_sdk sdk ON sdk.operation=r.operation
         JOIN host_checkpoint_restore_fence f ON f.operation=r.operation
         WHERE r.operation=?1 AND r.route=?2 AND sdk.binding=f.binding
         AND sdk.sandbox=f.sandbox AND sdk.generation=f.generation AND sdk.port=?3 AND f.source_open=0)",
        params![operation, expected, route.port.get()],
        |row| row.get(0),
    )?)
}

#[derive(Deserialize)]
struct SelectedFenceWork {
    reader: super::CheckpointMaterialWork,
    restore_branch: sandproof_protocol::SandboxId,
    source_route: Option<RestoreRouteIdentity>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectedFenceScope {
    selector: BranchAccessSelector,
    port: u16,
}

pub(in crate::controller) struct SelectedBranchForRoster {
    pub(in crate::controller) route: RestoreRouteIdentity,
    pub(in crate::controller) credential: String,
}

pub(in crate::controller) fn selected_branch_for_roster(
    connection: &Connection,
    carrier: &HostBranchParent,
    selector: &BranchAccessSelector,
    (current_port, current_generation): (u16, u64),
) -> Result<Option<SelectedBranchForRoster>, JournalError> {
    let Some(operation) = super::restore_fence::current_branch_restore(connection, selector)?
    else {
        return Ok(None);
    };
    if !schema(connection)?
        || !exact_schema(connection, ROUTES, ROUTE_SQL)?
        || !matches_retired_source(connection, &operation)?
    {
        return Err(JournalError::Conflict);
    }
    let (raw, binding, port, credential): (Vec<u8>, Vec<u8>, u16, String) = connection
        .query_row(
            "SELECT r.route,f.binding,s.port,s.credential FROM host_checkpoint_restore_sdk_route r
             JOIN host_checkpoint_restore_sdk s ON s.operation=r.operation
             JOIN host_checkpoint_restore_fence f ON f.operation=s.operation
             WHERE r.operation=?1 AND f.sandbox=?2 AND f.generation=?3
             AND f.sandbox=s.sandbox AND f.generation=s.generation
             AND f.binding=s.binding AND f.source_open=0 AND f.reservation!=zeroblob(32)",
            params![
                operation,
                carrier.sandbox().0.to_be_bytes(),
                carrier.generation().to_be_bytes(),
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?
        .ok_or(JournalError::Conflict)?;
    let saved: RouteBinding = serde_json::from_slice(&raw)?;
    let (work, original_carrier, process, scope): (
        SelectedFenceWork,
        HostBranchParent,
        SourceProcessIdentity,
        SelectedFenceScope,
    ) = serde_json::from_slice(&binding)?;
    let route = saved.route;
    let source_port = work
        .source_route
        .as_ref()
        .map_or(current_port, |source| source.port.get());
    let source_generation = work
        .source_route
        .as_ref()
        .map_or(current_generation, |source| {
            source.execution.generation.get()
        });
    if &saved.carrier != carrier
        || &original_carrier != carrier
        || saved.process != process
        || saved.branch.as_ref() != Some(selector)
        || &scope.selector != selector
        || scope.port != source_port
        || work.restore_branch != selector.branch
        || work.reader.operation != route.operation
        || serde_json::to_vec(&route.operation)? != operation
        || route.operation == selector.operation
        || route.operation.owner != selector.operation.owner
        || route.operation.deployment != selector.operation.deployment
        || work.reader.destination.as_ref().is_none_or(|parent| {
            &parent.node != carrier.node()
                || parent.node != work.reader.node
                || !route.matches_parent(parent)
        })
        || route.execution.session != selector.batch.parent
        || route.execution.incarnation != selector.batch.incarnation
        || route.execution.target
            != (TargetId::Branch {
                branch: selector.branch.clone(),
            })
        || source_generation.checked_add(1) != Some(route.execution.generation.get())
        || route.port.get() != port
        || BranchRelayPort::new(port).is_none()
        || !valid(&credential)
    {
        return Err(JournalError::Conflict);
    }
    Ok(Some(SelectedBranchForRoster { route, credential }))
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

    /// Resolve a whole-VM installation through the exact committed batch row.
    pub(crate) fn checkpoint_migrated_sdk_assignment(
        &self,
        root: &Path,
        route: &RestoreRouteIdentity,
        branch: &crate::application::HostBranchRoute,
    ) -> Result<Option<RestoreSdkAssignment>, JournalError> {
        let Some(migrated) = branch.migrated() else {
            return Ok(None);
        };
        let connection = &self.journal.connection;
        bound_root(connection, root)?;
        if migrated != route || !valid(branch.token()) || branch.port().get() != route.port.get() {
            return Err(JournalError::Conflict);
        }
        self.committed_world.check_identity(connection)?;
        Ok(Some(RestoreSdkAssignment {
            port: branch.port(),
            credential: branch.token().to_owned(),
        }))
    }

    /// Select the confirmed replacement listener on this original lifecycle carrier.
    /// A closed source with no exact replacement is still unobservable.
    pub(crate) fn checkpoint_original_lifecycle_listener(
        &self,
        identity: &LifecycleAccessIdentity,
        selected: &RestoreRouteIdentity,
        carrier: &HostBranchParent,
        process: &SourceProcessIdentity,
    ) -> Result<RestoreSdkAssignment, JournalError> {
        if !self.checkpoint_restore_ingress_closed(carrier.sandbox(), carrier.generation())? {
            return Err(JournalError::Conflict);
        }
        let connection = &self.journal.connection;
        if !schema(connection)? || !exact_schema(connection, ROUTES, ROUTE_SQL)? {
            return Err(JournalError::UnresolvedAction);
        }
        let (raw, credential, port): (Vec<u8>, String, u16) = connection
            .query_row(
                "SELECT r.route,s.credential,s.port FROM host_checkpoint_restore_sdk_route r
                 JOIN host_checkpoint_restore_sdk s ON s.operation=r.operation
                 JOIN host_checkpoint_restore_fence f ON f.operation=s.operation
                 LEFT JOIN host_checkpoint_restore_branch_fence b ON b.operation=f.operation
                 WHERE r.operation=?1 AND s.sandbox=?2 AND s.generation=?3 AND f.sandbox=s.sandbox
                   AND f.generation=s.generation AND f.binding=s.binding AND f.source_open=0
                   AND b.operation IS NULL",
                params![
                    serde_json::to_vec(&selected.operation)?,
                    carrier.sandbox().0.to_be_bytes(),
                    carrier.generation().to_be_bytes()
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
            .ok_or(JournalError::UnresolvedAction)?;
        let binding: RouteBinding = serde_json::from_slice(&raw)?;
        let route = binding.route;
        let port = BranchRelayPort::new(port).ok_or(JournalError::Conflict)?;
        if route != *selected
            || binding.carrier != *carrier
            || binding.process != *process
            || binding.branch.is_some()
            || !matches!(route.execution.target, TargetId::Original { .. })
            || !route.matches_parent(identity)
            || route.port != port.nonzero()
            || !valid(&credential)
            || host_branch_port_held(connection, carrier, port)?
            || self.checkpoint_restored_ingress_closed(&route.operation)?
        {
            return Err(JournalError::Conflict);
        }
        self.committed_world.check_identity(connection)?;
        Ok(RestoreSdkAssignment { port, credential })
    }

    /// Persist exact old-source retirement while the caller holds the original
    /// recovery gate. A repeated observation returns the original proof.
    pub(crate) fn confirm_checkpoint_source_retirement(
        &mut self,
        root: &Path,
        original: &PreparationBinding<'_>,
        route: &RestoreRouteIdentity,
        evidence: ContentDigest,
    ) -> Result<(), JournalError> {
        if route.operation != original.original.reader.operation || *evidence.as_bytes() == [0; 32]
        {
            return Err(JournalError::ConflictingReceipt);
        }
        let (operation, binding) = original.key_and_bytes()?;
        let exact_route = serde_json::to_vec(&RouteBinding {
            route: route.clone(),
            carrier: original.carrier.clone(),
            process: original.process.clone(),
            branch: original.branch.map(|scope| scope.selector.clone()),
        })?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        bound_root(&tx, root)?;
        if !exact_schema(&tx, RETIREMENTS, RETIREMENT_SQL)? {
            return Err(JournalError::UnsupportedStore);
        }
        let stored: Option<Option<Vec<u8>>> = tx.query_row(
            "SELECT retired.evidence FROM host_checkpoint_restore_sdk_route r
             JOIN host_checkpoint_restore_sdk s ON s.operation=r.operation
             JOIN host_checkpoint_restore_fence f ON f.operation=s.operation
             LEFT JOIN host_checkpoint_restore_source_retired retired ON retired.operation=r.operation
             WHERE r.operation=?1 AND r.route=?2 AND s.binding=?3 AND f.binding=s.binding
             AND f.source_open=0 AND s.port=?4",
            params![operation, exact_route, binding, route.port.get()],
            |row| row.get(0),
        ).optional()?;
        match stored {
            None => return Err(JournalError::Conflict),
            Some(Some(prior)) => {
                return if prior == evidence.as_bytes().as_slice() {
                    Ok(())
                } else {
                    Err(JournalError::ConflictingReceipt)
                };
            }
            Some(None) => {}
        }
        tx.execute(
            "INSERT INTO host_checkpoint_restore_source_retired(operation,evidence) VALUES (?1,?2)",
            params![operation, evidence.as_bytes()],
        )?;
        tx.commit()
    }

    /// Resolve the selected execution as a new original branch source.
    ///
    /// Callers hold the current carrier and original management gate. The
    /// branch selector is re-read from the active batch, while the assignment
    /// is served only from the confirmed replacement row for this generation.
    pub(crate) fn checkpoint_restored_branch_source(
        &self,
        root: &Path,
        source: (&TargetExecution, &OperationKey),
        route: &RestoreRouteIdentity,
        carrier: &HostBranchParent,
        process: &SourceProcessIdentity,
    ) -> Result<RestoreSdkAssignment, JournalError> {
        let (source, operation) = source;
        let TargetId::Branch { branch } = &source.target else {
            return Err(JournalError::Conflict);
        };
        if !route.matches_branch_source(source, operation) {
            return Err(JournalError::Conflict);
        }
        let selector = self.checkpoint_restore_branch_selector(carrier, branch)?;
        let assignment =
            self.checkpoint_restored_sdk_route(root, route, carrier, process, Some(&selector))?;
        let connection = &self.journal.connection;
        if !matches_retired_source(connection, &serde_json::to_vec(&route.operation)?)? {
            return Err(JournalError::Conflict);
        }
        self.committed_world.check_identity(connection)?;
        Ok(assignment)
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
