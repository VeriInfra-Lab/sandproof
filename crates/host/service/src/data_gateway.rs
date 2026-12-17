//! Fail-closed native envd gateway. The user sees neither the VM network namespace
//! nor a host port: each request first checks the durable core authority.

use std::{
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    body::Body,
    http::{Request, Response, StatusCode},
};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use sandproof_api::admission::{RequestAdmission, RequestClass, RequestLease};
use sandproof_controller_service::application::branching::{
    BranchAccessIdentity, HostBranchAuthorizationError, HostBranchObservation,
};
use sandproof_controller_service::application::fault::{FaultContext, FaultRecord, FaultStage};
use sandproof_controller_service::application::{
    ApplicationError as PortError, ControllerApplication, ControllerHost, DataAccessPort,
    DataAuthorization, DataKind, DataPermit, HostBranchPermit, TrackedRelayChild,
};
use sandproof_protocol::lifecycle::{AuthenticatedCenterContext, LifecycleAccessIdentity};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    process::{ChildStdin, ChildStdout},
};

mod admission;
mod drain;
mod gate_wait;
mod pre_dispatch;
#[cfg(all(target_os = "linux", debug_assertions))]
pub(crate) use drain::test_unload_busy;
#[cfg(target_os = "linux")]
mod relay_stdio;
pub use admission::Gateway;
#[cfg(test)]
use gate_wait::launch_data_route;
use gate_wait::{Authorization, GateWait, authorize_data, launch_authorized};
use sandproof_data_transport::{
    BodyWorkOwner, WriteIdle, access_token, control_request, forward_request, hold_response,
    prepare_body, request_kind, response, until_revoked,
};
#[cfg(all(target_os = "linux", test, feature = "sdk-contract-tests"))]
use sandproof_data_transport::{FILE_REQUEST_LIMIT, RESPONSE_LIMIT};
pub use sandproof_data_transport::{GatewayListener, TransferLimits};
#[cfg(target_os = "linux")]
use {
    sandproof_controller_service::application::branching::BranchRelayPort,
    sandproof_data_transport::tunnel,
    std::{
        error::Error,
        net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    },
};

#[cfg(target_os = "linux")]
const ENVD_ADDRESS: SocketAddrV4 = SocketAddrV4::new(GUEST_ADDRESS, 49_983);
#[cfg(target_os = "linux")]
const GUEST_ADDRESS: Ipv4Addr = Ipv4Addr::new(172, 16, 0, 2);

struct StdioTunnel {
    read: ChildStdout,
    write: ChildStdin,
}

impl AsyncRead for StdioTunnel {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.read).poll_read(cx, buf)
    }
}

impl AsyncWrite for StdioTunnel {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.write).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.write).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.write).poll_shutdown(cx)
    }
}

/// SDK data requests carry only the sandbox's envd bearer token. It is
/// resolved to one running sandbox, and the core checks effective Exec or
/// FileRead/FileWrite permission before launching a namespace-local relay.
pub async fn handle<P: DataAccessPort>(
    port: Arc<P>,
    gateway: Option<Arc<Gateway>>,
    request: Request<Body>,
) -> Response<Body> {
    let (kind, file_request) = match request_kind(&request) {
        Ok(kind) => kind,
        Err(status) => return response(status),
    };
    let token = match access_token(request.headers()) {
        Ok(token) => token,
        Err(status) => return response(status),
    };
    let authorization_port = Arc::clone(&port);
    handle_prepared(
        move |permit, control| port.spawn_data_relay(permit, control),
        gateway,
        request,
        (kind, file_request),
        move |kind, _| {
            authorization_port
                .data_permit(&token, kind)
                .map(|permit| (permit, None))
                .map_err(Into::into)
        },
    )
    .await
}

/// Complete authenticated binding, never a public SDK token or guessed VM ID.
struct NativeDataPort<H: ControllerHost> {
    application: Arc<ControllerApplication<H>>,
    identity: LifecycleAccessIdentity,
    context: AuthenticatedCenterContext,
}
impl<H: ControllerHost> NativeDataPort<H> {
    fn data_permit(&self, kind: DataKind) -> Result<(DataPermit, Option<String>), PortError> {
        self.application
            .lifecycle_data_authorization(&self.identity, &self.context, kind)
            .map(|(permit, secret)| (permit, Some(secret)))
    }
}

/// `InternalServer` invokes this only AFTER mTLS and complete node/header checks.
/// The native application checks full durable current identity again. Only the
/// original guest credential is forwarded; it never returns to the center.
pub async fn handle_internal<H: ControllerHost + Send + 'static>(
    application: Arc<ControllerApplication<H>>,
    gateway: Arc<Gateway>,
    identity: LifecycleAccessIdentity,
    context: AuthenticatedCenterContext,
    request: Request<Body>,
) -> Response<Body> {
    let selection = match request_kind(&request) {
        Ok(kind) => kind,
        Err(status) => return response(status),
    };
    let port = NativeDataPort {
        application: Arc::clone(&application),
        identity,
        context,
    };
    handle_prepared(
        move |permit, control| application.spawn_data_relay(permit, control),
        Some(gateway),
        request,
        selection,
        move |kind, _| port.data_permit(kind).map_err(Into::into),
    )
    .await
}

/// Native branch requests have their own closed authorization path. Both
/// kinds of data still share the same host transfer and relay ownership.
pub(crate) async fn handle_internal_branch<H: ControllerHost + Send + 'static>(
    application: Arc<ControllerApplication<H>>,
    gateway: Arc<Gateway>,
    identity: BranchAccessIdentity,
    context: AuthenticatedCenterContext,
    request: Request<Body>,
) -> Response<Body> {
    let selection = match request_kind(&request) {
        Ok(kind) => kind,
        Err(status) => return response(status),
    };
    let authorization = Arc::clone(&application);
    handle_prepared(
        move |permit: &HostBranchPermit, control| {
            application.spawn_host_branch_data_relay(permit, control)
        },
        Some(gateway),
        request,
        selection,
        move |kind, original| {
            authorization
                .lifecycle_branch_data_authorization_after_observe(
                    &identity, &context, kind, original,
                )
                .map(|(permit, token)| (permit, Some(token)))
        },
    )
    .await
}

async fn handle_prepared<P: DataAuthorization>(
    launch: impl Fn(&P, bool) -> Result<TrackedRelayChild, PortError> + Send + Sync + 'static,
    gateway: Option<Arc<Gateway>>,
    mut request: Request<Body>,
    (kind, file_request): (DataKind, bool),
    authorize: impl Fn(DataKind, Option<&Arc<HostBranchObservation>>) -> Authorization<P>
    + Send
    + Sync
    + 'static,
) -> Response<Body> {
    let control = control_request(&request);
    let request_lease = match admit_request(gateway.as_deref(), control) {
        Ok(lease) => lease,
        Err(status) => return response(status),
    };
    let limits = gateway.as_ref().map(|gateway| &gateway.limits);
    let gate_idle = limits.map(|limits| Duration::from_secs(limits.request_idle_seconds));
    let authorize = Arc::new(authorize);
    let (mut permit, guest_credential) = match authorize_data(
        &request_lease,
        kind,
        &authorize,
        &mut GateWait::new(gate_idle),
        true,
    )
    .await
    {
        Ok(grant) => grant,
        Err(status) => return response(status),
    };
    if let Some(secret) = &guest_credential
        && replace_guest_credential(&mut request, secret).is_err()
    {
        return response(StatusCode::UNAUTHORIZED);
    }
    let destination = permit.target();
    let lease = match &gateway {
        Some(gateway) => match gateway.acquire((destination.vm.0, destination.generation), control)
        {
            Ok(lease) => Some(lease),
            Err(status) => return response(status),
        },
        None => None,
    };
    request
        .extensions_mut()
        .insert(BodyWorkOwner::new((lease.clone(), request_lease.clone())));
    let request = match until_revoked(
        permit.revocation(),
        prepare_body(request, file_request, limits),
    )
    .await
    {
        Some(Ok(request)) => request,
        Some(Err(rejection)) => return rejection,
        None => return response(StatusCode::UNAUTHORIZED),
    };
    let (permit, child) = match launch_authorized(
        &Arc::new(launch),
        permit,
        (kind, control, guest_credential.as_deref()),
        &request_lease,
        &authorize,
        GateWait::new(gate_idle),
    )
    .await
    {
        Ok(value) => value,
        Err(status) => return response(status),
    };
    forward_via_relay(permit, child, request, limits, lease).await
}

async fn forward_via_relay(
    mut permit: impl DataAuthorization,
    mut child: drain::RelayProcess,
    request: Request<Body>,
    limits: Option<&TransferLimits>,
    lease: Option<Arc<admission::Lease>>,
) -> Response<Body> {
    let mut relay_exit = drain::RelayExit::new(permit.drain().clone());
    let Ok((read, write)) = child.take_pipes() else {
        return response(StatusCode::BAD_GATEWAY);
    };
    let tunnel = StdioTunnel { read, write };
    let tunnel = WriteIdle::new(
        tunnel,
        limits.map(|limits| Duration::from_secs(limits.write_idle_seconds)),
    );
    let mut builder = http1::Builder::new();
    if limits.is_some() {
        builder.max_buf_size(64 * 1024);
    }
    let handshake =
        until_revoked(permit.revocation(), builder.handshake(TokioIo::new(tunnel))).await;
    let Some(Ok((mut sender, connection))) = handshake else {
        relay_exit.stop(&mut child).await;
        return response(if handshake.is_none() {
            StatusCode::UNAUTHORIZED
        } else {
            StatusCode::BAD_GATEWAY
        });
    };
    let connection_lease = lease.clone();
    let mut connection_revocation = permit.revocation().clone();
    tokio::spawn(async move {
        let revoked = until_revoked(&mut connection_revocation, connection)
            .await
            .is_none();
        #[cfg(debug_assertions)]
        if revoked {
            relay_exit.wait_test_revocation_gate(&child).await;
        }
        #[cfg(not(debug_assertions))]
        let _ = revoked;
        relay_exit.stop(&mut child).await;
        drop(connection_lease);
    });
    let response = until_revoked(
        permit.revocation(),
        forward_request(&mut sender, request, limits),
    )
    .await
    .unwrap_or_else(|| response(StatusCode::UNAUTHORIZED));
    let response = drain::DrainBody::wrap(response, permit.drain().clone());
    match lease {
        Some(lease) => hold_response(response, lease),
        None => response,
    }
}

fn replace_guest_credential(request: &mut Request<Body>, secret: &str) -> Result<(), ()> {
    let value = axum::http::HeaderValue::from_str(secret).map_err(|_| ())?;
    request.headers_mut().insert("x-access-token", value);
    Ok(())
}

fn admit_request(
    gateway: Option<&Gateway>,
    control: bool,
) -> Result<Arc<RequestLease>, StatusCode> {
    // Even a syntactically valid unknown token consumes a pre-auth slot.
    // Production shares this budget with management and reconciliation;
    // standalone transport fixtures are finite too.
    static STANDALONE_REQUESTS: std::sync::OnceLock<Arc<RequestAdmission>> =
        std::sync::OnceLock::new();
    let requests = gateway.map_or_else(
        || STANDALONE_REQUESTS.get_or_init(|| Arc::new(RequestAdmission::default())),
        |gateway| &gateway.requests,
    );
    let class = if control {
        RequestClass::Control
    } else {
        RequestClass::Ordinary
    };
    requests
        .try_acquire(class)
        .ok_or(StatusCode::TOO_MANY_REQUESTS)
}

/// One process per trusted, namespace-selected data connection. It transports
/// bytes only; no user-controlled target address or host path is accepted.
///
/// # Errors
/// Fails when envd is unreachable or the caller disconnects.
#[cfg(target_os = "linux")]
pub async fn relay() -> Result<(), Box<dyn Error>> {
    relay_to(ENVD_ADDRESS).await
}

/// The trusted relay worker connects only to a reserved branch listener in
/// the already chosen VM namespace. Native admission must independently
/// select that namespace and bind this port to the ready branch.
/// # Errors
/// Fails when the planned listener or client is unavailable.
#[cfg(target_os = "linux")]
pub async fn relay_branch(port: BranchRelayPort) -> Result<(), Box<dyn Error>> {
    relay_to(SocketAddrV4::new(GUEST_ADDRESS, port.get())).await
}

#[cfg(target_os = "linux")]
async fn relay_to(address: SocketAddrV4) -> Result<(), Box<dyn Error>> {
    use std::os::fd::AsFd;
    // Tokio's generic stdin starts a non-cancelable blocking read. Dropping
    // that future after guest EOF would still block runtime shutdown and keep
    // stdout open. These are the original anonymous pipes from the host;
    // checked nonblocking registration neither spawns a reader nor accepts TTYs.
    let (input, output) = relay_stdio::pipes(
        std::io::stdin().as_fd().try_clone_to_owned()?,
        std::io::stdout().as_fd().try_clone_to_owned()?,
    )?;
    let stream = tokio::net::TcpStream::connect(SocketAddr::from(address)).await?;
    let (reader, writer) = stream.into_split();
    tunnel::relay(input, output, reader, writer).await?;
    Ok(())
}

#[cfg(test)]
mod port_tests;

#[cfg(all(target_os = "linux", test, feature = "sdk-contract-tests"))]
mod sdk_tests;

#[cfg(test)]
fn fixture_limits() -> TransferLimits {
    // Test data only; formal deployment still supplies and validates all limits.
    TransferLimits {
        file_upload_bytes: 64 * 1024 * 1024,
        file_download_bytes: 96 * 1024 * 1024,
        command_input_bytes: sandproof_data_transport::PROCESS_REQUEST_LIMIT,
        rpc_request_bytes: 64 * 1024,
        rpc_response_bytes: 1024 * 1024,
        max_transfers: 8,
        max_transfers_per_vm: 4,
        control_reserve: 1,
        request_idle_seconds: 5,
        file_idle_seconds: 10,
        write_idle_seconds: 5,
    }
}

#[cfg(unix)]
pub(crate) struct RestoredRequest {
    pub root: std::path::PathBuf,
    pub identity: LifecycleAccessIdentity,
    pub route: sandproof_protocol::checkpoint::restore::RestoreRouteIdentity,
    pub context: AuthenticatedCenterContext,
}

#[cfg(unix)]
pub(crate) async fn handle_internal_restored<H: ControllerHost + Send + 'static>(
    application: Arc<ControllerApplication<H>>,
    gateway: Arc<Gateway>,
    RestoredRequest {
        root,
        identity,
        route,
        context,
    }: RestoredRequest,
    request: Request<Body>,
    verify: crate::facade::RestoreCarrierCheck<H>,
) -> Response<Body> {
    let selection = match request_kind(&request) {
        Ok(kind) => kind,
        Err(status) => return response(status),
    };
    let authorization = Arc::clone(&application);
    handle_prepared(
        move |permit, control| application.spawn_restored_data_relay(permit, control, verify),
        Some(gateway),
        request,
        selection,
        move |kind, _| {
            authorization
                .lifecycle_restored_data_authorization(
                    &root, &identity, &route, &context, kind, verify,
                )
                .map(|(permit, token)| (permit, Some(token)))
                .map_err(Into::into)
        },
    )
    .await
}
