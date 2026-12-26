//! One explicit guest HTTP assembly. Existing command/file admission, error
//! observations and responsibility remain in their original handlers. This does
//! not provision PID state, bind an address or install/enable a daemon.
use crate::{
    AccountSource, MetadataSource, Session, command_http, file_http, file_rpc_http,
    initialization_routes, listener,
    promote_apply::{
        ApplyDiffRequest, PromoteApplyError, apply_verified_manifest_to_contained_root,
        json_error_response, json_ok_response,
    },
};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
    response::Response,
};
use sandproof_guest_runtime::{branch_ns::ContainedRoot, file_download::date::LocalZone};
use sandproof_protocol::lifecycle::PROMOTE_BODY_BYTES;
use std::{error::Error as _, fmt, future::Future, io, sync::Arc};
use tokio::net::TcpListener;
use tower::ServiceExt;

/// All settings, pools, account sources and VM/PID resources are constructed by
/// the trusted caller. Reusing this assembly preserves the command ID sequence.
pub struct Components<M, S, Z> {
    pub commands: command_http::CommandHttp<M, S>,
    pub files: file_http::FileHttp<M, S, Z>,
    pub filesystem: file_rpc_http::FileRpcHttp<M, S>,
}
pub struct GuestHttp<M, S, Z> {
    inner: Arc<Inner<M, S, Z>>,
}
struct Inner<M, S, Z> {
    session: Session<M>,
    initialization: Router,
    components: Components<M, S, Z>,
}
impl<M, S, Z> Clone for GuestHttp<M, S, Z> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionMismatch;

/// Original typed failures remain owned until the listener finishes rejecting
/// the connection. No arbitrary contents or request paths enter Debug/logs.
pub enum Failure {
    Route,
    Command(Box<command_http::Failure>),
    Files(Box<file_http::Failure>),
    Filesystem(Box<file_rpc_http::Failure>),
}
impl fmt::Debug for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestHttpFailure").finish_non_exhaustive()
    }
}

impl<M: MetadataSource, S: AccountSource, Z: LocalZone + Send + Sync + 'static> GuestHttp<M, S, Z> {
    /// # Errors
    /// Rejects handlers using a different authorization state, even when their
    /// metadata and current token happen to match. No request/effect is started.
    pub fn new(
        session: Session<M>,
        components: Components<M, S, Z>,
    ) -> Result<Self, SessionMismatch> {
        if !components.commands.shares_session(&session)
            || !components.files.shares_session(&session)
            || !components.filesystem.shares_session(&session)
        {
            return Err(SessionMismatch);
        }
        Ok(Self {
            inner: Arc::new(Inner {
                session: session.clone(),
                initialization: initialization_routes(session),
                components,
            }),
        })
    }

    /// Dispatch once without reading, copying or normalizing the request body.
    /// The caller must bound connections/headers before invoking this method;
    /// each selected handler retains its own original admission and deadline.
    /// # Errors
    /// Unknown paths and unchanged component failures. There is deliberately no
    /// invented catch-all HTTP status; serve closes failed connections safely.
    pub async fn handle(&self, request: Request<Body>) -> Result<Response, Failure> {
        let components = &self.inner.components;
        match request.uri().path() {
            "/health" | "/init" => match self.inner.initialization.clone().oneshot(request).await {
                Ok(response) => Ok(response),
                Err(never) => match never {},
            },
            "/files" => components
                .files
                .handle(request)
                .await
                .map_err(|e| Failure::Files(Box::new(e))),
            path if path.starts_with("/process.Process/") => components
                .commands
                .handle(request)
                .await
                .map_err(|e| Failure::Command(Box::new(e))),
            path if path.starts_with("/filesystem.Filesystem/") => components
                .filesystem
                .handle(request)
                .await
                .map_err(|e| Failure::Filesystem(Box::new(e))),
            "/promote/apply-diff" => {
                Ok(handle_apply_diff_inner(&self.inner.session, request, None).await)
            }
            _ => Err(Failure::Route),
        }
    }

    /// Use the existing bounded HTTP/1 listener on a caller-bound private guest
    /// socket. Shutdown stops admission and drains transports under their old
    /// deadlines; it neither replays effects nor proves commands/files stopped.
    /// # Errors
    /// Listener acceptance failure; original handler failures stay connection
    /// local and are counted in the returned transport report.
    pub async fn serve(
        self,
        transport: listener::Listener,
        socket: TcpListener,
        shutdown: impl Future<Output = ()>,
    ) -> io::Result<listener::Report> {
        transport
            .serve(
                socket,
                move |request| {
                    let http = self.clone();
                    async move { http.handle(request).await }
                },
                shutdown,
            )
            .await
    }
}

async fn handle_apply_diff_inner<M: MetadataSource>(
    session: &Session<M>,
    request: Request<Body>,
    root_override: Option<ContainedRoot>,
) -> Response {
    let Ok(_permit) = session.authorize_headers(request.headers()).await else {
        return json_error_response(StatusCode::UNAUTHORIZED, "unauthorized", false);
    };
    if *request.method() != Method::POST {
        return json_error_response(StatusCode::METHOD_NOT_ALLOWED, "method not allowed", false);
    }
    let bytes = match to_bytes(request.into_body(), PROMOTE_BODY_BYTES).await {
        Ok(b) => b,
        Err(err) => {
            if err
                .source()
                .is_some_and(<dyn std::error::Error>::is::<http_body_util::LengthLimitError>)
            {
                return json_error_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "apply-diff body too large",
                    false,
                );
            }
            return json_error_response(StatusCode::BAD_REQUEST, "invalid apply-diff body", false);
        }
    };
    let Ok(req) = serde_json::from_slice::<ApplyDiffRequest>(&bytes) else {
        return json_error_response(StatusCode::BAD_REQUEST, "invalid apply-diff JSON", false);
    };
    let res = tokio::task::spawn_blocking(move || {
        let root = match root_override {
            Some(r) => r,
            None => {
                ContainedRoot::open_vm_root_for_promote().map_err(PromoteApplyError::from_branch)?
            }
        };
        apply_verified_manifest_to_contained_root(&root, &req, || true)
    })
    .await;

    match res {
        Ok(Ok(resp)) => json_ok_response(StatusCode::OK, &resp),
        Ok(Err(err)) => err.into_response(),
        Err(_) => json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "apply-diff worker panicked",
            false,
        ),
    }
}

#[cfg(test)]
pub(crate) async fn handle_apply_diff_with_root<M: MetadataSource>(
    session: &Session<M>,
    request: Request<Body>,
    root: ContainedRoot,
) -> Response {
    handle_apply_diff_inner(session, request, Some(root)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InitLimits, Metadata, ServiceError};
    use sandproof_protocol::lifecycle::{
        ContentDigest, PROMOTE_DIFF_FORMAT_VERSION, PromoteDiffManifest, PromoteDiffOp,
    };
    use sha2::{Digest as _, Sha256, Sha512};
    use std::os::unix::fs::PermissionsExt as _;
    use std::time::Duration;

    struct StaticMeta;

    impl MetadataSource for StaticMeta {
        async fn fetch(&self) -> Result<Metadata, ServiceError> {
            Ok(Metadata {
                instance_id: "vm-1".into(),
                template_id: "tpl-1".into(),
                access_token_sha512: Sha512::digest(b"guest-secret").into(),
            })
        }
    }

    async fn initialized_session() -> Session<StaticMeta> {
        let session = Session::new(
            StaticMeta,
            InitLimits {
                body_bytes: 4096,
                token_bytes: 128,
                state_bytes: 1024,
                env_entries: 16,
                in_flight: 1,
                timeout: Duration::from_secs(5),
            },
        )
        .unwrap();
        session
            .initialize(br#"{"accessToken":"guest-secret"}"#)
            .await
            .unwrap();
        session
    }

    fn signed_apply_body(ops: Vec<PromoteDiffOp>) -> Vec<u8> {
        let manifest = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops,
        };
        let digest = ContentDigest::from_sha256(Sha256::digest(manifest.canonical_bytes()).into());
        let diff_bytes = manifest.payload_bytes().unwrap();
        serde_json::to_vec(&ApplyDiffRequest {
            diff_digest: digest,
            diff_bytes,
            manifest,
        })
        .unwrap()
    }

    #[tokio::test]
    async fn apply_diff_rejects_bad_auth_and_non_post() {
        let tmp = tempfile::tempdir().unwrap();
        let root_dir = tmp.path().join("vm_root");
        std::fs::create_dir_all(&root_dir).unwrap();
        let root = ContainedRoot::open(&root_dir).unwrap();
        let session = initialized_session().await;
        let ok_body = signed_apply_body(vec![PromoteDiffOp::CreateDir {
            path: "app".to_owned(),
            mode: 0o750,
        }]);

        let no_tok = Request::post("/promote/apply-diff")
            .body(Body::from(ok_body.clone()))
            .unwrap();
        assert_eq!(
            handle_apply_diff_with_root(&session, no_tok, root.clone())
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );

        let bad_tok = Request::post("/promote/apply-diff")
            .header("x-access-token", "wrong-token")
            .body(Body::from(ok_body.clone()))
            .unwrap();
        assert_eq!(
            handle_apply_diff_with_root(&session, bad_tok, root.clone())
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );

        let dup_tok = Request::post("/promote/apply-diff")
            .header("x-access-token", "guest-secret")
            .header("x-access-token", "guest-secret")
            .body(Body::from(ok_body))
            .unwrap();
        assert_eq!(
            handle_apply_diff_with_root(&session, dup_tok, root.clone())
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );

        let get_req = Request::get("/promote/apply-diff")
            .header("x-access-token", "guest-secret")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            handle_apply_diff_with_root(&session, get_req, root)
                .await
                .status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
    }

    #[tokio::test]
    async fn apply_diff_happy_path_preserves_modes_and_deletes() {
        let tmp = tempfile::tempdir().unwrap();
        let root_dir = tmp.path().join("vm_root");
        std::fs::create_dir_all(root_dir.join("stale")).unwrap();
        std::fs::write(root_dir.join("stale/old.txt"), b"old").unwrap();

        let root = ContainedRoot::open(&root_dir).unwrap();
        let session = initialized_session().await;
        let ok_body = signed_apply_body(vec![
            PromoteDiffOp::CreateDir {
                path: "app/sub".to_owned(),
                mode: 0o750,
            },
            PromoteDiffOp::UpsertFile {
                path: "app/sub/data.txt".to_owned(),
                mode: 0o640,
                sha256: Sha256::digest(b"hello vm").into(),
                bytes: b"hello vm".to_vec(),
            },
            PromoteDiffOp::DeletePath {
                path: "stale".to_owned(),
            },
        ]);

        let valid_req = Request::post("/promote/apply-diff")
            .header("x-access-token", "guest-secret")
            .body(Body::from(ok_body))
            .unwrap();
        let resp = handle_apply_diff_with_root(&session, valid_req, root).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(!root_dir.join("stale").exists());
        assert_eq!(
            std::fs::metadata(root_dir.join("app/sub"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o750
        );
        assert_eq!(
            std::fs::metadata(root_dir.join("app/sub/data.txt"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o640
        );
        assert_eq!(
            std::fs::read(root_dir.join("app/sub/data.txt")).unwrap(),
            b"hello vm"
        );
    }

    #[tokio::test]
    async fn apply_diff_rejects_syncjack_vectors() {
        let tmp = tempfile::tempdir().unwrap();
        let root_dir = tmp.path().join("vm_root");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&root_dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), b"keep").unwrap();
        std::os::unix::fs::symlink(&outside, root_dir.join("escape")).unwrap();
        std::fs::hard_link(outside.join("secret.txt"), root_dir.join("hard.txt")).unwrap();
        let fifo_status = std::process::Command::new("mkfifo")
            .arg(root_dir.join("trap.fifo"))
            .status()
            .unwrap();
        assert!(fifo_status.success());

        let root = ContainedRoot::open(&root_dir).unwrap();
        let session = initialized_session().await;

        let sym_req = Request::post("/promote/apply-diff")
            .header("x-access-token", "guest-secret")
            .body(Body::from(signed_apply_body(vec![
                PromoteDiffOp::UpsertFile {
                    path: "escape/secret.txt".to_owned(),
                    mode: 0o644,
                    sha256: Sha256::digest(b"pwn").into(),
                    bytes: b"pwn".to_vec(),
                },
            ])))
            .unwrap();
        assert_eq!(
            handle_apply_diff_with_root(&session, sym_req, root.clone())
                .await
                .status(),
            StatusCode::FORBIDDEN
        );

        let hard_req = Request::post("/promote/apply-diff")
            .header("x-access-token", "guest-secret")
            .body(Body::from(signed_apply_body(vec![
                PromoteDiffOp::UpsertFile {
                    path: "hard.txt".to_owned(),
                    mode: 0o644,
                    sha256: Sha256::digest(b"pwn").into(),
                    bytes: b"pwn".to_vec(),
                },
            ])))
            .unwrap();
        assert_eq!(
            handle_apply_diff_with_root(&session, hard_req, root.clone())
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(std::fs::read(outside.join("secret.txt")).unwrap(), b"keep");

        let fifo_req = Request::post("/promote/apply-diff")
            .header("x-access-token", "guest-secret")
            .body(Body::from(signed_apply_body(vec![
                PromoteDiffOp::DeletePath {
                    path: "trap.fifo".to_owned(),
                },
            ])))
            .unwrap();
        assert_eq!(
            handle_apply_diff_with_root(&session, fifo_req, root)
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
}
