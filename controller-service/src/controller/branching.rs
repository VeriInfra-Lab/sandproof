//! Native training batch ownership. The guest sees only the original host plan.
use super::{
    ControllerJournal,
    checkpoint_material::{
        branch_ingress_closed, restore_sdk_port_held, selected_branch_for_roster,
    },
    transaction::WorldTransaction,
};
use crate::application::branching::{
    BranchAccessIdentity, BranchAccessSelector, BranchBatchIdentity, BranchRelayPort,
    BranchResumePermit, BranchSnapshot, BranchSnapshotMember, BranchTarget, valid_ready_targets,
};
use crate::{InternalLocalBinding, JournalError};
use rusqlite::{Connection, OptionalExtension, params};
use sandbox_controller_core as core;
use sandproof_protocol::{
    SandboxId,
    checkpoint::{TargetId, restore::RestoreRouteIdentity},
    internal::NodeIdentity,
    lifecycle::{
        AcceptedLifecycleIntent, AuthenticatedCenterContext, ContentDigest, IncarnationId,
        LifecycleAccessIdentity, LifecycleOperation, OperationBinding, OperationKey,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fmt::Write as _, num::NonZeroU16};

const RECORD_LIMIT: usize = 65_536;
const MAX_BATCH_RECORDS: u16 = 1024;
const CONFIG_SQL: &str = "CREATE TABLE controller_host_branch_config (id INTEGER PRIMARY KEY CHECK(id=1),max_batches INTEGER NOT NULL,max_branches_per_vm INTEGER NOT NULL)";
const RECORD_SQL: &str = "CREATE TABLE controller_host_branch_batches (operation BLOB PRIMARY KEY NOT NULL CHECK(length(operation)=32),parent BLOB NOT NULL CHECK(length(parent)=32),execution BLOB NOT NULL CHECK(length(execution)=32),record BLOB NOT NULL CHECK(length(record)<=65536),sha256 BLOB NOT NULL CHECK(length(sha256)=32))";
const PARENT_INDEX_SQL: &str =
    "CREATE INDEX controller_host_branch_parent ON controller_host_branch_batches (parent)";
const EXECUTION_INDEX_SQL: &str =
    "CREATE INDEX controller_host_branch_execution ON controller_host_branch_batches (execution)";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostBranchLimits {
    pub max_batches: u16,
    pub max_branches_per_vm: u16,
}

impl HostBranchLimits {
    #[must_use]
    pub fn is_valid(self) -> bool {
        (1..=MAX_BATCH_RECORDS).contains(&self.max_batches)
            && (1..=crate::application::branching::MAX_HOT_FANOUT_BRANCHES)
                .contains(&self.max_branches_per_vm)
    }
}

/// The native execution is independently resolved from the authenticated
/// lifecycle key. Numeric IDs are never supplied by the center.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostBranchParent {
    node: NodeIdentity,
    sandbox: core::SandboxId,
    owner: core::TenantId,
    vm: core::VmId,
    generation: core::Generation,
}

impl HostBranchParent {
    pub(crate) const fn node(&self) -> &NodeIdentity {
        &self.node
    }

    #[must_use]
    pub const fn sandbox(&self) -> core::SandboxId {
        self.sandbox
    }

    pub(crate) const fn owner(&self) -> core::TenantId {
        self.owner
    }

    #[must_use]
    pub const fn vm(&self) -> core::VmId {
        self.vm
    }

    #[must_use]
    pub const fn generation(&self) -> core::Generation {
        self.generation
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostBranchBatchKey {
    pub operation: OperationKey,
    pub batch: BranchBatchIdentity,
}

impl HostBranchBatchKey {
    fn matches_parent(&self, parent: &LifecycleAccessIdentity) -> bool {
        self.batch.parent == parent.session
            && self.batch.incarnation == parent.incarnation
            && self.operation.owner == parent.operation.owner
            && self.operation.deployment == parent.operation.deployment
            && self.operation != parent.operation
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostBranchBatchPhase {
    Pending,
    Ready,
    Closing,
    ParentExited { source: ContentDigest },
    Released,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum BranchPhase {
    Active,
    Closing,
    Released,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BranchCredential {
    token: String,
    phase: BranchPhase,
    // A Resume installation moves the selected listener, while the original
    // Fork plan still names the same logical slot at its original port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    migrated_route: Option<RestoreRouteIdentity>,
}

impl BranchCredential {
    fn current_port(&self, target: &BranchTarget) -> NonZeroU16 {
        self.migrated_route
            .as_ref()
            .map_or(target.port, |route| route.port)
    }

    fn current_generation(&self) -> u64 {
        self.migrated_route
            .as_ref()
            .map_or(1, |route| route.execution.generation.get())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchRecord {
    key: HostBranchBatchKey,
    parent: HostBranchParent,
    targets: Vec<BranchTarget>,
    credentials: Vec<BranchCredential>,
    phase: HostBranchBatchPhase,
}

/// Only trusted host-to-guest startup and authorization use these credentials.
/// There is no Debug or wire serialization of this view.
pub struct HostGuestBranch {
    target: BranchTarget,
    token: String,
}
impl HostGuestBranch {
    #[must_use]
    pub const fn target(&self) -> &BranchTarget {
        &self.target
    }
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }
}

/// Exact current ready plan observation; it must be rechecked under native
/// management before a data relay launches.
pub struct HostBranchRoute {
    parent: HostBranchParent,
    port: BranchRelayPort,
    token: String,
    migrated: Option<Box<RestoreRouteIdentity>>,
}

impl HostBranchRoute {
    pub(crate) fn migrated(&self) -> Option<&RestoreRouteIdentity> {
        self.migrated.as_deref()
    }

    #[must_use]
    pub const fn parent(&self) -> &HostBranchParent {
        &self.parent
    }

    #[must_use]
    pub const fn port(&self) -> BranchRelayPort {
        self.port
    }

    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }
}

#[derive(Clone, Copy)]
pub enum HostBranchClose<'a> {
    /// Fence the batch or one branch before any physical cleanup.
    Begin(Option<&'a SandboxId>),
    /// Called by the trusted host after all original effects have drained.
    ConfirmGone(Option<&'a SandboxId>),
}

impl BatchRecord {
    fn valid(&self, limits: HostBranchLimits) -> bool {
        let mut ports = HashSet::new();
        self.targets.len() == self.credentials.len()
            && valid_targets(&self.targets, limits)
            && self
                .targets
                .iter()
                .zip(&self.credentials)
                .all(|(target, entry)| {
                    valid_token(&entry.token)
                        && entry.migrated_route.as_ref().is_none_or(|route| {
                            route.operation != self.key.operation
                                && route.operation.owner == self.key.operation.owner
                                && route.operation.deployment == self.key.operation.deployment
                                && route.execution.session == self.key.batch.parent
                                && route.execution.incarnation == self.key.batch.incarnation
                                && route.execution.generation.get() > 1
                                && route.execution.target
                                    == (TargetId::Branch {
                                        branch: target.sandbox.clone(),
                                    })
                                && BranchRelayPort::new(route.port.get()).is_some()
                                && route.listener.as_bytes() != &[0; 32]
                        })
                        && (entry.phase == BranchPhase::Released
                            || ports.insert(entry.current_port(target)))
                })
            && match self.phase {
                HostBranchBatchPhase::Pending => self
                    .credentials
                    .iter()
                    .all(|entry| entry.phase == BranchPhase::Active),
                HostBranchBatchPhase::Ready => self.holds_any(),
                HostBranchBatchPhase::ParentExited { source } => {
                    self.holds_any() && *source.as_bytes() != [0; 32]
                }
                HostBranchBatchPhase::Closing => {
                    self.holds_any()
                        && self
                            .credentials
                            .iter()
                            .all(|entry| entry.phase != BranchPhase::Active)
                }
                HostBranchBatchPhase::Released => !self.holds_any(),
            }
    }

    fn holds_any(&self) -> bool {
        self.credentials
            .iter()
            .any(|entry| entry.phase != BranchPhase::Released)
    }

    fn require_key(
        &self,
        key: &HostBranchBatchKey,
        parent: &HostBranchParent,
    ) -> Result<(), JournalError> {
        if &self.key != key || &self.parent != parent {
            return Err(JournalError::Conflict);
        }
        Ok(())
    }

    fn branch_index(&self, branch: &SandboxId) -> Result<usize, JournalError> {
        self.targets
            .iter()
            .position(|target| &target.sandbox == branch)
            .ok_or(JournalError::Conflict)
    }

    fn close(&mut self, close: HostBranchClose<'_>) -> Result<(), JournalError> {
        if matches!(self.phase, HostBranchBatchPhase::ParentExited { .. }) {
            return Err(JournalError::Conflict);
        }
        match close {
            HostBranchClose::Begin(None) => {
                if self.phase != HostBranchBatchPhase::Released {
                    self.phase = HostBranchBatchPhase::Closing;
                    for entry in &mut self.credentials {
                        if entry.phase == BranchPhase::Active {
                            entry.phase = BranchPhase::Closing;
                        }
                    }
                }
            }
            HostBranchClose::ConfirmGone(None) => {
                if self.phase == HostBranchBatchPhase::Released {
                    return Ok(());
                }
                if self.phase != HostBranchBatchPhase::Closing {
                    return Err(JournalError::Conflict);
                }
                for entry in &mut self.credentials {
                    entry.phase = BranchPhase::Released;
                }
                self.phase = HostBranchBatchPhase::Released;
            }
            HostBranchClose::Begin(Some(branch)) | HostBranchClose::ConfirmGone(Some(branch)) => {
                // A partially created batch must clean up as one original
                // batch before any port can become reusable.
                if self.phase == HostBranchBatchPhase::Pending {
                    return Err(JournalError::Conflict);
                }
                let index = self.branch_index(branch)?;
                let entry = &mut self.credentials[index];
                if matches!(close, HostBranchClose::ConfirmGone(_)) {
                    if entry.phase == BranchPhase::Active {
                        return Err(JournalError::Conflict);
                    }
                    entry.phase = BranchPhase::Released;
                    if !self.holds_any() {
                        self.phase = HostBranchBatchPhase::Released;
                    }
                } else if entry.phase == BranchPhase::Active {
                    entry.phase = BranchPhase::Closing;
                }
            }
        }
        Ok(())
    }
}

fn valid_targets(targets: &[BranchTarget], limits: HostBranchLimits) -> bool {
    let count = u16::try_from(targets.len()).ok().and_then(NonZeroU16::new);
    targets.len() <= usize::from(limits.max_branches_per_vm)
        && count.is_some_and(|count| valid_ready_targets(targets, targets, count))
        && targets
            .iter()
            .all(|target| BranchRelayPort::new(target.port.get()).is_some())
}

fn valid_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|value| value.is_ascii_digit() || (b'a'..=b'f').contains(&value))
}

pub(super) fn mint_token() -> Result<String, JournalError> {
    let mut random = [0_u8; 32];
    getrandom::fill(&mut random).map_err(|_| JournalError::OperationFailed)?;
    let mut secret = String::with_capacity(64);
    for byte in random {
        write!(secret, "{byte:02x}").expect("writing to String cannot fail");
    }
    Ok(secret)
}

fn digest(value: &impl Serialize) -> Result<[u8; 32], JournalError> {
    Ok(Sha256::digest(serde_json::to_vec(value)?).into())
}

fn read_limits(connection: &Connection) -> Result<Option<HostBranchLimits>, JournalError> {
    let schemas = [
        ("controller_host_branch_config", CONFIG_SQL),
        ("controller_host_branch_batches", RECORD_SQL),
        ("controller_host_branch_parent", PARENT_INDEX_SQL),
        ("controller_host_branch_execution", EXECUTION_INDEX_SQL),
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
    let limits = connection.query_row(
        "SELECT max_batches,max_branches_per_vm FROM controller_host_branch_config WHERE id=1",
        [],
        |row| {
            Ok(HostBranchLimits {
                max_batches: row.get(0)?,
                max_branches_per_vm: row.get(1)?,
            })
        },
    )?;
    if !limits.is_valid() {
        return Err(JournalError::CorruptStore);
    }
    Ok(Some(limits))
}

fn execution_digest(record: &BatchRecord) -> Result<[u8; 32], JournalError> {
    digest(&(
        &record.parent.node,
        &record.key.batch.parent,
        record.key.batch.incarnation,
        &record.key.operation.owner,
    ))
}

type Stored = (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>);

fn load(row: Stored, limits: HostBranchLimits) -> Result<BatchRecord, JournalError> {
    let (key, parent, execution, record, actual_digest) = row;
    if record.len() > RECORD_LIMIT || actual_digest != <[u8; 32]>::from(Sha256::digest(&record)) {
        return Err(JournalError::CorruptStore);
    }
    let decoded: BatchRecord =
        serde_json::from_slice(&record).map_err(|_| JournalError::CorruptStore)?;
    if key != digest(&decoded.key.operation)?
        || parent != digest(&decoded.parent)?
        || execution != execution_digest(&decoded)?
        || !decoded.valid(limits)
    {
        return Err(JournalError::CorruptStore);
    }
    Ok(decoded)
}

fn read_record(
    connection: &Connection,
    operation: &OperationKey,
    limits: HostBranchLimits,
) -> Result<Option<BatchRecord>, JournalError> {
    connection
        .query_row(
            "SELECT operation,parent,execution,record,sha256 FROM controller_host_branch_batches WHERE operation=?1",
            [digest(operation)?.as_slice()],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)),
        )
        .optional()?
        .map(|row| load(row, limits))
        .transpose()
}

fn save(
    connection: &Connection,
    record: &BatchRecord,
    limits: HostBranchLimits,
    new: bool,
) -> Result<(), JournalError> {
    if !record.valid(limits) {
        return Err(JournalError::CorruptStore);
    }
    let bytes = serde_json::to_vec(record)?;
    if bytes.len() > RECORD_LIMIT {
        return Err(JournalError::MaintenanceCapacity);
    }
    let key = digest(&record.key.operation)?;
    let parent = digest(&record.parent)?;
    let execution = execution_digest(record)?;
    let content_digest = <[u8; 32]>::from(Sha256::digest(&bytes));
    let changed = connection.execute(
        if new {
            "INSERT INTO controller_host_branch_batches (operation,parent,execution,record,sha256) VALUES (?1,?2,?3,?4,?5)"
        } else {
            "UPDATE controller_host_branch_batches SET record=?4,sha256=?5 WHERE operation=?1 AND parent=?2 AND execution=?3"
        },
        params![key.as_slice(), parent.as_slice(), execution.as_slice(), bytes, content_digest.as_slice()],
    )?;
    if changed != 1 {
        return Err(JournalError::CorruptStore);
    }
    Ok(())
}

fn branch_records_for_parent(
    connection: &Connection,
    parent: &HostBranchParent,
) -> Result<Vec<BatchRecord>, JournalError> {
    let Some(limits) = read_limits(connection)? else {
        return Ok(Vec::new());
    };
    let parent_digest = digest(parent)?;
    let mut query = connection.prepare(
        "SELECT operation,parent,execution,record,sha256 FROM controller_host_branch_batches WHERE parent=?1 LIMIT ?2",
    )?;
    let rows = query.query_map(
        params![parent_digest.as_slice(), u32::from(limits.max_batches) + 1],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        },
    )?;
    rows.enumerate()
        .map(|(index, row)| {
            let record = load(row?, limits)?;
            if index >= usize::from(limits.max_batches) || &record.parent != parent {
                return Err(JournalError::CorruptStore);
            }
            Ok(record)
        })
        .collect()
}

pub(super) fn host_branch_port_held(
    connection: &Connection,
    parent: &HostBranchParent,
    port: BranchRelayPort,
) -> Result<bool, JournalError> {
    Ok(branch_records_for_parent(connection, parent)?
        .iter()
        .any(|record| {
            record
                .targets
                .iter()
                .zip(&record.credentials)
                .any(|(target, credential)| {
                    credential.phase != BranchPhase::Released
                        && (target.port == port.nonzero()
                            || credential.current_port(target) == port.nonzero())
                })
        }))
}

pub(super) fn install_restored_branches(
    tx: &WorldTransaction<'_>,
    plan: &crate::capture::BranchInstallPlan,
    observed: &crate::capture::BranchInstallEvidence,
    old_vm: core::VmId,
    (sandbox, owner, generation, vm): (
        core::SandboxId,
        core::TenantId,
        core::Generation,
        core::VmId,
    ),
) -> Result<(), JournalError> {
    if plan.targets().next().is_none() {
        return Ok(());
    }
    let limits = read_limits(tx)?.ok_or(JournalError::UnsupportedStore)?;
    let permit = plan.permit();
    let mut batches: Vec<BatchRecord> = Vec::new();
    for target in plan.targets() {
        let member = target.member;
        let i = if let Some(i) = batches
            .iter()
            .position(|row| row.key.operation == member.selector.operation)
        {
            i
        } else {
            batches.push(
                read_record(tx, &member.selector.operation, limits)?
                    .ok_or(JournalError::Conflict)?,
            );
            batches.len() - 1
        };
        let row = &mut batches[i];
        if row.key.batch != member.selector.batch
            || row.parent.node != permit.resume.request.binding.node
            || row.parent.sandbox != sandbox
            || row.parent.owner != owner
            || row.parent.generation.checked_add(1) != Some(generation)
            || row.parent.vm != old_vm
            || row.parent.vm == vm
        {
            return Err(JournalError::Conflict);
        }
        let i = row.branch_index(&member.selector.branch)?;
        if row.targets[i] != member.target {
            return Err(JournalError::Conflict);
        }
        let entry = &mut row.credentials[i];
        if member.restored.is_some()
            && (row.phase != HostBranchBatchPhase::Ready || entry.phase != BranchPhase::Active)
        {
            return Err(JournalError::Conflict);
        }
        let selected_token = check_branch_install_source(tx, &row.parent, member, entry)?;
        if let Some(token) = target.token {
            if row.phase != HostBranchBatchPhase::Ready
                || entry.phase != BranchPhase::Active
                || token == entry.token
                || selected_token.as_deref() == Some(token)
            {
                return Err(JournalError::Conflict);
            }
            let destination = HostBranchParent {
                node: row.parent.node.clone(),
                sandbox,
                owner,
                vm,
                generation,
            };
            let port = BranchRelayPort::new(member.effective_port().get())
                .ok_or(JournalError::Conflict)?;
            if host_branch_port_held(tx, &destination, port)?
                || restore_sdk_port_held(tx, &destination, port)?
            {
                return Err(JournalError::Conflict);
            }
            token.clone_into(&mut entry.token);
            entry.migrated_route = if member.restored.is_some() {
                Some(
                    observed
                        .restored_routes
                        .iter()
                        .find(|route| {
                            member.matches_successor(route, permit.selection.target_incarnation)
                        })
                        .ok_or(JournalError::Conflict)?
                        .clone(),
                )
            } else {
                None
            };
        } else {
            entry.phase = BranchPhase::Released;
        }
    }
    for row in batches {
        settle_restored_batch(tx, row, limits, permit, (generation, vm))?;
    }
    Ok(())
}

fn check_branch_install_source(
    tx: &WorldTransaction<'_>,
    parent: &HostBranchParent,
    member: &BranchSnapshotMember,
    entry: &BranchCredential,
) -> Result<Option<String>, JournalError> {
    let selected = selected_branch_for_roster(
        tx,
        parent,
        &member.selector,
        (
            entry.current_port(&member.target).get(),
            entry.current_generation(),
        ),
    )?;
    let current_route = selected
        .as_ref()
        .map(|selection| &selection.route)
        .or(entry.migrated_route.as_ref());
    if current_route != member.restored.as_ref() {
        return Err(JournalError::Conflict);
    }
    Ok(selected.map(|selection| selection.credential))
}

fn settle_restored_batch(
    tx: &WorldTransaction<'_>,
    mut row: BatchRecord,
    limits: HostBranchLimits,
    permit: &BranchResumePermit,
    (generation, vm): (core::Generation, core::VmId),
) -> Result<(), JournalError> {
    if row
        .targets
        .iter()
        .zip(&row.credentials)
        .any(|(target, entry)| {
            entry.phase != BranchPhase::Released
                && !permit.selection.retained.iter().any(|member| {
                    member.selector.operation == row.key.operation && member.target == *target
                })
        })
    {
        return Err(JournalError::Conflict);
    }
    let old_parent = digest(&row.parent)?;
    let old_execution = execution_digest(&row)?;
    if row.holds_any() {
        row.parent.vm = vm;
        row.parent.generation = generation;
        row.key.batch.incarnation = permit.selection.target_incarnation;
        row.phase = HostBranchBatchPhase::Ready;
    } else {
        row.phase = HostBranchBatchPhase::Released;
    }
    let new_parent = digest(&row.parent)?;
    let new_execution = execution_digest(&row)?;
    if tx.execute(
        "UPDATE controller_host_branch_batches SET parent=?1,execution=?2 WHERE operation=?3 AND parent=?4 AND execution=?5",
        params![new_parent.as_slice(), new_execution.as_slice(), digest(&row.key.operation)?.as_slice(),
            old_parent.as_slice(), old_execution.as_slice()],
    )? != 1 {
        return Err(JournalError::Conflict);
    }
    save(tx, &row, limits, false)
}

pub(super) fn close_restored_members(
    tx: &WorldTransaction<'_>,
    members: &[BranchSnapshotMember],
    node: &NodeIdentity,
    (sandbox, owner, generation, vm): (
        core::SandboxId,
        core::TenantId,
        core::Generation,
        core::VmId,
    ),
    incarnation: IncarnationId,
    confirm: bool,
) -> Result<(), JournalError> {
    if members.is_empty() {
        return Ok(());
    }
    let limits = read_limits(tx)?.ok_or(JournalError::UnsupportedStore)?;
    for member in members {
        let mut row =
            read_record(tx, &member.selector.operation, limits)?.ok_or(JournalError::Conflict)?;
        let mut expected = member.selector.batch.clone();
        expected.incarnation = incarnation;
        let parent = HostBranchParent {
            node: node.clone(),
            sandbox,
            owner,
            vm,
            generation,
        };
        let index = row.branch_index(&member.selector.branch)?;
        if row.parent != parent
            || row.key.batch != expected
            || row.targets[index] != member.target
            || match row.credentials[index].migrated_route.as_ref() {
                Some(route) => !member.matches_successor(route, incarnation),
                None => member.restored.is_some(),
            }
        {
            return Err(JournalError::Conflict);
        }
        let scope = Some(&member.selector.branch);
        row.close(if confirm {
            HostBranchClose::ConfirmGone(scope)
        } else {
            HostBranchClose::Begin(scope)
        })?;
        save(tx, &row, limits, false)?;
    }
    Ok(())
}

fn check_room(
    connection: &Connection,
    parent: &HostBranchParent,
    key: &HostBranchBatchKey,
    targets: &[BranchTarget],
    limits: HostBranchLimits,
) -> Result<(), JournalError> {
    let count: i64 = connection.query_row(
        "SELECT count(*) FROM controller_host_branch_batches",
        [],
        |row| row.get(0),
    )?;
    if count >= i64::from(limits.max_batches) {
        return Err(JournalError::MaintenanceCapacity);
    }
    let mut remaining = usize::from(limits.max_branches_per_vm);
    let mut statement = connection.prepare(
        "SELECT operation,parent,execution,record,sha256 FROM controller_host_branch_batches WHERE parent=?1",
    )?;
    let rows = statement.query_map([digest(parent)?.as_slice()], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        ))
    })?;
    for row in rows {
        let original = load(row?, limits)?;
        if original.parent != *parent {
            return Err(JournalError::CorruptStore);
        }
        if original.key.batch == key.batch
            || matches!(original.phase, HostBranchBatchPhase::ParentExited { .. })
        {
            return Err(JournalError::Conflict);
        }
        for (original, credential) in original.targets.iter().zip(original.credentials.iter()) {
            if targets
                .iter()
                .any(|target| target.sandbox == original.sandbox)
            {
                return Err(JournalError::Conflict);
            }
            if credential.phase != BranchPhase::Released {
                remaining = remaining.checked_sub(1).ok_or(JournalError::CorruptStore)?;
                if targets
                    .iter()
                    .any(|target| target.port == credential.current_port(original))
                {
                    return Err(JournalError::Conflict);
                }
            }
        }
    }
    if targets.len() > remaining {
        return Err(JournalError::MaintenanceCapacity);
    }
    Ok(())
}

// Called only inside the original lifecycle-window close transaction, after
// exact terminal and physical-release checks and before removing the mapping.
pub(super) fn retire_closed_parent(
    tx: &WorldTransaction<'_>,
    local: InternalLocalBinding,
    terminal: &AcceptedLifecycleIntent,
) -> Result<(), JournalError> {
    let Some(limits) = read_limits(tx)? else {
        return Ok(());
    };
    let mut statement = tx.prepare(
        "SELECT operation,parent,execution,record,sha256 FROM controller_host_branch_batches LIMIT ?1",
    )?;
    let rows = statement.query_map([u32::from(limits.max_batches) + 1], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        ))
    })?;
    let binding = &terminal.request.binding;
    let mut retired = Vec::new();
    for (index, row) in rows.enumerate() {
        if index >= usize::from(limits.max_batches) {
            return Err(JournalError::CorruptStore);
        }
        let record = load(row?, limits)?;
        if record.parent.sandbox != local.sandbox {
            continue;
        }
        if record.parent.owner != local.owner
            || record.parent.node != binding.node
            || record.key.batch.parent != binding.session
            || record.key.operation.deployment != binding.key.deployment
            || record.key.operation.owner != binding.key.owner
        {
            return Err(JournalError::CorruptStore);
        }
        retired.push(digest(&record.key.operation)?);
    }
    drop(statement);
    for key in retired {
        if tx.execute(
            "DELETE FROM controller_host_branch_batches WHERE operation=?1",
            [key.as_slice()],
        )? != 1
        {
            return Err(JournalError::CorruptStore);
        }
    }
    Ok(())
}

fn visit_parent_branches(
    connection: &Connection,
    binding: &OperationBinding,
    source_incarnation: IncarnationId,
    mut visit: impl FnMut(BatchRecord) -> Result<(), JournalError>,
) -> Result<(), JournalError> {
    let Some(limits) = read_limits(connection)? else {
        return Ok(());
    };
    let execution = digest(&(
        &binding.node,
        &binding.session,
        source_incarnation,
        &binding.key.owner,
    ))?;
    let mut statement = connection.prepare(
        "SELECT operation,parent,execution,record,sha256 FROM controller_host_branch_batches WHERE execution=?1 LIMIT ?2",
    )?;
    let rows = statement.query_map(
        params![execution.as_slice(), u32::from(limits.max_batches) + 1],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        },
    )?;
    for (index, row) in rows.enumerate() {
        if index >= usize::from(limits.max_batches) {
            return Err(JournalError::CorruptStore);
        }
        let original = load(row?, limits)?;
        if original.parent.node != binding.node
            || original.key.batch.parent != binding.session
            || original.key.batch.incarnation != source_incarnation
            || original.key.operation.owner != binding.key.owner
        {
            return Err(JournalError::CorruptStore);
        }
        visit(original)?;
    }
    Ok(())
}

pub(super) fn check_parent_unload(
    tx: &WorldTransaction<'_>,
    binding: &OperationBinding,
    source_incarnation: IncarnationId,
) -> Result<(), JournalError> {
    visit_parent_branches(tx, binding, source_incarnation, |record| {
        if record.holds_any() {
            return Err(JournalError::Conflict);
        }
        Ok(())
    })
}

pub(super) fn observe_branch_snapshot(
    connection: &Connection,
    unload: &AcceptedLifecycleIntent,
    sandbox: core::SandboxId,
    vm: core::VmId,
    generation: core::Generation,
) -> Result<BranchSnapshot, JournalError> {
    let LifecycleOperation::Unload {
        source_incarnation, ..
    } = unload.request.operation
    else {
        return Err(JournalError::Conflict);
    };
    let mut members = Vec::new();
    visit_parent_branches(
        connection,
        &unload.request.binding,
        source_incarnation,
        |record| {
            if !record.holds_any() {
                return Ok(());
            }
            if record.parent.sandbox != sandbox
                || record.parent.vm != vm
                || record.parent.generation != generation
                || record.phase != HostBranchBatchPhase::Ready
            {
                return Err(JournalError::Conflict);
            }
            for (target, credential) in record.targets.into_iter().zip(record.credentials) {
                match credential.phase {
                    BranchPhase::Released => (),
                    BranchPhase::Closing => return Err(JournalError::Conflict),
                    BranchPhase::Active => {
                        let selector = BranchAccessSelector {
                            batch: record.key.batch.clone(),
                            operation: record.key.operation.clone(),
                            branch: target.sandbox.clone(),
                        };
                        let restored = selected_branch_for_roster(
                            connection,
                            &record.parent,
                            &selector,
                            (
                                credential.current_port(&target).get(),
                                credential.current_generation(),
                            ),
                        )?
                        .map(|selection| selection.route)
                        .or(credential.migrated_route);
                        members.push(BranchSnapshotMember {
                            selector,
                            target,
                            restored,
                        });
                    }
                }
            }
            Ok(())
        },
    )?;
    BranchSnapshot::from_observation(unload, members).ok_or(JournalError::CorruptStore)
}

impl ControllerJournal {
    /// Read the previously registered protected host budget without installing it.
    /// # Errors
    /// Rejects a partial or changed database schema.
    pub fn registered_host_branching(&self) -> Result<Option<HostBranchLimits>, JournalError> {
        read_limits(&self.journal.connection)
    }

    /// Install the bounded, host-only ledger once from trusted configuration.
    /// # Errors
    /// Changed limits or invalid existing SQL identity fail closed.
    pub fn configure_host_branching(
        &mut self,
        limits: HostBranchLimits,
    ) -> Result<(), JournalError> {
        if !limits.is_valid() {
            return Err(JournalError::MaintenanceCapacity);
        }
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        match read_limits(&tx)? {
            Some(original) if original == limits => return Ok(()),
            Some(_) => return Err(JournalError::Conflict),
            None => {}
        }
        tx.execute_batch(&format!(
            "{CONFIG_SQL};{RECORD_SQL};{PARENT_INDEX_SQL};{EXECUTION_INDEX_SQL};"
        ))?;
        tx.execute(
            "INSERT INTO controller_host_branch_config VALUES(1,?1,?2)",
            params![limits.max_batches, limits.max_branches_per_vm],
        )?;
        tx.commit()
    }

    pub(crate) fn current_branch_parent(
        &self,
        identity: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
        now_ms: i64,
    ) -> Result<HostBranchParent, JournalError> {
        if self
            .active_host_epoch
            .as_ref()
            .is_none_or(|original| original.node != identity.node)
        {
            return Err(JournalError::Conflict);
        }
        let InternalLocalBinding { sandbox, owner, .. } =
            self.lifecycle_access_local(identity, context)?;
        let world = self.world()?;
        let record = world
            .sandbox_record(sandbox)
            .ok_or(JournalError::CorruptStore)?;
        self.live_lifetime(&core::Actor::Tenant(owner), sandbox, now_ms)
            .map_err(|error| match error {
                crate::AdmissionError::Journal(error) => error,
                _ => JournalError::Conflict,
            })?;
        Ok(HostBranchParent {
            node: identity.node.clone(),
            sandbox,
            owner,
            vm: record.current_vm.ok_or(JournalError::Conflict)?,
            generation: record.generation,
        })
    }

    pub(crate) fn host_branch_control_parent(
        &self,
        identity: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
        key: &HostBranchBatchKey,
        targets: &[BranchTarget],
        now_ms: i64,
    ) -> Result<(HostBranchParent, Option<HostBranchBatchPhase>), JournalError> {
        let (parent, original) =
            self.host_branch_control_record(identity, context, key, targets, now_ms)?;
        Ok((parent, original.map(|record| record.phase)))
    }

    pub(crate) fn host_branch_effective_targets(
        &self,
        identity: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
        key: &HostBranchBatchKey,
        targets: &[BranchTarget],
        now_ms: i64,
    ) -> Result<Vec<BranchTarget>, JournalError> {
        let (_, original) =
            self.host_branch_control_record(identity, context, key, targets, now_ms)?;
        let original = original.ok_or(JournalError::Conflict)?;
        Ok(original
            .targets
            .into_iter()
            .zip(original.credentials)
            .map(|(mut target, credential)| {
                target.port = credential.current_port(&target);
                target
            })
            .collect())
    }

    pub(crate) fn host_branch_release_recorded(
        &self,
        request: &crate::application::branching::BranchControlRequest,
        context: &AuthenticatedCenterContext,
        key: &HostBranchBatchKey,
        now_ms: i64,
    ) -> Result<bool, JournalError> {
        use crate::application::branching::BranchControlAction;
        let BranchControlAction::Release { branch } = &request.action else {
            return Ok(false);
        };
        let (_, original) = self.host_branch_control_record(
            &request.parent,
            context,
            key,
            &request.targets,
            now_ms,
        )?;
        let Some(original) = original else {
            return Ok(false);
        };
        match branch {
            Some(branch) => {
                Ok(original.credentials[original.branch_index(branch)?].phase
                    == BranchPhase::Released)
            }
            None => Ok(original.phase == HostBranchBatchPhase::Released),
        }
    }

    fn host_branch_control_record(
        &self,
        identity: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
        key: &HostBranchBatchKey,
        targets: &[BranchTarget],
        now_ms: i64,
    ) -> Result<(HostBranchParent, Option<BatchRecord>), JournalError> {
        if !key.matches_parent(identity) {
            return Err(JournalError::Conflict);
        }
        let parent = self.current_branch_parent(identity, context, now_ms)?;
        let connection = &self.journal.connection;
        let limits = read_limits(connection)?.ok_or(JournalError::UnsupportedStore)?;
        if !valid_targets(targets, limits) {
            return Err(JournalError::Conflict);
        }
        let original = read_record(connection, &key.operation, limits)?;
        self.committed_world.check_identity(connection)?;
        if let Some(original) = &original {
            original.require_key(key, &parent)?;
            if original.targets != targets {
                return Err(JournalError::Conflict);
            }
        }
        Ok((parent, original))
    }

    // The application holds the exact original native gate through this write.
    // No credential is released or replaced by this observation.
    pub(crate) fn fence_exited_branch_parent(
        &mut self,
        parent: &HostBranchParent,
        source: ContentDigest,
    ) -> Result<(), JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let limits = read_limits(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let mut statement = tx.prepare(
            "SELECT operation,parent,execution,record,sha256 FROM controller_host_branch_batches WHERE parent=?1 LIMIT ?2",
        )?;
        let parent_digest = digest(parent)?;
        let rows = statement.query_map(
            params![parent_digest.as_slice(), u32::from(limits.max_batches) + 1],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )?;
        let mut changed = Vec::new();
        for (index, row) in rows.enumerate() {
            let mut record = load(row?, limits)?;
            if index >= usize::from(limits.max_batches) || &record.parent != parent {
                return Err(JournalError::CorruptStore);
            }
            if let HostBranchBatchPhase::ParentExited { source: original } = record.phase {
                if original != source {
                    return Err(JournalError::Conflict);
                }
            } else if record.holds_any() {
                record.phase = HostBranchBatchPhase::ParentExited { source };
                changed.push(record);
            }
        }
        drop(statement);
        if changed.is_empty() {
            return Ok(());
        }
        for record in changed {
            save(&tx, &record, limits, false)?;
        }
        tx.commit()
    }

    /// Reserve the complete original plan and host secrets before guest work.
    /// Replay validates full equality and never mints replacement credentials.
    /// # Errors
    /// Foreign/stale parent, changed request, invalid target or exhausted capacity.
    pub fn reserve_host_branch_batch(
        &mut self,
        identity: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
        key: &HostBranchBatchKey,
        targets: &[BranchTarget],
        now_ms: i64,
    ) -> Result<HostBranchBatchPhase, JournalError> {
        if !key.matches_parent(identity) {
            return Err(JournalError::Conflict);
        }
        let parent = self.current_branch_parent(identity, context, now_ms)?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let limits = read_limits(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        if !valid_targets(targets, limits) {
            return Err(JournalError::Conflict);
        }
        if let Some(original) = read_record(&tx, &key.operation, limits)? {
            original.require_key(key, &parent)?;
            if original.targets != targets {
                return Err(JournalError::Conflict);
            }
            return Ok(original.phase);
        }
        check_room(&tx, &parent, key, targets, limits)?;
        for target in targets {
            let port = BranchRelayPort::new(target.port.get()).ok_or(JournalError::Conflict)?;
            if restore_sdk_port_held(&tx, &parent, port)? {
                return Err(JournalError::MaintenanceCapacity);
            }
        }
        let credentials = (0..targets.len())
            .map(|_| {
                Ok(BranchCredential {
                    token: mint_token()?,
                    phase: BranchPhase::Active,
                    migrated_route: None,
                })
            })
            .collect::<Result<_, JournalError>>()?;
        let record = BatchRecord {
            key: key.clone(),
            parent,
            targets: targets.to_vec(),
            credentials,
            phase: HostBranchBatchPhase::Pending,
        };
        save(&tx, &record, limits, true)?;
        tx.commit()?;
        Ok(record.phase)
    }

    /// Private startup inputs. The receiver must still reconcile original
    /// guest effects and may dispatch only under the pending operation.
    /// # Errors
    /// An absent, mismatched, revoked or unconfigured batch is refused.
    pub fn pending_host_branch_guest_plan(
        &self,
        identity: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
        key: &HostBranchBatchKey,
        now_ms: i64,
    ) -> Result<Vec<HostGuestBranch>, JournalError> {
        if !key.matches_parent(identity) {
            return Err(JournalError::Conflict);
        }
        let parent = self.current_branch_parent(identity, context, now_ms)?;
        let connection = &self.journal.connection;
        let limits = read_limits(connection)?.ok_or(JournalError::UnsupportedStore)?;
        let original =
            read_record(connection, &key.operation, limits)?.ok_or(JournalError::Conflict)?;
        self.committed_world.check_identity(connection)?;
        original.require_key(key, &parent)?;
        if original.phase != HostBranchBatchPhase::Pending {
            return Err(JournalError::Conflict);
        }
        Ok(original
            .targets
            .into_iter()
            .zip(original.credentials)
            .map(|(target, entry)| HostGuestBranch {
                target,
                token: entry.token,
            })
            .collect())
    }

    /// Publish only after an authenticated observation of all original ready
    /// guests, matching the exact host plan. This method verifies the identity
    /// and shape of the supplied observation, not the physical listener.
    /// # Errors
    /// Stale parent, partial readiness and a revoked original are rejected.
    pub fn publish_host_branch_batch(
        &mut self,
        identity: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
        key: &HostBranchBatchKey,
        ready: &[BranchTarget],
        now_ms: i64,
    ) -> Result<(), JournalError> {
        self.change_host_branch_batch(identity, context, key, now_ms, |_, record| {
            if record.targets != ready
                || !matches!(
                    record.phase,
                    HostBranchBatchPhase::Pending | HostBranchBatchPhase::Ready
                )
                || record
                    .credentials
                    .iter()
                    .any(|entry| entry.phase != BranchPhase::Active)
            {
                return Err(JournalError::Conflict);
            }
            record.phase = HostBranchBatchPhase::Ready;
            Ok(())
        })
    }

    /// Fence before cleanup. Released ports may be reassigned only after
    /// trusted physical observations, including exact relay and guest exit.
    /// # Errors
    /// Wrong scope, missing original phase or stale parent fails closed.
    pub fn change_host_branch_close(
        &mut self,
        identity: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
        key: &HostBranchBatchKey,
        now_ms: i64,
        close: HostBranchClose<'_>,
    ) -> Result<(), JournalError> {
        let scope = match close {
            HostBranchClose::Begin(scope) | HostBranchClose::ConfirmGone(scope) => scope,
        };
        self.change_host_branch_batch(identity, context, key, now_ms, |connection, record| {
            if branch_ingress_closed(connection, key, scope)? {
                return Err(JournalError::Conflict);
            }
            record.close(close)
        })
    }

    pub(crate) fn host_branch_closing_ports(
        &self,
        identity: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
        key: &HostBranchBatchKey,
        scope: Option<&SandboxId>,
        now_ms: i64,
    ) -> Result<(HostBranchParent, Vec<BranchRelayPort>), JournalError> {
        if !key.matches_parent(identity) {
            return Err(JournalError::Conflict);
        }
        let parent = self.current_branch_parent(identity, context, now_ms)?;
        let connection = &self.journal.connection;
        let limits = read_limits(connection)?.ok_or(JournalError::UnsupportedStore)?;
        let record =
            read_record(connection, &key.operation, limits)?.ok_or(JournalError::Conflict)?;
        self.committed_world.check_identity(connection)?;
        record.require_key(key, &parent)?;
        if matches!(record.phase, HostBranchBatchPhase::ParentExited { .. }) {
            return Err(JournalError::Conflict);
        }
        if scope.is_none()
            && !matches!(
                record.phase,
                HostBranchBatchPhase::Closing | HostBranchBatchPhase::Released
            )
        {
            return Err(JournalError::Conflict);
        }
        let selected = scope.map(|id| record.branch_index(id)).transpose()?;
        let mut ports = Vec::new();
        for (index, entry) in record.credentials.iter().enumerate() {
            if selected.is_some_and(|selected| selected != index) {
                continue;
            }
            match entry.phase {
                BranchPhase::Released => {}
                BranchPhase::Active => return Err(JournalError::Conflict),
                BranchPhase::Closing => {
                    ports.push(
                        BranchRelayPort::new(entry.current_port(&record.targets[index]).get())
                            .ok_or(JournalError::CorruptStore)?,
                    );
                }
            }
        }
        Ok((parent, ports))
    }

    fn change_host_branch_batch(
        &mut self,
        identity: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
        key: &HostBranchBatchKey,
        now_ms: i64,
        apply: impl FnOnce(&Connection, &mut BatchRecord) -> Result<(), JournalError>,
    ) -> Result<(), JournalError> {
        if !key.matches_parent(identity) {
            return Err(JournalError::Conflict);
        }
        let parent = self.current_branch_parent(identity, context, now_ms)?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let limits = read_limits(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let mut original =
            read_record(&tx, &key.operation, limits)?.ok_or(JournalError::Conflict)?;
        original.require_key(key, &parent)?;
        apply(&tx, &mut original)?;
        save(&tx, &original, limits, false)?;
        tx.commit()
    }

    pub(crate) fn resolve_checkpoint_restore_branch(
        &self,
        destination: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
        now_ms: i64,
        parent: &HostBranchParent,
        branch: &SandboxId,
    ) -> Result<(BranchAccessSelector, HostBranchRoute), JournalError> {
        let selector = self.checkpoint_restore_branch_selector(parent, branch)?;
        let route = self.host_branch_data_route(
            &BranchAccessIdentity {
                parent: destination.clone(),
                selector: selector.clone(),
            },
            context,
            sandproof_protocol::DataKind::Exec,
            now_ms,
        )?;
        if route.parent() != parent {
            return Err(JournalError::Conflict);
        }
        Ok((selector, route))
    }

    pub(crate) fn checkpoint_restore_branch_selector(
        &self,
        parent: &HostBranchParent,
        branch: &SandboxId,
    ) -> Result<BranchAccessSelector, JournalError> {
        let mut selector = None;
        for record in branch_records_for_parent(&self.journal.connection, parent)? {
            if record.phase != HostBranchBatchPhase::Ready {
                continue;
            }
            let Ok(index) = record.branch_index(branch) else {
                continue;
            };
            if record.credentials[index].phase != BranchPhase::Active {
                continue;
            }
            if selector.is_some() {
                return Err(JournalError::Conflict);
            }
            selector = Some(BranchAccessSelector {
                batch: record.key.batch,
                operation: record.key.operation,
                branch: branch.clone(),
            });
        }
        selector.ok_or(JournalError::Conflict)
    }

    /// Resolve one ready branch under the current native parent's authority.
    /// No parent guest credential or parent-port fallback exists. Callers
    /// must retain their original management lock through gate registration
    /// and recheck the original selections again when spawning the relay.
    /// # Errors
    /// Refuses foreign, stale, retired or incomplete branch bindings.
    pub fn host_branch_data_route(
        &self,
        identity: &BranchAccessIdentity,
        context: &AuthenticatedCenterContext,
        kind: sandproof_protocol::DataKind,
        now_ms: i64,
    ) -> Result<HostBranchRoute, JournalError> {
        if !identity.valid_for(context) {
            return Err(JournalError::Conflict);
        }
        let parent = self.current_branch_parent(&identity.parent, context, now_ms)?;
        let actor = core::Actor::Tenant(parent.owner);
        let access = match kind {
            sandproof_protocol::DataKind::Exec => {
                core::AccessInput::Exec(actor, parent.sandbox, parent.vm)
            }
            sandproof_protocol::DataKind::FileRead => {
                core::AccessInput::FileRead(actor, parent.sandbox, parent.generation)
            }
            sandproof_protocol::DataKind::FileWrite => {
                core::AccessInput::FileWrite(actor, parent.sandbox, parent.generation)
            }
        };
        core::handle_controller(&self.world()?, core::ControllerInput::Access(access))
            .map_err(JournalError::ControllerRejected)?;
        let connection = &self.journal.connection;
        let limits = read_limits(connection)?.ok_or(JournalError::UnsupportedStore)?;
        let record = read_record(connection, &identity.selector.operation, limits)?
            .ok_or(JournalError::Conflict)?;
        self.committed_world.check_identity(connection)?;
        if record.parent != parent
            || record.key.operation != identity.selector.operation
            || record.key.batch != identity.selector.batch
            || record.phase != HostBranchBatchPhase::Ready
        {
            return Err(JournalError::Conflict);
        }
        let index = record.branch_index(&identity.selector.branch)?;
        let entry = &record.credentials[index];
        if entry.phase != BranchPhase::Active {
            return Err(JournalError::Conflict);
        }
        Ok(HostBranchRoute {
            parent,
            port: BranchRelayPort::new(entry.current_port(&record.targets[index]).get())
                .ok_or(JournalError::CorruptStore)?,
            token: entry.token.clone(),
            migrated: entry.migrated_route.clone().map(Box::new),
        })
    }
}
