//! Registered TCP/mTLS and real Redis. The receiver controls the physical
//! host evidence so this can run without an independent KVM lease.
use super::*;
use sandproof_api::admission::RequestAdmission;
use sandproof_center_service::{CenterApplication, CenterConfig, RegisteredHost, RegisteredHosts};
use sandproof_controller_service::application::Clock;
use sandproof_internal::{
    ClientTls, DataReceiver, InternalClient, InternalServer, LifecycleReceiver, Limits,
    ReceiveError, RegisteredEndpoint, RejectLifecycle, ServerTls,
    checkpoint_restore::{RestorePreparationAction, RestorePreparationCall},
    diagnostic::RejectTemplateCache,
    lifecycle::CenterPeerRegistration,
    template::{ValidationEvidence, ValidationReceiver, ValidationRequest},
};
use sandproof_protocol::{
    checkpoint::restore::{RestoreDispatch, RestorePreparationReceipt, RestorePreparationStatus},
    internal::NodeIdentity,
    lifecycle::{
        AcceptedLifecycleIntent, AuthenticatedCenterContext, CenterIdentity, ResumeObservation,
    },
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, sync::oneshot};

#[path = "../../../../sandbox-internal/tests/support/tls.rs"]
mod tls;

struct FixedClock;
impl Clock for FixedClock {
    fn now_ms(&self) -> Result<i64, PortError> {
        Ok(i64::try_from(NOW).unwrap())
    }
}

#[derive(Default)]
struct HostState {
    original: Option<RestoreDispatch>,
    calls: Vec<RestorePreparationAction>,
}

struct Receiver {
    state: Arc<Mutex<HostState>>,
    context: AuthenticatedCenterContext,
}

impl LifecycleReceiver for Receiver {
    async fn observe_resume(
        &self,
        _: AcceptedLifecycleIntent,
        _: AuthenticatedCenterContext,
    ) -> Result<ResumeObservation, ReceiveError> {
        Err(ReceiveError::Unavailable)
    }

    async fn checkpoint_restore(
        &self,
        call: RestorePreparationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<RestorePreparationReceipt>, ReceiveError> {
        assert_eq!(context, self.context);
        let mut state = self.state.lock().unwrap();
        state.calls.push(call.action);
        match (&state.original, call.action) {
            (None, RestorePreparationAction::Prepare) => {
                state.original = Some(call.dispatch);
                // The original host effect completed but its ACK is unavailable.
                Err(ReceiveError::Unavailable)
            }
            (Some(original), RestorePreparationAction::Observe) if original == &call.dispatch => {
                Ok(Some(RestorePreparationReceipt {
                    dispatch: call.dispatch,
                    status: RestorePreparationStatus::Prepared {
                        prepared: evidence(),
                    },
                }))
            }
            (None, RestorePreparationAction::Observe) => Ok(None),
            _ => panic!("unexpected physical resend or changed original restore"),
        }
    }
}

impl DataReceiver for Receiver {
    async fn receive_data(
        &self,
        identity: sandproof_protocol::lifecycle::LifecycleAccessIdentity,
        context: AuthenticatedCenterContext,
        request: axum::http::Request<axum::body::Body>,
    ) -> axum::http::Response<axum::body::Body> {
        RejectLifecycle
            .receive_data(identity, context, request)
            .await
    }
}

impl ValidationReceiver for Receiver {
    async fn validation_evidence(
        &self,
        request: ValidationRequest,
        context: AuthenticatedCenterContext,
    ) -> Result<ValidationEvidence, ReceiveError> {
        RejectLifecycle.validation_evidence(request, context).await
    }
}

async fn registered_fixture(
    node: NodeIdentity,
    center: CenterIdentity,
    state: Arc<Mutex<HostState>>,
) -> (
    RegisteredHosts,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let certificates = tls::certificates();
    let limits = Limits::new(2, Duration::from_secs(5), Duration::from_secs(10)).unwrap();
    let server = InternalServer::new(
        ServerTls::new(
            certificates.host.material(),
            vec![certificates.ca.der().clone()],
            vec![certificates.center.pin()],
        )
        .unwrap(),
        node.clone(),
        limits,
        RejectTemplateCache::new(Receiver {
            state,
            context: AuthenticatedCenterContext::from_verified_peer_registration(
                center.clone(),
                node.clone(),
            ),
        }),
    )
    .with_center_peer(
        CenterPeerRegistration::new(center, node.clone(), vec![certificates.center.pin()]).unwrap(),
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = RegisteredEndpoint::new(
        listener.local_addr().unwrap(),
        "host.test".into(),
        node.clone(),
    )
    .unwrap();
    let client = InternalClient::new(
        ClientTls::new(
            certificates.center.material(),
            vec![certificates.ca.der().clone()],
            vec![certificates.host.pin()],
        )
        .unwrap(),
        endpoint,
        limits,
    );
    let hosts = RegisteredHosts::new(
        vec![RegisteredHost {
            identity: node,
            client,
        }],
        tokio::runtime::Handle::current(),
    )
    .unwrap();
    let (stop, shutdown) = oneshot::channel();
    let task = tokio::spawn(async move {
        server.serve(listener, shutdown).await.unwrap();
    });
    (hosts, stop, task)
}

fn application(
    authority: &SharedBusinessAuthority,
    hosts: RegisteredHosts,
) -> Arc<
    CenterApplication<
        SharedBusinessAuthority,
        RegisteredHosts,
        impl sandproof_center_service::TemplateProvider,
    >,
> {
    Arc::new(
        CenterApplication::new(
            authority.clone(),
            hosts,
            templates::template_provider(authority),
            CenterConfig {
                domain: "sandbox.test".into(),
                max_timeout_secs: 300,
                max_lifetime_secs: 300,
                startup_timeout_secs: 1,
                reply_timeout: Duration::from_millis(200),
                poll_interval: Duration::from_millis(1),
                public_ipv4_enabled: false,
            },
            &[7; 32],
        )
        .unwrap()
        .with_clock(Arc::new(FixedClock)),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_restore_uses_registered_original_after_ack_loss_and_redis_reopen() {
    let mut fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, node, key) = queued_restore(&fixture, &proxy);
    let envelope = authority.snapshot().unwrap();
    let center = envelope.center.center_identity().clone();
    let limit = envelope.required_block_bytes();

    let state = Arc::new(Mutex::new(HostState::default()));
    let (hosts, stop, server) = registered_fixture(node.clone(), center, Arc::clone(&state)).await;
    let admission = RequestAdmission::default();
    let mut cursor = 0;
    let first = application(&authority, hosts.clone());
    assert_eq!(
        first
            .checkpoint_background_round(&admission, &mut cursor)
            .await,
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(
        authority.checkpoint_work(&node, &key).unwrap().position,
        WorkPosition::Claimed
    );
    drop(first);
    drop(authority);
    fixture.stop();
    fixture.start();
    let (ledger, _) = RedisLedger::open(
        engine::endpoint(proxy.address),
        Engine::config(limit),
        fixture.lease(),
    )
    .unwrap();
    let mut authority = SharedBusinessAuthority::new(CenterAuthority::attach(ledger).unwrap());
    let restarted = application(&authority, hosts);
    restarted
        .checkpoint_background_round(&admission, &mut cursor)
        .await
        .unwrap();
    let work = authority.checkpoint_work(&node, &key).unwrap();
    assert_eq!(
        work.restore_selection,
        Some(RecoverySelection::UseReplacement)
    );
    assert!(work.material_reader_held);
    assert_eq!(
        authority.public_snapshot().unwrap().checkpoint_fences.len(),
        1
    );
    restarted
        .checkpoint_background_round(&admission, &mut cursor)
        .await
        .unwrap();
    assert_eq!(
        &state.lock().unwrap().calls,
        &[
            RestorePreparationAction::Prepare,
            RestorePreparationAction::Observe
        ]
    );
    stop.send(()).unwrap();
    server.await.unwrap();
}
