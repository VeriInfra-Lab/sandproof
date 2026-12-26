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
use sandbox_controller_core::promote::{PromoteRecord, PromoteState};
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
use std::sync::Arc;

const APPLY_DIFF_RESPONSE_LIMIT: usize = 64 * 1024;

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

async fn pin_and_begin_mode1_apply<H: ControllerHost + Send + 'static>(
    app: &Arc<sandproof_controller_service::application::ControllerApplication<H>>,
    context: &AuthenticatedCenterContext,
    input: &PinAndApplyInputs,
    fault_hook: &impl Fn(&str),
) -> Result<[u8; 32], ReceiveError> {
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
    tokio::task::spawn_blocking(move || {
        app_pin
            .promote_pin_winner_with_digest(
                &pk_pin,
                winner_branch_id,
                winner_snapshot_id,
                digest_bytes,
                diff_bytes,
            )
            .map(|_| ())
            .map_err(map_app_error)
    })
    .await
    .map_err(|_| ReceiveError::Unavailable)??;

    fault_hook("after_promote_pin_winner");

    let app_begin = Arc::clone(app);
    let pk_begin = input.promote_key.clone();
    tokio::task::spawn_blocking(move || {
        app_begin
            .promote_begin_mode1_apply_checked(&pk_begin, digest_bytes, diff_bytes)
            .map(|_| ())
            .map_err(map_app_error)
    })
    .await
    .map_err(|_| ReceiveError::Unavailable)??;
    Ok(digest_bytes)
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
    let digest_bytes = pin_and_begin_mode1_apply(&app, &context, &input, &fault_hook).await?;

    if let Some(manifest) = input.diff_manifest.as_ref()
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

async fn drive_commit_and_settle<H: ControllerHost + Send + 'static>(
    app: Arc<sandproof_controller_service::application::ControllerApplication<H>>,
    input: CommitAndSettleInputs,
    fault_hook: impl Fn(&str) + Send + 'static,
) -> Result<HostPromoteReply, ReceiveError> {
    let digest_bytes = *input.diff_digest.as_bytes();
    let app_commit = Arc::clone(&app);
    let pk_commit = input.promote_key.clone();
    let mode1_commit_version = input.mode1_commit_version;
    let diff_bytes = input.diff_bytes;
    tokio::task::spawn_blocking(move || {
        let (current, meta) = app_commit
            .promote_record_with_metadata(&pk_commit)
            .map_err(map_app_error)?;
        if current.state == PromoteState::Settled {
            let Some(meta) = meta else {
                return Err(ReceiveError::Conflict);
            };
            if current.mode1_commit_version != mode1_commit_version
                || !meta.diff_applied
                || meta.diff_digest != digest_bytes
                || meta.diff_bytes != diff_bytes
            {
                return Err(ReceiveError::Conflict);
            }
            return Ok(());
        }
        app_commit
            .promote_commit_verified_mode1(
                &pk_commit,
                mode1_commit_version,
                digest_bytes,
                diff_bytes,
            )
            .map(|_| ())
            .map_err(map_app_error)
    })
    .await
    .map_err(|_| ReceiveError::Unavailable)??;

    fault_hook("after_promote_mode1_commit");

    let app_settle = Arc::clone(&app);
    let pk_settle = input.promote_key.clone();
    let (settled, meta) = tokio::task::spawn_blocking(move || {
        app_settle
            .promote_settle_with_metadata(&pk_settle, |_pinned| Ok::<(), ()>(()))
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

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn drive_promote_transitions_fault_hooks_and_replay_are_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let (app, create, context, access) = running_app(dir.path());
        let facade = facade(app);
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

        // Idempotent replay of CommitAndSettle and altered CommitAndSettle rejection.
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
}
