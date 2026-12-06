use super::*;
use sandproof_protocol::lifecycle::PublicDestroyRequest;
use std::sync::atomic::{AtomicI64, Ordering};

const CHECKPOINT: &str = "/sandproof/lifecycle/checkpoints/history-b";
const FORK: &str = "/sandproof/lifecycle/checkpoints/history-b/branch-batches";
const SAVE_RESULT: &str = "/sandproof/lifecycle/operations/1/1";
const FORK_RESULT: &str = "/sandproof/lifecycle/operations/1/2";
const FRESH_RESULT: &str = "/sandproof/lifecycle/operations/1/4";

struct ManualClock(AtomicI64);

impl ManualClock {
    fn set(&self, now_ms: u64) {
        self.0
            .store(i64::try_from(now_ms).unwrap(), Ordering::Relaxed);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> Result<i64, PortError> {
        Ok(self.0.load(Ordering::Relaxed))
    }
}

fn direct_checkpoint_authority(fixture: &Engine) -> SharedBusinessAuthority {
    let mut state = envelope_with_owners(&["8", "9"]);
    let revisions = vec!["base-r1".try_into().unwrap()];
    state.metadata = state
        .metadata
        .with_checkpoint_owner_retention(
            CheckpointLimits {
                max_operations: 8,
                max_storage_bytes_per_owner: 100,
                max_executions_per_owner: 2,
                default_retention_ms: 3000,
                max_retention_ms: 4000,
                result_retention_ms: 2000,
            },
            revisions.clone(),
            Vec::new(),
        )
        .unwrap()
        .with_branch_batches(
            sandproof_center_service::BranchBatchLimits {
                max_batches: 4,
                max_branches_per_vm: 4,
                first_port: 31_000,
            },
            revisions,
        )
        .unwrap();
    let (ledger, _) = RedisLedger::initialize(
        engine::endpoint(fixture.address),
        Engine::config(state.required_block_bytes()),
        fixture.lease(),
        &state,
    )
    .unwrap();
    SharedBusinessAuthority::new(CenterAuthority::attach(ledger).unwrap())
}

async fn get_status(router: &Router, path: &str, secret: &str) -> StatusCode {
    send_public(router, "GET", path, secret, None)
        .await
        .status()
}

async fn submit(router: &Router, request: &Request) -> axum::response::Response {
    send_public(
        router,
        "POST",
        FORK,
        OWNER_KEY,
        Some(&serde_json::to_value(request).unwrap()),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cold_fork_http_preserves_owner_keys_across_health_and_expiry() {
    let fixture = Engine::new();
    let mut authority = direct_checkpoint_authority(&fixture);
    let owner = "8".try_into().unwrap();
    let expected = running_target(&mut authority, &owner);
    let request = super::super::fork::adopt(&authority, &owner, &expected);
    let initial = authority.snapshot().unwrap();
    let [node] = initial.center.nodes() else {
        panic!("expected the original fixture node")
    };
    let node = node.clone();
    let destroy = authority
        .accept_public_destroy(
            &owner,
            expected.execution.session,
            &PublicDestroyRequest {
                window: request.window,
                sequence: 3.try_into().unwrap(),
                expected_version: expected.version,
            },
        )
        .unwrap();
    authority
        .accept_lifecycle_terminal_observation(&cleaned_observation(&destroy), NOW)
        .unwrap();

    let clock = Arc::new(ManualClock(AtomicI64::new(i64::try_from(NOW).unwrap())));
    let router = checkpoint_router_with_clock(&authority, false, false, clock.clone());
    let saved_b = send_public(&router, "GET", CHECKPOINT, OWNER_KEY, None).await;
    assert_eq!(saved_b.status(), StatusCode::OK);
    let saved_b = read_public::<Checkpoint>(saved_b).await;
    assert_eq!(
        get_status(&router, CHECKPOINT, OTHER_KEY).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get_status(&router, CHECKPOINT, "invalid").await,
        StatusCode::UNAUTHORIZED
    );

    clock.set(node.healthy_until_ms);
    let before = serde_json::to_vec(&authority.snapshot().unwrap()).unwrap();
    assert_eq!(
        submit(&router, &request).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        get_status(&router, FORK_RESULT, OWNER_KEY).await,
        StatusCode::NOT_FOUND
    );
    let still_b = send_public(&router, "GET", CHECKPOINT, OWNER_KEY, None).await;
    assert_eq!(still_b.status(), StatusCode::OK);
    assert_eq!(read_public::<Checkpoint>(still_b).await, saved_b);
    assert_eq!(
        serde_json::to_vec(&authority.snapshot().unwrap()).unwrap(),
        before
    );

    authority
        .refresh_node(
            &node.identity,
            saved_b.checkpoint_expires_at_ms + 1,
            node.free,
        )
        .unwrap();
    let accepted = submit(&router, &request).await;
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    let accepted = read_public::<Acceptance>(accepted).await;
    assert_eq!(accepted.operation, operation(&owner, &request));
    let pending = send_public(&router, "GET", FORK_RESULT, OWNER_KEY, None).await;
    assert_eq!(pending.status(), StatusCode::OK);
    let pending = read_public::<OperationView>(pending).await;
    assert_eq!(pending.outcome, Outcome::Pending {});
    assert_eq!(
        get_status(&router, FORK_RESULT, OTHER_KEY).await,
        StatusCode::NOT_FOUND
    );

    assert_expiry_and_original_key(
        &router,
        &authority,
        &clock,
        &request,
        saved_b.checkpoint_expires_at_ms,
        &accepted,
        &pending,
    )
    .await;
}

async fn assert_expiry_and_original_key(
    router: &Router,
    authority: &SharedBusinessAuthority,
    clock: &ManualClock,
    request: &Request,
    expiry: u64,
    accepted: &Acceptance,
    pending: &OperationView,
) {
    clock.set(expiry - 1);
    assert_eq!(
        get_status(router, CHECKPOINT, OWNER_KEY).await,
        StatusCode::OK
    );
    assert_eq!(
        get_status(router, SAVE_RESULT, OWNER_KEY).await,
        StatusCode::NOT_FOUND
    );
    clock.set(expiry);
    assert_eq!(
        get_status(router, CHECKPOINT, OWNER_KEY).await,
        StatusCode::NOT_FOUND
    );
    let fresh = Request {
        sequence: 4.try_into().unwrap(),
        ..request.clone()
    };
    let mut changed = request.clone();
    let Action::Fork { count, .. } = &mut changed.action else {
        unreachable!()
    };
    *count = 1.try_into().unwrap();
    let before = serde_json::to_vec(&authority.snapshot().unwrap()).unwrap();
    assert_eq!(submit(router, &fresh).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        get_status(router, FRESH_RESULT, OWNER_KEY).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        submit(router, &changed).await.status(),
        StatusCode::CONFLICT
    );
    let replay = submit(router, request).await;
    assert_eq!(replay.status(), StatusCode::ACCEPTED);
    assert_eq!(read_public::<Acceptance>(replay).await, *accepted);
    let still_pending = send_public(router, "GET", FORK_RESULT, OWNER_KEY, None).await;
    assert_eq!(still_pending.status(), StatusCode::OK);
    assert_eq!(read_public::<OperationView>(still_pending).await, *pending);
    assert_eq!(
        serde_json::to_vec(&authority.snapshot().unwrap()).unwrap(),
        before
    );
}
