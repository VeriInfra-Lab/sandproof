//! Two-session fixtures for the application Unload watch tests.
use super::lifecycle_application as lifecycle;
use crate::application::{ControllerApplication, DataKind, DataPermit};
use lifecycle::fixture::TestHost;
use sandbox_controller_core::SandboxId;
use sandproof_protocol::lifecycle::{
    AcceptedLifecycleIntent, LifecycleAccessIdentity, LifecycleOperation,
};

pub(crate) fn peer_request() -> AcceptedLifecycleIntent {
    let mut peer = lifecycle::request();
    peer.request.binding.session = "session-b".try_into().unwrap();
    peer.retention.slot = 2;
    peer.request.binding.key.owner = "account-beta".try_into().unwrap();
    peer
}

pub(crate) fn start_create(
    app: &ControllerApplication<TestHost>,
    create: &AcceptedLifecycleIntent,
) -> SandboxId {
    app.advance_lifecycle_create_with_verification(
        create,
        &lifecycle::context(),
        Some(lifecycle::fixture::template()),
        lifecycle::fixture::compute(),
        None,
    )
    .unwrap()
    .local
    .unwrap()
    .sandbox
}

pub(crate) fn open_route(
    app: &ControllerApplication<TestHost>,
    intent: &AcceptedLifecycleIntent,
) -> DataPermit {
    let binding = &intent.request.binding;
    let (LifecycleOperation::Create {
        target_incarnation, ..
    }
    | LifecycleOperation::Resume {
        target_incarnation, ..
    }) = intent.request.operation
    else {
        panic!("expected a running Create or Resume");
    };
    let access = LifecycleAccessIdentity {
        protocol_version: binding.protocol_version,
        center: intent.center.clone(),
        node: binding.node.clone(),
        session: binding.session.clone(),
        operation: binding.key.clone(),
        accepted_version: intent.accepted_version,
        incarnation: target_incarnation,
    };
    let (permit, _) = app
        .lifecycle_data_authorization(&access, &lifecycle::context(), DataKind::FileRead)
        .unwrap();
    assert!(!*permit.revocation.borrow());
    permit
}

pub(crate) fn read_inbox(connection: &rusqlite::Connection) -> (Vec<u8>, Vec<u8>, i64) {
    connection
        .query_row(
            "SELECT state_json,sha256,reserve_bytes FROM controller_lifecycle_inbox WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap()
}
