//! Original authoritative pending inputs and detached current Create queries.
//! Recorded never removes work or stands in for a current physical observation.
use crate::application::authority_error;
use crate::application::diagnostics::{
    self, Failure as DiagnosticFailure, Stage as DiagnosticStage,
};
use crate::lifecycle_policy::{
    AuthoritySaveOutcome, CreateObservationFinalizeDecision, CreateObservationReadinessDecision,
    CreateReadinessKind, LifecyclePhaseKind, ReconcileOperationKind, ReconcileTarget,
    RenewalCheckpointRouteDecision, TerminalConfirmDecision, TerminalObserveDecision,
    UnloadObserveDecision, WaitRunningDecision, WaitTerminalDecision,
    decide_create_observation_finalize, decide_create_observation_readiness,
    decide_reconcile_target, decide_reconcile_terminal_confirm,
    decide_reconcile_terminal_observation, decide_reconcile_unload_observation,
    decide_renewal_checkpoint_route, decide_wait_running_step, decide_wait_terminal_absent,
    decide_wait_terminal_present,
};
use crate::public_snapshot::{checkpoint_fenced, restored_fenced};
use crate::{
    AuthorityPort, CenterApplication, HostPort, NodeObservationPolicy, RenewalCheckpointView,
    TemplateProvider,
};
use sandproof_api::PortError;
use sandproof_center_core::{CenterState, DecisionError, Sandbox, SessionPhase};
use sandproof_center_store::authority::AuthorityError;
use sandproof_protocol::{
    TenantId,
    checkpoint::{TargetId, restore::RestoreRouteIdentity},
    lifecycle::{
        AcceptedLifecycleIntent, CreateObservation, CurrentCreateReadiness,
        LifecycleAccessIdentity, LifecycleOperation, SessionId,
    },
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Instant;

pub(crate) enum CurrentObservationError {
    Shared(PortError),
    Host(PortError),
    Superseded,
    Pending,
    Deadline,
}
impl From<PortError> for CurrentObservationError {
    fn from(error: PortError) -> Self {
        Self::Shared(error)
    }
}
impl CurrentObservationError {
    pub(crate) fn into_port(self) -> PortError {
        match self {
            Self::Shared(error) | Self::Host(error) => error,
            Self::Superseded => {
                diagnostics::emit(
                    DiagnosticStage::CreateObservationSuperseded,
                    DiagnosticFailure::Port(PortError::Busy),
                );
                PortError::Busy
            }
            Self::Pending => PortError::Busy,
            Self::Deadline => PortError::OutcomeUnknown,
        }
    }
}

pub(crate) const fn create_readiness_kind(
    readiness: &CurrentCreateReadiness,
) -> CreateReadinessKind {
    match readiness {
        CurrentCreateReadiness::Observed { .. } => CreateReadinessKind::Observed,
        CurrentCreateReadiness::Refused { .. } => CreateReadinessKind::Refused,
        CurrentCreateReadiness::Pending => CreateReadinessKind::Pending,
        CurrentCreateReadiness::NotCurrent => CreateReadinessKind::NotCurrent,
        CurrentCreateReadiness::NotRunning => CreateReadinessKind::NotRunning,
        CurrentCreateReadiness::Expired => CreateReadinessKind::Expired,
    }
}

fn renewal_checkpoint_route(
    view: &RenewalCheckpointView,
    current: &AcceptedLifecycleIntent,
) -> Result<Option<RestoreRouteIdentity>, CurrentObservationError> {
    let LifecycleOperation::Renew { incarnation, .. } = current.request.operation else {
        return match decide_renewal_checkpoint_route(false, 0, false) {
            RenewalCheckpointRouteDecision::UseOrdinaryListener => Ok(None),
            RenewalCheckpointRouteDecision::UseSelectedRoute
            | RenewalCheckpointRouteDecision::Pending => Err(CurrentObservationError::Pending),
        };
    };
    let binding = &current.request.binding;
    let identity = LifecycleAccessIdentity {
        protocol_version: sandproof_protocol::lifecycle::PROTOCOL_VERSION,
        center: current.center.clone(),
        node: binding.node.clone(),
        session: binding.session.clone(),
        operation: binding.key.clone(),
        accepted_version: current.accepted_version,
        incarnation,
    };
    let mut candidates = view.routes.iter().filter(|route| {
        matches!(route.execution.target, TargetId::Original { .. })
            && route.matches_parent(&identity)
            && !restored_fenced(&view.fences, route)
    });
    let route = candidates.next().cloned();
    let matching_unfenced_routes = match (&route, candidates.next().is_some()) {
        (None, _) => 0,
        (Some(_), false) => 1,
        (Some(_), true) => 2,
    };
    let checkpoint_is_fenced = if matching_unfenced_routes == 0 {
        checkpoint_fenced(&view.fences, &identity, None)
    } else {
        false
    };
    match decide_renewal_checkpoint_route(true, matching_unfenced_routes, checkpoint_is_fenced) {
        RenewalCheckpointRouteDecision::UseOrdinaryListener => Ok(None),
        RenewalCheckpointRouteDecision::UseSelectedRoute => Ok(route),
        RenewalCheckpointRouteDecision::Pending => Err(CurrentObservationError::Pending),
    }
}

impl<A: AuthorityPort, H: HostPort, T: TemplateProvider> CenterApplication<A, H, T> {
    /// The protected existing node clock/freshness policy is reused; setting it
    /// does not provision a profile or install a public route.
    /// # Errors
    /// Zero/unbounded/mismatched time policy remains refused.
    pub fn with_lifecycle_observation_policy(
        mut self,
        policy: NodeObservationPolicy,
    ) -> Result<Self, PortError> {
        policy.validate(self.config.poll_interval)?;
        self.lifecycle_observation_policy = Some(policy);
        Ok(self)
    }

    pub(crate) fn current_create_observation_attempt(
        &self,
        intent: &AcceptedLifecycleIntent,
    ) -> Result<CreateObservation, CurrentObservationError> {
        let deadline = self
            .reply_deadline()
            .map_err(CurrentObservationError::Shared)?;
        self.current_create_observation_before(intent, deadline)
    }

    pub(crate) fn current_create_observation_before(
        &self,
        intent: &AcceptedLifecycleIntent,
        deadline: Instant,
    ) -> Result<CreateObservation, CurrentObservationError> {
        let policy = self
            .lifecycle_observation_policy
            .ok_or(CurrentObservationError::Shared(PortError::Busy))?;
        // A Renew changes the current key/version, not the execution's Create
        // source. Query that original source and retain the real current value
        // in the response; never relabel Renew as another Create.
        let (state, checkpoint) =
            if matches!(intent.request.operation, LifecycleOperation::Renew { .. }) {
                self.renewal_observation_snapshot()?
            } else {
                (self.snapshot()?, None)
            };
        let original = original_create(&state, intent)?;
        let checkpoint_route = checkpoint
            .as_ref()
            .map(|view| renewal_checkpoint_route(view, intent))
            .transpose()?
            .flatten();
        let before = self.now().map_err(CurrentObservationError::Shared)?;
        let budget = time_left(deadline).map_err(|_| CurrentObservationError::Deadline)?;
        let view = match &checkpoint_route {
            Some(selected) => self
                .hosts
                .observe_checkpoint_create(original, selected, budget),
            None => self.hosts.observe_lifecycle_create(original, budget),
        }
        .map_err(CurrentObservationError::Host)?;
        let after = self.now().map_err(CurrentObservationError::Shared)?;
        let deadline_ok = time_left(deadline).is_ok();
        let readiness_kind = create_readiness_kind(&view.readiness);
        match decide_create_observation_readiness(
            before,
            after,
            deadline_ok,
            view.matches_request(original),
            view.current_request == *intent,
            readiness_kind,
        ) {
            CreateObservationReadinessDecision::FailClockRegression => {
                return Err(CurrentObservationError::Shared(PortError::OutcomeUnknown));
            }
            CreateObservationReadinessDecision::TimedOut => {
                return Err(CurrentObservationError::Deadline);
            }
            CreateObservationReadinessDecision::Superseded => {
                return Err(CurrentObservationError::Superseded);
            }
            CreateObservationReadinessDecision::AcceptRefused => return Ok(view),
            CreateObservationReadinessDecision::Pending => {
                diagnostics::emit(
                    DiagnosticStage::CreateObservationPending,
                    DiagnosticFailure::Port(PortError::Busy),
                );
                return Err(CurrentObservationError::Pending);
            }
            CreateObservationReadinessDecision::HostBusy => {
                let rejection = match &view.readiness {
                    CurrentCreateReadiness::NotCurrent => {
                        DiagnosticStage::CreateObservationNotCurrent
                    }
                    CurrentCreateReadiness::NotRunning => {
                        DiagnosticStage::CreateObservationNotRunning
                    }
                    CurrentCreateReadiness::Expired => DiagnosticStage::CreateObservationExpired,
                    _ => DiagnosticStage::CreateObservationPending,
                };
                diagnostics::emit(rejection, DiagnosticFailure::Port(PortError::Busy));
                return Err(CurrentObservationError::Host(PortError::Busy));
            }
            CreateObservationReadinessDecision::ProceedToFinalize => {}
        }
        self.finalize_create_observation(
            intent,
            deadline,
            policy,
            before,
            after,
            checkpoint.is_some(),
            checkpoint_route.as_ref(),
            view,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_create_observation(
        &self,
        intent: &AcceptedLifecycleIntent,
        deadline: Instant,
        policy: NodeObservationPolicy,
        before: u64,
        after: u64,
        checkpoint_required: bool,
        checkpoint_route: Option<&RestoreRouteIdentity>,
        view: CreateObservation,
    ) -> Result<CreateObservation, CurrentObservationError> {
        let CurrentCreateReadiness::Observed { facts } = &view.readiness else {
            return Err(CurrentObservationError::Host(PortError::Busy));
        };
        // A checkpoint-enabled original can gain a fence or a selected
        // route during the detached probe. Check its actual current identity even
        // when the probe started on the ordinary listener.
        let (checkpoint_snapshot_present, checkpoint_route_matches, checkpoint_deadline_ok) =
            if checkpoint_required {
                let (state, current) = self.renewal_observation_snapshot()?;
                original_create(&state, intent)?;
                let snapshot_present = current.is_some();
                let route_matches = match current.as_ref() {
                    Some(view) => {
                        renewal_checkpoint_route(view, intent)?.as_ref() == checkpoint_route
                    }
                    None => false,
                };
                let deadline_ok = time_left(deadline).is_ok();
                (snapshot_present, route_matches, deadline_ok)
            } else {
                (false, false, false)
            };
        let policy_healthy = policy
            .healthy_until(before, after, facts.observed_at_ms)
            .is_some();
        match decide_create_observation_finalize(
            checkpoint_required,
            checkpoint_snapshot_present,
            checkpoint_route_matches,
            checkpoint_deadline_ok,
            policy_healthy,
            after,
            facts.end_at_ms,
        ) {
            CreateObservationFinalizeDecision::AcceptObserved => Ok(view),
            CreateObservationFinalizeDecision::Superseded => {
                Err(CurrentObservationError::Superseded)
            }
            CreateObservationFinalizeDecision::TimedOut => Err(CurrentObservationError::Deadline),
            CreateObservationFinalizeDecision::HostBusy => {
                diagnostics::emit(
                    DiagnosticStage::CreateObservationTimeRejected,
                    DiagnosticFailure::Port(PortError::Busy),
                );
                Err(CurrentObservationError::Host(PortError::Busy))
            }
        }
    }

    fn renewal_observation_snapshot(
        &self,
    ) -> Result<(CenterState, Option<RenewalCheckpointView>), CurrentObservationError> {
        self.authority
            .lock()
            .map_err(|_| CurrentObservationError::Shared(PortError::Busy))?
            .renewal_observation_snapshot()
            .map_err(|error| CurrentObservationError::Shared(authority_error(error)))
    }

    /// One original reply budget, current intent and current observation.
    /// SDK retries without a key are distinct requests; this internal wait
    /// never reallocates or resets an accepted request's clock.
    pub(crate) fn wait_current_session(
        &self,
        intent: &AcceptedLifecycleIntent,
    ) -> Result<sandproof_controller_service::application::Session, PortError> {
        let deadline = self.reply_deadline()?;
        self.wait_current_session_before(intent, deadline)
    }

    pub(crate) fn wait_current_session_before(
        &self,
        intent: &AcceptedLifecycleIntent,
        deadline: Instant,
    ) -> Result<sandproof_controller_service::application::Session, PortError> {
        loop {
            time_left(deadline)?;
            self.reconcile_lifecycle_intent(intent, deadline)?;
            let state = self.snapshot()?;
            let record = state
                .lifecycle_session(
                    &intent.request.binding.key.owner,
                    &intent.request.binding.session,
                )
                .ok_or(PortError::OutcomeUnknown)?;
            if let Some(destroy) = refused_create_destroy(record, intent)? {
                self.wait_current_terminal_before(&destroy, deadline)?;
                return Err(PortError::QuotaExceeded);
            }
            let current = record
                .operations()
                .last()
                .ok_or(PortError::OutcomeUnknown)?
                .intent();
            if current != intent || record.phase() == SessionPhase::Terminating {
                return Err(PortError::OutcomeUnknown);
            }
            if record.phase() == SessionPhase::Running
                && let Some(session) = self
                    .session_attempt(
                        intent.request.binding.key.owner.as_str(),
                        intent.request.binding.session.as_protocol_id().as_str(),
                    )
                    .inspect_err(|error| {
                        diagnostics::emit(
                            DiagnosticStage::SessionProjection,
                            DiagnosticFailure::Port(*error),
                        );
                    })?
            {
                time_left(deadline)?;
                return Ok(session);
            }
            self.poll_pause(deadline);
        }
    }

    /// Private workflows share the original current observation/commit path,
    /// without using the public visibility projection to obtain their result.
    pub(crate) fn wait_current_running(
        &self,
        intent: &AcceptedLifecycleIntent,
    ) -> Result<(), PortError> {
        let deadline = self.reply_deadline()?;
        loop {
            time_left(deadline)?;
            let observed = self.reconcile_lifecycle_intent(intent, deadline)?;
            let state = self.snapshot().inspect_err(|error| {
                diagnostics::emit(
                    DiagnosticStage::SendSnapshot,
                    DiagnosticFailure::Port(*error),
                );
            })?;
            let record = state
                .lifecycle_session(
                    &intent.request.binding.key.owner,
                    &intent.request.binding.session,
                )
                .ok_or(PortError::OutcomeUnknown)?;
            if let Some(destroy) = refused_create_destroy(record, intent)? {
                self.wait_current_terminal_before(&destroy, deadline)?;
                return Err(PortError::QuotaExceeded);
            }
            let current = record
                .operations()
                .last()
                .ok_or(PortError::OutcomeUnknown)?;
            let intent_matches = current.intent() == intent;
            let is_terminating = record.terminating();
            let phase = lifecycle_phase_kind(record.phase());
            let (has_running_facts, now_ms, end_at_ms, post_deadline_ok) = if intent_matches
                && !is_terminating
                && observed
                && record.phase() == SessionPhase::Running
            {
                match current.running() {
                    Some(facts) => {
                        let now_ms = self.now()?;
                        let post_deadline_ok = time_left(deadline).is_ok();
                        (true, now_ms, facts.end_at_ms, post_deadline_ok)
                    }
                    None => (false, 0, 0, false),
                }
            } else {
                (false, 0, 0, false)
            };
            match decide_wait_running_step(
                intent_matches,
                is_terminating,
                observed,
                phase,
                has_running_facts,
                now_ms,
                end_at_ms,
                post_deadline_ok,
            ) {
                WaitRunningDecision::RunningReady => return Ok(()),
                WaitRunningDecision::RetryPoll => self.poll_pause(deadline),
                WaitRunningDecision::TimedOut | WaitRunningDecision::FailClosedUnknown => {
                    return Err(PortError::OutcomeUnknown);
                }
            }
        }
    }

    pub(crate) fn wait_current_terminal(
        &self,
        intent: &AcceptedLifecycleIntent,
    ) -> Result<(), PortError> {
        let deadline = self.reply_deadline()?;
        self.wait_current_terminal_before(intent, deadline)
    }

    fn wait_current_terminal_before(
        &self,
        intent: &AcceptedLifecycleIntent,
        deadline: Instant,
    ) -> Result<(), PortError> {
        loop {
            time_left(deadline)?;
            self.reconcile_lifecycle_intent(intent, deadline)?;
            let state = self.snapshot().inspect_err(|error| {
                diagnostics::emit(
                    DiagnosticStage::RetiredSnapshot,
                    DiagnosticFailure::Port(*error),
                );
            })?;
            let Some(record) = state.lifecycle_session(
                &intent.request.binding.key.owner,
                &intent.request.binding.session,
            ) else {
                // Only THIS already-accepted in-flight call may use the exact
                // recent retirement stamp. Generic queries do not use this as
                // an indefinitely retained result service.
                let retired = state
                    .lane(&intent.request.binding.node, intent.retention.slot)
                    .and_then(sandproof_center_core::RetentionLane::last_retired);
                let (present, cleaned, matches) = match retired {
                    Some(result) => (
                        true,
                        result.status == sandproof_protocol::lifecycle::TerminalStatus::Cleaned,
                        result.matches_request(intent),
                    ),
                    None => (false, false, false),
                };
                let deadline_ok = time_left(deadline).is_ok();
                return match decide_wait_terminal_absent(present, cleaned, matches, deadline_ok) {
                    WaitTerminalDecision::CleanedReady => Ok(()),
                    WaitTerminalDecision::RetryPoll
                    | WaitTerminalDecision::TimedOut
                    | WaitTerminalDecision::FailClosedUnknown => Err(PortError::OutcomeUnknown),
                };
            };
            let current = record.operations().last();
            let has_current_op = current.is_some();
            let intent_matches = current.is_some_and(|op| op.intent() == intent);
            let (has_terminal, terminal_cleaned, terminal_matches) =
                match current.and_then(|op| op.terminal()) {
                    Some(result) => (
                        true,
                        result.status == sandproof_protocol::lifecycle::TerminalStatus::Cleaned,
                        result.matches_request(intent),
                    ),
                    None => (false, false, false),
                };
            let deadline_ok = time_left(deadline).is_ok();
            match decide_wait_terminal_present(
                has_current_op,
                intent_matches,
                has_terminal,
                terminal_cleaned,
                terminal_matches,
                deadline_ok,
            ) {
                WaitTerminalDecision::CleanedReady => return Ok(()),
                WaitTerminalDecision::RetryPoll => self.poll_pause(deadline),
                WaitTerminalDecision::TimedOut | WaitTerminalDecision::FailClosedUnknown => {
                    return Err(PortError::OutcomeUnknown);
                }
            }
        }
    }

    pub(crate) fn current_lifecycle_intent(
        &self,
        owner: &TenantId,
        session: &SessionId,
    ) -> Result<(AcceptedLifecycleIntent, SessionPhase), PortError> {
        let state = self.snapshot().inspect_err(|error| {
            diagnostics::emit(
                DiagnosticStage::SendSnapshot,
                DiagnosticFailure::Port(*error),
            );
        })?;
        let record = state
            .lifecycle_session(owner, session)
            .ok_or(PortError::NotFound)?;
        let current = record
            .operations()
            .last()
            .ok_or(PortError::OutcomeUnknown)?
            .intent()
            .clone();
        Ok((current, record.phase()))
    }

    /// Exactly one finite current-input snapshot; no queue or new operation.
    /// Node Running may already be committed even when its result was never
    /// published at the center. Re-observe it; never ask for another Create.
    /// # Errors
    /// Shared authority/unknown CAS stops; one host's Busy keeps its original
    /// responsibility and allows the other bounded entries a turn.
    pub(crate) fn reconcile_lifecycle_once(&self) -> Result<usize, PortError> {
        let pending = self
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .lifecycle_dispatch_batch()
            .map_err(authority_error)?;
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let mut workers = Vec::new();
            let mut result = Ok(0usize);
            // No decision lock is held while obtaining a slot or performing
            // I/O. At most four actual calls exist across concurrent scans;
            // the lease lives in the worker until its real exit.
            for _ in 0..pending.len().min(4) {
                let Ok(lease) = Arc::clone(&self.lifecycle_dispatch_slots).try_acquire_owned()
                else {
                    break;
                };
                let pending = &pending;
                let next = &next;
                let work = std::thread::Builder::new().spawn_scoped(scope, move || {
                    let _lease = lease;
                    let mut completed = 0;
                    while let Some(intent) = pending.get(next.fetch_add(1, Ordering::Relaxed)) {
                        completed += usize::from(
                            self.reconcile_lifecycle_intent(intent, self.reply_deadline()?)?,
                        );
                    }
                    Ok::<usize, PortError>(completed)
                });
                if let Ok(worker) = work {
                    workers.push(worker);
                } else {
                    result = Err(PortError::OutcomeUnknown);
                    break;
                }
            }
            // Always join all started work, including after another worker's
            // error. Unknown commits do not abandon in-flight responsibility.
            for worker in workers {
                let completion = worker.join().unwrap_or(Err(PortError::OutcomeUnknown));
                result = match (result, completion) {
                    (Ok(total), Ok(completed)) => Ok(total + completed),
                    (Err(error), _) | (_, Err(error)) => Err(error),
                };
            }
            result
        })
    }

    pub(crate) fn reconcile_lifecycle_intent(
        &self,
        intent: &AcceptedLifecycleIntent,
        deadline: Instant,
    ) -> Result<bool, PortError> {
        // Recheck immediately before detached dispatch. A fresh snapshot is
        // mandatory even when another worker has just fenced the authority.
        let (current, _) = match self.current_lifecycle_intent(
            &intent.request.binding.key.owner,
            &intent.request.binding.session,
        ) {
            Ok(current) => current,
            Err(PortError::NotFound) => return Ok(false),
            Err(error) => return Err(error),
        };
        if current != *intent {
            return Ok(false);
        }
        if let Some(completed) = self.reconcile_frozen_lifecycle(intent, deadline)? {
            return Ok(completed);
        }
        let budget = time_left(deadline)?;
        let (record_ok, record_matches, record_current) =
            match self.hosts.record_lifecycle(intent, budget) {
                Ok(received) => (true, received.matches(intent), received.current),
                Err(_) => (false, false, false),
            };
        let op_kind = reconcile_op_kind(&intent.request.operation);
        let is_resumed_exec = if record_ok
            && record_matches
            && record_current
            && !matches!(
                op_kind,
                ReconcileOperationKind::Unload | ReconcileOperationKind::Destroy
            ) {
            match self.is_resumed_execution(intent) {
                Ok(is_resumed) => is_resumed,
                Err(PortError::Busy | PortError::NotFound) => return Ok(false),
                Err(error) => return Err(error),
            }
        } else {
            false
        };
        match decide_reconcile_target(
            record_ok,
            record_matches,
            record_current,
            op_kind,
            is_resumed_exec,
        ) {
            ReconcileTarget::SkipNotCurrent => return Ok(false),
            ReconcileTarget::Unload => return self.reconcile_unload(intent, deadline),
            ReconcileTarget::Terminal => return self.reconcile_terminal(intent, deadline),
            ReconcileTarget::Resume => return self.reconcile_resume(intent, deadline),
            ReconcileTarget::CreateOrRenew => {}
        }
        let observation = match self.current_create_observation_before(intent, deadline) {
            Ok(observation) => observation,
            Err(CurrentObservationError::Shared(error)) => return Err(error),
            Err(
                CurrentObservationError::Host(_)
                | CurrentObservationError::Pending
                | CurrentObservationError::Superseded
                | CurrentObservationError::Deadline,
            ) => return Ok(false),
        };
        self.apply_create_observation(intent, &observation, deadline)
    }

    fn apply_create_observation(
        &self,
        intent: &AcceptedLifecycleIntent,
        observation: &CreateObservation,
        deadline: Instant,
    ) -> Result<bool, PortError> {
        if matches!(
            observation.readiness,
            CurrentCreateReadiness::Refused { .. }
        ) {
            return match self
                .authority
                .lock()
                .map_err(|_| PortError::OutcomeUnknown)?
                .accept_lifecycle_create_refusal(observation)
            {
                Ok(_) => {
                    self.notify_lifecycle_state_changed();
                    Ok(true)
                }
                Err(AuthorityError::Decision(
                    DecisionError::Stale | DecisionError::Conflict | DecisionError::NotFound,
                )) => Ok(false),
                Err(error) => Err(authority_error(error)),
            };
        }
        let saved = self
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .accept_lifecycle_create_observation(observation);
        // The temporary decision guard above is dropped before the Host ACK.
        // A saved applied result remains queryable if its confirmation is lost.
        match saved {
            Ok(()) => {
                self.notify_lifecycle_state_changed();
                match self.confirm_pending_sdk_renewal_before(
                    &intent.request.binding.key.owner,
                    &intent.request.binding.session,
                    deadline,
                ) {
                    Err(CurrentObservationError::Shared(error)) => Err(error),
                    Ok(_)
                    | Err(
                        CurrentObservationError::Host(_)
                        | CurrentObservationError::Pending
                        | CurrentObservationError::Superseded
                        | CurrentObservationError::Deadline,
                    ) => Ok(true),
                }
            }
            Err(AuthorityError::Decision(
                DecisionError::Stale
                | DecisionError::Conflict
                | DecisionError::Unavailable
                | DecisionError::NotFound,
            )) => Ok(false),
            Err(error) => {
                diagnostics::emit(
                    DiagnosticStage::ApplyResponse,
                    DiagnosticFailure::Authority(error),
                );
                Err(authority_error(error))
            }
        }
    }

    pub(crate) fn confirm_prior_sdk_renewal_before(
        &self,
        owner: &TenantId,
        session: &SessionId,
        deadline: Instant,
    ) -> Result<(), PortError> {
        // Public SDK calls must not confirm hidden builder/validation work
        // before their original owner and visibility admission checks.
        let public = self
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .public_snapshot()
            .map_err(authority_error)?;
        if public.hidden_sandboxes.contains(session.as_protocol_id())
            || public.state.lifecycle_session(owner, session).is_none()
        {
            return Err(PortError::NotFound);
        }
        self.confirm_pending_sdk_renewal_before(owner, session, deadline)
            .map_err(CurrentObservationError::into_port)?;
        Ok(())
    }

    pub(crate) fn confirm_pending_sdk_renewal_before(
        &self,
        owner: &TenantId,
        session: &SessionId,
        deadline: Instant,
    ) -> Result<bool, CurrentObservationError> {
        time_left(deadline).map_err(|_| CurrentObservationError::Deadline)?;
        let state = self.snapshot().map_err(CurrentObservationError::Shared)?;
        let record = state
            .lifecycle_session(owner, session)
            .ok_or(CurrentObservationError::Host(PortError::NotFound))?;
        let Some(intent) = record.unconfirmed_sdk_renewal() else {
            return Ok(false);
        };
        // This exact result was committed by the original observation CAS.
        // The independent Host port must check its own full applied SQL row.
        let result = state
            .lifecycle_renewal_confirmation(intent)
            .map_err(|error| {
                if error == DecisionError::Unavailable {
                    CurrentObservationError::Host(PortError::Busy)
                } else {
                    CurrentObservationError::Shared(authority_error(error.into()))
                }
            })?;
        let budget = time_left(deadline).map_err(|_| CurrentObservationError::Deadline)?;
        let ack = self
            .hosts
            .confirm_lifecycle_renewal(&result, budget)
            .map_err(CurrentObservationError::Host)?;
        if !ack.matches(&result) {
            return Err(CurrentObservationError::Host(PortError::OutcomeUnknown));
        }
        let saved = self
            .authority
            .lock()
            .map_err(|_| CurrentObservationError::Shared(PortError::OutcomeUnknown))?
            .confirm_lifecycle_renewal(&ack);
        match saved {
            Ok(()) => {}
            Err(AuthorityError::Decision(
                DecisionError::Stale | DecisionError::Conflict | DecisionError::NotFound,
            )) => return Err(CurrentObservationError::Superseded),
            Err(error) => return Err(CurrentObservationError::Shared(authority_error(error))),
        }
        time_left(deadline).map_err(|_| CurrentObservationError::Deadline)?;
        Ok(true)
    }

    fn reconcile_unload(
        &self,
        intent: &AcceptedLifecycleIntent,
        deadline: Instant,
    ) -> Result<bool, PortError> {
        let observation = self
            .hosts
            .observe_lifecycle_unload(intent, time_left(deadline)?)
            .ok();
        let (host_ok, matches_request, has_unloaded, has_continued) = match &observation {
            Some(obs) => (
                true,
                obs.matches_request(intent),
                obs.outcome.unloaded().is_some(),
                obs.outcome.continued().is_some(),
            ),
            None => (false, false, false, false),
        };
        let deadline_ok = time_left(deadline).is_ok();
        let accept_continued = match decide_reconcile_unload_observation(
            host_ok,
            matches_request,
            has_unloaded,
            has_continued,
            deadline_ok,
        ) {
            UnloadObserveDecision::NotReady => return Ok(false),
            UnloadObserveDecision::TimedOut => return Err(PortError::OutcomeUnknown),
            UnloadObserveDecision::AcceptUnloaded => false,
            UnloadObserveDecision::AcceptContinued => true,
        };
        let Some(observation) = observation else {
            return Ok(false);
        };
        let saved = self
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .accept_lifecycle_unload_observation(&observation, self.now()?);
        match saved {
            Ok(()) => {
                self.notify_lifecycle_state_changed();
                if accept_continued {
                    self.reconcile_continued_loss(intent, deadline)?;
                    if let Err(CurrentObservationError::Shared(error)) = self
                        .confirm_pending_sdk_renewal_before(
                            &intent.request.binding.key.owner,
                            &intent.request.binding.session,
                            deadline,
                        )
                    {
                        return Err(error);
                    }
                }
                Ok(true)
            }
            Err(AuthorityError::Decision(
                DecisionError::Stale | DecisionError::Conflict | DecisionError::NotFound,
            )) => Ok(false),
            Err(error) => Err(authority_error(error)),
        }
    }

    fn reconcile_terminal(
        &self,
        intent: &AcceptedLifecycleIntent,
        deadline: Instant,
    ) -> Result<bool, PortError> {
        let result = self
            .hosts
            .observe_lifecycle_terminal(intent, time_left(deadline)?)
            .ok();
        let (host_ok, matches_request, is_cleaned) = match &result {
            Some(obs) => (
                true,
                obs.matches_request(intent),
                obs.status == sandproof_protocol::lifecycle::TerminalStatus::Cleaned,
            ),
            None => (false, false, false),
        };
        if matches!(
            decide_reconcile_terminal_observation(host_ok, matches_request, is_cleaned),
            TerminalObserveDecision::NotReady
        ) {
            return Ok(false);
        }
        let Some(result) = result else {
            return Ok(false);
        };
        // Persist the actual completed fact BEFORE sending any result
        // confirmation. Unknown CAS prevents the acknowledgement call.
        let saved = self
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .accept_lifecycle_terminal_observation(&result, self.now()?);
        let (observe_saved, observe_err) = match saved {
            Ok(()) => {
                self.notify_lifecycle_state_changed();
                (AuthoritySaveOutcome::Ok, None)
            }
            Err(AuthorityError::Decision(
                DecisionError::Stale | DecisionError::Conflict | DecisionError::NotFound,
            )) => (AuthoritySaveOutcome::RecoverableConflict, None),
            Err(error) => (AuthoritySaveOutcome::FatalError, Some(error)),
        };
        let (host_confirm_ok, host_confirm_matches, confirm_saved, confirm_err) = if observe_saved
            == AuthoritySaveOutcome::Ok
        {
            let confirmed = self
                .hosts
                .confirm_lifecycle_terminal(&result, time_left(deadline)?)
                .ok();
            let (host_ok, host_matches) = match &confirmed {
                Some(ack) => (true, ack.matches(&result)),
                None => (false, false),
            };
            if let Some(ack) = confirmed.as_ref().filter(|a| a.matches(&result)) {
                match self
                    .authority
                    .lock()
                    .map_err(|_| PortError::OutcomeUnknown)?
                    .confirm_terminal(ack)
                {
                    Ok(()) => (host_ok, host_matches, AuthoritySaveOutcome::Ok, None),
                    Err(AuthorityError::Decision(
                        DecisionError::Stale | DecisionError::Conflict | DecisionError::NotFound,
                    )) => (
                        host_ok,
                        host_matches,
                        AuthoritySaveOutcome::RecoverableConflict,
                        None,
                    ),
                    Err(error) => (
                        host_ok,
                        host_matches,
                        AuthoritySaveOutcome::FatalError,
                        Some(error),
                    ),
                }
            } else {
                (
                    host_ok,
                    host_matches,
                    AuthoritySaveOutcome::RecoverableConflict,
                    None,
                )
            }
        } else {
            (
                false,
                false,
                AuthoritySaveOutcome::RecoverableConflict,
                observe_err,
            )
        };
        match decide_reconcile_terminal_confirm(
            observe_saved,
            host_confirm_ok,
            host_confirm_matches,
            confirm_saved,
        ) {
            TerminalConfirmDecision::ConfirmedDone => Ok(true),
            TerminalConfirmDecision::NotReady => Ok(false),
            TerminalConfirmDecision::PropagateAuthorityError => {
                Err(confirm_err.map_or(PortError::OutcomeUnknown, authority_error))
            }
        }
    }
}

fn original_create<'a>(
    state: &'a CenterState,
    intent: &AcceptedLifecycleIntent,
) -> Result<&'a AcceptedLifecycleIntent, CurrentObservationError> {
    let binding = &intent.request.binding;
    let session = state
        .lifecycle_session(&binding.key.owner, &binding.session)
        .ok_or(CurrentObservationError::Superseded)?;
    let current = session
        .operations()
        .last()
        .ok_or(CurrentObservationError::Shared(PortError::OutcomeUnknown))?;
    if current.intent() != intent {
        return Err(CurrentObservationError::Superseded);
    }
    session
        .operations()
        .first()
        .map(sandproof_center_core::LifecycleOperationRecord::intent)
        .ok_or(CurrentObservationError::Shared(PortError::OutcomeUnknown))
}

/// Read the cause only from its same immutable original operation. A later
/// Destroy is cleanup responsibility, never a replacement creation or refund.
fn refused_create_destroy(
    record: &Sandbox,
    original: &AcceptedLifecycleIntent,
) -> Result<Option<AcceptedLifecycleIntent>, PortError> {
    let first = record
        .operations()
        .first()
        .ok_or(PortError::OutcomeUnknown)?;
    if first.intent() != original {
        return Ok(None);
    }
    match first.create_refusal() {
        Some(sandproof_protocol::lifecycle::CreateRefusalReason::Capacity) => {}
        None => return Ok(None),
    }
    let current = record
        .operations()
        .last()
        .ok_or(PortError::OutcomeUnknown)?
        .intent();
    if !matches!(current.request.operation, LifecycleOperation::Destroy {}) {
        return Err(PortError::OutcomeUnknown);
    }
    Ok(Some(current.clone()))
}

pub(crate) const fn lifecycle_phase_kind(phase: SessionPhase) -> LifecyclePhaseKind {
    match phase {
        SessionPhase::Creating => LifecyclePhaseKind::Creating,
        SessionPhase::Running => LifecyclePhaseKind::Running,
        SessionPhase::Terminating => LifecyclePhaseKind::Terminating,
        SessionPhase::Renewing
        | SessionPhase::Unloading
        | SessionPhase::Unloaded
        | SessionPhase::Resuming
        | SessionPhase::StateLost
        | SessionPhase::Cleaned => LifecyclePhaseKind::Other,
    }
}

const fn reconcile_op_kind(op: &LifecycleOperation) -> ReconcileOperationKind {
    match op {
        LifecycleOperation::Create { .. } => ReconcileOperationKind::Create,
        LifecycleOperation::Renew { .. } => ReconcileOperationKind::Renew,
        LifecycleOperation::Unload { .. } => ReconcileOperationKind::Unload,
        LifecycleOperation::Resume { .. } => ReconcileOperationKind::Resume,
        LifecycleOperation::Destroy {} => ReconcileOperationKind::Destroy,
    }
}

pub(crate) fn time_left(deadline: Instant) -> Result<std::time::Duration, PortError> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| {
            diagnostics::emit(
                DiagnosticStage::ReplyDeadline,
                DiagnosticFailure::Port(PortError::OutcomeUnknown),
            );
            PortError::OutcomeUnknown
        })
}
