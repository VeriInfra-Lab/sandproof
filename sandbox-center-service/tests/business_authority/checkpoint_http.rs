use super::*;
use crate::lifecycle_public::{OWNER_KEY, public_credentials, read_public, send_public};
use axum::http::StatusCode;
use sandproof_api::{admission::RequestAdmission, checkpoint::router_with_admission};
use sandproof_center_service::{CenterCheckpointPort, CheckpointSavePolicy};
use sandproof_controller_service::application::Clock;
use sandproof_protocol::checkpoint::{Acceptance, Checkpoint, Completion, OperationView};
use std::sync::Arc;

struct FixedClock;
impl Clock for FixedClock {
    fn now_ms(&self) -> Result<i64, PortError> {
        Ok(i64::try_from(NOW).unwrap())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn durable_checkpoint_http_reads_the_original_redis_acceptance_and_adoption() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, _, owner, expected) = running(&fixture, &proxy);
    let (_, application, _) = templates::application(&authority, false);
    let port = Arc::new(CenterCheckpointPort::new(
        Arc::new(application.with_clock(Arc::new(FixedClock))),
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
    let mut conflicting = value.clone();
    conflicting["protocol_version"] = (input.protocol_version + 1).into();
    let rejected = send_public(&router, "POST", submit_path, OWNER_KEY, Some(&conflicting)).await;
    assert_eq!(rejected.status(), StatusCode::CONFLICT);

    let plan = authority
        .claim_checkpoint_dispatch(&pending.operation)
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

    // The fixture supplies the original host's adoption fact. Redis and HTTP
    // here are real, while the host remains a controlled source of receipts.
    let node = plan.host.clone();
    authority
        .observe_checkpoint_operation(
            &node,
            &CheckpointReceipt {
                plan,
                disposition: HostDisposition::Adopted {
                    manifest: ContentDigest::from_sha256([7; 32]),
                },
            },
            NOW,
        )
        .unwrap();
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
