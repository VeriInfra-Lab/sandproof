//! One original recorded Unload, shared owner lock, and lock-free host I/O.
use super::{
    ApplicationError, ControllerApplication, ControllerHost, JournalError, NeverCrash, core,
    map_journal,
};
use crate::SourceWorkRecord;
use crate::capture::{CommittedCaptureExpectation, FullCaptureResult};

type CaptureActionContext = (SourceWorkRecord, Option<CommittedCaptureExpectation>);
use sandproof_protocol::{
    WorkAction, WorkReceipt,
    internal::NodeIdentity,
    lifecycle::{AcceptedLifecycleIntent, AuthenticatedCenterContext},
};

impl<H: ControllerHost> ControllerApplication<H> {
    /// Advance only this already recorded canonical Unload.
    /// # Errors
    /// Unknown work stays in the original SQL/outbox and is never reissued.
    pub fn advance_recorded_lifecycle_unload(
        &self,
        intent: &AcceptedLifecycleIntent,
        node: &NodeIdentity,
    ) -> Result<bool, ApplicationError> {
        self.advance_lifecycle_unload(intent, node, None)
    }

    /// Drive the exact original Unload with the roster accepted by the center.
    /// # Errors
    /// Unknown guest freeze, changed roster or old pins retain the same Unload.
    pub fn advance_recorded_frozen_lifecycle_unload(
        &self,
        intent: &AcceptedLifecycleIntent,
        node: &NodeIdentity,
        roster: &crate::application::branching::BranchSnapshot,
    ) -> Result<bool, ApplicationError> {
        if roster.unload() != intent {
            return Err(ApplicationError::OutcomeUnknown);
        }
        self.advance_lifecycle_unload(intent, node, Some(roster))
    }

    fn advance_lifecycle_unload(
        &self,
        intent: &AcceptedLifecycleIntent,
        node: &NodeIdentity,
        roster: Option<&crate::application::branching::BranchSnapshot>,
    ) -> Result<bool, ApplicationError> {
        let (context, saved_roster) = self.unload_drive_context(intent, node, roster)?;
        let roster = saved_roster.as_ref();
        let Some(_session) = self.acquire_lifecycle_session(intent, &context)? else {
            return Ok(false);
        };
        if self
            .inner
            .lock()
            .map_err(|_| ApplicationError::Busy)?
            .journal
            .lifecycle_original_continued_result(intent, &context)
            .map_err(map_journal)?
            .is_some()
        {
            return Ok(true);
        }
        if let Some(done) = self.advance_closed_unload(intent, &context)? {
            return Ok(done);
        }
        let record = match self.prepare_lifecycle_source_work(intent, &context) {
            Ok(record) => record,
            Err(error) => {
                return self.close_failed_unadmitted_unload(intent, &context, map_journal(error));
            }
        };
        let record = if record.observation.is_none() {
            match self.observe_lifecycle_source_work(&record.work, &context) {
                Ok(record) => record,
                Err(error) => {
                    return self.close_failed_unadmitted_unload(
                        intent,
                        &context,
                        map_journal(error),
                    );
                }
            }
        } else {
            record
        };
        if record.full_capture().is_none() {
            let host = {
                let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
                std::sync::Arc::clone(&inner.host)
            };
            let full = match host.propose_lifecycle_full(
                &record.work.pause_request().map_err(map_journal)?,
                record.work.requirement(),
                roster.is_some(),
            ) {
                Ok(full) => full,
                Err(error) => return self.close_failed_unadmitted_unload(intent, &context, error),
            };
            let freeze = if let Some(roster) = roster {
                Some(self.observe_or_dispatch_branch_freeze(
                    &record,
                    &context,
                    &full,
                    roster,
                    host.as_ref(),
                )?)
            } else {
                None
            };
            let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            let physical = Self::lifecycle_capture_admission(&inner)?;
            let now = self.clock.now_ms()?;
            let admitted = inner
                .journal
                .admit_lifecycle_frozen_full_capture::<H::Evidence>(
                    &record.work,
                    &context,
                    (&full, physical, freeze.as_ref()),
                    now,
                    &mut NeverCrash,
                )
                .map_err(map_journal);
            if admitted.is_ok() || matches!(admitted, Err(ApplicationError::OutcomeUnknown)) {
                inner.revoke_data(record.source_sandbox());
            }
            drop(inner);
            if let Err(error) = admitted {
                if freeze.is_some() {
                    return Err(error);
                }
                return self.close_failed_unadmitted_unload(intent, &context, error);
            }
        } else if let Some(roster) = roster
            && record
                .branch_freeze()
                .is_none_or(|freeze| freeze.request().members != roster.members())
        {
            return Err(ApplicationError::OutcomeUnknown);
        }
        let sandbox = self
            .lifecycle_work_state(intent, &context)
            .map_err(map_journal)?
            .local
            .ok_or(ApplicationError::OutcomeUnknown)?
            .sandbox;
        self.advance_current_workflow(sandbox)
    }

    fn unload_drive_context(
        &self,
        intent: &AcceptedLifecycleIntent,
        node: &NodeIdentity,
        roster: Option<&crate::application::branching::BranchSnapshot>,
    ) -> Result<
        (
            AuthenticatedCenterContext,
            Option<crate::application::branching::BranchSnapshot>,
        ),
        ApplicationError,
    > {
        let (context, saved_roster) = {
            let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            let context = inner
                .journal
                .recorded_lifecycle_context(intent, node)
                .map_err(map_journal)?;
            let saved_roster = inner
                .journal
                .recorded_branch_roster(intent, &context)
                .map_err(map_journal)?;
            (context, saved_roster)
        };
        if roster.is_some() && roster != saved_roster.as_ref() {
            return Err(ApplicationError::OutcomeUnknown);
        }
        Ok((context, saved_roster))
    }

    fn branch_freeze_drain_inputs(
        inner: &mut super::Inner<H>,
        sandbox: core::SandboxId,
    ) -> Result<(core::Phase, bool, bool, bool), ApplicationError> {
        inner.revoke_data(sandbox);
        let world = inner.journal.world().map_err(map_journal)?;
        let phase = world
            .sandbox_record(sandbox)
            .ok_or(ApplicationError::OutcomeUnknown)?
            .phase;
        let routes_and_pins_drained = super::execution::local_routes_dropped(inner, sandbox)
            && inner
                .branch_data_pins
                .get(&sandbox.0)
                .is_none_or(|branches| {
                    branches.values().all(super::branching::BranchPins::drained)
                });
        let lease_unknown = inner
            .data_drains
            .get(&sandbox.0)
            .is_some_and(crate::application::DataLease::is_unknown);
        let known_drained = inner
            .data_drains
            .get(&sandbox.0)
            .is_none_or(crate::application::DataLease::drained);
        Ok((phase, routes_and_pins_drained, lease_unknown, known_drained))
    }

    fn observe_or_dispatch_branch_freeze(
        &self,
        record: &SourceWorkRecord,
        context: &AuthenticatedCenterContext,
        full: &crate::capture::FullCaptureWorkRequest,
        roster: &crate::application::branching::BranchSnapshot,
        host: &H,
    ) -> Result<crate::capture::BranchFreezeReceipt, ApplicationError> {
        let sandbox = record.source_sandbox();
        let (slot, known_drained) = {
            let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            let (phase, routes_and_pins_drained, _, known_drained) =
                Self::branch_freeze_drain_inputs(&mut inner, sandbox)?;
            if !matches!(phase, core::Phase::Running | core::Phase::Pausing) {
                return Err(ApplicationError::OutcomeUnknown);
            }
            if !routes_and_pins_drained {
                return Err(ApplicationError::Busy);
            }
            let slot = inner
                .journal
                .host_slot_context(sandbox)
                .map_err(map_journal)?
                .ok_or(ApplicationError::OutcomeUnknown)?;
            (slot, known_drained)
        };
        let host_drained = if known_drained {
            false
        } else {
            host.data_gate_drained(&slot)?
        };
        if !known_drained && !host_drained {
            return Err(ApplicationError::Busy);
        }
        let (request, observe_only) = {
            let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            let (phase, routes_and_pins_drained, lease_unknown, _) =
                Self::branch_freeze_drain_inputs(&mut inner, sandbox)?;
            match decide_branch_freeze_action(
                phase,
                routes_and_pins_drained,
                lease_unknown,
                host_drained,
                record.branch_freeze().is_some(),
            ) {
                BranchFreezeAction::Reject => return Err(ApplicationError::OutcomeUnknown),
                BranchFreezeAction::WaitDrain => return Err(ApplicationError::Busy),
                BranchFreezeAction::Dispatch | BranchFreezeAction::ObserveReceipt => {}
            }
            if inner
                .journal
                .host_slot_context(sandbox)
                .map_err(map_journal)?
                != Some(slot)
            {
                return Err(ApplicationError::OutcomeUnknown);
            }
            let (request, dispatch) = inner
                .journal
                .prepare_lifecycle_branch_freeze::<H::Evidence>(
                    &record.work,
                    context,
                    (full, roster),
                    self.clock.now_ms()?,
                    &mut NeverCrash,
                )
                .map_err(map_journal)?;
            let observe_only = match decide_branch_freeze_action(
                phase,
                routes_and_pins_drained,
                lease_unknown,
                host_drained,
                !dispatch,
            ) {
                BranchFreezeAction::Reject => return Err(ApplicationError::OutcomeUnknown),
                BranchFreezeAction::WaitDrain => return Err(ApplicationError::Busy),
                BranchFreezeAction::ObserveReceipt => true,
                BranchFreezeAction::Dispatch => false,
            };
            (request, observe_only)
        };
        host.exchange_lifecycle_branch_freeze(
            &slot,
            &request,
            record.work.requirement(),
            observe_only,
        )
    }

    pub(super) fn execute_capture_action(
        &self,
        host: &H,
        action: &WorkAction<core::EffectId>,
    ) -> Result<Result<WorkReceipt<H::Evidence>, crate::WorkerTransportError>, ApplicationError>
    {
        if let Some((work, permit)) = self.original_continue_execution_context(action)? {
            return Ok(host.execute_lifecycle_original_continue(action, &work, &permit));
        }
        if let Some((work, permit)) = self.restore_execution_context(action)? {
            return Ok(host.execute_lifecycle_restore_action(action, &work, permit.as_ref()));
        }
        if let Some(permit) = self.unlaunched_abort_permit(action)? {
            return Ok(host
                .observe_unlaunched_abort(action, &permit)
                .ok_or(crate::WorkerTransportError::ReplyLost));
        }
        let Some((record, expected)) = self.capture_action_context(action)? else {
            return Ok(host.execute(action));
        };
        let full = record
            .full_capture()
            .ok_or(ApplicationError::OutcomeUnknown)?;
        if matches!(action.command.command(), core::Command::FreezeVm { .. })
            && let Some(saved) = record.branch_freeze()
        {
            let slot = self
                .inner
                .lock()
                .map_err(|_| ApplicationError::Busy)?
                .journal
                .host_slot_context(record.source_sandbox())
                .map_err(map_journal)?
                .ok_or(ApplicationError::OutcomeUnknown)?;
            let observed = host.exchange_lifecycle_branch_freeze(
                &slot,
                saved.request(),
                record.work.requirement(),
                true,
            )?;
            if &observed != saved {
                return Err(ApplicationError::OutcomeUnknown);
            }
        }
        if matches!(action.command.command(), core::Command::SealSnapshot { .. }) {
            let worker =
                host.prepare_lifecycle_capture_worker(action, full, record.work.requirement())?;
            let binding = worker.binding();
            let permit = {
                let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
                let context = inner
                    .journal
                    .recorded_lifecycle_context(record.work.request(), &full.pause.node)
                    .map_err(map_journal)?;
                let now = self.clock.now_ms()?;
                inner
                    .journal
                    .authorize_lifecycle_full_capture(
                        &record.work,
                        &context,
                        action,
                        binding,
                        now,
                        &mut NeverCrash,
                    )
                    .map_err(map_journal)?
            };
            return Ok(match worker.release(permit) {
                FullCaptureResult::Captured(receipt) => Ok(receipt),
                FullCaptureResult::UnknownCapture => Err(crate::WorkerTransportError::ReplyLost),
            });
        }
        if matches!(
            action.command.command(),
            core::Command::FreezeVm { .. }
                | core::Command::CommitSnapshot { .. }
                | core::Command::StopVm { .. }
                | core::Command::CleanupVm { .. }
                | core::Command::CleanupSlot { .. }
        ) {
            return Ok(host.execute_lifecycle_capture_action(
                action,
                full,
                record.work.requirement(),
                record.capture_worker(),
                expected.as_ref(),
            ));
        }
        Ok(host.execute(action))
    }
    pub(super) fn observe_capture_action(
        &self,
        host: &H,
        action: &WorkAction<core::EffectId>,
    ) -> Result<Option<WorkReceipt<H::Evidence>>, ApplicationError> {
        let continuation = {
            let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            inner
                .journal
                .lifecycle_original_continue_action_work(action)
                .map_err(map_journal)?
        };
        if let Some(work) = continuation {
            return Ok(host.observe_lifecycle_original_continue(action, &work));
        }
        let restore = {
            let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            inner
                .journal
                .lifecycle_restore_action_work(action)
                .map_err(map_journal)?
        };
        if let Some(work) = restore {
            return Ok(host.observe_lifecycle_restore_action(action, &work));
        }
        if let Some(permit) = self.unlaunched_abort_permit(action)? {
            return Ok(host.observe_unlaunched_abort(action, &permit));
        }
        let Some((record, expected)) = self.capture_action_context(action)? else {
            return Ok(host.observe(action));
        };
        let full = record
            .full_capture()
            .ok_or(ApplicationError::OutcomeUnknown)?;
        Ok(host.observe_lifecycle_capture_action(
            action,
            full,
            record.work.requirement(),
            record.capture_worker(),
            expected.as_ref(),
        ))
    }

    fn unlaunched_abort_permit(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<Option<crate::application::AbortUnlaunchedPermit>, ApplicationError> {
        let command = action.command.command();
        if !matches!(command, core::Command::AbortPrepare { .. }) {
            return Ok(None);
        }
        let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        let world = inner.journal.world().map_err(map_journal)?;
        let permit = inner
            .journal
            .unlaunched_abort_permit(action)
            .map_err(map_journal)?;
        let effect_status = world.effect_status(&action.command);
        let sandbox_terminal = world
            .sandbox_record(command.sandbox())
            .is_some_and(|record| record.terminal);
        if !permits_unlaunched_abort(command, effect_status, sandbox_terminal, permit.is_some()) {
            return Ok(None);
        }
        Ok(permit)
    }

    // Read routing data under the original short lock, then perform host I/O
    // only after this guard is dropped. Historical capture never captures a
    // later terminal Stop/Cleanup: those retain the original terminal fence.
    fn capture_action_context(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<Option<CaptureActionContext>, ApplicationError> {
        let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        let Some(record) = inner
            .journal
            .lifecycle_capture_action_record(action)
            .map_err(map_journal)?
        else {
            return Ok(None);
        };
        let world = inner.journal.world().map_err(map_journal)?;
        if !capture_action_matches(&world, &record, action) {
            return Ok(None);
        }
        let expected = if matches!(
            action.command.command(),
            core::Command::StopVm { .. }
                | core::Command::CleanupVm { .. }
                | core::Command::CleanupSlot { .. }
        ) {
            inner
                .journal
                .committed_capture_expectation(&record.work)
                .map_err(map_journal)?
        } else {
            inner
                .journal
                .sealed_capture_expectation(&record.work)
                .map_err(map_journal)?
        };
        Ok(Some((record, expected)))
    }
}

impl<H: ControllerHost> ControllerApplication<H> {
    /// Original authorized read; it cannot advance, rebuild or fabricate capture.
    /// # Errors
    /// Unknown clock/storage/current identity leaves the caller without success.
    pub fn observe_lifecycle_unloaded(
        &self,
        intent: &AcceptedLifecycleIntent,
        context: &AuthenticatedCenterContext,
    ) -> Result<sandproof_protocol::lifecycle::UnloadObservation, JournalError> {
        let inner = self
            .inner
            .lock()
            .map_err(|_| JournalError::ControllerBusy)?;
        let now = self
            .clock
            .now_ms()
            .map_err(|_| JournalError::UnresolvedAction)?;
        let continued = inner
            .journal
            .lifecycle_original_continued_result(intent, context)?;
        let outcome = if let Some(facts) = continued {
            sandproof_protocol::lifecycle::UnloadOutcome::OriginalContinued { facts }
        } else {
            inner
                .journal
                .lifecycle_unloaded(intent, context, now)?
                .map_or(
                    sandproof_protocol::lifecycle::UnloadOutcome::Pending,
                    |facts| sandproof_protocol::lifecycle::UnloadOutcome::Unloaded { facts },
                )
        };
        Ok(sandproof_protocol::lifecycle::UnloadObservation {
            request: intent.clone(),
            outcome,
        })
    }

    /// Read the authenticated capture receipt only after exact native release.
    /// # Errors
    /// Changed original roster or unknown release cannot supply a receipt.
    pub fn observe_branch_freeze_receipt(
        &self,
        intent: &AcceptedLifecycleIntent,
        context: &AuthenticatedCenterContext,
    ) -> Result<Option<crate::application::branching::BranchFreezeReceipt>, JournalError> {
        use sandproof_protocol::lifecycle::ContentDigest;
        use sha2::{Digest, Sha256};
        let observation = self.observe_lifecycle_unloaded(intent, context)?;
        if observation.outcome.unloaded().is_none() {
            return Ok(None);
        }
        let inner = self
            .inner
            .lock()
            .map_err(|_| JournalError::ControllerBusy)?;
        let state = inner.journal.lifecycle_work_state(intent, context)?;
        if !state.current || state.terminal {
            return Ok(None);
        }
        let sandbox = state.local.ok_or(JournalError::Conflict)?.sandbox;
        let roster = inner
            .journal
            .recorded_branch_roster(intent, context)?
            .ok_or(JournalError::Conflict)?;
        let frozen_members = roster.digest()?;
        let record = inner
            .journal
            .lifecycle_capture_record(sandbox)?
            .filter(|record| record.work.request() == intent)
            .ok_or(JournalError::Conflict)?;
        let receipt = record
            .branch_freeze()
            .filter(|receipt| receipt.request().roster_sha256 == frozen_members)
            .ok_or(JournalError::Conflict)?;
        Ok(Some(crate::application::branching::BranchFreezeReceipt {
            frozen_members,
            drained: ContentDigest::from_sha256(
                Sha256::digest(serde_json::to_vec(receipt)?).into(),
            ),
            observation,
        }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BranchFreezeAction {
    Reject,
    WaitDrain,
    ObserveReceipt,
    Dispatch,
}

/// Pure decision gate for `observe_or_dispatch_branch_freeze`:
/// requires `Phase::Running` or `Phase::Pausing`, waits for local/branch drain
/// (and host drain whenever `lease_unknown` is true), and distinguishes observing an
/// already-recorded freeze from dispatching a new freeze.
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn decide_branch_freeze_action(
    phase: core::Phase,
    routes_and_pins_drained: bool,
    lease_unknown: bool,
    host_drained: bool,
    has_receipt: bool,
) -> BranchFreezeAction {
    if !matches!(phase, core::Phase::Running | core::Phase::Pausing) {
        return BranchFreezeAction::Reject;
    }
    if !routes_and_pins_drained || (lease_unknown && !host_drained) {
        return BranchFreezeAction::WaitDrain;
    }
    if has_receipt {
        BranchFreezeAction::ObserveReceipt
    } else {
        BranchFreezeAction::Dispatch
    }
}

/// Pure unlaunched-abort eligibility gate for `unlaunched_abort_permit`:
/// permits observing an unlaunched abort iff the command is `AbortPrepare`,
/// the effect is in `Dispatched` or `OutcomeUnknown`, the sandbox is `terminal`,
/// and the journal issued an `AbortUnlaunchedPermit`.
pub(crate) fn permits_unlaunched_abort(
    command: &core::Command,
    effect_status: Option<core::EffectStatus>,
    sandbox_terminal: bool,
    journal_permit_present: bool,
) -> bool {
    matches!(command, core::Command::AbortPrepare { .. })
        && matches!(
            effect_status,
            Some(core::EffectStatus::Dispatched | core::EffectStatus::OutcomeUnknown)
        )
        && sandbox_terminal
        && journal_permit_present
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnloadDrainDecision {
    SkipNotPausing,
    BlockBusy,
    ProceedToFreeze,
}

/// Pure two-phase pre-freeze drain gate used by `prepare_unload_drain`:
/// in `Phase::Pausing`, `ProceedToFreeze` is permitted iff all local watch channels are
/// revoked with zero receivers, the local `DataLease` has no live pin (`strong_count == 1`),
/// all branch data pins are drained, the host data gate reports drained, and after re-locking
/// the host slot context is unchanged and branch data pins remain drained.
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn decide_pre_freeze_drain(
    phase: core::Phase,
    all_watch_revoked_and_empty: bool,
    lease_strong_count: Option<usize>,
    all_branch_pins_drained: bool,
    host_gate_drained: bool,
    context_unchanged_after_host: bool,
    branch_pins_still_drained: bool,
) -> UnloadDrainDecision {
    if phase != core::Phase::Pausing {
        return UnloadDrainDecision::SkipNotPausing;
    }
    let lease_dropped = match lease_strong_count {
        Some(sc) => crate::application::data_drain::lease_routes_dropped(sc),
        None => true,
    };
    if !all_watch_revoked_and_empty || !lease_dropped || !all_branch_pins_drained {
        return UnloadDrainDecision::BlockBusy;
    }
    if !host_gate_drained || !context_unchanged_after_host || !branch_pins_still_drained {
        return UnloadDrainDecision::BlockBusy;
    }
    UnloadDrainDecision::ProceedToFreeze
}

impl<H: ControllerHost> ControllerApplication<H> {
    pub(super) fn prepare_unload_drain(
        &self,
        sandbox: core::SandboxId,
        host: &H,
    ) -> Result<(), ApplicationError> {
        let (context, branches_drained) = {
            let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            let world = inner.journal.world().map_err(map_journal)?;
            let Some(record) = world.sandbox_record(sandbox) else {
                return Ok(());
            };
            if record.phase != core::Phase::Pausing {
                return Ok(());
            }
            inner.revoke_data(sandbox);
            let watches_dropped = super::execution::watches_revoked_and_empty(&inner, sandbox);
            let lease_dropped = inner
                .data_drains
                .get(&sandbox.0)
                .is_none_or(crate::application::DataLease::routes_dropped);
            let branches_drained = inner
                .branch_data_pins
                .get(&sandbox.0)
                .is_none_or(|branches| {
                    branches.values().all(super::branching::BranchPins::drained)
                });
            if !watches_dropped || !lease_dropped || !branches_drained {
                return Err(ApplicationError::Busy);
            }
            let context = inner
                .journal
                .host_slot_context(sandbox)
                .map_err(map_journal)?
                .ok_or(ApplicationError::OutcomeUnknown)?;
            (context, branches_drained)
        };
        let host_drained = host.data_gate_drained(&context)?;
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        let world = inner.journal.world().map_err(map_journal)?;
        let record = world
            .sandbox_record(sandbox)
            .ok_or(ApplicationError::OutcomeUnknown)?;
        let watches_still_dropped = super::execution::watches_revoked_and_empty(&inner, sandbox);
        let lease_sc_after = inner
            .data_drains
            .get(&sandbox.0)
            .map(crate::application::DataLease::strong_count);
        let ctx_same = inner
            .journal
            .host_slot_context(sandbox)
            .map_err(map_journal)?
            == Some(context);
        let branches_still_drained = inner
            .branch_data_pins
            .get(&sandbox.0)
            .is_none_or(|branches| branches.values().all(super::branching::BranchPins::drained));
        if decide_pre_freeze_drain(
            record.phase,
            watches_still_dropped,
            lease_sc_after,
            branches_drained,
            host_drained,
            ctx_same,
            branches_still_drained,
        ) != UnloadDrainDecision::ProceedToFreeze
        {
            return Err(ApplicationError::Busy);
        }
        // Leave old permits revoked permanently. A restored generation has
        // to install fresh pins after checking its own durable identities.
        inner.branch_data_pins.remove(&sandbox.0);
        Ok(())
    }
}

impl<H: ControllerHost> ControllerApplication<H> {
    /// # Errors
    /// Original protected node/authority must remain readable.
    pub fn lifecycle_pending_unloads(
        &self,
        node: &NodeIdentity,
    ) -> Result<Vec<AcceptedLifecycleIntent>, JournalError> {
        let inner = self
            .inner
            .lock()
            .map_err(|_| JournalError::ControllerBusy)?;
        let mut pending = inner.journal.lifecycle_pending_unloads(node)?;
        pending.retain(|i| {
            !inner
                .active_sessions
                .contains(i.request.binding.session.as_protocol_id().as_str())
        });
        Ok(pending)
    }
}

// CleanupVm deliberately has Maintenance origin in the original core (no
// epoch on that command). Bind it instead to the current nonterminal Paused
// operation and its original planned VM, never merely to a sandbox ID.
pub(super) fn capture_action_matches(
    world: &core::World,
    record: &SourceWorkRecord,
    action: &WorkAction<core::EffectId>,
) -> bool {
    let Some(logical) = world.logical_effect(&action.command.logical) else {
        return false;
    };
    let command = action.command.command();
    let sandbox = command.sandbox();
    let cleanup_target_ok = record.capture_operation().and_then(|operation| {
        let key = core::OperationKey { sandbox, operation };
        let plan = world.operation_plan(key)?;
        match *command {
            core::Command::CleanupVm { generation, vm, .. } => Some(
                cleanup_matches(world, key, logical.origin, generation)
                    && plan.vm == Some(vm)
                    && plan.stop_vms.contains(&vm),
            ),
            core::Command::CleanupSlot {
                generation, slot, ..
            } => Some(
                cleanup_matches(world, key, logical.origin, generation)
                    && plan.close_slots.contains(&slot),
            ),
            _ => None,
        }
    });
    matches_capture_action_identity(
        record.full_capture().is_some(),
        record.capture_operation(),
        command,
        action.command.attempt,
        &logical,
        cleanup_target_ok,
    )
}

fn command_sandbox(command: &core::Command) -> core::SandboxId {
    match *command {
        core::Command::InstallFence { sandbox, .. }
        | core::Command::PrepareVm { sandbox, .. }
        | core::Command::ConfigureNetwork { sandbox, .. }
        | core::Command::ActivateVm { sandbox, .. }
        | core::Command::FreezeVm { sandbox, .. }
        | core::Command::ApplyFilePolicy { sandbox, .. }
        | core::Command::SealSnapshot { sandbox, .. }
        | core::Command::CommitSnapshot { sandbox, .. }
        | core::Command::StopVm { sandbox, .. }
        | core::Command::AbortPrepare { sandbox, .. }
        | core::Command::CleanupVm { sandbox, .. }
        | core::Command::CleanupSlot { sandbox, .. } => sandbox,
    }
}

/// Pure capture-action routing identity guard:
/// requires a full capture record, exact `capture_operation`, matching
/// `current_attempt`, `EffectOrigin::Operation(key)` for `FreezeVm`/`SealSnapshot`/
/// `CommitSnapshot`/`StopVm`, and validated cleanup identity + plan target for
/// `CleanupVm`/`CleanupSlot`.
pub(crate) fn matches_capture_action_identity(
    has_full_capture: bool,
    capture_op: Option<core::OperationId>,
    command: &core::Command,
    action_attempt: core::AttemptNo,
    logical: &core::LogicalEffectRecord,
    cleanup_target_ok: Option<bool>,
) -> bool {
    let Some(operation) = capture_op else {
        return false;
    };
    if !has_full_capture || logical.current_attempt != action_attempt {
        return false;
    }
    let sandbox = command_sandbox(command);
    match *command {
        core::Command::FreezeVm { .. }
        | core::Command::SealSnapshot { .. }
        | core::Command::CommitSnapshot { .. }
        | core::Command::StopVm { .. } => match logical.origin {
            core::EffectOrigin::Operation(origin_key) => {
                origin_key.sandbox.0 == sandbox.0 && origin_key.operation.0 == operation.0
            }
            core::EffectOrigin::Maintenance(_) => false,
        },
        core::Command::CleanupVm { .. } | core::Command::CleanupSlot { .. } => {
            matches!(cleanup_target_ok, Some(true))
        }
        _ => false,
    }
}

fn cleanup_matches(
    world: &core::World,
    key: core::OperationKey,
    origin: core::EffectOrigin,
    generation: core::Generation,
) -> bool {
    let Some(row) = world.sandbox_record(key.sandbox) else {
        return false;
    };
    let Some(plan) = world.operation_plan(key) else {
        return false;
    };
    matches_cleanup_identity(key, origin, generation, row, plan)
}

/// Pure cleanup identity check for `CleanupVm` / `CleanupSlot`:
/// binds maintenance origin, nonterminal `Paused` sandbox row, exact current
/// operation, and exact generation on both `SandboxRecord` and `OperationPlan`.
pub(crate) fn matches_cleanup_identity(
    key: core::OperationKey,
    origin: core::EffectOrigin,
    generation: core::Generation,
    row: &core::SandboxRecord,
    plan: &core::OperationPlan,
) -> bool {
    let origin_matches = match origin {
        core::EffectOrigin::Maintenance(s) => s.0 == key.sandbox.0,
        core::EffectOrigin::Operation(_) => false,
    };
    let op_matches = match row.current_operation {
        Some(op) => op.id.0 == key.operation.0,
        None => false,
    };
    origin_matches
        && !row.terminal
        && matches!(row.phase, core::Phase::Paused)
        && op_matches
        && row.generation == generation
        && plan.key.sandbox.0 == key.sandbox.0
        && plan.key.operation.0 == key.operation.0
        && plan.generation == generation
}
