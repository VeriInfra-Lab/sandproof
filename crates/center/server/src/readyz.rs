//! Lightweight authenticated readiness endpoint (`GET /sandproof/readyz`).
//! Reads strictly from the existing durable `CenterState` snapshot; adds zero
//! new authoritative state or background loops.
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header::CACHE_CONTROL},
    response::{IntoResponse, Response},
    routing::get,
};
use sandproof_api::{
    ApiCredential, PortError,
    admission::{RequestAdmission, RequestClass},
    authenticate_public,
};
use sandproof_center_core::{CenterState, NodeMode, NodeRole, SessionPhase};
use sandproof_protocol::internal::lifecycle::Resources;
use serde::Serialize;
use std::sync::Arc;

type SnapshotFn = Arc<dyn Fn() -> Result<(CenterState, u64), PortError> + Send + Sync>;

#[derive(Clone)]
struct ReadyzState {
    credentials: Arc<[ApiCredential]>,
    admission: Arc<RequestAdmission>,
    read_snapshot: SnapshotFn,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ReadyzResponse {
    pub(crate) ready: bool,
    pub(crate) observed_at_ms: u64,
    pub(crate) nodes: Vec<ReadyzNode>,
    pub(crate) sandboxes: ReadyzSandboxes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ReadyzNode {
    pub(crate) node_id: String,
    pub(crate) node_generation: u64,
    pub(crate) role: NodeRole,
    pub(crate) mode: NodeMode,
    pub(crate) healthy: bool,
    pub(crate) healthy_until_ms: u64,
    pub(crate) retention_slots: u16,
    pub(crate) free: Resources,
    pub(crate) free_execution_slots: u64,
    pub(crate) limit: Resources,
    pub(crate) templates: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct ReadyzSandboxes {
    pub(crate) starting: usize,
    pub(crate) running: usize,
    pub(crate) pausing: usize,
    pub(crate) paused: usize,
    pub(crate) terminating: usize,
    pub(crate) active: usize,
    pub(crate) total_retained: usize,
}

pub(crate) fn router(
    credentials: Vec<ApiCredential>,
    admission: Arc<RequestAdmission>,
    read_snapshot: SnapshotFn,
) -> Router {
    let state = ReadyzState {
        credentials: credentials.into(),
        admission,
        read_snapshot,
    };
    Router::new()
        .route("/sandproof/readyz", get(handle))
        .with_state(state)
}

fn project(state: &CenterState, observed_at_ms: u64) -> ReadyzResponse {
    let nodes: Vec<ReadyzNode> = state
        .nodes()
        .iter()
        .map(|node| {
            let mut templates: Vec<String> = node
                .templates
                .iter()
                .map(|template| template.revision.as_str().to_owned())
                .collect();
            templates.sort();
            ReadyzNode {
                node_id: node.identity.node_id.as_str().to_owned(),
                node_generation: node.identity.node_generation.get(),
                role: node.role,
                mode: node.mode,
                healthy: node.healthy_until_ms > observed_at_ms
                    && matches!(node.mode, NodeMode::Accepting | NodeMode::Draining),
                healthy_until_ms: node.healthy_until_ms,
                retention_slots: node.retention_slots,
                free: node.free,
                free_execution_slots: node.effective_free_execution_slots(),
                limit: node.limit,
                templates,
            }
        })
        .collect();
    let ready = state.nodes().iter().any(|node| {
        node.role == NodeRole::Runtime
            && node.mode == NodeMode::Accepting
            && node.healthy_until_ms > observed_at_ms
    });

    let mut sandboxes = ReadyzSandboxes::default();
    for sandbox in state.sandboxes() {
        if sandbox.released() {
            continue;
        }
        match sandbox.phase() {
            SessionPhase::Creating | SessionPhase::Resuming => sandboxes.starting += 1,
            SessionPhase::Running | SessionPhase::Renewing => sandboxes.running += 1,
            SessionPhase::Unloading => sandboxes.pausing += 1,
            SessionPhase::Unloaded => sandboxes.paused += 1,
            SessionPhase::Terminating | SessionPhase::StateLost => sandboxes.terminating += 1,
            SessionPhase::Cleaned => {}
        }
    }
    sandboxes.active = sandboxes.starting + sandboxes.running + sandboxes.pausing;
    sandboxes.total_retained = sandboxes.active + sandboxes.paused + sandboxes.terminating;

    ReadyzResponse {
        ready,
        observed_at_ms,
        nodes,
        sandboxes,
    }
}

fn error_response(status: StatusCode, reason: Option<&'static str>) -> Response {
    let message = status.canonical_reason().unwrap_or("error");
    let body = match reason {
        Some(reason) => serde_json::json!({
            "code": status.as_u16(),
            "message": message,
            "reason": reason,
        }),
        None => serde_json::json!({
            "code": status.as_u16(),
            "message": message,
        }),
    };
    (status, Json(body)).into_response()
}

fn port_error_response(error: PortError) -> Response {
    match error {
        PortError::Invalid => error_response(StatusCode::BAD_REQUEST, None),
        PortError::NotFound => error_response(StatusCode::NOT_FOUND, None),
        PortError::Conflict => error_response(StatusCode::CONFLICT, None),
        PortError::QuotaExceeded => {
            error_response(StatusCode::TOO_MANY_REQUESTS, Some("capacity_exhausted"))
        }
        PortError::Busy | PortError::DataGateBusy => {
            error_response(StatusCode::SERVICE_UNAVAILABLE, None)
        }
        PortError::OutcomeUnknown | PortError::Failed => {
            error_response(StatusCode::INTERNAL_SERVER_ERROR, None)
        }
    }
}

async fn handle(State(state): State<ReadyzState>, headers: HeaderMap) -> Response {
    if authenticate_public(&state.credentials, &headers).is_none() {
        return error_response(StatusCode::UNAUTHORIZED, None);
    }
    let Some(lease) = state.admission.try_acquire(RequestClass::Ordinary) else {
        return error_response(
            StatusCode::TOO_MANY_REQUESTS,
            Some("request_admission_limit"),
        );
    };
    let read_snapshot = Arc::clone(&state.read_snapshot);
    let joined = tokio::task::spawn_blocking(move || {
        let _lease = lease;
        read_snapshot()
    })
    .await;
    match joined {
        Ok(Ok((snapshot, observed_at_ms))) => {
            let mut response =
                (StatusCode::OK, Json(project(&snapshot, observed_at_ms))).into_response();
            response
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        Ok(Err(error)) => port_error_response(error),
        Err(_) => error_response(StatusCode::INTERNAL_SERVER_ERROR, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use sandproof_api::admission::RequestAdmissionLimits;
    use sandproof_center_core::{
        AvailableTemplate, Bounds, LifecycleWindow, NodeRegistration, TenantBudget,
    };
    use sandproof_protocol::{
        internal::{INTERNAL_PROTOCOL_VERSION, NodeIdentity},
        lifecycle::CenterIdentity,
    };
    use tower::ServiceExt;

    const SECRET: &str = "readyz-test-api-key-00000000000000000000000";

    fn sample_state_with_templates(
        healthy_until_ms: u64,
        free: Resources,
        free_exec: Option<u64>,
        templates: Vec<AvailableTemplate>,
    ) -> CenterState {
        let deployment: sandproof_protocol::DeploymentId = "dep-readyz".try_into().unwrap();
        let limit = Resources {
            instances: 1,
            cpu: 2,
            memory_bytes: 2048,
            disk_bytes: 4096,
        };
        CenterState::new(
            deployment.clone(),
            Bounds {
                max_nodes: 2,
                max_templates_per_node: 4,
                max_sandboxes: 1,
                operations_per_sandbox: 4,
                max_options_bytes: 256,
                result_retention_ms: 1000,
                platform: limit,
            },
            vec![NodeRegistration {
                identity: NodeIdentity {
                    deployment_id: deployment.clone(),
                    node_id: "host-1".try_into().unwrap(),
                    node_generation: 1.try_into().unwrap(),
                },
                retention_slots: 1,
                role: NodeRole::Runtime,
                limit,
                mode: NodeMode::Accepting,
                healthy_until_ms,
                free,
                free_execution_slots: free_exec,
                templates,
                protocol_version: INTERNAL_PROTOCOL_VERSION,
            }],
            vec![TenantBudget {
                tenant: "1".try_into().unwrap(),
                limit,
            }],
            CenterIdentity {
                deployment,
                center: "center".try_into().unwrap(),
            },
            vec![LifecycleWindow {
                owner: "1".try_into().unwrap(),
                window: 1.try_into().unwrap(),
            }],
        )
        .unwrap()
    }

    fn sample_state(healthy_until_ms: u64, free: Resources, free_exec: Option<u64>) -> CenterState {
        sample_state_with_templates(
            healthy_until_ms,
            free,
            free_exec,
            vec![AvailableTemplate {
                revision: "rev-1".try_into().unwrap(),
                digest: [1; 32],
            }],
        )
    }

    #[tokio::test]
    async fn readyz_enforces_auth_admission_and_reports_split_capacity() {
        let free_paused = Resources {
            instances: 0,
            cpu: 2,
            memory_bytes: 2048,
            disk_bytes: 0,
        };
        let state = sample_state(5000, free_paused, Some(1));
        let admission = RequestAdmission::new(RequestAdmissionLimits {
            max_pending_requests: 2,
            control_reserve: 1,
        })
        .unwrap();
        let app = router(
            vec![ApiCredential {
                tenant: "1".into(),
                secret: SECRET.into(),
            }],
            Arc::clone(&admission),
            Arc::new(move || Ok((state.clone(), 4000))),
        );

        // Missing API key -> 401.
        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/sandproof/readyz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // Saturated Ordinary admission -> 429 with request_admission_limit reason.
        let held = admission.try_acquire(RequestClass::Ordinary).unwrap();
        let limited = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/sandproof/readyz")
                    .header("x-api-key", SECRET)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        let limited_body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(limited.into_body(), 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(limited_body["reason"], "request_admission_limit");
        drop(held);

        // Authenticated healthy request -> 200 with split free vs free_execution_slots.
        let ok = app
            .oneshot(
                Request::builder()
                    .uri("/sandproof/readyz")
                    .header("x-api-key", SECRET)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        assert_eq!(ok.headers().get(CACHE_CONTROL).unwrap(), "no-store");
        let body: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(ok.into_body(), 4096).await.unwrap())
                .unwrap();
        assert_eq!(body["ready"], true);
        assert_eq!(body["observed_at_ms"], 4000);
        assert_eq!(body["nodes"][0]["node_id"], "host-1");
        assert_eq!(body["nodes"][0]["healthy"], true);
        assert_eq!(body["nodes"][0]["free"]["instances"], 0);
        assert_eq!(body["nodes"][0]["free_execution_slots"], 1);
        assert_eq!(body["nodes"][0]["templates"], serde_json::json!(["rev-1"]));
        assert_eq!(body["sandboxes"]["active"], 0);
        assert_eq!(body["sandboxes"]["total_retained"], 0);
    }

    #[tokio::test]
    async fn readyz_reports_sorted_cached_templates_and_empty_when_unsynced() {
        let unsorted = sample_state_with_templates(
            5000,
            Resources::ZERO,
            Some(1),
            vec![
                AvailableTemplate {
                    revision: "rev-b".try_into().unwrap(),
                    digest: [2; 32],
                },
                AvailableTemplate {
                    revision: "rev-a".try_into().unwrap(),
                    digest: [1; 32],
                },
            ],
        );
        let app = router(
            vec![ApiCredential {
                tenant: "1".into(),
                secret: SECRET.into(),
            }],
            Arc::new(RequestAdmission::default()),
            Arc::new(move || Ok((unsorted.clone(), 4000))),
        );
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/sandproof/readyz")
                    .header("x-api-key", SECRET)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 4096).await.unwrap())
                .unwrap();
        assert_eq!(body["ready"], true);
        assert_eq!(
            body["nodes"][0]["templates"],
            serde_json::json!(["rev-a", "rev-b"])
        );

        let unsynced = sample_state_with_templates(5000, Resources::ZERO, Some(1), vec![]);
        let app_empty = router(
            vec![ApiCredential {
                tenant: "1".into(),
                secret: SECRET.into(),
            }],
            Arc::new(RequestAdmission::default()),
            Arc::new(move || Ok((unsynced.clone(), 4000))),
        );
        let empty_resp = app_empty
            .oneshot(
                Request::builder()
                    .uri("/sandproof/readyz")
                    .header("x-api-key", SECRET)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(empty_resp.status(), StatusCode::OK);
        let empty_body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(empty_resp.into_body(), 4096)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(empty_body["ready"], true);
        assert_eq!(empty_body["nodes"][0]["templates"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn readyz_reports_not_ready_when_runtime_lease_expired() {
        let state = sample_state(3000, Resources::ZERO, Some(0));
        let app = router(
            vec![ApiCredential {
                tenant: "1".into(),
                secret: SECRET.into(),
            }],
            Arc::new(RequestAdmission::default()),
            Arc::new(move || Ok((state.clone(), 4000))),
        );
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/sandproof/readyz")
                    .header("x-api-key", SECRET)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 4096).await.unwrap())
                .unwrap();
        assert_eq!(body["ready"], false);
        assert_eq!(body["nodes"][0]["healthy"], false);
    }
}
