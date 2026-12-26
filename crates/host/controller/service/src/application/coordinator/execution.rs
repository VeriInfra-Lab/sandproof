//! Short journal decisions, one physical executor per logical sandbox, and
//! shared host calls outside the application lock. The outbox remains durable.
use super::{
    ApplicationError, ControllerApplication, ControllerHost, DataLease, Inner, NeverCrash, core,
    data_credentials, map_admission, map_journal, same_secret, token,
};
use std::sync::Arc;

pub(super) struct ActiveSandbox<'a, H: ControllerHost> {
    application: &'a ControllerApplication<H>,
    sandbox: core::SandboxId,
}
pub(super) struct ActiveSession<'a, H: ControllerHost> {
    application: &'a ControllerApplication<H>,
    session: String,
}
impl<H: ControllerHost> Drop for ActiveSession<'_, H> {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.application.inner.lock() {
            inner.active_sessions.remove(&self.session);
        }
    }
}
impl<H: ControllerHost> Drop for ActiveSandbox<'_, H> {
    fn drop(&mut self) {
        // A host panic happens outside this mutex. Persistent Dispatched rows
        // remain unresolved even after this process-local occupancy disappears.
        if let Ok(mut inner) = self.application.inner.lock() {
            inner.active_sandboxes.remove(&self.sandbox);
        }
    }
}

impl<H: ControllerHost> ControllerApplication<H> {
    pub(super) fn acquire_lifecycle_session(
        &self,
        intent: &sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        context: &sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    ) -> Result<Option<ActiveSession<'_, H>>, ApplicationError> {
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        let state = inner
            .journal
            .lifecycle_work_state(intent, context)
            .map_err(map_journal)?;
        if !state.current || state.terminal {
            return Ok(None);
        }
        let session = intent
            .request
            .binding
            .session
            .as_protocol_id()
            .as_str()
            .to_owned();
        if !inner.active_sessions.insert(session.clone()) {
            return Err(ApplicationError::Busy);
        }
        Ok(Some(ActiveSession {
            application: self,
            session,
        }))
    }
    /// Record deadlines before scheduling host work. No host operation or
    /// semaphore wait occurs while this authority lock is held.
    /// # Errors
    /// Invalid time and uncertain storage stop the scan without dropping work.
    pub fn accept_due_work(&self) -> Result<(), ApplicationError> {
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        let now = self.clock.now_ms()?;
        inner
            .journal
            .abort_due_startups(now, &mut NeverCrash)
            .map_err(map_admission)?;
        for sandbox in inner.journal.due_lifetimes(now).map_err(map_admission)? {
            let operation = super::next_operation(&inner.journal, sandbox)?;
            let result = inner
                .journal
                .accept_expiry(sandbox, operation, now, &mut NeverCrash);
            if result.is_ok()
                || matches!(
                    result,
                    Err(crate::AdmissionError::Journal(
                        crate::JournalError::CommitUncertain(_)
                    ))
                )
            {
                inner.revoke_data(sandbox);
            }
            result.map_err(map_admission)?;
        }
        Ok(())
    }

    /// A finite scan of native responsibility; never a second authoritative
    /// queue. The boolean selects a reserved termination/cleanup work budget.
    /// # Errors
    /// Fenced or invalid authority refuses the complete scan.
    pub fn pending_workflows(&self) -> Result<Vec<(core::SandboxId, bool)>, ApplicationError> {
        let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        let world = inner.journal.world().map_err(map_journal)?;
        let reclaimed = world
            .sandbox_records()
            .iter()
            .filter_map(|(sandbox, _)| {
                runtime_resources_reclaimed(&world, *sandbox).then_some(*sandbox)
            })
            .collect::<std::collections::BTreeSet<_>>();
        let pending_release = inner
            .journal
            .host_slot_inventory()
            .map_err(map_journal)?
            .into_iter()
            .filter_map(|(context, phase)| {
                (phase != core::maintenance::slots::HostSlotPhase::Free)
                    .then_some(context.binding.sandbox)
            })
            .collect::<std::collections::BTreeSet<_>>();
        Ok(world
            .sandbox_records()
            .iter()
            .filter_map(|(sandbox, record)| {
                let is_reclaimed = reclaimed.contains(sandbox);
                let is_pending_release = pending_release.contains(sandbox);
                let is_cleanup = record.terminal
                    || (matches!(record.phase, core::Phase::Paused)
                        && is_reclaimed
                        && is_pending_release);
                (!inner.active_sandboxes.contains(sandbox)
                    && (!is_reclaimed || is_pending_release)
                    && record.phase != core::Phase::Running)
                    .then_some((*sandbox, is_cleanup))
            })
            .collect())
    }

    pub(super) fn acquire_sandbox(
        &self,
        sandbox: core::SandboxId,
    ) -> Result<ActiveSandbox<'_, H>, ApplicationError> {
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        inner.journal.world().map_err(map_journal)?;
        if !inner.active_sandboxes.insert(sandbox) {
            return Err(ApplicationError::Busy);
        }
        Ok(ActiveSandbox {
            application: self,
            sandbox,
        })
    }

    fn prepare_execution(
        &self,
        sandbox: core::SandboxId,
        host: &H,
    ) -> Result<(), ApplicationError> {
        let initial = {
            let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            let world = inner.journal.world().map_err(map_journal)?;
            let record = world
                .sandbox_record(sandbox)
                .ok_or(ApplicationError::NotFound)?;
            if record.phase == core::Phase::Starting
                && !inner.journal.startup_epoch_ready().map_err(map_journal)?
            {
                return Err(ApplicationError::Busy);
            }
            if let Some((context, _)) = inner
                .journal
                .host_slot_inventory()
                .map_err(map_journal)?
                .into_iter()
                .find(|(context, phase)| {
                    context.binding.sandbox == sandbox
                        && *phase == core::maintenance::slots::HostSlotPhase::Occupied
                })
            {
                // Slot binding has a small cross-position identity reservation;
                // keep it serialized, never put launch/capture behind this lock.
                host.bind_host_slot(
                    &context,
                    super::recovery::can_install_host_slot_binding(&world, sandbox),
                )?;
            }
            if record.phase != core::Phase::Starting || record.terminal {
                return Ok(());
            }
            let options = inner
                .journal
                .create_options(sandbox)
                .map_err(map_admission)?;
            let registered = inner
                .journal
                .data_credential(sandbox)
                .map_err(map_journal)?;
            let key = core::OperationKey {
                sandbox,
                operation: record
                    .current_operation
                    .ok_or(ApplicationError::OutcomeUnknown)?
                    .id,
            };
            let unclaimed = world.effect_ids().iter().all(|effect| {
                world
                    .logical_effect(&effect.logical)
                    .is_none_or(|logical| logical.origin != core::EffectOrigin::Operation(key))
                    || world.effect_status(effect) == Some(core::EffectStatus::Committed)
            });
            let launch_target = inner
                .journal
                .lifecycle_launch_target(key)
                .map_err(map_journal)?;
            (
                options,
                registered,
                unclaimed,
                record.generation,
                key,
                launch_target,
            )
        };
        let (options, registered, unclaimed, generation, key, launch_target) = initial;
        if registered.is_none() && !unclaimed {
            return Err(ApplicationError::OutcomeUnknown);
        }
        if !host.has_lifecycle_launch_config(sandbox, generation, &options, &launch_target)? {
            if registered.is_some() || !unclaimed {
                return Err(ApplicationError::OutcomeUnknown);
            }
            host.put_lifecycle_launch_config(
                sandbox,
                generation,
                &token()?,
                &options,
                &launch_target,
            )?;
        }
        let secret = host.token_for(sandbox, generation)?;
        let digest = data_credentials::digest(&secret)?;
        self.register_prepared_credential(
            key,
            generation,
            &options,
            &launch_target,
            digest,
            unclaimed,
        )
    }

    fn register_prepared_credential(
        &self,
        key: core::OperationKey,
        generation: core::Generation,
        options: &crate::CreateOptions,
        launch_target: &crate::application::LifecycleLaunchTarget,
        digest: [u8; 32],
        unclaimed: bool,
    ) -> Result<(), ApplicationError> {
        let sandbox = key.sandbox;
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        if &inner
            .journal
            .create_options(sandbox)
            .map_err(map_admission)?
            != options
        {
            return Err(ApplicationError::OutcomeUnknown);
        }
        let world = inner.journal.world().map_err(map_journal)?;
        if world.sandbox_record(sandbox).is_none_or(|record| {
            record.generation != generation
                || record
                    .current_operation
                    .is_none_or(|operation| operation.id != key.operation)
        }) || inner
            .journal
            .lifecycle_launch_target(key)
            .map_err(map_journal)?
            != *launch_target
        {
            return Err(ApplicationError::OutcomeUnknown);
        }
        match inner
            .journal
            .data_credential(sandbox)
            .map_err(map_journal)?
        {
            Some((stored_generation, stored))
                if stored_generation == generation && same_secret(&stored, &digest) =>
            {
                Ok(())
            }
            None if unclaimed => inner
                .journal
                .register_data_credential(sandbox, generation, digest, &mut NeverCrash)
                .map_err(map_journal),
            Some(_) | None => Err(ApplicationError::OutcomeUnknown),
        }
    }

    fn prepare_workflow_turn(&self, sandbox: core::SandboxId) -> Result<Arc<H>, ApplicationError> {
        let host = {
            let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            inner
                .journal
                .close_released_lifecycle_execution(sandbox, &mut NeverCrash)
                .map_err(map_journal)?;
            Arc::clone(&inner.host)
        };
        self.prepare_unload_drain(sandbox, host.as_ref())?;
        self.prepare_execution(sandbox, host.as_ref())?;
        self.reconcile_current_actions(sandbox, host.as_ref())?;
        self.prepare_original_continue_if_ended(sandbox, host.as_ref())?;
        Ok(host)
    }

    /// One bounded turn for an original sandbox. Host I/O uses the same shared
    /// host; no global management or host mutex is held during execution.
    /// # Errors
    /// Active, uncertain and conflicting responsibility stays durable; no
    /// absent in-process worker is interpreted as absence of physical effects.
    pub fn advance_current_workflow(
        &self,
        sandbox: core::SandboxId,
    ) -> Result<bool, ApplicationError> {
        let _active = self.acquire_sandbox(sandbox)?;
        let host = self.prepare_workflow_turn(sandbox)?;
        let mut progressed = false;
        for _ in 0..128 {
            self.observe_capture_ends(sandbox, host.as_ref())?;
            // The failed Pause can have no reserved snapshot. Publish its exact
            // acknowledged continuation before the ordinary Pause scheduler
            // considers reserving one on the already closed plan.
            if let Some(published) =
                self.publish_original_continue_if_ready(sandbox, host.as_ref())?
            {
                return Ok(published);
            }
            let action = {
                let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
                inner
                    .journal
                    .abort_due_startups(self.clock.now_ms()?, &mut NeverCrash)
                    .map_err(map_admission)?;
                let world = inner.journal.world().map_err(map_journal)?;
                match core::workflow::next_step(&world, sandbox) {
                    core::workflow::WorkflowStep::Apply(input) => {
                        inner
                            .journal
                            .apply(*input, &mut NeverCrash)
                            .map_err(map_journal)?;
                        progressed = true;
                        continue;
                    }
                    core::workflow::WorkflowStep::Claim => {
                        let Some(action) = inner
                            .journal
                            .claim_next(Some(sandbox), &mut NeverCrash)
                            .map_err(map_journal)?
                        else {
                            // Epoch/unresolved guards in the authoritative claim
                            // may veto the preview. Yield instead of busy-spinning.
                            return Ok(false);
                        };
                        action
                    }
                    core::workflow::WorkflowStep::PublishRunning => {
                        inner
                            .journal
                            .publish_running_at(
                                sandbox,
                                self.clock.publication_ms().map_err(map_journal)?,
                                &mut NeverCrash,
                            )
                            .map_err(map_journal)?;
                        progressed = true;
                        continue;
                    }
                    core::workflow::WorkflowStep::Complete => {
                        drop(inner);
                        return Ok(self.release_current_slot(sandbox, host.as_ref())? || progressed);
                    }
                    core::workflow::WorkflowStep::Blocked => {
                        drop(inner);
                        if self.prepare_original_continue_if_ended(sandbox, host.as_ref())? {
                            progressed = true;
                            continue;
                        }
                        return Ok(self
                            .publish_original_continue_if_ready(sandbox, host.as_ref())?
                            .unwrap_or(false));
                    }
                }
            };
            let result = match self.execute_capture_action(host.as_ref(), &action) {
                Ok(result) => result,
                Err(error) => {
                    if self.prepare_original_continue_if_ended(sandbox, host.as_ref())? {
                        progressed = true;
                        continue;
                    }
                    return Err(error);
                }
            };
            let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            if let Ok(receipt) = result {
                inner
                    .journal
                    .complete(&receipt, &mut NeverCrash)
                    .map_err(map_journal)?;
                progressed = true;
            } else {
                drop(inner);
                if self.prepare_original_continue_if_ended(sandbox, host.as_ref())? {
                    progressed = true;
                    continue;
                }
                return Ok(false);
            }
        }
        // A finite turn is a fairness bound, not a failure or a new job queue.
        Ok(false)
    }

    // The caller owns ActiveSandbox; host observations remain outside the lock.
    #[allow(clippy::too_many_lines)]
    fn reconcile_current_actions(
        &self,
        sandbox: core::SandboxId,
        host: &H,
    ) -> Result<(), ApplicationError> {
        // Reconciliation observes only original Dispatched/Unknown identities.
        // It cannot race an in-process worker: this turn owns the session gate.
        let uncertain = {
            let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            inner
                .journal
                .uncertain_actions()
                .map_err(map_journal)?
                .into_iter()
                .filter(|action| action.command.command().sandbox() == sandbox)
                .collect::<Vec<_>>()
        };
        for action in uncertain {
            let (should_observe, unlaunched_abort_permit, phase, sandbox_terminal) = {
                let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
                let world = inner.journal.world().map_err(map_journal)?;
                let Some(record) = world.sandbox_record(sandbox) else {
                    continue;
                };
                let permit =
                    if matches!(action.command.command(), core::Command::AbortPrepare { .. }) {
                        inner
                            .journal
                            .unlaunched_abort_permit(&action)
                            .map_err(map_journal)?
                    } else {
                        None
                    };
                let should_observe =
                    !(matches!(action.command.command(), core::Command::ActivateVm { .. })
                        && record.terminal);
                (should_observe, permit, record.phase, record.terminal)
            };
            let observed = if should_observe {
                self.observe_capture_action(host, &action)?
                    .and_then(|receipt| {
                        super::crash_dispatch::filter_observed_receipt(
                            action.command.command(),
                            receipt,
                            phase,
                            sandbox_terminal,
                        )
                    })
            } else {
                None
            };
            let Some(resolution) = ({
                let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
                let world = inner.journal.world().map_err(map_journal)?;
                super::crash_dispatch::resolve_crash_dispatch(
                    &inner.journal,
                    &world,
                    &action,
                    observed.is_some(),
                    unlaunched_abort_permit,
                )?
            }) else {
                continue;
            };
            let receipt = match resolution.route {
                super::crash_dispatch::CrashDispatchRoute::ObserveOnly => observed,
                super::crash_dispatch::CrashDispatchRoute::SafeResumeAction => {
                    match action.command.command() {
                        core::Command::InstallFence {
                            terminal: false, ..
                        } => {
                            host.reclaim_incomplete_open_fence(&action)?;
                            host.observe(&action)
                        }
                        core::Command::ActivateVm { .. } => {
                            if let Some(receipt) =
                                self.continue_original_activation(host, &action)?
                            {
                                Some(receipt)
                            } else if let Some(receipt) =
                                self.continue_restore_activation(host, &action)?
                            {
                                Some(receipt)
                            } else if resolution.journal_binding_matched {
                                host.reclaim_incomplete_activation(&action)?;
                                host.observe(&action)
                            } else {
                                None
                            }
                        }
                        core::Command::StopVm { .. }
                        | core::Command::CleanupVm { .. }
                        | core::Command::CleanupSlot { .. } => {
                            let Some((src_record, expected)) = resolution.capture_ctx else {
                                continue;
                            };
                            let full = src_record
                                .full_capture()
                                .ok_or(ApplicationError::OutcomeUnknown)?;
                            let _ = host
                                .execute_lifecycle_capture_action(
                                    &action,
                                    full,
                                    src_record.work.requirement(),
                                    src_record.capture_worker(),
                                    Some(&expected),
                                )
                                .map_err(|_| ApplicationError::Busy)?;
                            self.observe_capture_action(host, &action)?
                        }
                        _ => None,
                    }
                }
                super::crash_dispatch::CrashDispatchRoute::SafeCompensateFailLive => {
                    match action.command.command() {
                        core::Command::PrepareVm { .. } => {
                            host.reclaim_incomplete_prepare(&action)?;
                            self.observe_capture_action(host, &action)?
                        }
                        core::Command::ConfigureNetwork {
                            policy: core::NetworkPolicy::Ipv4 { .. },
                            ..
                        } => {
                            host.reclaim_incomplete_network(&action)?;
                            self.observe_capture_action(host, &action)?
                        }
                        _ => None,
                    }
                }
                super::crash_dispatch::CrashDispatchRoute::SafeAbortTerminal => {
                    match action.command.command() {
                        core::Command::InstallFence { terminal: true, .. } => {
                            host.reclaim_incomplete_terminal_fence(&action)?;
                            host.observe(&action)
                        }
                        core::Command::StopVm { .. } => {
                            host.reclaim_incomplete_stop(&action)?;
                            host.observe(&action)
                        }
                        core::Command::AbortPrepare { .. } => {
                            host.reclaim_incomplete_abort_prepare(&action)?;
                            host.observe(&action)
                        }
                        core::Command::CleanupVm { .. } => {
                            host.reclaim_incomplete_cleanup(&action)?;
                            host.observe(&action)
                        }
                        core::Command::CleanupSlot { .. } => {
                            let _ = host.execute(&action).map_err(|_| ApplicationError::Busy)?;
                            host.observe(&action)
                        }
                        _ => None,
                    }
                }
                super::crash_dispatch::CrashDispatchRoute::RejectInvalid => None,
            };
            if let Some(receipt) = receipt {
                let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
                // complete loads the latest World and validates the full action.
                // A terminal result can add physical facts, never grant access.
                inner
                    .journal
                    .reconcile_observed(&action, &receipt)
                    .map_err(map_journal)?;
            }
        }
        Ok(())
    }

    // The caller owns ActiveSandbox. All checks remain against original state;
    // no local boolean is accepted as proof of physical release.
    #[allow(clippy::too_many_lines)]
    fn release_current_slot(
        &self,
        sandbox: core::SandboxId,
        host: &H,
    ) -> Result<bool, ApplicationError> {
        let candidate = {
            let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            let world = inner.journal.world().map_err(map_journal)?;
            if !runtime_resources_reclaimed(&world, sandbox) {
                return Ok(world
                    .sandbox_record(sandbox)
                    .is_some_and(|r| r.phase == core::Phase::Running));
            }
            let Some((context, _)) = inner
                .journal
                .host_slot_inventory()
                .map_err(map_journal)?
                .into_iter()
                .find(|(c, p)| {
                    c.binding.sandbox == sandbox
                        && *p != core::maintenance::slots::HostSlotPhase::Free
                })
            else {
                return Ok(false);
            };
            inner.revoke_data(sandbox);
            let watches_dropped = watches_revoked_and_empty(&inner, sandbox);
            let lease_sc = inner
                .data_drains
                .get(&sandbox.0)
                .map(DataLease::strong_count);
            let lease_unk = inner
                .data_drains
                .get(&sandbox.0)
                .is_some_and(DataLease::is_unknown);
            let release_pinned = inner
                .journal
                .host_slot_release_pinned(sandbox)
                .map_err(map_journal)?;
            let routes_dropped = watches_dropped
                && !release_pinned
                && lease_sc.is_none_or(crate::application::data_drain::lease_routes_dropped);
            if !routes_dropped {
                return Ok(false);
            }
            let known_exit = lease_sc
                .is_some_and(|sc| crate::application::data_drain::lease_drained(sc, lease_unk));
            (context, known_exit)
        };
        let (context, known_exit) = candidate;
        let host_drained = if known_exit {
            false
        } else {
            super::recovery::host_routes_drained(host, &context)
        };
        {
            let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            let world = inner.journal.world().map_err(map_journal)?;
            let resources_reclaimed = runtime_resources_reclaimed(&world, sandbox);
            let watches_dropped = watches_revoked_and_empty(&inner, sandbox);
            let lease_sc = inner
                .data_drains
                .get(&sandbox.0)
                .map(DataLease::strong_count);
            let lease_unk = inner
                .data_drains
                .get(&sandbox.0)
                .is_some_and(DataLease::is_unknown);
            let release_pinned = inner
                .journal
                .host_slot_release_pinned(sandbox)
                .map_err(map_journal)?;
            if !permits_slot_release_drain(
                resources_reclaimed,
                watches_dropped,
                lease_sc,
                lease_unk,
                host_drained,
                release_pinned,
            ) || !inner
                .journal
                .host_slot_inventory()
                .map_err(map_journal)?
                .into_iter()
                .any(|(c, p)| c == context && p != core::maintenance::slots::HostSlotPhase::Free)
            {
                return Ok(false);
            }
            // This validates the full current context, terminal resource facts
            // and durable pins and commits Releasing before touching the host.
            inner
                .journal
                .begin_host_slot_release(context, &mut NeverCrash)
                .map_err(map_journal)?;
        }
        let unloaded = {
            let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            let world = inner.journal.world().map_err(map_journal)?;
            if world
                .sandbox_record(sandbox)
                .is_some_and(|r| r.phase == core::Phase::Paused && !r.terminal)
            {
                let record = inner
                    .journal
                    .lifecycle_capture_record(sandbox)
                    .map_err(map_journal)?
                    .ok_or(ApplicationError::OutcomeUnknown)?;
                let expected = inner
                    .journal
                    .committed_capture_expectation(&record.work)
                    .map_err(map_journal)?
                    .ok_or(ApplicationError::OutcomeUnknown)?;
                Some((record, expected))
            } else {
                None
            }
        };
        let backing = if let Some((record, expected)) = &unloaded {
            host.release_lifecycle_host_slot(
                &context,
                record
                    .full_capture()
                    .ok_or(ApplicationError::OutcomeUnknown)?,
                record.work.requirement(),
                expected,
            )?;
            None
        } else {
            host.release_host_slot_with_save_backing(&context)?
        };
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        if !local_routes_dropped(&inner, sandbox) {
            return Err(ApplicationError::OutcomeUnknown);
        }
        inner
            .journal
            .confirm_host_slot_release(context, backing.as_ref(), &mut NeverCrash)
            .map_err(map_journal)?;
        inner.data_revocations.remove(&sandbox.0);
        inner.restored_data_revocations.remove(&sandbox.0);
        inner.data_drains.remove(&sandbox.0);
        inner.original_data_drains.remove(&sandbox.0);
        inner.branch_data_pins.remove(&sandbox.0);
        Ok(true)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DispatchedRecoveryAction {
    Reject,
    ResumePostCommitUnload,
    ResumeTerminalCleanup,
}

/// Pure crash-recovery decision guard for an uncertain (`Dispatched` or
/// `OutcomeUnknown`) action whose initial read-only observation returned `None`.
///
/// Permits resuming idempotent execution ONLY when:
/// - `effect_status` is `Some(EffectStatus::Dispatched | EffectStatus::OutcomeUnknown)`;
/// - **Post-commit Unload (`ResumePostCommitUnload`)**: non-terminal sandbox,
///   `capture_commit == Some(CaptureCommit::Registered)`, `has_committed_expectation`,
///   `capture_action_matched`, and either `StopVm` in `Phase::Pausing` OR
///   `CleanupVm` / `CleanupSlot` in `Phase::Paused`;
/// - **Terminal cleanup (`ResumeTerminalCleanup`)**: terminal sandbox in
///   `Phase::Revoking | Phase::Destroyed`, `terminal_cleanup_matched`, and
///   `CleanupVm` / `CleanupSlot`.
///
/// Strictly forbids `StopVm` before `CaptureCommit::Registered` as well as
/// `FreezeVm`, `SealSnapshot`, `CommitSnapshot`, and all startup/fence commands.
#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
pub(crate) fn reconcile_dispatched_post_commit_action(
    command: &core::Command,
    effect_status: Option<core::EffectStatus>,
    phase: core::Phase,
    sandbox_terminal: bool,
    capture_commit: Option<core::capture::CaptureCommit>,
    has_committed_expectation: bool,
    capture_action_matched: bool,
    terminal_cleanup_matched: bool,
) -> DispatchedRecoveryAction {
    if !matches!(
        effect_status,
        Some(core::EffectStatus::Dispatched | core::EffectStatus::OutcomeUnknown)
    ) {
        return DispatchedRecoveryAction::Reject;
    }
    if sandbox_terminal {
        if matches!(phase, core::Phase::Revoking | core::Phase::Destroyed)
            && terminal_cleanup_matched
            && matches!(
                command,
                core::Command::CleanupVm { .. } | core::Command::CleanupSlot { .. }
            )
        {
            return DispatchedRecoveryAction::ResumeTerminalCleanup;
        }
        return DispatchedRecoveryAction::Reject;
    }
    if !matches!(
        capture_commit,
        Some(core::capture::CaptureCommit::Registered)
    ) || !has_committed_expectation
        || !capture_action_matched
    {
        return DispatchedRecoveryAction::Reject;
    }
    match command {
        core::Command::StopVm { .. } if matches!(phase, core::Phase::Pausing) => {
            DispatchedRecoveryAction::ResumePostCommitUnload
        }
        core::Command::CleanupVm { .. } | core::Command::CleanupSlot { .. }
            if matches!(phase, core::Phase::Paused) =>
        {
            DispatchedRecoveryAction::ResumePostCommitUnload
        }
        _ => DispatchedRecoveryAction::Reject,
    }
}

/// Pure slot-release drain guard: requires reclaimed resources, revoked/empty local watches,
/// dropped local lease pins, unpinned release, and either a known clean lease exit or explicit
/// host-side route-drain confirmation.
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn permits_slot_release_drain(
    resources_reclaimed: bool,
    all_watch_revoked_and_empty: bool,
    lease_strong_count: Option<usize>,
    lease_unknown: bool,
    host_routes_drained: bool,
    release_pinned: bool,
) -> bool {
    if !resources_reclaimed || !all_watch_revoked_and_empty || release_pinned {
        return false;
    }
    let routes_dropped = match lease_strong_count {
        Some(sc) => crate::application::data_drain::lease_routes_dropped(sc),
        None => true,
    };
    if !routes_dropped {
        return false;
    }
    let known_exit = match lease_strong_count {
        Some(sc) => crate::application::data_drain::lease_drained(sc, lease_unknown),
        None => false,
    };
    known_exit || host_routes_drained
}

pub(super) fn watches_revoked_and_empty<H: ControllerHost>(
    inner: &Inner<H>,
    sandbox: core::SandboxId,
) -> bool {
    inner
        .data_revocations
        .get(&sandbox.0)
        .is_none_or(|signals| {
            signals
                .iter()
                .all(|sender| *sender.borrow() && sender.receiver_count() == 0)
        })
}

pub(super) fn local_routes_dropped<H: ControllerHost>(
    inner: &Inner<H>,
    sandbox: core::SandboxId,
) -> bool {
    watches_revoked_and_empty(inner, sandbox)
        && inner
            .data_drains
            .get(&sandbox.0)
            .is_none_or(DataLease::routes_dropped)
}

/// Pure workflow resource-reclamation guard for `runtime_resources_reclaimed`:
/// returns `true` iff either the sandbox is in the reclaimed terminal set,
/// or it is terminal and `validate_terminal_cleanup` passes,
/// or it is non-terminal `Phase::Paused` with a `durable_snapshot`, all VMs
/// reclaimed, and all slots closed and reclaimed.
pub(crate) fn permits_workflow_resource_reclaimed(
    in_reclaimed_set: bool,
    row: Option<&core::SandboxRecord>,
    terminal_cleanup_ok: Option<bool>,
    all_vms_reclaimed: bool,
    all_slots_closed_and_reclaimed: bool,
) -> bool {
    if in_reclaimed_set {
        return true;
    }
    let Some(row) = row else {
        return false;
    };
    if row.terminal {
        return matches!(terminal_cleanup_ok, Some(true));
    }
    matches!(row.phase, core::Phase::Paused)
        && row.durable_snapshot.is_some()
        && all_vms_reclaimed
        && all_slots_closed_and_reclaimed
}

pub(super) fn runtime_resources_reclaimed(world: &core::World, sandbox: core::SandboxId) -> bool {
    let in_reclaimed_set = super::recovery::reclaimed_sandboxes(world).contains(&sandbox);
    let row = world.sandbox_record(sandbox);
    let terminal_cleanup_ok = row.and_then(|record| {
        record.terminal.then(|| {
            core::maintenance::retirement::validate_terminal_cleanup(world, sandbox).is_ok()
        })
    });
    let resources = world.resource_index(sandbox);
    let all_vms_reclaimed = resources.vms.iter().all(|vm| {
        world
            .vm_record(*vm)
            .is_some_and(|v| v.status == core::VmStatus::Reclaimed)
    });
    let all_slots_closed_and_reclaimed = resources.slots.iter().all(|slot| {
        world
            .slot_record(*slot)
            .is_some_and(|s| s.reclaimed && !s.active)
    });
    permits_workflow_resource_reclaimed(
        in_reclaimed_set,
        row,
        terminal_cleanup_ok,
        all_vms_reclaimed,
        all_slots_closed_and_reclaimed,
    )
}
