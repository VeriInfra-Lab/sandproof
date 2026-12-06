//! Original restore/fork preparation claims in the host `SQLite` authority.
use super::{CheckpointMaterialWork, ControllerJournal, WorldTransaction, bound_root, ownership};
use crate::{
    JournalError,
    application::{HostBranchParent, branching::BranchAccessSelector},
    capture::SourceProcessIdentity,
};
use rusqlite::{Connection, OptionalExtension, params};
use sandproof_protocol::checkpoint::{TargetId, restore::RestoreRouteIdentity};
use sandproof_protocol::{ResourceId, SandboxId, lifecycle::ContentDigest};
use serde::Serialize;
use std::{collections::HashSet, num::NonZeroU64, path::Path};

const TABLE: &str = "host_checkpoint_preparation";
const SQL: &str = "CREATE TABLE host_checkpoint_preparation (
    operation BLOB PRIMARY KEY NOT NULL REFERENCES host_checkpoint_material_reader(operation),
    binding BLOB NOT NULL CHECK(length(binding)<=16384),
    evidence BLOB NOT NULL CHECK(length(evidence) BETWEEN 32 AND 2048 AND length(evidence)%32=0)
)";

const REGISTRATION_TABLE: &str = "host_checkpoint_preparation_format";
const REGISTRATION_SQL: &str = "CREATE TABLE host_checkpoint_preparation_format (
    id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER NOT NULL CHECK(version=1)
)";
const DISPATCH_TABLE: &str = "host_checkpoint_preparation_dispatch";
const DISPATCH_SQL: &str = "CREATE TABLE host_checkpoint_preparation_dispatch (
    operation BLOB PRIMARY KEY NOT NULL REFERENCES host_checkpoint_preparation(operation),
    sent BLOB NOT NULL CHECK(length(sent) BETWEEN 1 AND 64)
)";

const ROLLBACK_TABLE: &str = "host_checkpoint_restore_rollback";
const ROLLBACK_SQL: &str = "CREATE TABLE host_checkpoint_restore_rollback (
    operation BLOB PRIMARY KEY NOT NULL REFERENCES host_checkpoint_preparation(operation) ON DELETE CASCADE,
    evidence BLOB NOT NULL CHECK(length(evidence)=32),
    issued INTEGER NOT NULL DEFAULT 0 CHECK(issued BETWEEN 0 AND 2)
)";

/// The authenticated domain entry that owns the original private plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckpointPreparationDomain {
    Fork,
    Restore,
}

/// A protected dispatcher projects the original accepted work, its complete
/// immutable allocation and the exact ordered private guest plans into this binding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CheckpointPreparation {
    // The existing private plan digest already binds the guest plan kind.
    // Keep the original serialized row identical across the upgrade.
    #[serde(skip)]
    pub domain: CheckpointPreparationDomain,
    /// Branch identity from the accepted Restore, when C is a derived branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restore_branch: Option<SandboxId>,
    /// A previously selected and retired branch is identified by its exact installed route.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_route: Option<RestoreRouteIdentity>,
    pub reader: CheckpointMaterialWork,
    /// Digest of the immutable accepted key, inputs and allocation before dispatch.
    pub original_prepare: ContentDigest,
    pub runtime_id: ResourceId,
    pub runtime_generation: NonZeroU64,
    /// One exact private guest plan digest per ordinal in the original allocation.
    pub candidate_plans: Vec<ContentDigest>,
}

/// Empty slots retain unknown responsibility. Only a complete ordered set can
/// supply aggregate Prepared evidence to the original center operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckpointPreparationStatus {
    Absent,
    Unknown(Vec<Option<ContentDigest>>),
    Prepared(Vec<ContentDigest>),
    RestoreRefused(ContentDigest),
}

#[derive(Serialize)]
pub(crate) struct RestoreBranchScope {
    pub(crate) selector: BranchAccessSelector,
    pub(crate) port: u16,
}

pub(crate) struct PreparationBinding<'a> {
    pub(crate) branch: Option<&'a RestoreBranchScope>,
    pub(crate) original: &'a CheckpointPreparation,
    pub(crate) carrier: &'a HostBranchParent,
    pub(crate) process: &'a SourceProcessIdentity,
}

fn present(digest: &ContentDigest) -> bool {
    *digest.as_bytes() != [0; 32]
}

impl PreparationBinding<'_> {
    pub(super) fn key_and_bytes(&self) -> Result<(Vec<u8>, Vec<u8>), JournalError> {
        let work = self.original;
        let plans = &work.candidate_plans;
        if self.branch.map(|branch| &branch.selector.branch) != work.restore_branch.as_ref()
            || (self.branch.is_some() && work.domain != CheckpointPreparationDomain::Restore)
            || work.source_route.as_ref().is_some_and(|route| {
                self.branch.is_none_or(|scope| {
                    route.execution.target
                        != (TargetId::Branch {
                            branch: scope.selector.branch.clone(),
                        })
                        || route.port.get() != scope.port
                        || !route.matches_branch_source(&route.execution, &work.reader.operation)
                        || work
                            .reader
                            .destination
                            .as_ref()
                            .is_none_or(|parent| !route.matches_parent(parent))
                })
            })
            || !present(&work.original_prepare)
            || !(1..=usize::from(crate::application::branching::MAX_HOT_FANOUT_BRANCHES))
                .contains(&plans.len())
            || !plans.iter().all(present)
            || plans
                .iter()
                .map(ContentDigest::as_bytes)
                .collect::<HashSet<_>>()
                .len()
                != plans.len()
        {
            return Err(JournalError::Conflict);
        }
        Ok((
            serde_json::to_vec(&work.reader.operation)?,
            match self.branch {
                Some(branch) => serde_json::to_vec(&(work, self.carrier, self.process, branch))?,
                None => serde_json::to_vec(&(work, self.carrier, self.process))?,
            },
        ))
    }
}

pub(super) fn has_schema(
    connection: &Connection,
    name: &str,
    expected: &str,
) -> Result<bool, JournalError> {
    let registered: Option<String> = connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name=?1",
            [name],
            |row| row.get(0),
        )
        .optional()?;
    match registered.as_deref() {
        Some(sql) if sql == expected => Ok(true),
        Some(_) => Err(JournalError::CorruptStore),
        None => Ok(false),
    }
}

fn registration(connection: &Connection) -> Result<bool, JournalError> {
    if !has_schema(connection, REGISTRATION_TABLE, REGISTRATION_SQL)? {
        return Ok(false);
    }
    let version: Option<i64> = connection
        .query_row(
            "SELECT version FROM host_checkpoint_preparation_format WHERE id=1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if version != Some(1) || !has_schema(connection, TABLE, SQL)? {
        return Err(JournalError::CorruptStore);
    }
    Ok(true)
}

// Called only with the exact original material schema and root pinned by the
// same writer transaction. Older, unknown schemas are rejected before here.
pub(super) fn install(tx: &WorldTransaction<'_>) -> Result<bool, JournalError> {
    let dispatch_installed = has_schema(tx, DISPATCH_TABLE, DISPATCH_SQL)?;
    let rollback_installed = has_schema(tx, ROLLBACK_TABLE, ROLLBACK_SQL)?;
    if registration(tx)? {
        if !dispatch_installed {
            tx.execute_batch(DISPATCH_SQL)?;
        }
        if !rollback_installed {
            tx.execute_batch(ROLLBACK_SQL)?;
        }
        return Ok(!dispatch_installed || !rollback_installed);
    }
    if !has_schema(tx, TABLE, SQL)? {
        tx.execute_batch(SQL)?;
    }
    tx.execute_batch(REGISTRATION_SQL)?;
    tx.execute(
        "INSERT INTO host_checkpoint_preparation_format VALUES(1,1)",
        [],
    )?;
    if !dispatch_installed {
        tx.execute_batch(DISPATCH_SQL)?;
    }
    if !rollback_installed {
        tx.execute_batch(ROLLBACK_SQL)?;
    }
    Ok(true)
}

fn require_schema(connection: &Connection) -> Result<(), JournalError> {
    if registration(connection)? {
        Ok(())
    } else {
        Err(JournalError::UnsupportedStore)
    }
}

fn load(
    connection: &Connection,
    operation: &[u8],
    binding: &[u8],
    count: usize,
) -> Result<Option<Vec<u8>>, JournalError> {
    require_schema(connection)?;
    let row: Option<(Vec<u8>, Vec<u8>)> = connection
        .query_row(
            "SELECT binding,evidence FROM host_checkpoint_preparation WHERE operation=?1",
            [operation],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match row {
        Some((original, evidence)) if original == binding && evidence.len() == count * 32 => {
            Ok(Some(evidence))
        }
        Some((original, _)) if original == binding => Err(JournalError::CorruptStore),
        Some(_) => Err(JournalError::Conflict),
        None => Ok(None),
    }
}

pub(super) fn undispatched(
    connection: &Connection,
    binding: &PreparationBinding<'_>,
) -> Result<bool, JournalError> {
    let (operation, original) = binding.key_and_bytes()?;
    let count = binding.original.candidate_plans.len();
    if binding.original.domain != CheckpointPreparationDomain::Fork
        || load(connection, &operation, &original, count)?
            .is_none_or(|bytes| bytes.iter().any(|byte| *byte != 0))
    {
        return Ok(false);
    }
    let sent: Option<Vec<u8>> = connection
        .query_row(
            "SELECT sent FROM host_checkpoint_preparation_dispatch WHERE operation=?1",
            [&operation],
            |row| row.get(0),
        )
        .optional()?;
    match sent {
        Some(sent) if sent.len() != count || sent.iter().any(|flag| *flag > 1) => {
            Err(JournalError::CorruptStore)
        }
        Some(sent) => Ok(sent.iter().all(|flag| *flag == 0)),
        None => Ok(false),
    }
}

pub(super) fn rollback(
    connection: &Connection,
    operation: &[u8],
) -> Result<Option<(ContentDigest, u8)>, JournalError> {
    if !has_schema(connection, ROLLBACK_TABLE, ROLLBACK_SQL)? {
        return Ok(None);
    }
    let row: Option<(Vec<u8>, u8)> = connection
        .query_row(
            "SELECT evidence,issued FROM host_checkpoint_restore_rollback WHERE operation=?1",
            [operation],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    row.map(|(digest, issued)| {
        let digest =
            ContentDigest::from_sha256(digest.try_into().map_err(|_| JournalError::CorruptStore)?);
        if !present(&digest) || issued > 2 {
            return Err(JournalError::CorruptStore);
        }
        Ok((digest, issued))
    })
    .transpose()
}

fn decode(bytes: &[u8]) -> CheckpointPreparationStatus {
    let evidence: Vec<_> = bytes
        .chunks_exact(32)
        .map(|slot| {
            let bytes: [u8; 32] = slot.try_into().expect("fixed width");
            (bytes != [0; 32]).then(|| ContentDigest::from_sha256(bytes))
        })
        .collect();
    match evidence.iter().copied().collect::<Option<Vec<_>>>() {
        Some(complete) => CheckpointPreparationStatus::Prepared(complete),
        None => CheckpointPreparationStatus::Unknown(evidence),
    }
}

impl ControllerJournal {
    pub(crate) fn checkpoint_preparation(
        &self,
        root: &Path,
        binding: &PreparationBinding<'_>,
    ) -> Result<CheckpointPreparationStatus, JournalError> {
        let connection = &self.journal.connection;
        self.committed_world.ensure_ready(connection)?;
        bound_root(connection, root)?;
        let (operation, original) = binding.key_and_bytes()?;
        let evidence = load(
            connection,
            &operation,
            &original,
            binding.original.candidate_plans.len(),
        )?;
        if let Some((failure, _)) = rollback(connection, &operation)? {
            if binding.original.domain != CheckpointPreparationDomain::Restore
                || evidence
                    .as_ref()
                    .is_none_or(|bytes| bytes.as_slice() != [0; 32])
            {
                return Err(JournalError::CorruptStore);
            }
            return Ok(CheckpointPreparationStatus::RestoreRefused(failure));
        }
        Ok(evidence
            .as_deref()
            .map_or(CheckpointPreparationStatus::Absent, decode))
    }

    pub(crate) fn claim_checkpoint_preparation(
        &mut self,
        root: &Path,
        binding: &PreparationBinding<'_>,
        readers: Option<&[ContentDigest]>,
    ) -> Result<(), JournalError> {
        let (operation, original) = binding.key_and_bytes()?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        require_schema(&tx)?;
        let restore = binding.original.domain == CheckpointPreparationDomain::Restore;
        if restore && !super::restore_fence::matches_bound_reader(&tx, &operation, &original)? {
            return Err(JournalError::Conflict);
        }
        // Atomic with the claim. An uncertain commit never grants dispatch.
        let (_, _, inserted, _) =
            ownership::pin_reader(&tx, root, &binding.original.reader, readers)?;
        if inserted == restore {
            return Err(JournalError::Conflict);
        }
        tx.execute(
            "INSERT INTO host_checkpoint_preparation(operation,binding,evidence) VALUES(?1,?2,?3)",
            params![
                operation,
                original,
                vec![0_u8; binding.original.candidate_plans.len() * 32]
            ],
        )?;
        tx.execute(
            "INSERT INTO host_checkpoint_preparation_dispatch(operation,sent) VALUES(?1,?2)",
            params![
                operation,
                vec![0_u8; binding.original.candidate_plans.len()]
            ],
        )?;
        tx.commit()
    }

    // The adapter calls this only after seeing the exact guest import ACK or
    // a positive read-back. Commit before giving permission to write Prepare.
    // An older claim has no dispatch row and can only be observed.
    pub(crate) fn permit_checkpoint_prepare(
        &mut self,
        binding: &PreparationBinding<'_>,
        ordinal: usize,
        plan: &ContentDigest,
    ) -> Result<bool, JournalError> {
        let count = binding.original.candidate_plans.len();
        let (operation, original) = binding.key_and_bytes()?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let evidence = load(&tx, &operation, &original, count)?.ok_or(JournalError::Conflict)?;
        if rollback(&tx, &operation)?.is_some()
            || (binding.original.domain == CheckpointPreparationDomain::Fork
                && super::corruption::recorded(&tx, &operation)?)
        {
            return Err(JournalError::Conflict);
        }
        let start = ordinal.checked_mul(32).ok_or(JournalError::Conflict)?;
        if binding.original.candidate_plans.get(ordinal) != Some(plan)
            || ownership::reader(&tx, &binding.original.reader)?
                .is_none_or(|(finished, _)| finished)
        {
            return Err(JournalError::Conflict);
        }
        if binding.original.domain == CheckpointPreparationDomain::Restore
            && !super::restore_fence::matches_bound_reader(&tx, &operation, &original)?
        {
            return Err(JournalError::Conflict);
        }
        let sent: Option<Vec<u8>> = tx
            .query_row(
                "SELECT sent FROM host_checkpoint_preparation_dispatch WHERE operation=?1",
                [&operation],
                |row| row.get(0),
            )
            .optional()?;
        let Some(mut sent) = sent else {
            return Ok(false);
        };
        if sent.len() != count || sent.iter().any(|flag| *flag > 1) {
            return Err(JournalError::CorruptStore);
        }
        if sent[ordinal] == 1 || evidence[start..start + 32] != [0; 32] {
            return Ok(false);
        }
        sent[ordinal] = 1;
        tx.execute(
            "UPDATE host_checkpoint_preparation_dispatch SET sent=?2 WHERE operation=?1",
            params![operation, sent],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn record_checkpoint_restore_refusal(
        &mut self,
        binding: &PreparationBinding<'_>,
        evidence: ContentDigest,
    ) -> Result<CheckpointPreparationStatus, JournalError> {
        let (operation, exact) = binding.key_and_bytes()?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        if binding.original.domain != CheckpointPreparationDomain::Restore
            || !present(&evidence)
            || super::fenced_exit::dispatched_at_retirement(&tx, &operation)?.is_some()
            || load(&tx, &operation, &exact, 1)?.as_deref() != Some(&[0; 32])
            || !super::restore_fence::matches_bound_reader(&tx, &operation, &exact)?
            || ownership::reader(&tx, &binding.original.reader)?
                .is_none_or(|(finished, _)| finished)
        {
            return Err(JournalError::Conflict);
        }
        let sent: Vec<u8> = tx.query_row(
            "SELECT sent FROM host_checkpoint_preparation_dispatch WHERE operation=?1",
            [&operation],
            |row| row.get(0),
        )?;
        if sent.as_slice() != [1] {
            return Err(JournalError::Conflict);
        }
        match rollback(&tx, &operation)? {
            Some((original, _)) if original == evidence => {}
            Some(_) => return Err(JournalError::ConflictingReceipt),
            None => {
                tx.execute("INSERT INTO host_checkpoint_restore_rollback(operation,evidence) VALUES (?1,?2)",
                    params![operation, evidence.as_bytes()])?;
                tx.commit()?;
            }
        }
        Ok(CheckpointPreparationStatus::RestoreRefused(evidence))
    }

    // A retry can observe a previously issued guest action. A failed or
    // uncertain SQLite commit supplies no permission to send it.
    pub(crate) fn permit_checkpoint_restore_rollback(
        &mut self,
        binding: &PreparationBinding<'_>,
        evidence: ContentDigest,
        step: u8,
    ) -> Result<bool, JournalError> {
        let (operation, exact) = binding.key_and_bytes()?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        if binding.original.domain != CheckpointPreparationDomain::Restore
            || load(&tx, &operation, &exact, 1)?.is_none()
            || super::restore_sdk::has_assignment(&tx, &operation)?
        {
            return Err(JournalError::Conflict);
        }
        let (original, issued) = rollback(&tx, &operation)?.ok_or(JournalError::Conflict)?;
        if original != evidence {
            return Err(JournalError::ConflictingReceipt);
        }
        // Only the dispatcher for step 2 can prove continue via 770. The
        // following route observation never obtains a guest write permit.
        if step == 3 {
            if issued != 2 {
                return Err(JournalError::Conflict);
            }
            return Ok(false);
        }
        if issued >= step {
            return Ok(false);
        }
        if issued + 1 != step
            || !super::restore_fence::matches_bound_reader(&tx, &operation, &exact)?
        {
            return Err(JournalError::Conflict);
        }
        tx.execute(
            "UPDATE host_checkpoint_restore_rollback SET issued=?2 WHERE operation=?1",
            params![operation, step],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn require_checkpoint_preparation_reader(
        &self,
        work: &CheckpointMaterialWork,
        readers: Option<&[ContentDigest]>,
    ) -> Result<(), JournalError> {
        match ownership::reader(&self.journal.connection, work)? {
            Some((false, None)) => Ok(()),
            Some((false, Some(runtime)))
                if readers.is_some_and(|readers| readers.contains(&runtime)) =>
            {
                Ok(())
            }
            _ => Err(JournalError::Conflict),
        }
    }

    pub(crate) fn record_checkpoint_preparation(
        &mut self,
        binding: &PreparationBinding<'_>,
        observed: Vec<Option<ContentDigest>>,
    ) -> Result<CheckpointPreparationStatus, JournalError> {
        let count = binding.original.candidate_plans.len();
        if observed.len() != count || !observed.iter().flatten().all(present) {
            return Err(JournalError::InvalidHostEvidence);
        }
        let (operation, original) = binding.key_and_bytes()?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let evidence = load(&tx, &operation, &original, count)?.ok_or(JournalError::Conflict)?;
        if ownership::reader(&tx, &binding.original.reader)?.is_none_or(|(finished, _)| finished)
            || rollback(&tx, &operation)?.is_some()
            || super::fenced_exit::dispatched_at_retirement(&tx, &operation)?.is_some()
            || (binding.original.domain == CheckpointPreparationDomain::Fork
                && super::corruption::recorded(&tx, &operation)?)
        {
            return Err(JournalError::Conflict);
        }
        let updated = merge_evidence(&evidence, observed)?;
        if evidence != updated {
            tx.execute(
                "UPDATE host_checkpoint_preparation SET evidence=?2 WHERE operation=?1",
                params![operation, updated],
            )?;
            tx.commit()?;
        }
        Ok(decode(&updated))
    }
}

fn merge_evidence(
    evidence: &[u8],
    observed: Vec<Option<ContentDigest>>,
) -> Result<Vec<u8>, JournalError> {
    let mut updated = evidence.to_vec();
    for (slot, digest) in updated.chunks_exact_mut(32).zip(observed) {
        if let Some(digest) = digest {
            if *slot != [0; 32] && slot != digest.as_bytes() {
                return Err(JournalError::InvalidHostEvidence);
            }
            slot.copy_from_slice(digest.as_bytes());
        }
    }
    Ok(updated)
}
