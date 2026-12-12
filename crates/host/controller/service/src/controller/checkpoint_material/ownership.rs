use super::{
    ControllerJournal, HostCheckpointMaterialLimits, HostCheckpointMaterialPlan, Saved,
    WorldTransaction, bound_root, files, load, version,
};
use crate::{
    CheckpointMaterialCutoff, CheckpointMaterialReaderReleased, CheckpointMaterialRetired,
    CheckpointMaterialRetirement, JournalError,
};
use rusqlite::{Connection, OptionalExtension, params};
use sandproof_protocol::{
    ResourceId,
    internal::NodeIdentity,
    lifecycle::{
        ContentDigest, IncarnationId, LifecycleAccessIdentity, OperationBinding, OperationKey,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::File,
    io::{Read, Seek},
    num::NonZeroU64,
    path::Path,
};

pub(super) const READER_SQL: &str = "CREATE TABLE host_checkpoint_material_reader (
    operation BLOB PRIMARY KEY NOT NULL CHECK(length(operation)<=512),
    checkpoint TEXT NOT NULL REFERENCES host_checkpoint_material(checkpoint),
    binding BLOB NOT NULL CHECK(length(binding)<=2048),
    finished INTEGER NOT NULL DEFAULT 0 CHECK(finished IN (0,1))
)";
pub(super) const READER_INDEX_SQL: &str = "CREATE INDEX host_checkpoint_material_reader_target ON host_checkpoint_material_reader(checkpoint,finished)";
pub(super) const RETIRE_SQL: &str = "CREATE TABLE host_checkpoint_material_retirement (
    checkpoint TEXT PRIMARY KEY NOT NULL REFERENCES host_checkpoint_material(checkpoint),
    binding BLOB NOT NULL CHECK(length(binding)<=2048),
    removed INTEGER NOT NULL DEFAULT 0 CHECK(removed IN (0,1))
)";

/// Full material identity selected by the original center plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointMaterialBinding {
    pub checkpoint: ResourceId,
    pub manifest: ContentDigest,
    pub adoption: ContentDigest,
}

impl CheckpointMaterialBinding {
    fn load(
        &self,
        connection: &Connection,
        operation: &OperationKey,
        node: &NodeIdentity,
    ) -> Result<Saved, JournalError> {
        let saved = load(connection, "checkpoint=?1", [self.checkpoint.as_str()])?
            .ok_or(JournalError::InvalidHostEvidence)?;
        if !saved.adopted
            || self.manifest != saved.digest
            || self.adoption != saved.receipt().digest()?
            || node != &saved.plan.source.node
            || operation.owner != saved.plan.operation.owner
            || operation.deployment != saved.plan.operation.deployment
            || operation == &saved.plan.operation
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        Ok(saved)
    }
}

/// The operation is the original restore or fork key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointMaterialWork {
    pub operation: OperationKey,
    pub node: NodeIdentity,
    pub material: CheckpointMaterialBinding,
    /// The original live Restore or Fork carrier. Older readers lack this
    /// field and conservatively fence this owner on the same node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<LifecycleAccessIdentity>,
}

/// A borrowed host reader can copy bytes and inspect the original ordered plan.
/// Its descriptors are private and cannot escape into the restore driver.
pub struct CheckpointReadMaterial {
    plan: HostCheckpointMaterialPlan,
    files: Vec<File>,
    reader_runtime: Option<ContentDigest>,
}

impl CheckpointReadMaterial {
    #[must_use]
    pub const fn plan(&self) -> &HostCheckpointMaterialPlan {
        &self.plan
    }

    #[must_use]
    pub const fn reader_runtime(&self) -> Option<ContentDigest> {
        self.reader_runtime
    }

    pub fn inputs(&mut self) -> impl Iterator<Item = &mut dyn Read> {
        self.files.iter_mut().map(|file| file as &mut dyn Read)
    }

    /// Send the exact host manifest and ordered component bytes for a
    /// self-contained guest import. The connector writes the version-specific
    /// end framing and checks the original prepare acknowledgement.
    ///
    /// # Errors
    /// The current guest importer refuses external physical parents. Any
    /// short read or incomplete destination write leaves the reader held.
    pub fn write_import_payload(
        &mut self,
        mut destination: impl std::io::Write,
    ) -> Result<(), JournalError> {
        if !version::is_workspace(&self.plan.scope) || self.reader_runtime.is_some() {
            return Err(JournalError::UnsupportedInput);
        }
        self.write_self_contained_payload(&mut destination)
    }

    /// Stream exact host bytes only through the already selected protected runtime.
    ///
    /// # Errors
    /// Refuses a wrong runtime, unsupported parent graph or partial write.
    pub fn write_versioned_import_payload(
        &mut self,
        runtime: ContentDigest,
        destination: impl std::io::Write,
    ) -> Result<(), JournalError> {
        if self.reader_runtime != Some(runtime) {
            return Err(JournalError::UnsupportedInput);
        }
        self.write_self_contained_payload(destination)
    }

    fn write_self_contained_payload(
        &mut self,
        mut destination: impl std::io::Write,
    ) -> Result<(), JournalError> {
        if !self.plan.physical_parents.is_empty() {
            return Err(JournalError::UnsupportedInput);
        }
        let (manifest, _) = self.plan.encoding()?;
        let size = u32::try_from(manifest.len()).map_err(|_| JournalError::MaintenanceCapacity)?;
        destination.write_all(&size.to_be_bytes())?;
        destination.write_all(&manifest)?;
        for (source, file) in self.files.iter_mut().zip(&self.plan.files) {
            source.rewind()?;
            if std::io::copy(source, &mut destination)? != file.bytes.get() {
                return Err(JournalError::InvalidHostEvidence);
            }
        }
        Ok(())
    }
}

pub(super) fn cutoff(
    connection: &Connection,
    checkpoint: &ResourceId,
) -> Result<bool, JournalError> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_material_retirement WHERE checkpoint=?1)",
        [checkpoint.as_str()],
        |row| row.get(0),
    )?)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct VersionedReader {
    work: CheckpointMaterialWork,
    runtime: ContentDigest,
}

pub(super) fn decode_reader(
    bytes: &[u8],
) -> Result<(CheckpointMaterialWork, Option<ContentDigest>), JournalError> {
    if let Ok(work) = serde_json::from_slice::<CheckpointMaterialWork>(bytes) {
        if serde_json::to_vec(&work)? == bytes {
            return Ok((work, None));
        }
    } else if let Ok(bound) = serde_json::from_slice::<VersionedReader>(bytes)
        && serde_json::to_vec(&bound)? == bytes
    {
        return Ok((bound.work, Some(bound.runtime)));
    }
    Err(JournalError::CorruptStore)
}

type ReaderState = Option<(bool, Option<ContentDigest>)>;

pub(super) fn reader(
    connection: &Connection,
    work: &CheckpointMaterialWork,
) -> Result<ReaderState, JournalError> {
    let row: Option<(Vec<u8>, bool)> = connection
        .query_row(
            "SELECT binding,finished FROM host_checkpoint_material_reader WHERE operation=?1",
            [serde_json::to_vec(&work.operation)?],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    row.map(|(encoded, finished)| {
        let (original, runtime) = decode_reader(&encoded)?;
        if original != *work {
            return Err(JournalError::Conflict);
        }
        Ok((finished, runtime))
    })
    .transpose()
}

fn select_reader(
    connection: &Connection,
    plan: &HostCheckpointMaterialPlan,
    existing: ReaderState,
    available: Option<&[ContentDigest]>,
) -> Result<Option<version::CheckpointMaterialReadVersion>, JournalError> {
    match (existing, available) {
        (Some((true, _)), _) | (Some((false, Some(_))), None) => {
            return Err(JournalError::Conflict);
        }
        (Some((false, None)), _) => return Ok(None),
        _ => {}
    }
    match (version::resolve(connection, plan)?, available) {
        (None, None) => Ok(None),
        (Some(descriptor), Some(available)) => version::select(
            descriptor,
            available,
            existing.and_then(|(_, runtime)| runtime),
        )
        .map(Some),
        _ => Err(JournalError::UnsupportedInput),
    }
}

impl CheckpointMaterialWork {
    fn validate_destination(&self) -> Result<(), JournalError> {
        if self.destination.as_ref().is_some_and(|destination| {
            destination.node != self.node
                || destination.operation.owner != self.operation.owner
                || destination.operation.deployment != self.operation.deployment
                || destination.operation == self.operation
        }) {
            return Err(JournalError::Conflict);
        }
        Ok(())
    }
}

pub(super) fn check_parent_unload_readers(
    tx: &WorldTransaction<'_>,
    binding: &OperationBinding,
    incarnation: IncarnationId,
    limits: HostCheckpointMaterialLimits,
) -> Result<(), JournalError> {
    let maximum = u64::from(limits.max_checkpoints) * 16;
    let mut query = tx.prepare(
        "SELECT operation,checkpoint,binding FROM host_checkpoint_material_reader
         WHERE finished=0 LIMIT ?1",
    )?;
    let rows = query.query_map([i64::from(limits.max_checkpoints) * 16 + 1], |row| {
        Ok((
            row.get::<_, Vec<u8>>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Vec<u8>>(2)?,
        ))
    })?;
    for (index, row) in rows.enumerate() {
        if index as u64 >= maximum {
            return Err(JournalError::CorruptStore);
        }
        let (operation, checkpoint, encoded) = row?;
        let (work, _) = decode_reader(&encoded)?;
        if operation != serde_json::to_vec(&work.operation)?
            || checkpoint != work.material.checkpoint.as_str()
            || work.validate_destination().is_err()
        {
            return Err(JournalError::CorruptStore);
        }
        if work.node == binding.node
            && work.operation.owner == binding.key.owner
            && work.destination.as_ref().is_none_or(|target| {
                target.session == binding.session && target.incarnation == incarnation
            })
        {
            return Err(JournalError::Conflict);
        }
    }
    Ok(())
}

fn retire_row(
    connection: &Connection,
    permit: &CheckpointMaterialRetirement,
) -> Result<Option<bool>, JournalError> {
    let row: Option<(Vec<u8>, bool)> = connection
        .query_row(
            "SELECT binding,removed FROM host_checkpoint_material_retirement WHERE checkpoint=?1",
            [permit.checkpoint.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match row {
        Some((original, removed)) if original == serde_json::to_vec(permit)? => Ok(Some(removed)),
        Some(_) => Err(JournalError::Conflict),
        None => Ok(None),
    }
}

fn read_graph(
    connection: &Connection,
    root: &Path,
    first: Saved,
    max_checkpoints: u32,
    runtime: Option<ContentDigest>,
) -> Result<Vec<CheckpointReadMaterial>, JournalError> {
    let mut pending = vec![first];
    let mut visited = HashSet::new();
    let mut materials = Vec::new();
    while let Some(saved) = pending.pop() {
        if !visited.insert(saved.plan.checkpoint.clone()) {
            continue;
        }
        if !saved.adopted || visited.len() as u64 > u64::from(max_checkpoints) {
            return Err(JournalError::CorruptStore);
        }
        let seal = saved.seal.as_ref().ok_or(JournalError::CorruptStore)?;
        let files = files::open_published(root, saved.digest, seal)?;
        for reference in saved.plan.physical_parents.iter().rev() {
            let parent = load(connection, "checkpoint=?1", [reference.checkpoint.as_str()])?
                .ok_or(JournalError::CorruptStore)?;
            if parent.receipt().digest()? != reference.receipt_sha256 {
                return Err(JournalError::CorruptStore);
            }
            pending.push(parent);
        }
        materials.push(CheckpointReadMaterial {
            plan: saved.plan,
            files,
            reader_runtime: runtime,
        });
    }
    Ok(materials)
}

// The preparation claim uses the same transaction and original reader fence.
pub(super) fn pin_reader(
    tx: &WorldTransaction<'_>,
    root: &Path,
    work: &CheckpointMaterialWork,
    available: Option<&[ContentDigest]>,
) -> Result<
    (
        HostCheckpointMaterialLimits,
        Saved,
        bool,
        Option<version::CheckpointMaterialReadVersion>,
    ),
    JournalError,
> {
    let limits = bound_root(tx, root)?;
    work.validate_destination()?;
    let saved = work.material.load(tx, &work.operation, &work.node)?;
    let existing = reader(tx, work)?;
    let selection = select_reader(tx, &saved.plan, existing, available)?;
    let inserted = if existing.is_none() {
        super::history::require_open(tx, &work.operation)?;
        super::super::lifecycle_inbox::require_checkpoint_work_compatible(
            tx,
            &work.node,
            &work.operation.owner,
            work.destination
                .as_ref()
                .map(|target| (&target.session, target.incarnation)),
        )?;
        if cutoff(tx, &work.material.checkpoint)? {
            return Err(JournalError::Conflict);
        }
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM host_checkpoint_material_reader WHERE finished=0",
            [],
            |r| r.get(0),
        )?;
        if count >= i64::from(limits.max_checkpoints) * 16 {
            return Err(JournalError::MaintenanceCapacity);
        }
        let encoded = match &selection {
            Some(selected) => serde_json::to_vec(&VersionedReader {
                work: work.clone(),
                runtime: selected.reader_runtime,
            })?,
            None => serde_json::to_vec(work)?,
        };
        tx.execute("INSERT INTO host_checkpoint_material_reader(operation,checkpoint,binding) VALUES(?1,?2,?3)",
            params![serde_json::to_vec(&work.operation)?, work.material.checkpoint.as_str(), encoded])?;
        true
    } else {
        false
    };
    Ok((limits, saved, inserted, selection))
}

impl ControllerJournal {
    pub(crate) fn checkpoint_restore_material_bounds(
        &self,
        root: &Path,
        work: &CheckpointMaterialWork,
        revision: &ResourceId,
    ) -> Result<(ResourceId, NonZeroU64), JournalError> {
        let connection = &self.journal.connection;
        self.committed_world.ensure_ready(connection)?;
        bound_root(connection, root)?;
        let saved = work
            .material
            .load(connection, &work.operation, &work.node)?;
        if saved.plan.template_revision != *revision {
            return Err(JournalError::Conflict);
        }
        // The adopted row has already verified that reserved equals the sum
        // of this manifest's files. The deployment-wide quota also holds other
        // checkpoints.
        let bytes = u64::try_from(saved.reserved)
            .ok()
            .and_then(NonZeroU64::new)
            .ok_or(JournalError::CorruptStore)?;
        Ok((saved.plan.scope, bytes))
    }

    pub(crate) fn verify_checkpoint_restore_material(
        &self,
        root: &Path,
        work: &CheckpointMaterialWork,
        available: Option<&[ContentDigest]>,
    ) -> Result<(), JournalError> {
        let connection = &self.journal.connection;
        self.committed_world.ensure_ready(connection)?;
        let limits = bound_root(connection, root)?;
        let saved = work
            .material
            .load(connection, &work.operation, &work.node)?;
        if !saved.plan.physical_parents.is_empty() || cutoff(connection, &work.material.checkpoint)?
        {
            return Err(JournalError::Conflict);
        }
        select_reader(
            connection,
            &saved.plan,
            reader(connection, work)?,
            available,
        )?;
        read_graph(connection, root, saved, limits.max_checkpoints, None)?;
        Ok(())
    }

    /// Establish and retain a reader before giving the trusted restore driver
    /// any bytes. The operation may read through its existing cutoff. An
    /// ambiguous receiver outcome retains the same durable pin.
    ///
    /// # Errors
    /// Refuses new readers after cutoff, finished readers, changed inputs,
    /// exhausted reader records, and unverified physical material.
    pub fn with_checkpoint_reader<T>(
        &mut self,
        root: &Path,
        work: &CheckpointMaterialWork,
        transfer: impl FnOnce(&mut [CheckpointReadMaterial]) -> Result<T, JournalError>,
    ) -> Result<T, JournalError> {
        let (_, mut material) = self.open_checkpoint_reader(root, work, None)?;
        transfer(&mut material)
    }

    /// Read original material through a locally verified runtime pinned to this operation.
    ///
    /// # Errors
    /// An unsupported runtime or changed reader binding refuses all bytes.
    pub fn with_versioned_checkpoint_reader<T>(
        &mut self,
        root: &Path,
        work: &CheckpointMaterialWork,
        available: &[ContentDigest],
        transfer: impl FnOnce(
            &version::CheckpointMaterialReadVersion,
            &mut [CheckpointReadMaterial],
        ) -> Result<T, JournalError>,
    ) -> Result<T, JournalError> {
        let (selected, mut material) = self.open_checkpoint_reader(root, work, Some(available))?;
        transfer(
            selected.as_ref().ok_or(JournalError::CorruptStore)?,
            &mut material,
        )
    }

    pub(crate) fn open_checkpoint_reader(
        &mut self,
        root: &Path,
        work: &CheckpointMaterialWork,
        available: Option<&[ContentDigest]>,
    ) -> Result<
        (
            Option<version::CheckpointMaterialReadVersion>,
            Vec<CheckpointReadMaterial>,
        ),
        JournalError,
    > {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let (limits, saved, inserted, selection) = pin_reader(&tx, root, work, available)?;
        if inserted {
            tx.commit()?;
        } else {
            drop(tx);
        }
        let graph = read_graph(
            &self.journal.connection,
            root,
            saved,
            limits.max_checkpoints,
            selection.as_ref().map(|selected| selected.reader_runtime),
        )?;
        Ok((selection, graph))
    }

    pub(crate) fn open_historical_checkpoint_reader(
        &mut self,
        root: &Path,
        work: &CheckpointMaterialWork,
        available: Option<&[ContentDigest]>,
        claim: &sandproof_protocol::checkpoint::host::ForkReadIntent,
    ) -> Result<Result<Vec<CheckpointReadMaterial>, ContentDigest>, JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let (_, saved, inserted, selection) = pin_reader(&tx, root, work, available)?;
        if inserted
            || !saved.plan.matches_fork_capture(claim)
            || !saved.plan.physical_parents.is_empty()
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        drop(tx);
        let seal = saved.seal.as_ref().ok_or(JournalError::CorruptStore)?;
        match files::open_published_with(root, saved.digest, seal, true) {
            Ok(files) => Ok(Ok(vec![CheckpointReadMaterial {
                plan: saved.plan,
                files,
                reader_runtime: selection.map(|selected| selected.reader_runtime),
            }])),
            Err(files::MaterialOpenError::Changed(evidence)) => Ok(Err(evidence)),
            Err(files::MaterialOpenError::Unavailable(error)) => Err(error),
        }
    }

    /// Called by the trusted driver only after the original destination has
    /// installed an independent copy or conclusively stopped using this pin.
    ///
    /// # Errors
    /// A missing or mismatched reader cannot be closed.
    pub fn finish_checkpoint_reader(
        &mut self,
        root: &Path,
        work: &CheckpointMaterialWork,
    ) -> Result<CheckpointMaterialReaderReleased, JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        bound_root(&tx, root)?;
        match reader(&tx, work)? {
            Some((true, _)) => {}
            Some((false, _)) => {
                tx.execute(
                    "UPDATE host_checkpoint_material_reader SET finished=1 WHERE operation=?1",
                    [serde_json::to_vec(&work.operation)?],
                )?;
                tx.commit()?;
            }
            None => return Err(JournalError::Conflict),
        }
        Ok(CheckpointMaterialReaderReleased {
            operation: work.operation.clone(),
            node: work.node.clone(),
            checkpoint: work.material.checkpoint.clone(),
            manifest: work.material.manifest,
            adoption: work.material.adoption,
        })
    }

    /// Persist the original cutoff before touching storage. Existing readers
    /// and all unfinished or retained physical descendants hold the material.
    ///
    /// # Errors
    /// Wrong bindings, unknown material, or any ambiguous filesystem outcome
    /// keep the charge. A known hold returns `Ok(None)`.
    pub fn retire_checkpoint_materials(
        &mut self,
        root: &Path,
        permit: &CheckpointMaterialRetirement,
        now_ms: i64,
    ) -> Result<Option<CheckpointMaterialRetired>, JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        bound_root(&tx, root)?;
        let saved = load(
            &tx,
            "operation=?1",
            [serde_json::to_vec(&permit.saving_operation)?],
        )?
        .ok_or(JournalError::InvalidHostEvidence)?;
        if !saved.adopted
            || saved.plan.checkpoint != permit.checkpoint
            || saved.plan.source.node != permit.host
            || saved.digest != permit.manifest
            || saved.receipt().digest()? != permit.adoption
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        let receipt = CheckpointMaterialRetired {
            retirement: permit.clone(),
            released_bytes: saved.reserved.unsigned_abs(),
        };
        let seal = saved.seal.as_ref().ok_or(JournalError::CorruptStore)?;
        match retire_row(&tx, permit)? {
            Some(true) => {
                drop(tx);
                files::finish_retirement(root, saved.digest, seal)?;
                return Ok(Some(receipt));
            }
            Some(false) => drop(tx),
            None => {
                match &permit.cutoff {
                    CheckpointMaterialCutoff::Deleted { operation } => {
                        if operation == &permit.saving_operation
                            || operation.owner != permit.saving_operation.owner
                            || operation.deployment != permit.saving_operation.deployment
                        {
                            return Err(JournalError::InvalidHostEvidence);
                        }
                    }
                    CheckpointMaterialCutoff::Expired { at_ms } => {
                        if *at_ms == 0 || !u64::try_from(now_ms).is_ok_and(|now| now >= *at_ms) {
                            return Err(JournalError::InvalidHostEvidence);
                        }
                    }
                }
                super::super::lifecycle_inbox::require_checkpoint_work_compatible(
                    &tx,
                    &saved.plan.source.node,
                    &saved.plan.operation.owner,
                    Some((&saved.plan.source.session, saved.plan.source.incarnation)),
                )?;
                tx.execute("INSERT INTO host_checkpoint_material_retirement(checkpoint,binding) VALUES(?1,?2)",
                    params![permit.checkpoint.as_str(), serde_json::to_vec(permit)?])?;
                tx.commit()?;
            }
        }
        let held: bool = self.journal.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM host_checkpoint_material_reader WHERE checkpoint=?1 AND finished=0)
            OR EXISTS(SELECT 1 FROM host_checkpoint_material_parent AS edge WHERE edge.parent=?1
                AND NOT EXISTS(SELECT 1 FROM host_checkpoint_material_retirement AS retired
                    WHERE retired.checkpoint=edge.child AND retired.removed=1))",
            [permit.checkpoint.as_str()], |r| r.get(0),
        )?;
        if held {
            return Ok(None);
        }
        files::remove_published(root, saved.digest, seal)?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let changed = tx.execute("UPDATE host_checkpoint_material_retirement SET removed=1 WHERE checkpoint=?1 AND removed=0",
            [permit.checkpoint.as_str()])?;
        if changed != 1 {
            return Err(JournalError::Conflict);
        }
        tx.commit()?;
        files::finish_retirement(root, saved.digest, seal)?;
        Ok(Some(receipt))
    }
}
