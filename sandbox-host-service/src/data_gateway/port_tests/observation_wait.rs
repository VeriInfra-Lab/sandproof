use super::*;
use axum::body::Bytes;
use http_body_util::{BodyExt, Full};
use sandproof_controller_service::application::branching::{
    BranchAccessSelector, BranchBatchIdentity, BranchTarget,
};
use sandproof_controller_service::application::{HostBranchBatchKey, HostBranchLimits};
use sandproof_protocol::lifecycle::LifecycleOperation;
use std::sync::{Mutex, mpsc};
use tokio::sync::oneshot;
use tokio::time::timeout;

const TEST_LIMIT: Duration = Duration::from_secs(10);

enum Release {
    AfterCancellation,
    AfterDeadline,
    BeforeDeadline,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn original_observe_wait_holds_admission_until_late_check_exits_and_relays_once() {
    for release in [
        Release::AfterCancellation,
        Release::AfterDeadline,
        Release::BeforeDeadline,
    ] {
        check_wait(release).await;
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "one request across admission, worker exit, and relay"
)]
async fn check_wait(release: Release) {
    use Release::{AfterCancellation, AfterDeadline, BeforeDeadline};

    let (_directory, app, identity, target) = branch();
    let context = lifecycle::context();
    let requests = RequestAdmission::new(sandproof_api::admission::RequestAdmissionLimits {
        max_pending_requests: 2,
        control_reserve: 1,
    })
    .unwrap();
    let mut limits = fixture_limits();
    limits.request_idle_seconds = if matches!(release, AfterDeadline) {
        1
    } else {
        5
    };
    let gateway = Arc::new(Gateway::with_admission(limits, requests.clone()).unwrap());
    let counts = Arc::new(Counts::default());
    let launch_counts = Arc::clone(&counts);
    let auth_counts = Arc::clone(&counts);
    let body_counts = Arc::clone(&counts);
    let body = Full::new(Bytes::from_static(b"original")).map_frame(move |frame| {
        body_counts.body_frames.fetch_add(1, Ordering::SeqCst);
        frame
    });
    let mut request = request("/process.Process/Start", true, Body::new(body));
    request
        .headers_mut()
        .insert("content-type", "application/connect+proto".parse().unwrap());

    let (entered, reached_check) = oneshot::channel();
    let (unblock, blocked) = mpsc::channel();
    let (returned, late_grant) = oneshot::channel();
    let held = Mutex::new(Some((entered, blocked, returned)));
    let authorize = Arc::clone(&app);
    let launch = Arc::clone(&app);
    let auth_identity = identity.clone();
    let auth_context = context.clone();
    let request = tokio::spawn(handle_prepared(
        move |permit, control| {
            assert!(!control);
            launch_counts.launches.fetch_add(1, Ordering::SeqCst);
            launch.with_host_branch_dispatch(permit, |_, route| {
                assert_eq!(route.port().get(), 31_000);
                tracked_child()
            })
        },
        Some(gateway),
        request,
        (DataKind::Exec, false),
        move |kind, original| {
            if original.is_none() {
                return authorize
                    .lifecycle_branch_data_authorization_after_observe(
                        &auth_identity,
                        &auth_context,
                        kind,
                        original,
                    )
                    .map(|(permit, secret)| (permit, Some(secret)));
            }
            auth_counts.rechecks.fetch_add(1, Ordering::SeqCst);
            let (entered, blocked, returned) = held.lock().unwrap().take().unwrap();
            let _ = entered.send(());
            if blocked.recv_timeout(TEST_LIMIT).is_err() {
                return Err(PortError::Busy.into());
            }
            let result = authorize.lifecycle_branch_data_authorization_after_observe(
                &auth_identity,
                &auth_context,
                kind,
                original,
            );
            let _ = returned.send(result.is_ok());
            result.map(|(permit, secret)| (permit, Some(secret)))
        },
    ));

    timeout(TEST_LIMIT, reached_check).await.unwrap().unwrap();
    assert_eq!(counts.launches.load(Ordering::SeqCst), 0);
    assert_eq!(counts.body_frames.load(Ordering::SeqCst), 0);
    let request = match release {
        AfterCancellation => {
            request.abort();
            assert!(request.await.unwrap_err().is_cancelled());
            None
        }
        AfterDeadline => {
            let response = timeout(TEST_LIMIT, request).await.unwrap().unwrap();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            None
        }
        BeforeDeadline => Some(request),
    };
    // The HTTP task is gone in both rejection arms. Its original blocking
    // worker still holds the only ordinary permit, even after Observe.
    app.observe_host_branch_data_ready(&identity, &context, &target)
        .unwrap();
    assert!(requests.try_acquire(RequestClass::Ordinary).is_none());
    unblock.send(()).unwrap();
    assert!(timeout(TEST_LIMIT, late_grant).await.unwrap().unwrap());

    let expected = usize::from(request.is_some());
    if let Some(request) = request {
        let response = timeout(TEST_LIMIT, request).await.unwrap().unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = timeout(TEST_LIMIT, response.into_body().collect())
            .await
            .unwrap()
            .unwrap()
            .to_bytes();
        assert_eq!(body, "original");
    }
    timeout(TEST_LIMIT, async {
        while requests.try_acquire(RequestClass::Ordinary).is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("original admission returns only after its owner exits");
    assert_eq!(counts.rechecks.load(Ordering::SeqCst), 1);
    assert_eq!(counts.launches.load(Ordering::SeqCst), expected);
    assert_eq!(counts.body_frames.load(Ordering::SeqCst), expected);
}

#[derive(Default)]
struct Counts {
    launches: AtomicUsize,
    body_frames: AtomicUsize,
    rechecks: AtomicUsize,
}

fn tracked_child() -> Result<TrackedRelayChild, PortError> {
    let reaper = RelayReaper::new()?;
    let child = Command::new("/bin/sh")
        .args([
            "-c",
            concat!(
                "cr=$(printf '\\r'); chunked=; while IFS= read -r line; do ",
                "[ \"$line\" = \"$cr\" ] && break; ",
                r#"case "$line" in "transfer-encoding: chunked"*) chunked=1;; esac; done; "#,
                "if [ \"$chunked\" ]; then ",
                "IFS= read -r size && [ \"$size\" = \"8$cr\" ] || exit 3; fi; ",
                "payload=$(dd bs=1 count=8 2>/dev/null); ",
                "[ \"$payload\" = original ] || exit 2; ",
                "printf 'HTTP/1.1 200 OK\\r\\nContent-Length: 8\\r\\nConnection: close\\r\\n\\r\\n%s' \"$payload\"",
            ),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| PortError::Busy)?;
    Ok(reaper.attach(child))
}

fn branch() -> (
    tempfile::TempDir,
    Arc<ControllerApplication<local::TestHost>>,
    BranchAccessIdentity,
    BranchTarget,
) {
    let directory = tempfile::tempdir().unwrap();
    let app = Arc::new(lifecycle::application(
        &directory.path().join("db"),
        Arc::new(Mutex::new(local::State {
            epoch: local::TestEpoch::Matching,
            ..local::State::default()
        })),
        true,
    ));
    let create = lifecycle::request();
    let context = lifecycle::context();
    app.record_lifecycle_intent(&create, &context).unwrap();
    app.establish_lifecycle_host_epoch().unwrap();
    app.advance_recorded_lifecycle_create_with_verification(
        &create,
        context.expected_node(),
        Some(local::template()),
        local::compute(),
        None,
    )
    .unwrap();
    let LifecycleOperation::Create {
        target_incarnation, ..
    } = &create.request.operation
    else {
        unreachable!()
    };
    let parent = LifecycleAccessIdentity {
        protocol_version: create.request.binding.protocol_version,
        center: create.center,
        node: create.request.binding.node,
        session: create.request.binding.session,
        operation: create.request.binding.key,
        accepted_version: create.accepted_version,
        incarnation: *target_incarnation,
    };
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
    let target = BranchTarget {
        sandbox: "first".try_into().unwrap(),
        port: 31_000.try_into().unwrap(),
    };
    app.configure_host_branching(HostBranchLimits {
        max_batches: 2,
        max_branches_per_vm: 2,
    })
    .unwrap();
    app.reserve_host_branch_batch(&parent, &context, &key, std::slice::from_ref(&target))
        .unwrap();
    app.publish_host_branch_batch(&parent, &context, &key, std::slice::from_ref(&target))
        .unwrap();
    let identity = BranchAccessIdentity {
        parent,
        selector: BranchAccessSelector {
            batch: key.batch,
            operation: key.operation,
            branch: target.sandbox.clone(),
        },
    };
    (directory, app, identity, target)
}
