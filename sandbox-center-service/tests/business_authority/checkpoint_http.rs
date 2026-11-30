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
async fn durable_checkpoint_http_reads_the_original_redis_acceptance_and_adoption() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, _, owner, expected) = running(&fixture, &proxy);
    let (_, application, _) = templates::application(&authority, false);
    let application = Arc::new(application.with_clock(Arc::new(FixedClock)));
    let port = Arc::new(CenterCheckpointPort::new(
        Arc::clone(&application),
        CheckpointSavePolicy {
            scope: "workspace".try_into().unwrap(),
            storage_bytes: 100.try_into().unwrap(),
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
                scope: "workspace".try_into().unwrap(),
                storage_bytes: 100.try_into().unwrap(),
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
