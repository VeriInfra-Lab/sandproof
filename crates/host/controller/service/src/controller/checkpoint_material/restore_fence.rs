//! Durable ingress exclusion for the original in-place restore.
use super::{
    CheckpointMaterialWork, ControllerJournal, HostCheckpointMaterialPlan, PreparationBinding,
    WorldTransaction, bound_root, load, ownership,
};
use crate::{
    JournalError,
    application::{HostBranchBatchKey, branching::BranchAccessSelector},
};
use rusqlite::{Connection, OptionalExtension, params};
use sandbox_controller_core::{Generation, SandboxId};
use sandproof_protocol::SandboxId as BranchId;
use sandproof_protocol::lifecycle::{ContentDigest, OperationKey};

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
const LEGACY_ACTIVE_SQL: &str = "CREATE UNIQUE INDEX host_checkpoint_restore_fence_active
    ON host_checkpoint_restore_fence(sandbox,generation) WHERE source_open=0";

// Admission evaluates confirmed retirements under BEGIN IMMEDIATE. The index
// still covers both active fences and permanent denials.
const ACTIVE_SQL: &str = "CREATE INDEX host_checkpoint_restore_fence_active
    ON host_checkpoint_restore_fence(sandbox,generation) WHERE source_open=0";
const ACTIVE_TRIGGER: &str = "host_checkpoint_restore_one_in_progress";
const ACTIVE_TRIGGER_SQL: &str = "CREATE TRIGGER host_checkpoint_restore_one_in_progress
    BEFORE INSERT ON host_checkpoint_restore_fence
    WHEN NEW.source_open=0 AND EXISTS (
        SELECT 1 FROM host_checkpoint_restore_fence f
        WHERE f.sandbox=NEW.sandbox AND f.generation=NEW.generation AND f.source_open=0
        AND NOT EXISTS (SELECT 1 FROM host_checkpoint_restore_source_retired r
                        WHERE r.operation=f.operation AND r.evidence!=zeroblob(32))
    ) BEGIN SELECT RAISE(ABORT,'restore already in progress'); END";
const SUCCESSORS: &str = "host_checkpoint_restore_successor_source";
const SUCCESSOR_SQL: &str = "CREATE TABLE host_checkpoint_restore_successor_source (
    operation BLOB PRIMARY KEY NOT NULL REFERENCES host_checkpoint_restore_fence(operation) ON DELETE CASCADE,
    source BLOB NOT NULL REFERENCES host_checkpoint_restore_sdk_route(operation)
)";

const BRANCH_TABLE: &str = "host_checkpoint_restore_branch_fence";
const BRANCH_SQL: &str = "CREATE TABLE host_checkpoint_restore_branch_fence (
    operation BLOB PRIMARY KEY NOT NULL REFERENCES host_checkpoint_restore_fence(operation) ON DELETE CASCADE,
    batch BLOB NOT NULL CHECK(length(batch)<=4096),
    branch TEXT NOT NULL CHECK(length(branch) BETWEEN 1 AND 128)
)";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RestoreFenceStatus {
    Absent,
    Closed,
    SourceOpen,
}

pub(super) fn configure(connection: &Connection) -> Result<bool, JournalError> {
    let main = has_schema(connection)?;
    let branch = branch_schema(connection)?;
    let successor = successor_schema(connection)?;
    let trigger = exact_definition(connection, ACTIVE_TRIGGER, ACTIVE_TRIGGER_SQL)?;
    let legacy = index_sql(connection)?.as_deref() == Some(LEGACY_ACTIVE_SQL);
    if !main {
        if branch || successor || trigger {
            return Err(JournalError::CorruptStore);
        }
        connection.execute_batch(SQL)?;
        connection.execute_batch(ACTIVE_SQL)?;
    }
    if !branch {
        connection.execute_batch(BRANCH_SQL)?;
    }
    if legacy {
        if successor || trigger {
            return Err(JournalError::CorruptStore);
        }
        connection.execute_batch("DROP INDEX host_checkpoint_restore_fence_active")?;
        connection.execute_batch(ACTIVE_SQL)?;
    }
    if successor != trigger || (main && !legacy && !successor) {
        return Err(JournalError::CorruptStore);
    }
    if !successor {
        connection.execute_batch(SUCCESSOR_SQL)?;
        connection.execute_batch(ACTIVE_TRIGGER_SQL)?;
    }
    Ok(!main || !branch || !successor || legacy)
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
            Some(actual) if actual == sql || (name == ACTIVE && actual == LEGACY_ACTIVE_SQL) => {
                found += 1;
            }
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

fn index_sql(connection: &Connection) -> Result<Option<String>, JournalError> {
    Ok(connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name=?1",
            [ACTIVE],
            |row| row.get(0),
        )
        .optional()?)
}

fn successor_schema(connection: &Connection) -> Result<bool, JournalError> {
    exact_definition(connection, SUCCESSORS, SUCCESSOR_SQL)
}

fn exact_definition(
    connection: &Connection,
    name: &str,
    expected: &str,
) -> Result<bool, JournalError> {
    let sql: Option<String> = connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name=?1",
            [name],
            |row| row.get(0),
        )
        .optional()?;
    match sql.as_deref() {
        Some(actual) if actual == expected => Ok(true),
        Some(_) => Err(JournalError::CorruptStore),
        None => Ok(false),
    }
}

fn restored_ingress_closed(connection: &Connection, source: &[u8]) -> Result<bool, JournalError> {
    if !successor_schema(connection)? {
        return Ok(false);
    }
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_restore_successor_source s
         JOIN host_checkpoint_restore_fence f ON f.operation=s.operation
         WHERE s.source=?1 AND f.source_open=0)",
        [source],
        |row| row.get(0),
    )?)
}

fn branch_schema(connection: &Connection) -> Result<bool, JournalError> {
    let sql: Option<String> = connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name=?1",
            [BRANCH_TABLE],
            |row| row.get(0),
        )
        .optional()?;
    match sql.as_deref() {
        Some(BRANCH_SQL) => Ok(true),
        Some(_) => Err(JournalError::CorruptStore),
        None => Ok(false),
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
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_restore_fence
         WHERE operation=?1 AND binding=?2 AND source_open=0 AND reservation!=zeroblob(32))",
        params![operation, exact],
        |row| row.get(0),
    )?)
}

fn carrier_has_closed_fence(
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

fn batch_key(selector: &BranchAccessSelector) -> HostBranchBatchKey {
    HostBranchBatchKey {
        batch: selector.batch.clone(),
        operation: selector.operation.clone(),
    }
}

pub(in crate::controller) fn branch_ingress_closed(
    connection: &Connection,
    key: &HostBranchBatchKey,
    branch: Option<&BranchId>,
) -> Result<bool, JournalError> {
    if !branch_schema(connection)? {
        return Ok(false);
    }
    if successor_schema(connection)? {
        return Ok(connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM host_checkpoint_restore_branch_fence b
             JOIN host_checkpoint_restore_fence f ON f.operation=b.operation
             WHERE b.batch=?1 AND (?2 IS NULL OR b.branch=?2) AND f.source_open=0
             AND NOT EXISTS(SELECT 1 FROM host_checkpoint_restore_successor_source s WHERE s.operation=f.operation))",
            params![serde_json::to_vec(key)?, branch.map(BranchId::as_str)],
            |row| row.get(0),
        )?);
    }
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_restore_branch_fence b
            JOIN host_checkpoint_restore_fence f ON f.operation=b.operation
            WHERE b.batch=?1 AND (?2 IS NULL OR b.branch=?2) AND f.source_open=0)",
        params![serde_json::to_vec(key)?, branch.map(BranchId::as_str)],
        |row| row.get(0),
    )?)
}

// Called while observing or installing the whole-VM roster in its original
// writer transaction. A newer closed successor supersedes the old listener.
pub(super) fn current_branch_restore(
    connection: &Connection,
    selector: &BranchAccessSelector,
) -> Result<Option<Vec<u8>>, JournalError> {
    if !branch_schema(connection)? {
        return Ok(None);
    }
    let mut statement = connection.prepare(
        "SELECT f.operation FROM host_checkpoint_restore_branch_fence b
         JOIN host_checkpoint_restore_fence f ON f.operation=b.operation
         WHERE b.batch=?1 AND b.branch=?2 AND f.source_open=0",
    )?;
    let mut operations = statement.query(params![
        serde_json::to_vec(&batch_key(selector))?,
        selector.branch.as_str(),
    ])?;
    let mut selected = None;
    let mut has_closed_fence = false;
    while let Some(row) = operations.next()? {
        has_closed_fence = true;
        let operation: Vec<u8> = row.get(0)?;
        if !restored_ingress_closed(connection, &operation)?
            && selected.replace(operation).is_some()
        {
            return Err(JournalError::Conflict);
        }
    }
    if has_closed_fence && selected.is_none() {
        return Err(JournalError::Conflict);
    }
    Ok(selected)
}

fn original_ingress_closed(
    connection: &Connection,
    sandbox: SandboxId,
    generation: Generation,
) -> Result<bool, JournalError> {
    if !branch_schema(connection)? {
        return carrier_has_closed_fence(connection, sandbox, generation);
    }
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_restore_fence f
            LEFT JOIN host_checkpoint_restore_branch_fence b ON b.operation=f.operation
            WHERE f.sandbox=?1 AND f.generation=?2 AND f.source_open=0 AND b.operation IS NULL)",
        params![sandbox.0.to_be_bytes(), generation.to_be_bytes()],
        |row| row.get(0),
    )?)
}

impl ControllerJournal {
    /// Read metadata from the same adopted row already verified under the
    /// restore gate. The manifest must remain the accepted one.
    pub(crate) fn restore_material_plan(
        &self,
        work: &CheckpointMaterialWork,
    ) -> Result<HostCheckpointMaterialPlan, JournalError> {
        let connection = &self.journal.connection;
        self.committed_world.ensure_ready(connection)?;
        let saved = load(
            connection,
            "checkpoint=?1",
            [work.material.checkpoint.as_str()],
        )?
        .ok_or(JournalError::InvalidHostEvidence)?;
        if !saved.adopted
            || saved.digest != work.material.manifest
            || saved.receipt().digest()? != work.material.adoption
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        Ok(saved.plan)
    }

    pub(crate) fn checkpoint_restore_branch_ingress_closed(
        &self,
        selector: &BranchAccessSelector,
    ) -> Result<bool, JournalError> {
        let connection = &self.journal.connection;
        self.committed_world.ensure_ready(connection)?;
        branch_ingress_closed(connection, &batch_key(selector), Some(&selector.branch))
    }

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
        original_ingress_closed(connection, sandbox, generation)
    }

    pub(crate) fn checkpoint_restored_ingress_closed(
        &self,
        operation: &OperationKey,
    ) -> Result<bool, JournalError> {
        let connection = &self.journal.connection;
        self.committed_world.ensure_ready(connection)?;
        let closed = restored_ingress_closed(connection, &serde_json::to_vec(operation)?)?;
        self.committed_world.check_identity(connection)?;
        Ok(closed)
    }

    pub(crate) fn require_checkpoint_restore_resume(
        &self,
        root: &std::path::Path,
        binding: &PreparationBinding<'_>,
    ) -> Result<(), JournalError> {
        let connection = &self.journal.connection;
        self.committed_world.ensure_ready(connection)?;
        super::history::require_open(connection, &binding.original.reader.operation)?;
        let (operation, exact) = binding.key_and_bytes()?;
        if self.checkpoint_preparation(root, binding)? != super::CheckpointPreparationStatus::Absent
            || !matches_bound_reader(connection, &operation, &exact)?
            || ownership::reader(connection, &binding.original.reader)?
                .is_none_or(|(finished, _)| finished)
        {
            return Err(JournalError::Conflict);
        }
        Ok(())
    }

    pub(crate) fn require_unstarted_checkpoint_restore(
        &mut self,
        root: &std::path::Path,
        binding: &PreparationBinding<'_>,
    ) -> Result<(), JournalError> {
        if self.bind_checkpoint_restore_fence(root, binding, None, None)?
            != RestoreFenceStatus::Absent
            || ownership::reader(&self.journal.connection, &binding.original.reader)?.is_some()
        {
            return Err(JournalError::Conflict);
        }
        Ok(())
    }

    pub(crate) fn bind_checkpoint_restore_fence(
        &mut self,
        root: &std::path::Path,
        binding: &PreparationBinding<'_>,
        reservation: Option<ContentDigest>,
        readers: Option<&[ContentDigest]>,
    ) -> Result<RestoreFenceStatus, JournalError> {
        let (operation, exact) = binding.key_and_bytes()?;
        let sandbox = binding.carrier.sandbox();
        let generation = binding.carrier.generation();
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        bound_root(&tx, root)?;
        if !has_schema(&tx)? || (binding.branch.is_some() && !branch_schema(&tx)?) {
            return Err(JournalError::UnsupportedStore);
        }
        let source = binding
            .original
            .source_route
            .as_ref()
            .map(|route| serde_json::to_vec(&route.operation))
            .transpose()?;
        if source.is_some()
            && (!successor_schema(&tx)?
                || !exact_definition(&tx, ACTIVE_TRIGGER, ACTIVE_TRIGGER_SQL)?
                || index_sql(&tx)?.as_deref() != Some(ACTIVE_SQL))
        {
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
                if !source_open {
                    return Ok(RestoreFenceStatus::Closed);
                }
                let active = match (source.as_deref(), binding.branch) {
                    (Some(source), _) => restored_ingress_closed(&tx, source)?,
                    (None, Some(branch)) => branch_ingress_closed(
                        &tx,
                        &batch_key(&branch.selector),
                        Some(&branch.selector.branch),
                    )?,
                    (None, None) => original_ingress_closed(&tx, sandbox, generation)?,
                };
                if source_open && active {
                    return Err(JournalError::Conflict);
                }
                return Ok(RestoreFenceStatus::SourceOpen);
            }
            Some(_) => return Err(JournalError::Conflict),
            None => {}
        }
        if let Some(source) = source.as_deref() {
            if restored_ingress_closed(&tx, source)?
                || !super::restore_sdk::matches_retired_branch_binding(&tx, binding)?
                || tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM host_checkpoint_restore_fence f
                     WHERE f.sandbox=?1 AND f.generation=?2 AND f.source_open=0 AND NOT EXISTS(
                        SELECT 1 FROM host_checkpoint_restore_source_retired r WHERE r.operation=f.operation AND r.evidence!=zeroblob(32)))",
                    params![sandbox.0.to_be_bytes(), generation.to_be_bytes()],
                    |row| row.get::<_, bool>(0),
                )?
            {
                return Err(JournalError::Conflict);
            }
        } else if carrier_has_closed_fence(&tx, sandbox, generation)? {
            return Err(JournalError::Conflict);
        }
        let Some(reservation) = reservation.filter(|digest| *digest.as_bytes() != [0; 32]) else {
            return Ok(RestoreFenceStatus::Absent);
        };
        let (_, _, inserted, _) =
            ownership::pin_reader(&tx, root, &binding.original.reader, readers)?;
        if !inserted {
            return Err(JournalError::Conflict);
        }
        tx.execute(
            "INSERT INTO host_checkpoint_restore_fence (operation,sandbox,generation,binding,reservation) VALUES (?1,?2,?3,?4,?5)",
            params![operation, sandbox.0.to_be_bytes(), generation.to_be_bytes(), exact, reservation.as_bytes()],
        )?;
        if let Some(branch) = binding.branch {
            tx.execute(
                "INSERT INTO host_checkpoint_restore_branch_fence (operation,batch,branch) VALUES (?1,?2,?3)",
                params![operation, serde_json::to_vec(&batch_key(&branch.selector))?, branch.selector.branch.as_str()],
            )?;
        }
        if let Some(source) = source {
            tx.execute(
                "INSERT INTO host_checkpoint_restore_successor_source (operation,source) VALUES (?1,?2)",
                params![operation, source],
            )?;
        }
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
