//! Private training checkpoint materials in the original host journal.
mod capture;
mod corruption;
mod failed;
pub(super) mod fenced_exit;
mod files;
mod history;
mod ownership;
mod preparation;
mod restore_fence;
mod restore_sdk;
pub(super) mod save_exit;
mod version;
pub use fenced_exit::FencedRestorePlanInput;
pub use history::CheckpointHistoryRetirement;
pub use ownership::{CheckpointMaterialBinding, CheckpointMaterialWork, CheckpointReadMaterial};
use ownership::{READER_INDEX_SQL, READER_SQL, RETIRE_SQL, cutoff};
pub use preparation::{
    CheckpointPreparation, CheckpointPreparationDomain, CheckpointPreparationStatus,
};
pub(crate) use preparation::{PreparationBinding, RestoreBranchScope};
pub(crate) use restore_fence::RestoreFenceStatus;
pub(super) use restore_fence::branch_ingress_closed;
pub use restore_sdk::RestoreSdkAssignment;
pub(super) use restore_sdk::{restore_sdk_port_held, selected_branch_for_roster};
pub use version::{
    CheckpointCarrierReader, CheckpointDependencyRelease, CheckpointDependencyReleaseState,
    CheckpointMaterialFormat, CheckpointMaterialReadVersion, CheckpointMaterialVersion,
    CheckpointMaterialVersionKey,
};
#[cfg(test)]
pub(crate) mod tests;

use super::{ControllerJournal, transaction::WorldTransaction};
use crate::JournalError;
use rusqlite::{Connection, OptionalExtension, params};
use sandproof_protocol::{
    ResourceId, SandboxId,
    internal::NodeIdentity,
    lifecycle::{
        AuthenticatedCenterContext, CaptureId, ContentDigest, IncarnationId,
        LifecycleAccessIdentity, OperationBinding, OperationKey, SessionId,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
#[cfg(test)]
use std::fs::File;
use std::{collections::HashSet, io::Read, num::NonZeroU64, path::Path};

const FORMAT: u16 = 1;
const MAX_FILES: usize = 32;
const MAX_REFERENCES: usize = 16;
const MAX_PLAN_BYTES: usize = 32_768;
const MAX_REQUEST_BYTES: usize = 4_096;
const MAX_SEAL_BYTES: usize = 8_192;

const CONFIG_SQL: &str = "CREATE TABLE host_checkpoint_material_config (
    id INTEGER PRIMARY KEY CHECK(id=1), format INTEGER NOT NULL CHECK(format=2),
    root BLOB NOT NULL, max_checkpoints INTEGER NOT NULL CHECK(max_checkpoints>0),
    max_bytes INTEGER NOT NULL CHECK(max_bytes>0)
)";
const MATERIAL_SQL: &str = "CREATE TABLE host_checkpoint_material (
    operation BLOB PRIMARY KEY NOT NULL CHECK(length(operation)<=512),
    checkpoint TEXT UNIQUE NOT NULL, plan BLOB NOT NULL CHECK(length(plan)<=32768),
    digest BLOB NOT NULL CHECK(length(digest)=32), reserved_bytes INTEGER NOT NULL CHECK(reserved_bytes>0),
    seal BLOB NOT NULL CHECK(length(seal)=8192), phase INTEGER NOT NULL DEFAULT 0 CHECK(phase IN (0,1,2))
)";
const REFERENCE_SQL: &str = "CREATE TABLE host_checkpoint_material_parent (
    child TEXT NOT NULL REFERENCES host_checkpoint_material(checkpoint),
    parent TEXT NOT NULL REFERENCES host_checkpoint_material(checkpoint),
    kind INTEGER NOT NULL CHECK(kind IN (0,1)), PRIMARY KEY(child,parent,kind), CHECK(child!=parent)
)";
const INDEX_SQL: &str =
    "CREATE INDEX host_checkpoint_material_by_parent ON host_checkpoint_material_parent(parent)";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostCheckpointMaterialLimits {
    pub max_checkpoints: u32,
    pub max_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointMaterialKind {
    ProcessImage,
    FileLayer,
}

impl CheckpointMaterialKind {
    const fn sql(self) -> u8 {
        match self {
            Self::ProcessImage => 0,
            Self::FileLayer => 1,
        }
    }
}

/// Names are logical artifact labels. The host uses ordinal paths exclusively.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointMaterialFile {
    pub name: ResourceId,
    pub kind: CheckpointMaterialKind,
    pub bytes: NonZeroU64,
    pub sha256: ContentDigest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointMaterialParent {
    pub checkpoint: ResourceId,
    pub kind: CheckpointMaterialKind,
    pub receipt_sha256: ContentDigest,
}

/// Private storage representation of the dispatcher-selected target role.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CheckpointMaterialTarget {
    Root,
    Branch { sandbox: SandboxId },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointMaterialSource {
    pub node: NodeIdentity,
    pub session: SessionId,
    pub target: CheckpointMaterialTarget,
    pub incarnation: IncarnationId,
    pub generation: NonZeroU64,
    pub capture: CaptureId,
    pub writer: ResourceId,
}

/// The trusted dispatcher derives this from its original authorized work and
/// verified material expectations. A guest-supplied plan cannot grant authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostCheckpointMaterialPlan {
    pub operation: OperationKey,
    /// Canonical bytes of the accepted upstream request, supplied by the trusted dispatcher.
    pub accepted_request: Vec<u8>,
    pub checkpoint: ResourceId,
    pub source: CheckpointMaterialSource,
    pub template_revision: ResourceId,
    pub template: ContentDigest,
    pub scope: ResourceId,
    pub tool: ContentDigest,
    pub logical_parent: Option<ResourceId>,
    pub physical_parents: Vec<CheckpointMaterialParent>,
    pub files: Vec<CheckpointMaterialFile>,
    /// Immutable captured provenance for the standard whole-root format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whole_root_material: Option<sandproof_protocol::checkpoint::host::WholeRootSaveMaterial>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostCheckpointAdoption {
    format: u16,
    pub operation: OperationKey,
    pub checkpoint: ResourceId,
    pub source: CheckpointMaterialSource,
    pub manifest_sha256: ContentDigest,
    pub reserved_bytes: u64,
}

impl HostCheckpointAdoption {
    /// # Errors
    /// Returns the original encoding error, if any.
    pub fn digest(&self) -> Result<ContentDigest, JournalError> {
        Ok(digest(&serde_json::to_vec(self)?))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostCheckpointMaterialStatus {
    Reserved,
    Sealed,
    Adopted(Box<HostCheckpointAdoption>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostCheckpointMaterialReservation {
    Accepted,
    Existing(HostCheckpointMaterialStatus),
}

pub(crate) fn digest(bytes: &[u8]) -> ContentDigest {
    ContentDigest::from_sha256(Sha256::digest(bytes).into())
}

impl HostCheckpointMaterialPlan {
    pub(super) fn is_standard_whole_root(&self) -> bool {
        self.scope.as_str() == version::WHOLE_ROOT
            && self.physical_parents.is_empty()
            && matches!(self.files.as_slice(), [image, layer]
                if image.kind == CheckpointMaterialKind::ProcessImage
                    && image.name.as_str() == "process"
                    && layer.kind == CheckpointMaterialKind::FileLayer
                    && layer.name.as_str() == "layer-00")
    }

    /// Hash the exact stored manifest, including original accepted input and provenance.
    ///
    /// # Errors
    /// Refuses invalid or out-of-budget plans.
    pub fn manifest_sha256(&self) -> Result<ContentDigest, JournalError> {
        let (bytes, _) = self.encoding()?;
        Ok(digest(&bytes))
    }

    fn validate(&self) -> Result<i64, JournalError> {
        if !(1..=MAX_REQUEST_BYTES).contains(&self.accepted_request.len())
            || !(2..=MAX_FILES).contains(&self.files.len())
            || self.physical_parents.len() > MAX_REFERENCES
            || self.logical_parent.as_ref() == Some(&self.checkpoint)
            || self.source.node.deployment_id != self.operation.deployment
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        if self.whole_root_material.is_some_and(|material| {
            !self.is_standard_whole_root()
                || !material.valid()
                || material.template != self.template
                || material.tool != self.tool
        }) {
            return Err(JournalError::InvalidHostEvidence);
        }
        let mut names = HashSet::new();
        let mut kinds = HashSet::new();
        let mut bytes = 0_i64;
        for file in &self.files {
            if !names.insert(&file.name) {
                return Err(JournalError::InvalidHostEvidence);
            }
            kinds.insert(file.kind);
            let size =
                i64::try_from(file.bytes.get()).map_err(|_| JournalError::MaintenanceCapacity)?;
            bytes = bytes
                .checked_add(size)
                .ok_or(JournalError::MaintenanceCapacity)?;
        }
        let mut parents = HashSet::new();
        if kinds.len() != 2
            || self.physical_parents.iter().any(|parent| {
                parent.checkpoint == self.checkpoint
                    || !parents.insert((&parent.checkpoint, parent.kind))
            })
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        if self.scope.as_str() == version::WHOLE_ROOT
            && (self.files[0].kind != CheckpointMaterialKind::ProcessImage
                || self.files[1..]
                    .iter()
                    .any(|file| file.kind != CheckpointMaterialKind::FileLayer))
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        Ok(bytes)
    }

    pub(crate) fn key(&self) -> Result<Vec<u8>, JournalError> {
        Ok(serde_json::to_vec(&self.operation)?)
    }

    pub(crate) fn encoding(&self) -> Result<(Vec<u8>, i64), JournalError> {
        let bytes = self.validate()?;
        let plan = serde_json::to_vec(self)?;
        if plan.len() > MAX_PLAN_BYTES {
            return Err(JournalError::MaintenanceCapacity);
        }
        Ok((plan, bytes))
    }
}

struct Saved {
    plan: HostCheckpointMaterialPlan,
    digest: ContentDigest,
    reserved: i64,
    seal: Option<files::Seal>,
    adopted: bool,
}

impl Saved {
    fn receipt(&self) -> HostCheckpointAdoption {
        HostCheckpointAdoption {
            format: FORMAT,
            operation: self.plan.operation.clone(),
            checkpoint: self.plan.checkpoint.clone(),
            source: self.plan.source.clone(),
            manifest_sha256: self.digest,
            reserved_bytes: self.reserved.unsigned_abs(),
        }
    }

    fn status(&self) -> HostCheckpointMaterialStatus {
        if self.adopted {
            HostCheckpointMaterialStatus::Adopted(Box::new(self.receipt()))
        } else if self.seal.is_some() {
            HostCheckpointMaterialStatus::Sealed
        } else {
            HostCheckpointMaterialStatus::Reserved
        }
    }
}

type MaterialRow = (Vec<u8>, String, Vec<u8>, Vec<u8>, i64, Vec<u8>, u8);

fn decode(
    (key, checkpoint, bytes, hash, reserved, seal, phase): MaterialRow,
) -> Result<Saved, JournalError> {
    let digest = digest(&bytes);
    if digest.as_bytes().as_slice() != hash || bytes.len() > MAX_PLAN_BYTES {
        return Err(JournalError::CorruptStore);
    }
    let plan: HostCheckpointMaterialPlan = serde_json::from_slice(&bytes)?;
    let (canonical, counted) = plan.encoding()?;
    if canonical != bytes
        || plan.key()? != key
        || plan.checkpoint.as_str() != checkpoint
        || counted != reserved
    {
        return Err(JournalError::CorruptStore);
    }
    let seal = match phase {
        0 if seal.len() == MAX_SEAL_BYTES && seal.iter().all(|&byte| byte == 0) => None,
        1 | 2 => Some(files::Seal::decode(&seal, &plan.files)?),
        _ => return Err(JournalError::CorruptStore),
    };
    Ok(Saved {
        plan,
        digest,
        reserved,
        seal,
        adopted: phase == 2,
    })
}

fn load(
    connection: &Connection,
    selector: &str,
    binding: impl rusqlite::Params,
) -> Result<Option<Saved>, JournalError> {
    let sql = format!(
        "SELECT operation,checkpoint,plan,digest,reserved_bytes,seal,phase FROM host_checkpoint_material WHERE {selector}"
    );
    let row = connection
        .query_row(&sql, binding, |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })
        .optional()?;
    let Some(saved) = row.map(decode).transpose()? else {
        return Ok(None);
    };
    let mut query = connection.prepare(
        "SELECT parent,kind FROM host_checkpoint_material_parent WHERE child=?1 LIMIT 17",
    )?;
    let rows = query
        .query_map([saved.plan.checkpoint.as_str()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, u8>(1)?))
        })?
        .collect::<Result<HashSet<_>, _>>()?;
    if rows.len() != saved.plan.physical_parents.len()
        || !saved.plan.physical_parents.iter().all(|reference| {
            rows.contains(&(
                reference.checkpoint.as_str().to_owned(),
                reference.kind.sql(),
            ))
        })
    {
        return Err(JournalError::CorruptStore);
    }
    Ok(Some(saved))
}

fn load_exact(
    connection: &Connection,
    plan: &HostCheckpointMaterialPlan,
) -> Result<Option<Saved>, JournalError> {
    let (canonical, _) = plan.encoding()?;
    let key = plan.key()?;
    failed::reject_replay(connection, &key, plan.checkpoint.as_str(), &canonical)?;
    let saved = load(connection, "operation=?1", [key])?;
    if saved.as_ref().is_some_and(|saved| saved.plan != *plan) {
        return Err(JournalError::Conflict);
    }
    Ok(saved)
}

fn registered(
    connection: &Connection,
) -> Result<Option<(Vec<u8>, HostCheckpointMaterialLimits)>, JournalError> {
    let schemas = [
        ("host_checkpoint_material_config", CONFIG_SQL),
        ("host_checkpoint_material", MATERIAL_SQL),
        ("host_checkpoint_material_parent", REFERENCE_SQL),
        ("host_checkpoint_material_by_parent", INDEX_SQL),
        ("host_checkpoint_material_reader", READER_SQL),
        ("host_checkpoint_material_reader_target", READER_INDEX_SQL),
        ("host_checkpoint_material_retirement", RETIRE_SQL),
    ];
    let mut found = 0;
    for (name, expected) in schemas {
        let sql: Option<String> = connection
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name=?1",
                [name],
                |row| row.get(0),
            )
            .optional()?;
        match sql {
            Some(sql) if sql == expected => found += 1,
            Some(_) => return Err(JournalError::CorruptStore),
            None => {}
        }
    }
    if found == 0 {
        return Ok(None);
    }
    if found != schemas.len() {
        return Err(JournalError::CorruptStore);
    }
    let (root, max_checkpoints, max_bytes): (Vec<u8>, u32, i64) = connection.query_row(
        "SELECT root,max_checkpoints,max_bytes FROM host_checkpoint_material_config WHERE id=1 AND format=2",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let max_bytes = u64::try_from(max_bytes).map_err(|_| JournalError::CorruptStore)?;
    if max_checkpoints == 0 || max_bytes == 0 {
        return Err(JournalError::CorruptStore);
    }
    Ok(Some((
        root,
        HostCheckpointMaterialLimits {
            max_checkpoints,
            max_bytes,
        },
    )))
}

fn bound_root(
    connection: &Connection,
    root: &Path,
) -> Result<HostCheckpointMaterialLimits, JournalError> {
    let (expected, limits) = registered(connection)?.ok_or(JournalError::UnsupportedStore)?;
    if files::root_identity(root)? != expected {
        return Err(JournalError::InvalidHostEvidence);
    }
    Ok(limits)
}

fn require_physical_parents(
    connection: &Connection,
    root: &Path,
    plan: &HostCheckpointMaterialPlan,
) -> Result<(), JournalError> {
    for reference in &plan.physical_parents {
        let parent = load(connection, "checkpoint=?1", [reference.checkpoint.as_str()])?
            .ok_or(JournalError::InvalidHostEvidence)?;
        if !parent.adopted
            || parent.plan.operation.owner != plan.operation.owner
            || parent.plan.operation.deployment != plan.operation.deployment
            || parent.plan.source.node != plan.source.node
            || parent.plan.template_revision != plan.template_revision
            || parent.plan.template != plan.template
            || parent.plan.scope != plan.scope
            || parent.plan.tool != plan.tool
            || parent.receipt().digest()? != reference.receipt_sha256
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        let seal = parent.seal.as_ref().ok_or(JournalError::CorruptStore)?;
        files::open_published(root, parent.digest, seal)?;
    }
    Ok(())
}

/// Run after the original inbox has tentatively recorded the authenticated
/// new Unload, before committing that same world transaction.
pub(super) fn check_parent_unload(
    tx: &WorldTransaction<'_>,
    binding: &OperationBinding,
    incarnation: IncarnationId,
) -> Result<(), JournalError> {
    let Some((_, limits)) = registered(tx)? else {
        return Ok(());
    };
    let mut query = tx.prepare(
        "SELECT checkpoint FROM host_checkpoint_material AS material
         WHERE phase != 2 OR EXISTS(
             SELECT 1 FROM host_checkpoint_material_retirement AS retired
             WHERE retired.checkpoint=material.checkpoint AND retired.removed=0)
         LIMIT ?1",
    )?;
    let rows = query.query_map([i64::from(limits.max_checkpoints) + 1], |row| {
        row.get::<_, String>(0)
    })?;
    for (index, checkpoint) in rows.enumerate() {
        if index >= limits.max_checkpoints as usize {
            return Err(JournalError::CorruptStore);
        }
        let saved = load(tx, "checkpoint=?1", [checkpoint?])?.ok_or(JournalError::CorruptStore)?;
        let source = &saved.plan.source;
        if source.node == binding.node
            && source.session == binding.session
            && source.incarnation == incarnation
            && saved.plan.operation.owner == binding.key.owner
        {
            return Err(JournalError::Conflict);
        }
    }
    capture::check_parent_unload_captures(tx, binding, incarnation, limits)?;
    ownership::check_parent_unload_readers(tx, binding, incarnation, limits)
}

impl ControllerJournal {
    pub(crate) fn checkpoint_material_node_is_current(&self, node: &NodeIdentity) -> bool {
        self.active_host_epoch
            .as_ref()
            .is_some_and(|epoch| &epoch.node == node)
    }

    pub(crate) fn require_checkpoint_capture_parent(
        &self,
        plan: &HostCheckpointMaterialPlan,
        parent: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
        now: i64,
    ) -> Result<(), JournalError> {
        if plan.source.node != parent.node
            || plan.source.session != parent.session
            || plan.source.incarnation != parent.incarnation
            || plan.operation.owner != parent.operation.owner
            || plan.operation == parent.operation
        {
            return Err(JournalError::Conflict);
        }
        self.current_branch_parent(parent, context, now)?;
        Ok(())
    }

    pub(crate) fn require_checkpoint_reader_destination(
        &self,
        destination: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
        now: i64,
    ) -> Result<crate::application::HostBranchParent, JournalError> {
        self.current_branch_parent(destination, context, now)
    }

    /// Upgrade a previously registered material root in the original journal.
    ///
    /// # Errors
    /// Refuses absent registration, wrong inode or unknown schema.
    pub fn upgrade_checkpoint_preparations(&mut self, root: &Path) -> Result<(), JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        bound_root(&tx, root)?;
        tx.execute_batch(capture::CAPTURE_SQL)?;
        tx.execute_batch(capture::RELEASE_SQL)?;
        tx.execute_batch(save_exit::SQL)?;
        failed::ensure_plan_column(&tx)?;
        tx.execute_batch(history::SQL)?;
        preparation::install(&tx)?;
        corruption::install(&tx)?;
        restore_fence::configure(&tx)?;
        restore_sdk::configure(&tx)?;
        fenced_exit::configure(&tx)?;
        tx.commit()
    }

    /// Register a provisioned private storage directory. Reopening uses the
    /// existing journal and requires the same root identity and limits.
    ///
    /// # Errors
    /// Refuses invalid limits, a changed registration, or an unsafe root.
    pub fn configure_checkpoint_materials(
        &mut self,
        root: &Path,
        limits: HostCheckpointMaterialLimits,
    ) -> Result<(), JournalError> {
        let max_bytes =
            i64::try_from(limits.max_bytes).map_err(|_| JournalError::MaintenanceCapacity)?;
        if limits.max_checkpoints == 0 || max_bytes == 0 {
            return Err(JournalError::MaintenanceCapacity);
        }
        let identity = files::root_identity(root)?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        if let Some(original) = registered(&tx)? {
            if original != (identity, limits) {
                return Err(JournalError::Conflict);
            }
            tx.execute_batch(capture::CAPTURE_SQL)?;
            tx.execute_batch(capture::RELEASE_SQL)?;
            tx.execute_batch(save_exit::SQL)?;
            failed::ensure_plan_column(&tx)?;
            tx.execute_batch(history::SQL)?;
            preparation::install(&tx)?;
            corruption::install(&tx)?;
            restore_fence::configure(&tx)?;
            restore_sdk::configure(&tx)?;
            fenced_exit::configure(&tx)?;
            version::ensure(&tx)?;
            return tx.commit();
        }
        tx.execute_batch(capture::CAPTURE_SQL)?;
        tx.execute_batch(capture::RELEASE_SQL)?;
        tx.execute_batch(save_exit::SQL)?;
        failed::ensure_plan_column(&tx)?;
        tx.execute_batch(history::SQL)?;
        tx.execute_batch(&format!(
            "{CONFIG_SQL};{MATERIAL_SQL};{REFERENCE_SQL};{INDEX_SQL};{READER_SQL};{READER_INDEX_SQL};{RETIRE_SQL};"
        ))?;
        preparation::install(&tx)?;
        corruption::install(&tx)?;
        restore_fence::configure(&tx)?;
        restore_sdk::configure(&tx)?;
        fenced_exit::configure(&tx)?;
        tx.execute(
            "INSERT INTO host_checkpoint_material_config VALUES(1,2,?1,?2,?3)",
            params![identity, limits.max_checkpoints, max_bytes],
        )?;
        version::ensure(&tx)?;
        tx.commit()
    }

    /// Reserve exact operation and dependency identities before receiving bytes.
    /// An existing reservation follows the original work. It does not admit
    /// another worker, including when the initial commit result was unknown.
    ///
    /// # Errors
    /// Refuses changed replay, unknown dependencies, and exhausted budgets.
    pub fn reserve_checkpoint_materials(
        &mut self,
        root: &Path,
        plan: &HostCheckpointMaterialPlan,
    ) -> Result<HostCheckpointMaterialReservation, JournalError> {
        let (bytes, reserved) = plan.encoding()?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let limits = bound_root(&tx, root)?;
        if let Some(saved) = load_exact(&tx, plan)? {
            return Ok(HostCheckpointMaterialReservation::Existing(saved.status()));
        }
        version::resolve(&tx, plan)?;
        history::require_open(&tx, &plan.operation)?;
        super::lifecycle_inbox::require_checkpoint_work_compatible(
            &tx,
            &plan.source.node,
            &plan.operation.owner,
            Some((&plan.source.session, plan.source.incarnation)),
        )?;
        if load(&tx, "checkpoint=?1", [plan.checkpoint.as_str()])?.is_some() {
            return Err(JournalError::Conflict);
        }
        let (count, used): (u32, i64) = tx.query_row(
            "SELECT count(*),coalesce(sum(material.reserved_bytes),0)
                FROM host_checkpoint_material AS material
                LEFT JOIN host_checkpoint_material_retirement AS retired ON retired.checkpoint=material.checkpoint
                WHERE retired.removed IS NOT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let used = u64::try_from(used).map_err(|_| JournalError::CorruptStore)?;
        let operation = plan.key()?;
        capture::check_capture_binding(&tx, &operation, plan, reserved)?;
        let (pending, charged) = capture::pending_capture_usage(&tx, &operation)?;
        if count.saturating_add(pending) >= limits.max_checkpoints
            || limits
                .max_bytes
                .saturating_sub(used)
                .saturating_sub(charged)
                < reserved.unsigned_abs()
        {
            return Err(JournalError::MaintenanceCapacity);
        }
        for reference in &plan.physical_parents {
            if cutoff(&tx, &reference.checkpoint)? {
                return Err(JournalError::Conflict);
            }
        }
        require_physical_parents(&tx, root, plan)?;
        let hash = digest(&bytes);
        tx.execute(
            "INSERT INTO host_checkpoint_material(operation,checkpoint,plan,digest,reserved_bytes,seal) VALUES(?1,?2,?3,?4,?5,zeroblob(8192))",
            params![plan.key()?, plan.checkpoint.as_str(), bytes, hash.as_bytes(), reserved],
        )?;
        for reference in &plan.physical_parents {
            tx.execute(
                "INSERT INTO host_checkpoint_material_parent VALUES(?1,?2,?3)",
                params![
                    plan.checkpoint.as_str(),
                    reference.checkpoint.as_str(),
                    reference.kind.sql()
                ],
            )?;
        }
        tx.commit()?;
        Ok(HostCheckpointMaterialReservation::Accepted)
    }

    /// Read the original SQL decision. An unknown write can only be reconciled
    /// against the original operation and complete plan.
    ///
    /// # Errors
    /// Refuses a changed plan or unavailable journal/root.
    pub fn checkpoint_material_status(
        &self,
        root: &Path,
        plan: &HostCheckpointMaterialPlan,
    ) -> Result<Option<HostCheckpointMaterialStatus>, JournalError> {
        self.world()?;
        bound_root(&self.journal.connection, root)?;
        Ok(load_exact(&self.journal.connection, plan)?.map(|saved| saved.status()))
    }

    /// Stream to new host-owned files, hash the copied bytes, sync, and commit
    /// the seal. An already sealed or adopted plan does not read another byte.
    ///
    /// # Errors
    /// Refuses missing work, existing unsealed staging, or changed material.
    pub fn stage_checkpoint_materials(
        &mut self,
        root: &Path,
        plan: &HostCheckpointMaterialPlan,
        inputs: &mut [&mut dyn Read],
    ) -> Result<HostCheckpointMaterialStatus, JournalError> {
        let count = inputs.len();
        let mut pending = inputs.iter_mut();
        self.stage_checkpoint_material_streams(root, plan, |_, _| {
            if count != plan.files.len() {
                return Err(JournalError::InvalidHostEvidence);
            }
            pending.next().ok_or(JournalError::InvalidHostEvidence)
        })
    }

    /// Validate the pending material plan and return `Ok(digest)` when
    /// unlocked streaming is required, or `Err(status)` if already sealed/adopted.
    pub(crate) fn prepare_checkpoint_material_stage(
        &self,
        root: &Path,
        plan: &HostCheckpointMaterialPlan,
    ) -> Result<Result<ContentDigest, HostCheckpointMaterialStatus>, JournalError> {
        self.world()?;
        bound_root(&self.journal.connection, root)?;
        let saved = load_exact(&self.journal.connection, plan)?.ok_or(JournalError::Conflict)?;
        if saved.seal.is_some() {
            return Ok(Err(saved.status()));
        }
        version::resolve(&self.journal.connection, plan)?;
        Ok(Ok(saved.digest))
    }

    /// Stream and sync all material files outside `ControllerApplication.inner.lock()`.
    pub(crate) fn stage_checkpoint_material_files<R: Read>(
        root: &Path,
        digest: ContentDigest,
        files: &[CheckpointMaterialFile],
        connect: impl FnMut(usize, &CheckpointMaterialFile) -> Result<R, JournalError>,
    ) -> Result<StagedCheckpointSeal, CheckpointStageError> {
        match files::stage(root, digest, files, connect) {
            Ok(seal) => Ok(StagedCheckpointSeal(seal)),
            Err(files::StageError::OutputSpace(error)) => {
                Err(CheckpointStageError::OutputSpace(error))
            }
            Err(files::StageError::Unknown(error)) => Err(CheckpointStageError::Unknown(error)),
        }
    }

    /// Discard an unused staged directory if Phase 3 validation fails before commit.
    pub(crate) fn discard_staged_checkpoint_material_result(
        root: &Path,
        digest: ContentDigest,
        staged: &Result<StagedCheckpointSeal, CheckpointStageError>,
    ) {
        if let Ok(StagedCheckpointSeal(seal)) = staged {
            let _ = files::discard_sealed(root, digest, seal);
        }
    }

    /// Commit a staged seal (or record an output-space failure) after unlocked I/O.
    pub(crate) fn finish_checkpoint_material_stage(
        &mut self,
        root: &Path,
        plan: &HostCheckpointMaterialPlan,
        digest: ContentDigest,
        staged: Result<StagedCheckpointSeal, CheckpointStageError>,
    ) -> Result<HostCheckpointMaterialStatus, JournalError> {
        let seal = match staged {
            Ok(StagedCheckpointSeal(seal)) => seal,
            Err(CheckpointStageError::Unknown(error)) => return Err(error),
            Err(CheckpointStageError::OutputSpace(error)) => {
                self.finish_material_space_failure(root, plan, digest)?;
                return Err(error.into());
            }
        };
        let precheck = (|| -> Result<(), JournalError> {
            self.world()?;
            bound_root(&self.journal.connection, root)?;
            let saved =
                load_exact(&self.journal.connection, plan)?.ok_or(JournalError::Conflict)?;
            if saved.seal.is_some() || saved.digest != digest {
                return Err(JournalError::Conflict);
            }
            version::resolve(&self.journal.connection, plan)?;
            Ok(())
        })();
        if let Err(error) = precheck {
            let _ = files::discard_sealed(root, digest, &seal);
            return Err(error);
        }
        #[cfg(test)]
        tests::exit_at("data_synced");
        let encoded = seal.encode()?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let changed = tx.execute(
            "UPDATE host_checkpoint_material SET seal=?2,phase=1 WHERE operation=?1 AND phase=0",
            params![plan.key()?, encoded],
        )?;
        if changed != 1 {
            return Err(JournalError::Conflict);
        }
        tx.commit()?;
        Ok(HostCheckpointMaterialStatus::Sealed)
    }

    /// Open and consume one original export connection at a time.
    ///
    /// # Errors
    /// Keeps the original plan charged on an uncertain failure. A proven host
    /// space failure retains its replay identity and releases its material charge.
    pub fn stage_checkpoint_material_streams<R: Read>(
        &mut self,
        root: &Path,
        plan: &HostCheckpointMaterialPlan,
        connect: impl FnMut(usize, &CheckpointMaterialFile) -> Result<R, JournalError>,
    ) -> Result<HostCheckpointMaterialStatus, JournalError> {
        let digest = match self.prepare_checkpoint_material_stage(root, plan)? {
            Ok(digest) => digest,
            Err(status) => return Ok(status),
        };
        let staged = Self::stage_checkpoint_material_files(root, digest, &plan.files, connect);
        self.finish_checkpoint_material_stage(root, plan, digest, staged)
    }

    fn finish_material_space_failure(
        &mut self,
        root: &Path,
        plan: &HostCheckpointMaterialPlan,
        staged_digest: ContentDigest,
    ) -> Result<(), JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        bound_root(&tx, root)?;
        let original = load_exact(&tx, plan)?.ok_or(JournalError::Conflict)?;
        if original.seal.is_some() || original.digest != staged_digest {
            return Err(JournalError::Conflict);
        }
        let key = plan.key()?;
        failed::copy_original(&tx, &key)?;
        tx.execute(
            "DELETE FROM host_checkpoint_material_parent WHERE child=?1",
            [plan.checkpoint.as_str()],
        )?;
        let removed = tx.execute(
            "DELETE FROM host_checkpoint_material WHERE operation=?1 AND phase=0",
            [key],
        )?;
        if removed != 1 {
            return Err(JournalError::Conflict);
        }
        tx.commit()
    }

    /// Atomically publish the sealed directory before committing adoption.
    /// Reopening may finish this phase using the original durable seal.
    ///
    /// # Errors
    /// Refuses missing seals or changed physical material. A commit error
    /// preserves original responsibility for reconciliation.
    pub fn adopt_checkpoint_materials(
        &mut self,
        root: &Path,
        plan: &HostCheckpointMaterialPlan,
    ) -> Result<HostCheckpointAdoption, JournalError> {
        self.world()?;
        bound_root(&self.journal.connection, root)?;
        let saved = load_exact(&self.journal.connection, plan)?.ok_or(JournalError::Conflict)?;
        let seal = saved.seal.as_ref().ok_or(JournalError::Conflict)?;
        if saved.adopted {
            files::open_published(root, saved.digest, seal)?;
            return Ok(saved.receipt());
        }
        version::resolve(&self.journal.connection, plan)?;
        require_physical_parents(&self.journal.connection, root, plan)?;
        files::publish(root, saved.digest, seal)?;
        #[cfg(test)]
        tests::exit_at("directory_published");
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let changed = tx.execute(
            "UPDATE host_checkpoint_material SET phase=2 WHERE operation=?1 AND phase=1",
            [plan.key()?],
        )?;
        if changed != 1 {
            return Err(JournalError::Conflict);
        }
        tx.commit()?;
        #[cfg(test)]
        tests::exit_at("adoption_committed");
        Ok(saved.receipt())
    }

    /// Open the ordered components for a storage-level recovery probe with the
    /// original receipt. Product restore requires the authenticated reader
    /// and physical dependency pins from the recovery coordinator.
    ///
    /// # Errors
    /// Refuses any receipt mismatch or changed physical identity.
    #[cfg(test)]
    fn open_checkpoint_materials(
        &self,
        root: &Path,
        receipt: &HostCheckpointAdoption,
    ) -> Result<(HostCheckpointMaterialPlan, Vec<File>), JournalError> {
        self.world()?;
        bound_root(&self.journal.connection, root)?;
        let saved = load(
            &self.journal.connection,
            "operation=?1",
            [serde_json::to_vec(&receipt.operation)?],
        )?
        .filter(|saved| saved.adopted && saved.receipt() == *receipt)
        .ok_or(JournalError::InvalidHostEvidence)?;
        let seal = saved.seal.ok_or(JournalError::CorruptStore)?;
        let files = files::open_published(root, saved.digest, &seal)?;
        Ok((saved.plan, files))
    }
}

pub(crate) struct StagedCheckpointSeal(files::Seal);

pub(crate) enum CheckpointStageError {
    OutputSpace(std::io::Error),
    Unknown(JournalError),
}

// Preparation, its dispatch permit, SDK state and rollback have the reader
// or fence as a prerequisite. Read those tables too so inconsistent records
// cannot become positive absence evidence. A retired history window cannot
// certify absence, even when the current rows happen to be empty.
pub(super) fn no_checkpoint_restore_work(
    connection: &Connection,
    root: &Path,
    operation: &OperationKey,
) -> Result<bool, JournalError> {
    bound_root(connection, root)?;
    history::require_open(connection, operation)?;
    let bytes = serde_json::to_vec(operation)?;
    Ok(connection.query_row(
        "SELECT NOT (
            EXISTS(SELECT 1 FROM host_checkpoint_material_reader WHERE operation=?1)
            OR EXISTS(SELECT 1 FROM host_checkpoint_preparation WHERE operation=?1)
            OR EXISTS(SELECT 1 FROM host_checkpoint_preparation_dispatch WHERE operation=?1)
            OR EXISTS(SELECT 1 FROM host_checkpoint_restore_rollback WHERE operation=?1)
            OR EXISTS(SELECT 1 FROM host_checkpoint_restore_fence WHERE operation=?1)
            OR EXISTS(SELECT 1 FROM host_checkpoint_restore_branch_fence WHERE operation=?1)
            OR EXISTS(SELECT 1 FROM host_checkpoint_restore_successor_source WHERE operation=?1)
            OR EXISTS(SELECT 1 FROM host_checkpoint_restore_sdk WHERE operation=?1)
            OR EXISTS(SELECT 1 FROM host_checkpoint_restore_sdk_route WHERE operation=?1)
            OR EXISTS(SELECT 1 FROM host_checkpoint_restore_source_retired WHERE operation=?1)
        )",
        [bytes],
        |row| row.get(0),
    )?)
}
