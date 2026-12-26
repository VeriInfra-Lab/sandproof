//! Current lifecycle admission and authorized observations use one authority.
//! Host I/O never holds the center's shared decision lock.
use crate::application::diagnostics::{
    self, Failure as DiagnosticFailure, Stage as DiagnosticStage,
};
use crate::application::tenant_id;
use crate::lifecycle_dispatch::{CurrentObservationError, lifecycle_phase_kind};
use crate::lifecycle_policy::{
    QueryProjectionDecision, UnloadAdmissionDecision, UnloadRetryDecision,
    decide_lifecycle_background_pending, decide_query_projection_running, decide_unload_admission,
    decide_unload_retry,
};
use crate::{
    CenterApplication, CenterPort, HostPort, TemplateProvider,
    business::{LifecycleQuery, SharedBusinessAuthority},
};
use sandproof_api::{PortError, lifecycle::LifecyclePort};
use sandproof_center_core::SessionPhase;
use sandproof_protocol::TenantId;
use sandproof_protocol::lifecycle::{
    AcceptedLifecycleIntent, CreateObservation, CurrentCreateReadiness, LifecycleOperation,
    PublicAcceptance, PublicCreateRequest, PublicDestroyRequest, PublicResumeRequest,
    PublicSessionPhase, PublicSessionView, PublicUnloadRequest, SessionId,
};
use std::time::Instant;

fn query_lock_error(stage: DiagnosticStage) -> PortError {
    diagnostics::emit(stage, DiagnosticFailure::Port(PortError::OutcomeUnknown));
    PortError::OutcomeUnknown
}

fn timing_log_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED
        .get_or_init(|| std::env::var_os("SANDPROOF_TIMING_LOG").is_some_and(|value| value == "1"))
}

fn log_timing(op: &str, started: Option<Instant>, ok: bool) {
    if let Some(started) = started {
        let elapsed_ms = started.elapsed().as_secs_f64() * 1_000.0;
        let status = if ok { "ok" } else { "err" };
        eprintln!("[sandproof-timing] op={op} status={status} elapsed_ms={elapsed_ms:.3}");
    }
}

impl<H: HostPort, T: TemplateProvider> CenterApplication<SharedBusinessAuthority, H, T> {
    /// Run one lifecycle background round and report whether any pending
    /// lifecycle operations remain to be reconciled.
    pub fn lifecycle_background_round_has_pending(
        &self,
        refresh: impl FnOnce() -> Result<(), PortError>,
    ) -> bool {
        self.lifecycle_background_round(refresh);
        let (lock_ok, batch_ok, pending_count) = match self.authority.lock() {
            Ok(mut auth) => match crate::AuthorityPort::lifecycle_dispatch_batch(&mut *auth) {
                Ok(pending) => (true, true, pending.len()),
                Err(_) => (true, false, 0),
            },
            Err(_) => (false, false, 0),
        };
        decide_lifecycle_background_pending(lock_ok, batch_ok, pending_count)
    }

    /// # Errors
    /// No caller chooses another owner or resets the persisted window frontier.
    pub fn lifecycle_request_window(
        &self,
        owner: &str,
    ) -> Result<sandproof_protocol::lifecycle::PublicRequestWindow, PortError> {
        let owner = tenant_id(owner)?;
        let current = self.snapshot()?;
        Ok(sandproof_protocol::lifecycle::PublicRequestWindow {
            window: current
                .public_request_window(&owner)
                .map_err(|error| crate::application::authority_error(error.into()))?,
        })
    }
    /// # Errors
    /// Acceptance only; cleanup still requires original physical receipts.
    pub fn destroy_lifecycle(
        &self,
        owner: &str,
        session: SessionId,
        request: &PublicDestroyRequest,
    ) -> Result<PublicAcceptance, PortError> {
        let owner = tenant_id(owner)?;
        let intent = self
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .accept_public_destroy(&owner, session, request)?;
        self.wake_lifecycle();
        Ok(acceptance(intent))
    }
    /// # Errors
    /// Only the current confirmed authority can accept; host completion is separate.
    pub fn create_lifecycle(
        &self,
        owner: &str,
        request: &PublicCreateRequest,
    ) -> Result<PublicAcceptance, PortError> {
        let started = timing_log_enabled().then(Instant::now);
        let result = (|| {
            let owner = tenant_id(owner)?;
            let intent = self
                .authority
                .lock()
                .map_err(|_| PortError::OutcomeUnknown)?
                .accept_public_create(&owner, request, (&self.config).into(), || self.now())?;
            self.wake_lifecycle();
            Ok(acceptance(intent))
        })();
        log_timing("create_lifecycle", started, result.is_ok());
        result
    }

    /// # Errors
    /// A new stale version rejects; a matching full replay returns its original acceptance.
    pub fn unload_lifecycle(
        &self,
        owner: &str,
        session: &SessionId,
        request: &PublicUnloadRequest,
    ) -> Result<PublicAcceptance, PortError> {
        let started = timing_log_enabled().then(Instant::now);
        let result = self.unload_lifecycle_inner(owner, session, request);
        log_timing("unload_lifecycle", started, result.is_ok());
        result
    }

    fn unload_lifecycle_inner(
        &self,
        owner: &str,
        session: &SessionId,
        request: &PublicUnloadRequest,
    ) -> Result<PublicAcceptance, PortError> {
        let owner = tenant_id(owner)?;
        if let Some(intent) = self
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .replay_public_unload_in_scope(
                &owner,
                session,
                request,
                &self.whole_machine_branch_lifecycle,
            )?
        {
            return Ok(acceptance(intent));
        }
        let deadline = self.reply_deadline()?;
        loop {
            match self.accept_unload_from_current_observation(&owner, session, request, deadline) {
                Ok(intent) => {
                    self.wake_lifecycle();
                    return Ok(acceptance(intent));
                }
                Err(cause) => {
                    let pending = matches!(cause, CurrentObservationError::Pending);
                    let observation_expired = matches!(cause, CurrentObservationError::Deadline);
                    let error = cause.into_port();
                    // A duplicate may have committed while this observation was
                    // detached. Unknown authority never becomes a cached success.
                    let replay = self
                        .authority
                        .lock()
                        .map_err(|_| PortError::OutcomeUnknown)?
                        .replay_public_unload_in_scope(
                            &owner,
                            session,
                            request,
                            &self.whole_machine_branch_lifecycle,
                        )?;
                    let left = if replay.is_some() {
                        std::time::Duration::ZERO
                    } else {
                        deadline.saturating_duration_since(Instant::now())
                    };
                    match decide_unload_retry(
                        replay.is_some(),
                        pending,
                        !left.is_zero(),
                        observation_expired,
                    ) {
                        UnloadRetryDecision::ReturnReplay => {
                            if let Some(intent) = replay {
                                return Ok(acceptance(intent));
                            }
                            return Err(PortError::OutcomeUnknown);
                        }
                        UnloadRetryDecision::FailEmitDiagnostic {
                            map_deadline_to_busy,
                        } => {
                            // No acceptance was attempted by this readonly observation.
                            // Only the successful exact replay above establishes absence;
                            // unknown shared storage or host results remain unchanged.
                            let error = if map_deadline_to_busy {
                                PortError::Busy
                            } else {
                                error
                            };
                            diagnostics::emit(
                                DiagnosticStage::LifecycleUnloadReplayAbsent,
                                DiagnosticFailure::Port(error),
                            );
                            return Err(error);
                        }
                        UnloadRetryDecision::SleepAndRetry => {
                            // Wake reconciliation immediately and wait boundedly for state progress.
                            self.wake_lifecycle();
                            self.poll_pause(deadline);
                            if Instant::now() >= deadline {
                                return Err(error);
                            }
                        }
                    }
                }
            }
        }
    }

    fn accept_unload_from_current_observation(
        &self,
        owner: &TenantId,
        session: &SessionId,
        request: &PublicUnloadRequest,
        deadline: Instant,
    ) -> Result<AcceptedLifecycleIntent, CurrentObservationError> {
        let (current, phase) = self.current_lifecycle_intent(owner, session)?;
        let phase_kind = lifecycle_phase_kind(phase);
        if matches!(
            decide_unload_admission(phase_kind, false, false),
            UnloadAdmissionDecision::RejectConflict
        ) {
            return Err(PortError::Conflict.into());
        }
        let freeze_branches = self.uses_frozen_branch_lifecycle(owner, session)?;
        let is_resumed = self.is_resumed_execution(&current)?;
        match decide_unload_admission(phase_kind, is_resumed, freeze_branches) {
            UnloadAdmissionDecision::RejectConflict => Err(PortError::Conflict.into()),
            UnloadAdmissionDecision::AcceptFrozenResumed => {
                let observation = self.current_resume_observation_before(&current, deadline)?;
                let authority = self
                    .authority
                    .lock()
                    .map_err(|_| PortError::OutcomeUnknown)?;
                let now = self.now()?;
                Ok(authority.accept_frozen_branch_resumed_unload(
                    owner,
                    session,
                    request,
                    &observation,
                    now,
                )?)
            }
            UnloadAdmissionDecision::AcceptPublicResumed => {
                let observation = self.current_resume_observation_before(&current, deadline)?;
                let authority = self
                    .authority
                    .lock()
                    .map_err(|_| PortError::OutcomeUnknown)?;
                let now = self.now()?;
                Ok(authority.accept_public_resumed_unload(
                    owner,
                    session,
                    request,
                    &observation,
                    now,
                )?)
            }
            UnloadAdmissionDecision::AcceptFrozenCreate => {
                let observation = self.current_create_observation_before(&current, deadline)?;
                let now = self.now()?;
                let authority = self
                    .authority
                    .lock()
                    .map_err(|_| PortError::OutcomeUnknown)?;
                Ok(authority.accept_frozen_branch_unload(
                    owner,
                    session,
                    request,
                    &observation,
                    now,
                )?)
            }
            UnloadAdmissionDecision::AcceptPublicCreate => {
                let observation = self.current_create_observation_before(&current, deadline)?;
                let now = self.now()?;
                let authority = self
                    .authority
                    .lock()
                    .map_err(|_| PortError::OutcomeUnknown)?;
                Ok(authority.accept_public_unload(owner, session, request, &observation, now)?)
            }
        }
    }

    /// # Errors
    /// Replay uses the complete original input before current phase or time.
    /// This accepts durable work only, not a completed resumed execution.
    pub fn resume_lifecycle(
        &self,
        owner: &str,
        session: &SessionId,
        request: &PublicResumeRequest,
    ) -> Result<PublicAcceptance, PortError> {
        let started = timing_log_enabled().then(Instant::now);
        let result = (|| {
            let owner = tenant_id(owner)?;
            let intent = self
                .authority
                .lock()
                .map_err(|_| PortError::OutcomeUnknown)?
                .accept_public_resume(&owner, session, request, || self.now())?;
            self.wake_lifecycle();
            Ok(acceptance(intent))
        })();
        log_timing("resume_lifecycle", started, result.is_ok());
        result
    }

    /// # Errors
    /// This view never infers a physical fact from timeouts or an internal Paused.
    pub fn query_lifecycle(
        &self,
        owner: &str,
        session: &SessionId,
    ) -> Result<PublicSessionView, PortError> {
        let _query = sandproof_center_store::DiagnosticScope::enter(
            sandproof_center_store::DiagnosticFlow::LifecycleQuery,
            sandproof_center_store::DiagnosticStep::Lookup,
        );
        let owner = tenant_id(owner)?;
        let prepared = self
            .authority
            .lock()
            .map_err(|_| query_lock_error(DiagnosticStage::LifecycleQueryLookup))?
            .begin_lifecycle_query(&owner, session, || self.now())
            .inspect_err(|error| {
                diagnostics::emit(
                    DiagnosticStage::LifecycleQueryLookup,
                    DiagnosticFailure::Port(*error),
                );
            })?;
        match prepared {
            LifecycleQuery::Ready(view) => Ok(view),
            LifecycleQuery::Current { intent, phase } => {
                let result = self.query_lifecycle_projection(&owner, session, &intent, phase);
                if matches!(
                    &result,
                    Ok(view) if is_transitional_public_phase(view.phase)
                ) || (matches!(result, Err(PortError::Busy))
                    && is_transitional_session_phase(phase))
                {
                    self.wake_lifecycle();
                }
                result
            }
        }
    }

    fn create_projection_observation(
        &self,
        intent: &AcceptedLifecycleIntent,
    ) -> Result<Option<CreateObservation>, PortError> {
        match self.current_create_observation_attempt(intent) {
            Ok(observation) => Ok(Some(observation)),
            Err(CurrentObservationError::Shared(error)) => Err(error),
            Err(
                CurrentObservationError::Host(_)
                | CurrentObservationError::Pending
                | CurrentObservationError::Superseded
                | CurrentObservationError::Deadline,
            ) => Ok(None),
        }
    }

    fn query_lifecycle_projection(
        &self,
        owner: &sandproof_protocol::TenantId,
        session: &SessionId,
        intent: &AcceptedLifecycleIntent,
        phase: SessionPhase,
    ) -> Result<PublicSessionView, PortError> {
        let _projection = sandproof_center_store::DiagnosticScope::step(
            sandproof_center_store::DiagnosticStep::Projection,
        );
        if matches!(phase, SessionPhase::Unloading | SessionPhase::Resuming) {
            let deadline = self.reply_deadline()?;
            if let Some(completed) = self.reconcile_frozen_lifecycle(intent, deadline)? {
                if completed && phase == SessionPhase::Resuming {
                    return self.query_resumed(owner, session, intent, deadline);
                }
                return self
                    .authority
                    .lock()
                    .map_err(|_| PortError::OutcomeUnknown)?
                    .query_public_lifecycle(owner, session);
            }
        }
        if phase == SessionPhase::Running
            && matches!(intent.request.operation, LifecycleOperation::Unload { .. })
        {
            return self.query_continued(owner, session, intent);
        }
        if matches!(
            phase,
            SessionPhase::Resuming | SessionPhase::Running | SessionPhase::Renewing
        ) && self.is_resumed_execution(intent)?
        {
            return self.query_resumed(owner, session, intent, self.reply_deadline()?);
        }
        if matches!(
            phase,
            SessionPhase::Creating | SessionPhase::Running | SessionPhase::Renewing
        ) && matches!(
            intent.request.operation,
            LifecycleOperation::Create { .. } | LifecycleOperation::Renew { .. }
        ) && let Some(view) = self.query_create_projection(owner, session, intent)?
        {
            return Ok(view);
        }
        // Creating is a logical acceptance; Unloading/Terminating report only
        // the current intent. The authority refuses historical-only Running.
        self.authority
            .lock()
            .map_err(|_| query_lock_error(DiagnosticStage::LifecycleQueryResult))?
            .query_public_lifecycle(owner, session)
            .inspect_err(|error| {
                diagnostics::emit(
                    DiagnosticStage::LifecycleQueryResult,
                    DiagnosticFailure::Port(*error),
                );
            })
    }

    fn query_create_projection(
        &self,
        owner: &sandproof_protocol::TenantId,
        session: &SessionId,
        intent: &AcceptedLifecycleIntent,
    ) -> Result<Option<PublicSessionView>, PortError> {
        // A local Running can already be committed while the center still
        // retains pending Create. Observe that same operation; never issue
        // another create or infer current readiness from saved history.
        let Some(observation) = self.create_projection_observation(intent)? else {
            return Ok(None);
        };
        if matches!(
            observation.readiness,
            CurrentCreateReadiness::Refused { .. }
        ) {
            let mut authority = self
                .authority
                .lock()
                .map_err(|_| query_lock_error(DiagnosticStage::LifecycleQueryResult))?;
            match crate::AuthorityPort::accept_lifecycle_create_refusal(
                &mut *authority,
                &observation,
            ) {
                Ok(_)
                | Err(sandproof_center_store::authority::AuthorityError::Decision(
                    sandproof_center_core::DecisionError::Stale
                    | sandproof_center_core::DecisionError::Conflict,
                )) => {}
                Err(error) => return Err(crate::application::authority_error(error)),
            }
            return authority
                .query_public_lifecycle(owner, session)
                .inspect_err(|error| {
                    diagnostics::emit(
                        DiagnosticStage::LifecycleQueryResult,
                        DiagnosticFailure::Port(*error),
                    );
                })
                .map(Some);
        }
        let CurrentCreateReadiness::Observed { facts } = &observation.readiness else {
            return Err(PortError::Busy);
        };
        let mut authority = self
            .authority
            .lock()
            .map_err(|_| query_lock_error(DiagnosticStage::LifecycleQueryResult))?;
        match crate::AuthorityPort::accept_lifecycle_create_observation(
            &mut *authority,
            &observation,
        ) {
            Ok(()) => {}
            Err(sandproof_center_store::authority::AuthorityError::Decision(
                sandproof_center_core::DecisionError::Stale
                | sandproof_center_core::DecisionError::Conflict,
            )) => {
                return authority
                    .query_public_lifecycle(owner, session)
                    .inspect_err(|error| {
                        diagnostics::emit(
                            DiagnosticStage::LifecycleQueryResult,
                            DiagnosticFailure::Port(*error),
                        );
                    })
                    .map(Some);
            }
            Err(error) => return Err(crate::application::authority_error(error)),
        }
        // Commit/reaffirm first, then inspect a fresh authority under
        // the same short lock. A newer unload/termination cannot be
        // overwritten by the result of the detached observation.
        let (current, phase) = authority.public_lifecycle_intent(owner, session)?;
        let intent_matches = current == *intent;
        let now_ms = if intent_matches && phase == SessionPhase::Running {
            self.now()?
        } else {
            0
        };
        if matches!(
            decide_query_projection_running(
                intent_matches,
                lifecycle_phase_kind(phase),
                now_ms,
                facts.end_at_ms,
            ),
            QueryProjectionDecision::ReturnBusy
        ) {
            return Err(PortError::Busy);
        }
        Ok(Some(PublicSessionView {
            session: session.clone(),
            operation: current.request.binding.key.clone(),
            current_version: current.accepted_version,
            phase: PublicSessionPhase::Running,
            unload_outcome: None,
            create_refusal: None,
        }))
    }
}

impl<H: HostPort, T: TemplateProvider> LifecyclePort for CenterPort<SharedBusinessAuthority, H, T> {
    fn request_window(
        &self,
        owner: &str,
    ) -> Result<sandproof_protocol::lifecycle::PublicRequestWindow, PortError> {
        self.application().lifecycle_request_window(owner)
    }
    fn destroy_lifecycle(
        &self,
        owner: &str,
        session: SessionId,
        request: PublicDestroyRequest,
    ) -> Result<PublicAcceptance, PortError> {
        self.application()
            .destroy_lifecycle(owner, session, &request)
    }
    fn create_lifecycle(
        &self,
        owner: &str,
        request: PublicCreateRequest,
    ) -> Result<PublicAcceptance, PortError> {
        self.application().create_lifecycle(owner, &request)
    }
    fn unload_lifecycle(
        &self,
        owner: &str,
        session: SessionId,
        request: PublicUnloadRequest,
    ) -> Result<PublicAcceptance, PortError> {
        use sandproof_center_store::{DiagnosticFlow, DiagnosticScope, DiagnosticStep};
        let _scope =
            DiagnosticScope::enter(DiagnosticFlow::LifecycleUnload, DiagnosticStep::Lookup);
        self.application()
            .unload_lifecycle(owner, &session, &request)
            .inspect_err(|error| {
                diagnostics::emit(
                    DiagnosticStage::LifecycleUnloadResult,
                    DiagnosticFailure::Port(*error),
                );
            })
    }
    fn query_lifecycle(
        &self,
        owner: &str,
        session: SessionId,
    ) -> Result<PublicSessionView, PortError> {
        self.application().query_lifecycle(owner, &session)
    }
    fn resume_lifecycle(
        &self,
        owner: &str,
        session: SessionId,
        request: PublicResumeRequest,
    ) -> Result<PublicAcceptance, PortError> {
        self.application()
            .resume_lifecycle(owner, &session, &request)
    }
    fn promote_lifecycle(
        &self,
        owner: &str,
        session: SessionId,
        request: sandproof_protocol::lifecycle::PublicPromoteRequest,
    ) -> Result<sandproof_protocol::lifecycle::PublicPromoteView, PortError> {
        self.application()
            .promote_lifecycle(owner, &session, &request)
    }
    fn query_promote(
        &self,
        owner: &str,
        session: SessionId,
        promote_key: String,
    ) -> Result<sandproof_protocol::lifecycle::PublicPromoteView, PortError> {
        self.application()
            .query_promote(owner, &session, &promote_key)
    }
}

fn acceptance(intent: AcceptedLifecycleIntent) -> PublicAcceptance {
    PublicAcceptance {
        session: intent.request.binding.session,
        key: intent.request.binding.key,
        accepted_version: intent.accepted_version,
    }
}

const fn is_transitional_session_phase(phase: SessionPhase) -> bool {
    matches!(
        phase,
        SessionPhase::Creating
            | SessionPhase::Renewing
            | SessionPhase::Unloading
            | SessionPhase::Resuming
            | SessionPhase::Terminating
    )
}

const fn is_transitional_public_phase(phase: PublicSessionPhase) -> bool {
    matches!(
        phase,
        PublicSessionPhase::Creating
            | PublicSessionPhase::Renewing
            | PublicSessionPhase::Unloading
            | PublicSessionPhase::Resuming
            | PublicSessionPhase::Terminating
    )
}
