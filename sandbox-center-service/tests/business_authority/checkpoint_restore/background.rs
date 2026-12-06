//! Registered TCP/mTLS and real Redis. The receiver controls the physical
//! host evidence so this can run without an independent KVM lease.
use super::*;
use crate::tls;
use axum::{
    body::Body,
    http::{Request as HttpRequest, Response, StatusCode},
};
use sandproof_api::admission::RequestAdmission;
use sandproof_center_service::{
    CenterApplication, CenterConfig, RegisteredHost, RegisteredHosts, gateway_router,
};
use sandproof_controller_service::application::Clock;
use sandproof_data_transport::TransferLimits;
use sandproof_internal::{
    ClientTls, DataReceiver, InternalClient, InternalServer, LifecycleReceiver, Limits,
    ReceiveError, RegisteredEndpoint, RejectLifecycle, ServerTls,
    checkpoint_restore::{
        RestoreActivationAction, RestoreActivationCall, RestorePhaseAction, RestorePhaseCall,
        RestorePhaseReceipt, RestorePhaseStatus, RestorePreparationAction, RestorePreparationCall,
    },
    diagnostic::RejectTemplateCache,
    lifecycle::CenterPeerRegistration,
    template::{ValidationEvidence, ValidationReceiver, ValidationRequest},
};
use sandproof_protocol::{
    checkpoint::restore::{
        RestoreActivationPermit, RestoreActivationReceipt, RestoreDispatch,
        RestorePreparationReceipt, RestorePreparationStatus, RestoreRouteIdentity,
    },
    internal::NodeIdentity,
    lifecycle::{
        AcceptedLifecycleIntent, AuthenticatedCenterContext, CenterIdentity,
        LifecycleAccessIdentity, ResumeObservation,
    },
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, sync::oneshot};
use tower::ServiceExt;

fn terminal_reader_digest(dispatch: &RestoreDispatch) -> ContentDigest {
    let Action::Restore { checkpoint, .. } = &dispatch.request.action else {
        panic!("expected Restore");
    };
    sandproof_controller_service::CheckpointMaterialReaderReleased {
        operation: dispatch.operation.clone(),
        node: dispatch.carrier.node.clone(),
        checkpoint: checkpoint.as_str().try_into().unwrap(),
        manifest: dispatch.manifest,
        adoption: dispatch.adoption,
    }
    .digest()
    .unwrap()
}

struct FixedClock;
impl Clock for FixedClock {
    fn now_ms(&self) -> Result<i64, PortError> {
        Ok(i64::try_from(NOW).unwrap())
    }
}

#[derive(Default)]
enum PreparationObservation {
    #[default]
    Prepared,
    CleaningUp,
    AdmissionRefusalPending,
    AdmissionRefused,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum TerminalReader {
    #[default]
    Unfenced,
    Fenced,
    Dispatched {
        prepared: Option<ContentDigest>,
        reader: Option<ContentDigest>,
    },
}

#[derive(Default)]
struct HostState {
    original: Option<RestoreDispatch>,
    calls: Vec<RestorePreparationAction>,
    activation: Option<RestoreActivationPermit>,
    activation_calls: Vec<RestoreActivationAction>,
    qualified: bool,
    preparation: PreparationObservation,
    keep_source: Option<RestorePhaseCall>,
    retirement_polls: Vec<bool>,
    source_retired: bool,
    return_reader_release: bool,
    lose_restore_terminal_cas: Option<Arc<reply_loss::ReplyLoss>>,
    ended_before_prepare: Option<sandproof_protocol::lifecycle::TerminalLifecycleObservation>,
    terminal_reader: TerminalReader,
    data_calls: Vec<RestoreRouteIdentity>,
}

impl HostState {
    fn dispatched_terminal_receipt(
        &self,
        dispatch: RestoreDispatch,
        terminal: Box<sandproof_protocol::lifecycle::TerminalLifecycleObservation>,
        expected_prepared: Option<ContentDigest>,
    ) -> Option<RestorePreparationReceipt> {
        let TerminalReader::Dispatched { prepared, reader } = self.terminal_reader else {
            panic!("unexpected dispatched reader request");
        };
        assert_eq!(prepared, expected_prepared);
        assert_eq!(self.ended_before_prepare.as_ref(), Some(terminal.as_ref()));
        reader.map(|reader| RestorePreparationReceipt {
            dispatch,
            status: RestorePreparationStatus::EndedDispatchedAfterTerminal {
                terminal,
                prepared,
                reader,
                evidence: evidence(),
            },
        })
    }
}

struct Receiver {
    state: Arc<Mutex<HostState>>,
    context: AuthenticatedCenterContext,
}

impl LifecycleReceiver for Receiver {
    async fn checkpoint_restore_activation(
        &self,
        call: RestoreActivationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<RestoreActivationReceipt>, ReceiveError> {
        assert_eq!(context, self.context);
        let mut state = self.state.lock().unwrap();
        assert_eq!(state.original.as_ref(), Some(&call.permit.dispatch));
        assert_eq!(call.permit.prepared, evidence());
        state.activation_calls.push(call.action);
        match call.action {
            RestoreActivationAction::Activate => {
                assert!(state.activation.replace(call.permit).is_none());
                Err(ReceiveError::Unavailable)
            }
            RestoreActivationAction::Observe => {
                assert_eq!(state.activation.as_ref(), Some(&call.permit));
                Ok(state.qualified.then(|| RestoreActivationReceipt {
                    permit: call.permit,
                    activated: ContentDigest::from_sha256([31; 32]),
                    listener: ContentDigest::from_sha256([32; 32]),
                    source_revoked: ContentDigest::from_sha256([33; 32]),
                }))
            }
        }
    }
    async fn checkpoint_restore_phase(
        &self,
        call: RestorePhaseCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<RestorePhaseReceipt>, ReceiveError> {
        assert_eq!(context, self.context);
        if let RestorePhaseAction::RetireSource {
            prepared,
            port,
            listener,
            observe_only,
        } = call.action
        {
            let mut state = self.state.lock().unwrap();
            let activation = state.activation.as_ref().unwrap();
            assert!(state.qualified);
            assert_eq!(activation.dispatch, call.dispatch);
            assert_eq!(activation.prepared, prepared);
            assert_eq!(activation.port, port);
            assert_eq!(listener, ContentDigest::from_sha256([32; 32]));
            state.retirement_polls.push(observe_only);
            if !observe_only {
                assert!(!state.source_retired, "lost reply redispatched retirement");
                state.source_retired = true;
                return Err(ReceiveError::Unavailable);
            }
            if !state.source_retired {
                return Ok(None);
            }
            let Action::Restore { checkpoint, .. } = &call.dispatch.request.action else {
                panic!("expected Restore");
            };
            let reader = state.return_reader_release.then(|| {
                sandproof_controller_service::CheckpointMaterialReaderReleased {
                    operation: call.dispatch.operation.clone(),
                    node: call.dispatch.carrier.node.clone(),
                    checkpoint: checkpoint.as_str().try_into().unwrap(),
                    adoption: call.dispatch.adoption,
                    manifest: call.dispatch.manifest,
                }
            });
            return Ok(Some(RestorePhaseReceipt {
                dispatch: call.dispatch,
                status: RestorePhaseStatus::SourceRetired {
                    prepared,
                    port,
                    listener,
                    evidence: ContentDigest::from_sha256([34; 32]),
                    reader,
                },
            }));
        }
        let RestorePhaseAction::KeepSource { refusal } = call.action else {
            return Err(ReceiveError::Conflict);
        };
        let mut state = self.state.lock().unwrap();
        assert!(matches!(
            state.preparation,
            PreparationObservation::CleaningUp
        ));
        assert!(state.activation.is_none());
        assert_eq!(state.original.as_ref(), Some(&call.dispatch));
        assert_eq!(refusal, evidence());
        let Some(first) = &state.keep_source else {
            state.keep_source = Some(call);
            return Err(ReceiveError::Unavailable);
        };
        assert_eq!(first, &call);
        let dispatch = call.dispatch;
        let Action::Restore { checkpoint, .. } = &dispatch.request.action else {
            panic!("expected Restore");
        };
        Ok(Some(RestorePhaseReceipt {
            status: RestorePhaseStatus::SourceResumed {
                refusal,
                listener: evidence(),
                reader: sandproof_controller_service::CheckpointMaterialReaderReleased {
                    operation: dispatch.operation.clone(),
                    node: dispatch.carrier.node.clone(),
                    checkpoint: checkpoint.as_str().try_into().unwrap(),
                    adoption: dispatch.adoption,
                    manifest: dispatch.manifest,
                },
            },
            dispatch,
        }))
    }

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
        state.calls.push(call.action.clone());
        match (&state.original, call.action) {
            (None, RestorePreparationAction::Prepare) => {
                state.original = Some(call.dispatch);
                // The original host effect completed but its ACK is unavailable.
                Err(ReceiveError::Unavailable)
            }
            (Some(original), RestorePreparationAction::Observe) if original == &call.dispatch => {
                let status = match state.preparation {
                    PreparationObservation::Prepared => RestorePreparationStatus::Prepared {
                        prepared: evidence(),
                    },
                    PreparationObservation::CleaningUp => RestorePreparationStatus::CleaningUp {
                        evidence: evidence(),
                    },
                    PreparationObservation::AdmissionRefusalPending => return Ok(None),
                    PreparationObservation::AdmissionRefused => {
                        RestorePreparationStatus::AdmissionRefused {
                            evidence: evidence(),
                        }
                    }
                };
                Ok(Some(RestorePreparationReceipt {
                    dispatch: call.dispatch,
                    status,
                }))
            }
            (_, RestorePreparationAction::ObserveEndedBeforePrepare) => {
                assert_eq!(state.original.as_ref(), Some(&call.dispatch));
                if state.terminal_reader != TerminalReader::Unfenced
                    && state.ended_before_prepare.is_some()
                {
                    return Ok(None);
                }
                let terminal = state
                    .ended_before_prepare
                    .clone()
                    .ok_or(ReceiveError::Unavailable)?;
                if let Some(proxy) = state.lose_restore_terminal_cas.take() {
                    // The protected reply precedes one read reaffirmation,
                    // then the exact terminal CAS whose ACK must be lost.
                    proxy.lose_after(1);
                }
                Ok(Some(RestorePreparationReceipt {
                    dispatch: call.dispatch,
                    status: RestorePreparationStatus::EndedBeforePrepare {
                        terminal: Box::new(terminal),
                    },
                }))
            }
            (Some(original), RestorePreparationAction::FinishFencedAfterTerminal { terminal })
                if original == &call.dispatch =>
            {
                if matches!(state.terminal_reader, TerminalReader::Dispatched { .. }) {
                    return Ok(None);
                }
                let witness = state.ended_before_prepare.as_ref().unwrap();
                let reader = if witness == terminal.as_ref() {
                    terminal_reader_digest(&call.dispatch)
                } else {
                    evidence()
                };
                if let Some(proxy) = state.lose_restore_terminal_cas.take() {
                    proxy.lose_after(1);
                }
                Ok(Some(RestorePreparationReceipt {
                    dispatch: call.dispatch,
                    status: RestorePreparationStatus::EndedFencedBeforePrepare {
                        terminal,
                        reader,
                        evidence: evidence(),
                    },
                }))
            }
            (
                Some(original),
                RestorePreparationAction::FinishDispatchedAfterTerminal {
                    terminal,
                    expected_prepared,
                },
            ) if original == &call.dispatch => {
                Ok(state.dispatched_terminal_receipt(call.dispatch, terminal, expected_prepared))
            }
            (None, RestorePreparationAction::Observe) => Ok(None),
            _ => panic!("unexpected physical resend or changed original restore"),
        }
    }
}

impl DataReceiver for Receiver {
    async fn receive_restored_data(
        &self,
        parent: LifecycleAccessIdentity,
        route: RestoreRouteIdentity,
        context: AuthenticatedCenterContext,
        request: HttpRequest<Body>,
    ) -> Response<Body> {
        assert_eq!(context, self.context);
        let mut state = self.state.lock().unwrap();
        let permit = state.activation.as_ref().unwrap();
        assert!(state.qualified);
        assert_eq!(parent, permit.dispatch.carrier);
        assert_eq!(route.operation, permit.dispatch.operation);
        assert_eq!(route.execution, permit.dispatch.candidate);
        assert_eq!(route.port, permit.port);
        assert_eq!(request.uri().path(), "/health");
        assert!(!request.headers().contains_key("x-access-token"));
        assert!(!request.headers().contains_key("e2b-sandbox-port"));
        state.data_calls.push(route);
        Response::new(Body::empty())
    }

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

fn transfer_limits() -> TransferLimits {
    TransferLimits {
        file_upload_bytes: 64 * 1024,
        file_download_bytes: 64 * 1024,
        command_input_bytes: 64 * 1024,
        rpc_request_bytes: 64 * 1024,
        rpc_response_bytes: 64 * 1024,
        max_transfers: 4,
        max_transfers_per_vm: 2,
        control_reserve: 1,
        request_idle_seconds: 2,
        file_idle_seconds: 2,
        write_idle_seconds: 2,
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
#[allow(
    clippy::too_many_lines,
    reason = "one original registered restore through preparation, activation and loss"
)]
async fn background_restore_uses_registered_original_after_ack_loss_and_redis_reopen() {
    let mut fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, node, key) = queued_restore(&fixture, &proxy);
    let envelope = authority.snapshot().unwrap();
    let center = envelope.center.center_identity().clone();
    let limit = envelope.required_block_bytes();

    let state = Arc::new(Mutex::new(HostState::default()));
    let (hosts, stop, server) = registered_fixture(node.clone(), center, Arc::clone(&state)).await;
    let admission = Arc::new(RequestAdmission::default());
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
    assert_eq!(
        restarted
            .checkpoint_background_round(&admission, &mut cursor)
            .await,
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(
        &state.lock().unwrap().calls,
        &[
            RestorePreparationAction::Prepare,
            RestorePreparationAction::Observe
        ]
    );
    restarted
        .checkpoint_background_round(&admission, &mut cursor)
        .await
        .unwrap();
    assert!(
        authority
            .public_snapshot()
            .unwrap()
            .restored_routes
            .is_empty()
    );
    state.lock().unwrap().qualified = true;
    restarted
        .checkpoint_background_round(&admission, &mut cursor)
        .await
        .unwrap();
    let route = authority
        .public_snapshot()
        .unwrap()
        .restored_routes
        .pop()
        .unwrap();
    assert_eq!(route.operation, key);
    let restored = restarted
        .get(
            key.owner.as_str(),
            route.execution.session.as_protocol_id().as_str(),
        )
        .unwrap();
    let gateway = gateway_router(
        Arc::clone(&restarted),
        Arc::clone(&admission),
        transfer_limits(),
    )
    .unwrap();
    let request = HttpRequest::builder()
        .uri("/health")
        .header("x-access-token", restored.envd_access_token.as_str())
        .header("e2b-sandbox-port", "1")
        .body(Body::empty())
        .unwrap();
    let response = gateway.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        state.lock().unwrap().data_calls.as_slice(),
        std::slice::from_ref(&route)
    );
    assert_eq!(
        restarted
            .resolve_data_route(&restored.envd_access_token)
            .unwrap()
            .restored,
        Some(route)
    );
    assert_eq!(
        restarted
            .checkpoint_background_round(&admission, &mut cursor)
            .await,
        Err(PortError::OutcomeUnknown)
    );
    let pending = authority.checkpoint_work(&node, &key).unwrap();
    assert!(pending.restore_source_retirement_pending && pending.material_reader_held);
    assert_eq!(state.lock().unwrap().retirement_polls, [true, false]);

    // An older host that can prove source exit but cannot confirm closure of
    // this material reader supplies neither release to the center.
    assert_eq!(
        restarted
            .checkpoint_background_round(&admission, &mut cursor)
            .await,
        Err(PortError::OutcomeUnknown)
    );
    let pending = authority.checkpoint_work(&node, &key).unwrap();
    assert!(pending.restore_source_retirement_pending && pending.material_reader_held);

    state.lock().unwrap().return_reader_release = true;
    restarted
        .checkpoint_background_round(&admission, &mut cursor)
        .await
        .unwrap();
    let complete = authority.checkpoint_work(&node, &key).unwrap();
    assert!(!complete.restore_source_retirement_pending && !complete.material_reader_held);
    assert_eq!(complete.position, pending.position);
    restarted
        .checkpoint_background_round(&admission, &mut cursor)
        .await
        .unwrap();
    assert_eq!(
        state.lock().unwrap().retirement_polls,
        [true, false, true, true]
    );
    assert_eq!(
        state.lock().unwrap().activation_calls,
        [
            RestoreActivationAction::Activate,
            RestoreActivationAction::Observe,
            RestoreActivationAction::Observe
        ]
    );
    stop.send(()).unwrap();
    server.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_failed_prepare_reopens_only_original_after_registered_ack() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, node, key) = queued_restore(&fixture, &proxy);
    let center = authority
        .snapshot()
        .unwrap()
        .center
        .center_identity()
        .clone();
    let state = Arc::new(Mutex::new(HostState {
        preparation: PreparationObservation::CleaningUp,
        ..HostState::default()
    }));
    let (hosts, stop, server) = registered_fixture(node.clone(), center, Arc::clone(&state)).await;
    let admission = RequestAdmission::default();
    let mut cursor = 0;
    let app = application(&authority, hosts);
    assert_eq!(
        app.checkpoint_background_round(&admission, &mut cursor)
            .await,
        Err(PortError::OutcomeUnknown)
    );
    let dispatch = state.lock().unwrap().original.clone().unwrap();
    let get = || {
        app.get(
            key.owner.as_str(),
            dispatch.carrier.session.as_protocol_id().as_str(),
        )
    };
    assert!(matches!(get(), Err(PortError::Busy)));
    app.checkpoint_background_round(&admission, &mut cursor)
        .await
        .unwrap();
    let work = authority.checkpoint_work(&node, &key).unwrap();
    assert_eq!(work.restore_selection, Some(RecoverySelection::KeepSource));
    assert!(work.material_reader_held);
    assert!(state.lock().unwrap().keep_source.is_none());
    assert_eq!(
        app.checkpoint_background_round(&admission, &mut cursor)
            .await,
        Err(PortError::OutcomeUnknown)
    );
    assert!(matches!(get(), Err(PortError::Busy)));
    assert_eq!(
        authority.public_snapshot().unwrap().checkpoint_fences.len(),
        1
    );
    app.checkpoint_background_round(&admission, &mut cursor)
        .await
        .unwrap();
    let current = get().unwrap();
    assert!(
        app.resolve_data_route(&current.envd_access_token)
            .unwrap()
            .restored
            .is_none()
    );
    let work = authority.checkpoint_work(&node, &key).unwrap();
    assert!(!work.material_reader_held);
    assert!(matches!(
        work.position,
        WorkPosition::Completed {
            disposition: HostDisposition::Cleaned {
                reason: Failure::RestoreFailed,
                ..
            },
        }
    ));
    assert_eq!(
        authority.public_snapshot().unwrap().restored_routes.len(),
        0
    );
    assert!(state.lock().unwrap().activation_calls.is_empty());
    stop.send(()).unwrap();
    server.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_preflight_refusal_after_lost_reply_keeps_original_route() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, node, key) = queued_restore(&fixture, &proxy);
    let center = authority
        .snapshot()
        .unwrap()
        .center
        .center_identity()
        .clone();
    let state = Arc::new(Mutex::new(HostState {
        preparation: PreparationObservation::AdmissionRefusalPending,
        ..HostState::default()
    }));
    let (hosts, stop, server) = registered_fixture(node.clone(), center, Arc::clone(&state)).await;
    let admission = RequestAdmission::default();
    let mut cursor = 0;
    let app = application(&authority, hosts);

    assert_eq!(
        app.checkpoint_background_round(&admission, &mut cursor)
            .await,
        Err(PortError::OutcomeUnknown)
    );
    let dispatch = state.lock().unwrap().original.clone().unwrap();
    let get = || {
        app.get(
            key.owner.as_str(),
            dispatch.carrier.session.as_protocol_id().as_str(),
        )
    };
    assert!(matches!(get(), Err(PortError::Busy)));
    assert!(
        authority
            .checkpoint_work(&node, &key)
            .unwrap()
            .material_reader_held
    );

    let queried = authority
        .query_checkpoint_operation(&key.owner, key.window, key.sequence, NOW)
        .unwrap();
    assert_eq!(queried.operation, key);
    assert!(matches!(
        queried.outcome,
        sandproof_protocol::checkpoint::Outcome::Reconciling {}
    ));
    app.checkpoint_background_round(&admission, &mut cursor)
        .await
        .unwrap();
    let unresolved = authority.checkpoint_work(&node, &key).unwrap();
    assert_eq!(unresolved.position, WorkPosition::Claimed);
    assert!(unresolved.material_reader_held);
    assert!(matches!(get(), Err(PortError::Busy)));

    state.lock().unwrap().preparation = PreparationObservation::AdmissionRefused;
    app.checkpoint_background_round(&admission, &mut cursor)
        .await
        .unwrap();
    let public_failure = authority
        .query_checkpoint_operation(&key.owner, key.window, key.sequence, NOW)
        .unwrap();
    assert_eq!(public_failure.operation, key);
    assert!(matches!(
        public_failure.outcome,
        sandproof_protocol::checkpoint::Outcome::Failed {
            reason: Failure::RestoreFailed
        }
    ));
    let work = authority.checkpoint_work(&node, &key).unwrap();
    assert_eq!(work.restore_selection, Some(RecoverySelection::KeepSource));
    assert!(!work.material_reader_held);
    assert!(matches!(work.position, WorkPosition::Completed {
        disposition: HostDisposition::Cleaned { reason: Failure::RestoreFailed, evidence: actual }
    } if actual == evidence()));
    let original = get().unwrap();
    assert!(
        app.resolve_data_route(&original.envd_access_token)
            .unwrap()
            .restored
            .is_none()
    );
    let snapshot = authority.public_snapshot().unwrap();
    assert!(snapshot.checkpoint_fences.is_empty());
    assert!(snapshot.restored_routes.is_empty());
    app.checkpoint_background_round(&admission, &mut cursor)
        .await
        .unwrap();
    {
        let observed = state.lock().unwrap();
        assert_eq!(
            observed.calls,
            [
                RestorePreparationAction::Prepare,
                RestorePreparationAction::Observe,
                RestorePreparationAction::Observe
            ]
        );
        assert!(observed.keep_source.is_none());
        assert!(observed.activation_calls.is_empty());
    }
    stop.send(()).unwrap();
    server.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claimed_restore_ends_from_protected_no_prepare_receipt_after_redis_restart() {
    assert_claimed_terminal_receipt(TerminalReader::Unfenced).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claimed_fenced_restore_settles_original_reader_once_after_redis_restart() {
    assert_claimed_terminal_receipt(TerminalReader::Fenced).await;
}

#[allow(
    clippy::too_many_lines,
    reason = "one original Restore crosses authenticated host observation, Redis reply loss and restart"
)]
async fn assert_claimed_terminal_receipt(terminal_reader: TerminalReader) {
    use sandproof_protocol::lifecycle::PublicDestroyRequest;

    let mut fixture = Engine::new();
    let proxy = Arc::new(reply_loss::ReplyLoss::new(fixture.address));
    let (mut authority, node, key) = queued_restore(&fixture, &proxy);
    let envelope = authority.snapshot().unwrap();
    let center = envelope.center.center_identity().clone();
    let limit = envelope.required_block_bytes();
    let (dispatch, poll) = authority.checkpoint_restore_dispatch(&node, &key).unwrap();
    assert_eq!(
        poll,
        sandproof_protocol::checkpoint::restore::RestorePoll::Start
    );
    let Action::Restore { checkpoint, .. } = &dispatch.request.action else {
        panic!()
    };
    let saved = authority
        .query_checkpoint(&key.owner, checkpoint, NOW)
        .unwrap();
    let destroy = authority
        .accept_public_destroy(
            &key.owner,
            dispatch.carrier.session.clone(),
            &PublicDestroyRequest {
                window: key.window,
                sequence: 3.try_into().unwrap(),
                expected_version: dispatch.carrier.accepted_version,
            },
        )
        .unwrap();
    let terminal = cleaned_observation(&destroy);
    authority
        .accept_lifecycle_terminal_observation(&terminal, NOW)
        .unwrap();
    let plan = authority.checkpoint_work(&node, &key).unwrap().plan;
    assert_eq!(
        authority.observe_checkpoint_operation(
            &node,
            &CheckpointReceipt {
                plan: plan.clone(),
                disposition: HostDisposition::Cleaned {
                    reason: Failure::TargetEnded,
                    evidence: evidence()
                },
            },
            NOW
        ),
        Err(PortError::Conflict)
    );
    let state = Arc::new(Mutex::new(HostState {
        original: Some(dispatch.clone()),
        terminal_reader,
        ..HostState::default()
    }));
    let (hosts, stop, server) = registered_fixture(node.clone(), center, Arc::clone(&state)).await;
    let admission = RequestAdmission::default();
    let mut cursor = 0;
    let original = application(&authority, hosts.clone());

    // Old host / unknown observation must leave the same claim and B pin.
    assert_eq!(
        original
            .checkpoint_background_round(&admission, &mut cursor)
            .await,
        Err(PortError::OutcomeUnknown)
    );
    assert!(
        authority
            .checkpoint_work(&node, &key)
            .unwrap()
            .material_reader_held
    );

    // A structurally valid but different Destroy from the original peer is
    // insufficient. Center compares its independently committed exact key.
    let mut foreign = terminal.clone();
    foreign.request.request.binding.key.sequence = 4.try_into().unwrap();
    assert!(dispatch.matches_terminal(&foreign));
    state.lock().unwrap().ended_before_prepare = Some(foreign);
    assert_eq!(
        original
            .checkpoint_background_round(&admission, &mut cursor)
            .await,
        Err(PortError::Conflict)
    );
    assert!(
        authority
            .checkpoint_work(&node, &key)
            .unwrap()
            .material_reader_held
    );

    let before = fixture.durable_block().1;
    {
        let mut host = state.lock().unwrap();
        host.ended_before_prepare = Some(terminal);
        host.lose_restore_terminal_cas = Some(Arc::clone(&proxy));
    }
    assert_eq!(
        original
            .checkpoint_background_round(&admission, &mut cursor)
            .await,
        Err(PortError::OutcomeUnknown)
    );
    assert_ne!(
        fixture.durable_block().1,
        before,
        "the terminal decision reached Redis before its lost ACK"
    );
    let expected_calls = match terminal_reader {
        TerminalReader::Unfenced => 3,
        TerminalReader::Fenced => 5,
        TerminalReader::Dispatched { .. } => unreachable!(),
    };
    assert_eq!(state.lock().unwrap().calls.len(), expected_calls);
    drop(original);
    drop(authority);
    fixture.stop();
    fixture.start();
    let (ledger, _) = RedisLedger::open(
        engine::endpoint(proxy.address),
        Engine::config(limit),
        fixture.lease(),
    )
    .unwrap();
    let authority = SharedBusinessAuthority::new(CenterAuthority::attach(ledger).unwrap());
    let restarted = application(&authority, hosts);
    restarted
        .checkpoint_background_round(&admission, &mut cursor)
        .await
        .unwrap();
    let result = authority
        .query_checkpoint_operation(&key.owner, key.window, key.sequence, NOW)
        .unwrap();
    assert_eq!(
        result.outcome,
        Outcome::Failed {
            reason: Failure::TargetEnded
        }
    );
    assert!(
        !authority
            .checkpoint_work(&node, &key)
            .unwrap()
            .material_reader_held
    );
    assert_eq!(
        authority
            .query_checkpoint(&key.owner, checkpoint, NOW)
            .unwrap(),
        saved
    );
    assert!(
        authority
            .observe_checkpoint_operation(
                &node,
                &CheckpointReceipt {
                    disposition: prepared(&plan),
                    plan,
                },
                NOW
            )
            .is_err()
    );
    restarted
        .checkpoint_background_round(&admission, &mut cursor)
        .await
        .unwrap();
    assert_eq!(
        state.lock().unwrap().calls.len(),
        expected_calls,
        "the committed key does not redispatch"
    );
    assert_eq!(
        authority
            .query_checkpoint_operation(&key.owner, key.window, key.sequence, NOW)
            .unwrap(),
        result
    );
    assert_eq!(
        state
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|action| matches!(
                action,
                RestorePreparationAction::FinishFencedAfterTerminal { .. }
            ))
            .count(),
        expected_calls - 3,
    );
    stop.send(()).unwrap();
    server.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_dispatched_terminal_settles_exact_reader_through_registered_host() {
    for prepared in [None, Some(evidence())] {
        check_background_dispatched_terminal(prepared).await;
    }
}

async fn check_background_dispatched_terminal(prepared: Option<ContentDigest>) {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, node, key) = queued_restore(&fixture, &proxy);
    let center = authority
        .snapshot()
        .unwrap()
        .center
        .center_identity()
        .clone();
    let (dispatch, terminal) = end_dispatched_restore(&mut authority, &node, &key, prepared);
    let read = || {
        authority
            .query_checkpoint_operation(&key.owner, key.window, key.sequence, NOW)
            .unwrap()
    };
    let before = read();
    let before_work = authority.checkpoint_work(&node, &key).unwrap();
    assert!(before_work.material_reader_held);
    let state = Arc::new(Mutex::new(HostState {
        original: Some(dispatch.clone()),
        ended_before_prepare: Some(terminal),
        terminal_reader: TerminalReader::Dispatched {
            prepared,
            reader: None,
        },
        ..HostState::default()
    }));
    let (hosts, stop, server) = registered_fixture(node.clone(), center, Arc::clone(&state)).await;
    let app = application(&authority, hosts);
    let admission = RequestAdmission::default();
    let mut cursor = 0;
    app.checkpoint_background_round(&admission, &mut cursor)
        .await
        .unwrap();
    assert!(
        authority
            .checkpoint_work(&node, &key)
            .unwrap()
            .material_reader_held
    );
    state.lock().unwrap().terminal_reader = TerminalReader::Dispatched {
        prepared,
        reader: Some(ContentDigest::from_sha256([67; 32])),
    };
    assert_eq!(
        app.checkpoint_background_round(&admission, &mut cursor)
            .await,
        Err(PortError::Conflict)
    );
    assert_eq!(read(), before);
    assert!(
        authority
            .checkpoint_work(&node, &key)
            .unwrap()
            .material_reader_held
    );
    state.lock().unwrap().terminal_reader = TerminalReader::Dispatched {
        prepared,
        reader: Some(terminal_reader_digest(&dispatch)),
    };
    app.checkpoint_background_round(&admission, &mut cursor)
        .await
        .unwrap();
    let after = read();
    assert_eq!(
        after.outcome,
        Outcome::Failed {
            reason: Failure::TargetEnded
        }
    );
    assert!(
        !authority
            .checkpoint_work(&node, &key)
            .unwrap()
            .material_reader_held
    );
    if prepared.is_some() {
        assert_eq!(after, before);
    }
    let resolved = state.lock().unwrap().calls.len();
    assert_eq!(resolved, if prepared.is_some() { 3 } else { 9 });
    app.checkpoint_background_round(&admission, &mut cursor)
        .await
        .unwrap();
    assert_eq!(state.lock().unwrap().calls.len(), resolved);
    stop.send(()).unwrap();
    server.await.unwrap();
}

fn end_dispatched_restore(
    authority: &mut SharedBusinessAuthority,
    node: &NodeIdentity,
    key: &OperationKey,
    prepared: Option<ContentDigest>,
) -> (
    RestoreDispatch,
    sandproof_protocol::lifecycle::TerminalLifecycleObservation,
) {
    use sandproof_protocol::lifecycle::PublicDestroyRequest;
    let (dispatch, _) = authority.checkpoint_restore_dispatch(node, key).unwrap();
    if prepared.is_some() {
        let plan = authority.checkpoint_work(node, key).unwrap().plan;
        authority
            .reconcile_restore_selection(
                node,
                &CheckpointReceipt {
                    disposition: super::prepared(&plan),
                    plan,
                },
                NOW,
            )
            .unwrap();
        authority
            .checkpoint_restore_activation_dispatch(node, key, NOW)
            .unwrap();
    }
    let destroy = authority
        .accept_public_destroy(
            &key.owner,
            dispatch.carrier.session.clone(),
            &PublicDestroyRequest {
                window: key.window,
                sequence: 3.try_into().unwrap(),
                expected_version: dispatch.carrier.accepted_version,
            },
        )
        .unwrap();
    let terminal = cleaned_observation(&destroy);
    authority
        .accept_lifecycle_terminal_observation(&terminal, NOW)
        .unwrap();
    (dispatch, terminal)
}
