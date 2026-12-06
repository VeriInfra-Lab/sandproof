//! Retire terminal checkpoint replay records using the original center window.
use super::{ControllerJournal, WorldTransaction, bound_root, files, load};
use crate::{CheckpointMaterialCutoff, CheckpointMaterialRetirement, JournalError};
use rusqlite::{Connection, OptionalExtension, params};
use sandproof_protocol::{
    DeploymentId, TenantId,
    internal::NodeIdentity,
    lifecycle::{OperationKey, RequestWindowId},
};
use std::path::Path;

pub(super) const SQL: &str = "CREATE TABLE IF NOT EXISTS host_checkpoint_history_window (
    deployment TEXT NOT NULL, owner TEXT NOT NULL,
    closed_through BLOB NOT NULL CHECK(length(closed_through)=8),
    PRIMARY KEY(deployment,owner)
)";

/// An authenticated center declares that it will never initiate a checkpoint
/// in these closed public request windows. The keys are exact original work
/// the center no longer needs to replay. They are supplied in dependency order
/// (reader before material, physical child before its parent).
pub struct CheckpointHistoryRetirement {
    pub node: NodeIdentity,
    pub owner: TenantId,
    pub closed_through: RequestWindowId,
    pub operations: Vec<OperationKey>,
}

fn frontier(
    conn: &Connection,
    deployment: &DeploymentId,
    owner: &TenantId,
) -> Result<u64, JournalError> {
    let saved: Option<Vec<u8>> = conn
        .query_row(
            "SELECT closed_through FROM host_checkpoint_history_window WHERE deployment=?1 AND owner=?2",
            params![deployment.as_str(), owner.as_str()],
            |row| row.get(0),
        )
        .optional()?;
    saved.map_or(Ok(0), |bytes| {
        Ok(u64::from_be_bytes(
            bytes.try_into().map_err(|_| JournalError::CorruptStore)?,
        ))
    })
}

pub(super) fn require_open(conn: &Connection, key: &OperationKey) -> Result<(), JournalError> {
    if key.window.get() <= frontier(conn, &key.deployment, &key.owner)? {
        return Err(JournalError::ObsoleteReceipt);
    }
    Ok(())
}

fn forget_reader(
    tx: &WorldTransaction<'_>,
    operation: &[u8],
    node: &NodeIdentity,
) -> Result<bool, JournalError> {
    let binding: Option<Vec<u8>> = tx
        .query_row(
            "SELECT binding FROM host_checkpoint_material_reader WHERE operation=?1 AND finished=1",
            [operation],
            |row| row.get(0),
        )
        .optional()?;
    let Some(binding) = binding else {
        return Ok(false);
    };
    let closed_fence = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_restore_fence WHERE operation=?1 AND source_open=0)",
        [operation],
        |row| row.get(0),
    )?;
    if closed_fence && !super::fenced_exit::settled(tx, operation)? {
        return Ok(false);
    }
    let (reader, _) = super::ownership::decode_reader(&binding)?;
    if serde_json::to_vec(&reader.operation)? != operation {
        return Err(JournalError::CorruptStore);
    }
    if reader.node != *node {
        return Err(JournalError::Conflict);
    }
    let evidence: Option<Vec<u8>> = tx
        .query_row(
            "SELECT evidence FROM host_checkpoint_preparation WHERE operation=?1",
            [operation],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(evidence) = evidence {
        if evidence.is_empty() || !evidence.len().is_multiple_of(32) {
            return Err(JournalError::CorruptStore);
        }
        if evidence.chunks_exact(32).any(|slot| slot == [0; 32])
            && !(closed_fence
                && super::fenced_exit::dispatched_at_retirement(tx, operation)? == Some([0; 32]))
        {
            let finished_restore = evidence.as_slice() == [0; 32]
                && super::preparation::rollback(tx, operation)?.is_some_and(|(_, issued)| issued == 2)
                && tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM host_checkpoint_restore_fence WHERE operation=?1 AND source_open=1)",
                    [operation],
                    |row| row.get::<_, bool>(0),
                )?;
            if !finished_restore {
                return Ok(false);
            }
        }
    }
    tx.execute(
        "DELETE FROM host_checkpoint_restore_fence WHERE operation=?1",
        [operation],
    )?;
    tx.execute(
        "DELETE FROM host_checkpoint_preparation_dispatch WHERE operation=?1",
        [operation],
    )?;
    tx.execute(
        "DELETE FROM host_checkpoint_preparation WHERE operation=?1",
        [operation],
    )?;
    tx.execute(
        "DELETE FROM host_checkpoint_material_reader WHERE operation=?1",
        [operation],
    )?;
    Ok(true)
}

fn forget_material(
    tx: &WorldTransaction<'_>,
    root: &Path,
    retirement: &CheckpointHistoryRetirement,
    operation: &[u8],
) -> Result<bool, JournalError> {
    let binding: Option<Vec<u8>> = tx.query_row(
        "SELECT retired.binding FROM host_checkpoint_material AS material
         JOIN host_checkpoint_material_retirement AS retired USING(checkpoint)
         WHERE material.operation=?1 AND retired.removed=1
         AND NOT EXISTS(SELECT 1 FROM host_checkpoint_material_reader WHERE checkpoint=material.checkpoint)
         AND NOT EXISTS(SELECT 1 FROM host_checkpoint_material_parent WHERE parent=material.checkpoint)",
        [operation],
        |row| row.get(0),
    ).optional()?;
    let Some(binding) = binding else {
        return Ok(false);
    };
    let permit: CheckpointMaterialRetirement = serde_json::from_slice(&binding)?;
    let saved = load(tx, "operation=?1", [operation])?.ok_or(JournalError::CorruptStore)?;
    if permit.host != retirement.node || saved.plan.source.node != retirement.node {
        return Err(JournalError::Conflict);
    }
    if let CheckpointMaterialCutoff::Deleted { operation } = &permit.cutoff
        && operation.window.get() > retirement.closed_through.get()
    {
        return Ok(false);
    }
    if !saved.adopted
        || permit.saving_operation != saved.plan.operation
        || permit.checkpoint != saved.plan.checkpoint
        || permit.manifest != saved.digest
        || permit.adoption != saved.receipt().digest()?
        || serde_json::to_vec(&permit)? != binding
    {
        return Err(JournalError::CorruptStore);
    }
    let seal = saved.seal.as_ref().ok_or(JournalError::CorruptStore)?;
    files::finish_retirement(root, saved.digest, seal)?;
    let checkpoint = saved.plan.checkpoint.as_str();
    tx.execute(
        "DELETE FROM host_checkpoint_material_parent WHERE child=?1",
        [checkpoint],
    )?;
    tx.execute(
        "DELETE FROM host_checkpoint_material_retirement WHERE checkpoint=?1",
        [checkpoint],
    )?;
    tx.execute(
        "DELETE FROM host_checkpoint_material WHERE operation=?1",
        [operation],
    )?;
    Ok(true)
}

impl ControllerJournal {
    pub(crate) fn retire_checkpoint_history(
        &mut self,
        root: &Path,
        retirement: &CheckpointHistoryRetirement,
    ) -> Result<usize, JournalError> {
        let deployment = &retirement.node.deployment_id;
        let owner = &retirement.owner;
        let through = retirement.closed_through.get();
        if retirement.operations.len() > 64
            || retirement.operations.iter().any(|key| {
                &key.deployment != deployment || &key.owner != owner || key.window.get() > through
            })
        {
            return Err(JournalError::Conflict);
        }
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        bound_root(&tx, root)?;
        if through < frontier(&tx, deployment, owner)? {
            return Err(JournalError::ObsoleteReceipt);
        }
        tx.execute(
            "INSERT INTO host_checkpoint_history_window VALUES(?1,?2,?3)
             ON CONFLICT(deployment,owner) DO UPDATE SET closed_through=excluded.closed_through",
            params![deployment.as_str(), owner.as_str(), through.to_be_bytes()],
        )?;
        let mut removed = 0;
        for key in &retirement.operations {
            let operation = serde_json::to_vec(key)?;
            if forget_reader(&tx, &operation, &retirement.node)? {
                removed += 1;
                continue;
            }
            if forget_material(&tx, root, retirement, &operation)?
                || tx.execute(
                    "DELETE FROM host_checkpoint_material_failed WHERE operation=?1 AND plan IS NOT NULL
                     AND (NOT EXISTS(SELECT 1 FROM host_checkpoint_capture WHERE operation=?1)
                          OR EXISTS(SELECT 1 FROM host_checkpoint_capture_release WHERE operation=?1)
                          OR EXISTS(SELECT 1 FROM host_checkpoint_save_exit WHERE operation=?1 AND released=1))",
                    [&operation],
                )? == 1
            {
                tx.execute("DELETE FROM host_checkpoint_save_exit WHERE operation=?1", [&operation])?;
                tx.execute("DELETE FROM host_checkpoint_capture_release WHERE operation=?1", [&operation])?;
                tx.execute(
                    "DELETE FROM host_checkpoint_capture WHERE operation=?1",
                    [&operation],
                )?;
                removed += 1;
            }
        }
        tx.commit()?;
        Ok(removed)
    }
}
