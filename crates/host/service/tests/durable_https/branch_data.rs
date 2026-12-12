//! Real mTLS and native branch authorization, with controlled relay children.
use super::*;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use sandproof_controller_service::application::branching::{
    BranchAccessIdentity, BranchAccessSelector, BranchBatchIdentity, BranchControlAction,
    BranchControlRequest, BranchControlStatus, BranchProviderReply, BranchProviderRequest,
    BranchTarget, HostBranchAuthorizationError,
};
use sandproof_controller_service::application::{
    ApplicationError, Clock, DataKind, HostBranchBatchKey, HostBranchClose, HostBranchLimits,
};

fn request(public_value: &str) -> Request<Body> {
    Request::builder()
        .uri("/files?path=%2Fwork%2Fexample")
        .header("x-access-token", public_value)
        .body(Body::empty())
        .unwrap()
}

async fn branch_get(
    client: &InternalClient,
    identity: &BranchAccessIdentity,
) -> (StatusCode, String) {
    let response = client
        .stream_branch_data(
            identity,
            request("a public value must never reach envd"),
            Arc::new(()),
            tokio::time::Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

pub(super) fn branch_plan(
    parent: &sandproof_protocol::lifecycle::LifecycleAccessIdentity,
) -> (HostBranchBatchKey, [BranchTarget; 2]) {
    let mut operation = parent.operation.clone();
    operation.sequence = 9.try_into().unwrap();
    let key = HostBranchBatchKey {
        operation,
        batch: BranchBatchIdentity {
            parent: parent.session.clone(),
            incarnation: parent.incarnation,
            checkpoint: "checkpoint".try_into().unwrap(),
            batch: "batch".try_into().unwrap(),
        },
    };
    let planned = [
        BranchTarget {
            sandbox: "first".try_into().unwrap(),
            port: 31_000.try_into().unwrap(),
        },
        BranchTarget {
            sandbox: "sibling".try_into().unwrap(),
            port: 31_001.try_into().unwrap(),
        },
    ];
    (key, planned)
}

#[tokio::test]
async fn native_branch_data_selects_only_its_planned_credential_and_relay() {
    let dir = tempfile::tempdir().unwrap();
    let state = Arc::new(Mutex::new(local::state()));
    let app = local::application(
        &dir.path().join("db"),
        Arc::clone(&state),
        Arc::new(local::TestClock(AtomicI64::new(10))),
        true,
    );
    let receiver = facade(Arc::clone(&app));
    let lifecycle = receiver.lifecycle();
    let (server, listener, client, _) = validation::validation_transport(receiver).await;
    let (stop, shutdown) = oneshot::channel();
    let task = tokio::spawn(async move { server.serve(listener, shutdown).await });

    let create = local::request();
    client.record_lifecycle(&create).await.unwrap();
    lifecycle
        .advance(create.clone(), Some(local::template()), local::compute())
        .await
        .unwrap();
    let parent = local::access(&create);
    let context = local::context();
    let (key, planned) = branch_plan(&parent);
    let identity = |target: &BranchTarget| BranchAccessIdentity {
        parent: parent.clone(),
        selector: BranchAccessSelector {
            batch: key.batch.clone(),
            operation: key.operation.clone(),
            branch: target.sandbox.clone(),
        },
    };
    let first = identity(&planned[0]);
    let sibling = identity(&planned[1]);
    assert_eq!(
        branch_get(&client, &first).await.0,
        StatusCode::UNAUTHORIZED
    );

    app.configure_host_branching(HostBranchLimits {
        max_batches: 2,
        max_branches_per_vm: 2,
    })
    .unwrap();
    app.reserve_host_branch_batch(&parent, &context, &key, &planned)
        .unwrap();
    let private = app
        .pending_host_branch_guest_plan(&parent, &context, &key)
        .unwrap();
    state.lock().unwrap().branch_data_secrets.extend(
        private
            .into_iter()
            .map(|target| (target.target().port.get(), target.token().to_owned())),
    );
    app.publish_host_branch_batch(&parent, &context, &key, &planned)
        .unwrap();
    assert!(matches!(
        app.lifecycle_branch_data_authorization(&first, &context, DataKind::FileRead),
        Err(ApplicationError::Busy)
    ));
    app.observe_host_branch_data_ready(&first, &context, &planned[0])
        .unwrap();
    app.observe_host_branch_data_ready(&sibling, &context, &planned[1])
        .unwrap();
    assert_eq!(
        branch_get(&client, &first).await,
        (StatusCode::OK, "31000".into())
    );
    assert_eq!(
        branch_get(&client, &sibling).await,
        (StatusCode::OK, "31001".into())
    );

    app.change_host_branch_close(
        &parent,
        &context,
        &key,
        HostBranchClose::Begin(Some(&planned[0].sandbox)),
    )
    .unwrap();
    assert_eq!(
        branch_get(&client, &first).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        branch_get(&client, &sibling).await,
        (StatusCode::OK, "31001".into())
    );
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
}

struct AuthorizationClock(tokio::sync::mpsc::UnboundedSender<()>);

impl Clock for AuthorizationClock {
    fn now_ms(&self) -> Result<i64, ApplicationError> {
        let _ = self.0.send(());
        Ok(10)
    }
}

async fn start_command(
    client: InternalClient,
    identity: BranchAccessIdentity,
) -> (StatusCode, String) {
    let request = Request::builder()
        .method("POST")
        .uri("/process.Process/Start")
        .header("content-type", "application/connect+proto")
        .body(Body::empty())
        .unwrap();
    let response = client
        .stream_branch_data(
            &identity,
            request,
            Arc::new(()),
            tokio::time::Instant::now() + Duration::from_secs(8),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "one original batch across close, timeout and restart"
)]
async fn native_branch_start_waits_for_original_observe_without_predispatch_or_replay() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("db");
    let state = Arc::new(Mutex::new(local::state()));
    let original = local::application(
        &path,
        Arc::clone(&state),
        Arc::new(local::TestClock(AtomicI64::new(10))),
        true,
    );
    let lifecycle = HostLifecycle::new(Arc::clone(&original));
    let create = local::request();
    let parent = local::access(&create);
    let context = local::context();
    lifecycle
        .record_lifecycle(create.clone(), context.clone())
        .await
        .unwrap();
    lifecycle
        .advance(create, Some(local::template()), local::compute())
        .await
        .unwrap();

    let (key, targets) = branch_plan(&parent);
    original
        .configure_host_branching(HostBranchLimits {
            max_batches: 2,
            max_branches_per_vm: 2,
        })
        .unwrap();
    original
        .reserve_host_branch_batch(&parent, &context, &key, &targets)
        .unwrap();
    let guest_plan = original
        .pending_host_branch_guest_plan(&parent, &context, &key)
        .unwrap();
    state.lock().unwrap().branch_data_secrets.extend(
        guest_plan
            .into_iter()
            .map(|target| (target.target().port.get(), target.token().to_owned())),
    );
    original
        .publish_host_branch_batch(&parent, &context, &key, &targets)
        .unwrap();
    let identity = |branch: &BranchTarget| BranchAccessIdentity {
        parent: parent.clone(),
        selector: BranchAccessSelector {
            batch: key.batch.clone(),
            operation: key.operation.clone(),
            branch: branch.sandbox.clone(),
        },
    };
    let first = identity(&targets[0]);
    let sibling = identity(&targets[1]);
    original
        .observe_host_branch_data_ready(&first, &context, &targets[0])
        .unwrap();
    original
        .observe_host_branch_data_ready(&sibling, &context, &targets[1])
        .unwrap();
    drop(lifecycle);
    drop(original);

    let (entered, mut checks) = tokio::sync::mpsc::unbounded_channel();
    let app = Arc::new(
        local::current::application(&path, Arc::clone(&state), false)
            .with_clock(Arc::new(AuthorizationClock(entered))),
    );
    app.establish_lifecycle_host_epoch().unwrap();
    let receiver = facade_with_request_idle(Arc::clone(&app), 1);
    let lifecycle = receiver.lifecycle();
    let (server, listener, client, _) = validation::validation_transport(receiver).await;
    let (stop, shutdown) = oneshot::channel();
    let server = tokio::spawn(async move { server.serve(listener, shutdown).await });
    let pending = |identity| tokio::spawn(start_command(client.clone(), identity));

    let mut stale_identity = first.clone();
    stale_identity.parent.incarnation = stale_identity.parent.incarnation.checked_next().unwrap();
    stale_identity.selector.batch.incarnation = stale_identity.parent.incarnation;
    assert_eq!(
        start_command(client.clone(), stale_identity).await.0,
        StatusCode::UNAUTHORIZED
    );
    while checks.try_recv().is_ok() {}
    let closing = pending(sibling.clone());
    tokio::time::timeout(Duration::from_secs(2), checks.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(!closing.is_finished());
    assert!(state.lock().unwrap().branch_data_launches.is_empty());
    app.change_host_branch_close(
        &parent,
        &context,
        &key,
        HostBranchClose::Begin(Some(&targets[1].sandbox)),
    )
    .unwrap();
    assert_eq!(closing.await.unwrap().0, StatusCode::UNAUTHORIZED);
    assert!(state.lock().unwrap().branch_data_launches.is_empty());

    while checks.try_recv().is_ok() {}
    let expired = pending(first.clone());
    tokio::time::timeout(Duration::from_secs(2), checks.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(!expired.is_finished());
    assert_eq!(expired.await.unwrap().0, StatusCode::SERVICE_UNAVAILABLE);
    assert!(state.lock().unwrap().branch_data_launches.is_empty());

    while checks.try_recv().is_ok() {}
    let request = pending(first.clone());
    tokio::time::timeout(Duration::from_secs(2), checks.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(!request.is_finished());
    assert!(state.lock().unwrap().branch_data_launches.is_empty());
    let observation = lifecycle
        .drive_branch_control(
            BranchControlRequest {
                parent: parent.clone(),
                operation: key.operation.clone(),
                batch: key.batch.clone(),
                targets: targets.to_vec(),
                action: BranchControlAction::Observe {},
            },
            context.clone(),
            |_, _| Ok(Some(())),
            |(), request| {
                let BranchProviderRequest::Guest(bytes) = request else {
                    panic!("expected original Observe");
                };
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(bytes).unwrap(),
                    serde_json::json!({"operation": "observe", "batch_id": "batch"})
                );
                Ok(BranchProviderReply::Guest(
                    serde_json::to_vec(&serde_json::json!({
                        "batch_id": "batch", "status": "ready", "released": [],
                        "branches": [
                            {"branch_id": "first", "port": 31000},
                            {"branch_id": "sibling", "port": 31001},
                        ],
                    }))
                    .unwrap(),
                ))
            },
        )
        .await
        .unwrap();
    assert_eq!(observation.status, BranchControlStatus::Pending {});
    assert_eq!(request.await.unwrap(), (StatusCode::OK, "31000".to_owned()));
    assert_eq!(
        state.lock().unwrap().branch_data_launches.as_slice(),
        &[31_000]
    );
    assert!(matches!(
        app.lifecycle_branch_data_authorization_after_observe(
            &sibling,
            &context,
            DataKind::Exec,
            None
        ),
        Err(HostBranchAuthorizationError::Application(
            ApplicationError::NotFound
        ))
    ));
    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
}
