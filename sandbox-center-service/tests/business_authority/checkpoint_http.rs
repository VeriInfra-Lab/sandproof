use super::*;
use crate::lifecycle_public::{OTHER_KEY, OWNER_KEY, public_credentials, read_public, send_public};
use axum::{Router, http::StatusCode};
use sandproof_api::{admission::RequestAdmission, checkpoint::router_with_admission};
use sandproof_center_service::{CenterCheckpointPort, CheckpointSavePolicy};
use sandproof_controller_service::application::Clock;
use sandproof_protocol::checkpoint::{Acceptance, Checkpoint, Completion, OperationView};
use std::sync::Arc;

#[path = "checkpoint_http_host.rs"]
mod host;

struct FixedClock;
impl Clock for FixedClock {
    fn now_ms(&self) -> Result<i64, PortError> {
        Ok(i64::try_from(NOW).unwrap())
    }
}

async fn assert_save_version_rejections(
    router: &Router,
    submit_path: &str,
    value: &serde_json::Value,
    input: &Request,
) {
    let mut conflicting = value.clone();
    conflicting["protocol_version"] = (input.protocol_version + 1).into();
    let rejected = send_public(router, "POST", submit_path, OWNER_KEY, Some(&conflicting)).await;
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    conflicting["sequence"] = 2.into();
    let unsupported = send_public(router, "POST", submit_path, OWNER_KEY, Some(&conflicting)).await;
    assert_eq!(unsupported.status(), StatusCode::BAD_REQUEST);
    let missing = send_public(
        router,
        "GET",
        "/sandproof/lifecycle/operations/1/2",
        OWNER_KEY,
        None,
    )
    .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changing_cold_writer_rejects_new_saves_for_retained_templates_but_replays() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, _, _, expected) = running(&fixture, &proxy);
    let (_, application, _) = templates::application(&authority, false);
    let application = Arc::new(application.with_clock(Arc::new(FixedClock)));
    let router = |revision: &str| {
        router_with_admission(
            Arc::new(CenterCheckpointPort::new(
                Arc::clone(&application),
                CheckpointSavePolicy {
                    writer_revision: Some(revision.try_into().unwrap()),
                    scope: "workspace".try_into().unwrap(),
                    storage_bytes: 100.try_into().unwrap(),
                    historical_fork: None,
                    allow_restore: false,
                    allow_conditional_close: false,
                },
            )),
            public_credentials(),
            Arc::new(RequestAdmission::default()),
        )
        .unwrap()
    };
    let old = router("base-r1");
    let new = router("replacement-r2");
    let path = "/sandproof/lifecycle/checkpoint-operations";
    let (request, _, _) = save(&expected, 1, "unused");
    let original = serde_json::to_value(request).unwrap();
    let before = serde_json::to_vec(&authority.snapshot().unwrap()).unwrap();
    assert_eq!(
        send_public(&new, "POST", path, OWNER_KEY, Some(&original))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        serde_json::to_vec(&authority.snapshot().unwrap()).unwrap(),
        before
    );
    let accepted = send_public(&old, "POST", path, OWNER_KEY, Some(&original)).await;
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    let replay = send_public(&new, "POST", path, OWNER_KEY, Some(&original)).await;
    assert_eq!(replay.status(), StatusCode::ACCEPTED);
    assert_eq!(
        read_public::<Acceptance>(accepted).await,
        read_public::<Acceptance>(replay).await
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(
    clippy::too_many_lines,
    reason = "one original HTTP operation is observed through Redis acceptance and adoption"
)]
async fn durable_checkpoint_http_reads_the_original_redis_acceptance_and_adoption() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, _, owner, expected) = running(&fixture, &proxy);
    let (_, application, _) = templates::application(&authority, false);
    let application = Arc::new(application.with_clock(Arc::new(FixedClock)));
    let port = Arc::new(CenterCheckpointPort::new(
        Arc::clone(&application),
        CheckpointSavePolicy {
            writer_revision: None,
            scope: "workspace".try_into().unwrap(),
            storage_bytes: 100.try_into().unwrap(),
            historical_fork: None,
            allow_restore: false,
            allow_conditional_close: false,
        },
    ));
    let router = router_with_admission(
        port,
        public_credentials(),
        Arc::new(RequestAdmission::default()),
    )
    .unwrap();
    let (input, _, _) = save(&expected, 1, "fixture-only");
    let value = serde_json::to_value(&input).unwrap();
    let submit_path = "/sandproof/lifecycle/checkpoint-operations";
    let operation_path = "/sandproof/lifecycle/operations/1/1";

    proxy.lose_after(1);
    let lost = send_public(&router, "POST", submit_path, OWNER_KEY, Some(&value)).await;
    assert_eq!(lost.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let fenced = send_public(&router, "GET", operation_path, OWNER_KEY, None).await;
    assert_eq!(fenced.status(), StatusCode::INTERNAL_SERVER_ERROR);
    authority.recover().unwrap();

    let queried = send_public(&router, "GET", operation_path, OWNER_KEY, None).await;
    assert_eq!(queried.status(), StatusCode::OK);
    let pending: OperationView = read_public(queried).await;
    assert_eq!(pending.operation, operation(&owner, &input));
    assert_eq!(pending.outcome, Outcome::Pending {});
    let repeated = send_public(&router, "POST", submit_path, OWNER_KEY, Some(&value)).await;
    assert_eq!(repeated.status(), StatusCode::ACCEPTED);
    assert_eq!(
        read_public::<Acceptance>(repeated).await.operation,
        pending.operation
    );
    assert_save_version_rejections(&router, submit_path, &value, &input).await;

    let host = host::Host::new();
    assert_eq!(
        application.drive_checkpoint_save(&pending.operation, &host),
        Err(PortError::OutcomeUnknown)
    );
    let plan = authority
        .checkpoint_reconciliation(&pending.operation)
        .unwrap();
    let Allocation::Save {
        checkpoint,
        scope,
        storage_bytes,
    } = &plan.allocation
    else {
        panic!("expected the original save plan");
    };
    assert_eq!(storage_bytes, &100);
    assert_eq!(scope.as_str(), "workspace");
    let checkpoint_path = format!("/sandproof/lifecycle/checkpoints/{}", checkpoint.as_str());
    let hidden = send_public(&router, "GET", &checkpoint_path, OWNER_KEY, None).await;
    assert_eq!(hidden.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        application.drive_checkpoint_save(&pending.operation, &host),
        Err(PortError::Conflict)
    );
    let queried = send_public(&router, "GET", operation_path, OWNER_KEY, None).await;
    assert_eq!(
        read_public::<OperationView>(queried).await.outcome,
        Outcome::Reconciling {}
    );
    assert_eq!(
        application.drive_checkpoint_save(&pending.operation, &host),
        Err(PortError::Conflict)
    );
    application
        .drive_checkpoint_save(&pending.operation, &host)
        .unwrap();
    assert_eq!(host.calls(), (1, 3));
    let queried = send_public(&router, "GET", operation_path, OWNER_KEY, None).await;
    assert_eq!(queried.status(), StatusCode::OK);
    let view: OperationView = read_public(queried).await;
    assert_eq!(view.operation, pending.operation);
    let Outcome::Ready {
        completion: Completion::Saved { checkpoint },
    } = view.outcome
    else {
        panic!("expected a published checkpoint");
    };
    let read = send_public(&router, "GET", &checkpoint_path, OWNER_KEY, None).await;
    assert_eq!(read.status(), StatusCode::OK);
    assert_eq!(read_public::<Checkpoint>(read).await, checkpoint);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn public_delete_replays_the_redis_cutoff_and_retains_the_storage_charge() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, _, owner, expected) = running(&fixture, &proxy);
    let (save_request, allocation, checkpoint) = save(&expected, 1, "saved-b");
    let saved = authority
        .accept_checkpoint_operation(&owner, &save_request, allocation, NOW)
        .unwrap();
    let receipt = CheckpointReceipt {
        plan: authority
            .claim_checkpoint_dispatch(&saved.operation)
            .unwrap(),
        disposition: HostDisposition::Adopted {
            manifest: ContentDigest::from_sha256([7; 32]),
            adoption: ContentDigest::from_sha256([11; 32]),
            reserved_bytes: 100,
            physical_parents: Vec::new(),
        },
    };
    authority
        .observe_checkpoint_operation(&receipt.plan.host, &receipt, NOW)
        .unwrap();

    let (_, application, _) = templates::application(&authority, false);
    let router = router_with_admission(
        Arc::new(CenterCheckpointPort::new(
            Arc::new(application.with_clock(Arc::new(FixedClock))),
            CheckpointSavePolicy {
                writer_revision: None,
                scope: "workspace".try_into().unwrap(),
                storage_bytes: 100.try_into().unwrap(),
                historical_fork: None,
                allow_restore: false,
                allow_conditional_close: false,
            },
        )),
        public_credentials(),
        Arc::new(RequestAdmission::default()),
    )
    .unwrap();
    let submit = "/sandproof/lifecycle/checkpoint-operations";
    let operation_path = "/sandproof/lifecycle/operations/1/2";
    let checkpoint_path = "/sandproof/lifecycle/checkpoints/saved-b";
    let delete = Request {
        sequence: 2.try_into().unwrap(),
        action: Action::Delete {
            checkpoint: checkpoint.clone(),
        },
        ..save_request
    };
    let original = serde_json::to_value(&delete).unwrap();
    let mut unsupported = original.clone();
    unsupported["protocol_version"] = (delete.protocol_version + 1).into();
    let response = send_public(&router, "POST", submit, OWNER_KEY, Some(&unsupported)).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let missing = send_public(&router, "GET", operation_path, OWNER_KEY, None).await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let foreign = send_public(&router, "POST", submit, OTHER_KEY, Some(&original)).await;
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);
    let visible = send_public(&router, "GET", checkpoint_path, OWNER_KEY, None).await;
    assert_eq!(visible.status(), StatusCode::OK);

    let accepted = send_public(&router, "POST", submit, OWNER_KEY, Some(&original)).await;
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    let accepted: Acceptance = read_public(accepted).await;
    assert_eq!(accepted.operation, operation(&owner, &delete));
    let conflict = send_public(&router, "POST", submit, OWNER_KEY, Some(&unsupported)).await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let replay = send_public(&router, "POST", submit, OWNER_KEY, Some(&original)).await;
    assert_eq!(replay.status(), StatusCode::ACCEPTED);
    assert_eq!(read_public::<Acceptance>(replay).await, accepted);
    let queried = send_public(&router, "GET", operation_path, OWNER_KEY, None).await;
    assert_eq!(queried.status(), StatusCode::OK);
    assert_eq!(
        read_public::<OperationView>(queried).await,
        OperationView {
            operation: accepted.operation,
            outcome: Outcome::Ready {
                completion: Completion::Deleted { checkpoint }
            },
            result_expires_at_ms: Some(NOW + 2000),
        }
    );
    let cutoff = send_public(&router, "GET", checkpoint_path, OWNER_KEY, None).await;
    assert_eq!(cutoff.status(), StatusCode::NOT_FOUND);

    let (new_save, _, _) = save(&expected, 3, "fixture-only");
    let new_save = serde_json::to_value(&new_save).unwrap();
    let charged = send_public(&router, "POST", submit, OWNER_KEY, Some(&new_save)).await;
    assert_eq!(charged.status(), StatusCode::TOO_MANY_REQUESTS);
}

pub(super) fn recovery_router(authority: &SharedBusinessAuthority) -> axum::Router {
    checkpoint_router(authority, true, true)
}

pub(super) fn checkpoint_router(
    authority: &SharedBusinessAuthority,
    allow_restore: bool,
    allow_conditional_close: bool,
) -> axum::Router {
    checkpoint_router_with_clock(
        authority,
        allow_restore,
        allow_conditional_close,
        Arc::new(FixedClock),
    )
}

fn checkpoint_router_with_clock(
    authority: &SharedBusinessAuthority,
    allow_restore: bool,
    allow_conditional_close: bool,
    clock: Arc<dyn Clock>,
) -> Router {
    let (_, application, _) = templates::application(authority, false);
    router_with_admission(
        Arc::new(CenterCheckpointPort::new(
            Arc::new(application.with_clock(clock)),
            CheckpointSavePolicy {
                writer_revision: None,
                scope: "workspace".try_into().unwrap(),
                storage_bytes: 100.try_into().unwrap(),
                historical_fork: Some(sandproof_center_service::CheckpointHistoricalForkPolicy {
                    trust_domain: "training".try_into().unwrap(),
                    cold_create: cached_base_parameters(authority),
                    retained_cold_creates: Vec::new(),
                }),
                allow_restore,
                allow_conditional_close,
            },
        )),
        public_credentials(),
        Arc::new(RequestAdmission::default()),
    )
    .unwrap()
}

async fn observe_original_recovery(
    router: &axum::Router,
    authority: &mut SharedBusinessAuthority,
    proxy: &reply_loss::ReplyLoss,
    expected: &sandproof_protocol::lifecycle::OperationKey,
    submit: &str,
    body: &serde_json::Value,
) {
    let path = format!(
        "/sandproof/lifecycle/operations/{}/{}",
        expected.window.get(),
        expected.sequence.get()
    );
    let denied = send_public(router, "POST", submit, "wrong-key", Some(body)).await;
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    let denied = send_public(router, "POST", submit, OTHER_KEY, Some(body)).await;
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    let mut incompatible = body.clone();
    incompatible["protocol_version"] = 2.into();
    let unsupported = send_public(router, "POST", submit, OWNER_KEY, Some(&incompatible)).await;
    assert_eq!(unsupported.status(), StatusCode::BAD_REQUEST);
    let absent = send_public(router, "GET", &path, OWNER_KEY, None).await;
    assert_eq!(absent.status(), StatusCode::NOT_FOUND);

    // Drop the reply after the initial Redis reaffirmation, at the CAS.
    proxy.lose_after(1);
    let lost = send_public(router, "POST", submit, OWNER_KEY, Some(body)).await;
    assert_eq!(lost.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let unknown: serde_json::Value = read_public(lost).await;
    assert_eq!(unknown["code"], 500);
    let fenced = send_public(router, "GET", &path, OWNER_KEY, None).await;
    assert_eq!(fenced.status(), StatusCode::INTERNAL_SERVER_ERROR);
    authority.recover().unwrap();

    let query = send_public(router, "GET", &path, OWNER_KEY, None).await;
    assert_eq!(query.status(), StatusCode::OK);
    let view: OperationView = read_public(query).await;
    assert_eq!(&view.operation, expected);
    assert_eq!(view.outcome, Outcome::Pending {});
    let foreign = send_public(router, "GET", &path, OTHER_KEY, None).await;
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);
    let replay = send_public(router, "POST", submit, OWNER_KEY, Some(body)).await;
    assert_eq!(replay.status(), StatusCode::ACCEPTED);
    assert_eq!(&read_public::<Acceptance>(replay).await.operation, expected);
    let conflict = send_public(router, "POST", submit, OWNER_KEY, Some(&incompatible)).await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
}

pub(super) async fn assert_recovery_replay_with_admission_off(
    router: &axum::Router,
    body: &serde_json::Value,
    original: &sandproof_protocol::lifecycle::OperationKey,
) {
    let submit = "/sandproof/lifecycle/checkpoint-operations";
    let replay = send_public(router, "POST", submit, OWNER_KEY, Some(body)).await;
    assert_eq!(replay.status(), StatusCode::ACCEPTED);
    assert_eq!(&read_public::<Acceptance>(replay).await.operation, original);

    let mut changed = body.clone();
    changed["protocol_version"] = 2.into();
    for (credential, input) in [(OWNER_KEY, &changed), (OTHER_KEY, body)] {
        assert_eq!(
            send_public(router, "POST", submit, credential, Some(input))
                .await
                .status(),
            StatusCode::CONFLICT
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn durable_checkpoint_restore_http_reaches_the_original_restore_plan() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, _, owner, expected) = running(&fixture, &proxy);
    let input = super::fork::adopt(&authority, &owner, &expected);
    let request = Request {
        action: Action::Restore {
            expected: expected.clone(),
            checkpoint: "history-b".try_into().unwrap(),
        },
        ..input
    };
    let key = operation(&owner, &request);
    let default_router = checkpoint_router(&authority, false, false);
    let body = serde_json::to_value(&request).unwrap();
    let response = send_public(
        &default_router,
        "POST",
        "/sandproof/lifecycle/checkpoint-operations",
        OWNER_KEY,
        Some(&body),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        authority.query_checkpoint_operation(&owner, request.window, request.sequence, NOW),
        Err(PortError::NotFound)
    );

    let router = recovery_router(&authority);
    observe_original_recovery(
        &router,
        &mut authority,
        &proxy,
        &key,
        "/sandproof/lifecycle/checkpoint-operations",
        &serde_json::to_value(&request).unwrap(),
    )
    .await;
    assert_recovery_replay_with_admission_off(&default_router, &body, &key).await;
    let envelope = authority.snapshot().unwrap();
    let origin = envelope
        .center
        .lifecycle_session(&owner, &expected.execution.session)
        .unwrap()
        .current_execution_origin()
        .unwrap();
    let host = &origin.request.binding.node;
    let (dispatch, poll) = authority.checkpoint_restore_dispatch(host, &key).unwrap();
    assert_eq!(
        poll,
        sandproof_protocol::checkpoint::restore::RestorePoll::Start
    );
    assert_eq!(dispatch.operation, key);
    let mut candidate = expected.execution;
    candidate.generation = candidate.generation.checked_add(1).unwrap();
    assert_eq!(dispatch.candidate, candidate);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn durable_checkpoint_fork_http_reaches_the_original_historical_plan() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, _, owner, expected) = running(&fixture, &proxy);
    let request = super::fork::adopt(&authority, &owner, &expected);
    let router = checkpoint_router(&authority, false, false);
    let path = "/sandproof/lifecycle/checkpoints/history-b/branch-batches";
    let body = serde_json::to_value(&request).unwrap();
    let mismatch = send_public(
        &router,
        "POST",
        "/sandproof/lifecycle/checkpoints/another-b/branch-batches",
        OWNER_KEY,
        Some(&body),
    )
    .await;
    assert_eq!(mismatch.status(), StatusCode::BAD_REQUEST);

    let mut over_budget = body.clone();
    over_budget["action"]["count"] = 3.into();
    let quota = send_public(&router, "POST", path, OWNER_KEY, Some(&over_budget)).await;
    assert_eq!(quota.status(), StatusCode::TOO_MANY_REQUESTS);
    let key = operation(&owner, &request);
    assert!(matches!(
        authority.claim_historical_fork_dispatch(&key, NOW),
        Err(PortError::NotFound)
    ));
    observe_original_recovery(&router, &mut authority, &proxy, &key, path, &body).await;
    let plan = authority.claim_historical_fork_dispatch(&key, NOW).unwrap();
    assert_eq!(plan.operation, key);
    assert_eq!(plan.request, request);
    assert!(plan.historical.is_some());
}

#[path = "checkpoint_public_availability.rs"]
mod availability;
