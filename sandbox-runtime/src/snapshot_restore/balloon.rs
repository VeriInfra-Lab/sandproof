//! Firecracker 1.16.1 `virtio-balloon` configuration, runtime resize/stats API,
//! and pre-pause guest page reclaim hook.

use super::super::{Runtime, RuntimeError, api_response, validate_socket_path};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    io::Write as _,
    os::unix::net::UnixStream,
    path::Path,
    thread,
    time::{Duration, Instant},
};

#[allow(dead_code)]
const DEFAULT_API_TIMEOUT: Duration = Duration::from_secs(2);
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(10);
const STABLE_POLL_LIMIT: u32 = 3;
const BYTES_PER_MIB: u64 = 1_048_576;

/// Firecracker 1.16.1 `Balloon` device configuration (`PUT /balloon` and
/// `"balloon"` in `GET /vm/config`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BalloonConfig {
    pub amount_mib: u32,
    pub deflate_on_oom: bool,
    #[serde(default)]
    pub stats_polling_interval_s: u32,
}

impl BalloonConfig {
    /// Validate that the configured balloon target fits within `vm_memory_mib`.
    ///
    /// # Errors
    /// Returns [`RuntimeError::InvalidConfiguration`] if `amount_mib` exceeds
    /// the VM memory size.
    pub fn validate(&self, vm_memory_mib: u32) -> Result<(), RuntimeError> {
        if self.amount_mib > vm_memory_mib {
            return Err(RuntimeError::InvalidConfiguration(
                "balloon amount_mib exceeds VM memory_mib",
            ));
        }
        Ok(())
    }
}

/// Firecracker 1.16.1 `GET /balloon/statistics` response payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BalloonStats {
    pub target_pages: u32,
    pub actual_pages: u32,
    pub target_mib: u32,
    pub actual_mib: u32,
    #[serde(default)]
    pub swap_in: Option<u64>,
    #[serde(default)]
    pub swap_out: Option<u64>,
    #[serde(default)]
    pub major_faults: Option<u64>,
    #[serde(default)]
    pub minor_faults: Option<u64>,
    #[serde(default)]
    pub free_memory: Option<u64>,
    #[serde(default)]
    pub total_memory: Option<u64>,
    #[serde(default)]
    pub available_memory: Option<u64>,
    #[serde(default)]
    pub disk_caches: Option<u64>,
    #[serde(default)]
    pub hugetlb_allocations: Option<u64>,
    #[serde(default)]
    pub hugetlb_failures: Option<u64>,
    #[serde(default)]
    pub oom_kill: Option<u64>,
}

/// Pre-pause guest memory reclaim policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BalloonReclaimRequest {
    /// Explicit target balloon size in MiB. When `None`, derives an adaptive
    /// target from guest `available_memory` (or `free_memory + disk_caches`)
    /// while preserving `min_guest_headroom_mib`.
    pub target_mib: Option<u32>,
    /// Minimum memory headroom (MiB) left un-ballooned in the guest.
    pub min_guest_headroom_mib: u32,
    /// Total guest RAM size (MiB) used as a hard upper clamp.
    pub vm_memory_mib: u32,
    /// Maximum wait for the guest balloon driver to settle before Pause.
    pub timeout: Duration,
    /// Poll interval while waiting for `actual_mib` convergence.
    pub poll_interval: Duration,
}

impl BalloonReclaimRequest {
    /// Compute the bounded target balloon size (MiB) given optional current stats.
    ///
    /// # Errors
    /// Returns [`RuntimeError::InvalidConfiguration`] when `min_guest_headroom_mib`
    /// exceeds `vm_memory_mib`.
    pub fn compute_target_mib(&self, stats: Option<&BalloonStats>) -> Result<u32, RuntimeError> {
        if self.min_guest_headroom_mib > self.vm_memory_mib {
            return Err(RuntimeError::InvalidConfiguration(
                "balloon headroom exceeds VM memory_mib",
            ));
        }
        let max_balloon_mib = self
            .vm_memory_mib
            .saturating_sub(self.min_guest_headroom_mib);
        let raw_target = if let Some(explicit) = self.target_mib {
            explicit
        } else {
            let Some(stats) = stats else {
                return Ok(0);
            };
            let reclaimable_bytes = stats.available_memory.or_else(|| {
                stats
                    .free_memory
                    .map(|free| free.saturating_add(stats.disk_caches.unwrap_or(0)))
            });
            let Some(reclaimable_bytes) = reclaimable_bytes else {
                return Ok(stats.actual_mib);
            };
            let reclaimable_mib =
                u32::try_from(reclaimable_bytes / BYTES_PER_MIB).unwrap_or(max_balloon_mib);
            let extra_mib = reclaimable_mib.saturating_sub(self.min_guest_headroom_mib);
            stats.actual_mib.saturating_add(extra_mib)
        };
        Ok(raw_target.min(max_balloon_mib))
    }
}

/// Outcome of a pre-pause guest memory reclaim attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BalloonReclaimResult {
    pub before_actual_mib: u32,
    pub target_mib: u32,
    pub after_actual_mib: u32,
    pub reclaimed_mib: u32,
    pub converged: bool,
}

/// Host hook invoked immediately before pausing a running VM to inflate its
/// `virtio-balloon` and release idle/page-cache guest memory.
#[allow(dead_code)]
pub trait PrePauseBalloonHook {
    /// # Errors
    /// Returns an error if communicating with the VMM balloon endpoint fails.
    fn before_pause(
        &mut self,
        api_socket: &Path,
        request: &BalloonReclaimRequest,
    ) -> Result<BalloonReclaimResult, RuntimeError>;
}

/// Default pre-pause hook backed by Firecracker `/balloon` and
/// `/balloon/statistics` over the VM API Unix socket.
#[derive(Clone, Copy, Debug, Default)]
#[allow(dead_code)]
pub struct SocketBalloonReclaimHook;

impl PrePauseBalloonHook for SocketBalloonReclaimHook {
    fn before_pause(
        &mut self,
        api_socket: &Path,
        request: &BalloonReclaimRequest,
    ) -> Result<BalloonReclaimResult, RuntimeError> {
        reclaim_before_pause(api_socket, request)
    }
}

#[allow(dead_code)]
fn socket_api(
    api_socket: &Path,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    timeout: Duration,
) -> Result<Vec<u8>, RuntimeError> {
    validate_socket_path(api_socket)?;
    let mut stream = UnixStream::connect(api_socket)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let payload = body.unwrap_or_default();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        payload.len()
    )?;
    stream.write_all(payload)?;
    let (status, reply) = api_response::read_reply(&mut stream)?;
    if !(200..300).contains(&status) {
        return Err(RuntimeError::Api {
            status,
            body: String::from_utf8_lossy(&reply).into_owned(),
        });
    }
    Ok(reply)
}

/// Configure a Firecracker `virtio-balloon` device prior to boot (`PUT /balloon`).
///
/// # Errors
/// Returns API, socket, or serialization errors.
#[allow(dead_code)]
pub(crate) fn put_balloon(api_socket: &Path, config: &BalloonConfig) -> Result<(), RuntimeError> {
    let body = serde_json::to_vec(config)?;
    let _ = socket_api(
        api_socket,
        "PUT",
        "/balloon",
        Some(&body),
        DEFAULT_API_TIMEOUT,
    )?;
    Ok(())
}

/// Resize an existing Firecracker `virtio-balloon` (`PATCH /balloon`).
///
/// # Errors
/// Returns API, socket, or serialization errors.
#[allow(dead_code)]
pub(crate) fn patch_balloon(api_socket: &Path, amount_mib: u32) -> Result<(), RuntimeError> {
    let body = serde_json::to_vec(&json!({ "amount_mib": amount_mib }))?;
    let _ = socket_api(
        api_socket,
        "PATCH",
        "/balloon",
        Some(&body),
        DEFAULT_API_TIMEOUT,
    )?;
    Ok(())
}

/// Fetch the current Firecracker balloon configuration (`GET /balloon`).
///
/// # Errors
/// Returns API, socket, or JSON deserialization errors.
#[allow(dead_code)]
pub(crate) fn get_balloon_config(api_socket: &Path) -> Result<BalloonConfig, RuntimeError> {
    let reply = socket_api(api_socket, "GET", "/balloon", None, DEFAULT_API_TIMEOUT)?;
    Ok(serde_json::from_slice(&reply)?)
}

/// Fetch Firecracker balloon statistics (`GET /balloon/statistics`).
///
/// # Errors
/// Returns API, socket, or JSON deserialization errors.
#[allow(dead_code)]
pub(crate) fn get_balloon_stats(api_socket: &Path) -> Result<BalloonStats, RuntimeError> {
    let reply = socket_api(
        api_socket,
        "GET",
        "/balloon/statistics",
        None,
        DEFAULT_API_TIMEOUT,
    )?;
    Ok(serde_json::from_slice(&reply)?)
}

fn reclaim_with_ops(
    request: &BalloonReclaimRequest,
    mut get_stats: impl FnMut() -> Result<BalloonStats, RuntimeError>,
    mut patch_target: impl FnMut(u32) -> Result<(), RuntimeError>,
) -> Result<BalloonReclaimResult, RuntimeError> {
    let before = get_stats()?;
    let target_mib = request.compute_target_mib(Some(&before))?;
    if target_mib <= before.actual_mib {
        return Ok(BalloonReclaimResult {
            before_actual_mib: before.actual_mib,
            target_mib,
            after_actual_mib: before.actual_mib,
            reclaimed_mib: 0,
            converged: true,
        });
    }
    patch_target(target_mib)?;
    let poll_interval = if request.poll_interval.is_zero() {
        DEFAULT_POLL_INTERVAL
    } else {
        request.poll_interval
    };
    let deadline = Instant::now() + request.timeout;
    let mut last_actual = before.actual_mib;
    let mut stable_polls = 0_u32;
    loop {
        let stats = get_stats()?;
        if stats.actual_mib >= target_mib {
            return Ok(BalloonReclaimResult {
                before_actual_mib: before.actual_mib,
                target_mib,
                after_actual_mib: stats.actual_mib,
                reclaimed_mib: stats.actual_mib.saturating_sub(before.actual_mib),
                converged: true,
            });
        }
        if stats.actual_mib > last_actual {
            last_actual = stats.actual_mib;
            stable_polls = 0;
        } else if stats.actual_mib > before.actual_mib {
            stable_polls = stable_polls.saturating_add(1);
            if stable_polls >= STABLE_POLL_LIMIT {
                return Ok(BalloonReclaimResult {
                    before_actual_mib: before.actual_mib,
                    target_mib,
                    after_actual_mib: stats.actual_mib,
                    reclaimed_mib: stats.actual_mib.saturating_sub(before.actual_mib),
                    converged: false,
                });
            }
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(BalloonReclaimResult {
                before_actual_mib: before.actual_mib,
                target_mib,
                after_actual_mib: stats.actual_mib,
                reclaimed_mib: stats.actual_mib.saturating_sub(before.actual_mib),
                converged: false,
            });
        }
        thread::sleep((deadline - now).min(poll_interval));
    }
}

/// Reclaim idle guest pages before Pause by inflating the balloon toward the
/// computed target and polling `/balloon/statistics` until convergence or timeout.
///
/// # Errors
/// Returns configuration, API, or socket errors.
#[allow(dead_code)]
pub(crate) fn reclaim_before_pause(
    api_socket: &Path,
    request: &BalloonReclaimRequest,
) -> Result<BalloonReclaimResult, RuntimeError> {
    reclaim_with_ops(
        request,
        || get_balloon_stats(api_socket),
        |target| patch_balloon(api_socket, target),
    )
}

impl Runtime {
    /// Configure `virtio-balloon` on a pre-boot VM (`PUT /balloon`) through the
    /// authenticated VMM peer-credential channel.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if `amount_mib` exceeds `memory_mib` or the VMM
    /// rejects the balloon configuration.
    pub fn put_balloon(
        &self,
        id: &str,
        amount_mib: u32,
        deflate_on_oom: bool,
        stats_polling_interval_s: u32,
    ) -> Result<(), RuntimeError> {
        let cfg = BalloonConfig {
            amount_mib,
            deflate_on_oom,
            stats_polling_interval_s,
        };
        cfg.validate(self.config.memory_mib)?;
        let body = serde_json::to_vec(&cfg)?;
        let _ = self.api(id, "PUT", "/balloon", Some(&body))?;
        Ok(())
    }

    /// Resize the VM `virtio-balloon` (`PATCH /balloon`) through the
    /// authenticated VMM peer-credential channel.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if `amount_mib` exceeds `memory_mib` or the API
    /// call fails.
    pub fn patch_balloon(&self, id: &str, amount_mib: u32) -> Result<(), RuntimeError> {
        if amount_mib > self.config.memory_mib {
            return Err(RuntimeError::InvalidConfiguration(
                "balloon amount_mib exceeds VM memory_mib",
            ));
        }
        let body = serde_json::to_vec(&json!({ "amount_mib": amount_mib }))?;
        let _ = self.api(id, "PATCH", "/balloon", Some(&body))?;
        Ok(())
    }

    /// Reclaim idle guest memory via `virtio-balloon` before Pause, returning
    /// the reclaimed MiB observed from `/balloon/statistics`.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if the VM API fails or headroom exceeds RAM.
    pub fn reclaim_balloon_before_pause(
        &self,
        id: &str,
        target_mib: Option<u32>,
        min_guest_headroom_mib: u32,
        timeout: Duration,
    ) -> Result<u32, RuntimeError> {
        let request = BalloonReclaimRequest {
            target_mib,
            min_guest_headroom_mib,
            vm_memory_mib: self.config.memory_mib,
            timeout,
            poll_interval: DEFAULT_POLL_INTERVAL,
        };
        let result = reclaim_with_ops(
            &request,
            || {
                let bytes = self.api(id, "GET", "/balloon/statistics", None)?;
                Ok(serde_json::from_slice(&bytes)?)
            },
            |target| self.patch_balloon(id, target),
        )?;
        Ok(result.reclaimed_mib)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Read as _,
        os::unix::net::UnixListener,
        sync::{
            Arc,
            atomic::{AtomicU32, Ordering},
        },
    };

    fn read_http_request(stream: &mut UnixStream) -> (String, String, String) {
        let mut buf = [0_u8; 4096];
        let mut data = Vec::new();
        let header_end = loop {
            if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            let n = stream.read(&mut buf).unwrap();
            assert!(n > 0);
            data.extend_from_slice(&buf[..n]);
        };
        let headers = String::from_utf8(data[..header_end].to_vec()).unwrap();
        let mut first_line = headers.lines().next().unwrap().split_whitespace();
        let method = first_line.next().unwrap().to_owned();
        let path = first_line.next().unwrap().to_owned();
        let len: usize = headers
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                k.eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().parse().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while data.len() - (header_end + 4) < len {
            let n = stream.read(&mut buf).unwrap();
            assert!(n > 0);
            data.extend_from_slice(&buf[..n]);
        }
        let body = String::from_utf8(data[header_end + 4..header_end + 4 + len].to_vec()).unwrap();
        (method, path, body)
    }

    #[test]
    fn adaptive_target_respects_headroom_and_clamps_to_vm_memory() {
        let stats = BalloonStats {
            target_pages: 0,
            actual_pages: 0,
            target_mib: 0,
            actual_mib: 128,
            swap_in: None,
            swap_out: None,
            major_faults: None,
            minor_faults: None,
            free_memory: Some(1024 * BYTES_PER_MIB),
            total_memory: Some(2048 * BYTES_PER_MIB),
            available_memory: Some(1536 * BYTES_PER_MIB),
            disk_caches: Some(512 * BYTES_PER_MIB),
            hugetlb_allocations: None,
            hugetlb_failures: None,
            oom_kill: None,
        };
        let req = BalloonReclaimRequest {
            target_mib: None,
            min_guest_headroom_mib: 256,
            vm_memory_mib: 2048,
            timeout: Duration::from_secs(1),
            poll_interval: Duration::from_millis(5),
        };
        // 128 + (1536 - 256) = 1408 MiB (<= 2048 - 256 = 1792 MiB)
        assert_eq!(req.compute_target_mib(Some(&stats)).unwrap(), 1408);

        let clamped = BalloonReclaimRequest {
            target_mib: Some(1950),
            ..req
        };
        assert_eq!(clamped.compute_target_mib(Some(&stats)).unwrap(), 1792);
    }

    #[test]
    fn socket_helpers_patch_balloon_and_reclaim_before_pause() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("fc.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();
        let actual_mib = Arc::new(AtomicU32::new(64));
        let target_mib_seen = Arc::new(AtomicU32::new(64));
        let actual_srv = Arc::clone(&actual_mib);
        let target_srv = Arc::clone(&target_mib_seen);

        let server = thread::spawn(move || {
            for _ in 0..5 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let (method, path, body) = read_http_request(&mut stream);
                match (method.as_str(), path.as_str()) {
                    ("PUT", "/balloon") => {
                        let cfg: BalloonConfig = serde_json::from_str(&body).unwrap();
                        target_srv.store(cfg.amount_mib, Ordering::SeqCst);
                        actual_srv.store(cfg.amount_mib, Ordering::SeqCst);
                        stream
                            .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                            .unwrap();
                    }
                    ("PATCH", "/balloon") => {
                        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
                        let amt = u32::try_from(v["amount_mib"].as_u64().unwrap()).unwrap();
                        target_srv.store(amt, Ordering::SeqCst);
                        actual_srv.store(amt, Ordering::SeqCst);
                        stream
                            .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                            .unwrap();
                    }
                    ("GET", "/balloon/statistics") => {
                        let cur_target = target_srv.load(Ordering::SeqCst);
                        let cur_actual = actual_srv.load(Ordering::SeqCst);
                        let payload = serde_json::to_vec(&json!({
                            "target_pages": cur_target * 256,
                            "actual_pages": cur_actual * 256,
                            "target_mib": cur_target,
                            "actual_mib": cur_actual,
                            "available_memory": 1536_u64 * BYTES_PER_MIB,
                            "total_memory": 2048_u64 * BYTES_PER_MIB
                        }))
                        .unwrap();
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                            payload.len()
                        )
                        .unwrap();
                        stream.write_all(&payload).unwrap();
                    }
                    _ => panic!("unexpected {method} {path}"),
                }
            }
        });

        put_balloon(
            &sock_path,
            &BalloonConfig {
                amount_mib: 64,
                deflate_on_oom: true,
                stats_polling_interval_s: 1,
            },
        )
        .unwrap();
        let mut hook = SocketBalloonReclaimHook;
        let outcome = hook
            .before_pause(
                &sock_path,
                &BalloonReclaimRequest {
                    target_mib: Some(1600),
                    min_guest_headroom_mib: 256,
                    vm_memory_mib: 2048,
                    timeout: Duration::from_secs(1),
                    poll_interval: Duration::from_millis(5),
                },
            )
            .unwrap();
        assert_eq!(outcome.before_actual_mib, 64);
        assert_eq!(outcome.target_mib, 1600);
        assert_eq!(outcome.after_actual_mib, 1600);
        assert_eq!(outcome.reclaimed_mib, 1536);
        assert!(outcome.converged);
        let stats = get_balloon_stats(&sock_path).unwrap();
        assert_eq!(stats.actual_mib, 1600);
        drop(server);
    }
}
