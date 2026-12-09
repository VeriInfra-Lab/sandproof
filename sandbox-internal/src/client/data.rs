//! Stream original envd HTTP through one registered, pinned mTLS connection.
//! No lifecycle retry, response buffering, arbitrary URL or fresh VM is allowed.
use super::{
    Arc, Bytes, HTTP_HEADER_BUFFER_BYTES, HTTP_MAX_HEADERS, InternalClient, Request, TcpStream,
    TlsConnector, TokioIo, TransportError, http1, timeout,
};
use axum::body::Body;
use sandproof_controller_service::application::branching::{
    BRANCH_DATA_PATH_PREFIX, BRANCH_DATA_SELECTOR_HEADER, BranchAccessIdentity,
    BranchAccessSelector,
};
use sandproof_data_transport::WriteIdle;
use sandproof_protocol::checkpoint::restore::RestoreRouteIdentity;
use sandproof_protocol::internal::{DATA_IDENTITY_BYTES, DATA_IDENTITY_HEADER, DATA_PATH_PREFIX};
use sandproof_protocol::lifecycle::LifecycleAccessIdentity;
use std::{
    future::Future,
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::sync::{OwnedSemaphorePermit, oneshot};
use tokio::time::{Instant, Sleep, sleep_until, timeout_at};

enum DataSelection<'a> {
    Original,
    Branch(&'a BranchAccessSelector),
    Restored(&'a RestoreRouteIdentity),
}

impl DataSelection<'_> {
    fn prefix_and_selector(&self) -> Result<(&'static str, Option<Vec<u8>>), TransportError> {
        let (prefix, encoded) = match self {
            Self::Original => return Ok((DATA_PATH_PREFIX, None)),
            Self::Branch(route) => (BRANCH_DATA_PATH_PREFIX, serde_json::to_vec(route)),
            Self::Restored(route) => (
                crate::checkpoint_restore::RESTORED_DATA_PATH,
                serde_json::to_vec(route),
            ),
        };
        Ok((prefix, Some(encoded.map_err(|_| TransportError::Rejected)?)))
    }
}

/// Body and connection independently retain capacity. Dropping the response
/// signals cancellation; the socket task retains capacity until the actual
/// connection future has been dropped, including canceled caller futures.
struct StreamLease {
    _permit: Arc<OwnedSemaphorePermit>,
    _route: Arc<dyn Send + Sync>,
    _stop: oneshot::Sender<()>,
}
struct LeasedBody {
    inner: Body,
    lease: Option<StreamLease>,
    deadline: Pin<Box<Sleep>>,
}
impl hyper::body::Body for LeasedBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
        if self.lease.is_none() {
            return Poll::Ready(None);
        }
        if self.deadline.as_mut().poll(cx).is_ready() {
            self.lease.take();
            return Poll::Ready(Some(Err(axum::Error::new(io::Error::new(
                io::ErrorKind::TimedOut,
                "original sandbox maximum lifetime reached",
            )))));
        }
        let frame = Pin::new(&mut self.inner).poll_frame(cx);
        if matches!(frame, Poll::Ready(None | Some(Err(_)))) {
            self.lease.take();
        }
        frame
    }
}

impl InternalClient {
    /// Forward one already center-authorized SDK data request. The host still
    /// checks its ORIGINAL local current identity/permissions/lifetime. Only
    /// the protected endpoint and the original origin-form envd URI are used.
    /// The short RPC deadline covers connection/authentication, not a command
    /// stream's duration; original host idle and revocation rules remain active.
    /// `max_deadline` is derived from the fresh authority's original fixed
    /// maximum lifetime, not a renewed short deadline. It bounds a read-only
    /// black hole even when the host's cancellation cannot traverse the network.
    /// # Errors
    /// Invalid identity/URI, bounded overload, authentication and connection
    /// failures reject without fallback or a fresh lifecycle operation.
    pub async fn stream_data(
        &self,
        identity: &LifecycleAccessIdentity,
        request: Request<Body>,
        route_lease: Arc<dyn Send + Sync>,
        max_deadline: Instant,
    ) -> Result<hyper::Response<Body>, TransportError> {
        self.stream_data_using(
            identity,
            DataSelection::Original,
            request,
            route_lease,
            max_deadline,
        )
        .await
    }

    /// Forward an already center-authorized branch stream over the same pinned
    /// host transport. The receiver must resolve the original local branch.
    /// # Errors
    /// Mismatched bindings, invalid request framing and transport failure refuse.
    pub async fn stream_branch_data(
        &self,
        identity: &BranchAccessIdentity,
        request: Request<Body>,
        route_lease: Arc<dyn Send + Sync>,
        max_deadline: Instant,
    ) -> Result<hyper::Response<Body>, TransportError> {
        if !identity.selector.matches_parent(&identity.parent) {
            return Err(TransportError::Rejected);
        }
        self.stream_data_using(
            &identity.parent,
            DataSelection::Branch(&identity.selector),
            request,
            route_lease,
            max_deadline,
        )
        .await
    }

    /// # Errors
    /// Refuses a route for a different carrier or unverified transport.
    pub async fn stream_restored_data(
        &self,
        parent: &LifecycleAccessIdentity,
        route: &RestoreRouteIdentity,
        request: Request<Body>,
        route_lease: Arc<dyn Send + Sync>,
        max_deadline: Instant,
    ) -> Result<hyper::Response<Body>, TransportError> {
        if !route.matches_parent(parent) {
            return Err(TransportError::Rejected);
        }
        self.stream_data_using(
            parent,
            DataSelection::Restored(route),
            request,
            route_lease,
            max_deadline,
        )
        .await
    }

    async fn stream_data_using(
        &self,
        identity: &LifecycleAccessIdentity,
        selection: DataSelection<'_>,
        mut request: Request<Body>,
        route_lease: Arc<dyn Send + Sync>,
        max_deadline: Instant,
    ) -> Result<hyper::Response<Body>, TransportError> {
        if max_deadline <= Instant::now() {
            return Err(TransportError::Deadline);
        }
        if identity.node != self.endpoint.node {
            return Err(TransportError::Rejected);
        }
        if request.uri().scheme().is_some() || request.uri().authority().is_some() {
            return Err(TransportError::Rejected);
        }
        let identity = serde_json::to_vec(identity).map_err(|_| TransportError::Rejected)?;
        if identity.len() > DATA_IDENTITY_BYTES {
            return Err(TransportError::Rejected);
        }
        let path = request
            .uri()
            .path_and_query()
            .map_or("/", |path| path.as_str());
        if !path.starts_with('/') || path.len() > 4096 {
            return Err(TransportError::Rejected);
        }
        let (prefix, selector) = selection.prefix_and_selector()?;
        *request.uri_mut() = format!("{prefix}{path}")
            .parse()
            .map_err(|_| TransportError::Rejected)?;
        request.headers_mut().insert(
            DATA_IDENTITY_HEADER,
            identity.try_into().map_err(|_| TransportError::Rejected)?,
        );
        request.headers_mut().remove(BRANCH_DATA_SELECTOR_HEADER);
        if let Some(encoded) = selector {
            // The authenticated branch selector already fixes the sandbox and
            // port. Public SDK routing hints are irrelevant to this hop.
            request.headers_mut().remove("e2b-sandbox-id");
            request.headers_mut().remove("e2b-sandbox-port");
            if encoded.len() > DATA_IDENTITY_BYTES {
                return Err(TransportError::Rejected);
            }
            request.headers_mut().insert(
                BRANCH_DATA_SELECTOR_HEADER,
                encoded.try_into().map_err(|_| TransportError::Rejected)?,
            );
        }
        request.headers_mut().remove("x-api-key");
        request.headers_mut().remove("x-access-token");
        request.headers_mut().insert(
            hyper::header::HOST,
            self.endpoint
                .server_name
                .to_str()
                .as_ref()
                .try_into()
                .map_err(|_| TransportError::Configuration)?,
        );
        request.headers_mut().insert(
            hyper::header::CONNECTION,
            hyper::header::HeaderValue::from_static("close"),
        );
        self.stream_request(request, route_lease, max_deadline)
            .await
    }

    /// Shared pinned streaming transport; callers authorize their own fixed
    /// endpoint and protocol before entering. Not an arbitrary public proxy.
    pub(crate) async fn stream_request(
        &self,
        mut request: Request<Body>,
        route_lease: Arc<dyn Send + Sync>,
        max_deadline: Instant,
    ) -> Result<hyper::Response<Body>, TransportError> {
        if max_deadline <= Instant::now() {
            return Err(TransportError::Deadline);
        }
        request.headers_mut().insert(
            hyper::header::HOST,
            self.endpoint
                .server_name
                .to_str()
                .as_ref()
                .try_into()
                .map_err(|_| TransportError::Configuration)?,
        );
        request.headers_mut().insert(
            hyper::header::CONNECTION,
            hyper::header::HeaderValue::from_static("close"),
        );
        let permit = Arc::new(
            Arc::clone(&self.calls)
                .try_acquire_owned()
                .map_err(|_| TransportError::Overloaded)?,
        );
        self.trim_pool_for_new_connection().await;
        let connection_deadline = max_deadline.min(Instant::now() + self.limits.request_timeout);
        let (mut sender, connection) = timeout_at(connection_deadline, self.data_connection())
            .await
            .map_err(|_| TransportError::Deadline)??;
        let (stop, shutdown) = oneshot::channel::<()>();
        let lease = StreamLease {
            _permit: Arc::clone(&permit),
            _route: Arc::clone(&route_lease),
            _stop: stop,
        };
        tokio::spawn(async move {
            let _permit = permit;
            let _route = route_lease;
            tokio::pin!(connection);
            tokio::select! {
                _ = shutdown => {},
                _ = &mut connection => {},
                () = sleep_until(max_deadline) => {},
            }
            // Connection is dropped before the original call permit.
        });
        let response = timeout_at(max_deadline, sender.send_request(request))
            .await
            .map_err(|_| TransportError::Deadline)?
            .map_err(|_| TransportError::Communication)?;
        Ok(response.map(|body| {
            Body::new(LeasedBody {
                inner: Body::new(body),
                lease: Some(lease),
                deadline: Box::pin(sleep_until(max_deadline)),
            })
        }))
    }

    async fn data_connection(
        &self,
    ) -> Result<
        (
            http1::SendRequest<Body>,
            impl std::future::Future<Output = Result<(), hyper::Error>> + Send + 'static,
        ),
        TransportError,
    > {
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
        http1::Builder::new()
            .max_headers(HTTP_MAX_HEADERS)
            .max_buf_size(HTTP_HEADER_BUFFER_BYTES)
            .handshake(TokioIo::new(WriteIdle::new(
                stream,
                Some(self.limits.request_timeout),
            )))
            .await
            .map_err(|_| TransportError::Communication)
    }
}
