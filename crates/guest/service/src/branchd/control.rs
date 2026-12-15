//! Length-prefixed JSON control channel over Unix socket (with optional
//! Firecracker vsock `CONNECT <port>\n` -> `OK <port>\n` handshake compatible
//! with `hot_fanout_wire`).

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Semaphore, watch};

use super::registry::{BranchRegistry, BranchSummary, RegisterBranchRequest};

const MAX_VSOCK_LINE: usize = 64;
const MAX_CONTROL_CONNECTIONS: usize = 16;
const CONTROL_IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Control operations accepted by `sandproof-branchd`.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ControlRequest {
    RegisterBranch(Box<RegisterBranchRequest>),
    UnregisterBranch { branch_id: String },
    ListBranches,
    Health,
}

/// Control reply returned as length-prefixed JSON.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<BranchSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branches: Option<Vec<BranchSummary>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_branches: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl ControlResponse {
    fn error(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(msg.into()),
            branch: None,
            branches: None,
            removed: None,
            active_branches: None,
            version: None,
        }
    }
}

/// Accept loop for the control Unix socket with `SO_PEERCRED` verification,
/// concurrency cap (16), and per-read/write timeouts (10s).
pub async fn serve_control_socket(
    listener: UnixListener,
    registry: Arc<BranchRegistry>,
    max_message_bytes: usize,
    expected_peer_uid: u32,
    mut shutdown: watch::Receiver<bool>,
) {
    let semaphore = Arc::new(Semaphore::new(MAX_CONTROL_CONNECTIONS));
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    break;
                };
                let Ok(cred) = stream.peer_cred() else {
                    continue;
                };
                if cred.uid() != expected_peer_uid {
                    continue;
                }
                let Ok(permit) = Arc::clone(&semaphore).try_acquire_owned() else {
                    continue;
                };
                let reg = Arc::clone(&registry);
                tokio::spawn(async move {
                    let _permit = permit;
                    let _ = handle_connection(stream, reg, max_message_bytes).await;
                });
            }
        }
    }
}

async fn read_exact_timed(stream: &mut UnixStream, buf: &mut [u8]) -> io::Result<()> {
    tokio::time::timeout(CONTROL_IO_TIMEOUT, stream.read_exact(buf))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "control read timed out"))?
        .map(|_| ())
}

async fn handle_connection(
    mut stream: UnixStream,
    registry: Arc<BranchRegistry>,
    max_message_bytes: usize,
) -> io::Result<()> {
    let mut first_four = [0u8; 4];
    let mut has_prefetched_len = false;

    match read_exact_timed(&mut stream, &mut first_four).await {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
        Err(err) => return Err(err),
    }

    if &first_four == b"CONN" {
        let port = read_vsock_connect_port(&mut stream).await?;
        let ack = format!("OK {port}\n");
        tokio::time::timeout(CONTROL_IO_TIMEOUT, async {
            stream.write_all(ack.as_bytes()).await?;
            stream.flush().await
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "control write timed out"))??;
    } else {
        has_prefetched_len = true;
    }

    loop {
        let len_bytes = if has_prefetched_len {
            has_prefetched_len = false;
            first_four
        } else {
            let mut buf = [0u8; 4];
            match read_exact_timed(&mut stream, &mut buf).await {
                Ok(()) => buf,
                Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                Err(err) => return Err(err),
            }
        };

        let len = u32::from_be_bytes(len_bytes) as usize;
        if len == 0 || len > max_message_bytes {
            let err_bytes = serde_json::to_vec(&ControlResponse::error("invalid frame size"))
                .map_err(io::Error::other)?;
            write_frame(&mut stream, &err_bytes).await?;
            return Ok(());
        }

        let mut payload = vec![0u8; len];
        read_exact_timed(&mut stream, &mut payload).await?;

        let response = dispatch_payload(&registry, &payload);
        let reply_bytes = serde_json::to_vec(&response).map_err(io::Error::other)?;
        write_frame(&mut stream, &reply_bytes).await?;
    }
}

async fn read_vsock_connect_port(stream: &mut UnixStream) -> io::Result<u32> {
    let mut rest = Vec::with_capacity(MAX_VSOCK_LINE);
    let mut byte = [0u8; 1];
    loop {
        read_exact_timed(stream, &mut byte).await?;
        if byte[0] == b'\n' {
            break;
        }
        if rest.len() >= MAX_VSOCK_LINE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "vsock CONNECT line too long",
            ));
        }
        rest.push(byte[0]);
    }
    let suffix = std::str::from_utf8(&rest)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-UTF8 CONNECT"))?;
    let port_str = suffix
        .strip_prefix("ECT ")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "malformed CONNECT"))?;
    let port: u32 = port_str
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid CONNECT port"))?;
    if port == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "zero CONNECT port",
        ));
    }
    Ok(port)
}

async fn write_frame(stream: &mut UnixStream, payload: &[u8]) -> io::Result<()> {
    let len = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame too large"))?;
    tokio::time::timeout(CONTROL_IO_TIMEOUT, async {
        stream.write_all(&len.to_be_bytes()).await?;
        stream.write_all(payload).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "control write timed out"))?
}

fn dispatch_payload(registry: &BranchRegistry, payload: &[u8]) -> ControlResponse {
    let Ok(request) = serde_json::from_slice::<ControlRequest>(payload) else {
        return ControlResponse::error("invalid control JSON request");
    };
    match request {
        ControlRequest::RegisterBranch(req) => match registry.register(*req) {
            Ok(branch) => ControlResponse {
                ok: true,
                error: None,
                branch: Some(branch),
                branches: None,
                removed: None,
                active_branches: None,
                version: None,
            },
            Err(err) => ControlResponse::error(err.to_string()),
        },
        ControlRequest::UnregisterBranch { branch_id } => match registry.unregister(&branch_id) {
            Ok(removed) => ControlResponse {
                ok: true,
                error: None,
                branch: None,
                branches: None,
                removed: Some(removed),
                active_branches: None,
                version: None,
            },
            Err(err) => ControlResponse::error(err.to_string()),
        },
        ControlRequest::ListBranches => {
            let branches = registry.list();
            let count = branches.len();
            ControlResponse {
                ok: true,
                error: None,
                branch: None,
                branches: Some(branches),
                removed: None,
                active_branches: Some(count),
                version: None,
            }
        }
        ControlRequest::Health => ControlResponse {
            ok: true,
            error: None,
            branch: None,
            branches: None,
            removed: None,
            active_branches: Some(registry.active_count()),
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        },
    }
}

/// Client helper for speaking length-prefixed JSON (or vsock-framed JSON) to
/// `sandproof-branchd` over its Unix control socket.
pub struct ControlClient {
    stream: UnixStream,
    max_message_bytes: usize,
}

impl ControlClient {
    /// Connect directly to the control Unix socket using length-prefixed JSON.
    ///
    /// # Errors
    /// Returns an I/O error if the socket connection fails.
    pub async fn connect(path: &Path) -> io::Result<Self> {
        let stream = UnixStream::connect(path).await?;
        Ok(Self {
            stream,
            max_message_bytes: 256 * 1024,
        })
    }

    /// Connect using Firecracker vsock `CONNECT <port>\n` -> `OK <port>\n`
    /// framing compatible with `hot_fanout_wire`.
    ///
    /// # Errors
    /// Returns an I/O error if connection or handshake fails.
    pub async fn connect_vsock_compat(path: &Path, port: u16) -> io::Result<Self> {
        let mut stream = UnixStream::connect(path).await?;
        let line = format!("CONNECT {port}\n");
        stream.write_all(line.as_bytes()).await?;
        stream.flush().await?;

        let mut ack = Vec::with_capacity(32);
        let mut byte = [0u8; 1];
        loop {
            stream.read_exact(&mut byte).await?;
            ack.push(byte[0]);
            if byte[0] == b'\n' || ack.len() >= 32 {
                break;
            }
        }
        let expected = format!("OK {port}\n");
        if ack != expected.as_bytes() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid vsock CONNECT acknowledgement",
            ));
        }
        Ok(Self {
            stream,
            max_message_bytes: 256 * 1024,
        })
    }

    /// Register a branch and return its summary (including bound port).
    ///
    /// # Errors
    /// Returns an I/O error if transport or daemon registration fails.
    pub async fn register_branch(
        &mut self,
        req: RegisterBranchRequest,
    ) -> io::Result<BranchSummary> {
        let resp = self
            .exchange_raw(
                &serde_json::to_vec(&serde_json::json!({
                    "op": "register_branch",
                    "branch_id": req.branch_id,
                    "port": req.port,
                    "bind_host": req.bind_host,
                    "root_path": req.root_path,
                    "keeper_pid": req.keeper_pid,
                    "cgroup_path": req.cgroup_path,
                    "auth_token": req.auth_token,
                    "default_user": req.default_user,
                    "default_workdir": req.default_workdir,
                    "env_vars": req.env_vars,
                }))
                .map_err(io::Error::other)?,
            )
            .await?;
        if !resp.ok {
            return Err(io::Error::other(
                resp.error
                    .unwrap_or_else(|| "register_branch failed".into()),
            ));
        }
        resp.branch
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing branch summary"))
    }

    /// Unregister an active branch immediately.
    ///
    /// # Errors
    /// Returns an I/O error if transport or daemon call fails.
    pub async fn unregister_branch(&mut self, branch_id: &str) -> io::Result<bool> {
        let resp = self
            .exchange_raw(
                &serde_json::to_vec(&serde_json::json!({
                    "op": "unregister_branch",
                    "branch_id": branch_id,
                }))
                .map_err(io::Error::other)?,
            )
            .await?;
        if !resp.ok {
            return Err(io::Error::other(
                resp.error
                    .unwrap_or_else(|| "unregister_branch failed".into()),
            ));
        }
        Ok(resp.removed.unwrap_or(false))
    }

    /// List currently active branches.
    ///
    /// # Errors
    /// Returns an I/O error if transport or daemon call fails.
    pub async fn list_branches(&mut self) -> io::Result<Vec<BranchSummary>> {
        let resp = self.exchange_raw(br#"{"op":"list_branches"}"#).await?;
        if !resp.ok {
            return Err(io::Error::other(
                resp.error.unwrap_or_else(|| "list_branches failed".into()),
            ));
        }
        Ok(resp.branches.unwrap_or_default())
    }

    /// Query control-plane health.
    ///
    /// # Errors
    /// Returns an I/O error if transport or daemon call fails.
    pub async fn health(&mut self) -> io::Result<ControlResponse> {
        self.exchange_raw(br#"{"op":"health"}"#).await
    }

    async fn exchange_raw(&mut self, request: &[u8]) -> io::Result<ControlResponse> {
        write_frame(&mut self.stream, request).await?;
        let mut len_buf = [0u8; 4];
        self.stream.read_exact(&mut len_buf).await?;
        let len = u32::from_be_bytes(len_buf) as usize;
        if len == 0 || len > self.max_message_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid control response length",
            ));
        }
        let mut buf = vec![0u8; len];
        self.stream.read_exact(&mut buf).await?;
        serde_json::from_slice(&buf).map_err(io::Error::other)
    }
}
