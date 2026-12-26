//! In-process occupancy only; restart responsibility belongs to the outbox.
use super::{DriveReport, DriverConfig, HostLifecycle, TemplateSource};
use sandproof_controller_service::application::{
    ApplicationError, ControllerApplication, ControllerHost,
};
use sandproof_protocol::internal::NodeIdentity;
use sandproof_protocol::lifecycle::{AcceptedLifecycleIntent, LifecycleOperation};
use std::sync::atomic::Ordering;
use std::{collections::BTreeSet, sync::Arc};
use tokio::{sync::watch, task::JoinSet};

enum Candidate {
    Create(AcceptedLifecycleIntent),
    Renew(AcceptedLifecycleIntent),
    Unload(AcceptedLifecycleIntent),
    Resume(AcceptedLifecycleIntent),
    Native(sandbox_controller_core::SandboxId, bool),
    Maintenance,
}

impl Candidate {
    fn kind(&self) -> CandidateKind {
        match self {
            Self::Create(_) => CandidateKind::Create,
            Self::Renew(_) => CandidateKind::Renew,
            Self::Unload(_) => CandidateKind::Unload,
            Self::Resume(_) => CandidateKind::Resume,
            Self::Native(_, terminal) => CandidateKind::Native {
                terminal: *terminal,
            },
            Self::Maintenance => CandidateKind::Maintenance,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CandidateKind {
    Create,
    Renew,
    Unload,
    Resume,
    Native { terminal: bool },
    Maintenance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub(crate) enum CandidateWorkClass {
    ForegroundWork,
    TerminalCleanup,
    BackgroundMaintenance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SandboxCandidateSource {
    LifecycleIntent {
        current: bool,
        terminal: bool,
        refused: bool,
    },
    NativeWorkflow {
        covered_by_intent: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub(crate) enum SchedulerTickDecision {
    Sleep,
    DispatchWork,
    DrainReleasingSlot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub(crate) enum WorkerWakeDecision {
    WakeAndClearRetry,
    ScheduleShortRetry,
    KeepQuiescent,
}

/// Pure per-sandbox candidate scheduling predicate:
/// - A `LifecycleIntent` candidate requires scheduling iff `current && !terminal && !refused`.
/// - A `NativeWorkflow` candidate (transitional phase, pending/uncertain outbox
///   action, or unreleased/`Releasing` host slot) requires scheduling iff it is
///   not already covered by a pending lifecycle intent (`!covered_by_intent`).
#[must_use]
pub(crate) fn sandbox_needs_scheduling(source: SandboxCandidateSource) -> bool {
    match source {
        SandboxCandidateSource::LifecycleIntent {
            current,
            terminal,
            refused,
        } => current && !terminal && !refused,
        SandboxCandidateSource::NativeWorkflow { covered_by_intent } => !covered_by_intent,
    }
}

/// Pure candidate classification governing `DriveReport::scanned`, semaphore
/// pool selection (`work` vs `cleanup`), and worker completion reporting
/// (`Some(advanced)` vs `None`).
pub(crate) fn classify_candidate(kind: CandidateKind) -> CandidateWorkClass {
    match kind {
        CandidateKind::Create
        | CandidateKind::Renew
        | CandidateKind::Unload
        | CandidateKind::Resume
        | CandidateKind::Native { terminal: false } => CandidateWorkClass::ForegroundWork,
        CandidateKind::Native { terminal: true } => CandidateWorkClass::TerminalCleanup,
        CandidateKind::Maintenance => CandidateWorkClass::BackgroundMaintenance,
    }
}

/// Pure tick-level scheduler decision (`scheduler.rs`):
/// - `DrainReleasingSlot`: prioritized whenever `cleanup_workflows > 0`
///   (terminal cleanup or releasing-slot drain pending), ensuring cleanup/slot
///   drainage is never starved behind regular foreground work;
/// - `DispatchWork`: when `cleanup_workflows == 0` and at least one lifecycle
///   intent or non-terminal transitional workflow is pending
///   (`pending_intents > 0 || transitional_workflows > 0`);
/// - `Sleep`: iff all three counts are `0` (quiescent steady state).
pub(crate) fn decide_scheduler_tick(
    pending_intents: usize,
    transitional_workflows: usize,
    cleanup_workflows: usize,
) -> SchedulerTickDecision {
    if cleanup_workflows > 0 {
        SchedulerTickDecision::DrainReleasingSlot
    } else if pending_intents > 0 || transitional_workflows > 0 {
        SchedulerTickDecision::DispatchWork
    } else {
        SchedulerTickDecision::Sleep
    }
}

/// Pure worker-completion wake-driver decision (`run_driver`):
/// - `Some(true)`: foreground work advanced -> clear retry timer and wake the
///   driver immediately;
/// - `Some(false)`: foreground work did not advance -> schedule bounded short
///   retry iff `short_retry_enabled && !retry_scheduled`;
/// - `None`: passive `Candidate::Maintenance` finished -> remain quiescent so
///   idle ticks never self-wake or busy-spin.
pub(crate) fn decide_worker_wake(
    worker_outcome: Option<bool>,
    short_retry_enabled: bool,
    retry_scheduled: bool,
) -> WorkerWakeDecision {
    match worker_outcome {
        Some(true) => WorkerWakeDecision::WakeAndClearRetry,
        Some(false) => {
            if short_retry_enabled && !retry_scheduled {
                WorkerWakeDecision::ScheduleShortRetry
            } else {
                WorkerWakeDecision::KeepQuiescent
            }
        }
        None => WorkerWakeDecision::KeepQuiescent,
    }
}

// Called inside the original blocking callback and its control permit.
fn recorded_candidates<H: ControllerHost>(
    app: &ControllerApplication<H>,
    node: &NodeIdentity,
) -> Result<Vec<Candidate>, ApplicationError> {
    app.check_internal_authority(node)
        .map_err(|_| ApplicationError::OutcomeUnknown)?;
    app.accept_due_work()?;
    let creates = app
        .lifecycle_pending_creates(node)
        .map_err(|_| ApplicationError::OutcomeUnknown)?;
    let mut covered = BTreeSet::new();
    let mut result = Vec::new();
    for intent in creates {
        let state = app.lifecycle_work_state_for_recorded(&intent, node)?;
        if sandbox_needs_scheduling(SandboxCandidateSource::LifecycleIntent {
            current: state.current,
            terminal: state.terminal,
            refused: state.refusal.is_some(),
        }) {
            if let Some(local) = state.local {
                covered.insert(local.sandbox);
            }
            result.push(Candidate::Create(intent));
        }
    }
    for intent in app
        .lifecycle_pending_renewals(node)
        .map_err(|_| ApplicationError::OutcomeUnknown)?
    {
        let state = app.lifecycle_work_state_for_recorded(&intent, node)?;
        if sandbox_needs_scheduling(SandboxCandidateSource::LifecycleIntent {
            current: state.current,
            terminal: state.terminal,
            refused: state.refusal.is_some(),
        }) {
            result.push(Candidate::Renew(intent));
        }
    }
    for intent in app
        .lifecycle_pending_unloads(node)
        .map_err(|_| ApplicationError::OutcomeUnknown)?
    {
        let state = app.lifecycle_work_state_for_recorded(&intent, node)?;
        if sandbox_needs_scheduling(SandboxCandidateSource::LifecycleIntent {
            current: state.current,
            terminal: state.terminal,
            refused: state.refusal.is_some(),
        }) {
            if let Some(local) = state.local {
                covered.insert(local.sandbox);
            }
            result.push(Candidate::Unload(intent));
        }
    }
    for intent in app
        .lifecycle_pending_resumes(node)
        .map_err(|_| ApplicationError::OutcomeUnknown)?
    {
        let state = app.lifecycle_work_state_for_recorded(&intent, node)?;
        if sandbox_needs_scheduling(SandboxCandidateSource::LifecycleIntent {
            current: state.current,
            terminal: state.terminal,
            refused: state.refusal.is_some(),
        }) {
            if let Some(local) = state.local {
                covered.insert(local.sandbox);
            }
            result.push(Candidate::Resume(intent));
        }
    }
    for (sandbox, is_cleanup) in app.pending_workflows()? {
        if sandbox_needs_scheduling(SandboxCandidateSource::NativeWorkflow {
            covered_by_intent: covered.contains(&sandbox),
        }) {
            result.push(Candidate::Native(sandbox, is_cleanup));
        }
    }
    // Material obligations outlive native workflows and remain in the journal.
    // This is only a scheduling entry; slow maintenance never runs in this scan.
    result.push(Candidate::Maintenance);
    Ok(result)
}

impl<H: ControllerHost + Send + 'static> HostLifecycle<H> {
    fn dispatch_candidates<T: TemplateSource>(
        &self,
        candidates: Vec<Candidate>,
        config: &DriverConfig,
        templates: &Arc<T>,
        workers: &mut JoinSet<Result<Option<bool>, ApplicationError>>,
        report: &mut DriveReport,
    ) {
        for candidate in candidates {
            let work_class = classify_candidate(candidate.kind());
            let (counted_in_scan, cleanup, emits_progress) = match work_class {
                CandidateWorkClass::ForegroundWork => (true, false, true),
                CandidateWorkClass::TerminalCleanup => (true, true, true),
                CandidateWorkClass::BackgroundMaintenance => (false, true, false),
            };
            if counted_in_scan {
                report.scanned += 1;
            }
            let Ok(permit) = self.work_permit(cleanup) else {
                if counted_in_scan {
                    report.unavailable += 1;
                }
                continue;
            };
            if workers.len() > self.max_work {
                if counted_in_scan {
                    report.unavailable += 1;
                }
                continue;
            }
            let host = self.clone();
            let templates = Arc::clone(templates);
            let config = config.clone();
            workers.spawn(async move {
                let node = config.node.clone();
                host.execute_blocking(permit, move |app| {
                    let result = match candidate {
                        Candidate::Create(intent) => {
                            let LifecycleOperation::Create { create, .. } =
                                &intent.request.operation
                            else {
                                return Err(ApplicationError::Invalid);
                            };
                            let template = templates.bound(create).ok();
                            let verification = template
                                .as_ref()
                                .and_then(|_| templates.verification(create));
                            app.advance_recorded_lifecycle_create_with_verification(
                                &intent,
                                &config.node,
                                template,
                                config.compute,
                                verification.as_deref(),
                            )
                            .map(|_| true)
                        }
                        Candidate::Unload(intent) => {
                            let result =
                                app.advance_recorded_lifecycle_unload(&intent, &config.node);
                            #[cfg(all(target_os = "linux", debug_assertions))]
                            if matches!(result, Err(ApplicationError::Busy)) {
                                crate::data_gateway::test_unload_busy(&intent, app);
                            }
                            result
                        }
                        Candidate::Resume(intent) => app.advance_recorded_lifecycle_resume(
                            &intent,
                            &config.node,
                            config.compute,
                        ),
                        Candidate::Native(sandbox, _) => app.advance_current_workflow(sandbox),
                        Candidate::Renew(intent) => app
                            .apply_recorded_lifecycle_renew(&intent, &config.node)
                            .map(|_| true),
                        Candidate::Maintenance => app.maintain().map(|_| false),
                    };
                    let advanced = if let Ok(value) = result {
                        value
                    } else {
                        // Classify against the original authority while this
                        // actual callback still owns its work permit. Failed
                        // local work must not compete again for control slots.
                        app.check_internal_authority(&node)
                            .map_err(|_| ApplicationError::OutcomeUnknown)?;
                        false
                    };
                    // Preserve business progress counters; a maintenance pass
                    // is neither a public operation nor a missing observation.
                    Ok(emits_progress.then_some(advanced))
                })
                .await
            });
        }
    }

    async fn schedule<T: TemplateSource>(
        &self,
        config: &DriverConfig,
        templates: Arc<T>,
        workers: &mut JoinSet<Result<Option<bool>, ApplicationError>>,
    ) -> Result<DriveReport, ApplicationError> {
        let node = config.node.clone();
        let mut candidates = self
            .blocking(move |app| recorded_candidates(app, &node))
            .await?;
        let mut pending_intents = 0usize;
        let mut transitional_workflows = 0usize;
        let mut cleanup_workflows = 0usize;
        for candidate in &candidates {
            match candidate.kind() {
                CandidateKind::Create
                | CandidateKind::Renew
                | CandidateKind::Unload
                | CandidateKind::Resume => pending_intents += 1,
                CandidateKind::Native { terminal: false } => transitional_workflows += 1,
                CandidateKind::Native { terminal: true } => cleanup_workflows += 1,
                CandidateKind::Maintenance => {}
            }
        }
        let mut report = DriveReport::default();
        let start = self.scan_cursor.fetch_add(1, Ordering::Relaxed);
        match decide_scheduler_tick(pending_intents, transitional_workflows, cleanup_workflows) {
            SchedulerTickDecision::Sleep => {
                // Quiescent steady state: no foreground intents or native workflows.
                // Only passive background maintenance runs so idle paused sandboxes
                // never busy-spin while retired materials can still drain.
                let maintenance: Vec<Candidate> = candidates
                    .into_iter()
                    .filter(|c| {
                        matches!(
                            classify_candidate(c.kind()),
                            CandidateWorkClass::BackgroundMaintenance
                        )
                    })
                    .collect();
                self.dispatch_candidates(maintenance, config, &templates, workers, &mut report);
            }
            SchedulerTickDecision::DrainReleasingSlot => {
                let (mut cleanup, mut foreground): (Vec<_>, Vec<_>) =
                    candidates.into_iter().partition(|c| {
                        matches!(
                            classify_candidate(c.kind()),
                            CandidateWorkClass::TerminalCleanup
                                | CandidateWorkClass::BackgroundMaintenance
                        )
                    });
                if !cleanup.is_empty() {
                    let offset = start % cleanup.len();
                    cleanup.rotate_left(offset);
                    self.dispatch_candidates(cleanup, config, &templates, workers, &mut report);
                }
                if !foreground.is_empty() {
                    let offset = start % foreground.len();
                    foreground.rotate_left(offset);
                    self.dispatch_candidates(foreground, config, &templates, workers, &mut report);
                }
            }
            SchedulerTickDecision::DispatchWork => {
                if !candidates.is_empty() {
                    let offset = start % candidates.len();
                    candidates.rotate_left(offset);
                }
                self.dispatch_candidates(candidates, config, &templates, workers, &mut report);
            }
        }
        Ok(report)
    }

    /// One finite scan. Production continues scanning while earlier sessions
    /// are blocked instead of awaiting a whole batch at each timer tick.
    /// # Errors
    /// Shared faults and panics retain explicit unknown responsibility.
    pub async fn drive_once<T: TemplateSource>(
        &self,
        config: DriverConfig,
        templates: Arc<T>,
    ) -> Result<DriveReport, ApplicationError> {
        config.validate()?;
        let mut workers = JoinSet::new();
        let mut report = self.schedule(&config, templates, &mut workers).await?;
        while let Some(result) = workers.join_next().await {
            match result.map_err(|_| ApplicationError::OutcomeUnknown)?? {
                Some(true) => report.advanced += 1,
                Some(false) => report.unavailable += 1,
                None => {}
            }
        }
        Ok(report)
    }

    /// Keep a bounded set across timer ticks. Shutdown stops issuance and
    /// awaits actual work; canceling this caller cannot refund blocking work.
    /// # Errors
    /// Corrupt or fenced authority halts new scheduling without erasing work.
    pub async fn run_driver<T: TemplateSource>(
        &self,
        config: DriverConfig,
        templates: Arc<T>,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<(), ApplicationError> {
        config.validate()?;
        let mut ticks = tokio::time::interval(config.interval);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut workers = JoinSet::new();
        let mut retry_at: Option<tokio::time::Instant> = None;
        let short_retry = config.interval.min(std::time::Duration::from_millis(10));
        loop {
            if *shutdown.borrow() {
                break;
            }
            let retry_sleep = async {
                match retry_at {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                changed = shutdown.changed() => { if changed.is_err() || *shutdown.borrow() { break } }
                result = workers.join_next(), if !workers.is_empty() => {
                    if let Some(result) = result {
                        let outcome = result.map_err(|_| ApplicationError::OutcomeUnknown)??;
                        match decide_worker_wake(
                            outcome,
                            short_retry < config.interval,
                            retry_at.is_some(),
                        ) {
                            WorkerWakeDecision::WakeAndClearRetry => {
                                retry_at = None;
                                self.wake_driver();
                            }
                            WorkerWakeDecision::ScheduleShortRetry => {
                                retry_at = Some(tokio::time::Instant::now() + short_retry);
                            }
                            WorkerWakeDecision::KeepQuiescent => {}
                        }
                    }
                }
                () = self.wakeup.notified() => {
                    retry_at = None;
                    match self.schedule(&config, Arc::clone(&templates), &mut workers).await {
                        Ok(report) => {
                            if report.scanned == 0 {
                                retry_at = None;
                            }
                        }
                        Err(ApplicationError::Busy) => {},
                        Err(error) => return Err(error),
                    }
                }
                () = retry_sleep, if retry_at.is_some() => {
                    retry_at = None;
                    match self.schedule(&config, Arc::clone(&templates), &mut workers).await {
                        Ok(_) | Err(ApplicationError::Busy) => {},
                        Err(error) => return Err(error),
                    }
                }
                _ = ticks.tick() => {
                    retry_at = None;
                    match self.schedule(&config, Arc::clone(&templates), &mut workers).await {
                        Ok(_) | Err(ApplicationError::Busy) => {},
                        Err(error) => return Err(error),
                    }
                }
            }
        }
        while let Some(result) = workers.join_next().await {
            let _ = result.map_err(|_| ApplicationError::OutcomeUnknown)??;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_needs_scheduling_exact_for_intents_and_workflows() {
        for current in [false, true] {
            for terminal in [false, true] {
                for refused in [false, true] {
                    let actual =
                        sandbox_needs_scheduling(SandboxCandidateSource::LifecycleIntent {
                            current,
                            terminal,
                            refused,
                        });
                    assert_eq!(actual, current && !terminal && !refused);
                }
            }
        }
        assert!(sandbox_needs_scheduling(
            SandboxCandidateSource::NativeWorkflow {
                covered_by_intent: false,
            }
        ));
        assert!(!sandbox_needs_scheduling(
            SandboxCandidateSource::NativeWorkflow {
                covered_by_intent: true,
            }
        ));
    }

    #[test]
    fn decide_scheduler_tick_quiescence_progress_and_drain_priority() {
        assert_eq!(decide_scheduler_tick(0, 0, 0), SchedulerTickDecision::Sleep);
        assert_eq!(
            decide_scheduler_tick(1, 0, 0),
            SchedulerTickDecision::DispatchWork
        );
        assert_eq!(
            decide_scheduler_tick(0, 2, 0),
            SchedulerTickDecision::DispatchWork
        );
        assert_eq!(
            decide_scheduler_tick(3, 4, 0),
            SchedulerTickDecision::DispatchWork
        );
        // DrainReleasingSlot takes priority whenever cleanup/releasing-slot work is pending.
        assert_eq!(
            decide_scheduler_tick(0, 0, 1),
            SchedulerTickDecision::DrainReleasingSlot
        );
        assert_eq!(
            decide_scheduler_tick(5, 3, 1),
            SchedulerTickDecision::DrainReleasingSlot
        );
    }

    #[test]
    fn classify_candidate_exhaustive_across_all_kinds() {
        for kind in [
            CandidateKind::Create,
            CandidateKind::Renew,
            CandidateKind::Unload,
            CandidateKind::Resume,
            CandidateKind::Native { terminal: false },
        ] {
            assert_eq!(classify_candidate(kind), CandidateWorkClass::ForegroundWork);
        }
        assert_eq!(
            classify_candidate(CandidateKind::Native { terminal: true }),
            CandidateWorkClass::TerminalCleanup
        );
        assert_eq!(
            classify_candidate(CandidateKind::Maintenance),
            CandidateWorkClass::BackgroundMaintenance
        );
    }

    #[test]
    fn decide_worker_wake_exhaustive_and_maintenance_never_self_wakes() {
        for short_retry_enabled in [false, true] {
            for retry_scheduled in [false, true] {
                assert_eq!(
                    decide_worker_wake(Some(true), short_retry_enabled, retry_scheduled),
                    WorkerWakeDecision::WakeAndClearRetry
                );
                assert_eq!(
                    decide_worker_wake(None, short_retry_enabled, retry_scheduled),
                    WorkerWakeDecision::KeepQuiescent
                );
                let expected_false = if short_retry_enabled && !retry_scheduled {
                    WorkerWakeDecision::ScheduleShortRetry
                } else {
                    WorkerWakeDecision::KeepQuiescent
                };
                assert_eq!(
                    decide_worker_wake(Some(false), short_retry_enabled, retry_scheduled),
                    expected_false
                );
            }
        }
    }
}
