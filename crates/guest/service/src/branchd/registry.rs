//! Dynamic branch registry with constant-time token verification and
//! zero-cold-start per-branch HTTP/1 listener activation.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use axum::http::HeaderMap;
use sandproof_guest_runtime::branch_ns::{
    ContainedRoot, KeeperIdentity, proc_root_pid, signal_verified_process_group,
};
use sandproof_guest_runtime::file_mime::{Catalog, CatalogLimits};
use sandproof_guest_runtime::protocol::Signal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use zeroize::Zeroize;

use crate::listener;

use super::http_plane;

const MAX_TOKEN_BYTES: usize = 4096;
const MAX_LINUX_PID: u32 = 2_147_483_647;

/// Registration payload sent over the control channel to activate a branch.
#[derive(Clone, Deserialize)]
pub struct RegisterBranchRequest {
    pub branch_id: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub bind_host: Option<IpAddr>,
    pub root_path: PathBuf,
    #[serde(default)]
    pub keeper_pid: Option<u32>,
    /// Opaque caller-managed cgroup metadata retained for external reconciliation
    /// (child cgroup membership is inherited from the keeper process via `nsenter`,
    /// not moved by `branchd`).
    #[serde(default)]
    pub cgroup_path: Option<PathBuf>,
    pub auth_token: String,
    #[serde(default)]
    pub default_user: Option<String>,
    #[serde(default)]
    pub default_workdir: Option<String>,
    #[serde(default)]
    pub env_vars: Option<BTreeMap<String, String>>,
}

impl std::fmt::Debug for RegisterBranchRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisterBranchRequest")
            .field("branch_id", &self.branch_id)
            .field("port", &self.port)
            .field("root_path", &self.root_path)
            .field("keeper_pid", &self.keeper_pid)
            .finish_non_exhaustive()
    }
}

/// Public branch metadata returned on registration or listing (never exposes tokens).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchSummary {
    pub branch_id: String,
    pub port: u16,
    pub listen_addr: SocketAddr,
    pub root_path: PathBuf,
    pub keeper_pid: Option<u32>,
    /// Opaque caller-managed cgroup metadata retained for external reconciliation
    /// (child cgroup membership is inherited from the keeper process via `nsenter`,
    /// not moved by `branchd`).
    pub cgroup_path: Option<PathBuf>,
    pub active: bool,
}

/// Active process record scoped strictly to one branch.
#[derive(Clone, Debug)]
pub struct ActiveCommand {
    pub pid: u32,
    pub pgid: u32,
    pub pidfd: Arc<OwnedFd>,
    pub start_time_ticks: u64,
    pub cancel: Arc<Notify>,
    pub tag: Option<String>,
    pub cmd: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub envs: BTreeMap<String, String>,
}

/// Mutable branch runtime defaults (updatable via `/init`).
#[derive(Clone, Debug)]
pub struct BranchRuntimeConfig {
    pub default_user: String,
    pub default_workdir: Option<String>,
    pub env_vars: BTreeMap<String, String>,
}

/// Shared state for a single active branch.
pub struct BranchHandle {
    pub branch_id: String,
    pub port: u16,
    pub listen_addr: SocketAddr,
    pub root: ContainedRoot,
    pub keeper_pid: Option<u32>,
    pub keeper: Option<KeeperIdentity>,
    /// Opaque caller-managed cgroup metadata retained for external reconciliation
    /// (child cgroup membership is inherited from the keeper process via `nsenter`,
    /// not moved by `branchd`).
    pub cgroup_path: Option<PathBuf>,
    auth_token_sha512: [u8; 64],
    active: AtomicBool,
    shutdown_tx: watch::Sender<bool>,
    pub runtime: RwLock<BranchRuntimeConfig>,
    pub commands: Mutex<HashMap<u32, ActiveCommand>>,
    pub mime: Arc<Catalog>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HeaderTokenCount {
    Missing,
    SingleValid,
    DuplicateOrInvalid,
}

/// Pure printable-ASCII byte predicate (`33..=126`) for branch access tokens.
#[allow(clippy::manual_range_contains)]
pub(crate) fn valid_token_byte(byte: u8) -> bool {
    byte >= 33 && byte <= 126
}

/// Pure length guard for branch access tokens (`1..=MAX_TOKEN_BYTES`).
#[allow(clippy::manual_range_contains)]
pub(crate) fn valid_token_len(len: usize) -> bool {
    len >= 1 && len <= MAX_TOKEN_BYTES
}

/// Pure `branch_id` representation guard: non-empty, `<= 256` bytes, no NUL or `/`,
/// and not `.` or `..`.
#[allow(clippy::manual_range_contains)]
pub(crate) fn valid_branch_id_meta(
    len: usize,
    has_nul_or_slash: bool,
    is_dot_or_dotdot: bool,
) -> bool {
    len >= 1 && len <= 256 && !has_nul_or_slash && !is_dot_or_dotdot
}

/// Pure `keeper_pid` guard: rejects `Some(0)` and PIDs exceeding `i32::MAX` (`2_147_483_647`).
pub(crate) fn valid_keeper_pid(keeper_pid: Option<u32>) -> bool {
    match keeper_pid {
        None => true,
        Some(pid) => pid != 0 && pid <= MAX_LINUX_PID,
    }
}

/// Pure header auth guard: requires exactly one valid UTF-8 `X-Access-Token` header,
/// valid token syntax, and constant-time SHA-512 digest match.
pub(crate) fn permits_header_auth(
    count: HeaderTokenCount,
    token_syntax_ok: bool,
    digest_matched: bool,
) -> bool {
    match count {
        HeaderTokenCount::SingleValid => token_syntax_ok && digest_matched,
        HeaderTokenCount::Missing | HeaderTokenCount::DuplicateOrInvalid => false,
    }
}

impl BranchHandle {
    /// Subscribe to branch revocation/shutdown notifications.
    #[must_use]
    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    /// Immediately mark this branch inactive, notify all streaming connections to
    /// abort, and SIGKILL all tracked command process groups.
    pub fn revoke_and_kill_all(&self) {
        self.active.store(false, Ordering::Release);
        let _ = self.shutdown_tx.send(true);
        let tracked: Vec<ActiveCommand> = if let Ok(map) = self.commands.lock() {
            map.values().cloned().collect()
        } else {
            Vec::new()
        };
        for cmd in tracked {
            cmd.cancel.notify_waiters();
            let _ = signal_verified_process_group(
                cmd.pid,
                &cmd.pidfd,
                cmd.start_time_ticks,
                Signal::Kill,
            );
        }
    }

    /// Returns `true` only while this branch has not been unregistered.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    fn raw_token_syntax_ok(token: &str) -> bool {
        valid_token_len(token.len()) && token.bytes().all(valid_token_byte)
    }

    fn raw_token_digest_matches(&self, token: &str) -> bool {
        let mut digest: [u8; 64] = Sha512::digest(token.as_bytes()).into();
        let matched = bool::from(self.auth_token_sha512.ct_eq(&digest));
        digest.zeroize();
        matched
    }

    /// Constant-time verification of `X-Access-Token` header against the
    /// branch's SHA-512 token digest using `subtle::ConstantTimeEq`.
    #[must_use]
    pub fn verify_headers(&self, headers: &HeaderMap) -> bool {
        let mut values = headers.get_all("x-access-token").iter();
        let (count, token_opt) = match (values.next(), values.next()) {
            (None, _) => (HeaderTokenCount::Missing, None),
            (Some(_), Some(_)) => (HeaderTokenCount::DuplicateOrInvalid, None),
            (Some(first), None) => match first.to_str() {
                Ok(s) => (HeaderTokenCount::SingleValid, Some(s)),
                Err(_) => (HeaderTokenCount::DuplicateOrInvalid, None),
            },
        };
        let syntax_ok = token_opt.is_some_and(Self::raw_token_syntax_ok);
        let matched = token_opt
            .filter(|_| syntax_ok)
            .is_some_and(|token| self.raw_token_digest_matches(token));
        permits_header_auth(count, syntax_ok, matched)
    }

    /// Constant-time verification of a raw token string against the branch's
    /// SHA-512 token digest.
    #[must_use]
    pub fn verify_raw_token(&self, token: &str) -> bool {
        let syntax_ok = Self::raw_token_syntax_ok(token);
        let matched = syntax_ok && self.raw_token_digest_matches(token);
        permits_header_auth(HeaderTokenCount::SingleValid, syntax_ok, matched)
    }

    #[must_use]
    pub fn summary(&self) -> BranchSummary {
        BranchSummary {
            branch_id: self.branch_id.clone(),
            port: self.port,
            listen_addr: self.listen_addr,
            root_path: self.root.path().to_path_buf(),
            keeper_pid: self.keeper_pid,
            cgroup_path: self.cgroup_path.clone(),
            active: self.is_active(),
        }
    }
}

struct RegisteredBranch {
    handle: Arc<BranchHandle>,
    shutdown_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
}

/// Errors produced by branch registration or revocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistryError {
    InvalidArgument(String),
    AlreadyExists(String),
    InvalidRoot(String),
    BindFailed(String),
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidArgument(msg)
            | Self::AlreadyExists(msg)
            | Self::InvalidRoot(msg)
            | Self::BindFailed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for RegistryError {}

/// Thread-safe dynamic registry of active branches inside this VM.
pub struct BranchRegistry {
    branches: RwLock<HashMap<String, RegisteredBranch>>,
    default_bind_host: IpAddr,
    listener_limits: listener::Limits,
    require_keeper_pid: bool,
    mime: Arc<Catalog>,
}

impl BranchRegistry {
    /// Create an empty branch registry with strict production policy
    /// (loopback bind only, `keeper_pid` required).
    ///
    /// # Errors
    /// Returns an I/O error if `default_bind_host` is non-loopback or MIME catalog
    /// initialization fails.
    pub fn new(default_bind_host: IpAddr, listener_limits: listener::Limits) -> io::Result<Self> {
        Self::new_with_policy(default_bind_host, listener_limits, true)
    }

    /// Create an empty branch registry with explicit `keeper_pid` requirement policy.
    ///
    /// # Errors
    /// Returns an I/O error if `default_bind_host` is non-loopback or MIME catalog
    /// initialization fails.
    pub fn new_with_policy(
        default_bind_host: IpAddr,
        listener_limits: listener::Limits,
        require_keeper_pid: bool,
    ) -> io::Result<Self> {
        if !default_bind_host.is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "non-loopback default_bind_host is forbidden",
            ));
        }
        let mime = Catalog::from_sources(
            [None; 2],
            [None; 4],
            CatalogLimits {
                input_bytes: 256 * 1024,
                line_bytes: 4096,
                entries: 512,
                retained_bytes: 64 * 1024,
                value_bytes: 256,
            },
        )
        .map_err(|_| io::Error::other("MIME catalog initialization failed"))?;

        Ok(Self {
            branches: RwLock::new(HashMap::new()),
            default_bind_host,
            listener_limits,
            require_keeper_pid,
            mime: Arc::new(mime),
        })
    }

    /// Dynamically register a branch, bind its HTTP/1 listener, and start
    /// serving immediately with zero cold-start process fork.
    ///
    /// # Errors
    /// Rejects invalid IDs, empty/invalid tokens, duplicate branch IDs,
    /// missing `keeper_pid` (when required), non-loopback `bind_host`,
    /// invalid `root_path` directories, dead keeper PIDs, or TCP bind failures.
    pub fn register(&self, mut req: RegisterBranchRequest) -> Result<BranchSummary, RegistryError> {
        validate_register_request(&mut req)?;
        if self.require_keeper_pid && req.keeper_pid.is_none() {
            req.auth_token.zeroize();
            return Err(RegistryError::InvalidArgument(
                "keeper_pid is required in production mode".into(),
            ));
        }
        let bind_host = req.bind_host.unwrap_or(self.default_bind_host);
        if !bind_host.is_loopback() {
            req.auth_token.zeroize();
            return Err(RegistryError::InvalidArgument(
                "non-loopback bind_host is forbidden".into(),
            ));
        }
        {
            let guard = self
                .branches
                .read()
                .map_err(|_| RegistryError::InvalidArgument("registry lock poisoned".into()))?;
            if guard.contains_key(&req.branch_id) {
                req.auth_token.zeroize();
                return Err(RegistryError::AlreadyExists(format!(
                    "branch {} already registered",
                    req.branch_id
                )));
            }
        }

        let (keeper, root) = open_branch_resources(&mut req)?;
        let token_sha512: [u8; 64] = Sha512::digest(req.auth_token.as_bytes()).into();
        req.auth_token.zeroize();

        let (tcp_listener, listen_addr) = bind_branch_listener(bind_host, req.port)?;
        let transport = listener::Listener::new(self.listener_limits)
            .map_err(|_| RegistryError::InvalidArgument("invalid listener limits".into()))?;

        let mut env_vars = req.env_vars.unwrap_or_default();
        env_vars
            .entry("E2B_SANDBOX_ID".into())
            .or_insert_with(|| req.branch_id.clone());

        let (handle_shutdown_tx, _) = watch::channel(false);
        let handle = Arc::new(BranchHandle {
            branch_id: req.branch_id.clone(),
            port: listen_addr.port(),
            listen_addr,
            root,
            keeper_pid: req.keeper_pid,
            keeper,
            cgroup_path: req.cgroup_path,
            auth_token_sha512: token_sha512,
            active: AtomicBool::new(true),
            shutdown_tx: handle_shutdown_tx,
            runtime: RwLock::new(BranchRuntimeConfig {
                default_user: req.default_user.unwrap_or_else(|| "root".into()),
                default_workdir: req.default_workdir,
                env_vars,
            }),
            commands: Mutex::new(HashMap::new()),
            mime: Arc::clone(&self.mime),
        });

        let (shutdown_tx, task) =
            spawn_branch_listener(transport, tcp_listener, Arc::clone(&handle));

        let summary = handle.summary();
        {
            let mut guard = self
                .branches
                .write()
                .map_err(|_| RegistryError::InvalidArgument("registry lock poisoned".into()))?;
            if guard.contains_key(&req.branch_id) {
                handle.revoke_and_kill_all();
                let _ = shutdown_tx.send(true);
                task.abort();
                return Err(RegistryError::AlreadyExists(format!(
                    "branch {} already registered",
                    req.branch_id
                )));
            }
            guard.insert(
                req.branch_id,
                RegisteredBranch {
                    handle,
                    shutdown_tx,
                    task,
                },
            );
        }

        Ok(summary)
    }

    /// Immediately revoke a branch's token, abort all active streams, SIGKILL
    /// all tracked commands, close its TCP listener, and remove it from the registry.
    ///
    /// # Errors
    /// Returns an error only if the registry lock is poisoned.
    pub fn unregister(&self, branch_id: &str) -> Result<bool, RegistryError> {
        let removed = {
            let mut guard = self
                .branches
                .write()
                .map_err(|_| RegistryError::InvalidArgument("registry lock poisoned".into()))?;
            guard.remove(branch_id)
        };
        let Some(entry) = removed else {
            return Ok(false);
        };
        entry.handle.revoke_and_kill_all();
        let _ = entry.shutdown_tx.send(true);
        // Let the spawned `Listener::serve` drop its TcpListener and finish
        // draining; dropping `JoinHandle` detaches cleanly.
        drop(entry.task);
        Ok(true)
    }

    /// Snapshot all currently registered branches.
    #[must_use]
    pub fn list(&self) -> Vec<BranchSummary> {
        let Ok(guard) = self.branches.read() else {
            return Vec::new();
        };
        guard.values().map(|b| b.handle.summary()).collect()
    }

    /// Current number of active branches.
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.branches.read().map_or(0, |guard| guard.len())
    }

    #[cfg(test)]
    pub(super) fn get_handle_for_test(&self, branch_id: &str) -> Option<Arc<BranchHandle>> {
        self.branches
            .read()
            .ok()
            .and_then(|guard| guard.get(branch_id).map(|b| Arc::clone(&b.handle)))
    }

    /// Stop all active branches during daemon shutdown.
    pub fn shutdown_all(&self) {
        let drained: Vec<RegisteredBranch> = if let Ok(mut guard) = self.branches.write() {
            guard.drain().map(|(_, v)| v).collect()
        } else {
            Vec::new()
        };
        for entry in drained {
            entry.handle.revoke_and_kill_all();
            let _ = entry.shutdown_tx.send(true);
            entry.task.abort();
        }
    }
}

pub(super) fn validate_proc_root_binding(
    root_path: &std::path::Path,
    keeper_pid: Option<u32>,
) -> Result<(), RegistryError> {
    if let Some(proc_pid) = proc_root_pid(root_path)
        && keeper_pid != Some(proc_pid)
    {
        return Err(RegistryError::InvalidRoot(
            "proc root_path pid must match keeper_pid".into(),
        ));
    }
    Ok(())
}

fn open_branch_resources(
    req: &mut RegisterBranchRequest,
) -> Result<(Option<KeeperIdentity>, ContainedRoot), RegistryError> {
    if let Err(err) = validate_proc_root_binding(&req.root_path, req.keeper_pid) {
        req.auth_token.zeroize();
        return Err(err);
    }
    let keeper = match req.keeper_pid {
        Some(pid) => match KeeperIdentity::pin(pid) {
            Ok(id) => Some(id),
            Err(err) => {
                req.auth_token.zeroize();
                return Err(RegistryError::InvalidRoot(format!(
                    "invalid keeper_pid: {err}"
                )));
            }
        },
        None => None,
    };
    let root = match ContainedRoot::open(&req.root_path) {
        Ok(r) => r,
        Err(err) => {
            req.auth_token.zeroize();
            return Err(RegistryError::InvalidRoot(format!(
                "invalid root_path: {err}"
            )));
        }
    };
    Ok((keeper, root))
}

fn validate_register_request(req: &mut RegisterBranchRequest) -> Result<(), RegistryError> {
    if !valid_branch_id_meta(
        req.branch_id.len(),
        req.branch_id.contains(['\0', '/']),
        req.branch_id == "." || req.branch_id == "..",
    ) {
        req.auth_token.zeroize();
        return Err(RegistryError::InvalidArgument("invalid branch_id".into()));
    }
    if !valid_token_len(req.auth_token.len()) || !req.auth_token.bytes().all(valid_token_byte) {
        req.auth_token.zeroize();
        return Err(RegistryError::InvalidArgument("invalid auth_token".into()));
    }
    if !valid_keeper_pid(req.keeper_pid) {
        req.auth_token.zeroize();
        return Err(RegistryError::InvalidArgument("invalid keeper_pid".into()));
    }
    Ok(())
}

fn bind_branch_listener(
    bind_host: IpAddr,
    port: u16,
) -> Result<(TcpListener, SocketAddr), RegistryError> {
    let std_listener = std::net::TcpListener::bind(SocketAddr::new(bind_host, port))
        .map_err(|err| RegistryError::BindFailed(format!("tcp bind failed: {err}")))?;
    std_listener
        .set_nonblocking(true)
        .map_err(|err| RegistryError::BindFailed(format!("set_nonblocking failed: {err}")))?;
    let listen_addr = std_listener
        .local_addr()
        .map_err(|err| RegistryError::BindFailed(format!("local_addr failed: {err}")))?;
    let tcp_listener = TcpListener::from_std(std_listener)
        .map_err(|err| RegistryError::BindFailed(format!("tokio listener failed: {err}")))?;
    Ok((tcp_listener, listen_addr))
}

fn spawn_branch_listener(
    transport: listener::Listener,
    tcp_listener: TcpListener,
    serve_handle: Arc<BranchHandle>,
) -> (watch::Sender<bool>, JoinHandle<()>) {
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        let shutdown_fut = async move {
            while !*shutdown_rx.borrow_and_update() {
                if shutdown_rx.changed().await.is_err() {
                    break;
                }
            }
        };
        let _ = transport
            .serve(
                tcp_listener,
                move |request| {
                    let branch = Arc::clone(&serve_handle);
                    async move {
                        Ok::<_, std::convert::Infallible>(http_plane::handle(branch, request).await)
                    }
                },
                shutdown_fut,
            )
            .await;
    });
    (shutdown_tx, task)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use sandproof_guest_runtime::branch_ns::ContainedRoot;

    fn test_handle(token: &str) -> (tempfile::TempDir, BranchHandle) {
        let dir = tempfile::tempdir().unwrap();
        let root = ContainedRoot::open(dir.path()).unwrap();
        let digest: [u8; 64] = Sha512::digest(token.as_bytes()).into();
        let (shutdown_tx, _rx) = watch::channel(false);
        let handle = BranchHandle {
            branch_id: "b1".into(),
            port: 0,
            listen_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            root,
            keeper_pid: None,
            keeper: None,
            cgroup_path: None,
            auth_token_sha512: digest,
            active: AtomicBool::new(true),
            shutdown_tx,
            runtime: RwLock::new(BranchRuntimeConfig {
                default_user: "root".into(),
                default_workdir: None,
                env_vars: BTreeMap::new(),
            }),
            commands: Mutex::new(HashMap::new()),
            mime: Arc::new(
                Catalog::from_sources(
                    [None, None],
                    [None, None, None, None],
                    CatalogLimits {
                        input_bytes: 65536,
                        line_bytes: 1024,
                        entries: 1024,
                        retained_bytes: 65536,
                        value_bytes: 256,
                    },
                )
                .unwrap(),
            ),
        };
        (dir, handle)
    }

    #[test]
    fn verify_headers_and_raw_token_gate_all_reject_modes() {
        let (_dir, handle) = test_handle("valid-token-123");
        assert!(handle.verify_raw_token("valid-token-123"));
        assert!(!handle.verify_raw_token(""));
        assert!(!handle.verify_raw_token("bad token with space"));
        assert!(!handle.verify_raw_token("wrong-token-123"));

        let empty = HeaderMap::new();
        assert!(!handle.verify_headers(&empty));

        let mut single = HeaderMap::new();
        single.insert(
            "x-access-token",
            HeaderValue::from_static("valid-token-123"),
        );
        assert!(handle.verify_headers(&single));

        let mut dup = HeaderMap::new();
        dup.append(
            "x-access-token",
            HeaderValue::from_static("valid-token-123"),
        );
        dup.append(
            "x-access-token",
            HeaderValue::from_static("valid-token-123"),
        );
        assert!(!handle.verify_headers(&dup));

        let mut non_utf8 = HeaderMap::new();
        non_utf8.insert(
            "x-access-token",
            HeaderValue::from_bytes(b"\xff\xfe").unwrap(),
        );
        assert!(!handle.verify_headers(&non_utf8));

        let mut bad_syntax = HeaderMap::new();
        bad_syntax.insert("x-access-token", HeaderValue::from_static("has space"));
        assert!(!handle.verify_headers(&bad_syntax));
    }
}
