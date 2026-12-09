use crate::template::{
    VALIDATION_PATH, VALIDATION_REQUEST_BODY_BYTES, VALIDATION_RESPONSE_BODY_BYTES,
    ValidationEvidence, ValidationRequest,
};
use crate::{ClientTls, HTTP_HEADER_BUFFER_BYTES, HTTP_MAX_HEADERS, Limits, TransportError};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use sandproof_protocol::internal::lifecycle::{
    LIFECYCLE_BODY_BYTES, LIFECYCLE_PATH, LifecycleRequest, LifecycleResponse,
    RESULT_CONFIRMATION_BODY_BYTES, RESULT_CONFIRMATION_PATH,
};
use sandproof_protocol::internal::window::{
    WINDOW_CLOSE_BODY_BYTES, WINDOW_CLOSE_PATH, WindowCloseAck, WindowCloseRequest,
};
use sandproof_protocol::internal::{
    NodeIdentity, PROBE_BODY_BYTES, PROBE_PATH, ProbeRequest, ProbeResponse,
};
use std::{
    collections::VecDeque,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::TcpStream,
    sync::Semaphore,
    time::{Instant, timeout},
};
use tokio_rustls::TlsConnector;

mod branch_resume_cleanup;
mod branching;
mod cache;
mod checkpoint_preparation;
mod checkpoint_restore;
mod checkpoint_retirement;
mod data;
mod frozen_lifecycle;
mod lifecycle;
mod status;

/// Fixed protected registration; no URL, redirect, resolver or user target.
#[derive(Clone)]
pub struct RegisteredEndpoint {
    address: SocketAddr,
    server_name: ServerName<'static>,
    node: NodeIdentity,
}

impl RegisteredEndpoint {
    /// # Errors
    /// Rejects unusable addresses, IP-as-certificate-name and malformed names.
    pub fn new(
        address: SocketAddr,
        server_name: String,
        node: NodeIdentity,
    ) -> Result<Self, TransportError> {
        let server_name =
            ServerName::try_from(server_name).map_err(|_| TransportError::Configuration)?;
        if address.port() == 0
            || address.ip().is_unspecified()
            || address.ip().is_multicast()
            || !matches!(server_name, ServerName::DnsName(_))
        {
            return Err(TransportError::Configuration);
        }
        Ok(Self {
            address,
            server_name,
            node,
        })
    }
}

const DEFAULT_MAX_POOL_SIZE: usize = 64;
const DEFAULT_CLIENT_IDLE_TIMEOUT: Duration = Duration::from_secs(15);

type ClientTlsStream = tokio_rustls::client::TlsStream<TcpStream>;
type Http1Sender = http1::SendRequest<Full<Bytes>>;
type Http1Connection = Pin<Box<http1::Connection<TokioIo<ClientTlsStream>, Full<Bytes>>>>;

struct PooledConnection {
    sender: Http1Sender,
    connection: Http1Connection,
    last_used: Instant,
}

struct ConnectionPool {
    max_size: usize,
    idle_timeout: Duration,
    idle: Mutex<VecDeque<PooledConnection>>,
}

impl ConnectionPool {
    fn new(limits: Limits) -> Self {
        let max_size = limits.max_connections.min(DEFAULT_MAX_POOL_SIZE);
        // Evict slightly ahead of the server's keep-alive header timeout to avoid
        // picking a connection that the peer is simultaneously closing.
        let idle_timeout = limits
            .request_timeout
            .saturating_sub(Duration::from_millis(250))
            .max(Duration::from_millis(50))
            .min(DEFAULT_CLIENT_IDLE_TIMEOUT);
        Self {
            max_size,
            idle_timeout,
            idle: Mutex::new(VecDeque::with_capacity(max_size)),
        }
    }

    fn evict_expired(guard: &mut VecDeque<PooledConnection>, now: Instant, ttl: Duration) {
        while let Some(front) = guard.front() {
            if now.saturating_duration_since(front.last_used) >= ttl {
                guard.pop_front();
            } else {
                break;
            }
        }
    }
}

/// Bounded per-endpoint mTLS HTTP/1.1 keep-alive connection pool. No retry queue,
/// response map, or detached background driver to leak.
/// Clones share the same total outstanding-call budget and connection pool.
#[derive(Clone)]
pub struct InternalClient {
    tls: ClientTls,
    endpoint: RegisteredEndpoint,
    limits: Limits,
    calls: Arc<Semaphore>,
    pool: Arc<ConnectionPool>,
}

impl InternalClient {
    #[must_use]
    pub fn new(tls: ClientTls, endpoint: RegisteredEndpoint, limits: Limits) -> Self {
        Self {
            tls,
            endpoint,
            limits,
            calls: Arc::new(Semaphore::new(limits.max_connections)),
            pool: Arc::new(ConnectionPool::new(limits)),
        }
    }

    #[must_use]
    pub fn active_calls(&self) -> usize {
        self.limits.max_connections - self.calls.available_permits()
    }

    #[must_use]
    pub fn pooled_connections(&self) -> usize {
        self.pool
            .idle
            .lock()
            .map_or(0, |mut guard| {
                ConnectionPool::evict_expired(&mut guard, Instant::now(), self.pool.idle_timeout);
                guard.len()
            })
    }

    /// The exact protected endpoint identity, never a public target selector.
    #[must_use]
    pub const fn node_identity(&self) -> &NodeIdentity {
        &self.endpoint.node
    }

    /// One call only. No transport failure results in a automatic resubmission.
    /// # Errors
    /// Rejects foreign requests locally, overload, failed authentication,
    /// deadlines, rejection or invalid/uncorrelated/bounded responses.
    pub async fn probe(&self, request: &ProbeRequest) -> Result<ProbeResponse, TransportError> {
        request
            .validate(&self.endpoint.node)
            .map_err(|_| TransportError::Rejected)?;
        let _permit = self
            .calls
            .try_acquire()
            .map_err(|_| TransportError::Overloaded)?;
        timeout(self.limits.request_timeout, self.exchange(request))
            .await
            .map_err(|_| TransportError::Deadline)?
    }

    /// One authenticated high-level intent. No automatic retry. In particular,
    /// rejection/timeout is NOT a side-effect-free admission refusal.
    /// # Errors
    /// Bounded transport failures retain the original operation at the caller.
    pub async fn lifecycle(
        &self,
        request: &LifecycleRequest,
    ) -> Result<LifecycleResponse, TransportError> {
        request
            .validate(&self.endpoint.node)
            .map_err(|_| TransportError::Rejected)?;
        let _permit = self
            .calls
            .try_acquire()
            .map_err(|_| TransportError::Overloaded)?;
        let work = async {
            let encoded = serde_json::to_vec(request).map_err(|_| TransportError::Rejected)?;
            let body = self
                .exchange_bytes(
                    LIFECYCLE_PATH,
                    encoded,
                    LIFECYCLE_BODY_BYTES,
                    LIFECYCLE_BODY_BYTES,
                )
                .await?;
            let response: LifecycleResponse =
                serde_json::from_slice(&body).map_err(|_| TransportError::InvalidResponse)?;
            response
                .validate_for(request)
                .map_err(|_| TransportError::InvalidResponse)?;
            Ok(response)
        };
        timeout(self.limits.request_timeout, work)
            .await
            .map_err(|_| TransportError::Deadline)?
    }

    /// One exact durable-result confirmation. Lost acknowledgements only allow
    /// replay of this same result, never optimistic removal at the center.
    /// # Errors
    /// Authentication, capacity, deadline, rejection or mismatched echo fail.
    pub async fn confirm_result(
        &self,
        result: &LifecycleResponse,
    ) -> Result<LifecycleResponse, TransportError> {
        result
            .identity
            .validate_node(&self.endpoint.node)
            .map_err(|_| TransportError::Rejected)?;
        let _permit = self
            .calls
            .try_acquire()
            .map_err(|_| TransportError::Overloaded)?;
        let work = async {
            let encoded = serde_json::to_vec(result).map_err(|_| TransportError::Rejected)?;
            let body = self
                .exchange_bytes(
                    RESULT_CONFIRMATION_PATH,
                    encoded,
                    RESULT_CONFIRMATION_BODY_BYTES,
                    RESULT_CONFIRMATION_BODY_BYTES,
                )
                .await?;
            let answer: LifecycleResponse =
                serde_json::from_slice(&body).map_err(|_| TransportError::InvalidResponse)?;
            if answer != *result {
                return Err(TransportError::InvalidResponse);
            }
            Ok(answer)
        };
        timeout(self.limits.request_timeout, work)
            .await
            .map_err(|_| TransportError::Deadline)?
    }

    /// One exact window-close attempt; a timeout or rejection does not erase
    /// history or open a successor. Only the same durable close may be retried.
    /// # Errors
    /// Foreign node, authentication/capacity/deadline faults and altered replies
    /// return unknown/rejected transport results rather than an optimistic ack.
    pub async fn close_window(
        &self,
        request: &WindowCloseRequest,
    ) -> Result<WindowCloseAck, TransportError> {
        request
            .validate(&self.endpoint.node)
            .map_err(|_| TransportError::Rejected)?;
        let _permit = self
            .calls
            .try_acquire()
            .map_err(|_| TransportError::Overloaded)?;
        let work = async {
            let encoded = serde_json::to_vec(request).map_err(|_| TransportError::Rejected)?;
            let body = self
                .exchange_bytes(
                    WINDOW_CLOSE_PATH,
                    encoded,
                    WINDOW_CLOSE_BODY_BYTES,
                    WINDOW_CLOSE_BODY_BYTES,
                )
                .await?;
            let answer: WindowCloseAck =
                serde_json::from_slice(&body).map_err(|_| TransportError::InvalidResponse)?;
            answer
                .validate_for(request)
                .map_err(|_| TransportError::InvalidResponse)?;
            Ok(answer)
        };
        timeout(self.limits.request_timeout, work)
            .await
            .map_err(|_| TransportError::Deadline)?
    }

    async fn exchange(&self, request: &ProbeRequest) -> Result<ProbeResponse, TransportError> {
        let encoded = serde_json::to_vec(request).map_err(|_| TransportError::Rejected)?;
        let body = self
            .exchange_bytes(PROBE_PATH, encoded, PROBE_BODY_BYTES, PROBE_BODY_BYTES)
            .await?;
        let response: ProbeResponse =
            serde_json::from_slice(&body).map_err(|_| TransportError::InvalidResponse)?;
        response
            .validate_for(request)
            .map_err(|_| TransportError::InvalidResponse)?;
        Ok(response)
    }

    pub(crate) async fn trim_pool_for_new_connection(&self) {
        let max_idle = self
            .limits
            .max_connections
            .saturating_sub(self.active_calls());
        let dropped = self.pool.idle.lock().is_ok_and(|mut guard| {
            let before = guard.len();
            while guard.len() > max_idle {
                guard.pop_front();
            }
            guard.len() < before
        });
        if dropped {
            tokio::task::yield_now().await;
            tokio::task::yield_now().await;
        }
    }

    async fn connect_http1(&self) -> Result<(Http1Sender, Http1Connection), TransportError> {
        self.trim_pool_for_new_connection().await;
        let socket = TcpStream::connect(self.endpoint.address)
            .await
            .map_err(|_| TransportError::Communication)?;
        let stream = timeout(
            self.limits.handshake_timeout,
            TlsConnector::from(Arc::clone(&self.tls.config))
                .connect(self.endpoint.server_name.clone(), socket),
        )
        .await
        .map_err(|_| TransportError::Deadline)?
        .map_err(|_| TransportError::Authentication)?;
        self.tls
            .verify_peer(stream.get_ref().1.peer_certificates())?;
        if stream.get_ref().1.alpn_protocol() != Some(b"http/1.1") {
            return Err(TransportError::Authentication);
        }
        let (sender, connection) = http1::Builder::new()
            .max_headers(HTTP_MAX_HEADERS)
            .max_buf_size(HTTP_HEADER_BUFFER_BYTES)
            .handshake(TokioIo::new(stream))
            .await
            .map_err(|_| TransportError::Communication)?;
        Ok((sender, Box::pin(connection)))
    }

    async fn checkout_connection(&self) -> Option<(Http1Sender, Http1Connection)> {
        loop {
            let entry = {
                let mut guard = self.pool.idle.lock().ok()?;
                ConnectionPool::evict_expired(
                    &mut guard,
                    Instant::now(),
                    self.pool.idle_timeout,
                );
                guard.pop_back()
            };
            let mut entry = entry?;
            if is_connection_alive(&mut entry.sender, &mut entry.connection).await {
                return Some((entry.sender, entry.connection));
            }
        }
    }

    fn checkin_connection(&self, sender: Http1Sender, connection: Http1Connection) {
        if self.pool.max_size == 0 {
            return;
        }
        if let Ok(mut guard) = self.pool.idle.lock() {
            let now = Instant::now();
            ConnectionPool::evict_expired(&mut guard, now, self.pool.idle_timeout);
            while guard.len() >= self.pool.max_size {
                guard.pop_front();
            }
            guard.push_back(PooledConnection {
                sender,
                connection,
                last_used: now,
            });
        }
    }

    async fn exchange_bytes(
        &self,
        path: &'static str,
        encoded: Vec<u8>,
        request_limit: usize,
        response_limit: usize,
    ) -> Result<Bytes, TransportError> {
        if encoded.len() > request_limit {
            return Err(TransportError::Rejected);
        }
        let (mut sender, mut connection) = match self.checkout_connection().await {
            Some(pair) => pair,
            None => self.connect_http1().await?,
        };
        let http_request = Request::post(path)
            .header(
                hyper::header::HOST,
                self.endpoint.server_name.to_str().as_ref(),
            )
            .header(hyper::header::CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::from(encoded)))
            .map_err(|_| TransportError::Configuration)?;
        let mut peer_closed = false;
        let mut conn_done = false;
        let result = {
            let exchange = async {
                let response = sender
                    .send_request(http_request)
                    .await
                    .map_err(|_| TransportError::Communication)?;
                if response.status() != hyper::StatusCode::OK {
                    return Err(TransportError::Rejected);
                }
                if response
                    .headers()
                    .get(hyper::header::CONTENT_TYPE)
                    .map(hyper::header::HeaderValue::as_bytes)
                    != Some(b"application/json")
                    || response
                        .headers()
                        .contains_key(hyper::header::CONTENT_ENCODING)
                {
                    return Err(TransportError::InvalidResponse);
                }
                peer_closed = response_requests_close(response.version(), response.headers());
                let body = Limited::new(response.into_body(), response_limit)
                    .collect()
                    .await
                    .map_err(|_| TransportError::InvalidResponse)?;
                Ok(body.to_bytes())
            };
            tokio::pin!(exchange);
            let output = tokio::select! {
                biased;
                result = &mut exchange => result,
                result = &mut connection => {
                    result.map_err(|_| TransportError::Communication)?;
                    conn_done = true;
                    exchange.as_mut().await
                }
            };
            output
        };
        if result.is_ok()
            && !peer_closed
            && !conn_done
            && is_connection_alive(&mut sender, &mut connection).await
        {
            self.checkin_connection(sender, connection);
        }
        result
        // Any errored, closed, timed-out, or cancelled TLS stream is dropped before permit return.
    }

    /// Obtain exact original engineering evidence, never a guest success report.
    /// # Errors
    /// Unknown/rejected/oversized responses leave publication unsettled.
    pub async fn validation_evidence(
        &self,
        request: &ValidationRequest,
    ) -> Result<ValidationEvidence, TransportError> {
        request
            .validate(&self.endpoint.node)
            .map_err(|_| TransportError::Rejected)?;
        let _permit = self
            .calls
            .try_acquire()
            .map_err(|_| TransportError::Overloaded)?;
        let work = async {
            let encoded = request.encoded().map_err(|_| TransportError::Rejected)?;
            let body = self
                .exchange_bytes(
                    VALIDATION_PATH,
                    encoded,
                    VALIDATION_REQUEST_BODY_BYTES,
                    VALIDATION_RESPONSE_BODY_BYTES,
                )
                .await?;
            let result: ValidationEvidence =
                serde_json::from_slice(&body).map_err(|_| TransportError::InvalidResponse)?;
            result
                .validate_for(&request.create, &request.terminal, &request.publication)
                .map_err(|_| TransportError::InvalidResponse)?;
            Ok(result)
        };
        timeout(self.limits.request_timeout, work)
            .await
            .map_err(|_| TransportError::Deadline)?
    }
}


async fn is_connection_alive(sender: &mut Http1Sender, connection: &mut Http1Connection) -> bool {
    tokio::select! {
        biased;
        _ = connection => false,
        res = sender.ready() => res.is_ok(),
    }
}

fn response_requests_close(version: hyper::Version, headers: &hyper::HeaderMap) -> bool {
    let mut has_close = false;
    let mut has_keep_alive = false;
    for value in headers.get_all(hyper::header::CONNECTION) {
        if let Ok(text) = value.to_str() {
            for token in text.split(',') {
                let token = token.trim();
                if token.eq_ignore_ascii_case("close") {
                    has_close = true;
                } else if token.eq_ignore_ascii_case("keep-alive") {
                    has_keep_alive = true;
                }
            }
        }
    }
    if has_close {
        return true;
    }
    version == hyper::Version::HTTP_10 && !has_keep_alive
}
