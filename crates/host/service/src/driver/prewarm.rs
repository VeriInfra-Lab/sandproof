//! Fresh-empty prewarmed VM shell pool driver.
//! Delegates pool replenishment and trimming decisions to the verified pure
//! `sandproof_node::decide_prewarm_replenish` policy while bounding failures
//! with exponential backoff and a circuit breaker.

use sandproof_node::{PrewarmPoolSnapshot, PrewarmReplenishDecision, decide_prewarm_replenish};
use std::io::Write as _;
use std::sync::Arc;
use std::time::Duration;

/// Host-side port for managing the fresh-empty prewarmed VM shell pool.
pub trait PrewarmPoolPort: Send + Sync + 'static {
    fn snapshot(&self) -> PrewarmPoolSnapshot;
    fn free_exec_slots(&self) -> u32;
    /// Spawn one fresh empty prewarmed shell.
    ///
    /// # Errors
    /// Returns a diagnostic message if shell creation fails.
    fn spawn_one_fresh(&self) -> Result<(), String>;
    /// Trim one excess idle `ReadyFresh` shell.
    ///
    /// # Errors
    /// Returns a diagnostic message if trimming fails.
    fn trim_one_excess(&self) -> Result<bool, String>;
    /// Reclaim unbound/idle prewarmed shells on shutdown.
    ///
    /// # Errors
    /// Returns a diagnostic message if reclamation fails.
    fn reclaim_all_unbound(&self) -> Result<u32, String>;
}

/// Scheduling, backoff, and circuit-breaker parameters for `run_prewarm_driver`.
#[derive(Clone, Debug)]
pub struct PrewarmDriverConfig {
    pub interval: Duration,
    pub base_backoff: Duration,
    pub max_backoff: Duration,
    pub circuit_breaker_threshold: u32,
    pub circuit_breaker_cooldown: Duration,
}

impl Default for PrewarmDriverConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_millis(250),
            base_backoff: Duration::from_millis(100),
            max_backoff: Duration::from_secs(30),
            circuit_breaker_threshold: 5,
            circuit_breaker_cooldown: Duration::from_mins(1),
        }
    }
}

fn emit_bounded_diagnostic(event: &str, detail: &str) {
    let bounded: String = detail.chars().take(160).collect();
    let _ = writeln!(
        std::io::stderr().lock(),
        "prewarm_driver event={event} detail={bounded:?}",
    );
}

fn emit_circuit_breaker_diagnostic(
    op: &str,
    consecutive_failures: u32,
    cooldown: Duration,
    error: &str,
) {
    let bounded_err: String = error.chars().take(160).collect();
    let _ = writeln!(
        std::io::stderr().lock(),
        "prewarm_driver op={op} circuit_breaker=open consecutive_failures={consecutive_failures} cooldown_ms={} last_error={bounded_err:?}",
        cooldown.as_millis()
    );
}

fn compute_backoff(config: &PrewarmDriverConfig, consecutive_failures: u32) -> Duration {
    let shift = consecutive_failures.saturating_sub(1).min(30);
    let factor = 1_u32.checked_shl(shift).unwrap_or(u32::MAX);
    config
        .base_backoff
        .saturating_mul(factor)
        .min(config.max_backoff)
}

async fn wait_idle_or_wakeup(
    wakeup: &tokio::sync::Notify,
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
    duration: Duration,
) -> bool {
    tokio::select! {
        biased;
        changed = shutdown.changed() => changed.is_err() || *shutdown.borrow(),
        () = wakeup.notified() => false,
        () = tokio::time::sleep(duration) => false,
    }
}

async fn wait_cooldown(
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
    duration: Duration,
) -> bool {
    tokio::select! {
        biased;
        changed = shutdown.changed() => changed.is_err() || *shutdown.borrow(),
        () = tokio::time::sleep(duration) => false,
    }
}

/// Apply exponential backoff or open circuit breaker after a failed blocking
/// prewarm operation. Returns `true` if shutdown was signaled while waiting.
async fn handle_prewarm_failure(
    op: &str,
    error: &str,
    config: &PrewarmDriverConfig,
    consecutive_failures: &mut u32,
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
) -> bool {
    *consecutive_failures = consecutive_failures.saturating_add(1);
    if config.circuit_breaker_threshold > 0
        && *consecutive_failures >= config.circuit_breaker_threshold
    {
        emit_circuit_breaker_diagnostic(
            op,
            *consecutive_failures,
            config.circuit_breaker_cooldown,
            error,
        );
        return wait_cooldown(shutdown, config.circuit_breaker_cooldown).await;
    }
    let delay = compute_backoff(config, *consecutive_failures);
    wait_cooldown(shutdown, delay).await
}

/// Drive prewarmed shell replenishment/trimming until `shutdown` becomes `true`.
/// On clean exit, reclaims all unbound/idle `sp-prewarm-*` shells once.
#[allow(clippy::too_many_lines)]
pub async fn run_prewarm_driver<P: PrewarmPoolPort>(
    port: Arc<P>,
    config: PrewarmDriverConfig,
    wakeup: Arc<tokio::sync::Notify>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut consecutive_failures: u32 = 0;

    loop {
        if *shutdown.borrow() {
            break;
        }

        let snap = port.snapshot();
        let free_exec_slots = port.free_exec_slots();
        let shutdown_requested = *shutdown.borrow();

        match decide_prewarm_replenish(
            snap.ready_count,
            snap.preparing_count,
            snap.target_pool_size,
            snap.max_pool_size,
            free_exec_slots,
            shutdown_requested,
        ) {
            PrewarmReplenishDecision::SpawnOneFresh => {
                let p = Arc::clone(&port);
                let result = tokio::task::spawn_blocking(move || p.spawn_one_fresh()).await;
                match result {
                    Ok(Ok(())) => {
                        consecutive_failures = 0;
                    }
                    Ok(Err(msg)) => {
                        if handle_prewarm_failure(
                            "spawn_one_fresh",
                            &msg,
                            &config,
                            &mut consecutive_failures,
                            &mut shutdown,
                        )
                        .await
                        {
                            break;
                        }
                    }
                    Err(join_err) => {
                        let msg = format!("prewarm spawn task failed: {join_err}");
                        if handle_prewarm_failure(
                            "spawn_one_fresh",
                            &msg,
                            &config,
                            &mut consecutive_failures,
                            &mut shutdown,
                        )
                        .await
                        {
                            break;
                        }
                    }
                }
            }
            PrewarmReplenishDecision::TrimExcess => {
                let p = Arc::clone(&port);
                let trimmed = tokio::task::spawn_blocking(move || p.trim_one_excess()).await;
                match trimmed {
                    Ok(Ok(true)) => {
                        consecutive_failures = 0;
                    }
                    Ok(Ok(false)) => {
                        consecutive_failures = 0;
                        if wait_idle_or_wakeup(&wakeup, &mut shutdown, config.interval).await {
                            break;
                        }
                    }
                    Ok(Err(msg)) => {
                        emit_bounded_diagnostic("trim_one_excess_error", &msg);
                        if handle_prewarm_failure(
                            "trim_one_excess",
                            &msg,
                            &config,
                            &mut consecutive_failures,
                            &mut shutdown,
                        )
                        .await
                        {
                            break;
                        }
                    }
                    Err(join_err) => {
                        let msg = format!("prewarm trim task failed: {join_err}");
                        emit_bounded_diagnostic("trim_one_excess_join_error", &msg);
                        if handle_prewarm_failure(
                            "trim_one_excess",
                            &msg,
                            &config,
                            &mut consecutive_failures,
                            &mut shutdown,
                        )
                        .await
                        {
                            break;
                        }
                    }
                }
            }
            PrewarmReplenishDecision::IdleQuiescent => {
                if wait_idle_or_wakeup(&wakeup, &mut shutdown, config.interval).await {
                    break;
                }
            }
        }
    }

    let p = Arc::clone(&port);
    match tokio::task::spawn_blocking(move || p.reclaim_all_unbound()).await {
        Ok(Ok(_reclaimed)) => {}
        Ok(Err(err)) => emit_bounded_diagnostic("shutdown_reclaim_error", &err),
        Err(join_err) => {
            emit_bounded_diagnostic("shutdown_reclaim_join_error", &join_err.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    enum SpawnOutcome {
        Ok,
        Err(String),
        Panic,
    }

    struct MockState {
        ready_count: u32,
        preparing_count: u32,
        target_pool_size: u32,
        max_pool_size: u32,
        free_exec_slots: u32,
        spawn_calls: u32,
        trim_calls: u32,
        reclaim_calls: u32,
        fail_spawns: bool,
        fail_trims: bool,
        spawn_script: VecDeque<SpawnOutcome>,
        spawn_times: Vec<tokio::time::Instant>,
    }

    struct MockPort {
        state: Mutex<MockState>,
    }

    impl MockPort {
        fn new(
            ready_count: u32,
            target_pool_size: u32,
            max_pool_size: u32,
            free_exec_slots: u32,
        ) -> Self {
            Self {
                state: Mutex::new(MockState {
                    ready_count,
                    preparing_count: 0,
                    target_pool_size,
                    max_pool_size,
                    free_exec_slots,
                    spawn_calls: 0,
                    trim_calls: 0,
                    reclaim_calls: 0,
                    fail_spawns: false,
                    fail_trims: false,
                    spawn_script: VecDeque::new(),
                    spawn_times: Vec::new(),
                }),
            }
        }
    }

    impl PrewarmPoolPort for MockPort {
        fn snapshot(&self) -> PrewarmPoolSnapshot {
            let s = self.state.lock().unwrap();
            PrewarmPoolSnapshot {
                ready_count: s.ready_count,
                preparing_count: s.preparing_count,
                target_pool_size: s.target_pool_size,
                max_pool_size: s.max_pool_size,
            }
        }

        fn free_exec_slots(&self) -> u32 {
            self.state.lock().unwrap().free_exec_slots
        }

        fn spawn_one_fresh(&self) -> Result<(), String> {
            let scripted = {
                let mut s = self.state.lock().unwrap();
                s.spawn_calls += 1;
                s.spawn_times.push(tokio::time::Instant::now());
                s.spawn_script.pop_front()
            };
            if let Some(outcome) = scripted {
                match outcome {
                    SpawnOutcome::Ok => {
                        let mut s = self.state.lock().unwrap();
                        s.ready_count += 1;
                        s.free_exec_slots = s.free_exec_slots.saturating_sub(1);
                        return Ok(());
                    }
                    SpawnOutcome::Err(msg) => return Err(msg),
                    SpawnOutcome::Panic => panic!("synthetic spawn panic"),
                }
            }
            let mut s = self.state.lock().unwrap();
            if s.fail_spawns {
                return Err("synthetic spawn failure".into());
            }
            s.ready_count += 1;
            s.free_exec_slots = s.free_exec_slots.saturating_sub(1);
            Ok(())
        }

        fn trim_one_excess(&self) -> Result<bool, String> {
            let mut s = self.state.lock().unwrap();
            s.trim_calls += 1;
            if s.fail_trims {
                return Err("synthetic trim failure".into());
            }
            if s.ready_count > s.target_pool_size {
                s.ready_count -= 1;
                s.free_exec_slots += 1;
                Ok(true)
            } else {
                Ok(false)
            }
        }

        fn reclaim_all_unbound(&self) -> Result<u32, String> {
            let mut s = self.state.lock().unwrap();
            s.reclaim_calls += 1;
            let reclaimed = s.ready_count;
            s.ready_count = 0;
            Ok(reclaimed)
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn replenishes_up_to_target_and_reclaims_on_shutdown() {
        let port = Arc::new(MockPort::new(0, 2, 4, 4));
        let wakeup = Arc::new(tokio::sync::Notify::new());
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let config = PrewarmDriverConfig {
            interval: Duration::from_millis(50),
            ..PrewarmDriverConfig::default()
        };
        let handle = tokio::spawn(run_prewarm_driver(
            Arc::clone(&port),
            config,
            Arc::clone(&wakeup),
            shutdown,
        ));

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if port.state.lock().unwrap().ready_count == 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();

        tokio::time::sleep(Duration::from_millis(60)).await;
        {
            let s = port.state.lock().unwrap();
            assert_eq!(s.ready_count, 2);
            assert_eq!(s.spawn_calls, 2);
            assert_eq!(s.trim_calls, 0);
        }

        stop.send(true).unwrap();
        handle.await.unwrap();

        let s = port.state.lock().unwrap();
        assert_eq!(s.reclaim_calls, 1);
        assert_eq!(s.ready_count, 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn trims_excess_shells_down_to_target() {
        let port = Arc::new(MockPort::new(4, 1, 4, 0));
        let wakeup = Arc::new(tokio::sync::Notify::new());
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let config = PrewarmDriverConfig {
            interval: Duration::from_millis(50),
            ..PrewarmDriverConfig::default()
        };
        let handle = tokio::spawn(run_prewarm_driver(
            Arc::clone(&port),
            config,
            Arc::clone(&wakeup),
            shutdown,
        ));

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if port.state.lock().unwrap().ready_count == 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();

        {
            let s = port.state.lock().unwrap();
            assert_eq!(s.ready_count, 1);
            assert_eq!(s.trim_calls, 3);
            assert_eq!(s.spawn_calls, 0);
        }

        stop.send(true).unwrap();
        handle.await.unwrap();
        assert_eq!(port.state.lock().unwrap().reclaim_calls, 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn circuit_breaker_trips_after_five_failures_without_spinning() {
        let port = Arc::new(MockPort::new(0, 2, 4, 4));
        port.state.lock().unwrap().fail_spawns = true;
        let wakeup = Arc::new(tokio::sync::Notify::new());
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let config = PrewarmDriverConfig {
            interval: Duration::from_millis(10),
            base_backoff: Duration::from_millis(5),
            max_backoff: Duration::from_millis(40),
            circuit_breaker_threshold: 5,
            circuit_breaker_cooldown: Duration::from_secs(5),
        };
        let handle = tokio::spawn(run_prewarm_driver(
            Arc::clone(&port),
            config,
            Arc::clone(&wakeup),
            shutdown,
        ));

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if port.state.lock().unwrap().spawn_calls >= 5 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();

        tokio::time::sleep(Duration::from_millis(80)).await;
        wakeup.notify_one();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(port.state.lock().unwrap().spawn_calls, 5);

        stop.send(true).unwrap();
        handle.await.unwrap();
        assert_eq!(port.state.lock().unwrap().reclaim_calls, 1);
    }

    #[test]
    fn compute_backoff_grows_exponentially_and_caps() {
        let config = PrewarmDriverConfig {
            base_backoff: Duration::from_millis(100),
            max_backoff: Duration::from_millis(500),
            ..PrewarmDriverConfig::default()
        };
        assert_eq!(compute_backoff(&config, 1), Duration::from_millis(100));
        assert_eq!(compute_backoff(&config, 2), Duration::from_millis(200));
        assert_eq!(compute_backoff(&config, 3), Duration::from_millis(400));
        assert_eq!(compute_backoff(&config, 4), Duration::from_millis(500));
        assert_eq!(compute_backoff(&config, 100), Duration::from_millis(500));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exponential_backoff_grows_and_resets_after_success() {
        // Script: 3 failures -> 1 success (resets counter) -> 4 failures -> stay below breaker(5) -> 5th failure opens breaker.
        let port = Arc::new(MockPort::new(0, 3, 4, 6));
        {
            let mut s = port.state.lock().unwrap();
            s.spawn_script = VecDeque::from([
                SpawnOutcome::Err("f1".into()),
                SpawnOutcome::Err("f2".into()),
                SpawnOutcome::Err("f3".into()),
                SpawnOutcome::Ok,
                SpawnOutcome::Err("g1".into()),
                SpawnOutcome::Err("g2".into()),
                SpawnOutcome::Err("g3".into()),
                SpawnOutcome::Err("g4".into()),
                SpawnOutcome::Err("g5".into()),
            ]);
            s.fail_spawns = true;
        }
        let wakeup = Arc::new(tokio::sync::Notify::new());
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let config = PrewarmDriverConfig {
            interval: Duration::from_millis(10),
            base_backoff: Duration::from_millis(10),
            max_backoff: Duration::from_millis(80),
            circuit_breaker_threshold: 5,
            circuit_breaker_cooldown: Duration::from_secs(5),
        };
        let handle = tokio::spawn(run_prewarm_driver(
            Arc::clone(&port),
            config,
            Arc::clone(&wakeup),
            shutdown,
        ));

        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if port.state.lock().unwrap().spawn_calls >= 9 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();

        tokio::time::sleep(Duration::from_millis(100)).await;
        {
            let s = port.state.lock().unwrap();
            assert_eq!(s.ready_count, 1);
            // Total 9 calls: 3 failures + 1 success (did not trip breaker at 3) + 5 failures -> breaker opened.
            assert_eq!(s.spawn_calls, 9);
            // Verify backoff delays grew between failures f1->f2->f3->Ok (>=10ms, >=20ms, >=40ms).
            assert!(s.spawn_times[1].duration_since(s.spawn_times[0]) >= Duration::from_millis(8));
            assert!(s.spawn_times[2].duration_since(s.spawn_times[1]) >= Duration::from_millis(16));
            assert!(s.spawn_times[3].duration_since(s.spawn_times[2]) >= Duration::from_millis(32));
            // After success at index 3, failure g1 ran immediately without backoff delay.
            assert!(s.spawn_times[4].duration_since(s.spawn_times[3]) < Duration::from_millis(15));
        }

        stop.send(true).unwrap();
        handle.await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn spawn_blocking_panic_triggers_backoff_and_circuit_breaker() {
        let port = Arc::new(MockPort::new(0, 2, 4, 4));
        {
            let mut s = port.state.lock().unwrap();
            s.spawn_script = VecDeque::from([
                SpawnOutcome::Panic,
                SpawnOutcome::Panic,
                SpawnOutcome::Panic,
            ]);
            s.fail_spawns = true;
        }
        let wakeup = Arc::new(tokio::sync::Notify::new());
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let config = PrewarmDriverConfig {
            interval: Duration::from_millis(10),
            base_backoff: Duration::from_millis(5),
            max_backoff: Duration::from_millis(20),
            circuit_breaker_threshold: 3,
            circuit_breaker_cooldown: Duration::from_secs(5),
        };
        let handle = tokio::spawn(run_prewarm_driver(
            Arc::clone(&port),
            config,
            Arc::clone(&wakeup),
            shutdown,
        ));

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if port.state.lock().unwrap().spawn_calls >= 3 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();

        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(port.state.lock().unwrap().spawn_calls, 3);

        stop.send(true).unwrap();
        handle.await.unwrap();
        assert_eq!(port.state.lock().unwrap().reclaim_calls, 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn free_exec_slots_zero_stays_idle_quiescent() {
        let port = Arc::new(MockPort::new(0, 2, 4, 0));
        let wakeup = Arc::new(tokio::sync::Notify::new());
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let config = PrewarmDriverConfig {
            interval: Duration::from_millis(15),
            ..PrewarmDriverConfig::default()
        };
        let handle = tokio::spawn(run_prewarm_driver(
            Arc::clone(&port),
            config,
            Arc::clone(&wakeup),
            shutdown,
        ));

        wakeup.notify_one();
        tokio::time::sleep(Duration::from_millis(50)).await;
        {
            let s = port.state.lock().unwrap();
            assert_eq!(s.spawn_calls, 0);
            assert_eq!(s.trim_calls, 0);
            assert_eq!(s.ready_count, 0);
        }

        stop.send(true).unwrap();
        handle.await.unwrap();
        assert_eq!(port.state.lock().unwrap().reclaim_calls, 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn trim_excess_errors_apply_backoff_and_circuit_breaker() {
        let port = Arc::new(MockPort::new(3, 1, 4, 0));
        port.state.lock().unwrap().fail_trims = true;
        let wakeup = Arc::new(tokio::sync::Notify::new());
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let config = PrewarmDriverConfig {
            interval: Duration::from_millis(10),
            base_backoff: Duration::from_millis(5),
            max_backoff: Duration::from_millis(20),
            circuit_breaker_threshold: 3,
            circuit_breaker_cooldown: Duration::from_secs(5),
        };
        let handle = tokio::spawn(run_prewarm_driver(
            Arc::clone(&port),
            config,
            Arc::clone(&wakeup),
            shutdown,
        ));

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if port.state.lock().unwrap().trim_calls >= 3 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();

        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(port.state.lock().unwrap().trim_calls, 3);

        stop.send(true).unwrap();
        handle.await.unwrap();
        assert_eq!(port.state.lock().unwrap().reclaim_calls, 1);
    }
}
