//! Bounded original persisted inputs for the existing local work gate.
use super::{ControllerJournal, codec};
use crate::JournalError;
use sandbox_controller_core as core;
use sandproof_protocol::{
    internal::NodeIdentity,
    lifecycle::{AcceptedLifecycleIntent, LifecycleOperation},
};

impl ControllerJournal {
    /// Current, already received renewals without a committed application.
    /// Listing is not permission; apply rechecks the full original transaction.
    /// # Errors
    /// Wrong node and unreadable original authority refuse the scan.
    pub fn lifecycle_pending_renewals(
        &self,
        node: &NodeIdentity,
    ) -> Result<Vec<AcceptedLifecycleIntent>, JournalError> {
        let world = self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        codec::validate(&tx, &world)?;
        let inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        if &inbox.config.node != node {
            return Err(JournalError::Conflict);
        }
        let pending = inbox
            .sessions
            .iter()
            .filter(|session| !session.terminal)
            .filter_map(|session| {
                session.entries.iter().find(|entry| {
                    entry.intent.accepted_version == session.current_version
                        && entry.applied_deadline.is_none()
                        && matches!(
                            entry.intent.request.operation,
                            LifecycleOperation::Renew { .. }
                        )
                })
            })
            .map(|entry| entry.intent.clone())
            .collect();
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(pending)
    }

    pub(crate) fn recorded_lifecycle_context(
        &self,
        intent: &AcceptedLifecycleIntent,
        node: &NodeIdentity,
    ) -> Result<sandproof_protocol::lifecycle::AuthenticatedCenterContext, JournalError> {
        self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        let inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        if &inbox.config.node != node || inbox.find(intent)?.is_none() {
            return Err(JournalError::Conflict);
        }
        // This reuses an already persisted, received full input. It does not
        // authenticate a new network sender or authorize an unrecorded request.
        let context = inbox.config.context();
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(context)
    }

    /// Read current Create requests from the original finite inbox. Returned
    /// values authorize nothing: advance rechecks the same original request.
    /// This local worker reads its protected Node configuration, not new TLS.
    /// # Errors
    /// Missing/foreign configuration and corrupt mapped objects fail closed.
    pub fn lifecycle_pending_creates(
        &self,
        node: &NodeIdentity,
    ) -> Result<Vec<AcceptedLifecycleIntent>, JournalError> {
        let world = self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        let inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        if &inbox.config.node != node {
            return Err(JournalError::Conflict);
        }
        let mut pending = Vec::new();
        for session in &inbox.sessions {
            if session.terminal || session.refusal.is_some() {
                continue;
            }
            let entry = session
                .entries
                .iter()
                .find(|entry| entry.intent.accepted_version == session.current_version)
                .ok_or(JournalError::CorruptStore)?;
            if !matches!(
                entry.intent.request.operation,
                LifecycleOperation::Create { .. }
            ) {
                continue;
            }
            let needs_advance = if let Some(local) = session.local {
                let record = world
                    .sandbox_record(local.sandbox)
                    .ok_or(JournalError::CorruptStore)?;
                if record.owner != local.owner {
                    return Err(JournalError::CorruptStore);
                }
                !record.terminal
                    && record.phase == core::Phase::Starting
                    && matches!(record.current_operation,Some(operation)
                        if operation.id==local.operation && operation.kind==core::OperationKind::Create)
            } else {
                true
            };
            if needs_advance {
                pending.push(entry.intent.clone());
            }
        }
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(pending)
    }
}

/// Pure guard deciding whether a recorded `Unload` has already finished all
/// local workflow, VM/slot reclamation, and host-slot release steps so the
/// driver scheduler does not re-scan and spin on idle `Paused` sandboxes.
#[must_use]
#[allow(clippy::fn_params_excessive_bools, clippy::too_many_arguments)]
pub(crate) fn unload_completed_locally(
    terminal: bool,
    phase: core::Phase,
    has_current_vm: bool,
    has_net_slot: bool,
    has_durable_snapshot: bool,
    all_vms_reclaimed: bool,
    all_slots_reclaimed: bool,
    workflow_complete: bool,
    has_non_free_host_slot: bool,
) -> bool {
    !terminal
        && matches!(phase, core::Phase::Paused)
        && !has_current_vm
        && !has_net_slot
        && has_durable_snapshot
        && all_vms_reclaimed
        && all_slots_reclaimed
        && workflow_complete
        && !has_non_free_host_slot
}

impl ControllerJournal {
    /// Bounded current Unload intents from the original durable inbox.
    /// Already-completed Unloads (local `Paused`, all VMs/slots reclaimed,
    /// workflow complete, and host slot `Free`) are excluded so idle paused
    /// sandboxes do not trigger continuous scheduler polling.
    /// # Errors
    /// Missing/foreign protected registration or corrupted state refuses.
    pub fn lifecycle_pending_unloads(
        &self,
        node: &NodeIdentity,
    ) -> Result<Vec<AcceptedLifecycleIntent>, JournalError> {
        let world = self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        codec::validate(&tx, &world)?;
        let inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        if &inbox.config.node != node {
            return Err(JournalError::Conflict);
        }
        let host_slots = match super::super::bounded::config(&tx)? {
            Some(host) => super::super::bounded::validate_contexts(&tx, &world, &host)?,
            None => Vec::new(),
        };
        let mut pending = Vec::new();
        for s in &inbox.sessions {
            if s.terminal {
                continue;
            }
            let Some(e) = s.entries.iter().find(|e| {
                e.intent.accepted_version == s.current_version
                    && matches!(
                        e.intent.request.operation,
                        LifecycleOperation::Unload { .. }
                    )
                    && e.unload_resolution
                        .as_ref()
                        .is_none_or(|r| r.result().is_none())
            }) else {
                continue;
            };
            if let Some(local) = s.local {
                let row = world
                    .sandbox_record(local.sandbox)
                    .ok_or(JournalError::CorruptStore)?;
                if row.owner != local.owner {
                    return Err(JournalError::CorruptStore);
                }
                let resources = world.resource_index(local.sandbox);
                let all_vms_reclaimed = resources.vms.iter().all(|vm| {
                    world
                        .vm_record(*vm)
                        .is_some_and(|v| v.status == core::VmStatus::Reclaimed)
                });
                let all_slots_reclaimed = resources.slots.iter().all(|slot| {
                    world
                        .slot_record(*slot)
                        .is_some_and(|sl| sl.reclaimed && !sl.active)
                });
                let workflow_complete = matches!(
                    core::workflow::next_step(&world, local.sandbox),
                    core::workflow::WorkflowStep::Complete
                );
                let has_non_free_host_slot = host_slots.iter().any(|context| {
                    context.binding.sandbox == local.sandbox
                        && world
                            .maintenance_state()
                            .and_then(|state| state.host_slot(context.position))
                            .is_none_or(|slot| {
                                slot.phase != core::maintenance::slots::HostSlotPhase::Free
                            })
                });
                if unload_completed_locally(
                    row.terminal,
                    row.phase,
                    row.current_vm.is_some(),
                    row.net_slot.is_some(),
                    row.durable_snapshot.is_some(),
                    all_vms_reclaimed,
                    all_slots_reclaimed,
                    workflow_complete,
                    has_non_free_host_slot,
                ) {
                    continue;
                }
            }
            pending.push(e.intent.clone());
        }
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(pending)
    }
}

impl ControllerJournal {
    /// Current recorded Resume work from the bounded original inbox. Scanning
    /// grants no permission; admission and dispatch recheck the full request.
    /// # Errors
    /// A foreign node or inconsistent original durable state refuses the scan.
    pub fn lifecycle_pending_resumes(
        &self,
        node: &NodeIdentity,
    ) -> Result<Vec<AcceptedLifecycleIntent>, JournalError> {
        let world = self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        codec::validate(&tx, &world)?;
        let inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        if &inbox.config.node != node {
            return Err(JournalError::Conflict);
        }
        let mut pending = Vec::new();
        for session in &inbox.sessions {
            if session.terminal || session.refusal.is_some() {
                continue;
            }
            let entry = session
                .entries
                .iter()
                .find(|entry| entry.intent.accepted_version == session.current_version)
                .ok_or(JournalError::CorruptStore)?;
            if !matches!(
                entry.intent.request.operation,
                LifecycleOperation::Resume { .. }
            ) {
                continue;
            }
            let local = session.local.ok_or(JournalError::CorruptStore)?;
            let row = world
                .sandbox_record(local.sandbox)
                .ok_or(JournalError::CorruptStore)?;
            if row.owner != local.owner {
                return Err(JournalError::CorruptStore);
            }
            // An admitted Resume remains this same request/candidate. Completed
            // Running and terminal work are not re-admitted by the scheduler.
            if !row.terminal
                && (entry.local_operation.is_none()
                    || (row.phase == core::Phase::Starting
                        && row.current_operation.is_some_and(|operation| {
                            operation.kind == core::OperationKind::Resume
                                && Some(operation.id) == entry.local_operation
                        })))
            {
                pending.push(entry.intent.clone());
            }
        }
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(pending)
    }
}
