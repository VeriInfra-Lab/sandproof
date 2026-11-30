use super::{
    ControllerJournal, HostCheckpointMaterialLimits, HostCheckpointMaterialPlan, JournalError,
    WorldTransaction, bound_root, load,
};
use rusqlite::{Connection, OptionalExtension, params};
use sandproof_protocol::{
    checkpoint::{Action, host::SaveIntent},
    lifecycle::{IncarnationId, OperationBinding},
};
use std::path::Path;

pub(super) const CAPTURE_SQL: &str = "CREATE TABLE IF NOT EXISTS host_checkpoint_capture (
    operation BLOB PRIMARY KEY NOT NULL CHECK(length(operation)<=512),
    intent BLOB NOT NULL CHECK(length(intent)<=4096),
    budget INTEGER NOT NULL CHECK(budget>0)
)";

fn key(intent: &SaveIntent) -> Result<Vec<u8>, JournalError> {
    Ok(serde_json::to_vec(&intent.operation)?)
}

fn recorded(tx: &Connection, operation: &[u8]) -> Result<Option<Vec<u8>>, JournalError> {
    Ok(tx
        .query_row(
            "SELECT intent FROM host_checkpoint_capture WHERE operation=?1",
            [operation],
            |row| row.get(0),
        )
        .optional()?)
}

fn require_not_failed(tx: &Connection, operation: &[u8]) -> Result<(), JournalError> {
    let failed: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_material_failed WHERE operation=?1)",
        [operation],
        |row| row.get(0),
    )?;
    if failed {
        return Err(JournalError::OperationFailed);
    }
    Ok(())
}

pub(super) fn check_capture_binding(
    tx: &Connection,
    operation: &[u8],
    plan: &HostCheckpointMaterialPlan,
    bytes: i64,
) -> Result<(), JournalError> {
    if let Some(binding) = recorded(tx, operation)? {
        let intent: SaveIntent = serde_json::from_slice(&binding)?;
        if plan.accepted_request != binding || bytes.unsigned_abs() > intent.storage_bytes.get() {
            return Err(JournalError::Conflict);
        }
    }
    Ok(())
}

pub(super) fn pending_capture_usage(
    tx: &Connection,
    except: &[u8],
) -> Result<(u32, u64), JournalError> {
    let (count, bytes): (u32, i64) = tx.query_row(
        "SELECT count(*),coalesce(sum(c.budget),0)
         FROM host_checkpoint_capture c
         LEFT JOIN host_checkpoint_material m ON m.operation=c.operation
         LEFT JOIN host_checkpoint_material_failed f ON f.operation=c.operation
         WHERE m.operation IS NULL AND f.operation IS NULL AND c.operation != ?1",
        [except],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok((
        count,
        u64::try_from(bytes).map_err(|_| JournalError::CorruptStore)?,
    ))
}

pub(super) fn check_parent_unload_captures(
    tx: &WorldTransaction<'_>,
    binding: &OperationBinding,
    incarnation: IncarnationId,
    limits: HostCheckpointMaterialLimits,
) -> Result<(), JournalError> {
    let installed: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='host_checkpoint_capture')",
        [],
        |row| row.get(0),
    )?;
    if !installed {
        return Ok(());
    }
    let failure_schema: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='host_checkpoint_material_failed')",
        [],
        |row| row.get(0),
    )?;
    let terminal_filter = if failure_schema {
        "AND NOT EXISTS(SELECT 1 FROM host_checkpoint_material_failed f WHERE f.operation=c.operation)"
    } else {
        ""
    };
    let mut select = tx.prepare(&format!(
        "SELECT c.operation,c.intent FROM host_checkpoint_capture c
         LEFT JOIN host_checkpoint_material m ON m.operation=c.operation
         WHERE m.operation IS NULL {terminal_filter} LIMIT ?1",
    ))?;
    let rows = select.query_map([i64::from(limits.max_checkpoints) + 1], |row| {
        Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?))
    })?;
    for (index, row) in rows.enumerate() {
        let (operation, bytes) = row?;
        let intent: SaveIntent = serde_json::from_slice(&bytes)?;
        if index >= limits.max_checkpoints as usize
            || !intent.valid()
            || key(&intent)? != operation
            || serde_json::to_vec(&intent)? != bytes
        {
            return Err(JournalError::CorruptStore);
        }
        let Action::Checkpoint { expected, .. } = &intent.request.action else {
            return Err(JournalError::CorruptStore);
        };
        if intent.node == binding.node
            && intent.operation.owner == binding.key.owner
            && expected.execution.session == binding.session
            && expected.execution.incarnation == incarnation
        {
            return Err(JournalError::Conflict);
        }
    }
    Ok(())
}

impl ControllerJournal {
    pub(crate) fn admit_checkpoint_capture(
        &mut self,
        root: &Path,
        intent: &SaveIntent,
    ) -> Result<bool, JournalError> {
        let operation = key(intent)?;
        let binding = serde_json::to_vec(intent)?;
        let budget = i64::try_from(intent.storage_bytes.get())
            .map_err(|_| JournalError::MaintenanceCapacity)?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let limits = bound_root(&tx, root)?;
        if let Some(original) = recorded(&tx, &operation)? {
            return if original == binding {
                require_not_failed(&tx, &operation)?;
                Ok(false)
            } else {
                Err(JournalError::Conflict)
            };
        }
        require_not_failed(&tx, &operation)?;
        super::history::require_open(&tx, &intent.operation)?;
        if load(&tx, "operation=?1", [&operation])?.is_some() {
            return Err(JournalError::Conflict);
        }
        let Action::Checkpoint { expected, .. } = &intent.request.action else {
            return Err(JournalError::Conflict);
        };
        super::super::lifecycle_inbox::require_checkpoint_work_compatible(
            &tx,
            &intent.node,
            &intent.operation.owner,
            Some((&expected.execution.session, expected.execution.incarnation)),
        )?;
        let (count, used): (u32, i64) = tx.query_row(
            "SELECT count(*),coalesce(sum(m.reserved_bytes),0)
             FROM host_checkpoint_material m LEFT JOIN host_checkpoint_material_retirement r
             ON m.checkpoint=r.checkpoint WHERE r.removed IS NOT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let used = u64::try_from(used).map_err(|_| JournalError::CorruptStore)?;
        let (pending, charged) = pending_capture_usage(&tx, &operation)?;
        if count.saturating_add(pending) >= limits.max_checkpoints
            || limits
                .max_bytes
                .saturating_sub(used)
                .saturating_sub(charged)
                < intent.storage_bytes.get()
        {
            return Err(JournalError::MaintenanceCapacity);
        }
        tx.execute(
            "INSERT INTO host_checkpoint_capture VALUES(?1,?2,?3)",
            params![operation, binding, budget],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn checkpoint_capture_started(
        &self,
        root: &Path,
        intent: &SaveIntent,
    ) -> Result<bool, JournalError> {
        self.world()?;
        let conn = &self.journal.connection;
        bound_root(conn, root)?;
        let operation = key(intent)?;
        match recorded(conn, &operation)? {
            Some(binding) if binding == serde_json::to_vec(intent)? => {
                require_not_failed(conn, &operation)?;
                Ok(true)
            }
            Some(_) => Err(JournalError::Conflict),
            None => Ok(false),
        }
    }

    pub(crate) fn checkpoint_capture_plan(
        &self,
        root: &Path,
        intent: &SaveIntent,
    ) -> Result<Option<HostCheckpointMaterialPlan>, JournalError> {
        self.world()?;
        let conn = &self.journal.connection;
        bound_root(conn, root)?;
        let operation = key(intent)?;
        let expected = serde_json::to_vec(intent)?;
        match recorded(conn, &operation)? {
            Some(binding) if binding == expected => {
                require_not_failed(conn, &operation)?;
                Ok(load(conn, "operation=?1", [operation])?.map(|row| row.plan))
            }
            Some(_) => Err(JournalError::Conflict),
            None => Ok(None),
        }
    }
}
