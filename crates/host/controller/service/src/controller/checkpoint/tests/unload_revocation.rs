//! Exercise the public coordinator, two live watch receivers and the journal's
//! existing housekeeping fault. Host observations come from the component fixture.
use super::super::HOUSEKEEPING_FAILURE;
use crate::application::{ControllerApplication, DataPermit};
use crate::controller::tests_support::lifecycle_application as lifecycle;
use crate::controller::tests_support::unload_watch::{
    open_route, peer_request, read_inbox, start_create,
};
use crate::{ControllerJournal, JournalError, NeverCrash};
use lifecycle::fixture::{State, TestEpoch, TestHost};
use sandproof_protocol::lifecycle::{AcceptedLifecycleIntent, ExpectedSession, LifecycleOperation};
use std::path::Path;
use std::sync::{Arc, Mutex};

fn start_sessions(app: &ControllerApplication<TestHost>) -> [AcceptedLifecycleIntent; 2] {
    let creates = [lifecycle::request(), peer_request()];
    let context = lifecycle::context();
    for create in &creates {
        app.record_lifecycle_intent(create, &context).unwrap();
    }
    app.establish_lifecycle_host_epoch().unwrap();
    let sandboxes = creates.each_ref().map(|create| start_create(app, create));
    assert_ne!(sandboxes[0], sandboxes[1]);
    creates
}

fn next_unload(create: &AcceptedLifecycleIntent) -> AcceptedLifecycleIntent {
    let LifecycleOperation::Create {
        target_incarnation, ..
    } = create.request.operation
    else {
        panic!("expected the source incarnation")
    };
    let mut unload = create.clone();
    unload.accepted_version = 2;
    unload.request.binding.expected = ExpectedSession::Version(create.accepted_version);
    unload.request.binding.key.sequence = 2.try_into().unwrap();
    unload.request.operation = LifecycleOperation::Unload {
        source_incarnation: target_incarnation,
        capture: 1.try_into().unwrap(),
    };
    unload
}

fn stored_inbox(journal: &ControllerJournal) -> (Vec<u8>, Vec<u8>, i64) {
    read_inbox(&journal.journal.connection)
}

mod publication;

fn record_with_fault(
    app: &ControllerApplication<TestHost>,
    creates: &[AcceptedLifecycleIntent; 2],
    unload: &AcceptedLifecycleIntent,
    durable: bool,
) {
    let [target, peer] = creates.each_ref().map(|create| open_route(app, create));
    HOUSEKEEPING_FAILURE.with(|slot| assert!(slot.replace(Some(durable)).is_none()));
    assert!(matches!(
        app.record_lifecycle_intent(unload, &lifecycle::context()),
        Err(JournalError::CommitUncertain(rusqlite::Error::InvalidQuery))
    ));
    HOUSEKEEPING_FAILURE.with(|slot| assert!(slot.get().is_none()));
    for permit in [&target, &peer] {
        assert!(permit.revocation.has_changed().unwrap());
        assert!(*permit.revocation.borrow());
    }
}

fn assert_unrecorded(
    journal: &ControllerJournal,
    creates: &[AcceptedLifecycleIntent; 2],
    unload: &AcceptedLifecycleIntent,
) {
    let context = lifecycle::context();
    assert!(matches!(
        journal.lifecycle_work_state(unload, &context),
        Err(JournalError::Conflict)
    ));
    for create in creates {
        assert!(
            journal
                .lifecycle_work_state(create, &context)
                .unwrap()
                .current
        );
    }
}

fn retry_unload(
    app: &ControllerApplication<TestHost>,
    creates: &[AcceptedLifecycleIntent; 2],
    unload: &AcceptedLifecycleIntent,
) {
    let routes = creates.each_ref().map(|create| open_route(app, create));
    accept_targeted_unload(app, &creates[1], unload, routes);
}

fn accept_targeted_unload(
    app: &ControllerApplication<TestHost>,
    peer_request: &AcceptedLifecycleIntent,
    unload: &AcceptedLifecycleIntent,
    [target, peer]: [DataPermit; 2],
) -> crate::LifecycleWorkState {
    let context = lifecycle::context();
    let accepted = app.record_lifecycle_intent(unload, &context).unwrap();
    assert_eq!(&accepted.intent, unload);
    assert!(accepted.current);
    assert!(target.revocation.has_changed().unwrap());
    assert!(*target.revocation.borrow());
    assert!(!peer.revocation.has_changed().unwrap());
    assert!(!*peer.revocation.borrow());
    assert_eq!(
        app.lifecycle_work_state(unload, &context).unwrap(),
        accepted
    );
    assert!(
        app.lifecycle_work_state(peer_request, &context)
            .unwrap()
            .current
    );
    accepted
}

fn check_maintenance_failure(path: &Path, durable: bool) {
    let host = Arc::new(Mutex::new(State {
        epoch: TestEpoch::Matching,
        ..State::default()
    }));
    let app = lifecycle::application(path, host.clone(), true);
    let creates = start_sessions(&app);
    let unload = next_unload(&creates[0]);
    drop(app);

    // Leave a published, covered prefix for the next writer. Opening the
    // application and acquiring data permits use only reads of this state.
    let mut journal = lifecycle::open(path);
    journal.publish_checkpoint(&mut NeverCrash).unwrap();
    let before = journal.checkpoint_progress().unwrap().unwrap();
    assert!(before.deleted_through < before.input_cut);
    let world = journal.world().unwrap();
    let inbox = stored_inbox(&journal);
    drop(journal);

    let app = lifecycle::application(path, host.clone(), false);
    record_with_fault(&app, &creates, &unload, durable);
    drop(app);

    // Before retry, check the outcome on a reopened store. Only the covered
    // prefix may move. Neither the input high-water mark nor the inbox advanced.
    let journal = lifecycle::open(path);
    let after = journal.checkpoint_progress().unwrap().unwrap();
    let batch = lifecycle::maintenance().prune_batch_rows;
    let deleted = if durable {
        batch.min(before.input_cut - before.deleted_through)
    } else {
        0
    };
    assert_eq!(after.deleted_through, before.deleted_through + deleted);
    assert_eq!(after.input_cut, before.input_cut);
    assert_eq!(after.input_high_water, before.input_high_water);
    assert_eq!(journal.world().unwrap(), world);
    assert_eq!(stored_inbox(&journal), inbox);
    assert_unrecorded(&journal, &creates, &unload);
    drop(journal);

    // Retrying the same Unload after recovery targets only its own sandbox.
    let app = lifecycle::application(path, host, false);
    retry_unload(&app, &creates, &unload);
}

#[test]
fn maintenance_commit_uncertainty_revokes_both_routes_before_unload_is_recorded() {
    for durable in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        check_maintenance_failure(&temp.path().join("db"), durable);
    }
}

#[test]
fn refused_unload_preserves_both_routes_and_retry_revokes_only_the_target() {
    for reopen_before_retry in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        check_refused_unload(&temp.path().join("db"), reopen_before_retry);
    }
}

fn check_refused_unload(path: &Path, reopen_before_retry: bool) {
    let host = Arc::new(Mutex::new(State {
        epoch: TestEpoch::Matching,
        ..State::default()
    }));
    let app = lifecycle::application(path, host.clone(), true);
    let creates = start_sessions(&app);
    let routes = creates.each_ref().map(|create| open_route(&app, create));
    let database =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let before = read_inbox(&database);
    let context = lifecycle::context();
    let unload = next_unload(&creates[0]);

    let mut wrong_source = unload.clone();
    let LifecycleOperation::Unload {
        source_incarnation, ..
    } = &mut wrong_source.request.operation
    else {
        panic!("expected Unload")
    };
    *source_incarnation = source_incarnation.checked_next().unwrap();
    let mut wrong_slot_and_source = wrong_source.clone();
    assert_ne!(creates[0].retention.slot, creates[1].retention.slot);
    wrong_slot_and_source.retention.slot = creates[1].retention.slot;
    let record_rejected = |request: &AcceptedLifecycleIntent| {
        request.validate(&context).unwrap();
        let error = app.record_lifecycle_intent(request, &context).unwrap_err();
        assert_eq!(read_inbox(&database), before);
        for permit in &routes {
            assert!(!permit.revocation.has_changed().unwrap());
            assert!(!*permit.revocation.borrow());
        }
        error
    };
    assert!(matches!(
        record_rejected(&wrong_slot_and_source),
        JournalError::Conflict
    ));
    assert!(matches!(
        record_rejected(&wrong_source),
        JournalError::UnsupportedInput
    ));

    drop(database);
    let (app, routes) = if reopen_before_retry {
        drop((routes, app));
        let recovered = lifecycle::open(path);
        assert_eq!(stored_inbox(&recovered), before);
        assert_unrecorded(&recovered, &creates, &unload);
        drop(recovered);
        let app = lifecycle::application(path, host, false);
        let routes = creates.each_ref().map(|create| open_route(&app, create));
        (app, routes)
    } else {
        (app, routes)
    };
    let accepted = accept_targeted_unload(&app, &creates[1], &unload, routes);
    drop(app);
    let journal = lifecycle::open(path);
    assert_ne!(stored_inbox(&journal), before);
    assert_eq!(
        journal.lifecycle_work_state(&unload, &context).unwrap(),
        accepted
    );
    assert!(
        journal
            .lifecycle_work_state(&creates[1], &context)
            .unwrap()
            .current
    );
}
