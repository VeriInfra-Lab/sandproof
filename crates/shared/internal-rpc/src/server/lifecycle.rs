//! Current lifecycle route bound to the original post-TLS peer value.
use super::{
    BodyExt, Bytes, CertificatePin, Full, Incoming, LifecycleReceiver, Limited, Method,
    ReceiveError, Request, Response, StatusCode, ValidationReceiver, json_response, response,
};
use crate::checkpoint_preparation::{BODY_BYTES as PREPARATION_BODY_BYTES, PreparationCall};
use crate::frozen_lifecycle::{BODY_BYTES as FROZEN_BYTES, FrozenLifecycleCall};
use crate::lifecycle::{CREATE_OBSERVATION_BODY_BYTES, CenterPeerRegistration, REQUEST_BODY_BYTES};
use http_body_util::Collected;
use sandproof_controller_service::application::branching::BranchResumeCleanup;
use sandproof_controller_service::application::branching::{
    BRANCH_CONTROL_BODY_BYTES, BranchControlRequest,
    historical::{HISTORICAL_PREPARE_BYTES, HistoricalPrepareCall},
};
use sandproof_protocol::lifecycle::{AcceptedLifecycleIntent, RecordedLifecycleIntent};

#[derive(Clone, Copy)]
pub(super) enum Call {
    Record,
    CreateObservation,
    ResumeObservation,
    UnloadObservation,
    TerminalObservation,
    Confirm,
    Close,
    Validation,
    RenewalConfirm,
    BranchControl,
    SaveCheckpoint,
    RestoreCheckpointPhase,
    RestoreCheckpoint,
    ActivateRestore,
    HistoricalPrepare,
    CheckpointRetirement,
    FrozenLifecycle,
    BranchResumeCleanup,
    CheckpointPreparation,
    Promote,
    PromoteQuery,
}

impl Call {
    const fn body_limit(self) -> usize {
        match self {
            Self::RestoreCheckpointPhase | Self::RestoreCheckpoint | Self::ActivateRestore => {
                crate::checkpoint_restore::BODY_BYTES
            }
            Self::SaveCheckpoint => sandproof_protocol::checkpoint::host::SAVE_BODY_BYTES,
            Self::HistoricalPrepare => HISTORICAL_PREPARE_BYTES,
            Self::BranchControl => BRANCH_CONTROL_BODY_BYTES,
            Self::CheckpointRetirement => crate::checkpoint_retirement::BODY_BYTES,
            Self::FrozenLifecycle => FROZEN_BYTES,
            Self::BranchResumeCleanup => crate::branch_resume_cleanup::BODY_BYTES,
            Self::CheckpointPreparation => PREPARATION_BODY_BYTES,
            Self::Promote => sandproof_protocol::lifecycle::PROMOTE_BODY_BYTES,
            Self::PromoteQuery => sandproof_protocol::lifecycle::PROMOTE_QUERY_BODY_BYTES,
            Self::Validation => crate::template::VALIDATION_REQUEST_BODY_BYTES,
            Self::RenewalConfirm => sandproof_protocol::lifecycle::RENEWAL_CONFIRMATION_BODY_BYTES,
            Self::Confirm | Self::Close => {
                sandproof_protocol::lifecycle::TERMINAL_RESULT_BODY_BYTES
            }
            _ => REQUEST_BODY_BYTES,
        }
    }
}

pub(super) async fn respond<H: LifecycleReceiver + ValidationReceiver>(
    request: Request<Incoming>,
    peer: CertificatePin,
    registration: Option<&CenterPeerRegistration>,
    handler: &H,
    call: Call,
) -> Response<Full<Bytes>> {
    let Some(registration) = registration else {
        return response(StatusCode::NOT_FOUND, Bytes::new());
    };
    let Ok(context) = registration.context_for_verified_peer(peer) else {
        return response(StatusCode::UNAUTHORIZED, Bytes::new());
    };
    let body = match read_command(request, call.body_limit()).await {
        Ok(body) => body,
        Err(status) => return response(status, Bytes::new()),
    };
    if matches!(call, Call::RestoreCheckpointPhase) {
        return checkpoint_restore_phase(&body.to_bytes(), context, handler).await;
    }
    if matches!(call, Call::RestoreCheckpoint) {
        return checkpoint_restore(&body.to_bytes(), context, handler).await;
    }
    if matches!(call, Call::ActivateRestore) {
        return activate_restore(&body.to_bytes(), context, handler).await;
    }
    if matches!(call, Call::SaveCheckpoint) {
        return checkpoint_command(&body.to_bytes(), context, handler).await;
    }
    if matches!(call, Call::HistoricalPrepare) {
        return historical_prepare(&body.to_bytes(), context, handler).await;
    }
    if matches!(call, Call::BranchControl) {
        return branch_command(&body.to_bytes(), context, handler).await;
    }
    if matches!(call, Call::CheckpointRetirement) {
        return checkpoint_retirement(&body.to_bytes(), context, handler).await;
    }
    if matches!(call, Call::FrozenLifecycle) {
        return frozen_lifecycle(&body.to_bytes(), context, handler).await;
    }
    if matches!(call, Call::BranchResumeCleanup) {
        return branch_resume_cleanup(&body.to_bytes(), context, handler).await;
    }
    if matches!(call, Call::CheckpointPreparation) {
        return checkpoint_preparation(&body.to_bytes(), context, handler).await;
    }
    if matches!(call, Call::Promote) {
        return promote_command(&body.to_bytes(), context, handler).await;
    }
    if matches!(call, Call::PromoteQuery) {
        return promote_query(&body.to_bytes(), context, handler).await;
    }
    if matches!(call, Call::Validation) {
        return super::validation_evidence(&body.to_bytes(), context, handler).await;
    }
    if matches!(call, Call::RenewalConfirm) {
        return renewal_command(&body.to_bytes(), context, handler).await;
    }
    if matches!(call, Call::Confirm | Call::Close) {
        return terminal_command(&body.to_bytes(), context, handler, call).await;
    }
    let body = body.to_bytes();
    if matches!(call, Call::CreateObservation) {
        return create_observation(&body, context, handler).await;
    }
    let intent = match decode_intent(&body, &context) {
        Ok(intent) => intent,
        Err(status) => return response(status, Bytes::new()),
    };
    if matches!(call, Call::ResumeObservation) {
        return resume_observation(intent, context, handler).await;
    }
    if matches!(call, Call::UnloadObservation) {
        return unload_observation(intent, context, handler).await;
    }
    if matches!(call, Call::TerminalObservation) {
        return match handler.observe_terminal(intent.clone(), context).await {
            Ok(view) if view.matches_request(&intent) => json_response(&view, REQUEST_BODY_BYTES),
            Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
            Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
                response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
            }
        };
    }
    let received = handler.record_lifecycle(intent.clone(), context).await;
    match record_reply(&intent, received) {
        Ok(recorded) => json_response(&recorded, REQUEST_BODY_BYTES),
        Err(RecordReplyError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Err(RecordReplyError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

fn decode_intent(
    body: &[u8],
    context: &sandproof_protocol::lifecycle::AuthenticatedCenterContext,
) -> Result<AcceptedLifecycleIntent, StatusCode> {
    use crate::lifecycle::AcceptedBodyError;
    crate::lifecycle::decode_accepted_with(body, context, |input| {
        serde_json::from_slice::<AcceptedLifecycleIntent>(input)
    })
    .map_err(|error| match error {
        AcceptedBodyError::InvalidJson => StatusCode::BAD_REQUEST,
        AcceptedBodyError::InvalidIntent => StatusCode::CONFLICT,
    })
}

async fn create_observation(
    body: &[u8],
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &impl LifecycleReceiver,
) -> Response<Full<Bytes>> {
    if let Ok(request) =
        serde_json::from_slice::<crate::lifecycle::CheckpointCreateObservationRequest>(body)
    {
        return checkpoint_create_observation(request, context, handler).await;
    }
    let intent = match decode_intent(body, &context) {
        Ok(intent) => intent,
        Err(status) => return response(status, Bytes::new()),
    };
    match handler.observe_create(intent.clone(), context).await {
        Ok(view) if view.matches_request(&intent) => {
            json_response(&view, CREATE_OBSERVATION_BODY_BYTES)
        }
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

async fn checkpoint_create_observation(
    request: crate::lifecycle::CheckpointCreateObservationRequest,
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &impl LifecycleReceiver,
) -> Response<Full<Bytes>> {
    if request.original.validate(&context).is_err() {
        return response(StatusCode::CONFLICT, Bytes::new());
    }
    let expected = request.original.clone();
    let selected = request.selected.clone();
    match handler.observe_checkpoint_create(request, context).await {
        Ok(view) if view.matches_request(&expected) => json_response(
            &crate::lifecycle::CheckpointCreateObservationReply { view, selected },
            CREATE_OBSERVATION_BODY_BYTES,
        ),
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

async fn read_command(
    request: Request<Incoming>,
    limit: usize,
) -> Result<Collected<Bytes>, StatusCode> {
    if request.uri().query().is_some() {
        return Err(StatusCode::NOT_FOUND);
    }
    if request.method() != Method::POST {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    if request
        .headers()
        .get(hyper::header::CONTENT_TYPE)
        .map(hyper::header::HeaderValue::as_bytes)
        != Some(b"application/json")
        || request
            .headers()
            .contains_key(hyper::header::CONTENT_ENCODING)
    {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    if request
        .headers()
        .get(hyper::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|length| length > limit as u64)
    {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    Limited::new(request.into_body(), limit)
        .collect()
        .await
        .map_err(|_| StatusCode::BAD_REQUEST)
}

async fn historical_prepare<H: LifecycleReceiver>(
    body: &[u8],
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &H,
) -> Response<Full<Bytes>> {
    let Ok(command) = serde_json::from_slice::<HistoricalPrepareCall>(body) else {
        return response(StatusCode::BAD_REQUEST, Bytes::new());
    };
    if !command.valid_for(&context) {
        return response(StatusCode::CONFLICT, Bytes::new());
    }
    match handler.historical_prepare(command.clone(), context).await {
        Ok(reply) if reply.matches(&command) => json_response(&reply, HISTORICAL_PREPARE_BYTES),
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

async fn checkpoint_restore_phase<H: LifecycleReceiver>(
    body: &[u8],
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &H,
) -> Response<Full<Bytes>> {
    use crate::checkpoint_restore::{BODY_BYTES, RestorePhaseCall};
    let Ok(call) = serde_json::from_slice::<RestorePhaseCall>(body) else {
        return response(StatusCode::BAD_REQUEST, Bytes::new());
    };
    if !call.valid_for(&context) {
        return response(StatusCode::CONFLICT, Bytes::new());
    }
    match handler
        .checkpoint_restore_phase(call.clone(), context)
        .await
    {
        Ok(reply) if reply.as_ref().is_none_or(|value| call.accepts(value)) => {
            json_response(&reply, BODY_BYTES)
        }
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

async fn checkpoint_restore<H: LifecycleReceiver>(
    body: &[u8],
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &H,
) -> Response<Full<Bytes>> {
    use crate::checkpoint_restore::{BODY_BYTES, RestorePreparationCall};
    let Ok(call) = serde_json::from_slice::<RestorePreparationCall>(body) else {
        return response(StatusCode::BAD_REQUEST, Bytes::new());
    };
    if !call.valid_for(&context) {
        return response(StatusCode::CONFLICT, Bytes::new());
    }
    match handler.checkpoint_restore(call.clone(), context).await {
        Ok(reply) if reply.as_ref().is_none_or(|value| call.accepts(value)) => {
            json_response(&reply, BODY_BYTES)
        }
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

async fn activate_restore<H: LifecycleReceiver>(
    body: &[u8],
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &H,
) -> Response<Full<Bytes>> {
    use crate::checkpoint_restore::{BODY_BYTES, RestoreActivationCall};
    let Ok(call) = serde_json::from_slice::<RestoreActivationCall>(body) else {
        return response(StatusCode::BAD_REQUEST, Bytes::new());
    };
    if !call.matches_node(context.expected_node())
        || call.permit.dispatch.carrier.validate(&context).is_err()
    {
        return response(StatusCode::CONFLICT, Bytes::new());
    }
    match handler
        .checkpoint_restore_activation(call.clone(), context)
        .await
    {
        Ok(reply) if reply.as_ref().is_none_or(|value| call.accepts(value)) => {
            json_response(&reply, BODY_BYTES)
        }
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        _ => response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new()),
    }
}

async fn checkpoint_retirement<H: LifecycleReceiver>(
    body: &[u8],
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &H,
) -> Response<Full<Bytes>> {
    use crate::checkpoint_retirement::{BODY_BYTES, CheckpointMaterialRetirement};
    let Ok(permit) = serde_json::from_slice::<CheckpointMaterialRetirement>(body) else {
        return response(StatusCode::BAD_REQUEST, Bytes::new());
    };
    if &permit.host != context.expected_node()
        || permit.saving_operation.deployment != permit.host.deployment_id
    {
        return response(StatusCode::CONFLICT, Bytes::new());
    }
    match handler.checkpoint_retirement(permit.clone(), context).await {
        Ok(receipt)
            if receipt
                .as_ref()
                .is_none_or(|value| value.retirement == permit) =>
        {
            json_response(&receipt, BODY_BYTES)
        }
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

async fn frozen_lifecycle<H: LifecycleReceiver>(
    body: &[u8],
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &H,
) -> Response<Full<Bytes>> {
    let Ok(call) = serde_json::from_slice::<FrozenLifecycleCall>(body) else {
        return response(StatusCode::BAD_REQUEST, Bytes::new());
    };
    if !call.valid_for(&context) {
        return response(StatusCode::CONFLICT, Bytes::new());
    }
    match handler.frozen_lifecycle(call.clone(), context).await {
        Ok(reply) if reply.matches(&call) => json_response(&reply, FROZEN_BYTES),
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

async fn branch_resume_cleanup<H: LifecycleReceiver>(
    body: &[u8],
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &H,
) -> Response<Full<Bytes>> {
    let Ok(work) = serde_json::from_slice::<BranchResumeCleanup>(body) else {
        return response(StatusCode::BAD_REQUEST, Bytes::new());
    };
    if work.resume.validate(&context).is_err() {
        return response(StatusCode::CONFLICT, Bytes::new());
    }
    match handler.branch_resume_cleanup(work.clone(), context).await {
        Ok(reply) if reply.as_ref().is_none_or(|receipt| receipt.cleanup == work) => {
            json_response(&reply, crate::branch_resume_cleanup::BODY_BYTES)
        }
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

async fn checkpoint_preparation<H: LifecycleReceiver>(
    body: &[u8],
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &H,
) -> Response<Full<Bytes>> {
    let Ok(call) = serde_json::from_slice::<PreparationCall>(body) else {
        return response(StatusCode::BAD_REQUEST, Bytes::new());
    };
    if !call.valid_for(&context) {
        return response(StatusCode::CONFLICT, Bytes::new());
    }
    match handler.checkpoint_preparation(call.clone(), context).await {
        Ok(reply) if reply.matches(&call) => json_response(&reply, PREPARATION_BODY_BYTES),
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

async fn branch_command<H: LifecycleReceiver>(
    body: &[u8],
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &H,
) -> Response<Full<Bytes>> {
    let Ok(command) = serde_json::from_slice::<BranchControlRequest>(body) else {
        return response(StatusCode::BAD_REQUEST, Bytes::new());
    };
    if !command.valid_for(&context) {
        return response(StatusCode::CONFLICT, Bytes::new());
    }
    match handler.branch_control(command.clone(), context).await {
        Ok(reply) if reply.matches(&command) => json_response(&reply, BRANCH_CONTROL_BODY_BYTES),
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

// Preserve the complete receipt with the original transport classifications.
// A matching value is not authorization or evidence of durable effects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RecordReplyError {
    Conflict,
    Unavailable,
}

pub(super) fn record_reply(
    intent: &AcceptedLifecycleIntent,
    received: Result<RecordedLifecycleIntent, ReceiveError>,
) -> Result<RecordedLifecycleIntent, RecordReplyError> {
    match received {
        Ok(recorded) if recorded.matches(intent) => Ok(recorded),
        Err(ReceiveError::Conflict) => Err(RecordReplyError::Conflict),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            Err(RecordReplyError::Unavailable)
        }
    }
}

async fn unload_observation<H: LifecycleReceiver>(
    intent: AcceptedLifecycleIntent,
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &H,
) -> Response<Full<Bytes>> {
    match handler.observe_unload(intent.clone(), context).await {
        Ok(view) if view.matches_request(&intent) => json_response(
            &view,
            sandproof_protocol::lifecycle::TERMINAL_RESULT_BODY_BYTES,
        ),
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

async fn resume_observation<H: LifecycleReceiver>(
    intent: AcceptedLifecycleIntent,
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &H,
) -> Response<Full<Bytes>> {
    match handler.observe_resume(intent.clone(), context).await {
        Ok(view) if view.matches_request(&intent) => {
            json_response(&view, crate::lifecycle::RESUME_OBSERVATION_BODY_BYTES)
        }
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

async fn renewal_command<H: LifecycleReceiver>(
    bytes: &[u8],
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &H,
) -> Response<Full<Bytes>> {
    use sandproof_protocol::lifecycle::{RENEWAL_CONFIRMATION_BODY_BYTES, RenewalConfirmation};
    let Ok(result) = serde_json::from_slice::<RenewalConfirmation>(bytes) else {
        return response(StatusCode::BAD_REQUEST, Bytes::new());
    };
    if result.request.validate(&context).is_err() || !result.is_sdk_renewal() {
        return response(StatusCode::CONFLICT, Bytes::new());
    }
    match handler.confirm_renewal(result.clone(), context).await {
        Ok(ack) if ack.matches(&result) => json_response(&ack, RENEWAL_CONFIRMATION_BODY_BYTES),
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

async fn terminal_command<H: LifecycleReceiver>(
    bytes: &[u8],
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &H,
    call: Call,
) -> Response<Full<Bytes>> {
    use sandproof_protocol::lifecycle::{
        LifecycleWindowClose, TERMINAL_RESULT_BODY_BYTES, TerminalLifecycleObservation,
        TerminalStatus,
    };
    if matches!(call, Call::Confirm) {
        let Ok(result) = serde_json::from_slice::<TerminalLifecycleObservation>(bytes) else {
            return response(StatusCode::BAD_REQUEST, Bytes::new());
        };
        if result.request.validate(&context).is_err()
            || result.status != TerminalStatus::Cleaned
            || !result.matches_request(&result.request)
        {
            return response(StatusCode::CONFLICT, Bytes::new());
        }
        return match handler.confirm_terminal(result.clone(), context).await {
            Ok(ack) if ack.matches(&result) => json_response(&ack, TERMINAL_RESULT_BODY_BYTES),
            Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
            Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
                response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
            }
        };
    }
    let Ok(request) = serde_json::from_slice::<LifecycleWindowClose>(bytes) else {
        return response(StatusCode::BAD_REQUEST, Bytes::new());
    };
    if request.terminal.request.validate(&context).is_err() || !request.is_terminal_result() {
        return response(StatusCode::CONFLICT, Bytes::new());
    }
    match handler.close_window(request.clone(), context).await {
        Ok(ack) if ack.matches(&request) => json_response(&ack, TERMINAL_RESULT_BODY_BYTES),
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

async fn checkpoint_command<H: LifecycleReceiver>(
    body: &[u8],
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &H,
) -> Response<Full<Bytes>> {
    use sandproof_protocol::checkpoint::host::{SAVE_BODY_BYTES, SaveCall};
    let Ok(call) = serde_json::from_slice::<SaveCall>(body) else {
        return response(StatusCode::BAD_REQUEST, Bytes::new());
    };
    if !call.dispatch.valid() || call.dispatch.parent.validate(&context).is_err() {
        return response(StatusCode::CONFLICT, Bytes::new());
    }
    let intent = call.dispatch.intent.clone();
    match handler.checkpoint_save_outcome(call, context).await {
        Ok(reply) if reply.as_ref().is_none_or(|r| r.matches(&intent)) => {
            json_response(&reply, SAVE_BODY_BYTES)
        }
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

async fn promote_command<H: LifecycleReceiver>(
    body: &[u8],
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &H,
) -> Response<Full<Bytes>> {
    use crate::promote::{HostPromoteCall, HostPromoteReply};
    use sandproof_protocol::lifecycle::PROMOTE_QUERY_BODY_BYTES;
    let Ok(call) = serde_json::from_slice::<HostPromoteCall>(body) else {
        return response(StatusCode::BAD_REQUEST, Bytes::new());
    };
    if !call.valid_for(&context) {
        return response(StatusCode::CONFLICT, Bytes::new());
    }
    match handler.promote_lifecycle(call.clone(), context).await {
        Ok(reply @ HostPromoteReply { .. }) if reply.matches_call(&call) => {
            json_response(&reply, PROMOTE_QUERY_BODY_BYTES)
        }
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}

async fn promote_query<H: LifecycleReceiver>(
    body: &[u8],
    context: sandproof_protocol::lifecycle::AuthenticatedCenterContext,
    handler: &H,
) -> Response<Full<Bytes>> {
    use crate::promote::{HostPromoteQuery, HostPromoteReply};
    use sandproof_protocol::lifecycle::PROMOTE_QUERY_BODY_BYTES;
    let Ok(query) = serde_json::from_slice::<HostPromoteQuery>(body) else {
        return response(StatusCode::BAD_REQUEST, Bytes::new());
    };
    if !query.valid_for(&context) {
        return response(StatusCode::CONFLICT, Bytes::new());
    }
    match handler.query_promote(query.clone(), context).await {
        Ok(reply @ HostPromoteReply { .. }) if reply.matches_query(&query) => {
            json_response(&reply, PROMOTE_QUERY_BODY_BYTES)
        }
        Err(ReceiveError::Conflict) => response(StatusCode::CONFLICT, Bytes::new()),
        Ok(_) | Err(ReceiveError::Capacity | ReceiveError::Unavailable) => {
            response(StatusCode::SERVICE_UNAVAILABLE, Bytes::new())
        }
    }
}
