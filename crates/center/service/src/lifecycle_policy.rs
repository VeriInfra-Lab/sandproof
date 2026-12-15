//! Pure lifecycle routing, admission, replay, and reconcile decision logic.
//!
//! Keeping these decision functions pure (plain enums, booleans, and integers,
//! with zero `tokio`, `Instant`, heap collections, or I/O) enables clean
//! Charon/Aeneas extraction and `L3:KernelProved` verification in Lean 4
//! while preserving exact production behavior in `lifecycle.rs` and
//! `lifecycle_dispatch.rs`.

/// Coarse session phase classification used by pure lifecycle admission and
/// projection guards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LifecyclePhaseKind {
    Creating,
    Running,
    Terminating,
    Other,
}

/// Pure routing decision for `renewal_checkpoint_route`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RenewalCheckpointRouteDecision {
    UseOrdinaryListener,
    UseSelectedRoute,
    Pending,
}

/// Decide whether a lifecycle observation probe uses the ordinary listener,
/// a unique unfenced restore route, or stays `Pending` due to ambiguity/fence.
#[must_use]
pub(crate) const fn decide_renewal_checkpoint_route(
    is_renew: bool,
    matching_unfenced_routes: u64,
    checkpoint_is_fenced: bool,
) -> RenewalCheckpointRouteDecision {
    if !is_renew {
        return RenewalCheckpointRouteDecision::UseOrdinaryListener;
    }
    if matching_unfenced_routes >= 2 {
        return RenewalCheckpointRouteDecision::Pending;
    }
    if matching_unfenced_routes == 1 {
        return RenewalCheckpointRouteDecision::UseSelectedRoute;
    }
    if checkpoint_is_fenced {
        RenewalCheckpointRouteDecision::Pending
    } else {
        RenewalCheckpointRouteDecision::UseOrdinaryListener
    }
}

/// Readiness variant reported by a detached Create/Renew host observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CreateReadinessKind {
    Observed,
    Refused,
    Pending,
    NotCurrent,
    NotRunning,
    Expired,
}

/// Pure post-probe readiness decision in `current_create_observation_before`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CreateObservationReadinessDecision {
    ProceedToFinalize,
    AcceptRefused,
    Pending,
    HostBusy,
    Superseded,
    TimedOut,
    FailClockRegression,
}

/// Validate clock monotonicity, reply deadline, request/intent match, and
/// reported readiness before checking observation freshness or checkpoint recheck.
#[must_use]
pub(crate) const fn decide_create_observation_readiness(
    before_ms: u64,
    after_ms: u64,
    deadline_ok: bool,
    matches_request: bool,
    matches_current: bool,
    readiness: CreateReadinessKind,
) -> CreateObservationReadinessDecision {
    if after_ms < before_ms {
        return CreateObservationReadinessDecision::FailClockRegression;
    }
    if !deadline_ok {
        return CreateObservationReadinessDecision::TimedOut;
    }
    if !matches_request || !matches_current {
        return CreateObservationReadinessDecision::Superseded;
    }
    match readiness {
        CreateReadinessKind::Refused => CreateObservationReadinessDecision::AcceptRefused,
        CreateReadinessKind::Observed => CreateObservationReadinessDecision::ProceedToFinalize,
        CreateReadinessKind::Pending => CreateObservationReadinessDecision::Pending,
        CreateReadinessKind::NotCurrent
        | CreateReadinessKind::NotRunning
        | CreateReadinessKind::Expired => CreateObservationReadinessDecision::HostBusy,
    }
}

/// Pure finalization decision for an `Observed` Create/Renew probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CreateObservationFinalizeDecision {
    AcceptObserved,
    HostBusy,
    Superseded,
    TimedOut,
}

/// Verify checkpoint route stability (for renewals) and observation time-window
/// freshness before accepting an `Observed` Create/Renew probe.
#[must_use]
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) const fn decide_create_observation_finalize(
    checkpoint_required: bool,
    checkpoint_snapshot_present: bool,
    checkpoint_route_matches: bool,
    checkpoint_deadline_ok: bool,
    policy_healthy: bool,
    after_ms: u64,
    end_at_ms: u64,
) -> CreateObservationFinalizeDecision {
    if checkpoint_required {
        if !checkpoint_snapshot_present || !checkpoint_route_matches {
            return CreateObservationFinalizeDecision::Superseded;
        }
        if !checkpoint_deadline_ok {
            return CreateObservationFinalizeDecision::TimedOut;
        }
    }
    if !policy_healthy || after_ms >= end_at_ms {
        CreateObservationFinalizeDecision::HostBusy
    } else {
        CreateObservationFinalizeDecision::AcceptObserved
    }
}

/// Pure admission & authority-target selection for `accept_unload_from_current_observation`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnloadAdmissionDecision {
    RejectConflict,
    AcceptFrozenResumed,
    AcceptPublicResumed,
    AcceptFrozenCreate,
    AcceptPublicCreate,
}

/// Admit public unload only from `Creating` or `Running` phase and route to the
/// matching resumed/create and frozen/public authority acceptance path.
#[must_use]
pub(crate) const fn decide_unload_admission(
    phase: LifecyclePhaseKind,
    is_resumed: bool,
    freeze_branches: bool,
) -> UnloadAdmissionDecision {
    match phase {
        LifecyclePhaseKind::Creating | LifecyclePhaseKind::Running => {
            match (is_resumed, freeze_branches) {
                (true, true) => UnloadAdmissionDecision::AcceptFrozenResumed,
                (true, false) => UnloadAdmissionDecision::AcceptPublicResumed,
                (false, true) => UnloadAdmissionDecision::AcceptFrozenCreate,
                (false, false) => UnloadAdmissionDecision::AcceptPublicCreate,
            }
        }
        LifecyclePhaseKind::Terminating | LifecyclePhaseKind::Other => {
            UnloadAdmissionDecision::RejectConflict
        }
    }
}

/// Pure retry/replay/failure decision after an unload observation error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnloadRetryDecision {
    ReturnReplay,
    SleepAndRetry,
    FailEmitDiagnostic { map_deadline_to_busy: bool },
}

/// Prefer an exact committed replay if present; otherwise sleep and retry only
/// while the error is `Pending` and positive reply budget remains.
#[must_use]
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) const fn decide_unload_retry(
    has_replay: bool,
    is_pending: bool,
    has_time_left: bool,
    observation_expired: bool,
) -> UnloadRetryDecision {
    if has_replay {
        return UnloadRetryDecision::ReturnReplay;
    }
    if !is_pending || !has_time_left {
        UnloadRetryDecision::FailEmitDiagnostic {
            map_deadline_to_busy: observation_expired,
        }
    } else {
        UnloadRetryDecision::SleepAndRetry
    }
}

/// Pure decision for projecting `PublicSessionPhase::Running` after accepting
/// a detached create observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QueryProjectionDecision {
    ReturnRunning,
    ReturnBusy,
}

/// Project `Running` only if the committed authority intent still matches,
/// phase is `Running`, and the observed lease has not expired (`now_ms < end_at_ms`).
#[must_use]
pub(crate) const fn decide_query_projection_running(
    intent_matches: bool,
    phase: LifecyclePhaseKind,
    now_ms: u64,
    end_at_ms: u64,
) -> QueryProjectionDecision {
    if intent_matches && matches!(phase, LifecyclePhaseKind::Running) && now_ms < end_at_ms {
        QueryProjectionDecision::ReturnRunning
    } else {
        QueryProjectionDecision::ReturnBusy
    }
}

/// Pure pending-work check for `lifecycle_background_round_has_pending`.
#[must_use]
pub(crate) const fn decide_lifecycle_background_pending(
    lock_ok: bool,
    batch_ok: bool,
    pending_count: usize,
) -> bool {
    lock_ok && batch_ok && pending_count > 0
}

/// Operation kind for `reconcile_lifecycle_intent` dispatch routing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReconcileOperationKind {
    Create,
    Renew,
    Unload,
    Resume,
    Destroy,
}

/// Pure dispatch target for `reconcile_lifecycle_intent`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReconcileTarget {
    SkipNotCurrent,
    Unload,
    Terminal,
    Resume,
    CreateOrRenew,
}

/// Route a recorded current lifecycle intent to its exact reconciliation handler.
#[must_use]
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) const fn decide_reconcile_target(
    record_ok: bool,
    record_matches: bool,
    record_current: bool,
    op: ReconcileOperationKind,
    is_resumed_exec: bool,
) -> ReconcileTarget {
    if !record_ok || !record_matches || !record_current {
        return ReconcileTarget::SkipNotCurrent;
    }
    match op {
        ReconcileOperationKind::Unload => ReconcileTarget::Unload,
        ReconcileOperationKind::Destroy => ReconcileTarget::Terminal,
        ReconcileOperationKind::Create
        | ReconcileOperationKind::Renew
        | ReconcileOperationKind::Resume => {
            if is_resumed_exec {
                ReconcileTarget::Resume
            } else if matches!(
                op,
                ReconcileOperationKind::Create | ReconcileOperationKind::Renew
            ) {
                ReconcileTarget::CreateOrRenew
            } else {
                ReconcileTarget::SkipNotCurrent
            }
        }
    }
}

/// Pure decision for `reconcile_unload` host observation handling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnloadObserveDecision {
    NotReady,
    TimedOut,
    AcceptUnloaded,
    AcceptContinued,
}

/// Validate a host unload observation before taking the authority lock.
#[must_use]
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) const fn decide_reconcile_unload_observation(
    host_ok: bool,
    matches_request: bool,
    has_unloaded: bool,
    has_continued: bool,
    deadline_ok: bool,
) -> UnloadObserveDecision {
    if !host_ok || !matches_request || (!has_unloaded && !has_continued) {
        return UnloadObserveDecision::NotReady;
    }
    if !deadline_ok {
        return UnloadObserveDecision::TimedOut;
    }
    if has_continued {
        UnloadObserveDecision::AcceptContinued
    } else {
        UnloadObserveDecision::AcceptUnloaded
    }
}

/// Pure outcome classification for authority CAS/decision writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AuthoritySaveOutcome {
    Ok,
    RecoverableConflict,
    FatalError,
}

/// Pure decision for `reconcile_terminal` host observation check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TerminalObserveDecision {
    NotReady,
    PersistTerminal,
}

/// Accept a terminal host observation for authority persistence only if the host
/// call succeeded, matched the intent, and reported `Cleaned`.
#[must_use]
pub(crate) const fn decide_reconcile_terminal_observation(
    host_ok: bool,
    matches_request: bool,
    is_cleaned: bool,
) -> TerminalObserveDecision {
    if host_ok && matches_request && is_cleaned {
        TerminalObserveDecision::PersistTerminal
    } else {
        TerminalObserveDecision::NotReady
    }
}

/// Pure decision for the persist-before-confirm sequence in `reconcile_terminal`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TerminalConfirmDecision {
    ConfirmedDone,
    NotReady,
    PropagateAuthorityError,
}

/// Complete terminal reconciliation iff the authority persisted the terminal fact,
/// the host confirmation succeeded and matched, and the authority persisted the
/// confirmation.
#[must_use]
pub(crate) const fn decide_reconcile_terminal_confirm(
    observe_saved: AuthoritySaveOutcome,
    host_confirm_ok: bool,
    host_confirm_matches: bool,
    confirm_saved: AuthoritySaveOutcome,
) -> TerminalConfirmDecision {
    match observe_saved {
        AuthoritySaveOutcome::Ok => {
            if !host_confirm_ok || !host_confirm_matches {
                return TerminalConfirmDecision::NotReady;
            }
            match confirm_saved {
                AuthoritySaveOutcome::Ok => TerminalConfirmDecision::ConfirmedDone,
                AuthoritySaveOutcome::RecoverableConflict => TerminalConfirmDecision::NotReady,
                AuthoritySaveOutcome::FatalError => {
                    TerminalConfirmDecision::PropagateAuthorityError
                }
            }
        }
        AuthoritySaveOutcome::RecoverableConflict => TerminalConfirmDecision::NotReady,
        AuthoritySaveOutcome::FatalError => TerminalConfirmDecision::PropagateAuthorityError,
    }
}

/// Pure wait-loop step decision for `wait_current_running`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaitRunningDecision {
    RunningReady,
    RetryPoll,
    TimedOut,
    FailClosedUnknown,
}

/// Decide whether `wait_current_running` returns ready, retries polling, times
/// out, or fails closed with `OutcomeUnknown`.
#[must_use]
#[allow(clippy::fn_params_excessive_bools, clippy::too_many_arguments)]
pub(crate) const fn decide_wait_running_step(
    intent_matches: bool,
    is_terminating: bool,
    observed: bool,
    phase: LifecyclePhaseKind,
    has_running_facts: bool,
    now_ms: u64,
    end_at_ms: u64,
    post_deadline_ok: bool,
) -> WaitRunningDecision {
    if !intent_matches || is_terminating {
        return WaitRunningDecision::FailClosedUnknown;
    }
    if observed && matches!(phase, LifecyclePhaseKind::Running) {
        if !has_running_facts {
            return WaitRunningDecision::FailClosedUnknown;
        }
        if now_ms < end_at_ms {
            return if post_deadline_ok {
                WaitRunningDecision::RunningReady
            } else {
                WaitRunningDecision::TimedOut
            };
        }
    }
    WaitRunningDecision::RetryPoll
}

/// Pure wait-loop step decision for `wait_current_terminal_before`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaitTerminalDecision {
    CleanedReady,
    RetryPoll,
    TimedOut,
    FailClosedUnknown,
}

/// Decide terminal completion when the active session record has already been
/// retired into the retention lane.
#[must_use]
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) const fn decide_wait_terminal_absent(
    last_retired_present: bool,
    last_retired_cleaned: bool,
    last_retired_matches: bool,
    deadline_ok: bool,
) -> WaitTerminalDecision {
    if !deadline_ok {
        return WaitTerminalDecision::TimedOut;
    }
    if last_retired_present && last_retired_cleaned && last_retired_matches {
        WaitTerminalDecision::CleanedReady
    } else {
        WaitTerminalDecision::FailClosedUnknown
    }
}

/// Decide terminal completion while the session record is still present.
#[must_use]
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) const fn decide_wait_terminal_present(
    has_current_op: bool,
    intent_matches: bool,
    has_terminal: bool,
    terminal_cleaned: bool,
    terminal_matches: bool,
    deadline_ok: bool,
) -> WaitTerminalDecision {
    if !has_current_op || !intent_matches {
        return WaitTerminalDecision::FailClosedUnknown;
    }
    if has_terminal && terminal_cleaned && terminal_matches {
        if deadline_ok {
            WaitTerminalDecision::CleanedReady
        } else {
            WaitTerminalDecision::TimedOut
        }
    } else {
        WaitTerminalDecision::RetryPoll
    }
}
