//! Host-side Mode 2 -> Mode 1 winner promote execution and `SQLite` WAL authority.
//!
//! `PromoteRecord` lives solely in the host's `SQLite` WAL (`ControllerApplication`).
//! Live Mode 1 workspace diffs are applied strictly through the authenticated
//! guest channel (`data_gateway::handle_internal` -> `POST /promote/apply-diff`),
//! never by mounting ext4 or spawning raw guest commands on the host.

use crate::data_gateway::{self, Gateway};
use crate::{HostLifecycle, status_admission};
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode, Version};
use http_body_util::{BodyExt, Limited};
use sandbox_controller_core::promote::{PromoteRecord, PromoteRecoveryAction, PromoteState};
use sandproof_controller_service::PromoteBindingMetadata;
use sandproof_controller_service::application::{ApplicationError, ControllerHost, DataKind};
use sandproof_internal::ReceiveError;
use sandproof_internal::promote::{
    HostPromoteCall, HostPromotePhase, HostPromoteQuery, HostPromoteReply,
};
use sandproof_protocol::TenantId;
use sandproof_protocol::lifecycle::{
    AuthenticatedCenterContext, ContentDigest, LifecycleAccessIdentity, MAX_PROMOTE_DIFF_BYTES,
    MAX_PROMOTE_DIFF_ENTRIES, OperationKey, PROMOTE_DIFF_FORMAT_VERSION, PromoteDiffManifest,
    PromoteDiffOp, PublicPromoteState, PublicPromoteView, RequestSequence, RequestWindowId,
    SessionId, format_promote_key, inspect_promote_diff_path, valid_promote_key_for_session,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const APPLY_DIFF_RESPONSE_LIMIT: usize = 64 * 1024;
const BRANCHD_CONTROL_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BRANCHD_CONTROL_REPLY_BYTES: usize = 256 * 1024;
const MAX_VSOCK_ACK_BYTES: usize = 32;

/// Target Mode 2 winner identified for deletion after durable Mode 1 commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mode2WinnerTarget {
    pub session: SessionId,
    pub promote_key: String,
    pub winner_branch_id: u64,
    pub winner_snapshot_id: u64,
    pub mode1_commit_version: u64,
    /// `false` on the initial `Mode1Applying -> Mode1Committed` settlement attempt
    /// (requiring `branchd` to confirm `removed: true`), `true` on crash-recovery
    /// retry from `Mode1Committed` (accepting `removed: false` if a prior crash
    /// happened after `branchd` removed the branch).
    pub allow_already_removed: bool,
}

/// Failure modes when deleting a pinned Mode 2 winner via `sandproof-branchd`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode2WinnerCleanupError {
    Unavailable,
    Failed,
}

/// Host port for deleting a pinned Mode 2 winner after Mode 1 durability is persisted.
pub trait Mode2WinnerCleaner: Send + Sync + 'static {
    /// Delete the Mode 2 winner identified by `target`.
    ///
    /// # Errors
    /// Returns [`Mode2WinnerCleanupError::Unavailable`] if the control plane cannot be
    /// reached or timed out, or [`Mode2WinnerCleanupError::Failed`] if `branchd`
    /// rejected the unregistration or returned a malformed reply.
    fn delete_mode2_winner(
        &self,
        target: &Mode2WinnerTarget,
    ) -> Result<(), Mode2WinnerCleanupError>;
}

/// Default fail-closed cleaner used when no `branchd` control socket is configured.
#[derive(Clone, Copy, Debug, Default)]
pub struct UnconfiguredMode2WinnerCleaner;

impl Mode2WinnerCleaner for UnconfiguredMode2WinnerCleaner {
    fn delete_mode2_winner(
        &self,
        _target: &Mode2WinnerTarget,
    ) -> Result<(), Mode2WinnerCleanupError> {
        Err(Mode2WinnerCleanupError::Unavailable)
    }
}

/// `sandproof-branchd` Unix/vsock control socket client for unregistering Mode 2 winners.
///
/// Sends `{"op":"unregister_branch","branch_id":"<winner_branch_id>"}` using the
/// canonical base-10 string of `target.winner_branch_id`; callers configuring a
/// per-VM `BranchdControlWinnerCleaner` must register branches in
/// `sandproof-branchd` under that same canonical decimal ID.
#[derive(Clone, Debug)]
pub struct BranchdControlWinnerCleaner {
    socket_path: PathBuf,
    vsock_port: Option<u16>,
}

#[derive(Serialize)]
struct UnregisterBranchRequest {
    op: &'static str,
    branch_id: String,
}

#[derive(Deserialize)]
struct BranchdControlReply {
    ok: bool,
    #[serde(default)]
    removed: Option<bool>,
}

impl BranchdControlWinnerCleaner {
    /// Connect directly to the `sandproof-branchd` Unix control socket at `socket_path`.
    #[must_use]
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
            vsock_port: None,
        }
    }

    /// Enable the Firecracker vsock `CONNECT <port>\n` -> `OK <port>\n` handshake.
    #[must_use]
    pub const fn with_vsock_port(mut self, port: u16) -> Self {
        self.vsock_port = Some(port);
        self
    }

    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }
}

#[cfg(unix)]
fn perform_vsock_handshake(
    stream: &mut std::os::unix::net::UnixStream,
    port: u16,
) -> Result<(), Mode2WinnerCleanupError> {
    use std::io::{Read, Write};
    if port == 0 {
        return Err(Mode2WinnerCleanupError::Failed);
    }
    let line = format!("CONNECT {port}\n");
    stream
        .write_all(line.as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|_| Mode2WinnerCleanupError::Unavailable)?;

    let mut ack = Vec::with_capacity(MAX_VSOCK_ACK_BYTES);
    let mut byte = [0u8; 1];
    loop {
        stream
            .read_exact(&mut byte)
            .map_err(|_| Mode2WinnerCleanupError::Unavailable)?;
        ack.push(byte[0]);
        if byte[0] == b'\n' || ack.len() >= MAX_VSOCK_ACK_BYTES {
            break;
        }
    }
    let expected = format!("OK {port}\n");
    if ack != expected.as_bytes() {
        return Err(Mode2WinnerCleanupError::Failed);
    }
    Ok(())
}

#[cfg(unix)]
fn send_unregister_branch(
    socket_path: &Path,
    vsock_port: Option<u16>,
    winner_branch_id: u64,
    allow_already_removed: bool,
) -> Result<(), Mode2WinnerCleanupError> {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    if !socket_path.is_absolute() {
        return Err(Mode2WinnerCleanupError::Unavailable);
    }
    if winner_branch_id == 0 {
        return Err(Mode2WinnerCleanupError::Failed);
    }
    let mut stream =
        UnixStream::connect(socket_path).map_err(|_| Mode2WinnerCleanupError::Unavailable)?;
    stream
        .set_read_timeout(Some(BRANCHD_CONTROL_TIMEOUT))
        .map_err(|_| Mode2WinnerCleanupError::Unavailable)?;
    stream
        .set_write_timeout(Some(BRANCHD_CONTROL_TIMEOUT))
        .map_err(|_| Mode2WinnerCleanupError::Unavailable)?;

    if let Some(port) = vsock_port {
        perform_vsock_handshake(&mut stream, port)?;
    }

    // `sandproof-branchd` `ControlRequest::UnregisterBranch` expects the canonical
    // base-10 string of `winner_branch_id`.
    let request = UnregisterBranchRequest {
        op: "unregister_branch",
        branch_id: winner_branch_id.to_string(),
    };
    let payload = serde_json::to_vec(&request).map_err(|_| Mode2WinnerCleanupError::Failed)?;
    let frame_len = u32::try_from(payload.len()).map_err(|_| Mode2WinnerCleanupError::Failed)?;
    stream
        .write_all(&frame_len.to_be_bytes())
        .and_then(|()| stream.write_all(&payload))
        .and_then(|()| stream.flush())
        .map_err(|_| Mode2WinnerCleanupError::Unavailable)?;

    let mut len_buf = [0u8; 4];
    stream
        .read_exact(&mut len_buf)
        .map_err(|_| Mode2WinnerCleanupError::Unavailable)?;
    let reply_len = usize::try_from(u32::from_be_bytes(len_buf))
        .map_err(|_| Mode2WinnerCleanupError::Failed)?;
    if reply_len == 0 || reply_len > MAX_BRANCHD_CONTROL_REPLY_BYTES {
        return Err(Mode2WinnerCleanupError::Failed);
    }
    let mut reply_buf = vec![0u8; reply_len];
    stream
        .read_exact(&mut reply_buf)
        .map_err(|_| Mode2WinnerCleanupError::Unavailable)?;

    let reply: BranchdControlReply =
        serde_json::from_slice(&reply_buf).map_err(|_| Mode2WinnerCleanupError::Failed)?;
    if !reply.ok {
        return Err(Mode2WinnerCleanupError::Failed);
    }
    match reply.removed {
        Some(true) => Ok(()),
        Some(false) if allow_already_removed => Ok(()),
        Some(false) | None => Err(Mode2WinnerCleanupError::Failed),
    }
}

impl Mode2WinnerCleaner for BranchdControlWinnerCleaner {
    fn delete_mode2_winner(
        &self,
        target: &Mode2WinnerTarget,
    ) -> Result<(), Mode2WinnerCleanupError> {
        #[cfg(unix)]
        {
            send_unregister_branch(
                &self.socket_path,
                self.vsock_port,
                target.winner_branch_id,
                target.allow_already_removed,
            )
        }
        #[cfg(not(unix))]
        {
            let _ = target;
            Err(Mode2WinnerCleanupError::Unavailable)
        }
    }
}

#[derive(Serialize)]
struct ApplyDiffRequest<'a> {
    diff_digest: ContentDigest,
    diff_bytes: u64,
    manifest: &'a PromoteDiffManifest,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyDiffResponse {
    applied_ops: u64,
    applied_bytes: u64,
    diff_digest: ContentDigest,
}

fn map_app_error(error: ApplicationError) -> ReceiveError {
    match error {
        ApplicationError::Invalid | ApplicationError::NotFound | ApplicationError::Conflict => {
            ReceiveError::Conflict
        }
        ApplicationError::Busy
        | ApplicationError::DataGateBusy
        | ApplicationError::QuotaExceeded => ReceiveError::Capacity,
        ApplicationError::OutcomeUnknown | ApplicationError::Failed => ReceiveError::Unavailable,
    }
}

const fn map_promote_state(state: PromoteState) -> PublicPromoteState {
    match state {
        PromoteState::Idle => PublicPromoteState::Idle,
        PromoteState::WinnerPinned => PublicPromoteState::WinnerPinned,
        PromoteState::Mode1Applying => PublicPromoteState::Mode1Applying,
        PromoteState::Mode1Committed => PublicPromoteState::Mode1Committed,
        PromoteState::Settled => PublicPromoteState::Settled,
    }
}

fn promote_view(
    session: &SessionId,
    promote_key: String,
    key: OperationKey,
    record: PromoteRecord,
    meta: Option<PromoteBindingMetadata>,
) -> PublicPromoteView {
    PublicPromoteView {
        session: session.clone(),
        promote_key,
        key,
        state: map_promote_state(record.state),
        winner_branch_id: record.winner_branch_id,
        winner_snapshot_id: record.winner_snapshot_id,
        mode1_commit_version: record.mode1_commit_version,
        winner_pinned_mode2: record.winner_pinned_mode2,
        mode1_durable: record.mode1_durable,
        diff_digest: meta.map(|m| ContentDigest::from_sha256(m.diff_digest)),
        diff_bytes: meta.map_or(0, |m| m.diff_bytes),
        diff_applied: meta.is_some_and(|m| m.diff_applied),
    }
}

fn empty_manifest_digest() -> [u8; 32] {
    let empty = PromoteDiffManifest {
        format_version: PROMOTE_DIFF_FORMAT_VERSION,
        ops: Vec::new(),
    };
    Sha256::digest(empty.canonical_bytes()).into()
}

pub(crate) fn validate_promote_payload(
    diff_digest: ContentDigest,
    diff_bytes: u64,
    diff_manifest: Option<&PromoteDiffManifest>,
) -> Result<(), ReceiveError> {
    if diff_bytes > MAX_PROMOTE_DIFF_BYTES {
        return Err(ReceiveError::Conflict);
    }
    let Some(manifest) = diff_manifest else {
        if diff_bytes != 0 || diff_digest.as_bytes() != &empty_manifest_digest() {
            return Err(ReceiveError::Conflict);
        }
        return Ok(());
    };
    if manifest.format_version != PROMOTE_DIFF_FORMAT_VERSION {
        return Err(ReceiveError::Conflict);
    }
    let manifest_hash: [u8; 32] = Sha256::digest(manifest.canonical_bytes()).into();
    if &manifest_hash != diff_digest.as_bytes() || manifest.payload_bytes() != Some(diff_bytes) {
        return Err(ReceiveError::Conflict);
    }

    let mut cumulative_bytes: u64 = 0;
    let mut entry_count: u64 = 0;
    for op in &manifest.ops {
        let (path, entry_bytes) = validate_diff_op(op)?;
        let flags = inspect_promote_diff_path(path);
        if flags.is_malformed || flags.is_absolute || flags.has_parent_dir {
            return Err(ReceiveError::Conflict);
        }
        cumulative_bytes = cumulative_bytes
            .checked_add(entry_bytes)
            .filter(|&total| total <= MAX_PROMOTE_DIFF_BYTES)
            .ok_or(ReceiveError::Conflict)?;
        entry_count = entry_count
            .checked_add(1)
            .filter(|&count| count <= MAX_PROMOTE_DIFF_ENTRIES)
            .ok_or(ReceiveError::Conflict)?;
    }
    Ok(())
}

fn validate_diff_op(op: &PromoteDiffOp) -> Result<(&str, u64), ReceiveError> {
    match op {
        PromoteDiffOp::CreateDir { path, mode } => {
            if *mode > 0o777 {
                return Err(ReceiveError::Conflict);
            }
            Ok((path.as_str(), 0_u64))
        }
        PromoteDiffOp::UpsertFile {
            path,
            mode,
            sha256,
            bytes,
        } => {
            if *mode > 0o777 {
                return Err(ReceiveError::Conflict);
            }
            let computed: [u8; 32] = Sha256::digest(bytes).into();
            if &computed != sha256 {
                return Err(ReceiveError::Conflict);
            }
            let len = u64::try_from(bytes.len()).map_err(|_| ReceiveError::Conflict)?;
            Ok((path.as_str(), len))
        }
        PromoteDiffOp::DeletePath { path } => Ok((path.as_str(), 0_u64)),
    }
}

fn map_gateway_status(status: StatusCode) -> ReceiveError {
    if status == StatusCode::TOO_MANY_REQUESTS || status == StatusCode::SERVICE_UNAVAILABLE {
        ReceiveError::Capacity
    } else if matches!(
        status,
        StatusCode::UNAUTHORIZED
            | StatusCode::CONFLICT
            | StatusCode::BAD_REQUEST
            | StatusCode::FORBIDDEN
            | StatusCode::PAYLOAD_TOO_LARGE
    ) {
        ReceiveError::Conflict
    } else {
        ReceiveError::Unavailable
    }
}

fn build_apply_diff_request(
    diff_digest: ContentDigest,
    diff_bytes: u64,
    manifest: &PromoteDiffManifest,
) -> Result<Request<Body>, ReceiveError> {
    let payload = serde_json::to_vec(&ApplyDiffRequest {
        diff_digest,
        diff_bytes,
        manifest,
    })
    .map_err(|_| ReceiveError::Conflict)?;
    Request::builder()
        .version(Version::HTTP_11)
        .method(Method::POST)
        .uri("/promote/apply-diff")
        .header("content-type", "application/json")
        .header("content-length", payload.len().to_string())
        .body(Body::from(payload))
        .map_err(|_| ReceiveError::Conflict)
}

async fn parse_apply_diff_response(
    response: Response<Body>,
    expected_ops: u64,
    expected_bytes: u64,
    expected_digest: ContentDigest,
) -> Result<(), ReceiveError> {
    let status = response.status();
    if status != StatusCode::OK {
        return Err(map_gateway_status(status));
    }
    let collected = Limited::new(response.into_body(), APPLY_DIFF_RESPONSE_LIMIT)
        .collect()
        .await
        .map_err(|_| ReceiveError::Unavailable)?;
    let bytes = collected.to_bytes();
    let reply: ApplyDiffResponse =
        serde_json::from_slice(&bytes).map_err(|_| ReceiveError::Unavailable)?;
    if reply.applied_ops != expected_ops
        || reply.applied_bytes != expected_bytes
        || reply.diff_digest != expected_digest
    {
        return Err(ReceiveError::Unavailable);
    }
    Ok(())
}

async fn apply_manifest_to_guest<H: ControllerHost + Send + 'static>(
    app: &Arc<sandproof_controller_service::application::ControllerApplication<H>>,
    gateway: &Arc<Gateway>,
    access: &LifecycleAccessIdentity,
    context: &AuthenticatedCenterContext,
    diff_digest: ContentDigest,
    diff_bytes: u64,
    manifest: &PromoteDiffManifest,
) -> Result<(), ReceiveError> {
    let expected_ops = u64::try_from(manifest.ops.len()).map_err(|_| ReceiveError::Conflict)?;
    let request = build_apply_diff_request(diff_digest, diff_bytes, manifest)?;
    let response = data_gateway::handle_internal(
        Arc::clone(app),
        Arc::clone(gateway),
        access.clone(),
        context.clone(),
        request,
    )
    .await;
    parse_apply_diff_response(response, expected_ops, diff_bytes, diff_digest).await
}

fn parse_promote_key_counters(
    session: &SessionId,
    promote_key: &str,
) -> Result<(RequestWindowId, RequestSequence), ReceiveError> {
    if !valid_promote_key_for_session(session, promote_key) {
        return Err(ReceiveError::Conflict);
    }
    let prefix = format!("{}:", session.as_protocol_id().as_str());
    let rest = promote_key
        .strip_prefix(&prefix)
        .ok_or(ReceiveError::Conflict)?;
    let mut parts = rest.split(':');
    let (Some(w), Some(s), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(ReceiveError::Conflict);
    };
    let window = w
        .parse::<u64>()
        .ok()
        .and_then(|v| RequestWindowId::try_from(v).ok())
        .ok_or(ReceiveError::Conflict)?;
    let sequence = s
        .parse::<u64>()
        .ok()
        .and_then(|v| RequestSequence::try_from(v).ok())
        .ok_or(ReceiveError::Conflict)?;
    Ok((window, sequence))
}

struct PinAndApplyInputs {
    session: SessionId,
    key: OperationKey,
    promote_key: String,
    access: LifecycleAccessIdentity,
    winner_branch_id: u64,
    winner_snapshot_id: u64,
    diff_digest: ContentDigest,
    diff_bytes: u64,
    diff_manifest: Option<PromoteDiffManifest>,
}

enum PinRecoverPlan {
    PinAndBeginApply,
    ResumeApplying { diff_applied: bool },
}

async fn pin_and_begin_mode1_apply<H: ControllerHost + Send + 'static>(
    app: &Arc<sandproof_controller_service::application::ControllerApplication<H>>,
    context: &AuthenticatedCenterContext,
    input: &PinAndApplyInputs,
    fault_hook: &impl Fn(&str),
) -> Result<([u8; 32], bool), ReceiveError> {
    validate_promote_payload(
        input.diff_digest,
        input.diff_bytes,
        input.diff_manifest.as_ref(),
    )?;
    let app_auth = Arc::clone(app);
    let access_auth = input.access.clone();
    let ctx_auth = context.clone();
    tokio::task::spawn_blocking(move || {
        app_auth
            .lifecycle_data_authorization(&access_auth, &ctx_auth, DataKind::FileWrite)
            .map(|_| ())
            .map_err(map_app_error)
    })
    .await
    .map_err(|_| ReceiveError::Unavailable)??;

    let digest_bytes = *input.diff_digest.as_bytes();
    let app_pin = Arc::clone(app);
    let pk_pin = input.promote_key.clone();
    let winner_branch_id = input.winner_branch_id;
    let winner_snapshot_id = input.winner_snapshot_id;
    let diff_bytes = input.diff_bytes;
    let plan = tokio::task::spawn_blocking(move || {
        let (record, action) = app_pin
            .promote_recover_after_crash(&pk_pin)
            .map_err(map_app_error)?;
        match action {
            PromoteRecoveryAction::NothingToRecover => {
                app_pin
                    .promote_pin_winner_with_digest(
                        &pk_pin,
                        winner_branch_id,
                        winner_snapshot_id,
                        digest_bytes,
                        diff_bytes,
                    )
                    .map_err(map_app_error)?;
                Ok(PinRecoverPlan::PinAndBeginApply)
            }
            PromoteRecoveryAction::ResumeMode1Apply => match record.state {
                PromoteState::WinnerPinned => {
                    app_pin
                        .promote_pin_winner_with_digest(
                            &pk_pin,
                            winner_branch_id,
                            winner_snapshot_id,
                            digest_bytes,
                            diff_bytes,
                        )
                        .map_err(map_app_error)?;
                    Ok(PinRecoverPlan::PinAndBeginApply)
                }
                PromoteState::Mode1Applying => {
                    if record.winner_branch_id != winner_branch_id
                        || record.winner_snapshot_id != winner_snapshot_id
                        || !record.winner_pinned_mode2
                        || record.mode1_durable
                    {
                        return Err(ReceiveError::Conflict);
                    }
                    let (_applying, meta) = app_pin
                        .promote_begin_mode1_apply_checked(&pk_pin, digest_bytes, diff_bytes)
                        .map_err(map_app_error)?;
                    Ok(PinRecoverPlan::ResumeApplying {
                        diff_applied: meta.diff_applied,
                    })
                }
                PromoteState::Idle | PromoteState::Mode1Committed | PromoteState::Settled => {
                    Err(ReceiveError::Conflict)
                }
            },
            PromoteRecoveryAction::ResumeDeleteMode2Winner
            | PromoteRecoveryAction::AlreadySettled => Err(ReceiveError::Conflict),
        }
    })
    .await
    .map_err(|_| ReceiveError::Unavailable)??;

    let diff_applied = match plan {
        PinRecoverPlan::PinAndBeginApply => {
            fault_hook("after_promote_pin_winner");
            let app_begin = Arc::clone(app);
            let pk_begin = input.promote_key.clone();
            let (_applying, meta) = tokio::task::spawn_blocking(move || {
                app_begin
                    .promote_begin_mode1_apply_checked(&pk_begin, digest_bytes, diff_bytes)
                    .map_err(map_app_error)
            })
            .await
            .map_err(|_| ReceiveError::Unavailable)??;
            meta.diff_applied
        }
        PinRecoverPlan::ResumeApplying { diff_applied } => diff_applied,
    };
    Ok((digest_bytes, diff_applied))
}

async fn mark_diff_applied_and_reply<H: ControllerHost + Send + 'static>(
    app: Arc<sandproof_controller_service::application::ControllerApplication<H>>,
    input: PinAndApplyInputs,
    digest_bytes: [u8; 32],
) -> Result<HostPromoteReply, ReceiveError> {
    let pk_mark = input.promote_key.clone();
    let diff_bytes = input.diff_bytes;
    let (record, meta) = tokio::task::spawn_blocking(move || {
        app.promote_mark_diff_applied(&pk_mark, digest_bytes, diff_bytes)
            .map_err(map_app_error)
    })
    .await
    .map_err(|_| ReceiveError::Unavailable)??;
    Ok(HostPromoteReply {
        view: promote_view(
            &input.session,
            input.promote_key,
            input.key,
            record,
            Some(meta),
        ),
    })
}

async fn drive_pin_and_apply<H: ControllerHost + Send + 'static>(
    app: Arc<sandproof_controller_service::application::ControllerApplication<H>>,
    gateway: Arc<Gateway>,
    context: AuthenticatedCenterContext,
    input: PinAndApplyInputs,
    fault_hook: impl Fn(&str) + Send + 'static,
) -> Result<HostPromoteReply, ReceiveError> {
    let (digest_bytes, diff_applied) =
        pin_and_begin_mode1_apply(&app, &context, &input, &fault_hook).await?;

    if !diff_applied
        && let Some(manifest) = input.diff_manifest.as_ref()
        && !manifest.ops.is_empty()
    {
        apply_manifest_to_guest(
            &app,
            &gateway,
            &input.access,
            &context,
            input.diff_digest,
            input.diff_bytes,
            manifest,
        )
        .await?;
    }

    fault_hook("mid_promote_mode1_apply");
    mark_diff_applied_and_reply(app, input, digest_bytes).await
}

struct CommitAndSettleInputs {
    session: SessionId,
    key: OperationKey,
    promote_key: String,
    mode1_commit_version: u64,
    diff_digest: ContentDigest,
    diff_bytes: u64,
}

enum CommitRecoverPlan {
    ContinueToSettle { allow_already_removed: bool },
    AlreadySettled(PromoteRecord, Option<PromoteBindingMetadata>),
}

fn verify_committed_or_settled_record<H: ControllerHost>(
    app: &sandproof_controller_service::application::ControllerApplication<H>,
    promote_key: &str,
    expected_record: PromoteRecord,
    mode1_commit_version: u64,
    digest_bytes: [u8; 32],
    diff_bytes: u64,
    expect_pinned_mode2: bool,
) -> Result<PromoteBindingMetadata, ReceiveError> {
    let (loaded, meta) = app
        .promote_record_with_metadata(promote_key)
        .map_err(map_app_error)?;
    let Some(meta) = meta else {
        return Err(ReceiveError::Conflict);
    };
    if loaded != expected_record
        || expected_record.winner_branch_id == 0
        || expected_record.winner_snapshot_id == 0
        || expected_record.mode1_commit_version != mode1_commit_version
        || !expected_record.mode1_durable
        || expected_record.winner_pinned_mode2 != expect_pinned_mode2
        || !meta.diff_applied
        || meta.diff_digest != digest_bytes
        || meta.diff_bytes != diff_bytes
    {
        return Err(ReceiveError::Conflict);
    }
    Ok(meta)
}

fn plan_commit_and_settle<H: ControllerHost>(
    app: &sandproof_controller_service::application::ControllerApplication<H>,
    promote_key: &str,
    mode1_commit_version: u64,
    digest_bytes: [u8; 32],
    diff_bytes: u64,
) -> Result<CommitRecoverPlan, ReceiveError> {
    let (record, action) = app
        .promote_recover_after_crash(promote_key)
        .map_err(map_app_error)?;
    match action {
        PromoteRecoveryAction::NothingToRecover => Err(ReceiveError::Conflict),
        PromoteRecoveryAction::ResumeMode1Apply => {
            app.promote_commit_verified_mode1(
                promote_key,
                mode1_commit_version,
                digest_bytes,
                diff_bytes,
            )
            .map_err(map_app_error)?;
            Ok(CommitRecoverPlan::ContinueToSettle {
                allow_already_removed: false,
            })
        }
        PromoteRecoveryAction::ResumeDeleteMode2Winner => {
            let _meta = verify_committed_or_settled_record(
                app,
                promote_key,
                record,
                mode1_commit_version,
                digest_bytes,
                diff_bytes,
                true,
            )?;
            Ok(CommitRecoverPlan::ContinueToSettle {
                allow_already_removed: true,
            })
        }
        PromoteRecoveryAction::AlreadySettled => {
            let meta = verify_committed_or_settled_record(
                app,
                promote_key,
                record,
                mode1_commit_version,
                digest_bytes,
                diff_bytes,
                false,
            )?;
            Ok(CommitRecoverPlan::AlreadySettled(record, Some(meta)))
        }
    }
}

async fn drive_commit_and_settle<H: ControllerHost + Send + 'static>(
    app: Arc<sandproof_controller_service::application::ControllerApplication<H>>,
    mode2_winner_cleaner: Arc<dyn Mode2WinnerCleaner>,
    input: CommitAndSettleInputs,
    fault_hook: impl Fn(&str) + Send + 'static,
) -> Result<HostPromoteReply, ReceiveError> {
    let digest_bytes = *input.diff_digest.as_bytes();
    let app_commit = Arc::clone(&app);
    let pk_commit = input.promote_key.clone();
    let mode1_commit_version = input.mode1_commit_version;
    let diff_bytes = input.diff_bytes;
    let plan = tokio::task::spawn_blocking(move || {
        plan_commit_and_settle(
            &app_commit,
            &pk_commit,
            mode1_commit_version,
            digest_bytes,
            diff_bytes,
        )
    })
    .await
    .map_err(|_| ReceiveError::Unavailable)??;

    let allow_already_removed = match plan {
        CommitRecoverPlan::AlreadySettled(settled, meta) => {
            return Ok(HostPromoteReply {
                view: promote_view(&input.session, input.promote_key, input.key, settled, meta),
            });
        }
        CommitRecoverPlan::ContinueToSettle {
            allow_already_removed,
        } => allow_already_removed,
    };

    fault_hook("after_promote_mode1_commit");

    let app_settle = Arc::clone(&app);
    let pk_settle = input.promote_key.clone();
    let session_target = input.session.clone();
    let pk_target = input.promote_key.clone();
    let (settled, meta) = tokio::task::spawn_blocking(move || {
        app_settle
            .promote_settle_with_metadata(&pk_settle, |pinned| {
                mode2_winner_cleaner.delete_mode2_winner(&Mode2WinnerTarget {
                    session: session_target,
                    promote_key: pk_target,
                    winner_branch_id: pinned.winner_branch_id,
                    winner_snapshot_id: pinned.winner_snapshot_id,
                    mode1_commit_version: pinned.mode1_commit_version,
                    allow_already_removed,
                })
            })
            .map_err(map_app_error)
    })
    .await
    .map_err(|_| ReceiveError::Unavailable)??;
    Ok(HostPromoteReply {
        view: promote_view(&input.session, input.promote_key, input.key, settled, meta),
    })
}

impl<H: ControllerHost + Send + 'static> HostLifecycle<H> {
    /// Execute one promote phase (`PinAndApply` or `CommitAndSettle`) against
    /// the host's durable `SQLite` WAL and live guest channel.
    ///
    /// # Errors
    /// Rejects invalid signatures, conflicting winners/states, invalid diff
    /// manifests, or unavailable guest/controller dependencies.
    pub async fn drive_promote(
        &self,
        gateway: Arc<Gateway>,
        call: HostPromoteCall,
        context: AuthenticatedCenterContext,
        fault_hook: impl Fn(&str) + Send + 'static,
    ) -> Result<HostPromoteReply, ReceiveError> {
        if !call.valid_for(&context) {
            return Err(ReceiveError::Conflict);
        }
        let permit = self
            .work_permit(false)
            .map_err(|_| ReceiveError::Capacity)?;
        let app = Arc::clone(&self.application);
        let promote_key = format_promote_key(&call.session, &call.key);
        let result = match call.phase {
            HostPromotePhase::PinAndApply {
                access,
                winner_branch_id,
                winner_snapshot_id,
                expected_accepted_version: _,
                diff_digest,
                diff_bytes,
                diff_manifest,
            } => {
                drive_pin_and_apply(
                    app,
                    gateway,
                    context,
                    PinAndApplyInputs {
                        session: call.session,
                        key: call.key,
                        promote_key,
                        access,
                        winner_branch_id,
                        winner_snapshot_id,
                        diff_digest,
                        diff_bytes,
                        diff_manifest,
                    },
                    fault_hook,
                )
                .await
            }
            HostPromotePhase::CommitAndSettle {
                mode1_commit_version,
                diff_digest,
                diff_bytes,
            } => {
                drive_commit_and_settle(
                    app,
                    Arc::clone(&self.mode2_winner_cleaner),
                    CommitAndSettleInputs {
                        session: call.session,
                        key: call.key,
                        promote_key,
                        mode1_commit_version,
                        diff_digest,
                        diff_bytes,
                    },
                    fault_hook,
                )
                .await
            }
        };
        drop(permit);
        result
    }

    /// Query durable `PromoteRecord` state from the host's `SQLite` WAL.
    ///
    /// # Errors
    /// Rejects foreign nodes, malformed promote keys, or busy/unreadable WAL.
    pub async fn query_promote(
        &self,
        query: HostPromoteQuery,
        context: AuthenticatedCenterContext,
    ) -> Result<HostPromoteReply, ReceiveError> {
        if !query.valid_for(&context) {
            return Err(ReceiveError::Conflict);
        }
        let (window, sequence) = parse_promote_key_counters(&query.session, &query.promote_key)?;
        let permit = status_admission::observe(&self.observations, &self.observation_waiters)
            .await
            .map_err(|_| ReceiveError::Capacity)?;
        let app = Arc::clone(&self.application);
        let pk = query.promote_key.clone();
        let (record, meta) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            app.promote_record_with_metadata(&pk).map_err(map_app_error)
        })
        .await
        .map_err(|_| ReceiveError::Unavailable)??;
        let owner = TenantId::try_from("host-query").map_err(|_| ReceiveError::Conflict)?;
        let key = OperationKey {
            deployment: query.node.deployment_id,
            owner,
            window,
            sequence,
        };
        Ok(HostPromoteReply {
            view: promote_view(&query.session, query.promote_key, key, record, meta),
        })
    }
}

#[cfg(test)]
#[allow(
    dead_code,
    clippy::duplicate_mod,
    reason = "shared original application fixture"
)]
#[path = "../../controller/service/tests/support/lifecycle_application.rs"]
mod test_lifecycle;

#[cfg(test)]
mod tests {
    use super::test_lifecycle as lifecycle;
    use super::*;
    use crate::HostFacade;
    use crate::data_gateway::TransferLimits;
    use sandproof_api::admission::RequestAdmission;
    use sandproof_controller_service::capture::SourceProcessIdentity;
    use sandproof_internal::LifecycleReceiver;
    use std::sync::Mutex;

    fn running_app(
        dir: &std::path::Path,
    ) -> (
        Arc<
            sandproof_controller_service::application::ControllerApplication<
                lifecycle::fixture::TestHost,
            >,
        >,
        sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        AuthenticatedCenterContext,
        LifecycleAccessIdentity,
    ) {
        let state = Arc::new(Mutex::new(lifecycle::fixture::State {
            epoch: lifecycle::fixture::TestEpoch::Matching,
            source: Some(SourceProcessIdentity {
                pid: 1234,
                start_time_ticks: 5678,
                boot_id: "fixture-boot".into(),
            }),
            ..lifecycle::fixture::State::default()
        }));
        let app = Arc::new(lifecycle::application(
            &dir.join("db"),
            Arc::clone(&state),
            true,
        ));
        let create = lifecycle::request();
        let context = lifecycle::context();
        app.record_lifecycle_intent(&create, &context).unwrap();
        app.establish_lifecycle_host_epoch().unwrap();
        lifecycle::advance(&app).unwrap();
        let access = LifecycleAccessIdentity {
            protocol_version: sandproof_protocol::lifecycle::PROTOCOL_VERSION,
            center: create.center.clone(),
            node: create.request.binding.node.clone(),
            session: create.request.binding.session.clone(),
            operation: create.request.binding.key.clone(),
            accepted_version: create.accepted_version,
            incarnation: 101.try_into().unwrap(),
        };
        (app, create, context, access)
    }

    fn facade(
        app: Arc<
            sandproof_controller_service::application::ControllerApplication<
                lifecycle::fixture::TestHost,
            >,
        >,
    ) -> HostFacade<lifecycle::fixture::TestHost> {
        HostFacade::new(
            app,
            TransferLimits {
                file_upload_bytes: 8 * 1024 * 1024,
                file_download_bytes: 8 * 1024 * 1024,
                command_input_bytes: 1024 * 1024,
                rpc_request_bytes: 64 * 1024,
                rpc_response_bytes: 1024 * 1024,
                max_transfers: 8,
                max_transfers_per_vm: 4,
                control_reserve: 1,
                request_idle_seconds: 5,
                file_idle_seconds: 10,
                write_idle_seconds: 5,
            },
            Arc::new(RequestAdmission::default()),
        )
        .unwrap()
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn manifest_validation_enforces_digest_path_mode_and_file_sha256() {
        let empty_digest = ContentDigest::from_sha256(empty_manifest_digest());
        assert!(validate_promote_payload(empty_digest, 0, None).is_ok());
        assert_eq!(
            validate_promote_payload(ContentDigest::from_sha256([0xAA; 32]), 0, None),
            Err(ReceiveError::Conflict)
        );
        assert_eq!(
            validate_promote_payload(empty_digest, 1, None),
            Err(ReceiveError::Conflict)
        );
        assert_eq!(
            validate_promote_payload(empty_digest, MAX_PROMOTE_DIFF_BYTES + 1, None),
            Err(ReceiveError::Conflict)
        );

        let payload = b"hello promote".to_vec();
        let file_sha: [u8; 32] = Sha256::digest(&payload).into();
        let manifest = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops: vec![
                PromoteDiffOp::CreateDir {
                    path: "out".into(),
                    mode: 0o755,
                },
                PromoteDiffOp::UpsertFile {
                    path: "out/result.txt".into(),
                    mode: 0o644,
                    sha256: file_sha,
                    bytes: payload.clone(),
                },
                PromoteDiffOp::DeletePath {
                    path: "tmp/old.txt".into(),
                },
            ],
        };
        let manifest_digest =
            ContentDigest::from_sha256(Sha256::digest(manifest.canonical_bytes()).into());
        assert!(
            validate_promote_payload(
                manifest_digest,
                u64::try_from(payload.len()).unwrap(),
                Some(&manifest)
            )
            .is_ok()
        );

        // Digest mismatch
        assert_eq!(
            validate_promote_payload(
                empty_digest,
                u64::try_from(payload.len()).unwrap(),
                Some(&manifest)
            ),
            Err(ReceiveError::Conflict)
        );

        // Path escape
        let bad_path = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops: vec![PromoteDiffOp::DeletePath {
                path: "../escape".into(),
            }],
        };
        let bad_path_digest =
            ContentDigest::from_sha256(Sha256::digest(bad_path.canonical_bytes()).into());
        assert_eq!(
            validate_promote_payload(bad_path_digest, 0, Some(&bad_path)),
            Err(ReceiveError::Conflict)
        );

        // Absolute path
        let abs_path = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops: vec![PromoteDiffOp::CreateDir {
                path: "/etc/evil".into(),
                mode: 0o755,
            }],
        };
        let abs_digest =
            ContentDigest::from_sha256(Sha256::digest(abs_path.canonical_bytes()).into());
        assert_eq!(
            validate_promote_payload(abs_digest, 0, Some(&abs_path)),
            Err(ReceiveError::Conflict)
        );

        // Mode > 0o777
        let bad_mode = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops: vec![PromoteDiffOp::CreateDir {
                path: "suid".into(),
                mode: 0o4755,
            }],
        };
        let bad_mode_digest =
            ContentDigest::from_sha256(Sha256::digest(bad_mode.canonical_bytes()).into());
        assert_eq!(
            validate_promote_payload(bad_mode_digest, 0, Some(&bad_mode)),
            Err(ReceiveError::Conflict)
        );

        // Per-file SHA-256 mismatch
        let bad_file_sha = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops: vec![PromoteDiffOp::UpsertFile {
                path: "out/result.txt".into(),
                mode: 0o644,
                sha256: [0xFF; 32],
                bytes: payload.clone(),
            }],
        };
        let bad_file_digest =
            ContentDigest::from_sha256(Sha256::digest(bad_file_sha.canonical_bytes()).into());
        assert_eq!(
            validate_promote_payload(
                bad_file_digest,
                u64::try_from(payload.len()).unwrap(),
                Some(&bad_file_sha)
            ),
            Err(ReceiveError::Conflict)
        );
    }

    #[tokio::test]
    async fn bounded_apply_diff_response_parser_and_request_builder() {
        let digest = ContentDigest::from_sha256([0x55; 32]);
        let manifest = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops: vec![PromoteDiffOp::DeletePath {
                path: "old.txt".into(),
            }],
        };
        let req = build_apply_diff_request(digest, 0, &manifest).unwrap();
        assert_eq!(req.method(), Method::POST);
        assert_eq!(req.uri().path(), "/promote/apply-diff");
        assert_eq!(
            req.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("application/json")
        );

        // Valid OK response
        let ok_body = serde_json::to_vec(&serde_json::json!({
            "applied_ops": 1,
            "applied_bytes": 0,
            "diff_digest": digest,
        }))
        .unwrap();
        let ok_resp = Response::builder()
            .status(StatusCode::OK)
            .body(Body::from(ok_body))
            .unwrap();
        assert!(
            parse_apply_diff_response(ok_resp, 1, 0, digest)
                .await
                .is_ok()
        );

        // Oversized (> 64 KiB) response body rejected
        let oversized = Response::builder()
            .status(StatusCode::OK)
            .body(Body::from(vec![b' '; APPLY_DIFF_RESPONSE_LIMIT + 1]))
            .unwrap();
        assert_eq!(
            parse_apply_diff_response(oversized, 1, 0, digest).await,
            Err(ReceiveError::Unavailable)
        );

        // Mismatched applied_ops
        let bad_ops = serde_json::to_vec(&serde_json::json!({
            "applied_ops": 99,
            "applied_bytes": 0,
            "diff_digest": digest,
        }))
        .unwrap();
        let bad_ops_resp = Response::builder()
            .status(StatusCode::OK)
            .body(Body::from(bad_ops))
            .unwrap();
        assert_eq!(
            parse_apply_diff_response(bad_ops_resp, 1, 0, digest).await,
            Err(ReceiveError::Unavailable)
        );

        // Mismatched applied_bytes
        let bad_bytes = serde_json::to_vec(&serde_json::json!({
            "applied_ops": 1,
            "applied_bytes": 123,
            "diff_digest": digest,
        }))
        .unwrap();
        let bad_bytes_resp = Response::builder()
            .status(StatusCode::OK)
            .body(Body::from(bad_bytes))
            .unwrap();
        assert_eq!(
            parse_apply_diff_response(bad_bytes_resp, 1, 0, digest).await,
            Err(ReceiveError::Unavailable)
        );

        // Mismatched diff_digest
        let bad_digest = serde_json::to_vec(&serde_json::json!({
            "applied_ops": 1,
            "applied_bytes": 0,
            "diff_digest": ContentDigest::from_sha256([0x66; 32]),
        }))
        .unwrap();
        let bad_digest_resp = Response::builder()
            .status(StatusCode::OK)
            .body(Body::from(bad_digest))
            .unwrap();
        assert_eq!(
            parse_apply_diff_response(bad_digest_resp, 1, 0, digest).await,
            Err(ReceiveError::Unavailable)
        );

        // Non-OK status mapping
        let forbidden = Response::builder()
            .status(StatusCode::FORBIDDEN)
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            parse_apply_diff_response(forbidden, 1, 0, digest).await,
            Err(ReceiveError::Conflict)
        );
    }

    #[tokio::test]
    async fn invalid_payload_or_auth_does_not_poison_winner_pinned() {
        let dir = tempfile::tempdir().unwrap();
        let (app, create, context, access) = running_app(dir.path());
        let facade = facade(Arc::clone(&app));
        let promote_key =
            format_promote_key(&create.request.binding.session, &create.request.binding.key);

        // 1. Invalid manifest digest -> fails Conflict, record stays Idle.
        let bad_payload_call = HostPromoteCall {
            node: create.request.binding.node.clone(),
            session: create.request.binding.session.clone(),
            key: create.request.binding.key.clone(),
            phase: HostPromotePhase::PinAndApply {
                access: access.clone(),
                winner_branch_id: 7,
                winner_snapshot_id: 9,
                expected_accepted_version: create.accepted_version,
                diff_digest: ContentDigest::from_sha256([0xEE; 32]),
                diff_bytes: 0,
                diff_manifest: None,
            },
        };
        assert_eq!(
            facade
                .promote_lifecycle(bad_payload_call, context.clone())
                .await,
            Err(ReceiveError::Conflict)
        );
        let (rec, meta) = app.promote_record_with_metadata(&promote_key).unwrap();
        assert_eq!(rec.state, PromoteState::Idle);
        assert!(meta.is_none());

        // 2. Invalid incarnation auth -> fails Conflict, record still stays Idle.
        let mut bad_auth_access = access;
        bad_auth_access.incarnation = 999.try_into().unwrap();
        let bad_auth_call = HostPromoteCall {
            node: create.request.binding.node,
            session: create.request.binding.session,
            key: create.request.binding.key,
            phase: HostPromotePhase::PinAndApply {
                access: bad_auth_access,
                winner_branch_id: 7,
                winner_snapshot_id: 9,
                expected_accepted_version: create.accepted_version,
                diff_digest: ContentDigest::from_sha256(empty_manifest_digest()),
                diff_bytes: 0,
                diff_manifest: None,
            },
        };
        assert_eq!(
            facade.promote_lifecycle(bad_auth_call, context).await,
            Err(ReceiveError::Conflict)
        );
        let (rec, meta) = app.promote_record_with_metadata(&promote_key).unwrap();
        assert_eq!(rec.state, PromoteState::Idle);
        assert!(meta.is_none());
    }

    #[tokio::test]
    async fn commit_rejected_when_diff_applied_is_false_and_altered_digest_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let (app, create, context, access) = running_app(dir.path());
        let facade = facade(Arc::clone(&app));
        let promote_key =
            format_promote_key(&create.request.binding.session, &create.request.binding.key);
        let digest = empty_manifest_digest();

        // Simulate crash mid_promote_mode1_apply: Mode1Applying with diff_applied == false.
        app.promote_pin_winner_with_digest(&promote_key, 7, 9, digest, 0)
            .unwrap();
        app.promote_begin_mode1_apply_checked(&promote_key, digest, 0)
            .unwrap();

        let commit_call = HostPromoteCall {
            node: create.request.binding.node.clone(),
            session: create.request.binding.session.clone(),
            key: create.request.binding.key.clone(),
            phase: HostPromotePhase::CommitAndSettle {
                mode1_commit_version: 2,
                diff_digest: ContentDigest::from_sha256(digest),
                diff_bytes: 0,
            },
        };
        assert_eq!(
            facade
                .promote_lifecycle(commit_call.clone(), context.clone())
                .await,
            Err(ReceiveError::Conflict)
        );

        // Altered digest replay on PinAndApply -> Conflict
        let altered_pin = HostPromoteCall {
            node: create.request.binding.node,
            session: create.request.binding.session,
            key: create.request.binding.key,
            phase: HostPromotePhase::PinAndApply {
                access,
                winner_branch_id: 7,
                winner_snapshot_id: 9,
                expected_accepted_version: create.accepted_version,
                diff_digest: ContentDigest::from_sha256([0x11; 32]),
                diff_bytes: 0,
                diff_manifest: None,
            },
        };
        assert_eq!(
            facade.promote_lifecycle(altered_pin, context).await,
            Err(ReceiveError::Conflict)
        );
    }

    fn spawn_mock_branchd(
        socket_path: &Path,
        expect_vsock_port: Option<u16>,
        reply_payloads: Vec<Vec<u8>>,
    ) -> (
        Arc<Mutex<Vec<serde_json::Value>>>,
        std::thread::JoinHandle<()>,
    ) {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener;

        let listener = UnixListener::bind(socket_path).unwrap();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_bg = Arc::clone(&recorded);
        let handle = std::thread::spawn(move || {
            for reply_payload in reply_payloads {
                let (mut stream, _) = listener.accept().unwrap();
                if let Some(port) = expect_vsock_port {
                    let expected = format!("CONNECT {port}\n");
                    let mut line = Vec::new();
                    let mut b = [0u8; 1];
                    loop {
                        stream.read_exact(&mut b).unwrap();
                        line.push(b[0]);
                        if b[0] == b'\n' {
                            break;
                        }
                    }
                    assert_eq!(line, expected.as_bytes());
                    stream.write_all(format!("OK {port}\n").as_bytes()).unwrap();
                    stream.flush().unwrap();
                }
                let mut len_buf = [0u8; 4];
                stream.read_exact(&mut len_buf).unwrap();
                let req_len = u32::from_be_bytes(len_buf) as usize;
                let mut req_buf = vec![0u8; req_len];
                stream.read_exact(&mut req_buf).unwrap();
                let req_json: serde_json::Value = serde_json::from_slice(&req_buf).unwrap();
                recorded_bg.lock().unwrap().push(req_json);

                let reply_len = u32::try_from(reply_payload.len()).unwrap();
                stream.write_all(&reply_len.to_be_bytes()).unwrap();
                stream.write_all(&reply_payload).unwrap();
                stream.flush().unwrap();
            }
        });
        (recorded, handle)
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn drive_promote_transitions_fault_hooks_and_replay_are_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let (app, create, context, access) = running_app(dir.path());
        let sock_path = dir.path().join("branchd-happy.sock");
        let ok_reply = serde_json::to_vec(&serde_json::json!({
            "ok": true,
            "removed": true,
        }))
        .unwrap();
        let (recorded, server) = spawn_mock_branchd(&sock_path, None, vec![ok_reply]);
        let facade = facade(app)
            .with_mode2_winner_cleaner(Arc::new(BranchdControlWinnerCleaner::new(&sock_path)));
        let stages = Arc::new(Mutex::new(Vec::<String>::new()));
        let digest = ContentDigest::from_sha256(empty_manifest_digest());

        let pin_call = HostPromoteCall {
            node: create.request.binding.node.clone(),
            session: create.request.binding.session.clone(),
            key: create.request.binding.key.clone(),
            phase: HostPromotePhase::PinAndApply {
                access,
                winner_branch_id: 7,
                winner_snapshot_id: 9,
                expected_accepted_version: create.accepted_version,
                diff_digest: digest,
                diff_bytes: 0,
                diff_manifest: None,
            },
        };
        let stages_pin = Arc::clone(&stages);
        let pin_reply = facade
            .drive_promote(pin_call.clone(), context.clone(), move |stage| {
                stages_pin.lock().unwrap().push(stage.to_owned());
            })
            .await
            .unwrap();
        assert_eq!(pin_reply.view.state, PublicPromoteState::Mode1Applying);
        assert!(pin_reply.view.winner_pinned_mode2);
        assert!(!pin_reply.view.mode1_durable);
        assert_eq!(pin_reply.view.diff_digest, Some(digest));
        assert_eq!(pin_reply.view.diff_bytes, 0);
        assert!(pin_reply.view.diff_applied);

        let commit_call = HostPromoteCall {
            node: create.request.binding.node.clone(),
            session: create.request.binding.session.clone(),
            key: create.request.binding.key.clone(),
            phase: HostPromotePhase::CommitAndSettle {
                mode1_commit_version: 2,
                diff_digest: digest,
                diff_bytes: 0,
            },
        };
        let stages_commit = Arc::clone(&stages);
        let settle_reply = facade
            .drive_promote(commit_call.clone(), context.clone(), move |stage| {
                stages_commit.lock().unwrap().push(stage.to_owned());
            })
            .await
            .unwrap();
        assert_eq!(settle_reply.view.state, PublicPromoteState::Settled);
        assert_eq!(settle_reply.view.mode1_commit_version, 2);
        assert!(settle_reply.view.mode1_durable);
        assert!(!settle_reply.view.winner_pinned_mode2);
        assert_eq!(settle_reply.view.diff_digest, Some(digest));
        assert_eq!(settle_reply.view.diff_bytes, 0);
        assert!(settle_reply.view.diff_applied);
        assert_eq!(
            *stages.lock().unwrap(),
            vec![
                "after_promote_pin_winner",
                "mid_promote_mode1_apply",
                "after_promote_mode1_commit"
            ]
        );
        server.join().unwrap();
        assert_eq!(
            *recorded.lock().unwrap(),
            vec![serde_json::json!({
                "op": "unregister_branch",
                "branch_id": "7",
            })]
        );

        // Idempotent replay of CommitAndSettle does not re-invoke branchd and
        // altered CommitAndSettle is rejected.
        let replay = facade
            .promote_lifecycle(commit_call, context.clone())
            .await
            .unwrap();
        assert_eq!(replay.view, settle_reply.view);

        let bad_replay = HostPromoteCall {
            node: create.request.binding.node.clone(),
            session: create.request.binding.session.clone(),
            key: create.request.binding.key.clone(),
            phase: HostPromotePhase::CommitAndSettle {
                mode1_commit_version: 99,
                diff_digest: digest,
                diff_bytes: 0,
            },
        };
        assert_eq!(
            facade.promote_lifecycle(bad_replay, context.clone()).await,
            Err(ReceiveError::Conflict)
        );

        let queried = facade
            .query_promote(
                HostPromoteQuery {
                    node: create.request.binding.node,
                    session: create.request.binding.session.clone(),
                    promote_key: format_promote_key(
                        &create.request.binding.session,
                        &create.request.binding.key,
                    ),
                },
                context,
            )
            .await
            .unwrap();
        assert_eq!(queried.view.state, PublicPromoteState::Settled);
        assert_eq!(queried.view.winner_branch_id, 7);
        assert_eq!(queried.view.diff_digest, Some(digest));
        assert_eq!(queried.view.diff_bytes, 0);
        assert!(queried.view.diff_applied);
    }

    #[tokio::test]
    async fn unconfigured_cleaner_fails_closed_keeping_mode1_committed() {
        let dir = tempfile::tempdir().unwrap();
        let (app, create, context, access) = running_app(dir.path());
        let facade = facade(Arc::clone(&app));
        let digest = ContentDigest::from_sha256(empty_manifest_digest());
        let promote_key =
            format_promote_key(&create.request.binding.session, &create.request.binding.key);

        let pin_call = HostPromoteCall {
            node: create.request.binding.node.clone(),
            session: create.request.binding.session.clone(),
            key: create.request.binding.key.clone(),
            phase: HostPromotePhase::PinAndApply {
                access,
                winner_branch_id: 11,
                winner_snapshot_id: 22,
                expected_accepted_version: create.accepted_version,
                diff_digest: digest,
                diff_bytes: 0,
                diff_manifest: None,
            },
        };
        facade
            .promote_lifecycle(pin_call, context.clone())
            .await
            .unwrap();

        let commit_call = HostPromoteCall {
            node: create.request.binding.node,
            session: create.request.binding.session,
            key: create.request.binding.key,
            phase: HostPromotePhase::CommitAndSettle {
                mode1_commit_version: 5,
                diff_digest: digest,
                diff_bytes: 0,
            },
        };
        assert_eq!(
            facade.promote_lifecycle(commit_call, context).await,
            Err(ReceiveError::Unavailable)
        );
        let (rec, _) = app.promote_record_with_metadata(&promote_key).unwrap();
        assert_eq!(rec.state, PromoteState::Mode1Committed);
        assert!(rec.mode1_durable);
        assert!(rec.winner_pinned_mode2);
        assert_eq!(rec.mode1_commit_version, 5);
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn branchd_control_cleaner_handles_vsock_failures_and_resume_recovery() {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener;

        let dir = tempfile::tempdir().unwrap();
        let (app, create, context, access) = running_app(dir.path());
        let digest = ContentDigest::from_sha256(empty_manifest_digest());
        let promote_key =
            format_promote_key(&create.request.binding.session, &create.request.binding.key);

        // 1. Vsock CONNECT mode unit check + invalid JSON/frame checks on BranchdControlWinnerCleaner.
        let vsock_path = dir.path().join("branchd-vsock.sock");
        let ok_reply =
            serde_json::to_vec(&serde_json::json!({ "ok": true, "removed": true })).unwrap();
        let (vsock_reqs, vsock_server) = spawn_mock_branchd(&vsock_path, Some(780), vec![ok_reply]);
        let vsock_cleaner = BranchdControlWinnerCleaner::new(&vsock_path).with_vsock_port(780);
        let target = Mode2WinnerTarget {
            session: create.request.binding.session.clone(),
            promote_key: promote_key.clone(),
            winner_branch_id: 42,
            winner_snapshot_id: 84,
            mode1_commit_version: 3,
            allow_already_removed: false,
        };
        vsock_cleaner.delete_mode2_winner(&target).unwrap();
        vsock_server.join().unwrap();
        assert_eq!(
            *vsock_reqs.lock().unwrap(),
            vec![serde_json::json!({
                "op": "unregister_branch",
                "branch_id": "42",
            })]
        );

        let missing_cleaner = BranchdControlWinnerCleaner::new(dir.path().join("missing.sock"));
        assert_eq!(
            missing_cleaner.delete_mode2_winner(&target),
            Err(Mode2WinnerCleanupError::Unavailable)
        );

        let bad_frame_sock = dir.path().join("branchd-badframe.sock");
        let bad_listener = UnixListener::bind(&bad_frame_sock).unwrap();
        let bad_server = std::thread::spawn(move || {
            let (mut stream, _) = bad_listener.accept().unwrap();
            let mut len_buf = [0u8; 4];
            stream.read_exact(&mut len_buf).unwrap();
            let req_len = u32::from_be_bytes(len_buf) as usize;
            let mut req_buf = vec![0u8; req_len];
            stream.read_exact(&mut req_buf).unwrap();
            stream.write_all(&0_u32.to_be_bytes()).unwrap();
            stream.flush().unwrap();
        });
        assert_eq!(
            BranchdControlWinnerCleaner::new(&bad_frame_sock).delete_mode2_winner(&target),
            Err(Mode2WinnerCleanupError::Failed)
        );
        bad_server.join().unwrap();

        // 2. End-to-end CommitAndSettle with ok=false keeps Mode1Committed, then retries via ResumeDeleteMode2Winner.
        let bad_sock = dir.path().join("branchd-fail.sock");
        let err_reply = serde_json::to_vec(&serde_json::json!({
            "ok": false,
            "error": "branch busy",
        }))
        .unwrap();
        let (_fail_reqs, fail_server) = spawn_mock_branchd(&bad_sock, None, vec![err_reply]);

        let failing_facade = facade(Arc::clone(&app))
            .with_mode2_winner_cleaner(Arc::new(BranchdControlWinnerCleaner::new(&bad_sock)));
        let pin_call = HostPromoteCall {
            node: create.request.binding.node.clone(),
            session: create.request.binding.session.clone(),
            key: create.request.binding.key.clone(),
            phase: HostPromotePhase::PinAndApply {
                access,
                winner_branch_id: 42,
                winner_snapshot_id: 84,
                expected_accepted_version: create.accepted_version,
                diff_digest: digest,
                diff_bytes: 0,
                diff_manifest: None,
            },
        };
        failing_facade
            .promote_lifecycle(pin_call, context.clone())
            .await
            .unwrap();

        let commit_call = HostPromoteCall {
            node: create.request.binding.node.clone(),
            session: create.request.binding.session.clone(),
            key: create.request.binding.key.clone(),
            phase: HostPromotePhase::CommitAndSettle {
                mode1_commit_version: 3,
                diff_digest: digest,
                diff_bytes: 0,
            },
        };
        assert_eq!(
            failing_facade
                .promote_lifecycle(commit_call.clone(), context.clone())
                .await,
            Err(ReceiveError::Unavailable)
        );
        fail_server.join().unwrap();

        let (rec, action) = app.promote_recover_after_crash(&promote_key).unwrap();
        assert_eq!(rec.state, PromoteState::Mode1Committed);
        assert!(rec.winner_pinned_mode2);
        assert!(rec.mode1_durable);
        assert_eq!(action, PromoteRecoveryAction::ResumeDeleteMode2Winner);

        // Retry with missing socket also fails closed as Unavailable and preserves Mode1Committed.
        let offline_facade = facade(Arc::clone(&app)).with_mode2_winner_cleaner(Arc::new(
            BranchdControlWinnerCleaner::new(dir.path().join("offline.sock")),
        ));
        assert_eq!(
            offline_facade
                .promote_lifecycle(commit_call.clone(), context.clone())
                .await,
            Err(ReceiveError::Unavailable)
        );
        assert_eq!(
            app.promote_record_with_metadata(&promote_key)
                .unwrap()
                .0
                .state,
            PromoteState::Mode1Committed
        );

        // Retry with healthy branchd recovers via ResumeDeleteMode2Winner without re-committing Mode 1.
        let ok_sock = dir.path().join("branchd-recover.sock");
        let ok_reply =
            serde_json::to_vec(&serde_json::json!({ "ok": true, "removed": true })).unwrap();
        let (recover_reqs, recover_server) = spawn_mock_branchd(&ok_sock, None, vec![ok_reply]);
        let healthy_facade = facade(Arc::clone(&app))
            .with_mode2_winner_cleaner(Arc::new(BranchdControlWinnerCleaner::new(&ok_sock)));
        let settled = healthy_facade
            .promote_lifecycle(commit_call, context)
            .await
            .unwrap();
        recover_server.join().unwrap();
        assert_eq!(settled.view.state, PublicPromoteState::Settled);
        assert!(!settled.view.winner_pinned_mode2);
        assert!(settled.view.mode1_durable);
        assert_eq!(settled.view.mode1_commit_version, 3);
        assert_eq!(
            *recover_reqs.lock().unwrap(),
            vec![serde_json::json!({
                "op": "unregister_branch",
                "branch_id": "42",
            })]
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn drive_pin_and_apply_recovers_mode1_applying_and_blocks_mismatches_and_pin_bypass() {
        let dir = tempfile::tempdir().unwrap();
        let (app, create, context, access) = running_app(dir.path());
        let facade = facade(Arc::clone(&app));
        let digest_bytes = empty_manifest_digest();
        let digest = ContentDigest::from_sha256(digest_bytes);
        let promote_key =
            format_promote_key(&create.request.binding.session, &create.request.binding.key);

        // Idle CommitAndSettle (NothingToRecover) must be rejected.
        let idle_commit = HostPromoteCall {
            node: create.request.binding.node.clone(),
            session: create.request.binding.session.clone(),
            key: create.request.binding.key.clone(),
            phase: HostPromotePhase::CommitAndSettle {
                mode1_commit_version: 1,
                diff_digest: digest,
                diff_bytes: 0,
            },
        };
        assert_eq!(
            facade.promote_lifecycle(idle_commit, context.clone()).await,
            Err(ReceiveError::Conflict)
        );

        // Advance to Mode1Applying with diff_applied = false.
        app.promote_pin_winner_with_digest(&promote_key, 7, 9, digest_bytes, 0)
            .unwrap();
        app.promote_begin_mode1_apply_checked(&promote_key, digest_bytes, 0)
            .unwrap();

        // Direct promote_pin_winner_with_digest in Mode1Applying must be rejected (no bypass).
        assert_eq!(
            app.promote_pin_winner_with_digest(&promote_key, 7, 9, digest_bytes, 0),
            Err(ApplicationError::Conflict)
        );

        // Mismatched branch/snapshot on drive_pin_and_apply recovery must be rejected.
        let bad_branch = HostPromoteCall {
            node: create.request.binding.node.clone(),
            session: create.request.binding.session.clone(),
            key: create.request.binding.key.clone(),
            phase: HostPromotePhase::PinAndApply {
                access: access.clone(),
                winner_branch_id: 999,
                winner_snapshot_id: 9,
                expected_accepted_version: create.accepted_version,
                diff_digest: digest,
                diff_bytes: 0,
                diff_manifest: None,
            },
        };
        assert_eq!(
            facade.promote_lifecycle(bad_branch, context.clone()).await,
            Err(ReceiveError::Conflict)
        );

        // Matching drive_pin_and_apply crash-retry in Mode1Applying recovers via ResumeMode1Apply.
        let good_pin = HostPromoteCall {
            node: create.request.binding.node.clone(),
            session: create.request.binding.session.clone(),
            key: create.request.binding.key.clone(),
            phase: HostPromotePhase::PinAndApply {
                access,
                winner_branch_id: 7,
                winner_snapshot_id: 9,
                expected_accepted_version: create.accepted_version,
                diff_digest: digest,
                diff_bytes: 0,
                diff_manifest: None,
            },
        };
        let recovered = facade
            .promote_lifecycle(good_pin.clone(), context.clone())
            .await
            .unwrap();
        assert_eq!(recovered.view.state, PublicPromoteState::Mode1Applying);
        assert!(recovered.view.diff_applied);

        // Replay when diff_applied == true is also idempotent.
        let replayed = facade
            .promote_lifecycle(good_pin.clone(), context.clone())
            .await
            .unwrap();
        assert_eq!(replayed.view, recovered.view);

        // Once Mode1Committed, PinAndApply is rejected (ResumeDeleteMode2Winner -> Conflict).
        app.promote_commit_verified_mode1(&promote_key, 4, digest_bytes, 0)
            .unwrap();
        assert_eq!(
            facade.promote_lifecycle(good_pin, context).await,
            Err(ReceiveError::Conflict)
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn cleaner_rejects_relative_path_missing_removed_and_initial_removed_false() {
        let dir = tempfile::tempdir().unwrap();
        let (app, create, context, access) = running_app(dir.path());
        let digest = ContentDigest::from_sha256(empty_manifest_digest());
        let promote_key =
            format_promote_key(&create.request.binding.session, &create.request.binding.key);

        // 1. Relative socket path must fail closed with Unavailable without connecting.
        let target = Mode2WinnerTarget {
            session: create.request.binding.session.clone(),
            promote_key: promote_key.clone(),
            winner_branch_id: 77,
            winner_snapshot_id: 88,
            mode1_commit_version: 6,
            allow_already_removed: false,
        };
        assert_eq!(
            BranchdControlWinnerCleaner::new("relative/branchd.sock").delete_mode2_winner(&target),
            Err(Mode2WinnerCleanupError::Unavailable)
        );

        // 2. PinAndApply first.
        let pin_call = HostPromoteCall {
            node: create.request.binding.node.clone(),
            session: create.request.binding.session.clone(),
            key: create.request.binding.key.clone(),
            phase: HostPromotePhase::PinAndApply {
                access,
                winner_branch_id: 77,
                winner_snapshot_id: 88,
                expected_accepted_version: create.accepted_version,
                diff_digest: digest,
                diff_bytes: 0,
                diff_manifest: None,
            },
        };
        facade(Arc::clone(&app))
            .promote_lifecycle(pin_call, context.clone())
            .await
            .unwrap();

        let commit_call = HostPromoteCall {
            node: create.request.binding.node.clone(),
            session: create.request.binding.session.clone(),
            key: create.request.binding.key.clone(),
            phase: HostPromotePhase::CommitAndSettle {
                mode1_commit_version: 6,
                diff_digest: digest,
                diff_bytes: 0,
            },
        };

        // 3. Initial CommitAndSettle (allow_already_removed = false) with {"ok": true, "removed": false}
        // must fail (Err(Unavailable)) and leave PromoteRecord in Mode1Committed (winner_pinned_mode2 = true).
        let not_removed_sock = dir.path().join("branchd-not-removed.sock");
        let not_removed_reply =
            serde_json::to_vec(&serde_json::json!({ "ok": true, "removed": false })).unwrap();
        let (_reqs1, srv1) =
            spawn_mock_branchd(&not_removed_sock, None, vec![not_removed_reply.clone()]);
        let facade1 = facade(Arc::clone(&app)).with_mode2_winner_cleaner(Arc::new(
            BranchdControlWinnerCleaner::new(&not_removed_sock),
        ));
        assert_eq!(
            facade1
                .promote_lifecycle(commit_call.clone(), context.clone())
                .await,
            Err(ReceiveError::Unavailable)
        );
        srv1.join().unwrap();

        let (rec, action) = app.promote_recover_after_crash(&promote_key).unwrap();
        assert_eq!(rec.state, PromoteState::Mode1Committed);
        assert!(rec.winner_pinned_mode2);
        assert!(rec.mode1_durable);
        assert_eq!(action, PromoteRecoveryAction::ResumeDeleteMode2Winner);

        // 4. Reply {"ok": true} (missing `removed` field) must also fail closed on retry.
        let missing_removed_sock = dir.path().join("branchd-missing-removed.sock");
        let missing_removed_reply = serde_json::to_vec(&serde_json::json!({ "ok": true })).unwrap();
        let (_reqs2, srv2) = spawn_mock_branchd(
            &missing_removed_sock,
            None,
            vec![missing_removed_reply.clone(), missing_removed_reply],
        );
        assert_eq!(
            BranchdControlWinnerCleaner::new(&missing_removed_sock).delete_mode2_winner(
                &Mode2WinnerTarget {
                    allow_already_removed: true,
                    ..target
                }
            ),
            Err(Mode2WinnerCleanupError::Failed)
        );
        let facade2 = facade(Arc::clone(&app)).with_mode2_winner_cleaner(Arc::new(
            BranchdControlWinnerCleaner::new(&missing_removed_sock),
        ));
        assert_eq!(
            facade2
                .promote_lifecycle(commit_call.clone(), context.clone())
                .await,
            Err(ReceiveError::Unavailable)
        );
        srv2.join().unwrap();
        assert_eq!(
            app.promote_record_with_metadata(&promote_key)
                .unwrap()
                .0
                .state,
            PromoteState::Mode1Committed
        );

        // 5. Retry from Mode1Committed (ResumeDeleteMode2Winner, allow_already_removed = true)
        // accepts {"ok": true, "removed": false} and settles cleanly to Settled.
        let retry_sock = dir.path().join("branchd-retry-removed-false.sock");
        let (_reqs3, srv3) = spawn_mock_branchd(&retry_sock, None, vec![not_removed_reply]);
        let facade3 = facade(Arc::clone(&app))
            .with_mode2_winner_cleaner(Arc::new(BranchdControlWinnerCleaner::new(&retry_sock)));
        let settled = facade3
            .promote_lifecycle(commit_call, context)
            .await
            .unwrap();
        srv3.join().unwrap();
        assert_eq!(settled.view.state, PublicPromoteState::Settled);
        assert!(!settled.view.winner_pinned_mode2);
        assert!(settled.view.mode1_durable);
        assert_eq!(settled.view.mode1_commit_version, 6);
    }
}
