//! Trusted, versioned dependencies of a private host checkpoint plan.

use super::{ControllerJournal, HostCheckpointMaterialPlan, WorldTransaction, bound_root};
use crate::JournalError;
use rusqlite::{Connection, OptionalExtension, params};
use sandproof_protocol::checkpoint::host::{WHOLE_ROOT_SCOPE, WholeRootSaveMaterial};
use sandproof_protocol::{ResourceId, lifecycle::ContentDigest};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::Path};

const VERSION_LIMIT: i64 = 256;
const READER_LIMIT: usize = 16;
pub(super) const WHOLE_ROOT: &str = WHOLE_ROOT_SCOPE;
const NAME: &str = "host_checkpoint_material_version";
const SQL: &str = "CREATE TABLE host_checkpoint_material_version (
    identity BLOB PRIMARY KEY NOT NULL CHECK(length(identity)<=512),
    version BLOB NOT NULL CHECK(length(version)<=2048),
    retired INTEGER NOT NULL DEFAULT 0 CHECK(retired IN (0,1))
)";
const RETIRED_DEPENDENCY: &str = "host_checkpoint_material_retired_dependency";
const RETIRED_DEPENDENCY_SQL: &str = "CREATE TABLE host_checkpoint_material_retired_dependency (
    digest BLOB PRIMARY KEY NOT NULL CHECK(length(digest)=32)
)";
const RELEASE: &str = "host_checkpoint_material_dependency_release";
const RELEASE_SQL: &str = "CREATE TABLE host_checkpoint_material_dependency_release (
    object BLOB PRIMARY KEY NOT NULL CHECK(length(object)=32),
    binding BLOB NOT NULL CHECK(length(binding)<=1024),
    completed INTEGER NOT NULL DEFAULT 0 CHECK(completed IN (0,1))
)";
const RELEASE_LIMIT: i64 = 256;

/// One manager-owned local replica. This is a journal binding, not an
/// authorization to choose a path or evidence that filesystem blocks are free.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointDependencyRelease {
    pub dependency: ContentDigest,
    pub object: ContentDigest,
    pub manifest: ContentDigest,
    pub device: u64,
    pub inode: std::num::NonZeroU64,
}

/// The cutoff and original replica binding survive a lost physical reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointDependencyReleaseState {
    Pending,
    Completed,
}

/// The existing plan fields select one immutable version, including for old plans.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointMaterialVersionKey {
    pub template_revision: ResourceId,
    pub template: ContentDigest,
    pub scope: ResourceId,
    pub tool: ContentDigest,
}

impl CheckpointMaterialVersionKey {
    fn of(plan: &HostCheckpointMaterialPlan) -> Self {
        Self {
            template_revision: plan.template_revision.clone(),
            template: plan.template,
            scope: plan.scope.clone(),
            tool: plan.tool,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointMaterialFormat {
    WorkspaceV1,
    WholeRootV1,
}

/// Supplied by trusted host provisioning from verified immutable dependencies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointMaterialVersion {
    pub key: CheckpointMaterialVersionKey,
    pub format: CheckpointMaterialFormat,
    pub writer_runtime: ContentDigest,
    pub base: ContentDigest,
    pub mount_rules: ContentDigest,
    pub capture_policy: ContentDigest,
    /// Verified alternate runtimes for this exact material version and policy.
    /// Provisioning may append approved readers without altering the writer.
    pub verified_readers: Vec<ContentDigest>,
}

impl CheckpointMaterialVersion {
    fn whole_root_material(&self) -> Option<WholeRootSaveMaterial> {
        (self.format == CheckpointMaterialFormat::WholeRootV1).then_some(WholeRootSaveMaterial {
            template: self.key.template,
            base: self.base,
            tool: self.key.tool,
            writer_runtime: self.writer_runtime,
            mount_rules: self.mount_rules,
            capture_policy: self.capture_policy,
        })
    }

    fn validate(&self) -> Result<(), JournalError> {
        let scope_matches = match self.format {
            CheckpointMaterialFormat::WorkspaceV1 => is_workspace(&self.key.scope),
            CheckpointMaterialFormat::WholeRootV1 => self.key.scope.as_str() == WHOLE_ROOT,
        };
        if !scope_matches
            || self
                .dependencies()
                .any(|digest| *digest.as_bytes() == [0; 32])
            || self.verified_readers.len() > READER_LIMIT
            || self.verified_readers.contains(&self.writer_runtime)
            || self
                .verified_readers
                .iter()
                .map(ContentDigest::as_bytes)
                .collect::<HashSet<_>>()
                .len()
                != self.verified_readers.len()
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        Ok(())
    }

    fn admits_reader(&self, runtime: &ContentDigest) -> bool {
        runtime == &self.writer_runtime || self.verified_readers.contains(runtime)
    }

    fn dependencies(&self) -> impl Iterator<Item = &ContentDigest> {
        [
            &self.key.template,
            &self.key.tool,
            &self.writer_runtime,
            &self.base,
            &self.mount_rules,
            &self.capture_policy,
        ]
        .into_iter()
        .chain(&self.verified_readers)
    }
}

pub(super) fn is_workspace(scope: &ResourceId) -> bool {
    matches!(
        scope.as_str(),
        "workspace" | "training-workspace" | "training-workspace-v1"
    )
}

/// Protected deployment binding of a verified runtime to a carrier image.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointCarrierReader {
    pub revision: ResourceId,
    pub descriptor: ContentDigest,
    pub runtime: ContentDigest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointMaterialReadVersion {
    pub version: CheckpointMaterialVersion,
    pub reader_runtime: ContentDigest,
}

fn table_exists(connection: &Connection, name: &str, expected: &str) -> Result<bool, JournalError> {
    let stored: Option<String> = connection
        .query_row("SELECT sql FROM sqlite_master WHERE name=?1", [name], |r| {
            r.get(0)
        })
        .optional()?;
    match stored.as_deref() {
        None => Ok(false),
        Some(sql) if sql == expected => Ok(true),
        Some(_) => Err(JournalError::CorruptStore),
    }
}

fn exists(connection: &Connection) -> Result<bool, JournalError> {
    let version = table_exists(connection, NAME, SQL)?;
    let cutoff = table_exists(connection, RETIRED_DEPENDENCY, RETIRED_DEPENDENCY_SQL)?;
    if version != cutoff {
        return Err(JournalError::CorruptStore);
    }
    Ok(version)
}

pub(super) fn ensure(connection: &Connection) -> Result<(), JournalError> {
    if !exists(connection)? {
        connection.execute_batch(SQL)?;
        connection.execute_batch(RETIRED_DEPENDENCY_SQL)?;
    }
    Ok(())
}

fn stored_version(identity: &[u8], raw: &[u8]) -> Result<CheckpointMaterialVersion, JournalError> {
    let version: CheckpointMaterialVersion = serde_json::from_slice(raw)?;
    version.validate()?;
    if serde_json::to_vec(&version)? != raw || serde_json::to_vec(&version.key)? != identity {
        return Err(JournalError::CorruptStore);
    }
    Ok(version)
}

fn load(
    connection: &Connection,
    key: &CheckpointMaterialVersionKey,
) -> Result<Option<(CheckpointMaterialVersion, bool)>, JournalError> {
    let identity = serde_json::to_vec(key)?;
    let row: Option<(Vec<u8>, bool)> = connection
        .query_row(
            "SELECT version,retired FROM host_checkpoint_material_version WHERE identity=?1",
            [&identity],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    row.map(|(raw, retired)| Ok((stored_version(&identity, &raw)?, retired)))
        .transpose()
}

fn strict(connection: &Connection) -> Result<bool, JournalError> {
    Ok(exists(connection)?
        && connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM host_checkpoint_material_version)",
            [],
            |row| row.get::<_, bool>(0),
        )?)
}

pub(super) fn require_capture_version(
    connection: &Connection,
    intent: &sandproof_protocol::checkpoint::host::SaveIntent,
    key: Option<&CheckpointMaterialVersionKey>,
) -> Result<(), JournalError> {
    if key.is_some_and(|key| {
        key.template_revision != intent.template_revision || key.scope != intent.scope
    }) {
        return Err(JournalError::Conflict);
    }
    if !strict(connection)? && is_workspace(&intent.scope) {
        return Ok(());
    }
    if let Some(key) = key
        && exists(connection)?
        && matches!(load(connection, key)?, Some((_, false)))
    {
        return Ok(());
    }
    Err(JournalError::UnsupportedInput)
}

fn capture_may_use(
    connection: &Connection,
    key: &CheckpointMaterialVersionKey,
) -> Result<bool, JournalError> {
    use sandproof_protocol::checkpoint::host::SaveIntent;
    let mut query = connection.prepare(
        "SELECT c.operation,c.intent FROM host_checkpoint_capture c
         LEFT JOIN host_checkpoint_capture_release r ON c.operation=r.operation
         LEFT JOIN host_checkpoint_save_exit e ON c.operation=e.operation AND e.released=1
         WHERE r.operation IS NULL AND e.operation IS NULL",
    )?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let operation: Vec<u8> = row.get(0)?;
        let bytes: Vec<u8> = row.get(1)?;
        let intent: SaveIntent = serde_json::from_slice(&bytes)?;
        if !intent.valid()
            || serde_json::to_vec(&intent)? != bytes
            || serde_json::to_vec(&intent.operation)? != operation
        {
            return Err(JournalError::CorruptStore);
        }
        if intent.template_revision != key.template_revision || intent.scope != key.scope {
            continue;
        }
        let Some(saved) = super::load(connection, "operation=?1", [&operation])? else {
            return Ok(true);
        };
        if !saved.adopted {
            return Ok(true);
        }
        // Adoption transfers the capture's responsibility to the material.
        // The live-plan check still protects the adopted material and its readers.
        super::super::checkpoint_handoff::verify_save_plan(&intent, &saved.plan)?;
    }
    Ok(false)
}

pub(super) fn resolve(
    connection: &Connection,
    plan: &HostCheckpointMaterialPlan,
) -> Result<Option<CheckpointMaterialVersion>, JournalError> {
    if !strict(connection)? && is_workspace(&plan.scope) {
        return Ok(None);
    }
    if !exists(connection)? {
        return Err(JournalError::UnsupportedInput);
    }
    match load(connection, &CheckpointMaterialVersionKey::of(plan))? {
        Some((version, false)) if version.whole_root_material() == plan.whole_root_material => {
            Ok(Some(version))
        }
        _ => Err(JournalError::UnsupportedInput),
    }
}

impl ControllerJournal {
    /// Read the original replica phase without establishing a new deletion claim.
    ///
    /// # Errors
    /// Refuses changed bindings and unverifiable storage.
    pub fn checkpoint_dependency_release_state(
        &self,
        root: &Path,
        item: &CheckpointDependencyRelease,
    ) -> Result<Option<CheckpointDependencyReleaseState>, JournalError> {
        let connection = &self.journal.connection;
        self.committed_world.ensure_ready(connection)?;
        bound_root(connection, root)?;
        if !strict(connection)?
            || !dependency_retired(connection, &item.dependency)?
            || !table_exists(connection, RELEASE, RELEASE_SQL)?
        {
            return Ok(None);
        }
        release_state(connection, item, &serde_json::to_vec(item)?)
    }

    // Snapshot the verified version into the new manifest. Only the protected
    // capture path can obtain this before creating a whole-root reservation.
    pub(crate) fn bind_captured_whole_root_version(
        &self,
        root: &Path,
        plan: &mut HostCheckpointMaterialPlan,
        template: ContentDigest,
    ) -> Result<(), JournalError> {
        let connection = &self.journal.connection;
        self.committed_world.ensure_ready(connection)?;
        bound_root(connection, root)?;
        if plan.template != template
            || !plan.is_standard_whole_root()
            || plan.whole_root_material.is_some()
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        if !exists(connection)? {
            return Err(JournalError::UnsupportedInput);
        }
        let Some((version, false)) = load(connection, &CheckpointMaterialVersionKey::of(plan))?
        else {
            return Err(JournalError::UnsupportedInput);
        };
        plan.whole_root_material = Some(
            version
                .whole_root_material()
                .ok_or(JournalError::UnsupportedInput)?,
        );
        Ok(())
    }
}

pub(super) fn select(
    version: CheckpointMaterialVersion,
    available: &[ContentDigest],
    original: Option<ContentDigest>,
) -> Result<CheckpointMaterialReadVersion, JournalError> {
    let runtime = match original {
        Some(runtime) if available.contains(&runtime) && version.admits_reader(&runtime) => runtime,
        Some(_) => return Err(JournalError::UnsupportedInput),
        None => *available
            .iter()
            .find(|runtime| version.admits_reader(runtime))
            .ok_or(JournalError::UnsupportedInput)?,
    };
    Ok(CheckpointMaterialReadVersion {
        version,
        reader_runtime: runtime,
    })
}

fn live_plan_uses(
    connection: &Connection,
    max_checkpoints: u32,
    key: Option<&CheckpointMaterialVersionKey>,
) -> Result<bool, JournalError> {
    let mut query = connection.prepare(
        "SELECT material.plan,material.digest FROM host_checkpoint_material AS material
        LEFT JOIN host_checkpoint_material_retirement AS retired ON retired.checkpoint=material.checkpoint
        WHERE retired.removed IS NOT 1 LIMIT ?1",
    )?;
    let mut rows = query.query([i64::from(max_checkpoints) + 1])?;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        count += 1;
        if count > max_checkpoints {
            return Err(JournalError::CorruptStore);
        }
        let bytes: Vec<u8> = row.get(0)?;
        let stored_digest: Vec<u8> = row.get(1)?;
        if bytes.len() > super::MAX_PLAN_BYTES
            || super::digest(&bytes).as_bytes().as_slice() != stored_digest
        {
            return Err(JournalError::CorruptStore);
        }
        let plan: HostCheckpointMaterialPlan = serde_json::from_slice(&bytes)?;
        if plan.encoding()?.0 != bytes {
            return Err(JournalError::CorruptStore);
        }
        let required = resolve(connection, &plan)?.ok_or(JournalError::UnsupportedInput)?;
        if key == Some(&required.key) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn dependency_retired(
    connection: &Connection,
    digest: &ContentDigest,
) -> Result<bool, JournalError> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_material_retired_dependency WHERE digest=?1)",
        [digest.as_bytes()],
        |row| row.get(0),
    )?)
}

fn release_state(
    connection: &Connection,
    item: &CheckpointDependencyRelease,
    binding: &[u8],
) -> Result<Option<CheckpointDependencyReleaseState>, JournalError> {
    let stored: Option<(Vec<u8>, bool)> = connection
        .query_row(
            "SELECT binding,completed FROM host_checkpoint_material_dependency_release WHERE object=?1",
            [item.object.as_bytes()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((original, completed)) = stored else {
        return Ok(None);
    };
    if original != binding {
        return Err(JournalError::Conflict);
    }
    Ok(Some(if completed {
        CheckpointDependencyReleaseState::Completed
    } else {
        CheckpointDependencyReleaseState::Pending
    }))
}

impl ControllerJournal {
    /// Journal the identity selected by the trusted physical manager, after the
    /// original dependency cutoff. No filesystem effect is performed here.
    ///
    /// # Errors
    /// Refuses an unretired dependency, a changed replica, or exhausted history.
    pub fn begin_checkpoint_dependency_release(
        &mut self,
        root: &Path,
        item: &CheckpointDependencyRelease,
    ) -> Result<CheckpointDependencyReleaseState, JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        bound_root(&tx, root)?;
        if !strict(&tx)? || !dependency_retired(&tx, &item.dependency)? {
            return Err(JournalError::Conflict);
        }
        if [item.object.as_bytes(), item.manifest.as_bytes()].contains(&&[0; 32]) {
            return Err(JournalError::InvalidHostEvidence);
        }
        if !table_exists(&tx, RELEASE, RELEASE_SQL)? {
            tx.execute_batch(RELEASE_SQL)?;
        }
        let binding = serde_json::to_vec(item)?;
        if let Some(state) = release_state(&tx, item, &binding)? {
            return Ok(state);
        }
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM host_checkpoint_material_dependency_release",
            [],
            |row| row.get(0),
        )?;
        if count >= RELEASE_LIMIT {
            return Err(JournalError::MaintenanceCapacity);
        }
        tx.execute(
            "INSERT INTO host_checkpoint_material_dependency_release(object,binding) VALUES (?1,?2)",
            params![item.object.as_bytes(), binding],
        )?;
        tx.commit()?;
        Ok(CheckpointDependencyReleaseState::Pending)
    }

    /// Record verified local removal and directory synchronization reported by
    /// the trusted physical manager while it holds its original exclusive lease.
    ///
    /// # Errors
    /// Refuses unclaimed dependencies, unknown replicas and identity changes.
    pub fn complete_checkpoint_dependency_release(
        &mut self,
        root: &Path,
        item: &CheckpointDependencyRelease,
    ) -> Result<CheckpointDependencyReleaseState, JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        bound_root(&tx, root)?;
        if !strict(&tx)?
            || !dependency_retired(&tx, &item.dependency)?
            || !table_exists(&tx, RELEASE, RELEASE_SQL)?
        {
            return Err(JournalError::Conflict);
        }
        match release_state(&tx, item, &serde_json::to_vec(item)?)? {
            None => Err(JournalError::Conflict),
            Some(CheckpointDependencyReleaseState::Completed) => {
                Ok(CheckpointDependencyReleaseState::Completed)
            }
            Some(CheckpointDependencyReleaseState::Pending) => {
                tx.execute(
                    "UPDATE host_checkpoint_material_dependency_release SET completed=1 WHERE object=?1",
                    [item.object.as_bytes()],
                )?;
                tx.commit()?;
                Ok(CheckpointDependencyReleaseState::Completed)
            }
        }
    }

    /// Install an immutable material version or append verified reader runtimes.
    ///
    /// # Errors
    /// Refuses changed provenance, removed approvals, retired versions, and an exhausted registry.
    pub fn register_checkpoint_material_version(
        &mut self,
        root: &Path,
        version: &CheckpointMaterialVersion,
    ) -> Result<(), JournalError> {
        version.validate()?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        bound_root(&tx, root)?;
        ensure(&tx)?;
        for dependency in version.dependencies() {
            if dependency_retired(&tx, dependency)? {
                return Err(JournalError::Conflict);
            }
        }
        let identity = serde_json::to_vec(&version.key)?;
        let bytes = serde_json::to_vec(version)?;
        if identity.len() > 512 || bytes.len() > 2048 {
            return Err(JournalError::MaintenanceCapacity);
        }
        if let Some((mut old, retired)) = load(&tx, &version.key)? {
            if retired || !version.verified_readers.starts_with(&old.verified_readers) {
                return Err(JournalError::Conflict);
            }
            old.verified_readers.clone_from(&version.verified_readers);
            if &old != version {
                return Err(JournalError::Conflict);
            }
            tx.execute(
                "UPDATE host_checkpoint_material_version SET version=?2 WHERE identity=?1",
                params![identity, bytes],
            )?;
        } else {
            let count: i64 = tx.query_row(
                "SELECT count(*) FROM host_checkpoint_material_version",
                [],
                |r| r.get(0),
            )?;
            if count >= VERSION_LIMIT {
                return Err(JournalError::MaintenanceCapacity);
            }
            tx.execute(
                "INSERT INTO host_checkpoint_material_version(identity,version) VALUES(?1,?2)",
                params![identity, bytes],
            )?;
        }
        tx.commit()
    }

    /// Permanently close a version after every original save using it has settled.
    ///
    /// An unresolved historical plan blocks retirement because its dependencies are unknown.
    ///
    /// # Errors
    /// Refuses unknown versions, live saves, and missing legacy provenance.
    pub fn retire_checkpoint_material_version(
        &mut self,
        root: &Path,
        key: &CheckpointMaterialVersionKey,
    ) -> Result<(), JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let limits = bound_root(&tx, root)?;
        if !exists(&tx)? {
            return Err(JournalError::UnsupportedInput);
        }
        match load(&tx, key)? {
            Some((_, true)) => return Ok(()),
            Some((_, false)) => {}
            None => return Err(JournalError::UnsupportedInput),
        }
        if capture_may_use(&tx, key)? || live_plan_uses(&tx, limits.max_checkpoints, Some(key))? {
            return Err(JournalError::Conflict);
        }
        tx.execute(
            "UPDATE host_checkpoint_material_version SET retired=1 WHERE identity=?1",
            [serde_json::to_vec(key)?],
        )?;
        tx.commit()
    }

    /// Permanently close an exact dependency before the provisioner removes it.
    /// A later registration cannot reacquire a dependency whose cutoff is durable.
    ///
    /// # Errors
    /// Refuses unknown dependencies, live versions and unresolved historical plans.
    pub fn claim_checkpoint_material_dependency_retirement(
        &mut self,
        root: &Path,
        dependency: &ContentDigest,
    ) -> Result<(), JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let limits = bound_root(&tx, root)?;
        if !strict(&tx)? {
            return Err(JournalError::UnsupportedInput);
        }
        ensure(&tx)?;
        live_plan_uses(&tx, limits.max_checkpoints, None)?;
        if dependency_retired(&tx, dependency)? {
            return Ok(());
        }
        {
            let mut query = tx.prepare(
                "SELECT identity,version,retired FROM host_checkpoint_material_version LIMIT 257",
            )?;
            let mut rows = query.query([])?;
            let mut known = false;
            let mut count = 0;
            while let Some(row) = rows.next()? {
                count += 1;
                if count > VERSION_LIMIT {
                    return Err(JournalError::CorruptStore);
                }
                let identity: Vec<u8> = row.get(0)?;
                let bytes: Vec<u8> = row.get(1)?;
                let retired: bool = row.get(2)?;
                if stored_version(&identity, &bytes)?
                    .dependencies()
                    .any(|item| item == dependency)
                {
                    if !retired {
                        return Err(JournalError::Conflict);
                    }
                    known = true;
                }
            }
            if !known {
                return Err(JournalError::UnsupportedInput);
            }
        }
        tx.execute(
            "INSERT INTO host_checkpoint_material_retired_dependency(digest) VALUES(?1)",
            [dependency.as_bytes()],
        )?;
        tx.commit()
    }
}
