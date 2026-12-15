use super::{
    ControllerJournal, HostCheckpointMaterialLimits, HostCheckpointMaterialPlan, JournalError,
    WorldTransaction, bound_root, load,
};
use rusqlite::{Connection, OptionalExtension, params};
use sandproof_protocol::{
    checkpoint::{
        Action,
        host::{SaveCleanup, SaveGuestCleanup, SaveIntent},
    },
    lifecycle::{ContentDigest, IncarnationId, OperationBinding},
};
use std::path::Path;

pub(super) const CAPTURE_SQL: &str = "CREATE TABLE IF NOT EXISTS host_checkpoint_capture (
    operation BLOB PRIMARY KEY NOT NULL CHECK(length(operation)<=512),
    intent BLOB NOT NULL CHECK(length(intent)<=4096),
    budget INTEGER NOT NULL CHECK(budget>0)
)";

pub(super) const RELEASE_SQL: &str = "CREATE TABLE IF NOT EXISTS host_checkpoint_capture_release (
    operation BLOB PRIMARY KEY NOT NULL REFERENCES host_checkpoint_capture(operation),
    staging BLOB NOT NULL CHECK(length(staging)=32),
    source BLOB NOT NULL CHECK(length(source)=32)
)";

pub(super) fn key(intent: &SaveIntent) -> Result<Vec<u8>, JournalError> {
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
    let recorded: Option<bool> = tx
        .query_row(
            "SELECT plan IS NOT NULL FROM host_checkpoint_material_failed WHERE operation=?1",
            [operation],
            |row| row.get(0),
        )
        .optional()?;
    match recorded {
        Some(true) => Err(JournalError::OperationFailed),
        Some(false) => Err(JournalError::UnresolvedAction),
        None => Ok(()),
    }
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
    let save_exit_schema: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='host_checkpoint_save_exit')",
        [],
        |row| row.get(0),
    )?;
    let release_schema: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='host_checkpoint_capture_release')",
        [],
        |row| row.get(0),
    )?;
    let terminal_filter = if failure_schema {
        if save_exit_schema {
            if release_schema {
                "AND (NOT EXISTS(SELECT 1 FROM host_checkpoint_material_failed f WHERE f.operation=c.operation)
                      OR EXISTS(SELECT 1 FROM host_checkpoint_save_exit e
                                WHERE e.operation=c.operation AND e.released=0
                                  AND NOT EXISTS(SELECT 1 FROM host_checkpoint_capture_release g WHERE g.operation=c.operation)))"
            } else {
                "AND (NOT EXISTS(SELECT 1 FROM host_checkpoint_material_failed f WHERE f.operation=c.operation)
                      OR EXISTS(SELECT 1 FROM host_checkpoint_save_exit e
                                WHERE e.operation=c.operation AND e.released=0))"
            }
        } else {
            "AND NOT EXISTS(SELECT 1 FROM host_checkpoint_material_failed f WHERE f.operation=c.operation)"
        }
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

fn failed_capture(
    connection: &Connection,
    intent: &SaveIntent,
    operation: &[u8],
) -> Result<Option<(ContentDigest, Vec<u8>)>, JournalError> {
    type FailedCaptureRow = (String, Vec<u8>, Option<Vec<u8>>);
    let failed: Option<FailedCaptureRow> = connection
        .query_row(
            "SELECT checkpoint,digest,plan FROM host_checkpoint_material_failed WHERE operation=?1",
            [operation],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((checkpoint, hash, plan)) = failed else {
        return Ok(None);
    };
    let plan = plan.ok_or(JournalError::UnresolvedAction)?;
    let original: HostCheckpointMaterialPlan = serde_json::from_slice(&plan)?;
    let (canonical, _) = original.encoding()?;
    let manifest = super::digest(&plan);
    if checkpoint != intent.checkpoint.as_str()
        || original.checkpoint.as_str() != checkpoint
        || original.key()? != operation
        || canonical != plan
        || hash.as_slice() != manifest.as_bytes()
    {
        return Err(JournalError::Conflict);
    }
    super::super::checkpoint_handoff::verify_save_plan(intent, &original)?;
    Ok(Some((manifest, plan)))
}

impl ControllerJournal {
    pub(crate) fn admit_checkpoint_capture(
        &mut self,
        root: &Path,
        intent: &SaveIntent,
        version: Option<&super::CheckpointMaterialVersionKey>,
        exit: Option<(
            &sandproof_protocol::checkpoint::host::SaveDispatch,
            &crate::HostSaveBacking,
        )>,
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
        super::version::require_capture_version(&tx, intent, version)?;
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
        if let Some((dispatch, backing)) = exit {
            if dispatch.intent != *intent {
                return Err(JournalError::Conflict);
            }
            super::save_exit::register(&tx, &operation, dispatch, backing)?;
        }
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

    pub(crate) fn checkpoint_capture_cleanup(
        &self,
        root: &Path,
        intent: &SaveIntent,
    ) -> Result<Option<SaveCleanup>, JournalError> {
        self.world()?;
        let conn = &self.journal.connection;
        bound_root(conn, root)?;
        let operation = key(intent)?;
        let Some(original) = recorded(conn, &operation)? else {
            return Ok(None);
        };
        if original != serde_json::to_vec(intent)? {
            return Err(JournalError::Conflict);
        }
        let Some((manifest, _)) = failed_capture(conn, intent, &operation)? else {
            return Ok(None);
        };
        if load(conn, "operation=?1", [&operation])?.is_some() {
            return Err(JournalError::CorruptStore);
        }
        let release: Option<(Vec<u8>, Vec<u8>)> = conn
            .query_row(
                "SELECT staging,source FROM host_checkpoint_capture_release WHERE operation=?1",
                [&operation],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let decode = |bytes: Vec<u8>| {
            let hash: [u8; 32] = bytes.try_into().map_err(|_| JournalError::CorruptStore)?;
            if hash == [0; 32] {
                return Err(JournalError::CorruptStore);
            }
            Ok(ContentDigest::from_sha256(hash))
        };
        let host_cleanup = super::digest(&serde_json::to_vec(&(
            "checkpoint-host-space-cleanup-v1",
            intent,
            manifest,
        ))?);
        let guest = if let Some((staging, source)) = release {
            Some(SaveGuestCleanup {
                staging_retired: decode(staging)?,
                source_continues: decode(source)?,
            })
        } else {
            None
        };
        Ok(Some(SaveCleanup {
            intent: intent.clone(),
            manifest,
            host_cleanup,
            guest,
        }))
    }

    pub(crate) fn checkpoint_capture_failed_manifest(
        &self,
        root: &Path,
        cleanup: &SaveCleanup,
    ) -> Result<Option<Vec<u8>>, JournalError> {
        if self
            .checkpoint_capture_cleanup(root, &cleanup.intent)?
            .as_ref()
            != Some(cleanup)
        {
            return Err(JournalError::Conflict);
        }
        let operation = key(&cleanup.intent)?;
        Ok(
            failed_capture(&self.journal.connection, &cleanup.intent, &operation)?
                .map(|(_, plan)| plan),
        )
    }

    pub(crate) fn confirm_checkpoint_capture_release(
        &mut self,
        root: &Path,
        cleanup: &SaveCleanup,
        release: SaveGuestCleanup,
    ) -> Result<SaveCleanup, JournalError> {
        if cleanup.guest.is_some()
            || *release.staging_retired.as_bytes() == [0; 32]
            || *release.source_continues.as_bytes() == [0; 32]
        {
            return Err(JournalError::Conflict);
        }
        let mut current = self
            .checkpoint_capture_cleanup(root, &cleanup.intent)?
            .ok_or(JournalError::Conflict)?;
        if current.manifest != cleanup.manifest || current.host_cleanup != cleanup.host_cleanup {
            return Err(JournalError::Conflict);
        }
        if let Some(previous) = &current.guest {
            if previous != &release {
                return Err(JournalError::Conflict);
            }
            return Ok(current);
        }
        if self
            .checkpoint_capture_failed_manifest(root, cleanup)?
            .is_none()
        {
            return Err(JournalError::Conflict);
        }
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        if super::save_exit::released(&tx, &key(&cleanup.intent)?)? {
            return Err(JournalError::Conflict);
        }
        tx.execute(
            "INSERT INTO host_checkpoint_capture_release VALUES(?1,?2,?3)",
            params![
                key(&cleanup.intent)?,
                release.staging_retired.as_bytes(),
                release.source_continues.as_bytes()
            ],
        )?;
        tx.commit()?;
        current.guest = Some(release);
        Ok(current)
    }
}
