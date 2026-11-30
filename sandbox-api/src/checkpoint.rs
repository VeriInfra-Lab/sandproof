//! Authenticated HTTP boundary for the public training-checkpoint protocol.

use super::{
    ApiCredential, ApiFailure, ApiState, Authentication, ConfigurationError, MAX_JSON_BYTES,
    PortError, RequestAdmission, RequestClass, authenticate, blocking, validate_credentials,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header::CACHE_CONTROL},
    middleware,
    routing::{get, post},
};
use sandproof_protocol::{
    checkpoint::{
        Acceptance, Action, Checkpoint, CheckpointId, ForkSource, OperationView, Request,
    },
    lifecycle::{RequestSequence, RequestWindowId},
};
use std::sync::Arc;

#[cfg(test)]
mod tests;

pub trait CheckpointPort: Send + Sync + 'static {
    /// # Errors
    /// Uses the authenticated owner's original authority. A confirmed durable
    /// acceptance returns the original key. The authority compares the full
    /// request for replay before checking any fresh-admission precondition.
    fn submit_checkpoint_operation(
        &self,
        owner: &str,
        request: Request,
    ) -> Result<Acceptance, PortError>;

    /// # Errors
    /// An uncertain authority fails closed. Missing and foreign results both
    /// return `NotFound`. A published result can outlive the current execution.
    fn checkpoint_operation(
        &self,
        owner: &str,
        window: RequestWindowId,
        sequence: RequestSequence,
    ) -> Result<OperationView, PortError>;

    /// # Errors
    /// Missing, foreign, expired and unpublished checkpoints are indistinguishable.
    fn checkpoint(&self, owner: &str, checkpoint: CheckpointId) -> Result<Checkpoint, PortError>;
}

/// Mount only with the original, durable checkpoint authority and a deployment
/// that has enabled the checkpoint path.
///
/// # Errors
/// Rejects malformed or duplicate public credentials.
pub fn router_with_admission<P: CheckpointPort>(
    port: Arc<P>,
    credentials: Vec<ApiCredential>,
    admission: Arc<RequestAdmission>,
) -> Result<Router, ConfigurationError> {
    validate_credentials(&credentials)?;
    let state = ApiState {
        port,
        authentication: Authentication::Public(credentials.into()),
        admission,
    };
    Ok(Router::new()
        .route(
            "/sandproof/lifecycle/checkpoint-operations",
            post(submit::<P>),
        )
        .route(
            "/sandproof/lifecycle/operations/{window}/{sequence}",
            get(operation::<P>),
        )
        .route(
            "/sandproof/lifecycle/checkpoints/{id}",
            get(checkpoint::<P>),
        )
        .route(
            "/sandproof/lifecycle/checkpoints/{id}/branch-batches",
            post(fork_checkpoint::<P>),
        )
        .route_layer(middleware::map_response(
            |mut response: axum::response::Response| async move {
                response
                    .headers_mut()
                    .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
                response
            },
        ))
        .layer(DefaultBodyLimit::max(MAX_JSON_BYTES))
        .with_state(state))
}

async fn submit<P: CheckpointPort>(
    State(state): State<ApiState<P>>,
    headers: HeaderMap,
    request: Result<Json<Request>, JsonRejection>,
) -> Result<(StatusCode, Json<Acceptance>), ApiFailure> {
    let owner = authenticate(&state, &headers)?;
    let Json(request) = request.map_err(|_| ApiFailure::BadRequest)?;
    let class = match request.action {
        Action::Checkpoint { .. } | Action::Restore { .. } => RequestClass::Ordinary,
        Action::Close { .. } | Action::Delete { .. } => RequestClass::Control,
        Action::Fork { .. } => return Err(ApiFailure::BadRequest),
    };
    let accepted = blocking(state.admission, class, move || {
        state.port.submit_checkpoint_operation(&owner, request)
    })
    .await?;
    Ok((StatusCode::ACCEPTED, Json(accepted)))
}

async fn fork_checkpoint<P: CheckpointPort>(
    State(state): State<ApiState<P>>,
    headers: HeaderMap,
    path: Result<Path<String>, axum::extract::rejection::PathRejection>,
    request: Result<Json<Request>, JsonRejection>,
) -> Result<(StatusCode, Json<Acceptance>), ApiFailure> {
    let owner = authenticate(&state, &headers)?;
    let Path(id) = path.map_err(|_| ApiFailure::BadRequest)?;
    let checkpoint = CheckpointId::try_from(id.as_str()).map_err(|_| ApiFailure::BadRequest)?;
    let Json(request) = request.map_err(|_| ApiFailure::BadRequest)?;
    if !matches!(&request.action, Action::Fork {
        source: ForkSource::Checkpoint { checkpoint: source }, ..
    } if source == &checkpoint)
    {
        return Err(ApiFailure::BadRequest);
    }
    let accepted = blocking(state.admission, RequestClass::Ordinary, move || {
        state.port.submit_checkpoint_operation(&owner, request)
    })
    .await?;
    Ok((StatusCode::ACCEPTED, Json(accepted)))
}

async fn operation<P: CheckpointPort>(
    State(state): State<ApiState<P>>,
    headers: HeaderMap,
    path: Result<Path<(u64, u64)>, axum::extract::rejection::PathRejection>,
) -> Result<Json<OperationView>, ApiFailure> {
    let owner = authenticate(&state, &headers)?;
    let Path((window, sequence)) = path.map_err(|_| PortError::NotFound)?;
    let window = RequestWindowId::try_from(window).map_err(|_| PortError::NotFound)?;
    let sequence = RequestSequence::try_from(sequence).map_err(|_| PortError::NotFound)?;
    blocking(state.admission, RequestClass::Ordinary, move || {
        state.port.checkpoint_operation(&owner, window, sequence)
    })
    .await
    .map(Json)
}

async fn checkpoint<P: CheckpointPort>(
    State(state): State<ApiState<P>>,
    headers: HeaderMap,
    path: Result<Path<String>, axum::extract::rejection::PathRejection>,
) -> Result<Json<Checkpoint>, ApiFailure> {
    let owner = authenticate(&state, &headers)?;
    let Path(id) = path.map_err(|_| PortError::NotFound)?;
    let id = CheckpointId::try_from(id.as_str()).map_err(|_| PortError::NotFound)?;
    blocking(state.admission, RequestClass::Ordinary, move || {
        state.port.checkpoint(&owner, id)
    })
    .await
    .map(Json)
}
