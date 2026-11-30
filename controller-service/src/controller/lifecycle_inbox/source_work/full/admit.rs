use super::super::{ControllerJournal, SourceWork, authenticated, snapshot};
use super::{
    CaptureWork, FullCaptureWorkRequest, JournalError, SourceWorkRecord, codec, core, reservation,
    save, validate,
};
use crate::{
    CrashInjector, CrashPoint, HostEvidence,
    capture::{BranchFreezeReceipt, BranchFreezeRequest},
    physical_storage::{CaptureAdmission, CapturePhysicalBytes, PhysicalStorageProfile},
};
use sandproof_protocol::lifecycle::AuthenticatedCenterContext;
use serde::de::DeserializeOwned;

impl ControllerJournal {
    /// Record the exact freeze dispatch before the protected guest exchange.
    /// A replay grants observation only, including after a lost commit reply.
    /// # Errors
    /// Changed source, request, roster or current authority refuses dispatch.
    pub fn prepare_lifecycle_branch_freeze<E: HostEvidence + DeserializeOwned>(
        &mut self,
        work: &SourceWork,
        context: &AuthenticatedCenterContext,
        proposal: (
            &FullCaptureWorkRequest,
            &crate::application::branching::BranchSnapshot,
        ),
        now_ms: i64,
        crashes: &mut impl CrashInjector,
    ) -> Result<(BranchFreezeRequest, bool), JournalError> {
        let (full, roster) = proposal;
        let active = self.active_host_epoch.clone();
        let tx = crate::controller::transaction::WorldTransaction::begin(
            &mut self.journal.connection,
            &self.committed_world,
        )?;
        let inbox = super::super::super::codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        authenticated(&inbox, work.request(), context)?;
        let (s, e) = inbox.find(work.request())?.ok_or(JournalError::Conflict)?;
        if inbox.sessions[s].entries[e].branch_snapshot.as_deref() != Some(roster) {
            return Err(JournalError::Conflict);
        }
        let mut sources = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        if snapshot::current::<E>(
            &tx,
            &self.namespace,
            work.request(),
            now_ms,
            snapshot::CurrentSource {
                world: &tx.world(),
                inbox: &inbox,
                limits: &sources.config,
                active: active.as_ref(),
            },
        )? != *work
        {
            return Err(JournalError::Conflict);
        }
        let record = sources
            .records
            .iter_mut()
            .find(|entry| entry.work == *work)
            .ok_or(JournalError::Conflict)?;
        if record.capture.is_some() || record.observation.is_none() {
            return Err(JournalError::Conflict);
        }
        validate::full_binding(record, full)?;
        let expected = freeze_request(&tx, work, full)?;
        if BranchFreezeRequest::for_capture(full, work.anchor.native.generation, roster)?.as_ref()
            != Some(&expected)
            || roster.unload() != work.request()
        {
            return Err(JournalError::Conflict);
        }
        if let Some(saved) = &record.pending_branch_freeze {
            return if saved == &expected {
                Ok((expected, false))
            } else {
                Err(JournalError::Conflict)
            };
        }
        record.pending_branch_freeze = Some(expected.clone());
        save(&tx, &sources)?;
        crashes.hit(CrashPoint::BeforeCommit)?;
        tx.commit()?;
        crashes.hit(CrashPoint::AfterCommit)?;
        Ok((expected, true))
    }

    pub(crate) fn lifecycle_capture_profile(
        &self,
    ) -> Result<Option<PhysicalStorageProfile>, JournalError> {
        Ok(self
            .bounded_host_config()?
            .and_then(|config| config.physical_storage)
            .filter(|profile| {
                profile
                    .service_data
                    .iter()
                    .any(|service| service.on_demand_capture)
            }))
    }

    /// Accept the original Pause and fixed Full responsibility in one transaction.
    /// # Errors
    /// Changed source, request, deadline, profile or bounded capacity refuses.
    /// On-demand deployments require the application’s leased volume observation.
    pub fn admit_lifecycle_full_capture<E: HostEvidence + DeserializeOwned>(
        &mut self,
        work: &SourceWork,
        context: &AuthenticatedCenterContext,
        full: &FullCaptureWorkRequest,
        now_ms: i64,
        crashes: &mut impl CrashInjector,
    ) -> Result<SourceWorkRecord, JournalError> {
        self.admit_lifecycle_full_capture_with_space::<E>(
            work,
            context,
            (full, None),
            now_ms,
            crashes,
        )
    }

    pub(crate) fn admit_lifecycle_full_capture_with_space<E: HostEvidence + DeserializeOwned>(
        &mut self,
        work: &SourceWork,
        context: &AuthenticatedCenterContext,
        proposal: (&FullCaptureWorkRequest, Option<CaptureAdmission>),
        now_ms: i64,
        crashes: &mut impl CrashInjector,
    ) -> Result<SourceWorkRecord, JournalError> {
        self.admit_lifecycle_frozen_full_capture::<E>(
            work,
            context,
            (proposal.0, proposal.1, None),
            now_ms,
            crashes,
        )
    }

    /// Commit the protected freeze receipt beside the original Pause and Full.
    /// # Errors
    /// Changed work, roster, physical receipt or original admission all refuse.
    pub(crate) fn admit_lifecycle_frozen_full_capture<E: HostEvidence + DeserializeOwned>(
        &mut self,
        work: &SourceWork,
        context: &AuthenticatedCenterContext,
        proposal: (
            &FullCaptureWorkRequest,
            Option<CaptureAdmission>,
            Option<&BranchFreezeReceipt>,
        ),
        now_ms: i64,
        crashes: &mut impl CrashInjector,
    ) -> Result<SourceWorkRecord, JournalError> {
        let (full, physical, freeze) = proposal;
        let observation_missing = physical.is_none() && self.lifecycle_capture_profile()?.is_some();
        let local = work.anchor.local;
        let operation = self.next_operation_id(local.sandbox);
        let active = self.active_host_epoch.clone();
        let tx = crate::controller::transaction::WorldTransaction::begin(
            &mut self.journal.connection,
            &self.committed_world,
        )?;
        let mut inbox =
            super::super::super::codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        authenticated(&inbox, work.request(), context)?;
        let (session, entry) = inbox.find(work.request())?.ok_or(JournalError::Conflict)?;
        if inbox.sessions[session].entries[entry]
            .unload_resolution
            .is_some()
            || inbox.sessions[session].entries[entry]
                .branch_snapshot
                .is_some()
                != freeze.is_some()
        {
            return Err(JournalError::Conflict);
        }
        let mut sources = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let i = sources
            .records
            .iter()
            .position(|r| r.work == *work)
            .ok_or(JournalError::Conflict)?;
        if let Some(old) = &sources.records[i].capture {
            if old.full != *full || old.branch_freeze.as_ref() != freeze {
                return Err(JournalError::Conflict);
            }
            return Ok(sources.records[i].clone());
        }
        if observation_missing {
            return Err(JournalError::ControllerBusy);
        }
        let current = snapshot::current::<E>(
            &tx,
            &self.namespace,
            work.request(),
            now_ms,
            snapshot::CurrentSource {
                world: &tx.world(),
                inbox: &inbox,
                limits: &sources.config,
                active: active.as_ref(),
            },
        )?;
        if current != *work || sources.records[i].observation.is_none() || !full.valid() {
            return Err(JournalError::UnresolvedAction);
        }
        validate::full_binding(&sources.records[i], full)?;
        match (freeze, &sources.records[i].pending_branch_freeze) {
            (None, None) => (),
            (Some(receipt), Some(saved))
                if receipt.confirms(saved) && *saved == freeze_request(&tx, work, full)? =>
            {
                ()
            }
            _ => {
                return Err(JournalError::Conflict);
            }
        }
        let reserved_material_bytes = reserve_material(&sources, full, physical)?;

        let operation = operation?;
        let (s, e) = inbox.find(work.request())?.ok_or(JournalError::Conflict)?;
        crate::controller::storage::apply(
            &tx,
            &self.namespace,
            core::ControllerInput::Request(core::Request::Pause(core::PauseRequest {
                actor: core::Actor::Tenant(local.owner),
                sandbox: local.sandbox,
                operation,
            })),
        )?;
        inbox.sessions[s].entries[e].local_operation = Some(operation);
        super::super::super::codec::save(&tx, &inbox)?;
        sources.records[i].pending_branch_freeze = None;
        sources.records[i].capture = Some(CaptureWork {
            operation,
            reserved_material_bytes,
            full: full.clone(),
            action: None,
            worker: None,
            completed: None,
            material_bytes: None,
            branch_freeze: freeze.cloned(),
            end: None,
        });
        save(&tx, &sources)?;
        crashes.hit(CrashPoint::BeforeCommit)?;
        tx.commit()?;
        crashes.hit(CrashPoint::AfterCommit)?;
        Ok(sources.records[i].clone())
    }
}

fn freeze_request(
    tx: &rusqlite::Connection,
    work: &SourceWork,
    full: &FullCaptureWorkRequest,
) -> Result<BranchFreezeRequest, JournalError> {
    let native = &work.anchor.native;
    let snapshot = crate::controller::branching::observe_branch_snapshot(
        tx,
        work.request(),
        work.anchor.local.sandbox,
        native.current_vm.ok_or(JournalError::CorruptStore)?,
        native.generation,
    )?;
    BranchFreezeRequest::for_capture(full, native.generation, &snapshot)?
        .ok_or(JournalError::Conflict)
}

fn reserve_material(
    sources: &codec::Sources,
    full: &FullCaptureWorkRequest,
    physical: Option<CaptureAdmission>,
) -> Result<u64, JournalError> {
    let reserved_material_bytes = reservation(full)?;
    let mut held_physical = CapturePhysicalBytes::default();
    let held = sources.records.iter().try_fold(0_u64, |sum, r| {
        let charge = super::super::retirement::material_charge(r)?;
        if physical.is_some() && charge != 0 {
            let prior = r.full_capture().ok_or(JournalError::CorruptStore)?;
            held_physical = held_physical.checked_add(CapturePhysicalBytes::for_capture(prior)?)?;
        }
        sum.checked_add(charge)
            .ok_or(JournalError::MaintenanceCapacity)
    })?;
    let total = held
        .checked_add(reserved_material_bytes)
        .ok_or(JournalError::MaintenanceCapacity)?;
    if total > sources.config.max_material_bytes {
        // Only this same-transaction, definite material refusal carries
        // the pre-admission guarantee. Overflow and later storage/commit
        // failures retain their original classification.
        return Err(JournalError::CaptureMaterialQuotaExceeded);
    }

    if let Some(admission) = physical
        && !admission.fits(held_physical, CapturePhysicalBytes::for_capture(full)?)?
    {
        return Err(JournalError::CaptureMaterialQuotaExceeded);
    }

    Ok(reserved_material_bytes)
}
