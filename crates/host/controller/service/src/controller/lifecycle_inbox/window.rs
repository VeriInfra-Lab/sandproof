//! Original bounded per-position confirmation and retirement, on the same SQL
//! connection. No native work or host effects are performed by these methods.
use super::super::deltabox_guard::{
    WindowBranchAction, WindowFencedExitAction, WindowTerminalHookDecision,
    decide_window_terminal_hooks,
};
use super::{ControllerJournal, LifecycleRetentionLane, access, authenticated, codec};
use crate::controller::transaction::WorldTransaction;
use crate::{CrashInjector, CrashPoint, JournalError};
use sandproof_protocol::{
    internal::NodeIdentity,
    lifecycle::{
        AuthenticatedCenterContext, ClosedLifecycleWindow, ConfirmedLifecycleResult,
        LifecycleWindowClose, TerminalLifecycleObservation, TerminalStatus,
    },
};

fn checked_result(result: &TerminalLifecycleObservation) -> Result<(), JournalError> {
    if result.status != TerminalStatus::Cleaned
        || !result.matches_request(&result.request)
        || serde_json::to_vec(result)?.len() > 8192
    {
        return Err(JournalError::Conflict);
    }
    Ok(())
}

impl ControllerJournal {
    pub(crate) fn is_recently_retired_terminal(
        &self,
        result: &TerminalLifecycleObservation,
        context: &AuthenticatedCenterContext,
    ) -> Result<bool, JournalError> {
        checked_result(result)?;
        let world = self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        codec::validate(&tx, &world)?;
        let inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        authenticated(&inbox, &result.request, context)?;
        let exact = inbox
            .lanes
            .iter()
            .any(|lane| lane.last_retired.as_ref() == Some(result));
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(exact)
    }

    /// Save the exact authenticated center confirmation only after independently
    /// rechecking our complete original cleanup facts. An input flag is no proof.
    /// # Errors
    /// Changed key/order, pending resources and uncertain commits refuse an ack.
    pub fn confirm_lifecycle_terminal(
        &mut self,
        result: &TerminalLifecycleObservation,
        context: &AuthenticatedCenterContext,
        crashes: &mut impl CrashInjector,
    ) -> Result<ConfirmedLifecycleResult, JournalError> {
        checked_result(result)?;
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let world = tx.world();
        codec::validate(&tx, &world)?;
        let mut inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        authenticated(&inbox, &result.request, context)?;
        if inbox
            .lanes
            .iter()
            .any(|lane| lane.last_retired.as_ref() == Some(result))
        {
            return Ok(ConfirmedLifecycleResult {
                result: result.clone(),
            });
        }
        if !access::destroy_cleaned(&tx, &world, &inbox, &result.request, context)? {
            return Err(JournalError::UnresolvedAction);
        }
        let (s, _) = inbox.find(&result.request)?.ok_or(JournalError::Conflict)?;
        inbox.sessions[s].confirmed_terminal = Some(result.clone());
        codec::save(&tx, &inbox)?;
        crashes.hit(CrashPoint::BeforeCommit)?;
        tx.commit()?;
        crashes.hit(CrashPoint::AfterCommit)?;
        Ok(ConfirmedLifecycleResult {
            result: result.clone(),
        })
    }

    /// Advance the original lane only after its exact durable confirmation and
    /// complete native cleanup/pin checks. Keeps one recent complete stamp.
    /// # Errors
    /// No absent row, newer frontier or caller success flag can retire a use.
    pub fn close_lifecycle_window(
        &mut self,
        request: &LifecycleWindowClose,
        context: &AuthenticatedCenterContext,
        crashes: &mut impl CrashInjector,
    ) -> Result<ClosedLifecycleWindow, JournalError> {
        checked_result(&request.terminal)?;
        let state = self.lifecycle_work_state(&request.terminal.request, context);
        if let Ok(state) = state.as_ref()
            && let Some(local) = state.local
            // Retired details have no create_options to probe. The original
            // bound native-retirement receipt is checked again below.
            && self.world()?.sandbox_record(local.sandbox).is_some()
            && self.host_slot_release_pinned(local.sandbox)?
        {
            return Err(JournalError::UnresolvedAction);
        }
        // A retired replay is checked by the complete recent stamp below, never
        // by treating this missing work-state lookup as proof of closure.
        if let Err(error) = state
            && !matches!(error, JournalError::Conflict)
        {
            return Err(error);
        }
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let world = tx.world();
        codec::validate(&tx, &world)?;
        let mut inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let terminal = &request.terminal;
        authenticated(&inbox, &terminal.request, context)?;
        let lane = inbox
            .lanes
            .iter()
            .find(|lane| lane.slot == terminal.request.retention.slot)
            .ok_or(JournalError::Conflict)?;
        let ack = ClosedLifecycleWindow {
            terminal: terminal.clone(),
            retired_through: terminal.request.retention.window,
        };
        if terminal.request.retention.window.get() <= lane.retired_through {
            return if lane.last_retired.as_ref() == Some(terminal) {
                Ok(ack)
            } else {
                Err(JournalError::Conflict)
            };
        }
        let (s, _) = inbox
            .find(&terminal.request)?
            .ok_or(JournalError::Conflict)?;
        if inbox.sessions[s].confirmed_terminal.as_ref() != Some(terminal)
            || lane.current_window != Some(terminal.request.retention.window)
            || !access::destroy_cleaned(&tx, &world, &inbox, &terminal.request, context)?
        {
            return Err(JournalError::UnresolvedAction);
        }
        run_window_terminal_hooks(&tx, &world, &inbox.sessions[s], terminal)?;
        let lane = inbox
            .lanes
            .iter_mut()
            .find(|lane| lane.slot == terminal.request.retention.slot)
            .ok_or(JournalError::Conflict)?;
        lane.retired_through = terminal.request.retention.window.get();
        lane.current_window = lane
            .retired_through
            .checked_add(1)
            .and_then(|next| next.try_into().ok());
        lane.last_retired = Some(terminal.clone());
        inbox.sessions.remove(s);
        inbox.owners.retain(|owner| {
            inbox
                .sessions
                .iter()
                .any(|session| session.owner == owner.external)
        });
        codec::save(&tx, &inbox)?;
        crashes.hit(CrashPoint::BeforeCommit)?;
        tx.commit()?;
        crashes.hit(CrashPoint::AfterCommit)?;
        Ok(ack)
    }

    /// # Errors
    /// Only the protected original node may read finite lane state.
    pub fn lifecycle_retention_lanes(
        &self,
        node: &NodeIdentity,
    ) -> Result<Vec<LifecycleRetentionLane>, JournalError> {
        let world = self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        codec::validate(&tx, &world)?;
        let inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        if &inbox.config.node != node {
            return Err(JournalError::Conflict);
        }
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(inbox.lanes)
    }
}

#[cfg(test)]
#[path = "window_tests.rs"]
mod tests;

impl ControllerJournal {
    /// Project the original authenticated terminal observation and absence of
    /// Restore preparation in one `SQLite` snapshot under the management lock.
    pub(crate) fn restore_ended_before_prepare(
        &self,
        root: &std::path::Path,
        dispatch: &sandproof_protocol::checkpoint::restore::RestoreDispatch,
        context: &AuthenticatedCenterContext,
    ) -> Result<Option<TerminalLifecycleObservation>, JournalError> {
        if !dispatch.valid()
            || dispatch.carrier.validate(context).is_err()
            || !self.checkpoint_material_node_is_current(&dispatch.carrier.node)
        {
            return Err(JournalError::Conflict);
        }
        let world = self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        codec::validate(&tx, &world)?;
        let inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        inbox.verify_context(context)?;
        let carrier = &dispatch.carrier;
        let terminal = if let Some(session) = inbox.sessions.iter().find(|session| {
            session.id == carrier.session && session.owner == carrier.operation.owner
        }) {
            if session.incarnation != Some(carrier.incarnation) {
                return Err(JournalError::Conflict);
            }
            session.confirmed_terminal.as_ref()
        } else {
            inbox
                .lanes
                .iter()
                .filter_map(|lane| lane.last_retired.as_ref())
                .find(|terminal| dispatch.matches_terminal(terminal))
        };
        let result = match terminal {
            Some(terminal)
                if dispatch.matches_terminal(terminal)
                    && access::destroy_cleaned(
                        &tx,
                        &world,
                        &inbox,
                        &terminal.request,
                        context,
                    )?
                    && super::super::checkpoint_material::no_checkpoint_restore_work(
                        &tx,
                        root,
                        &dispatch.operation,
                    )? =>
            {
                Some(terminal.clone())
            }
            _ => None,
        };
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(result)
    }
}

#[cfg(unix)]
use super::super::checkpoint_material::fenced_exit::{self, PrepareAtExit};
#[cfg(unix)]
use sandproof_protocol::lifecycle::ContentDigest;

#[cfg(unix)]
impl ControllerJournal {
    /// Close only an already fenced original Restore reader after confirmed
    /// native carrier retirement. The trusted adapter reconstructs the
    /// original private plan from the immutable, retired binding.
    ///
    /// # Errors
    /// Changed identity, preparation rights or an uncertain commit cannot
    /// establish a different release.
    pub fn finish_fenced_restore_after_terminal(
        &mut self,
        root: &std::path::Path,
        dispatch: &sandproof_protocol::checkpoint::restore::RestoreDispatch,
        terminal: &TerminalLifecycleObservation,
        context: &AuthenticatedCenterContext,
        project: impl FnOnce(
            &crate::FencedRestorePlanInput,
        ) -> Result<crate::application::CheckpointPreparation, JournalError>,
        crashes: &mut impl CrashInjector,
    ) -> Result<Option<crate::FencedRestoreTerminalReceipt>, JournalError> {
        self.finish_original_restore_terminal(
            root,
            dispatch,
            (terminal, PrepareAtExit::Unprepared),
            context,
            project,
            crashes,
        )
        .map(|result| result.map(|receipt| receipt.settlement))
    }

    /// Settle an issued original Restore after physical retirement. A caller
    /// that received Prepared binds its exact digest. Without a known digest,
    /// the result distinguishes a durable Prepared from a lost guest reply.
    ///
    /// # Errors
    /// An identity mismatch, changed evidence or an uncertain commit prevents
    /// settlement and leaves the original operation responsible.
    pub fn finish_dispatched_restore_after_terminal(
        &mut self,
        root: &std::path::Path,
        dispatch: &sandproof_protocol::checkpoint::restore::RestoreDispatch,
        observation: (&TerminalLifecycleObservation, Option<ContentDigest>),
        context: &AuthenticatedCenterContext,
        project: impl FnOnce(
            &crate::FencedRestorePlanInput,
        ) -> Result<crate::application::CheckpointPreparation, JournalError>,
        crashes: &mut impl CrashInjector,
    ) -> Result<Option<crate::DispatchedRestoreTerminalReceipt>, JournalError> {
        let (terminal, expected) = observation;
        self.finish_original_restore_terminal(
            root,
            dispatch,
            (terminal, PrepareAtExit::Dispatched { expected }),
            context,
            project,
            crashes,
        )
    }

    fn finish_original_restore_terminal(
        &mut self,
        root: &std::path::Path,
        dispatch: &sandproof_protocol::checkpoint::restore::RestoreDispatch,
        observation: (&TerminalLifecycleObservation, PrepareAtExit),
        context: &AuthenticatedCenterContext,
        project: impl FnOnce(
            &crate::FencedRestorePlanInput,
        ) -> Result<crate::application::CheckpointPreparation, JournalError>,
        crashes: &mut impl CrashInjector,
    ) -> Result<Option<crate::DispatchedRestoreTerminalReceipt>, JournalError> {
        let (terminal, prepared) = observation;
        checked_result(terminal)?;
        if !dispatch.valid()
            || !dispatch.matches_terminal(terminal)
            || dispatch.carrier.validate(context).is_err()
            || !self.checkpoint_material_node_is_current(&dispatch.carrier.node)
        {
            return Err(JournalError::Conflict);
        }
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        let result = fenced_exit::finish(&tx, root, dispatch, terminal, prepared, project, || {
            let world = tx.world();
            codec::validate(&tx, &world)?;
            let inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
            authenticated(&inbox, &terminal.request, context)?;
            if inbox
                .lanes
                .iter()
                .any(|lane| lane.last_retired.as_ref() == Some(terminal))
            {
                return Ok(true);
            }
            let Some((index, _)) = inbox.find(&terminal.request)? else {
                return Ok(false);
            };
            let session = &inbox.sessions[index];
            Ok(session.confirmed_terminal.as_ref() == Some(terminal)
                && super::native_retirement::cleaned(session, &world)?)
        })?;
        if result.is_some() {
            crashes.hit(CrashPoint::BeforeCommit)?;
            tx.commit()?;
            crashes.hit(CrashPoint::AfterCommit)?;
        }
        Ok(result)
    }
}

fn run_window_terminal_hooks(
    tx: &WorldTransaction<'_>,
    world: &sandbox_controller_core::World,
    session: &super::model::Session,
    terminal: &TerminalLifecycleObservation,
) -> Result<(), JournalError> {
    let Some(local) = session.local else {
        let decision =
            decide_window_terminal_hooks(false, false, false, false, false, false, false);
        debug_assert_eq!(
            decision,
            WindowTerminalHookDecision {
                fenced_exit: WindowFencedExitAction::NoOp,
                branch: WindowBranchAction::NoOp,
            }
        );
        return Ok(());
    };
    let native_retired = super::native_retirement::cleaned(session, world)?;
    let (has_incarnation, has_release_witness, has_matching_fence, has_fenced_exit_schema) =
        if native_retired {
            #[cfg(unix)]
            let has_fenced_exit_schema = super::recording::any_sqlite_table_present(
                tx,
                &["host_checkpoint_restore_fenced_exit"],
            )?;
            #[cfg(not(unix))]
            let has_fenced_exit_schema = false;
            (false, false, false, has_fenced_exit_schema)
        } else {
            sandbox_controller_core::maintenance::retirement::validate_terminal_cleanup(
                world,
                local.sandbox,
            )
            .map_err(|_| JournalError::UnresolvedAction)?;
            #[cfg(unix)]
            {
                let incarnation_opt = session.incarnation;
                let release_opt = if incarnation_opt.is_some() {
                    super::super::checkpoint::release_witnesses(tx, world)?
                        .into_iter()
                        .find(|witness| witness.context.binding.sandbox == local.sandbox)
                } else {
                    None
                };
                let has_matching_fence =
                    if let (Some(incarnation), Some(release)) = (incarnation_opt, release_opt) {
                        super::super::checkpoint_material::fenced_exit::needs_native_retirement(
                            tx,
                            &terminal.request,
                            local,
                            incarnation,
                            release,
                        )?
                    } else {
                        false
                    };
                (
                    incarnation_opt.is_some(),
                    release_opt.is_some(),
                    has_matching_fence,
                    false,
                )
            }
            #[cfg(not(unix))]
            {
                (false, false, false, false)
            }
        };

    let fenced_decision = decide_window_terminal_hooks(
        true,
        native_retired,
        has_incarnation,
        has_release_witness,
        has_matching_fence,
        has_fenced_exit_schema,
        false,
    );
    match fenced_decision.fenced_exit {
        WindowFencedExitAction::NoOp => {}
        WindowFencedExitAction::RejectUnresolvedAction => {
            return Err(JournalError::UnresolvedAction);
        }
        WindowFencedExitAction::PreserveTerminal => {
            #[cfg(unix)]
            super::super::checkpoint_material::fenced_exit::preserve_terminal(tx, local, terminal)?;
        }
    }

    let branching_registered =
        super::recording::any_sqlite_table_present(tx, super::recording::BRANCHING_TABLES)?;
    let decision = decide_window_terminal_hooks(
        true,
        native_retired,
        has_incarnation,
        has_release_witness,
        has_matching_fence,
        has_fenced_exit_schema,
        branching_registered,
    );
    match decision.branch {
        WindowBranchAction::NoOp => {}
        WindowBranchAction::RetireClosedParent => {
            super::super::branching::retire_closed_parent(tx, local, &terminal.request)?;
        }
    }
    Ok(())
}
