use super::*;
use axum::{
    body::{Body, to_bytes},
    http::Request as HttpRequest,
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use tower::ServiceExt;

const API_KEY: &str = "checkpoint-owner-test-credential-0000001";
const OTHER_KEY: &str = "checkpoint-other-test-credential-0000001";
const SAVE: &str = "/sandproof/lifecycle/checkpoint-operations";
const OPERATION: &str = "/sandproof/lifecycle/operations/1/1";
const CHECKPOINT: &str = "/sandproof/lifecycle/checkpoints/checkpoint-B";

fn fixture() -> Value {
    serde_json::from_str(include_str!(
        "../../../sandbox-protocol/tests/checkpoint_examples.json"
    ))
    .unwrap()
}

struct TestPort {
    input: Request,
    ready: OperationView,
    saved: Checkpoint,
    calls: AtomicUsize,
    stage: AtomicUsize,
}

impl CheckpointPort for TestPort {
    fn submit_checkpoint_operation(
        &self,
        owner: &str,
        request: Request,
    ) -> Result<Acceptance, PortError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if owner != self.ready.operation.owner.as_str() {
            return Err(PortError::NotFound);
        }
        if request != self.input {
            return Err(PortError::Conflict);
        }
        if self.stage.load(Ordering::SeqCst) == 0 {
            return Err(PortError::OutcomeUnknown);
        }
        Ok(Acceptance {
            operation: self.ready.operation.clone(),
        })
    }

    fn checkpoint_operation(
        &self,
        owner: &str,
        window: RequestWindowId,
        sequence: RequestSequence,
    ) -> Result<OperationView, PortError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let key = &self.ready.operation;
        if (owner, window, sequence) != (key.owner.as_str(), key.window, key.sequence) {
            return Err(PortError::NotFound);
        }
        match self.stage.load(Ordering::SeqCst) {
            0 => Err(PortError::OutcomeUnknown),
            1 => Ok(OperationView {
                operation: key.clone(),
                outcome: sandproof_protocol::checkpoint::Outcome::Pending {},
                result_expires_at_ms: None,
            }),
            _ => Ok(self.ready.clone()),
        }
    }

    fn checkpoint(&self, owner: &str, id: CheckpointId) -> Result<Checkpoint, PortError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if owner != self.ready.operation.owner.as_str()
            || id != self.saved.checkpoint
            || self.stage.load(Ordering::SeqCst) != 2
        {
            return Err(PortError::NotFound);
        }
        Ok(self.saved.clone())
    }
}

fn router() -> (Arc<TestPort>, Router, Value) {
    let sample = fixture();
    let saved = &sample["cases"]["save_B"];
    let input = saved[0]["request"]["body"].clone();
    let ready = &saved[2]["response"]["body"];
    let port = Arc::new(TestPort {
        input: serde_json::from_value(input.clone()).unwrap(),
        ready: serde_json::from_value(ready.clone()).unwrap(),
        saved: serde_json::from_value(ready["outcome"]["completion"]["checkpoint"].clone())
            .unwrap(),
        calls: AtomicUsize::new(0),
        stage: AtomicUsize::new(0),
    });
    let router = router_with_admission(
        Arc::clone(&port),
        vec![
            ApiCredential {
                tenant: "tenant-1".into(),
                secret: API_KEY.into(),
            },
            ApiCredential {
                tenant: "tenant-2".into(),
                secret: OTHER_KEY.into(),
            },
        ],
        Arc::new(RequestAdmission::default()),
    )
    .unwrap();
    (port, router, input)
}

async fn exchange(
    router: &Router,
    path: &str,
    secret: &str,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let request = if let Some(input) = body {
        HttpRequest::post(path)
            .header("content-type", "application/json")
            .body(Body::from(input.to_string()))
    } else {
        HttpRequest::get(path).body(Body::empty())
    }
    .map(|mut request| {
        request
            .headers_mut()
            .insert("x-api-key", secret.parse().unwrap());
        request
    })
    .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), MAX_JSON_BYTES)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn save_exposes_only_acceptance_until_the_original_key_is_ready() {
    let (port, router, input) = router();
    assert_eq!(
        exchange(&router, SAVE, API_KEY, Some(&input)).await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        exchange(&router, OPERATION, API_KEY, None).await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );

    port.stage.store(1, Ordering::SeqCst);
    let (status, accepted) = exchange(&router, SAVE, API_KEY, Some(&input)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(accepted, json!({"operation": port.ready.operation}));
    assert_eq!(
        exchange(&router, OPERATION, API_KEY, None).await,
        (
            StatusCode::OK,
            fixture()["cases"]["save_B"][1]["response"]["body"].clone()
        )
    );
    assert_eq!(
        exchange(&router, CHECKPOINT, API_KEY, None).await.0,
        StatusCode::NOT_FOUND
    );

    port.stage.store(2, Ordering::SeqCst);
    assert_eq!(
        exchange(&router, OPERATION, API_KEY, None).await,
        (StatusCode::OK, serde_json::to_value(&port.ready).unwrap())
    );
    assert_eq!(
        exchange(&router, CHECKPOINT, API_KEY, None).await,
        (StatusCode::OK, serde_json::to_value(&port.saved).unwrap())
    );
    assert_eq!(
        exchange(&router, SAVE, API_KEY, Some(&input)).await,
        (StatusCode::ACCEPTED, accepted)
    );
}

#[tokio::test]
async fn management_auth_precedes_lookup_and_uses_the_owners_original_key() {
    let (port, router, mut input) = router();
    input["owner"] = json!("tenant-1");
    assert_eq!(
        exchange(&router, SAVE, "wrong-key", Some(&input)).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        exchange(
            &router,
            "/sandproof/lifecycle/operations/x/0",
            "wrong-key",
            None
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        exchange(&router, SAVE, API_KEY, Some(&input)).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(port.calls.load(Ordering::SeqCst), 0);

    port.stage.store(2, Ordering::SeqCst);
    let foreign = exchange(&router, OPERATION, OTHER_KEY, None).await;
    assert_eq!(foreign.0, StatusCode::NOT_FOUND);
    assert_eq!(
        foreign,
        exchange(
            &router,
            "/sandproof/lifecycle/operations/1/9",
            API_KEY,
            None
        )
        .await
    );
    assert_eq!(
        exchange(&router, CHECKPOINT, OTHER_KEY, None).await.0,
        StatusCode::NOT_FOUND
    );
    let mut changed = serde_json::to_value(&port.input).unwrap();
    changed["protocol_version"] = json!(2);
    assert_eq!(
        exchange(&router, SAVE, API_KEY, Some(&changed)).await.0,
        StatusCode::CONFLICT
    );
}
