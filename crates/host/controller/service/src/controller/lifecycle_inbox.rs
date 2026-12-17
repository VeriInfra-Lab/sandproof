//! V3 identity/order on the original controller connection and writer lease.
//! The original reducer/admission/outbox remains the local phase authority.
mod access;
pub(in crate::controller) mod audit;
mod codec;
pub(in crate::controller) mod native_retirement;
mod renewal;
mod renewal_confirmation;
mod sha256;
mod validation;
mod window;
pub use audit::{LifecycleAudit, LifecycleAuditOperation};
mod model;
mod pending;
mod readiness;
mod recording;
mod refusal;
pub(in crate::controller) mod released_execution;
pub(in crate::controller) mod source_work;
#[cfg(test)]
mod tests;
mod unload_resolution;

use super::{ControllerJournal, identity, internal_inbox, transaction::WorldTransaction};
use crate::{
    AdmissionError, CrashInjector, CrashPoint, CreateAdmission, InternalAdmission,
    InternalLocalBinding, JournalError,
};
pub(super) use codec::{charged_bytes, validate};
use model::{Inbox, Owner};
pub use model::{LifecycleInboxConfig, LifecycleRetentionLane, LifecycleWorkState};
pub use readiness::{
    CreateReadiness, CreateReadinessPending, LifecycleCreateObservation, LifecycleReadyBasis,
    LifecycleReadyObservation, NativeCreateSnapshot,
};
use rusqlite::params;
use sandbox_controller_core as core;
use sandproof_protocol::lifecycle::{
    AcceptedLifecycleIntent, AuthenticatedCenterContext, LifecycleOperation,
};
use sha2::{Digest, Sha256};
pub use source_work::{MaterialRetirementQuestion, SourceWork, SourceWorkRecord};

#[cfg(test)]
thread_local! {
    static FAIL_NEXT_WORK_STATE_READ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) struct CreateAttachment {
    pub intent: AcceptedLifecycleIntent,
    pub local: InternalLocalBinding,
    pub registered_template: crate::templates::TemplateBinding,
}

pub(in crate::controller) fn pinned(
    connection: &rusqlite::Connection,
    sandbox: core::SandboxId,
) -> Result<bool, JournalError> {
    Ok(codec::load(connection)?.is_some_and(|inbox| {
        inbox
            .sessions
            .iter()
            .any(|session| session.local.is_some_and(|local| local.sandbox == sandbox))
    }))
}

// Read the existing lifecycle owner from the same SQLite write transaction
// that admits new checkpoint work. Unqualified legacy readers have no carrier
// identity, so they cannot bypass an unsettled Unload on this owner and node.
pub(super) fn require_checkpoint_work_compatible(
    tx: &WorldTransaction<'_>,
    node: &sandproof_protocol::internal::NodeIdentity,
    owner: &sandproof_protocol::TenantId,
    source: Option<(
        &sandproof_protocol::lifecycle::SessionId,
        sandproof_protocol::lifecycle::IncarnationId,
    )>,
) -> Result<(), JournalError> {
    let Some(inbox) = codec::load(tx)? else {
        return Ok(());
    };
    for session in &inbox.sessions {
        if &session.owner != owner || session.terminal {
            continue;
        }
        let Some(entry) = session.entries.last() else {
            return Err(JournalError::CorruptStore);
        };
        let LifecycleOperation::Unload {
            source_incarnation, ..
        } = entry.intent.request.operation
        else {
            continue;
        };
        if &entry.intent.request.binding.node != node
            || source.is_some_and(|(id, incarnation)| {
                id != &session.id || incarnation != source_incarnation
            })
            || entry
                .unload_resolution
                .as_ref()
                .and_then(unload_resolution::UnloadResolution::result)
                .is_some()
        {
            continue;
        }
        if session.local.is_some_and(|local| {
            let world = tx.world();
            world
                .sandbox_record(local.sandbox)
                .is_some_and(|row| row.phase == core::Phase::Paused && row.current_vm.is_none())
                && world
                    .resource_index(local.sandbox)
                    .slots
                    .iter()
                    .all(|slot| {
                        world
                            .slot_record(*slot)
                            .is_some_and(|slot| slot.reclaimed && !slot.active)
                    })
        }) {
            continue;
        }
        return Err(JournalError::Conflict);
    }
    Ok(())
}

fn save_frozen_branch_roster(
    tx: &WorldTransaction<'_>,
    intent: &AcceptedLifecycleIntent,
    roster: &crate::application::branching::BranchSnapshot,
) -> Result<(), JournalError> {
    let mut inbox = codec::load(tx)?.ok_or(JournalError::UnsupportedStore)?;
    let (s, e) = inbox.find(intent)?.ok_or(JournalError::Conflict)?;
    let state = inbox.state(s, e);
    let local = state
        .local
        .filter(|_| state.current && !state.terminal)
        .ok_or(JournalError::Conflict)?;
    let world = tx.world();
    let row = world
        .sandbox_record(local.sandbox)
        .filter(|row| {
            !row.terminal
                && row.owner == local.owner
                && row.phase == sandbox_controller_core::Phase::Running
        })
        .ok_or(JournalError::Conflict)?;
    let observed = super::branching::observe_branch_snapshot(
        tx,
        intent,
        local.sandbox,
        row.current_vm.ok_or(JournalError::Conflict)?,
        row.generation,
    )?;
    if &observed != roster {
        return Err(JournalError::Conflict);
    }
    inbox.sessions[s].entries[e].branch_snapshot = Some(Box::new(observed));
    codec::save(tx, &inbox)
}

fn authenticated(
    inbox: &Inbox,
    intent: &AcceptedLifecycleIntent,
    context: &AuthenticatedCenterContext,
) -> Result<(), JournalError> {
    inbox.verify_context(context)?;
    intent.validate(context).map_err(|_| JournalError::Conflict)
}

impl ControllerJournal {
    #[cfg(test)]
    pub(crate) fn fail_next_lifecycle_commit(durable: bool) {
        super::transaction::fail_next_commit(durable);
    }

    #[cfg(test)]
    pub(crate) fn fail_next_lifecycle_work_state_read() {
        FAIL_NEXT_WORK_STATE_READ.set(true);
    }

    /// Returns `true` when `sandbox` is managed by `controller_lifecycle_inbox`
    /// and its current/terminal lifecycle state has already recorded `Unload`
    /// (without `OriginalContinued` resolution) or `Destroy`, so public data
    /// permits must be refused even before `Phase::Pausing` commits.
    pub(crate) fn lifecycle_blocks_data_access(
        &self,
        sandbox: core::SandboxId,
    ) -> Result<bool, JournalError> {
        self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        let Some(inbox) = codec::load(&tx)? else {
            tx.commit()?;
            return Ok(false);
        };
        let blocked = inbox.sessions.iter().any(|session| {
            if session.local.is_none_or(|local| local.sandbox != sandbox) {
                return false;
            }
            if session.terminal {
                return true;
            }
            session.entries.iter().any(|entry| {
                entry.intent.accepted_version == session.current_version
                    && match entry.intent.request.operation {
                        LifecycleOperation::Destroy {} => true,
                        LifecycleOperation::Unload { .. } => entry
                            .unload_resolution
                            .as_ref()
                            .is_none_or(|r| r.result().is_none()),
                        _ => false,
                    }
            })
        });
        tx.commit()?;
        Ok(blocked)
    }

    pub(crate) fn startup_epoch_ready(&self) -> Result<bool, JournalError> {
        self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        let ready = codec::load(&tx)?.is_none_or(|inbox| {
            self.active_host_epoch.is_some()
                && self.active_host_epoch.as_ref() == inbox.host_epoch_observation.as_ref()
        });
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(ready)
    }

    /// Saved protected configuration; no provisioning or permission is inferred.
    /// # Errors
    /// Changed writers and missing/corrupt feature tables fail closed.
    pub fn lifecycle_inbox_configuration(
        &self,
    ) -> Result<Option<LifecycleInboxConfig>, JournalError> {
        self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        let config = codec::load(&tx)?.map(|i| i.config);
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(config)
    }

    /// Original protected requirement; reading this does not validate hardware.
    /// # Errors
    /// Missing/foreign configuration cannot become a fabricated registration.
    pub fn host_epoch_requirement(
        &self,
    ) -> Result<crate::capture::HostEpochRequirement, JournalError> {
        let config = self
            .lifecycle_inbox_configuration()?
            .ok_or(JournalError::UnsupportedStore)?;
        Ok(crate::capture::HostEpochRequirement::configured(
            config.node,
            config.host_epoch.ok_or(JournalError::UnsupportedStore)?,
        ))
    }

    /// Bind the actual protected bootstrap observation BEFORE native admission.
    /// The provider runs without a SQL transaction; its physical truth is an
    /// explicit dependency, while identity and commit order are checked here.
    /// # Errors
    /// Missing/incorrect observations or uncertain commit grant no new work.
    pub fn establish_host_epoch(
        &mut self,
        provider: &mut impl FnMut(
            &crate::capture::HostEpochRequirement,
        ) -> Result<
            crate::capture::HostEpochObservation,
            crate::WorkerTransportError,
        >,
        crashes: &mut impl CrashInjector,
    ) -> Result<crate::capture::HostEpochObservation, JournalError> {
        self.active_host_epoch = None;
        let requirement = self.host_epoch_requirement()?;
        let observation = provider(&requirement).map_err(|_| JournalError::UnresolvedAction)?;
        if observation.node != *requirement.node()
            || observation.registration != *requirement.registration()
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let mut inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        if inbox.config.node != observation.node
            || inbox.config.host_epoch.as_ref() != Some(&observation.registration)
        {
            return Err(JournalError::Conflict);
        }
        inbox.host_epoch_observation = Some(observation.clone());
        codec::save(&tx, &inbox)?;
        crashes.hit(CrashPoint::BeforeCommit)?;
        tx.commit()?;
        crashes.hit(CrashPoint::AfterCommit)?;
        self.active_host_epoch = Some(observation.clone());
        Ok(observation)
    }

    /// Explicit protected provisioning of the current complete empty store.
    /// Inbox and source limits commit together; old formats are not migrated.
    /// # Errors
    /// Refuses changed identity, live objects, unsupported profile or reserve.
    pub fn initialize_lifecycle_inbox(
        &mut self,
        config: LifecycleInboxConfig,
        source: crate::capture::SourceObservationConfig,
        crashes: &mut impl CrashInjector,
    ) -> Result<(), JournalError> {
        if !config.valid() || !source.valid() || !self.world()?.sandbox_records().is_empty() {
            return Err(JournalError::UnsupportedStore);
        }
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        if codec::load(&tx)?.is_some()
            || super::internal_inbox::configuration_snapshot(&tx)?.is_some()
        {
            return Err(JournalError::UnsupportedStore);
        }
        let cap = super::capacity::config(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let maintenance = super::checkpoint::config(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        if u64::from(config.max_operations_per_session) > maintenance.max_operations_per_sandbox {
            return Err(JournalError::UnsupportedStore);
        }
        if config.required_bytes() > cap.max_sql_value_bytes {
            return Err(JournalError::MaintenanceCapacity);
        }
        let reserve = config.required_bytes();
        let lanes = (1..=config.max_sessions)
            .map(model::LifecycleRetentionLane::fresh)
            .collect();
        let inbox = Inbox {
            config,
            host_epoch_observation: None,
            owner_high_water: 0,
            owners: vec![],
            sessions: vec![],
            lanes,
        };
        inbox.validate()?;
        let bytes = serde_json::to_vec(&inbox)?;
        tx.execute_batch("CREATE TABLE controller_lifecycle_inbox(id INTEGER PRIMARY KEY CHECK(id=1),state_json BLOB NOT NULL,sha256 BLOB NOT NULL CHECK(length(sha256)=32),reserve_bytes INTEGER NOT NULL CHECK(reserve_bytes>0));")?;
        tx.execute(
            "INSERT INTO controller_lifecycle_inbox VALUES(1,?1,?2,?3)",
            params![
                bytes,
                Sha256::digest(&bytes).as_slice(),
                i64::try_from(reserve).map_err(|_| JournalError::MaintenanceCapacity)?
            ],
        )?;
        source_work::initialize(&tx, source, &inbox.config)?;
        tx.execute(
            "UPDATE controller_meta SET version=?1 WHERE id=1",
            [crate::LIFECYCLE_STORE_FORMAT_VERSION],
        )?;
        crashes.hit(CrashPoint::BeforeCommit)?;
        tx.commit()?;
        crashes.hit(CrashPoint::AfterCommit)
    }

    /// TLS/registered sender facts are independently supplied by the original
    /// protected receiver. Recorded is not native admission or execution.
    /// # Errors
    /// Refuses changed replay content, stale order, foreign owner or capacity.
    pub fn record_lifecycle_intent(
        &mut self,
        intent: &AcceptedLifecycleIntent,
        context: &AuthenticatedCenterContext,
        crashes: &mut impl CrashInjector,
    ) -> Result<LifecycleWorkState, JournalError> {
        self.record_lifecycle_with_roster(intent, context, None, crashes)
    }

    pub(crate) fn record_lifecycle_with_roster(
        &mut self,
        intent: &AcceptedLifecycleIntent,
        context: &AuthenticatedCenterContext,
        roster: Option<&crate::application::branching::BranchSnapshot>,
        crashes: &mut impl CrashInjector,
    ) -> Result<LifecycleWorkState, JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        if let Some(roster) = roster {
            let inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
            authenticated(&inbox, intent, context)?;
            if roster.unload() != intent
                || !matches!(intent.request.operation, LifecycleOperation::Unload { .. })
            {
                return Err(JournalError::Conflict);
            }
            if let Some((s, e)) = inbox.find(intent)?
                && inbox.sessions[s].entries[e].branch_snapshot.as_deref() != Some(roster)
            {
                return Err(JournalError::Conflict);
            }
        }
        let transaction = recording::StandardRecord {
            tx,
            namespace: &self.namespace,
            codec: recording::StandardRecordCodec,
            roster,
        };
        recording::record_transaction_using::<
            native_retirement::StandardRetirementEncoding,
            model::StandardTerminalEncoding,
            renewal_confirmation::StandardRenewalEncoding,
            unload_resolution::StandardUnloadEncoding,
            crate::capture::StandardGraphicBytes,
            _,
            _,
        >(transaction, intent, context, crashes)
    }

    pub(crate) fn recorded_branch_roster(
        &self,
        intent: &AcceptedLifecycleIntent,
        context: &AuthenticatedCenterContext,
    ) -> Result<Option<crate::application::branching::BranchSnapshot>, JournalError> {
        self.world()?;
        let inbox = codec::load(&self.journal.connection)?.ok_or(JournalError::UnsupportedStore)?;
        authenticated(&inbox, intent, context)?;
        let (s, e) = inbox.find(intent)?.ok_or(JournalError::Conflict)?;
        self.committed_world
            .check_identity(&self.journal.connection)?;
        Ok(inbox.sessions[s].entries[e]
            .branch_snapshot
            .as_deref()
            .cloned())
    }

    /// Observe branch identities for the exact current accepted Unload, under
    /// the same original `SQLite` read snapshot. The caller still must bind the
    /// result to its capture work and cross-check the center and drained routes.
    /// # Errors
    /// Missing, stale or changed authority and unfinished branch work refuse.
    pub fn observe_lifecycle_branch_snapshot(
        &self,
        unload: &AcceptedLifecycleIntent,
        context: &AuthenticatedCenterContext,
        now_ms: i64,
    ) -> Result<crate::application::branching::BranchSnapshot, JournalError> {
        let world = self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        let inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        authenticated(&inbox, unload, context)?;
        if self
            .active_host_epoch
            .as_ref()
            .is_none_or(|epoch| epoch.node != unload.request.binding.node)
        {
            return Err(JournalError::Conflict);
        }
        let (session, entry) = inbox.find(unload)?.ok_or(JournalError::Conflict)?;
        if inbox.sessions[session].entries[entry]
            .unload_resolution
            .as_ref()
            .and_then(unload_resolution::UnloadResolution::result)
            .is_some()
        {
            return Err(JournalError::Conflict);
        }
        let state = inbox.state(session, entry);
        let local = state
            .local
            .filter(|_| state.current && !state.terminal)
            .ok_or(JournalError::Conflict)?;
        let row = world
            .sandbox_record(local.sandbox)
            .filter(|row| {
                !row.terminal
                    && row.owner == local.owner
                    && matches!(row.phase, core::Phase::Running | core::Phase::Pausing)
            })
            .ok_or(JournalError::Conflict)?;
        let lifetime =
            super::admission::read_lifetime(&tx, &self.namespace, local.sandbox, local.owner)
                .map_err(|_| JournalError::CorruptStore)?
                .ok_or(JournalError::Conflict)?;
        if now_ms < 0 || now_ms >= lifetime.deadline_ms {
            return Err(JournalError::Conflict);
        }
        let vm = row.current_vm.ok_or(JournalError::Conflict)?;
        let frozen = super::branching::observe_branch_snapshot(
            &tx,
            unload,
            local.sandbox,
            vm,
            row.generation,
        )?;
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(frozen)
    }

    /// Exact original canonical request and current order. Returned local IDs
    /// are data; the dispatcher must still claim its original durable action.
    /// # Errors
    /// No missing or conflicting key is manufactured as a fresh request.
    pub fn lifecycle_work_state(
        &self,
        intent: &AcceptedLifecycleIntent,
        context: &AuthenticatedCenterContext,
    ) -> Result<LifecycleWorkState, JournalError> {
        #[cfg(test)]
        if FAIL_NEXT_WORK_STATE_READ.replace(false) {
            return Err(JournalError::Sqlite(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                None,
            )));
        }
        self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        let inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        authenticated(&inbox, intent, context)?;
        let (s, e) = inbox.find(intent)?.ok_or(JournalError::Conflict)?;
        let state = inbox.state(s, e);
        tx.commit()?;
        Ok(state)
    }

    /// Reuse the original native quota/template/lifetime/slot admission. Full
    /// canonical mapping attaches inside that ONE transaction before commit.
    /// # Errors
    /// Unknown commits require querying this same key, never a new native ID.
    pub fn admit_lifecycle_create(
        &mut self,
        intent: &AcceptedLifecycleIntent,
        context: &AuthenticatedCenterContext,
        admission: InternalAdmission,
        crashes: &mut impl CrashInjector,
    ) -> Result<LifecycleWorkState, AdmissionError> {
        let state = self.lifecycle_work_state(intent, context)?;
        let LifecycleOperation::Create { create, .. } = &intent.request.operation else {
            return Err(JournalError::UnsupportedInput.into());
        };
        if !state.current || state.terminal || state.refusal.is_some() || state.local.is_some() {
            return Ok(state);
        }
        internal_inbox::validate_binding_and_time(create, &admission)?;
        internal_inbox::validate_owner_id(&intent.request.binding.key.owner, &admission.template)?;
        let (mut options, policy) = internal_inbox::checked_binding_options(create)?;
        let inbox = codec::load(&self.journal.connection)?.ok_or(JournalError::UnsupportedStore)?;
        if inbox.host_epoch_observation.is_none()
            || self.active_host_epoch.as_ref() != inbox.host_epoch_observation.as_ref()
        {
            return Err(JournalError::UnsupportedStore.into());
        }
        let owner = owner_for(&inbox, &self.world()?, &intent.request.binding.key.owner)?;
        let InternalAdmission {
            now_ms,
            limits,
            compute,
            mut template,
            file_policy_digest,
        } = admission;
        let registered_template = template.registered;
        if template.local.owner.is_some() {
            template.local.owner = Some(owner.0);
        }
        let shape = template.local.resources;
        options.template = Some(template.local);
        let local = InternalLocalBinding {
            sandbox: self.next_sandbox_id()?,
            owner,
            operation: core::OperationId(1),
        };
        let admitted = self.admit_with_compute(
            core::CreateRequest {
                actor: core::Actor::Tenant(owner),
                owner,
                sandbox: local.sandbox,
                workspace: core::FsId(local.sandbox.0),
                file_policy: core::FilePolicyRef {
                    digest: file_policy_digest,
                },
                policy,
                operation: local.operation,
            },
            CreateAdmission {
                now_ms,
                timeout_secs: create.timeout_ms / 1000,
                disk_bytes: shape.disk_bytes,
                limits: crate::AdmissionLimits {
                    max_lifetime_secs: create.max_lifetime_ms / 1000,
                    ..limits
                },
                options,
            },
            Some(compute),
            None,
            Some(&internal_inbox::AdmissionAttachment::Lifecycle(
                CreateAttachment {
                    intent: intent.clone(),
                    local,
                    registered_template,
                },
            )),
            crashes,
        );
        match admitted {
            // This is a definite original admission failure before effects.
            // The failed original transaction has rolled back. Persist the
            // refusal only after rechecking the same current full Create in
            // the original writer transaction. Unknown commits never enter it.
            Err(AdmissionError::QuotaExceeded) => {
                return self
                    .refuse_lifecycle_create_capacity(intent, context, crashes)
                    .map_err(AdmissionError::from);
            }
            other => {
                other?;
            }
        }
        self.lifecycle_work_state(intent, context)
            .map_err(AdmissionError::from)
    }
}

fn owner_for(
    inbox: &Inbox,
    world: &core::World,
    owner: &sandproof_protocol::TenantId,
) -> Result<core::TenantId, JournalError> {
    let mut owner_index = 0;
    while owner_index < inbox.owners.len() {
        let row = &inbox.owners[owner_index];
        if &row.external == owner {
            return Ok(row.local);
        }
        owner_index += 1;
    }
    let records = world.sandbox_records();
    let mut highest = inbox.owner_high_water;
    let mut record_index = 0;
    while record_index < records.len() {
        highest = highest.max(records[record_index].1.owner.0);
        record_index += 1;
    }
    Ok(core::TenantId(
        highest
            .checked_add(1)
            .ok_or(JournalError::IdentifierExhausted)?,
    ))
}

fn create_attachment_selection(
    inbox: &Inbox,
    intent: &AcceptedLifecycleIntent,
) -> Result<(usize, usize, u64), JournalError> {
    let (s, e) = inbox.find(intent)?.ok_or(JournalError::Conflict)?;
    if inbox.sessions[s].terminal
        || inbox.sessions[s].refusal.is_some()
        || inbox.sessions[s].current_version != intent.accepted_version
        || inbox.sessions[s].local.is_some()
    {
        return Err(JournalError::Conflict);
    }
    let LifecycleOperation::Create { create, .. } = &intent.request.operation else {
        return Err(JournalError::Conflict);
    };
    Ok((s, e, create.startup_deadline_ms))
}

fn create_owner_successor(
    inbox: &Inbox,
    world: &core::World,
    sandbox: core::SandboxId,
) -> Result<core::TenantId, JournalError> {
    let records = world.sandbox_records();
    let mut highest = inbox.owner_high_water;
    let mut record_index = 0;
    while record_index < records.len() {
        let record = &records[record_index];
        if record.0 != sandbox {
            highest = highest.max(record.1.owner.0);
        }
        record_index += 1;
    }
    Ok(core::TenantId(
        highest
            .checked_add(1)
            .ok_or(JournalError::IdentifierExhausted)?,
    ))
}

fn create_owner_present(inbox: &Inbox, owner: &sandproof_protocol::TenantId) -> bool {
    let mut index = 0;
    while index < inbox.owners.len() {
        if &inbox.owners[index].external == owner {
            return true;
        }
        index += 1;
    }
    false
}

fn create_attachment_install(inbox: &mut Inbox, s: usize, e: usize, local: InternalLocalBinding) {
    if !create_owner_present(inbox, &inbox.sessions[s].owner) {
        inbox.owner_high_water = local.owner.0;
        inbox.owners.push(Owner {
            external: inbox.sessions[s].owner.clone(),
            local: local.owner,
        });
    }
    inbox.sessions[s].local = Some(local);
    inbox.sessions[s].entries[e].local_operation = Some(local.operation);
}

fn check_existing_create_owner(
    inbox: &Inbox,
    owner: &sandproof_protocol::TenantId,
    local_owner: core::TenantId,
) -> Result<bool, JournalError> {
    let mut index = 0;
    while index < inbox.owners.len() {
        let row = &inbox.owners[index];
        if &row.external == owner {
            if row.local != local_owner {
                return Err(JournalError::Conflict);
            }
            return Ok(true);
        }
        index += 1;
    }
    Ok(false)
}

fn check_new_create_owner(
    inbox: &Inbox,
    world: &core::World,
    local: InternalLocalBinding,
) -> Result<(), JournalError> {
    let expected = create_owner_successor(inbox, world, local.sandbox)?;
    if expected != local.owner {
        return Err(JournalError::Conflict);
    }
    Ok(())
}

pub(super) fn create_attachment_deadline(value: u64) -> Result<i64, JournalError> {
    i64::try_from(value).map_err(|_| JournalError::UnsupportedInput)
}

trait CreateLifetimeSqlEffects {
    fn execute_lifetime_update(
        &mut self,
        statement: &str,
        deadline: i64,
        sandbox: &str,
    ) -> Result<usize, JournalError>;
}

trait CreateAttachmentEffects:
    codec::InboxLoadEffects + codec::InboxSaveEffects + CreateLifetimeSqlEffects
{
    fn world(&mut self) -> core::World;
    fn begin_lifetime_update(&mut self);
    fn sandbox_id(
        &mut self,
        namespace: &str,
        sandbox: core::SandboxId,
    ) -> Result<sandproof_protocol::SandboxId, JournalError>;
    fn begin_inbox_save(&mut self);
}

struct StandardCreateAttachment<'tx, 'connection> {
    tx: &'tx WorldTransaction<'connection>,
    connection: &'tx rusqlite::Connection,
}

impl super::checkpoint::ReadConfigEffects for StandardCreateAttachment<'_, '_> {
    fn query_i64(&mut self, statement: &str) -> Result<i64, JournalError> {
        super::checkpoint::ReadConfigEffects::query_i64(
            &mut super::checkpoint::StandardConfigRead {
                connection: self.connection,
            },
            statement,
        )
    }
    fn query_bytes(&mut self, statement: &str) -> Result<Vec<u8>, JournalError> {
        super::checkpoint::ReadConfigEffects::query_bytes(
            &mut super::checkpoint::StandardConfigRead {
                connection: self.connection,
            },
            statement,
        )
    }
    fn decode_maintenance(
        &mut self,
        bytes: &[u8],
    ) -> Result<crate::MaintenanceConfig, JournalError> {
        super::checkpoint::ReadConfigEffects::decode_maintenance(
            &mut super::checkpoint::StandardConfigRead {
                connection: self.connection,
            },
            bytes,
        )
    }
}

impl codec::InboxLoadEffects for StandardCreateAttachment<'_, '_> {
    fn query_bool(&mut self, statement: &str) -> Result<bool, JournalError> {
        codec::InboxLoadEffects::query_bool(
            &mut super::checkpoint::StandardConfigRead {
                connection: self.connection,
            },
            statement,
        )
    }
    fn query_i64_pair(&mut self, statement: &str) -> Result<(i64, i64), JournalError> {
        codec::InboxLoadEffects::query_i64_pair(
            &mut super::checkpoint::StandardConfigRead {
                connection: self.connection,
            },
            statement,
        )
    }
    fn query_bytes_pair(&mut self, statement: &str) -> Result<(Vec<u8>, Vec<u8>), JournalError> {
        codec::InboxLoadEffects::query_bytes_pair(
            &mut super::checkpoint::StandardConfigRead {
                connection: self.connection,
            },
            statement,
        )
    }
    fn decode_inbox(&mut self, bytes: &[u8]) -> Result<Inbox, JournalError> {
        codec::InboxLoadEffects::decode_inbox(
            &mut super::checkpoint::StandardConfigRead {
                connection: self.connection,
            },
            bytes,
        )
    }
    fn encode_inbox(&mut self, inbox: &Inbox) -> Result<Vec<u8>, JournalError> {
        codec::InboxLoadEffects::encode_inbox(
            &mut super::checkpoint::StandardConfigRead {
                connection: self.connection,
            },
            inbox,
        )
    }
    fn digest(&mut self, bytes: &[u8]) -> [u8; 32] {
        codec::InboxLoadEffects::digest(
            &mut super::checkpoint::StandardConfigRead {
                connection: self.connection,
            },
            bytes,
        )
    }
}

impl codec::InboxSaveEffects for StandardCreateAttachment<'_, '_> {
    fn encode(&mut self, inbox: &Inbox) -> Result<Vec<u8>, JournalError> {
        codec::InboxSaveEffects::encode(
            &mut super::checkpoint::StandardConfigRead {
                connection: self.connection,
            },
            inbox,
        )
    }
    fn digest(&mut self, bytes: &[u8]) -> [u8; 32] {
        codec::InboxSaveEffects::digest(
            &mut super::checkpoint::StandardConfigRead {
                connection: self.connection,
            },
            bytes,
        )
    }
    fn update(
        &mut self,
        statement: &str,
        bytes: &[u8],
        digest: &[u8],
    ) -> Result<usize, JournalError> {
        codec::InboxSaveEffects::update(
            &mut super::checkpoint::StandardConfigRead {
                connection: self.connection,
            },
            statement,
            bytes,
            digest,
        )
    }
}

impl CreateLifetimeSqlEffects for StandardCreateAttachment<'_, '_> {
    fn execute_lifetime_update(
        &mut self,
        statement: &str,
        deadline: i64,
        sandbox: &str,
    ) -> Result<usize, JournalError> {
        lifetime_sql::execute(self.connection, statement, deadline, sandbox)
    }
}

impl CreateAttachmentEffects for StandardCreateAttachment<'_, '_> {
    fn world(&mut self) -> core::World {
        self.tx.world()
    }
    fn begin_lifetime_update(&mut self) {
        self.connection = self.tx;
    }
    fn sandbox_id(
        &mut self,
        namespace: &str,
        sandbox: core::SandboxId,
    ) -> Result<sandproof_protocol::SandboxId, JournalError> {
        identity::sandbox_id(namespace, sandbox)
    }
    fn begin_inbox_save(&mut self) {
        self.connection = self.tx;
    }
}

pub(super) fn attach_create(
    tx: &WorldTransaction<'_>,
    namespace: &str,
    a: &CreateAttachment,
) -> Result<(), JournalError> {
    let connection: &rusqlite::Connection = tx;
    attach_create_using::<
        native_retirement::StandardRetirementEncoding,
        model::StandardTerminalEncoding,
        renewal_confirmation::StandardRenewalEncoding,
        unload_resolution::StandardUnloadEncoding,
        crate::capture::StandardGraphicBytes,
        _,
    >(
        &mut StandardCreateAttachment { tx, connection },
        namespace,
        a,
    )
}

fn attach_create_using<
    R: native_retirement::RetirementEncoding,
    T: model::TerminalEncoding,
    N: renewal_confirmation::RenewalEncoding,
    U: unload_resolution::UnloadEncoding,
    B: crate::capture::GraphicBytes,
    E: CreateAttachmentEffects,
>(
    effects: &mut E,
    namespace: &str,
    a: &CreateAttachment,
) -> Result<(), JournalError> {
    let mut inbox =
        codec::load_using::<R, T, N, U, B, E>(effects)?.ok_or(JournalError::UnsupportedStore)?;
    let (s, e, startup_deadline_ms) = create_attachment_selection(&inbox, &a.intent)?;
    let owner = &inbox.sessions[s].owner;
    if !check_existing_create_owner(&inbox, owner, a.local.owner)? {
        check_new_create_owner(&inbox, &effects.world(), a.local)?;
    }
    create_attachment_install(&mut inbox, s, e, a.local);
    effects.begin_lifetime_update();
    {
        let deadline = create_attachment_deadline(startup_deadline_ms)?;
        let sandbox = effects.sandbox_id(namespace, a.local.sandbox)?;
        effects.execute_lifetime_update(
            "UPDATE sandbox_lifetimes SET startup_deadline_ms=?1 WHERE sandbox_id=?2",
            deadline,
            sandbox.as_str(),
        )?;
    }
    effects.begin_inbox_save();
    codec::save_using::<R, T, N, U, B, E>(&inbox, effects)
}

pub(super) fn check_admission(
    tx: &rusqlite::Connection,
    a: Option<&internal_inbox::AdmissionAttachment>,
) -> Result<(), JournalError> {
    if let Some(inbox) = codec::load(tx)? {
        let Some(internal_inbox::AdmissionAttachment::Lifecycle(attachment)) = a else {
            return Err(JournalError::UnsupportedInput);
        };
        let (s, e) = inbox
            .find(&attachment.intent)?
            .ok_or(JournalError::Conflict)?;
        let state = inbox.state(s, e);
        if !state.current || state.terminal || state.refusal.is_some() || state.local.is_some() {
            return Err(JournalError::Conflict);
        }
    }
    Ok(())
}

pub(super) fn configured(connection: &rusqlite::Connection) -> Result<bool, JournalError> {
    Ok(codec::load(connection)?.is_some())
}

pub(super) fn dispatch_epoch_allows(
    connection: &rusqlite::Connection,
    active: Option<&crate::capture::HostEpochObservation>,
    command: &core::Command,
) -> Result<bool, JournalError> {
    if !matches!(
        command,
        core::Command::InstallFence {
            terminal: false,
            ..
        } | core::Command::PrepareVm { .. }
            | core::Command::ConfigureNetwork { .. }
            | core::Command::ActivateVm { .. }
            | core::Command::ApplyFilePolicy { .. }
    ) {
        return Ok(true);
    }
    let Some(inbox) = codec::load(connection)? else {
        return Ok(true);
    };
    Ok(active.is_some() && active == inbox.host_epoch_observation.as_ref())
}

mod lifetime_sql;
