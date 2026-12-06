//! Original closed ingress with an independently retired native carrier.
use super::{
    CheckpointMaterialWork, CheckpointPreparation, WorldTransaction, bound_root, digest, history,
    load, ownership,
};
use crate::{
    CheckpointMaterialReaderReleased, HostReleaseWitness, InternalLocalBinding, JournalError,
    application::HostBranchParent, capture::SourceProcessIdentity,
};
use rusqlite::{Connection, OptionalExtension, params};
use sandproof_protocol::{
    ResourceId,
    checkpoint::{Action, restore::RestoreDispatch},
    lifecycle::{
        AcceptedLifecycleIntent, ContentDigest, IncarnationId, TerminalLifecycleObservation,
    },
};
use serde::{Deserialize, Serialize};
use std::{num::NonZeroU64, path::Path};

const TABLE: &str = "host_checkpoint_restore_fenced_exit";
const SQL: &str = "CREATE TABLE host_checkpoint_restore_fenced_exit (
    operation BLOB PRIMARY KEY NOT NULL REFERENCES host_checkpoint_restore_fence(operation) ON DELETE CASCADE,
    physical BLOB NOT NULL CHECK(length(physical) BETWEEN 1 AND 16384),
    terminal BLOB CHECK(terminal IS NULL OR length(terminal) BETWEEN 1 AND 16384),
    finished BLOB CHECK(finished IS NULL OR length(finished)=32)
)";
const DISPATCHED_TABLE: &str = "host_checkpoint_restore_dispatched_exit";
const DISPATCHED_SQL: &str = "CREATE TABLE host_checkpoint_restore_dispatched_exit (
    operation BLOB PRIMARY KEY NOT NULL REFERENCES host_checkpoint_restore_fenced_exit(operation) ON DELETE CASCADE,
    evidence BLOB NOT NULL CHECK(length(evidence)=32)
)";

pub(in crate::controller) enum PrepareAtExit {
    Unprepared,
    Dispatched { expected: Option<ContentDigest> },
}

/// Inputs the trusted local adapter needs to reconstruct the guest plan.
/// They come from the original fenced binding and adopted material ledger.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FencedRestorePlanInput {
    pub runtime_id: ResourceId,
    pub generation: NonZeroU64,
    pub scope: ResourceId,
    pub material_budget: NonZeroU64,
}

/// A physical retirement and exact host reader closure for the original key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FencedRestoreTerminalReceipt {
    pub terminal: TerminalLifecycleObservation,
    pub reader: CheckpointMaterialReaderReleased,
    pub evidence: ContentDigest,
}

/// Terminal proof for a Prepare that acquired dispatch permission before the
/// original native carrier retired.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DispatchedRestoreTerminalReceipt {
    pub settlement: FencedRestoreTerminalReceipt,
    /// The exact durable Prepare result, or None if its reply remains unknown.
    pub prepared: Option<ContentDigest>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Physical {
    destroy: AcceptedLifecycleIntent,
    local: InternalLocalBinding,
    release: HostReleaseWitness,
    fenced_reader: ContentDigest,
    template_revision: ResourceId,
    plan: FencedRestorePlanInput,
}

// The serialized original-only PreparationBinding has no branch or route.
// Re-encoding checks the same exact bytes as the live preparation path.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPreparation {
    reader: CheckpointMaterialWork,
    original_prepare: ContentDigest,
    runtime_id: ResourceId,
    runtime_generation: NonZeroU64,
    candidate_plans: Vec<ContentDigest>,
}

type StoredBinding = (StoredPreparation, HostBranchParent, SourceProcessIdentity);

fn has_schema(connection: &Connection, table: &str, sql: &str) -> Result<bool, JournalError> {
    let schema: Option<String> = connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name=?1",
            [table],
            |row| row.get(0),
        )
        .optional()?;
    match schema.as_deref() {
        Some(actual) if actual == sql => Ok(true),
        None => Ok(false),
        Some(_) => Err(JournalError::CorruptStore),
    }
}

pub(super) fn configure(connection: &Connection) -> Result<(), JournalError> {
    if !has_schema(connection, TABLE, SQL)? {
        connection.execute_batch(SQL)?;
    }
    if !has_schema(connection, DISPATCHED_TABLE, DISPATCHED_SQL)? {
        connection.execute_batch(DISPATCHED_SQL)?;
    }
    Ok(())
}

/// Once physical retirement captured this dispatch, its evidence is immutable.
pub(super) fn dispatched_at_retirement(
    connection: &Connection,
    operation: &[u8],
) -> Result<Option<[u8; 32]>, JournalError> {
    if !has_schema(connection, DISPATCHED_TABLE, DISPATCHED_SQL)? {
        return Ok(None);
    }
    let evidence: Option<Vec<u8>> = connection
        .query_row(
            "SELECT evidence FROM host_checkpoint_restore_dispatched_exit WHERE operation=?1",
            [operation],
            |row| row.get(0),
        )
        .optional()?;
    evidence
        .map(|bytes| bytes.try_into().map_err(|_| JournalError::CorruptStore))
        .transpose()
}

pub(super) fn settled(connection: &Connection, operation: &[u8]) -> Result<bool, JournalError> {
    if !has_schema(connection, TABLE, SQL)? {
        return Ok(false);
    }
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_restore_fenced_exit WHERE operation=?1 AND finished IS NOT NULL)",
        [operation], |row| row.get(0),
    )?)
}

fn unprepared(connection: &Connection, operation: &[u8]) -> Result<bool, JournalError> {
    Ok(connection.query_row(
        "SELECT NOT (
            EXISTS(SELECT 1 FROM host_checkpoint_preparation WHERE operation=?1)
            OR EXISTS(SELECT 1 FROM host_checkpoint_preparation_dispatch WHERE operation=?1)
            OR EXISTS(SELECT 1 FROM host_checkpoint_restore_rollback WHERE operation=?1)
            OR EXISTS(SELECT 1 FROM host_checkpoint_restore_branch_fence WHERE operation=?1)
            OR EXISTS(SELECT 1 FROM host_checkpoint_restore_successor_source WHERE operation=?1)
            OR EXISTS(SELECT 1 FROM host_checkpoint_restore_sdk WHERE operation=?1)
            OR EXISTS(SELECT 1 FROM host_checkpoint_restore_sdk_route WHERE operation=?1)
            OR EXISTS(SELECT 1 FROM host_checkpoint_restore_source_retired WHERE operation=?1)
        )",
        [operation],
        |row| row.get(0),
    )?)
}

// The original Prepare and its synchronous material transfer run against the
// same native VM under the coordinator mutex and data gate. Native Retire
// confirms that VM's physical release and local quiescence before this cut.
// A rollback, selected SDK assignment, published route or successor adds
// responsibility outside this particular terminal settlement.
fn dispatched(connection: &Connection, fence: &Fence) -> Result<Option<[u8; 32]>, JournalError> {
    let state: Option<(Vec<u8>, Vec<u8>, Vec<u8>)> = connection.query_row(
        "SELECT p.binding,p.evidence,d.sent
         FROM host_checkpoint_preparation p JOIN host_checkpoint_preparation_dispatch d USING(operation)
         WHERE p.operation=?1
         AND NOT EXISTS(SELECT 1 FROM host_checkpoint_restore_rollback WHERE operation=?1)
         AND NOT EXISTS(SELECT 1 FROM host_checkpoint_restore_branch_fence WHERE operation=?1)
         AND NOT EXISTS(SELECT 1 FROM host_checkpoint_restore_successor_source WHERE operation=?1)
         AND NOT EXISTS(SELECT 1 FROM host_checkpoint_restore_sdk WHERE operation=?1)
         AND NOT EXISTS(SELECT 1 FROM host_checkpoint_restore_sdk_route WHERE operation=?1)
         AND NOT EXISTS(SELECT 1 FROM host_checkpoint_restore_source_retired WHERE operation=?1)",
        [&fence.operation],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional()?;
    match state {
        Some((binding, evidence, sent)) if binding == fence.binding && sent == [1] => Ok(Some(
            evidence
                .try_into()
                .map_err(|_| JournalError::CorruptStore)?,
        )),
        _ => Ok(None),
    }
}

struct RetiringFence {
    fence: Fence,
    dispatched: Option<[u8; 32]>,
}

struct Fence {
    operation: Vec<u8>,
    binding: Vec<u8>,
    reservation: Vec<u8>,
    reader: Vec<u8>,
    finished: bool,
}

impl Fence {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            operation: row.get(0)?,
            binding: row.get(1)?,
            reservation: row.get(2)?,
            reader: row.get(3)?,
            finished: row.get(4)?,
        })
    }

    fn binding(&self) -> Result<StoredBinding, JournalError> {
        let original: StoredBinding = serde_json::from_slice(&self.binding)?;
        let (reader, _) = ownership::decode_reader(&self.reader)?;
        let (preparation, carrier, _) = &original;
        if serde_json::to_vec(&original)? != self.binding
            || serde_json::to_vec(&reader.operation)? != self.operation
            || preparation.reader != reader
            || preparation.candidate_plans.len() != 1
            || preparation.candidate_plans[0].as_bytes() == &[0; 32]
            || preparation.original_prepare.as_bytes() == &[0; 32]
            || self.reservation.len() != 32
            || self.reservation.as_slice() == [0; 32]
            || preparation.runtime_generation.get() != carrier.generation()
        {
            return Err(JournalError::CorruptStore);
        }
        Ok(original)
    }

    fn identity(&self) -> Result<ContentDigest, JournalError> {
        Ok(digest(&serde_json::to_vec(&(
            &self.operation,
            &self.binding,
            &self.reservation,
            &self.reader,
        ))?))
    }
}

// Use the same bounded identity and absence checks for window closure and Retire.
fn matching_fence(
    connection: &Connection,
    destroy: &AcceptedLifecycleIntent,
    local: InternalLocalBinding,
    incarnation: IncarnationId,
    release: HostReleaseWitness,
) -> Result<Option<RetiringFence>, JournalError> {
    if !has_schema(connection, TABLE, SQL)? {
        return Ok(None);
    }
    let released = release.context.binding;
    // Keep the bounded lookup and use the same absence predicate on readback.
    let mut query = connection.prepare(
        "SELECT f.operation,f.binding,f.reservation,r.binding,r.finished
         FROM host_checkpoint_restore_fence f JOIN host_checkpoint_material_reader r USING(operation)
         WHERE f.sandbox=?1 AND f.generation=?2 AND f.source_open=0 AND r.finished=0
         AND NOT EXISTS(SELECT 1 FROM host_checkpoint_restore_branch_fence WHERE operation=f.operation)
         LIMIT 2",
    )?;
    let mut rows = query.query_map(
        params![
            local.sandbox.0.to_be_bytes(),
            released.generation.to_be_bytes()
        ],
        Fence::from_row,
    )?;
    let Some(fence) = rows.next().transpose()? else {
        return Ok(None);
    };
    if rows.next().transpose()?.is_some() {
        return Ok(None);
    }
    let dispatched = if unprepared(connection, &fence.operation)? {
        None
    } else {
        let Some(evidence) = dispatched(connection, &fence)? else {
            return Ok(None);
        };
        Some(evidence)
    };
    let (preparation, carrier, _) = fence.binding()?;
    let reader = &preparation.reader;
    let parent = reader
        .destination
        .as_ref()
        .ok_or(JournalError::CorruptStore)?;
    let terminal = &destroy.request.binding;
    if released.sandbox != local.sandbox
        || released.owner != local.owner
        || carrier.sandbox() != released.sandbox
        || carrier.owner() != released.owner
        || carrier.vm() != released.vm
        || carrier.generation() != released.generation
        || terminal.session != parent.session
        || terminal.node != parent.node
        || reader.node != parent.node
        || terminal.key.owner != reader.operation.owner
        || terminal.key.deployment != reader.operation.deployment
        || destroy.center != parent.center
        || parent.incarnation != incarnation
        || destroy.accepted_version <= parent.accepted_version
    {
        return Ok(None);
    }
    match history::require_open(connection, &reader.operation) {
        Ok(()) => {}
        Err(JournalError::ObsoleteReceipt) => return Ok(None),
        Err(error) => return Err(error),
    }
    Ok(Some(RetiringFence { fence, dispatched }))
}

pub(in crate::controller) fn needs_native_retirement(
    connection: &Connection,
    destroy: &AcceptedLifecycleIntent,
    local: InternalLocalBinding,
    incarnation: IncarnationId,
    release: HostReleaseWitness,
) -> Result<bool, JournalError> {
    Ok(matching_fence(connection, destroy, local, incarnation, release)?.is_some())
}

/// Called inside the native Retire commit, while the independently confirmed
/// full release witness still exists. A legacy Destroy stamp cannot backfill it.
pub(in crate::controller) fn record_retirement(
    connection: &Connection,
    destroy: &AcceptedLifecycleIntent,
    local: InternalLocalBinding,
    incarnation: IncarnationId,
    release: HostReleaseWitness,
) -> Result<(), JournalError> {
    let Some(RetiringFence { fence, dispatched }) =
        matching_fence(connection, destroy, local, incarnation, release)?
    else {
        return Ok(());
    };
    let (preparation, _, _) = fence.binding()?;
    let reader = &preparation.reader;
    let saved = load(
        connection,
        "checkpoint=?1",
        [reader.material.checkpoint.as_str()],
    )?
    .ok_or(JournalError::CorruptStore)?;
    if !saved.adopted
        || saved.digest != reader.material.manifest
        || saved.receipt().digest()? != reader.material.adoption
    {
        return Err(JournalError::CorruptStore);
    }
    let proof = Physical {
        destroy: destroy.clone(),
        local,
        release,
        fenced_reader: fence.identity()?,
        template_revision: saved.plan.template_revision,
        plan: FencedRestorePlanInput {
            runtime_id: preparation.runtime_id,
            generation: preparation.runtime_generation,
            scope: saved.plan.scope,
            material_budget: NonZeroU64::new(saved.reserved.unsigned_abs())
                .ok_or(JournalError::CorruptStore)?,
        },
    };
    connection.execute(
        "INSERT INTO host_checkpoint_restore_fenced_exit(operation,physical) VALUES (?1,?2)",
        params![&fence.operation, serde_json::to_vec(&proof)?],
    )?;
    if let Some(evidence) = dispatched {
        // A restarted host can retire old state even if its optional
        // checkpoint preparation endpoint is disabled and skipped upgrade.
        configure(connection)?;
        connection.execute(
            "INSERT INTO host_checkpoint_restore_dispatched_exit(operation,evidence) VALUES (?1,?2)",
            params![fence.operation, evidence],
        )?;
    }
    Ok(())
}

// Copy the exact confirmed terminal before the lifecycle lane can reuse its
// last-retired slot. The open checkpoint window controls this copy's lifetime.
pub(in crate::controller) fn preserve_terminal(
    connection: &Connection,
    local: InternalLocalBinding,
    terminal: &TerminalLifecycleObservation,
) -> Result<(), JournalError> {
    if !has_schema(connection, TABLE, SQL)? {
        return Ok(());
    }
    let mut query = connection.prepare(
        "SELECT e.operation,e.physical FROM host_checkpoint_restore_fenced_exit e
         JOIN host_checkpoint_restore_fence f USING(operation)
         WHERE f.sandbox=?1 AND e.terminal IS NULL LIMIT 2",
    )?;
    let mut rows = query.query([local.sandbox.0.to_be_bytes()])?;
    let Some(row) = rows.next()? else {
        return Ok(());
    };
    let operation: Vec<u8> = row.get(0)?;
    let physical: Vec<u8> = row.get(1)?;
    let proof: Physical = serde_json::from_slice(&physical)?;
    if rows.next()?.is_some()
        || serde_json::to_vec(&proof)? != physical
        || proof.local != local
        || proof.destroy != terminal.request
    {
        return Err(JournalError::CorruptStore);
    }
    if connection.execute(
        "UPDATE host_checkpoint_restore_fenced_exit SET terminal=?2 WHERE operation=?1 AND terminal IS NULL",
        params![operation, serde_json::to_vec(terminal)?],
    )? != 1 {
        return Err(JournalError::CorruptStore);
    }
    Ok(())
}

struct StoredExit {
    physical: Vec<u8>,
    terminal: Option<Vec<u8>>,
    finished: Option<Vec<u8>>,
}

impl StoredExit {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            physical: row.get(0)?,
            terminal: row.get(1)?,
            finished: row.get(2)?,
        })
    }

    fn finish_reader(
        &self,
        tx: &WorldTransaction<'_>,
        operation: &[u8],
        terminal: &TerminalLifecycleObservation,
        reader_finished: bool,
        evidence: ContentDigest,
        confirm_terminal: impl FnOnce() -> Result<bool, JournalError>,
    ) -> Result<bool, JournalError> {
        match &self.finished {
            Some(done) if reader_finished && done.as_slice() == evidence.as_bytes() => {}
            Some(_) => return Err(JournalError::ConflictingReceipt),
            None if reader_finished => return Err(JournalError::CorruptStore),
            None => {
                let terminal_confirmed = if let Some(bytes) = &self.terminal {
                    if &serde_json::to_vec(terminal)? != bytes {
                        return Err(JournalError::Conflict);
                    }
                    true
                } else {
                    confirm_terminal()?
                };
                if !terminal_confirmed {
                    return Ok(false);
                }
                if tx.execute(
                    "UPDATE host_checkpoint_material_reader SET finished=1 WHERE operation=?1 AND finished=0",
                    [operation],
                )? != 1 || tx.execute(
                    "UPDATE host_checkpoint_restore_fenced_exit SET finished=?2 WHERE operation=?1 AND finished IS NULL",
                    params![operation, evidence.as_bytes()],
                )? != 1 {
                    return Err(JournalError::CorruptStore);
                }
            }
        }
        Ok(true)
    }
}

pub(in crate::controller) fn finish(
    tx: &WorldTransaction<'_>,
    root: &Path,
    dispatch: &RestoreDispatch,
    terminal: &TerminalLifecycleObservation,
    prepare: PrepareAtExit,
    project: impl FnOnce(&FencedRestorePlanInput) -> Result<CheckpointPreparation, JournalError>,
    confirm_terminal: impl FnOnce() -> Result<bool, JournalError>,
) -> Result<Option<DispatchedRestoreTerminalReceipt>, JournalError> {
    bound_root(tx, root)?;
    if !has_schema(tx, TABLE, SQL)? {
        return Ok(None);
    }
    history::require_open(tx, &dispatch.operation)?;
    let operation = serde_json::to_vec(&dispatch.operation)?;
    let stored_exit = tx
        .query_row(
            "SELECT physical,terminal,finished FROM host_checkpoint_restore_fenced_exit WHERE operation=?1",
            [&operation],
            StoredExit::from_row,
        )
        .optional()?;
    let Some(stored_exit) = stored_exit else {
        return Ok(None);
    };
    let snapshot = dispatched_at_retirement(tx, &operation)?;
    let prepared = match (prepare, snapshot) {
        (PrepareAtExit::Unprepared, None) if unprepared(tx, &operation)? => None,
        (PrepareAtExit::Dispatched { expected }, Some(observed)) => {
            let prepared = (observed != [0; 32]).then(|| ContentDigest::from_sha256(observed));
            if expected.is_some() && expected != prepared {
                return Err(JournalError::Conflict);
            }
            prepared
        }
        _ => return Ok(None),
    };
    let proof: Physical = serde_json::from_slice(&stored_exit.physical)?;
    if serde_json::to_vec(&proof)? != stored_exit.physical
        || proof.destroy != terminal.request
        || proof.template_revision != dispatch.template_revision
    {
        return Err(JournalError::Conflict);
    }
    let fence = tx.query_row(
        "SELECT f.operation,f.binding,f.reservation,r.binding,r.finished
         FROM host_checkpoint_restore_fence f JOIN host_checkpoint_material_reader r USING(operation)
         WHERE f.operation=?1 AND f.source_open=0", [&operation], Fence::from_row,
    )?;
    if snapshot.is_some() && dispatched(tx, &fence)? != snapshot {
        return Err(JournalError::Conflict);
    }
    let (stored, carrier, process) = fence.binding()?;
    let expected = project(&proof.plan)?;
    let Action::Restore { checkpoint, .. } = &dispatch.request.action else {
        return Err(JournalError::Conflict);
    };
    let reader = &stored.reader;
    if proof.fenced_reader != fence.identity()?
        || reader.destination.as_ref() != Some(&dispatch.carrier)
        || reader.node != dispatch.carrier.node
        || reader.material.checkpoint.as_str() != checkpoint.as_str()
        || reader.material.manifest != dispatch.manifest
        || reader.material.adoption != dispatch.adoption
        || stored.original_prepare != dispatch.original_prepare
        || expected.domain != super::CheckpointPreparationDomain::Restore
        || serde_json::to_vec(&(&expected, &carrier, &process))? != fence.binding
    {
        return Err(JournalError::Conflict);
    }
    let encoded = if let Some(snapshot) = snapshot {
        serde_json::to_vec(&(
            "dispatched-restore-terminal-v1",
            dispatch,
            terminal,
            &proof,
            snapshot,
        ))?
    } else {
        serde_json::to_vec(&("fenced-restore-terminal-v1", dispatch, terminal, &proof))?
    };
    let evidence = digest(&encoded);
    if !stored_exit.finish_reader(
        tx,
        &operation,
        terminal,
        fence.finished,
        evidence,
        confirm_terminal,
    )? {
        return Ok(None);
    }
    Ok(Some(DispatchedRestoreTerminalReceipt {
        settlement: FencedRestoreTerminalReceipt {
            terminal: terminal.clone(),
            evidence,
            reader: CheckpointMaterialReaderReleased {
                operation: reader.operation.clone(),
                node: reader.node.clone(),
                checkpoint: reader.material.checkpoint.clone(),
                manifest: reader.material.manifest,
                adoption: reader.material.adoption,
            },
        },
        prepared,
    }))
}
