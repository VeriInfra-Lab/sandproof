//! Branch-scoped E2B SDK compatible HTTP/1 & `ConnectRPC` data plane.
//!
//! Every request is gated on `branch.is_active()` and constant-time token
//! verification (`subtle::ConstantTimeEq`), and all file/command operations
//! stay strictly contained inside the branch's `root_path` / namespace.

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::os::fd::OwnedFd;
use std::os::unix::process::ExitStatusExt as _;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes, to_bytes};
use axum::http::{HeaderValue, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use sandproof_guest_core::Channel;
use sandproof_guest_runtime::branch_ns::{
    BranchExecSpec, BranchPathError, ContainedRoot, build_branch_command_with_user,
    pin_child_identity, signal_verified_process_group,
};
use sandproof_guest_runtime::file_mime::{SNIFF_BYTES, basename, detect as sniff_mime, extension};
use sandproof_guest_runtime::file_protocol::{
    Request as FsRequest, Response as FsResponse, decode_request as decode_fs_request,
    encode_response as encode_fs_response,
};
use sandproof_guest_runtime::file_query::{self, Limits as QueryLimits};
use sandproof_guest_runtime::multipart::{
    Decoder as MultipartDecoder, Event as MultipartEvent, Limits as MultipartLimits,
    boundary_detailed,
};
use sandproof_guest_runtime::protocol::{
    End, Event, ProcessConfig, ProcessInfo, Request as ProcessRequest, Response as ProcessResponse,
    Signal, StartRequest, decode_request as decode_process_request, encode_event,
    encode_response as encode_process_response, encode_stream_end,
};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::sync::{Notify, mpsc};

use super::registry::{ActiveCommand, BranchHandle};

const MAX_INIT_BODY: usize = 64 * 1024;
const MAX_RPC_BODY: usize = 1024 * 1024;
const MAX_UPLOAD_BODY: usize = 64 * 1024 * 1024;
const MAX_DOWNLOAD_READ: usize = 64 * 1024 * 1024;
const MAX_PASSWD_BYTES: usize = 1024 * 1024;
const MAX_UNARY_EXEC_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
const UNARY_EXEC_TIMEOUT: Duration = Duration::from_mins(1);
const MAX_CONNECT_FRAME_BYTES: usize = 1024 * 1024;
const MAX_LIST_ENTRIES: usize = 4096;
const MULTIPART_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RouteKind {
    Health,
    Init,
    Protected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AuthDecision {
    Allow,
    AllowHealth,
    RejectUnauthorized { close: bool },
}

/// Pure HTTP auth & inactive-branch 401 gate for `branchd::http_plane::handle` / `handle_init`:
/// - Unregistered/released branches (`branch_active = false`) ALWAYS return 401 (`close = true`)
///   on every route (even `/health` or with a previously valid token).
/// - `Init` requires a valid body token; all `Protected` routes require a valid header token.
pub(crate) fn decide_http_auth(
    branch_active: bool,
    route: RouteKind,
    header_token_ok: bool,
    init_body_token_ok: bool,
) -> AuthDecision {
    if !branch_active {
        return AuthDecision::RejectUnauthorized { close: true };
    }
    match route {
        RouteKind::Health => AuthDecision::AllowHealth,
        RouteKind::Init => {
            if init_body_token_ok {
                AuthDecision::Allow
            } else {
                AuthDecision::RejectUnauthorized { close: false }
            }
        }
        RouteKind::Protected => {
            if header_token_ok {
                AuthDecision::Allow
            } else {
                AuthDecision::RejectUnauthorized { close: false }
            }
        }
    }
}

/// Pure cross-branch process signal isolation guard: only active branches may signal PIDs
/// registered in their own `branch.commands` table.
pub(crate) fn permits_branch_signal(branch_active: bool, pid_in_branch_table: bool) -> bool {
    branch_active && pid_in_branch_table
}

/// Dispatch a single HTTP request scoped to `branch`.
pub async fn handle(branch: Arc<BranchHandle>, request: Request<Body>) -> Response {
    let active = branch.is_active();
    match decide_http_auth(active, RouteKind::Health, false, false) {
        AuthDecision::AllowHealth | AuthDecision::Allow => {}
        AuthDecision::RejectUnauthorized { close } => {
            return error_response(StatusCode::UNAUTHORIZED, "branch inactive", close);
        }
    }

    let method = request.method().clone();
    let path = request.uri().path().to_owned();

    if method == Method::GET && path == "/health" {
        return health_response();
    }
    if method == Method::POST && path == "/init" {
        return handle_init(&branch, request).await;
    }

    match decide_http_auth(
        branch.is_active(),
        RouteKind::Protected,
        branch.verify_headers(request.headers()),
        false,
    ) {
        AuthDecision::Allow | AuthDecision::AllowHealth => {}
        AuthDecision::RejectUnauthorized { close } => {
            let msg = if close {
                "branch inactive"
            } else {
                "invalid access token"
            };
            return error_response(StatusCode::UNAUTHORIZED, msg, close);
        }
    }

    let explicit_user = match crate::basic_auth::explicit_user(request.headers(), 256, 4096) {
        Ok(user) => user,
        Err(err) => {
            let status = match err {
                crate::basic_auth::Error::Unauthenticated => StatusCode::UNAUTHORIZED,
                crate::basic_auth::Error::ResourceExhausted => {
                    StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE
                }
            };
            return error_response(status, "invalid authorization header", false);
        }
    };

    match (method, path.as_str()) {
        (Method::GET | Method::HEAD, "/files") => handle_file_download(&branch, request).await,
        (Method::POST, "/files") => handle_file_upload(&branch, request).await,
        (Method::POST, p) if p.starts_with("/filesystem.Filesystem/") => {
            handle_filesystem_rpc(&branch, p, request).await
        }
        (Method::POST, "/process.Process/Start") => {
            handle_process_start(&branch, request, explicit_user.as_deref()).await
        }
        (Method::POST, "/exec") => {
            handle_json_exec(&branch, request, explicit_user.as_deref()).await
        }
        (Method::POST, "/process.Process/List") => handle_process_list(&branch, request).await,
        (Method::POST, "/process.Process/SendSignal") => {
            handle_process_signal(&branch, request).await
        }
        (Method::POST, "/promote/export-diff") => {
            super::promote_diff::handle_export_diff(&branch, request).await
        }
        (Method::POST, "/promote/apply-diff") => {
            super::promote_diff::handle_apply_diff(&branch, request).await
        }
        _ => error_response(StatusCode::NOT_FOUND, "route not found", false),
    }
}

fn health_response() -> Response {
    let mut response = (StatusCode::NO_CONTENT, [("cache-control", "no-store")]).into_response();
    if let Ok(version) = HeaderValue::from_str(env!("CARGO_PKG_VERSION")) {
        response
            .headers_mut()
            .insert("x-sandproof-guest-version", version);
    }
    response
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BranchInitPayload {
    access_token: Option<String>,
    default_user: Option<String>,
    default_workdir: Option<String>,
    env_vars: Option<BTreeMap<String, String>>,
}

pub(super) async fn read_bounded_body(
    branch: &BranchHandle,
    body: Body,
    limit: usize,
    too_large_status: StatusCode,
    too_large_msg: &str,
) -> Result<Bytes, Box<Response>> {
    let res = to_bytes(body, limit).await;
    if !branch.is_active() {
        return Err(Box::new(error_response(
            StatusCode::UNAUTHORIZED,
            "branch inactive",
            true,
        )));
    }
    res.map_err(|_| Box::new(error_response(too_large_status, too_large_msg, false)))
}

async fn handle_init(branch: &BranchHandle, request: Request<Body>) -> Response {
    let bytes = match read_bounded_body(
        branch,
        request.into_body(),
        MAX_INIT_BODY,
        StatusCode::BAD_REQUEST,
        "invalid init body",
    )
    .await
    {
        Ok(b) => b,
        Err(resp) => return *resp,
    };
    let Ok(payload) = serde_json::from_slice::<BranchInitPayload>(&bytes) else {
        return error_response(StatusCode::BAD_REQUEST, "invalid init JSON", false);
    };
    let init_token_ok = payload
        .access_token
        .as_deref()
        .is_some_and(|token| branch.verify_raw_token(token));
    match decide_http_auth(branch.is_active(), RouteKind::Init, false, init_token_ok) {
        AuthDecision::Allow | AuthDecision::AllowHealth => {}
        AuthDecision::RejectUnauthorized { close } => {
            let msg = if close {
                "branch inactive"
            } else if payload.access_token.is_none() {
                "missing access token"
            } else {
                "invalid access token"
            };
            return error_response(StatusCode::UNAUTHORIZED, msg, close);
        }
    }
    if let Ok(mut rt) = branch.runtime.write() {
        if let Some(user) = payload
            .default_user
            .filter(|u| !u.is_empty() && !u.contains('\0'))
        {
            rt.default_user = user;
        }
        if let Some(workdir) = payload
            .default_workdir
            .filter(|w| !w.is_empty() && !w.contains('\0'))
        {
            rt.default_workdir = Some(workdir);
        }
        if let Some(envs) = payload.env_vars {
            for (k, v) in envs {
                if !k.is_empty()
                    && !k.starts_with('-')
                    && !k.contains(['=', '\0'])
                    && !v.contains('\0')
                {
                    rt.env_vars.insert(k, v);
                }
            }
        }
    }
    (StatusCode::NO_CONTENT, [("cache-control", "no-store")]).into_response()
}

fn parse_files_query(request: &Request<Body>) -> Result<file_query::TextQuery, Box<Response>> {
    let raw = request.uri().query().unwrap_or("").as_bytes();
    let parsed = file_query::parse(
        raw,
        QueryLimits {
            raw_bytes: 16 * 1024,
            fields: 32,
        },
    )
    .map_err(|_| {
        Box::new(error_response(
            StatusCode::BAD_REQUEST,
            "invalid query parameters",
            false,
        ))
    })?;
    parsed.into_text().map_err(|_| {
        Box::new(error_response(
            StatusCode::BAD_REQUEST,
            "non-UTF8 query parameter",
            false,
        ))
    })
}

fn inactive_response() -> Response {
    error_response(StatusCode::UNAUTHORIZED, "branch inactive", true)
}

#[cfg(test)]
pub(super) async fn handle_file_download_for_test(
    branch: &Arc<BranchHandle>,
    request: Request<Body>,
) -> Response {
    handle_file_download(branch, request).await
}

async fn handle_file_download(branch: &Arc<BranchHandle>, request: Request<Body>) -> Response {
    if !branch.is_active() {
        return inactive_response();
    }
    let is_head = *request.method() == Method::HEAD;
    let query = match parse_files_query(&request) {
        Ok(q) => q,
        Err(resp) => return *resp,
    };
    let Some(guest_path) = query.path.filter(|p| !p.is_empty()) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "missing path query parameter",
            false,
        );
    };
    let default_workdir = branch
        .runtime
        .read()
        .ok()
        .and_then(|rt| rt.default_workdir.clone());
    let root = branch.root.clone();
    let mime_catalog = Arc::clone(&branch.mime);
    let worker_branch = Arc::clone(branch);

    let result = tokio::task::spawn_blocking(move || {
        if !worker_branch.is_active() {
            return Ok(None);
        }
        let (mut file, canonical_guest) =
            root.open_file_read(&guest_path, default_workdir.as_deref())?;
        let meta = file.metadata().map_err(|e| BranchPathError::Io(e.kind()))?;
        let file_len = meta.len();
        if file_len > MAX_DOWNLOAD_READ as u64 {
            return Err(BranchPathError::ResourceExhausted);
        }
        let mut buf = Vec::with_capacity(usize::try_from(file_len).unwrap_or(0));
        if is_head {
            let mut sniff_buf = [0u8; SNIFF_BYTES];
            let n = file.read(&mut sniff_buf).unwrap_or(0);
            buf.extend_from_slice(&sniff_buf[..n]);
        } else {
            let mut limited = file.take((MAX_DOWNLOAD_READ as u64) + 1);
            limited
                .read_to_end(&mut buf)
                .map_err(|e| BranchPathError::Io(e.kind()))?;
            if buf.len() > MAX_DOWNLOAD_READ {
                return Err(BranchPathError::ResourceExhausted);
            }
        }

        let ext = extension(&canonical_guest);
        let content_type = mime_catalog
            .lookup(ext)
            .ok()
            .flatten()
            .map_or_else(|| sniff_mime(&buf).to_owned(), ToOwned::to_owned);
        if is_head {
            buf.clear();
        }
        Ok(Some((buf, file_len, content_type)))
    })
    .await;

    if !branch.is_active() {
        return inactive_response();
    }
    match result {
        Ok(Ok(None)) => inactive_response(),
        Ok(Ok(Some((body, file_len, content_type)))) => {
            let mut resp = Response::new(Body::from(body));
            *resp.status_mut() = StatusCode::OK;
            if let Ok(ct) = HeaderValue::from_str(&content_type) {
                resp.headers_mut().insert("content-type", ct);
            }
            if let Ok(cl) = HeaderValue::from_str(&file_len.to_string()) {
                resp.headers_mut().insert("content-length", cl);
            }
            resp
        }
        Ok(Err(err)) => map_branch_path_error(err),
        Err(_) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "file worker panicked",
            false,
        ),
    }
}

#[derive(Serialize)]
struct UploadedEntry {
    name: String,
    path: String,
    #[serde(rename = "type")]
    kind: &'static str,
}

#[cfg(test)]
pub(super) async fn handle_file_upload_for_test(
    branch: &Arc<BranchHandle>,
    request: Request<Body>,
) -> Response {
    handle_file_upload(branch, request).await
}

async fn handle_file_upload(branch: &Arc<BranchHandle>, request: Request<Body>) -> Response {
    if !branch.is_active() {
        return inactive_response();
    }
    let query = match parse_files_query(&request) {
        Ok(q) => q,
        Err(resp) => return *resp,
    };
    let query_path = query.path.filter(|p| !p.is_empty());
    let content_type = request
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);
    let body_bytes = match read_bounded_body(
        branch,
        request.into_body(),
        MAX_UPLOAD_BODY,
        StatusCode::PAYLOAD_TOO_LARGE,
        "upload body too large",
    )
    .await
    {
        Ok(b) => b,
        Err(resp) => return *resp,
    };

    let default_workdir = branch
        .runtime
        .read()
        .ok()
        .and_then(|rt| rt.default_workdir.clone());
    let root = branch.root.clone();
    let worker_branch = Arc::clone(branch);

    let result = tokio::task::spawn_blocking(move || {
        if !worker_branch.is_active() {
            return Ok(None);
        }
        if let Some(ct) = content_type.as_deref()
            && ct.to_ascii_lowercase().starts_with("multipart/")
        {
            let boundary = boundary_detailed(ct, 1024).map_err(|_| BranchPathError::InvalidPath)?;
            return upload_multipart(
                &worker_branch,
                &root,
                &boundary,
                &body_bytes,
                query_path.as_deref(),
                default_workdir.as_deref(),
            );
        }
        let Some(target) = query_path else {
            return Err(BranchPathError::InvalidPath);
        };
        let (mut file, canonical) = root.create_file_write(&target, default_workdir.as_deref())?;
        file.write_all(&body_bytes)
            .map_err(|e| BranchPathError::Io(e.kind()))?;
        file.flush().map_err(|e| BranchPathError::Io(e.kind()))?;
        Ok(Some(vec![UploadedEntry {
            name: String::from_utf8_lossy(basename(canonical.as_bytes())).into_owned(),
            path: canonical,
            kind: "file",
        }]))
    })
    .await;

    if !branch.is_active() {
        return inactive_response();
    }
    match result {
        Ok(Ok(None)) => inactive_response(),
        Ok(Ok(Some(entries))) => json_response(StatusCode::OK, &entries),
        Ok(Err(err)) => map_branch_path_error(err),
        Err(_) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "upload worker panicked",
            false,
        ),
    }
}

fn upload_multipart(
    branch: &BranchHandle,
    root: &sandproof_guest_runtime::branch_ns::ContainedRoot,
    boundary: &str,
    body: &[u8],
    query_path: Option<&str>,
    default_workdir: Option<&str>,
) -> Result<Option<Vec<UploadedEntry>>, BranchPathError> {
    let mut decoder = MultipartDecoder::new(
        boundary,
        MultipartLimits {
            chunk_bytes: MULTIPART_CHUNK_BYTES,
            boundary_bytes: 256,
            header_bytes: 16 * 1024,
            header_count: 64,
            line_bytes: 8 * 1024,
            parts: 256,
            total_bytes: MAX_UPLOAD_BODY as u64,
        },
    )
    .map_err(|_| BranchPathError::InvalidPath)?;

    let mut entries = Vec::new();
    let mut current_file: Option<(std::fs::File, String)> = None;
    let mut offset = 0usize;

    loop {
        while let Some(event) = decoder
            .next_event()
            .map_err(|_| BranchPathError::InvalidPath)?
        {
            match event {
                MultipartEvent::Part(part) => {
                    if !branch.is_active() {
                        return Ok(None);
                    }
                    let target = query_path
                        .map(ToOwned::to_owned)
                        .or(part.filename)
                        .or(part.name)
                        .filter(|s| !s.is_empty());
                    if let Some(path) = target {
                        current_file = Some(root.create_file_write(&path, default_workdir)?);
                    } else {
                        current_file = None;
                    }
                }
                MultipartEvent::Data(chunk) => {
                    if let Some((file, _)) = current_file.as_mut() {
                        file.write_all(&chunk)
                            .map_err(|e| BranchPathError::Io(e.kind()))?;
                    }
                }
                MultipartEvent::PartEnd => {
                    if let Some((mut file, canonical)) = current_file.take() {
                        file.flush().map_err(|e| BranchPathError::Io(e.kind()))?;
                        entries.push(UploadedEntry {
                            name: String::from_utf8_lossy(basename(canonical.as_bytes()))
                                .into_owned(),
                            path: canonical,
                            kind: "file",
                        });
                    }
                }
                MultipartEvent::End => return Ok(Some(entries)),
            }
        }
        if offset < body.len() {
            let end = (offset + MULTIPART_CHUNK_BYTES).min(body.len());
            decoder
                .feed(&body[offset..end])
                .map_err(|_| BranchPathError::InvalidPath)?;
            offset = end;
        } else {
            decoder.end_input();
        }
    }
}

#[cfg(test)]
pub(super) async fn handle_filesystem_rpc_for_test(
    branch: &Arc<BranchHandle>,
    path: &str,
    request: Request<Body>,
) -> Response {
    handle_filesystem_rpc(branch, path, request).await
}

async fn handle_filesystem_rpc(
    branch: &Arc<BranchHandle>,
    path: &str,
    request: Request<Body>,
) -> Response {
    if !branch.is_active() {
        return inactive_response();
    }
    let method = path.strip_prefix("/filesystem.Filesystem/").unwrap_or("");
    let bytes = match read_bounded_body(
        branch,
        request.into_body(),
        MAX_RPC_BODY,
        StatusCode::PAYLOAD_TOO_LARGE,
        "RPC body too large",
    )
    .await
    {
        Ok(b) => b,
        Err(resp) => return *resp,
    };
    let req = match decode_fs_request(method, &bytes, MAX_RPC_BODY) {
        Ok(req) => req,
        Err(err) => {
            return error_response(StatusCode::BAD_REQUEST, err.code(), false);
        }
    };
    let root = branch.root.clone();
    let default_workdir = branch
        .runtime
        .read()
        .ok()
        .and_then(|rt| rt.default_workdir.clone());
    let worker_branch = Arc::clone(branch);

    let res = tokio::task::spawn_blocking(move || {
        if !worker_branch.is_active() {
            return Ok(None);
        }
        let encoded = match req {
            FsRequest::Stat(p) => {
                let entry = root.stat_entry(&p, default_workdir.as_deref())?;
                encode_fs_response(FsResponse::Entry(&entry), MAX_RPC_BODY)
                    .map_err(|_| BranchPathError::ResourceExhausted)
            }
            FsRequest::MakeDir(p) => {
                let entry = root.make_dir(&p, default_workdir.as_deref())?;
                encode_fs_response(FsResponse::Entry(&entry), MAX_RPC_BODY)
                    .map_err(|_| BranchPathError::ResourceExhausted)
            }
            FsRequest::ListDir { path, depth } => {
                let entries =
                    root.list_dir(&path, default_workdir.as_deref(), depth, MAX_LIST_ENTRIES)?;
                encode_fs_response(FsResponse::Entries(&entries), MAX_RPC_BODY)
                    .map_err(|_| BranchPathError::ResourceExhausted)
            }
            FsRequest::Remove(p) => {
                root.remove_path(&p, default_workdir.as_deref())?;
                encode_fs_response(FsResponse::Empty, MAX_RPC_BODY)
                    .map_err(|_| BranchPathError::ResourceExhausted)
            }
            FsRequest::Move { .. } => Err(BranchPathError::InvalidPath),
        }?;
        Ok(Some(encoded))
    })
    .await;

    if !branch.is_active() {
        return inactive_response();
    }
    match res {
        Ok(Ok(None)) => inactive_response(),
        Ok(Ok(Some(json_bytes))) => (
            StatusCode::OK,
            [("content-type", "application/json")],
            json_bytes,
        )
            .into_response(),
        Ok(Err(err)) => map_branch_path_error(err),
        Err(_) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "fs rpc panicked", false),
    }
}

struct TrackedChild {
    child: tokio::process::Child,
    pid: u32,
    pidfd: Arc<OwnedFd>,
    start_time_ticks: u64,
    cancel: Arc<Notify>,
}

fn spawn_tracked_command(
    branch: &BranchHandle,
    mut cmd: tokio::process::Command,
    tag: Option<String>,
    meta: PreparedMeta,
) -> Result<TrackedChild, Box<Response>> {
    let mut map = branch.commands.lock().map_err(|_| {
        Box::new(error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "commands lock poisoned",
            false,
        ))
    })?;
    if !branch.is_active() {
        return Err(Box::new(error_response(
            StatusCode::UNAUTHORIZED,
            "branch inactive",
            true,
        )));
    }
    let mut child = cmd.spawn().map_err(|err| {
        Box::new(error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("spawn failed: {err}"),
            false,
        ))
    })?;
    let Some(pid) = child.id() else {
        let _ = child.start_kill();
        return Err(Box::new(error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "spawned child missing pid",
            false,
        )));
    };
    let (pidfd, start_time_ticks) = match pin_child_identity(pid) {
        Ok(id) => id,
        Err(err) => {
            let _ = child.start_kill();
            return Err(Box::new(error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("failed to pin child identity: {err}"),
                false,
            )));
        }
    };
    let cancel = Arc::new(Notify::new());
    map.insert(
        pid,
        ActiveCommand {
            pid,
            pgid: pid,
            pidfd: Arc::clone(&pidfd),
            start_time_ticks,
            cancel: Arc::clone(&cancel),
            tag,
            cmd: meta.cmd,
            args: meta.args,
            cwd: meta.cwd,
            envs: meta.envs,
        },
    );
    Ok(TrackedChild {
        child,
        pid,
        pidfd,
        start_time_ticks,
        cancel,
    })
}

fn untrack_pid(branch: &BranchHandle, pid: u32) {
    if pid != 0
        && let Ok(mut map) = branch.commands.lock()
    {
        map.remove(&pid);
    }
}

async fn terminate_and_reap_tracked(branch: &BranchHandle, tracked: &mut TrackedChild) {
    let _ = signal_verified_process_group(
        tracked.pid,
        &tracked.pidfd,
        tracked.start_time_ticks,
        Signal::Kill,
    );
    let _ = tracked.child.start_kill();
    let _ = tracked.child.wait().await;
    untrack_pid(branch, tracked.pid);
}

#[cfg(test)]
pub(super) async fn handle_process_start_for_test(
    branch: &Arc<BranchHandle>,
    request: Request<Body>,
    explicit_user: Option<&str>,
) -> Response {
    handle_process_start(branch, request, explicit_user).await
}

async fn handle_process_start(
    branch: &Arc<BranchHandle>,
    request: Request<Body>,
    explicit_user: Option<&str>,
) -> Response {
    if !branch.is_active() {
        return inactive_response();
    }
    let content_type = request
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(|ct| {
            ct.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        });
    if content_type.as_deref() == Some("application/connect+proto") {
        return error_response(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "binary protobuf connect+proto is not supported; use connect+json",
            false,
        );
    }
    let is_connect = content_type
        .as_deref()
        .is_some_and(|ct| ct.starts_with("application/connect+"));
    let Ok(keepalive_period) = crate::command_keepalive::bounded_period(request.headers()) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid keepalive ping interval",
            false,
        );
    };

    let bytes = match read_bounded_body(
        branch,
        request.into_body(),
        MAX_RPC_BODY,
        StatusCode::PAYLOAD_TOO_LARGE,
        "request body too large",
    )
    .await
    {
        Ok(b) => b,
        Err(resp) => return *resp,
    };

    if !is_connect {
        return execute_json_start(branch, &bytes, explicit_user).await;
    }

    let start_req = match decode_process_request("Start", &bytes, MAX_RPC_BODY) {
        Ok(ProcessRequest::Start(req)) => req,
        Ok(_) => return error_response(StatusCode::BAD_REQUEST, "unexpected RPC payload", false),
        Err(err) => return error_response(StatusCode::BAD_REQUEST, err.code(), false),
    };

    let (cmd, active_meta) = match prepare_exec_command(branch, &start_req, explicit_user) {
        Ok(pair) => pair,
        Err(resp) => return *resp,
    };

    let tracked = match spawn_tracked_command(branch, cmd, start_req.tag.clone(), active_meta) {
        Ok(t) => t,
        Err(resp) => return *resp,
    };

    let rx = spawn_connect_stream(Arc::clone(branch), tracked, keepalive_period);
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    (
        StatusCode::OK,
        [("content-type", "application/connect+json")],
        Body::from_stream(stream),
    )
        .into_response()
}

async fn wait_tracked_exit(
    branch_cleanup: &BranchHandle,
    tracked: &mut TrackedChild,
    shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
    keepalive: &mut tokio::time::Interval,
    tx: &mpsc::Sender<Result<Bytes, std::io::Error>>,
) -> Option<std::io::Result<std::process::ExitStatus>> {
    let cancel = Arc::clone(&tracked.cancel);
    let mut wait_fut = std::pin::pin!(tracked.child.wait());
    loop {
        tokio::select! {
            biased;
            _ = shutdown_rx.changed(), if !*shutdown_rx.borrow() => {
                let _ = signal_verified_process_group(
                    tracked.pid,
                    &tracked.pidfd,
                    tracked.start_time_ticks,
                    Signal::Kill,
                );
                let _ = wait_fut.await;
                untrack_pid(branch_cleanup, tracked.pid);
                return None;
            }
            () = cancel.notified() => {
                let _ = signal_verified_process_group(
                    tracked.pid,
                    &tracked.pidfd,
                    tracked.start_time_ticks,
                    Signal::Kill,
                );
                let _ = wait_fut.await;
                untrack_pid(branch_cleanup, tracked.pid);
                return None;
            }
            res = &mut wait_fut => return Some(res),
            _ = keepalive.tick() => {
                if let Ok(frame) = encode_event(Event::KeepAlive, MAX_CONNECT_FRAME_BYTES)
                    && tx.send(Ok(Bytes::from(frame))).await.is_err()
                {
                    return Some(wait_fut.await);
                }
            }
        }
    }
}

fn spawn_connect_stream(
    branch_cleanup: Arc<BranchHandle>,
    mut tracked: TrackedChild,
    keepalive_period: std::time::Duration,
) -> mpsc::Receiver<Result<Bytes, std::io::Error>> {
    let stdout = tracked.child.stdout.take();
    let stderr = tracked.child.stderr.take();
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
    let mut shutdown_rx = branch_cleanup.subscribe_shutdown();

    tokio::spawn(async move {
        if *shutdown_rx.borrow_and_update() || !branch_cleanup.is_active() {
            terminate_and_reap_tracked(&branch_cleanup, &mut tracked).await;
            return;
        }
        if let Ok(frame) = encode_event(Event::Start(tracked.pid), MAX_CONNECT_FRAME_BYTES) {
            let _ = tx.send(Ok(Bytes::from(frame))).await;
        }

        let (out_tx, mut out_rx) = mpsc::channel::<(Channel, Vec<u8>)>(32);
        if let Some(pipe) = stdout {
            forward_pipe(pipe, Channel::Stdout, out_tx.clone());
        }
        if let Some(pipe) = stderr {
            forward_pipe(pipe, Channel::Stderr, out_tx.clone());
        }
        drop(out_tx);

        let mut keepalive = tokio::time::interval(keepalive_period);
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        keepalive.tick().await;

        let cancel = Arc::clone(&tracked.cancel);
        loop {
            tokio::select! {
                biased;
                _ = shutdown_rx.changed(), if !*shutdown_rx.borrow() => {
                    terminate_and_reap_tracked(&branch_cleanup, &mut tracked).await;
                    return;
                }
                () = cancel.notified() => {
                    terminate_and_reap_tracked(&branch_cleanup, &mut tracked).await;
                    return;
                }
                maybe = out_rx.recv() => {
                    let Some((channel, chunk)) = maybe else {
                        break;
                    };
                    if let Ok(frame) = encode_event(Event::Output(channel, &chunk), MAX_CONNECT_FRAME_BYTES)
                        && tx.send(Ok(Bytes::from(frame))).await.is_err()
                    {
                        break;
                    }
                }
                _ = keepalive.tick() => {
                    if let Ok(frame) = encode_event(Event::KeepAlive, MAX_CONNECT_FRAME_BYTES)
                        && tx.send(Ok(Bytes::from(frame))).await.is_err()
                    {
                        break;
                    }
                }
            }
        }

        let Some(exit) = wait_tracked_exit(
            &branch_cleanup,
            &mut tracked,
            &mut shutdown_rx,
            &mut keepalive,
            &tx,
        )
        .await
        else {
            return;
        };
        untrack_pid(&branch_cleanup, tracked.pid);

        if let Ok(frame) = encode_exit_event(&exit) {
            let _ = tx.send(Ok(Bytes::from(frame))).await;
        }
        if let Ok(trailer) = encode_stream_end(None, MAX_CONNECT_FRAME_BYTES) {
            let _ = tx.send(Ok(Bytes::from(trailer))).await;
        }
    });
    rx
}

fn forward_pipe<R: AsyncReadExt + Unpin + Send + 'static>(
    mut pipe: R,
    channel: Channel,
    out_tx: mpsc::Sender<(Channel, Vec<u8>)>,
) {
    tokio::spawn(async move {
        let mut buf = vec![0u8; 16 * 1024];
        while let Ok(n) = pipe.read(&mut buf).await {
            if n == 0 || out_tx.send((channel, buf[..n].to_vec())).await.is_err() {
                break;
            }
        }
    });
}

fn encode_exit_event(
    exit: &std::io::Result<std::process::ExitStatus>,
) -> Result<Vec<u8>, sandproof_guest_runtime::protocol::ProtocolError> {
    match exit {
        Ok(status) => {
            let code = status.code().unwrap_or(-1);
            let exited = status.code().is_some();
            let status_str = if let Some(sig) = status.signal() {
                format!("signal {sig}")
            } else {
                format!("exit status {code}")
            };
            let error_str = (code != 0).then_some(status_str.as_str());
            encode_event(
                Event::End(End {
                    exit_code: code,
                    exited,
                    status: &status_str,
                    error: error_str,
                }),
                MAX_CONNECT_FRAME_BYTES,
            )
        }
        Err(_) => encode_event(
            Event::End(End {
                exit_code: -1,
                exited: false,
                status: "wait failed",
                error: Some("wait failed"),
            }),
            MAX_CONNECT_FRAME_BYTES,
        ),
    }
}

#[derive(Deserialize)]
struct JsonExecRequest {
    cmd: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    envs: BTreeMap<String, String>,
    #[serde(default)]
    cwd: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonExecResponse {
    pid: u32,
    exit_code: i32,
    stdout: String,
    stderr: String,
}

#[cfg(test)]
pub(super) async fn handle_json_exec_for_test(
    branch: &Arc<BranchHandle>,
    request: Request<Body>,
    explicit_user: Option<&str>,
) -> Response {
    handle_json_exec(branch, request, explicit_user).await
}

async fn handle_json_exec(
    branch: &Arc<BranchHandle>,
    request: Request<Body>,
    explicit_user: Option<&str>,
) -> Response {
    if !branch.is_active() {
        return inactive_response();
    }
    let bytes = match read_bounded_body(
        branch,
        request.into_body(),
        MAX_RPC_BODY,
        StatusCode::PAYLOAD_TOO_LARGE,
        "request body too large",
    )
    .await
    {
        Ok(b) => b,
        Err(resp) => return *resp,
    };
    let Ok(req) = serde_json::from_slice::<JsonExecRequest>(&bytes) else {
        return error_response(StatusCode::BAD_REQUEST, "invalid exec JSON", false);
    };
    let start_req = StartRequest {
        process: Some(ProcessConfig {
            cmd: req.cmd,
            args: req.args,
            envs: req.envs,
            cwd: req.cwd,
        }),
        pty: None,
        tag: None,
        stdin: Some(false),
    };
    run_unary_exec(branch, &start_req, explicit_user).await
}

async fn execute_json_start(
    branch: &Arc<BranchHandle>,
    bytes: &[u8],
    explicit_user: Option<&str>,
) -> Response {
    let Ok(start_req) = serde_json::from_slice::<StartRequest>(bytes) else {
        return error_response(StatusCode::BAD_REQUEST, "invalid Start JSON", false);
    };
    run_unary_exec(branch, &start_req, explicit_user).await
}

async fn read_bounded_pipe_opt<R: AsyncReadExt + Unpin>(
    pipe: Option<R>,
    max_bytes: usize,
) -> Result<Vec<u8>, ()> {
    let Some(mut pipe) = pipe else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        match pipe.read(&mut buf).await {
            Ok(0) | Err(_) => return Ok(out),
            Ok(n) => {
                if out.len().saturating_add(n) > max_bytes {
                    return Err(());
                }
                out.extend_from_slice(&buf[..n]);
            }
        }
    }
}

async fn run_unary_exec(
    branch: &Arc<BranchHandle>,
    start_req: &StartRequest,
    explicit_user: Option<&str>,
) -> Response {
    run_unary_exec_with_limits(
        branch,
        start_req,
        explicit_user,
        MAX_UNARY_EXEC_OUTPUT_BYTES,
        UNARY_EXEC_TIMEOUT,
    )
    .await
}

#[cfg(test)]
pub(super) async fn run_unary_exec_with_limits_for_test(
    branch: &Arc<BranchHandle>,
    start_req: &StartRequest,
    explicit_user: Option<&str>,
    max_output_bytes: usize,
    timeout: Duration,
) -> Response {
    run_unary_exec_with_limits(branch, start_req, explicit_user, max_output_bytes, timeout).await
}

async fn run_unary_exec_with_limits(
    branch: &Arc<BranchHandle>,
    start_req: &StartRequest,
    explicit_user: Option<&str>,
    max_output_bytes: usize,
    timeout: Duration,
) -> Response {
    let (cmd, active_meta) = match prepare_exec_command(branch, start_req, explicit_user) {
        Ok(pair) => pair,
        Err(resp) => return *resp,
    };
    let mut tracked = match spawn_tracked_command(branch, cmd, start_req.tag.clone(), active_meta) {
        Ok(t) => t,
        Err(resp) => return *resp,
    };
    let mut shutdown_rx = branch.subscribe_shutdown();
    if *shutdown_rx.borrow_and_update() || !branch.is_active() {
        terminate_and_reap_tracked(branch, &mut tracked).await;
        return inactive_response();
    }
    let cancel = Arc::clone(&tracked.cancel);
    let stdout = tracked.child.stdout.take();
    let stderr = tracked.child.stderr.take();
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);

    let (stdout_bytes, stderr_bytes) = tokio::select! {
        biased;
        _ = shutdown_rx.changed(), if !*shutdown_rx.borrow() => {
            terminate_and_reap_tracked(branch, &mut tracked).await;
            return error_response(StatusCode::UNAUTHORIZED, "branch inactive", true);
        }
        () = cancel.notified() => {
            terminate_and_reap_tracked(branch, &mut tracked).await;
            return error_response(StatusCode::UNAUTHORIZED, "branch inactive", true);
        }
        () = &mut deadline => {
            terminate_and_reap_tracked(branch, &mut tracked).await;
            return error_response(StatusCode::GATEWAY_TIMEOUT, "exec timed out", false);
        }
        (out_res, err_res) = async {
            tokio::join!(
                read_bounded_pipe_opt(stdout, max_output_bytes),
                read_bounded_pipe_opt(stderr, max_output_bytes),
            )
        } => {
            let (Ok(out), Ok(err)) = (out_res, err_res) else {
                terminate_and_reap_tracked(branch, &mut tracked).await;
                return error_response(StatusCode::PAYLOAD_TOO_LARGE, "exec output limit exceeded", false);
            };
            if out.len().saturating_add(err.len()) > max_output_bytes {
                terminate_and_reap_tracked(branch, &mut tracked).await;
                return error_response(StatusCode::PAYLOAD_TOO_LARGE, "exec output limit exceeded", false);
            }
            (out, err)
        }
    };

    let status = tokio::select! {
        biased;
        _ = shutdown_rx.changed(), if !*shutdown_rx.borrow() => {
            terminate_and_reap_tracked(branch, &mut tracked).await;
            return error_response(StatusCode::UNAUTHORIZED, "branch inactive", true);
        }
        () = cancel.notified() => {
            terminate_and_reap_tracked(branch, &mut tracked).await;
            return error_response(StatusCode::UNAUTHORIZED, "branch inactive", true);
        }
        () = &mut deadline => {
            terminate_and_reap_tracked(branch, &mut tracked).await;
            return error_response(StatusCode::GATEWAY_TIMEOUT, "exec timed out", false);
        }
        res = tracked.child.wait() => res,
    };
    untrack_pid(branch, tracked.pid);

    match status {
        Ok(status) => {
            let code = status.code().unwrap_or(-1);
            json_response(
                StatusCode::OK,
                &JsonExecResponse {
                    pid: tracked.pid,
                    exit_code: code,
                    stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
                    stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
                },
            )
        }
        Err(err) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("exec wait failed: {err}"),
            false,
        ),
    }
}

struct PreparedMeta {
    cmd: String,
    args: Vec<String>,
    cwd: Option<String>,
    envs: BTreeMap<String, String>,
}

const DEFAULT_GUEST_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

fn resolve_passwd_user(
    root: &ContainedRoot,
    username: &str,
) -> Result<(u32, u32, String), BranchPathError> {
    let (file, _) = root.open_file_read("/etc/passwd", None)?;
    let mut buf = Vec::new();
    let mut limited = file.take((MAX_PASSWD_BYTES as u64) + 1);
    limited
        .read_to_end(&mut buf)
        .map_err(|e| BranchPathError::Io(e.kind()))?;
    if buf.len() > MAX_PASSWD_BYTES {
        return Err(BranchPathError::ResourceExhausted);
    }
    let raw = String::from_utf8(buf).map_err(|_| BranchPathError::InvalidPath)?;
    for line in raw.lines() {
        let mut fields = line.split(':');
        let Some(name) = fields.next() else { continue };
        if name != username {
            continue;
        }
        let _pw = fields.next();
        let Some(uid_str) = fields.next() else {
            continue;
        };
        let Some(gid_str) = fields.next() else {
            continue;
        };
        let _gecos = fields.next();
        let home = fields.next().unwrap_or("/").to_owned();
        if let (Ok(uid), Ok(gid)) = (uid_str.parse::<u32>(), gid_str.parse::<u32>()) {
            return Ok((uid, gid, home));
        }
    }
    Err(BranchPathError::InvalidPath)
}

fn prepare_exec_command(
    branch: &BranchHandle,
    start_req: &StartRequest,
    explicit_user: Option<&str>,
) -> Result<(tokio::process::Command, PreparedMeta), Box<Response>> {
    if !branch.is_active() {
        return Err(Box::new(inactive_response()));
    }
    let proc_cfg = start_req.process.as_ref().ok_or_else(|| {
        Box::new(error_response(
            StatusCode::BAD_REQUEST,
            "missing process config",
            false,
        ))
    })?;
    if proc_cfg.cmd.is_empty() {
        return Err(Box::new(error_response(
            StatusCode::BAD_REQUEST,
            "empty process cmd",
            false,
        )));
    }

    let (default_user, default_workdir, mut envs) = branch
        .runtime
        .read()
        .map_err(|_| {
            Box::new(error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "runtime lock poisoned",
                false,
            ))
        })
        .map(|rt| {
            (
                rt.default_user.clone(),
                rt.default_workdir.clone(),
                rt.env_vars.clone(),
            )
        })?;
    let effective_user = explicit_user
        .filter(|u| !u.is_empty())
        .unwrap_or(default_user.as_str())
        .to_owned();

    let uid_gid = if effective_user == "root" {
        envs.entry("HOME".into()).or_insert_with(|| "/root".into());
        envs.entry("USER".into()).or_insert_with(|| "root".into());
        None
    } else {
        if branch.keeper_pid.is_none() || branch.keeper.is_none() {
            return Err(Box::new(error_response(
                StatusCode::FORBIDDEN,
                "non-root branch user requires namespace keeper",
                false,
            )));
        }
        let (uid, gid, home) =
            resolve_passwd_user(&branch.root, &effective_user).map_err(|_| {
                Box::new(error_response(
                    StatusCode::BAD_REQUEST,
                    "unknown branch user",
                    false,
                ))
            })?;
        envs.entry("HOME".into()).or_insert(home);
        envs.entry("USER".into())
            .or_insert_with(|| effective_user.clone());
        envs.entry("LOGNAME".into()).or_insert(effective_user);
        Some((uid, gid))
    };

    envs.entry("PATH".into())
        .or_insert_with(|| DEFAULT_GUEST_PATH.into());
    for (k, v) in &proc_cfg.envs {
        envs.insert(k.clone(), v.clone());
    }

    let spec = BranchExecSpec {
        cmd: proc_cfg.cmd.clone(),
        args: proc_cfg.args.clone(),
        envs: envs.clone(),
        cwd: proc_cfg.cwd.clone(),
        default_workdir,
        root_path: branch.root.path().to_path_buf(),
        keeper_pid: branch.keeper_pid,
        keeper: branch.keeper.clone(),
    };
    let command = build_branch_command_with_user(&spec, uid_gid)
        .map_err(|err| Box::new(map_branch_path_error(err)))?;
    Ok((
        command,
        PreparedMeta {
            cmd: proc_cfg.cmd.clone(),
            args: proc_cfg.args.clone(),
            cwd: proc_cfg.cwd.clone(),
            envs,
        },
    ))
}

#[cfg(test)]
pub(super) async fn handle_process_list_for_test(
    branch: &BranchHandle,
    request: Request<Body>,
) -> Response {
    handle_process_list(branch, request).await
}

async fn handle_process_list(branch: &BranchHandle, request: Request<Body>) -> Response {
    if !branch.is_active() {
        return inactive_response();
    }
    let bytes = match read_bounded_body(
        branch,
        request.into_body(),
        MAX_RPC_BODY,
        StatusCode::PAYLOAD_TOO_LARGE,
        "request body too large",
    )
    .await
    {
        Ok(b) => b,
        Err(resp) => return *resp,
    };
    if let Err(err) = decode_process_request("List", &bytes, MAX_RPC_BODY) {
        return error_response(StatusCode::BAD_REQUEST, err.code(), false);
    }

    let snapshot: Vec<ActiveCommand> = {
        let Ok(map) = branch.commands.lock() else {
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "lock poisoned", false);
        };
        if !branch.is_active() {
            return inactive_response();
        }
        map.values().cloned().collect()
    };
    let configs: Vec<ProcessConfig> = snapshot
        .iter()
        .map(|item| ProcessConfig {
            cmd: item.cmd.clone(),
            args: item.args.clone(),
            envs: item.envs.clone(),
            cwd: item.cwd.clone(),
        })
        .collect();
    let infos: Vec<ProcessInfo<'_>> = snapshot
        .iter()
        .zip(configs.iter())
        .map(|(item, cfg)| ProcessInfo {
            config: Some(cfg),
            pid: item.pid,
            tag: item.tag.as_deref(),
        })
        .collect();

    match encode_process_response(ProcessResponse::List(&infos), MAX_RPC_BODY) {
        Ok(encoded) => (
            StatusCode::OK,
            [("content-type", "application/json")],
            encoded,
        )
            .into_response(),
        Err(err) => error_response(StatusCode::INTERNAL_SERVER_ERROR, err.code(), false),
    }
}

#[cfg(test)]
pub(super) async fn handle_process_signal_for_test(
    branch: &BranchHandle,
    request: Request<Body>,
) -> Response {
    handle_process_signal(branch, request).await
}

async fn handle_process_signal(branch: &BranchHandle, request: Request<Body>) -> Response {
    if !branch.is_active() {
        return inactive_response();
    }
    let bytes = match read_bounded_body(
        branch,
        request.into_body(),
        MAX_RPC_BODY,
        StatusCode::PAYLOAD_TOO_LARGE,
        "request body too large",
    )
    .await
    {
        Ok(b) => b,
        Err(resp) => return *resp,
    };
    let (selector, signal) = match decode_process_request("SendSignal", &bytes, MAX_RPC_BODY) {
        Ok(ProcessRequest::SendSignal { process, signal }) => (process, signal),
        Ok(_) => return error_response(StatusCode::BAD_REQUEST, "unexpected request", false),
        Err(err) => return error_response(StatusCode::BAD_REQUEST, err.code(), false),
    };

    let (active, target) = {
        let Ok(map) = branch.commands.lock() else {
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "lock poisoned", false);
        };
        let active = branch.is_active();
        let target = match selector {
            Some(sandproof_guest_runtime::protocol::Selector::Pid(pid)) => map
                .get(&pid)
                .map(|e| (e.pid, Arc::clone(&e.pidfd), e.start_time_ticks)),
            Some(sandproof_guest_runtime::protocol::Selector::Tag(tag)) => map
                .values()
                .find(|entry| entry.tag.as_deref() == Some(tag.as_str()))
                .map(|e| (e.pid, Arc::clone(&e.pidfd), e.start_time_ticks)),
            _ => None,
        };
        (active, target)
    };
    if !permits_branch_signal(active, target.is_some()) {
        if !active {
            return error_response(StatusCode::UNAUTHORIZED, "branch inactive", true);
        }
        return error_response(StatusCode::NOT_FOUND, "process not found in branch", false);
    }
    let Some((pid, pidfd, start_time_ticks)) = target else {
        return error_response(StatusCode::NOT_FOUND, "process not found in branch", false);
    };
    if let Err(err) = signal_verified_process_group(pid, &pidfd, start_time_ticks, signal) {
        return map_branch_path_error(err);
    }
    match encode_process_response(ProcessResponse::Empty, MAX_RPC_BODY) {
        Ok(encoded) => (
            StatusCode::OK,
            [("content-type", "application/json")],
            encoded,
        )
            .into_response(),
        Err(err) => error_response(StatusCode::INTERNAL_SERVER_ERROR, err.code(), false),
    }
}

pub(super) fn map_branch_path_error(err: BranchPathError) -> Response {
    let (status, msg) = match err {
        BranchPathError::Traversal => (StatusCode::FORBIDDEN, "path escapes branch root"),
        BranchPathError::NotFound => (StatusCode::NOT_FOUND, "path not found"),
        BranchPathError::AlreadyExists => (StatusCode::CONFLICT, "path already exists"),
        BranchPathError::IsDirectory => (StatusCode::BAD_REQUEST, "path is a directory"),
        BranchPathError::NotDirectory => (StatusCode::BAD_REQUEST, "not a directory"),
        BranchPathError::PermissionDenied => (StatusCode::FORBIDDEN, "permission denied"),
        BranchPathError::ResourceExhausted => {
            (StatusCode::PAYLOAD_TOO_LARGE, "resource limit exceeded")
        }
        BranchPathError::InvalidPath
        | BranchPathError::InvalidRoot
        | BranchPathError::SymlinkLoop => (StatusCode::BAD_REQUEST, "invalid path"),
        BranchPathError::Io(_) => (StatusCode::INTERNAL_SERVER_ERROR, "filesystem I/O error"),
    };
    error_response(status, msg, false)
}

pub(super) fn json_response(status: StatusCode, value: &impl Serialize) -> Response {
    match serde_json::to_vec(value) {
        Ok(body) => (status, [("content-type", "application/json")], body).into_response(),
        Err(_) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "JSON encode failed",
            false,
        ),
    }
}

pub(super) fn error_response(status: StatusCode, message: &str, close: bool) -> Response {
    let body = serde_json::json!({
        "code": status.as_u16(),
        "message": message,
    });
    let mut resp = json_response(status, &body);
    if close {
        resp.headers_mut()
            .insert("connection", HeaderValue::from_static("close"));
    }
    resp
}
