//! Current lifecycle admission and authorized observations use one authority.
//! Host I/O never holds the center's shared decision lock.
use crate::application::diagnostics::{
    self, Failure as DiagnosticFailure, Stage as DiagnosticStage,
};
use crate::application::tenant_id;
use crate::lifecycle_dispatch::CurrentObservationError;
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

impl<H: HostPort, T: TemplateProvider> CenterApplication<SharedBusinessAuthority, H, T> {
    /// Run one lifecycle background round and report whether any pending
    /// lifecycle operations remain to be reconciled.
    pub fn lifecycle_background_round_has_pending(
        &self,
        refresh: impl FnOnce() -> Result<(), PortError>,
    ) -> bool {
        self.lifecycle_background_round(refresh);
        self.authority
            .lock()
            .ok()
            .and_then(|mut auth| crate::AuthorityPort::lifecycle_dispatch_batch(&mut *auth).ok())
            .is_some_and(|pending| !pending.is_empty())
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
        let owner = tenant_id(owner)?;
        let intent = self
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .accept_public_create(&owner, request, (&self.config).into(), || self.now())?;
        self.wake_lifecycle();
        Ok(acceptance(intent))
    }

    /// # Errors
    /// A new stale version rejects; a matching full replay returns its original acceptance.
    pub fn unload_lifecycle(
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
                    if let Some(intent) = replay {
                        return Ok(acceptance(intent));
                    }
                    // No acceptance was attempted by this readonly observation.
                    // Only the successful exact replay above establishes absence;
                    // unknown shared storage or host results remain unchanged.
                    let error = if observation_expired {
                        PortError::Busy
                    } else {
                        error
                    };
                    let left = deadline.saturating_duration_since(Instant::now());
                    if !pending || left.is_zero() {
                        diagnostics::emit(
                            DiagnosticStage::LifecycleUnloadReplayAbsent,
                            DiagnosticFailure::Port(error),
                        );
                        return Err(error);
                    }
                    // Wake reconciliation immediately and wait boundedly for state progress.
                    self.wake_lifecycle();
                    std::thread::sleep(self.config.poll_interval.min(left));
                    if Instant::now() >= deadline {
                        return Err(error);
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
        if !matches!(phase, SessionPhase::Creating | SessionPhase::Running) {
            return Err(PortError::Conflict.into());
        }
        let freeze_branches = self.uses_frozen_branch_lifecycle(owner, session)?;
        if self.is_resumed_execution(&current)? {
            let observation = self.current_resume_observation_before(&current, deadline)?;
            let authority = self
                .authority
                .lock()
                .map_err(|_| PortError::OutcomeUnknown)?;
            let now = self.now()?;
            return Ok(if freeze_branches {
                authority.accept_frozen_branch_resumed_unload(
                    owner,
                    session,
                    request,
                    &observation,
                    now,
                )?
            } else {
                authority.accept_public_resumed_unload(
                    owner,
                    session,
                    request,
                    &observation,
                    now,
                )?
            });
        }
        let observation = self.current_create_observation_before(&current, deadline)?;
        let now = self.now()?;
        let authority = self
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?;
        Ok(if freeze_branches {
            authority.accept_frozen_branch_unload(owner, session, request, &observation, now)?
        } else {
            authority.accept_public_unload(owner, session, request, &observation, now)?
        })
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
        let owner = tenant_id(owner)?;
        let intent = self
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .accept_public_resume(&owner, session, request, || self.now())?;
        self.wake_lifecycle();
        Ok(acceptance(intent))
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
        ) {
            // A local Running can already be committed while the center still
            // retains pending Create. Observe that same operation; never issue
            // another create or infer current readiness from saved history.
            if let Some(observation) = self.create_projection_observation(intent)? {
                if matches!(
                    observation.readiness,
                    CurrentCreateReadiness::Refused { .. }
                ) {
                    let mut authority = self
                        .authority
                        .lock()
                        .map_err(|_| query_lock_error(DiagnosticStage::LifecycleQueryResult))?;
                    crate::AuthorityPort::accept_lifecycle_create_refusal(
                        &mut *authority,
                        &observation,
                    )
                    .map_err(crate::application::authority_error)?;
                    return authority
                        .query_public_lifecycle(owner, session)
                        .inspect_err(|error| {
                            diagnostics::emit(
                                DiagnosticStage::LifecycleQueryResult,
                                DiagnosticFailure::Port(*error),
                            );
                        });
                }
                let CurrentCreateReadiness::Observed { facts } = &observation.readiness else {
                    return Err(PortError::Busy);
                };
                let mut authority = self
                    .authority
                    .lock()
                    .map_err(|_| query_lock_error(DiagnosticStage::LifecycleQueryResult))?;
                crate::AuthorityPort::accept_lifecycle_create_observation(
                    &mut *authority,
                    &observation,
                )
                .map_err(crate::application::authority_error)?;
                // Commit/reaffirm first, then inspect a fresh authority under
                // the same short lock. A newer unload/termination cannot be
                // overwritten by the result of the detached observation.
                let (current, phase) = authority.public_lifecycle_intent(owner, session)?;
                if current != *intent
                    || phase != SessionPhase::Running
                    || self.now()? >= facts.end_at_ms
                {
                    return Err(PortError::Busy);
                }
                return Ok(PublicSessionView {
                    session: session.clone(),
                    operation: current.request.binding.key.clone(),
                    current_version: current.accepted_version,
                    phase: PublicSessionPhase::Running,
                    unload_outcome: None,
                    create_refusal: None,
                });
            }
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
