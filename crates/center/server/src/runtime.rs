//! One center product: shared authority, original SDK parser, registered mTLS
//! hosts and separate finite lifecycle/material workers. No local VM assembly.
use crate::{
    artifacts,
    entry::{Envelope, registration_matches},
    observation,
};
use sandproof_api::admission::{RequestAdmission, RequestClass};
use sandproof_center_service::{
    CenterApplication, RegisteredHosts,
    business::{BusinessTemplates, SharedBusinessAuthority},
    deployment::CenterAssemblyInputs,
};
use sandproof_center_store::{RedisLedger, WriterLease, authority::CenterAuthority};
use sandproof_data_transport::GatewayListener;
use std::{sync::Arc, time::Duration};
use tokio::{sync::watch, task::JoinSet};

type Templates = BusinessTemplates<artifacts::ProtectedCandidates, RegisteredHosts>;
type Application = CenterApplication<SharedBusinessAuthority, RegisteredHosts, Templates>;

pub async fn serve(inputs: CenterAssemblyInputs) -> Result<(), &'static str> {
    let authority = open_authority(
        &inputs.writer_root,
        inputs.redis_endpoint,
        inputs.store,
        &inputs.provisioning,
    )?;
    validate_checkpoint_writer(&authority, inputs.checkpoint_save.as_ref())?;
    let hosts = RegisteredHosts::new(inputs.hosts, tokio::runtime::Handle::current())
        .map_err(|_| "registered host transport rejected")?;
    let prepared = artifacts::assemble(
        authority.clone(),
        hosts.clone(),
        inputs.artifacts,
        tokio::runtime::Handle::current(),
    )
    .map_err(|_| "protected artifact service rejected")?;
    let background_candidates = prepared.candidates.clone();
    let templates = BusinessTemplates::new(authority.clone(), prepared.candidates, hosts.clone())
        .map_err(|_| "template authority assembly rejected")?
        .with_checkpoint_writer(
            inputs
                .checkpoint_save
                .as_ref()
                .and_then(|policy| policy.writer_revision.clone()),
        );
    let background_templates = templates.clone();
    let observation = ObservationWork {
        authority: authority.clone(),
        hosts: hosts.clone(),
        policy: inputs.node_observation,
        handle: tokio::runtime::Handle::current(),
    };
    let material_deadline = inputs.application.reply_timeout;
    let application = Arc::new(
        CenterApplication::new(
            authority,
            hosts,
            templates,
            inputs.application,
            &inputs.token_key,
        )
        .map_err(|_| "center application assembly rejected")?
        .with_lifecycle_observation_policy(inputs.node_observation)
        .map_err(|_| "center lifecycle observation policy rejected")?
        .with_whole_machine_branch_lifecycle(inputs.whole_machine_branch_lifecycle),
    );
    let checkpoint_save = inputs.checkpoint_save.is_some();
    let boundaries = crate::boundaries::bind(
        Arc::clone(&application),
        inputs.bind,
        inputs.credentials,
        inputs.private_build_boundary,
        Arc::clone(&inputs.admission),
        inputs.transfers.clone(),
        (inputs.branching_enabled, inputs.checkpoint_save),
    )
    .await?;
    let artifact_listener = prepared.service.listen().await?;
    let (shutdown, observed_shutdown) = watch::channel(false);
    let mut tasks = JoinSet::new();
    let write_idle = Duration::from_secs(inputs.transfers.write_idle_seconds);
    tasks.spawn(serve_listener(
        boundaries.public,
        shutdown.subscribe(),
        write_idle,
        "public center listener failed",
    ));
    tasks.spawn(async move {
        artifact_listener
            .serve(observed_shutdown.clone())
            .await
            .map_err(|_| "protected artifact listener failed")
    });
    if let Some(private) = boundaries.private {
        tasks.spawn(serve_listener(
            private,
            shutdown.subscribe(),
            write_idle,
            "private center listener failed",
        ));
    }
    spawn_backgrounds(
        &mut tasks,
        BackgroundWork {
            application,
            templates: background_templates,
            candidates: background_candidates,
            admission: inputs.admission,
            deadline: material_deadline,
            interval: inputs.expiry_scan_interval,
            branching: inputs.branching_enabled,
            checkpoint_save,
        },
        observation,
        &shutdown,
    );
    supervise(tasks, shutdown).await
}

fn validate_checkpoint_writer(
    authority: &SharedBusinessAuthority,
    policy: Option<&sandproof_center_service::CheckpointSavePolicy>,
) -> Result<(), &'static str> {
    let Some(writer) = policy.and_then(|policy| policy.writer_revision.as_ref()) else {
        return Ok(());
    };
    let original = authority
        .snapshot()
        .map_err(|_| "original checkpoint authority unavailable")?;
    let role = original.metadata.artifact_role(writer);
    let matching = original
        .center
        .nodes()
        .iter()
        .filter(|node| node.role == role);
    if matching
        .clone()
        .any(|node| original.metadata.cache_is_cut_off(&node.identity, writer))
        && matching
            .clone()
            .all(|node| original.metadata.cache_is_cut_off(&node.identity, writer))
    {
        return Err("the selected checkpoint writer has no unretired carrier node");
    }
    Ok(())
}

fn open_authority(
    writer_root: &std::path::Path,
    endpoint: sandproof_center_store::RedisEndpoint,
    store: sandproof_center_store::StoreConfig,
    provisioning: &Envelope,
) -> Result<SharedBusinessAuthority, &'static str> {
    let lease = WriterLease::acquire(writer_root, provisioning.center.deployment().clone())
        .map_err(|_| "center writer lease unavailable")?;
    let (ledger, original) = RedisLedger::<Envelope>::open(endpoint, store, lease)
        .map_err(|_| "original center authority unavailable")?;
    if !registration_matches(original.state(), provisioning) {
        return Err("original center registration does not match protected configuration");
    }
    Ok(SharedBusinessAuthority::new(
        CenterAuthority::attach(ledger)
            .map_err(|_| "original center authority could not be durably confirmed")?,
    ))
}

struct BackgroundWork {
    application: Arc<Application>,
    templates: Templates,
    candidates: artifacts::ProtectedCandidates,
    admission: Arc<RequestAdmission>,
    deadline: Duration,
    interval: Duration,
    branching: bool,
    checkpoint_save: bool,
}

fn spawn_backgrounds(
    tasks: &mut JoinSet<Result<(), &'static str>>,
    work: BackgroundWork,
    observation: ObservationWork,
    shutdown: &watch::Sender<bool>,
) {
    if work.branching {
        tasks.spawn(coordinate_branches(
            Arc::clone(&work.application),
            Arc::clone(&work.admission),
            work.interval,
            shutdown.subscribe(),
        ));
    }
    if work.checkpoint_save {
        tasks.spawn(coordinate_checkpoints(
            Arc::clone(&work.application),
            Arc::clone(&work.admission),
            work.interval,
            shutdown.subscribe(),
        ));
    }
    let mut background_shutdown = shutdown.subscribe();
    let mut material_shutdown = shutdown.subscribe();
    let material_application = Arc::clone(&work.application);
    let material_admission = Arc::clone(&work.admission);
    tasks.spawn(async move {
        coordinate_material(
            material_application,
            work.templates,
            work.candidates,
            material_admission,
            work.deadline,
            work.interval,
            &mut material_shutdown,
        )
        .await
    });
    tasks.spawn(async move {
        coordinate(
            work.application,
            observation,
            work.admission,
            work.interval,
            &mut background_shutdown,
        )
        .await
    });
}

async fn coordinate_branches(
    application: Arc<Application>,
    admission: Arc<RequestAdmission>,
    interval: Duration,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), &'static str> {
    let wakeup = Arc::clone(application.branch_wakeup());
    let mut cursor = 0;
    while !*shutdown.borrow() {
        let deadline = tokio::time::Instant::now() + interval;
        // The ledger owns unknown work until the next confirmed round.
        let _ = application
            .branch_background_round(&admission, &mut cursor)
            .await;
        tokio::select! {
            biased;
            () = wait_shutdown(&mut shutdown) => break,
            () = wakeup.notified() => {}
            () = tokio::time::sleep_until(deadline) => {}
        }
    }
    Ok(())
}

async fn coordinate_checkpoints(
    application: Arc<Application>,
    admission: Arc<RequestAdmission>,
    interval: Duration,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), &'static str> {
    let wakeup = Arc::clone(application.checkpoint_wakeup());
    let mut cursor = 0;
    while !*shutdown.borrow() {
        let deadline = tokio::time::Instant::now() + interval;
        let _ = application
            .checkpoint_background_round(&admission, &mut cursor)
            .await;
        tokio::select! {
            biased;
            () = wait_shutdown(&mut shutdown) => break,
            () = wakeup.notified() => {}
            () = tokio::time::sleep_until(deadline) => {}
        }
    }
    Ok(())
}

async fn supervise(
    mut tasks: JoinSet<Result<(), &'static str>>,
    shutdown: watch::Sender<bool>,
) -> Result<(), &'static str> {
    let mut result = tokio::select! {
        result = termination_signal() => result,
        stopped = tasks.join_next() => match stopped {
            Some(Ok(Err(error))) => Err(error),
            _ => Err("center service stopped unexpectedly"),
        },
    };
    let _ = shutdown.send(true);
    // Closing center channels never claims VM termination. Accepted operations
    // remain in the original authority and the host continues its own expiry.
    while let Some(stopped) = tasks.join_next().await {
        let completion = match stopped {
            Ok(completion) => completion,
            Err(_) => Err("center worker stopped abnormally"),
        };
        result = result.and(completion);
    }
    result
}

async fn serve_listener(
    listener: crate::boundaries::Listener,
    mut shutdown: watch::Receiver<bool>,
    write_idle: Duration,
    failure: &'static str,
) -> Result<(), &'static str> {
    axum::serve(
        GatewayListener::new(listener.socket, Some(write_idle)),
        listener.router,
    )
    .with_graceful_shutdown(async move {
        wait_shutdown(&mut shutdown).await;
    })
    .await
    .map_err(|_| failure)
}

#[derive(Clone)]
struct ObservationWork {
    authority: SharedBusinessAuthority,
    hosts: RegisteredHosts,
    policy: sandproof_center_service::NodeObservationPolicy,
    handle: tokio::runtime::Handle,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RoundOutcome {
    Shutdown,
    Woken,
    Timer,
}

const FAST_RECONCILE_INTERVAL: Duration = Duration::from_millis(75);
const FAST_RECONCILE_WINDOW: Duration = Duration::from_secs(15);

fn should_refresh_observation(
    last_refresh: Option<tokio::time::Instant>,
    now: tokio::time::Instant,
    interval: Duration,
) -> bool {
    last_refresh.is_none_or(|prev| now.saturating_duration_since(prev) >= interval)
}

async fn coordinate(
    application: Arc<Application>,
    observation: ObservationWork,
    admission: Arc<RequestAdmission>,
    interval: Duration,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<(), &'static str> {
    use std::sync::atomic::{AtomicBool, Ordering};

    let wakeup = Arc::clone(application.lifecycle_wakeup());
    let mut last_refresh: Option<tokio::time::Instant> = None;
    let mut fast_until: Option<tokio::time::Instant> = None;
    while !*shutdown.borrow() {
        let now = tokio::time::Instant::now();
        let do_refresh = should_refresh_observation(last_refresh, now, interval);
        if do_refresh {
            last_refresh = Some(now);
        }
        let round_interval = if fast_until.is_some_and(|deadline| now < deadline) {
            interval.min(FAST_RECONCILE_INTERVAL)
        } else {
            fast_until = None;
            interval
        };
        let app = Arc::clone(&application);
        let observation = observation.clone();
        let has_pending = Arc::new(AtomicBool::new(false));
        let has_pending_flag = Arc::clone(&has_pending);
        let check_pending = fast_until.is_some();
        let outcome = observation_round_outcome(
            &admission,
            round_interval,
            shutdown,
            Some(&wakeup),
            move || {
                let pending = if do_refresh {
                    if check_pending {
                        app.lifecycle_background_round_has_pending(|| {
                            observation::refresh(
                                &observation.authority,
                                &observation.hosts,
                                observation.policy,
                                &observation.handle,
                            )
                        })
                    } else {
                        app.lifecycle_background_round(|| {
                            observation::refresh(
                                &observation.authority,
                                &observation.hosts,
                                observation.policy,
                                &observation.handle,
                            )
                        });
                        false
                    }
                } else {
                    app.lifecycle_background_round_has_pending(|| Ok(()))
                };
                has_pending_flag.store(pending, Ordering::Relaxed);
            },
        )
        .await?;
        match outcome {
            RoundOutcome::Shutdown => break,
            RoundOutcome::Woken => {
                fast_until = Some(tokio::time::Instant::now() + FAST_RECONCILE_WINDOW);
            }
            RoundOutcome::Timer => {
                if !has_pending.load(Ordering::Relaxed) {
                    fast_until = None;
                }
            }
        }
    }
    Ok(())
}

#[cfg_attr(not(test), allow(dead_code))]
async fn observation_round(
    admission: &RequestAdmission,
    interval: Duration,
    shutdown: &mut watch::Receiver<bool>,
    work: impl FnOnce() + Send + 'static,
) -> Result<bool, &'static str> {
    observation_round_with_wakeup(admission, interval, shutdown, None, work).await
}

async fn observation_round_with_wakeup(
    admission: &RequestAdmission,
    interval: Duration,
    shutdown: &mut watch::Receiver<bool>,
    wakeup: Option<&tokio::sync::Notify>,
    work: impl FnOnce() + Send + 'static,
) -> Result<bool, &'static str> {
    Ok(
        observation_round_outcome(admission, interval, shutdown, wakeup, work).await?
            != RoundOutcome::Shutdown,
    )
}

async fn observation_round_outcome(
    admission: &RequestAdmission,
    interval: Duration,
    shutdown: &mut watch::Receiver<bool>,
    wakeup: Option<&tokio::sync::Notify>,
    work: impl FnOnce() + Send + 'static,
) -> Result<RoundOutcome, &'static str> {
    // The configured scan interval starts with the round, not after its I/O.
    // A slow original status call must not consume most of its health window
    // and then wait another full interval. There is only one actual worker:
    // an overdue round proceeds once, without queuing missed intervals.
    let next = tokio::time::Instant::now() + interval;
    blocking_round(admission, RequestClass::Background, work).await?;
    let woken = async {
        match wakeup {
            Some(notify) => notify.notified().await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        biased;
        () = wait_shutdown(shutdown) => Ok(RoundOutcome::Shutdown),
        () = woken => Ok(RoundOutcome::Woken),
        () = tokio::time::sleep_until(next) => Ok(RoundOutcome::Timer),
    }
}

/// Material I/O is serial and finite within its own reserved slot. Work is
/// derived from the original catalog/Checking records, never another queue.
/// Cancellation retains the worker's slot until its actual work completes.
async fn coordinate_material(
    application: Arc<Application>,
    templates: Templates,
    candidates: artifacts::ProtectedCandidates,
    admission: Arc<RequestAdmission>,
    deadline: Duration,
    interval: Duration,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<(), &'static str> {
    let wakeup = Arc::clone(application.material_wakeup());
    while !*shutdown.borrow() {
        let app = Arc::clone(&application);
        let templates = templates.clone();
        let candidates = candidates.clone();
        blocking_round(&admission, RequestClass::Material, move || {
            let _scope = sandproof_center_store::DiagnosticScope::enter(
                sandproof_center_store::DiagnosticFlow::Background,
                sandproof_center_store::DiagnosticStep::Material,
            );
            let _ = candidates.prepare_static(deadline);
            let _ = templates.reconcile_once(app.as_ref());
        })
        .await?;
        tokio::select! {
            biased;
            () = wait_shutdown(shutdown) => break,
            () = wakeup.notified() => {},
            () = tokio::time::sleep(interval) => {},
        }
    }
    Ok(())
}

async fn blocking_round(
    admission: &RequestAdmission,
    class: RequestClass,
    work: impl FnOnce() + Send + 'static,
) -> Result<(), &'static str> {
    let lease = admission
        .try_acquire(class)
        .ok_or("center background budget unavailable")?;
    tokio::task::spawn_blocking(move || {
        let _lease = lease;
        work();
    })
    .await
    .map_err(|_| "center background worker failed")
}

async fn wait_shutdown(shutdown: &mut watch::Receiver<bool>) {
    while !*shutdown.borrow() {
        if shutdown.changed().await.is_err() {
            break;
        }
    }
}

async fn termination_signal() -> Result<(), &'static str> {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|_| "center shutdown signal unavailable")?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result.map_err(|_| "center shutdown signal unavailable"),
        _ = terminate.recv() => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn assert_observation_schedule(work_seconds: u64) {
        let admission = Arc::new(RequestAdmission::default());
        let (shutdown, mut receiver) = watch::channel(false);
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let budget = Arc::clone(&admission);
        let before = tokio::time::Instant::now();
        let task = tokio::spawn(async move {
            observation_round(&budget, Duration::from_secs(2), &mut receiver, move || {
                started.send(()).unwrap();
                wait.recv().unwrap();
            })
            .await
            .unwrap()
        });
        ready.await.unwrap();
        assert!(admission.try_acquire(RequestClass::Background).is_none());
        tokio::time::advance(Duration::from_secs(work_seconds)).await;
        release.send(()).unwrap();
        assert!(task.await.unwrap());
        assert_eq!(before.elapsed(), Duration::from_secs(work_seconds.max(2)));
        assert!(admission.try_acquire(RequestClass::Background).is_some());
        // A subsequent short round waits one original interval. Missed time
        // cannot create a catch-up queue, parallel round, or burst of replays.
        let before = tokio::time::Instant::now();
        assert!(
            observation_round(
                &admission,
                Duration::from_secs(2),
                &mut shutdown.subscribe(),
                || {}
            )
            .await
            .unwrap()
        );
        assert_eq!(before.elapsed(), Duration::from_secs(2));
    }

    #[tokio::test(start_paused = true)]
    async fn short_observation_work_counts_toward_the_original_scan_interval() {
        assert_observation_schedule(1).await;
    }

    #[tokio::test(start_paused = true)]
    async fn slow_observation_round_does_not_add_another_interval_or_replay_missed_rounds() {
        assert_observation_schedule(6).await;
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_waits_for_original_observation_work_without_releasing_its_slot() {
        let admission = Arc::new(RequestAdmission::default());
        let (shutdown, mut receiver) = watch::channel(false);
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let budget = Arc::clone(&admission);
        let task = tokio::spawn(async move {
            observation_round(&budget, Duration::from_secs(2), &mut receiver, move || {
                started.send(()).unwrap();
                wait.recv().unwrap();
            })
            .await
            .unwrap()
        });
        ready.await.unwrap();
        tokio::time::advance(Duration::from_secs(6)).await;
        shutdown.send(true).unwrap();
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
        assert!(admission.try_acquire(RequestClass::Background).is_none());
        release.send(()).unwrap();
        assert!(!task.await.unwrap());
        assert!(admission.try_acquire(RequestClass::Background).is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn blocked_material_does_not_block_lifecycle_and_cancel_does_not_release_its_slot() {
        let admission = Arc::new(RequestAdmission::default());
        let (started, observed) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let (finished, completion) = tokio::sync::oneshot::channel();
        let budget = Arc::clone(&admission);
        let material = tokio::spawn(async move {
            blocking_round(&budget, RequestClass::Material, move || {
                started.send(()).unwrap();
                wait.recv().unwrap();
                finished.send(()).unwrap();
            })
            .await
        });
        observed.await.unwrap();
        material.abort();
        let _ = material.await;
        assert!(admission.try_acquire(RequestClass::Material).is_none());
        // Exact production dispatch helper while material is still running.
        blocking_round(&admission, RequestClass::Background, || {})
            .await
            .unwrap();
        assert!(admission.try_acquire(RequestClass::Control).is_some());
        release.send(()).unwrap();
        completion.await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn notify_wakeup_completes_observation_round_without_waiting_for_fallback_timer() {
        let admission = Arc::new(RequestAdmission::default());
        let (_shutdown, mut receiver) = watch::channel(false);
        let notify = Arc::new(tokio::sync::Notify::new());
        let trigger = Arc::clone(&notify);
        let started = std::time::Instant::now();
        let task = tokio::spawn(async move {
            observation_round_with_wakeup(
                &admission,
                Duration::from_secs(5),
                &mut receiver,
                Some(&notify),
                || {},
            )
            .await
            .unwrap()
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        trigger.notify_one();
        assert!(task.await.unwrap());
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "wakeup took {:?} instead of <50ms",
            started.elapsed()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn should_refresh_observation_skips_early_wakeup_and_refreshes_after_interval() {
        let interval = Duration::from_secs(1);
        let t0 = tokio::time::Instant::now();
        assert!(should_refresh_observation(None, t0, interval));
        assert!(!should_refresh_observation(
            Some(t0),
            t0 + Duration::from_millis(75),
            interval
        ));
        assert!(!should_refresh_observation(
            Some(t0),
            t0 + Duration::from_millis(999),
            interval
        ));
        assert!(should_refresh_observation(
            Some(t0),
            t0 + interval,
            interval
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn observation_round_outcome_distinguishes_woken_and_timer() {
        let admission = Arc::new(RequestAdmission::default());
        let (_shutdown, mut receiver) = watch::channel(false);
        let notify = Arc::new(tokio::sync::Notify::new());
        notify.notify_one();
        let outcome = observation_round_outcome(
            &admission,
            Duration::from_secs(5),
            &mut receiver,
            Some(&notify),
            || {},
        )
        .await
        .unwrap();
        assert!(outcome == RoundOutcome::Woken);

        let timer_outcome = observation_round_outcome(
            &admission,
            Duration::from_millis(10),
            &mut receiver,
            Some(&notify),
            || {},
        )
        .await
        .unwrap();
        assert!(timer_outcome == RoundOutcome::Timer);
    }
}
