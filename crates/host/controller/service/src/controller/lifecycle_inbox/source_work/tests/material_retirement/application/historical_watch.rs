use super::*;
use crate::controller::tests_support::unload_watch::{peer_request, read_inbox, start_create};

#[test]
fn historical_unload_replay_preserves_two_live_routes_and_the_reopened_inbox() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("db");
    let (mut journal, source) = unloaded_resume_source(&path);
    let resume = resume_next(&mut journal, &source);
    let sandbox = source.work.anchor.local.sandbox;
    let app = resumed_application(&path, journal, sandbox);
    let peer = peer_request();
    let context = v3::context();
    app.record_lifecycle_intent(&peer, &context).unwrap();
    app.establish_lifecycle_host_epoch().unwrap();
    assert_ne!(start_create(&app, &peer), sandbox);

    let target_route = open_route(&app, &resume);
    let peer_route = open_route(&app, &peer);
    assert_eq!(target_route.target.generation, 2);
    let old = source.work.request();
    let historical = app.lifecycle_work_state(old, &context).unwrap();
    let resumed = app.lifecycle_work_state(&resume, &context).unwrap();
    let other = app.lifecycle_work_state(&peer, &context).unwrap();
    assert_eq!(historical.intent, *old);
    assert!(!historical.current);
    assert!(old.accepted_version < resume.accepted_version);
    assert_eq!(historical.current_session_version, resume.accepted_version);
    assert_eq!(historical.local.unwrap().sandbox, sandbox);
    assert!(resumed.current && other.current);
    let reader =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let before = read_inbox(&reader);

    assert_eq!(
        app.record_lifecycle_intent(old, &context).unwrap(),
        historical
    );
    for route in [&target_route, &peer_route] {
        assert!(!route.revocation.has_changed().unwrap());
        assert!(!*route.revocation.borrow());
    }
    assert_eq!(read_inbox(&reader), before);
    drop((target_route, peer_route, app, reader));

    let journal = v3::open(&path);
    assert_eq!(read_inbox(&journal.journal.connection), before);
    for (request, expected) in [(old, historical), (&resume, resumed), (&peer, other)] {
        assert_eq!(
            journal.lifecycle_work_state(request, &context).unwrap(),
            expected
        );
    }
}
