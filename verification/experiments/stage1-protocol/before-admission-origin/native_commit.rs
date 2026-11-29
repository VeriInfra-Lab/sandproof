//! Real read transactions, with a connection-local `SQLite` authorizer and an observed clock.
use super::*;
use crate::application::{ApplicationError, Clock, ControllerApplication};
use rusqlite::{
    Connection, ErrorCode,
    hooks::{AuthAction, AuthContext, Authorization, TransactionOperation},
};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Event {
    Identity,
    Begin,
    Payload,
    Commit,
    Rollback,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    Never,
    FinalIdentity,
    Commit,
}

type Events = Arc<Mutex<Vec<Event>>>;

// The pinned rusqlite maps some transaction verbs to Unknown. Calibrate using
// a real COMMIT and a separate ROLLBACK before interpreting the query trace.
fn commit_operation() -> TransactionOperation {
    let db = Connection::open_in_memory().unwrap();
    let operations = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&operations);
    db.authorizer(Some(move |ctx: AuthContext<'_>| {
        if let AuthAction::Transaction { operation } = ctx.action {
            recorded.lock().unwrap().push(operation);
        }
        Authorization::Allow
    }))
    .unwrap();
    db.unchecked_transaction().unwrap().commit().unwrap();
    db.unchecked_transaction().unwrap().rollback().unwrap();
    let ops = operations.lock().unwrap();
    let [
        TransactionOperation::Begin,
        commit,
        TransactionOperation::Begin,
        TransactionOperation::Rollback,
    ] = ops.as_slice()
    else {
        panic!("unexpected transaction verbs: {ops:?}")
    };
    assert!(!matches!(
        commit,
        TransactionOperation::Begin | TransactionOperation::Rollback
    ));
    *commit
}

fn arm(journal: &ControllerJournal, stop: Stop) -> Events {
    let db = &journal.journal.connection;
    db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)
        .unwrap();
    assert!(db.is_autocommit());
    journal.world().unwrap();
    let commit = commit_operation();
    let events = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&events);
    let mut read_payload = false;
    db.authorizer(Some(move |ctx: AuthContext<'_>| {
        let event = match ctx.action {
            AuthAction::Pragma {
                pragma_name: "data_version",
                pragma_value: None,
            } => Event::Identity,
            AuthAction::Read {
                table_name: "controller_lifecycle_inbox",
                column_name: "sha256",
            } => {
                read_payload = true;
                Event::Payload
            }
            AuthAction::Transaction {
                operation: TransactionOperation::Begin,
            } => Event::Begin,
            AuthAction::Transaction {
                operation: TransactionOperation::Rollback,
            } => Event::Rollback,
            AuthAction::Transaction { operation } if operation == commit => Event::Commit,
            _ => return Authorization::Allow,
        };
        recorded.lock().unwrap().push(event);
        if (stop == Stop::FinalIdentity && read_payload && event == Event::Identity)
            || (stop == Stop::Commit && event == Event::Commit)
        {
            Authorization::Deny
        } else {
            Authorization::Allow
        }
    }))
    .unwrap();
    events
}

#[derive(Default)]
struct ObservationClock(AtomicUsize);

impl Clock for ObservationClock {
    fn now_ms(&self) -> Result<i64, ApplicationError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(ApplicationError::Failed)
    }
}

struct Fixture {
    app: ControllerApplication<TestHost>,
    clock: Arc<ObservationClock>,
    intent: AcceptedLifecycleIntent,
    _dir: tempfile::TempDir,
}

fn fixture(closed: bool) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let (mut journal, state) = ready(&path);
    let intent = unload();
    let ctx = v3::context();
    if closed {
        journal
            .close_lifecycle_unload_before_admission(&intent, &ctx, 10, &mut NeverCrash)
            .unwrap();
    }
    drop(journal);
    let mut app = v3::application(&path, state, false);
    let actual = app
        .before_admission_test_journal()
        .lifecycle_unload_before_admission_origin(&intent, &ctx)
        .unwrap();
    assert_eq!(actual, closed.then(v3::request));
    let clock = Arc::new(ObservationClock::default());
    Fixture {
        app: app.with_clock(clock.clone()),
        clock,
        intent,
        _dir: dir,
    }
}

#[test]
fn query_propagates_final_identity_and_commit_errors_for_both_outcomes() {
    use Event::*;
    let ctx = v3::context();
    for closed in [false, true] {
        let mut test = fixture(closed);
        for (stop, tail) in [
            (Stop::FinalIdentity, &[Rollback][..]),
            (Stop::Commit, &[Commit, Rollback][..]),
        ] {
            let journal = test.app.before_admission_test_journal();
            let events = arm(journal, stop);
            let err = journal
                .lifecycle_unload_before_admission_origin(&test.intent, &ctx)
                .unwrap_err();
            assert!(
                matches!(err, JournalError::Sqlite(ref sqlite)
                if sqlite.sqlite_error_code() == Some(ErrorCode::AuthorizationForStatementDenied)),
                "{err:?}"
            );
            let mut expected = vec![Identity, Begin, Identity, Payload, Identity];
            expected.extend_from_slice(tail);
            assert_eq!(*events.lock().unwrap(), expected);
            assert!(journal.journal.connection.is_autocommit());
        }
        let journal = test.app.before_admission_test_journal();
        let events = arm(journal, Stop::Never);
        assert_eq!(
            journal
                .lifecycle_unload_before_admission_origin(&test.intent, &ctx)
                .unwrap(),
            closed.then(v3::request)
        );
        assert_eq!(
            *events.lock().unwrap(),
            [Identity, Begin, Identity, Payload, Identity, Commit]
        );
    }
}

#[test]
fn coordinator_stops_before_observation_on_none_and_late_query_failure() {
    use Event::*;
    let ctx = v3::context();
    for closed in [false, true] {
        let mut test = fixture(closed);
        for (stop, expected) in [
            (
                Stop::FinalIdentity,
                vec![Identity, Begin, Identity, Payload, Identity, Rollback],
            ),
            (
                Stop::Commit,
                vec![
                    Identity, Begin, Identity, Payload, Identity, Commit, Rollback,
                ],
            ),
        ] {
            let events = arm(test.app.before_admission_test_journal(), stop);
            assert_eq!(
                test.app.before_admission_test_advance(&test.intent, &ctx),
                Err(ApplicationError::Busy)
            );
            assert_eq!(*events.lock().unwrap(), expected);
            assert_eq!(test.clock.0.load(Ordering::SeqCst), 0);
        }
        let events = arm(test.app.before_admission_test_journal(), Stop::Never);
        let result = test.app.before_admission_test_advance(&test.intent, &ctx);
        assert_eq!(
            *events.lock().unwrap(),
            [Identity, Begin, Identity, Payload, Identity, Commit]
        );
        if closed {
            // The first clock call in observe_lifecycle_execution fails before any probe.
            assert_eq!(result, Err(ApplicationError::OutcomeUnknown));
            assert_eq!(test.clock.0.load(Ordering::SeqCst), 1);
        } else {
            assert_eq!(result, Ok(None));
            assert_eq!(test.clock.0.load(Ordering::SeqCst), 0);
        }
    }
}

#[test]
fn full_intent_conflict_precedes_final_identity_commit_and_observation() {
    use Event::*;
    let mut test = fixture(true);
    let mut changed = test.intent.clone();
    let LifecycleOperation::Unload { capture, .. } = &mut changed.request.operation else {
        unreachable!()
    };
    *capture = CaptureId::try_from(9).unwrap();
    let ctx = v3::context();
    changed.validate(&ctx).unwrap();
    for stop in [Stop::FinalIdentity, Stop::Commit] {
        let events = arm(test.app.before_admission_test_journal(), stop);
        assert_eq!(
            test.app.before_admission_test_advance(&changed, &ctx),
            Err(ApplicationError::Conflict)
        );
        assert_eq!(
            *events.lock().unwrap(),
            [Identity, Begin, Identity, Payload, Rollback]
        );
        assert_eq!(test.clock.0.load(Ordering::SeqCst), 0);
    }
}
