//! One application owner and a real `SQLite` inbox, with a controlled clock and host.
use super::*;
use crate::application::{ApplicationError, Clock, ControllerApplication};
use std::sync::atomic::{AtomicUsize, Ordering};

struct ObservationClock {
    samples: [Result<i64, ApplicationError>; 3],
    reads: AtomicUsize,
}

impl Clock for ObservationClock {
    fn now_ms(&self) -> Result<i64, ApplicationError> {
        self.samples[self.reads.fetch_add(1, Ordering::SeqCst)]
    }
}

struct ClosedUnload {
    dir: tempfile::TempDir,
    app: Arc<ControllerApplication<TestHost>>,
    state: Arc<Mutex<State>>,
    clock: Arc<ObservationClock>,
    probes_before: usize,
}

impl ClosedUnload {
    fn new(samples: [Result<i64, ApplicationError>; 3]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let (mut journal, state) = ready(&path);
        journal
            .close_lifecycle_unload_before_admission(&unload(), &v3::context(), 10, &mut NeverCrash)
            .unwrap();
        assert_eq!(
            journal
                .lifecycle_unload_before_admission_origin(&unload(), &v3::context())
                .unwrap(),
            Some(v3::request())
        );
        drop(journal);
        let app = v3::application(&path, state.clone(), false);
        app.establish_lifecycle_host_epoch().unwrap();
        let clock = Arc::new(ObservationClock {
            samples,
            reads: AtomicUsize::new(0),
        });
        let probes_before = state.lock().unwrap().recovery_observations;
        Self {
            dir,
            state,
            clock: clock.clone(),
            app: Arc::new(app.with_clock(clock)),
            probes_before,
        }
    }

    fn advance(&self) -> Result<Option<bool>, ApplicationError> {
        self.app
            .before_admission_test_advance(&unload(), &v3::context())
    }

    fn probes(&self) -> usize {
        self.state.lock().unwrap().recovery_observations - self.probes_before
    }
}

#[test]
fn observation_errors_and_publication_time_preserve_their_first_error() {
    use ApplicationError::{Conflict, Failed, OutcomeUnknown};
    for (samples, expected, reads, probes) in [
        ([Err(Failed), Ok(11), Ok(12)], Err(OutcomeUnknown), 1, 0),
        ([Ok(10), Err(Failed), Ok(12)], Err(OutcomeUnknown), 2, 5),
        ([Ok(10), Ok(11), Err(Failed)], Err(Failed), 3, 5),
        ([Ok(10), Ok(11), Ok(10)], Err(Conflict), 3, 5),
        ([Ok(10), Ok(11), Ok(12)], Ok(Some(true)), 3, 5),
    ] {
        let test = ClosedUnload::new(samples);
        assert_eq!(test.advance(), expected, "{samples:?}");
        assert_eq!(test.clock.reads.load(Ordering::SeqCst), reads);
        assert_eq!(test.probes(), probes);
        drop(test.app);
        let journal = v3::open(&test.dir.path().join("db"));
        assert_eq!(
            journal
                .lifecycle_original_continued_result(&unload(), &v3::context())
                .unwrap()
                .map(|facts| facts.observed_at_ms),
            (expected == Ok(Some(true))).then_some(12)
        );
    }
}

#[test]
fn destroy_during_a_ready_probe_prevents_closed_unload_publication() {
    let test = ClosedUnload::new([Ok(10), Ok(11), Ok(12)]);
    let mut destroy = material_quota::next_unload(&unload(), 3);
    destroy.request.operation = LifecycleOperation::Destroy {};
    let app = Arc::downgrade(&test.app);
    let intent = destroy.clone();
    test.state.lock().unwrap().observe_hook = Some(Box::new(move || {
        let app = app.upgrade().unwrap();
        assert!(
            app.before_admission_test_owner_available(),
            "host probe still holds the application lock"
        );
        let state = app
            .record_lifecycle_intent(&intent, &v3::context())
            .unwrap();
        assert_eq!(state.intent, intent);
        assert!(state.current && state.terminal);
    }));

    assert_eq!(test.advance(), Ok(Some(false)));
    assert_eq!(test.clock.reads.load(Ordering::SeqCst), 3);
    assert_eq!(test.probes(), 5);
    assert_eq!(test.advance(), Ok(None));
    assert_eq!(test.clock.reads.load(Ordering::SeqCst), 3);
    assert_eq!(test.probes(), 5);
    drop(test.app);

    let journal = v3::open(&test.dir.path().join("db"));
    let current = journal
        .lifecycle_work_state(&destroy, &v3::context())
        .unwrap();
    assert_eq!(current.intent, destroy);
    assert!(current.current && current.terminal);
    assert!(
        journal
            .lifecycle_original_continued_result(&unload(), &v3::context())
            .unwrap()
            .is_none()
    );
}
