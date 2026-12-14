//! Shared single-instance guest branch multiplexer (`sandproof-branchd`).
//!
//! Replaces per-branch Go `envd` + Python helper stacks with one lightweight
//! Rust daemon serving 50–100+ branches inside a single Guest `MicroVM` at `< 15 MiB`
//! total RSS and `< 2 ms` branch activation latency.

use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UnixListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::listener;

pub mod control;
pub mod http_plane;
pub mod registry;

#[cfg(test)]
mod tests;

pub use registry::{
    BranchHandle, BranchRegistry, BranchSummary, RegisterBranchRequest, RegistryError,
};

/// Configuration for the shared `sandproof-branchd` multiplexer daemon.
#[derive(Clone, Debug)]
pub struct DaemonConfig {
    pub control_socket: PathBuf,
    pub bind_host: IpAddr,
    pub listener_limits: listener::Limits,
    pub max_control_message_bytes: usize,
}

impl DaemonConfig {
    /// Default low-RSS daemon configuration for a given control socket path.
    #[must_use]
    pub fn with_control_socket(control_socket: PathBuf) -> Self {
        Self {
            control_socket,
            bind_host: IpAddr::V4(Ipv4Addr::LOCALHOST),
            listener_limits: default_listener_limits(),
            max_control_message_bytes: 256 * 1024,
        }
    }
}

/// Bounded HTTP/1 listener limits tuned for low per-connection memory while
/// remaining compatible with E2B SDK file/command operations.
#[must_use]
pub const fn default_listener_limits() -> listener::Limits {
    listener::Limits {
        connections: 256,
        header_count: 64,
        buffer_bytes: 16 * 1024,
        header_timeout: Duration::from_secs(10),
        connection_timeout: Duration::from_mins(5),
    }
}

/// Running `sandproof-branchd` instance holding the shared registry and control
/// socket accept task.
pub struct BranchdServer {
    registry: Arc<BranchRegistry>,
    control_socket: PathBuf,
    shutdown_tx: watch::Sender<bool>,
    control_task: Option<JoinHandle<()>>,
}

impl BranchdServer {
    /// Bind the control socket and start the branch multiplexer server.
    ///
    /// # Errors
    /// Returns an error if MIME catalog initialization, listener limit
    /// validation, or Unix socket binding fails.
    pub fn start(config: DaemonConfig) -> io::Result<Self> {
        // Validate listener limits upfront before accepting any branches.
        let _ = listener::Listener::new(config.listener_limits)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid listener limits"))?;

        if let Some(parent) = config.control_socket.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        match std::fs::remove_file(&config.control_socket) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }

        let unix_listener = UnixListener::bind(&config.control_socket)?;
        let registry = Arc::new(BranchRegistry::new(
            config.bind_host,
            config.listener_limits,
        )?);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let control_registry = Arc::clone(&registry);
        let max_msg = config.max_control_message_bytes;
        let control_task = tokio::spawn(async move {
            control::serve_control_socket(unix_listener, control_registry, max_msg, shutdown_rx)
                .await;
        });

        Ok(Self {
            registry,
            control_socket: config.control_socket,
            shutdown_tx,
            control_task: Some(control_task),
        })
    }

    #[must_use]
    pub fn registry(&self) -> &Arc<BranchRegistry> {
        &self.registry
    }

    #[must_use]
    pub fn control_socket(&self) -> &std::path::Path {
        &self.control_socket
    }

    /// Stop the control socket and all registered branch listeners cleanly.
    pub async fn shutdown(mut self) {
        let _ = self.shutdown_tx.send(true);
        self.registry.shutdown_all();
        if let Some(task) = self.control_task.take() {
            let _ = task.await;
        }
        let _ = std::fs::remove_file(&self.control_socket);
    }
}

impl Drop for BranchdServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        self.registry.shutdown_all();
        if let Some(task) = self.control_task.take() {
            task.abort();
        }
    }
}
