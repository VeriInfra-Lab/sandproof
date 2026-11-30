//! TCP and pinned mutual TLS with a controlled receiver.
use axum::body::Body;
use hyper::{Request, Response};
use sandproof_internal::{
    ClientTls, DataReceiver, InternalClient, InternalServer, LifecycleReceiver, Limits,
    ReceiveError, RegisteredEndpoint, RejectLifecycle, ServerTls, TransportError,
    checkpoint_preparation::{
        GuestTarget, GuestTargetKind, PreparationAction, PreparationCall, PreparationCandidate,
        PreparationKind, PreparationPlan, PreparationReply, PreparationStatus,
    },
    diagnostic::RejectTemplateCache,
    lifecycle::CenterPeerRegistration,
    template::{ValidationEvidence, ValidationReceiver, ValidationRequest},
};
use sandproof_protocol::{
    checkpoint::{
        Action, Request as CheckpointRequest, TargetExecution, TargetId, TargetPrecondition,
        host::{SaveAdoption, SaveCall, SaveDispatch, SaveIntent},
    },
    internal::NodeIdentity,
    lifecycle::{
        AcceptedLifecycleIntent, AuthenticatedCenterContext, CenterIdentity, ContentDigest,
        LifecycleAccessIdentity, OperationKey, PROTOCOL_VERSION, ResumeObservation,
    },
};
use std::{
    num::NonZeroU64,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, sync::oneshot};

#[path = "support/tls.rs"]
mod tls;

fn node() -> NodeIdentity {
    NodeIdentity {
        deployment_id: "deployment".try_into().unwrap(),
        node_id: "host-a".try_into().unwrap(),
        node_generation: 1.try_into().unwrap(),
    }
}

fn center() -> CenterIdentity {
    CenterIdentity {
        deployment: node().deployment_id,
        center: "primary".try_into().unwrap(),
    }
}

fn digest(byte: u8) -> ContentDigest {
    ContentDigest::from_sha256([byte; 32])
}

fn call() -> PreparationCall {
    let operation = OperationKey {
        deployment: node().deployment_id,
        owner: "owner-a".try_into().unwrap(),
        window: 1.try_into().unwrap(),
        sequence: 3.try_into().unwrap(),
    };
    let carrier = LifecycleAccessIdentity {
        protocol_version: PROTOCOL_VERSION,
        center: center(),
        node: node(),
        session: "session-a".try_into().unwrap(),
        operation: OperationKey {
            sequence: 1.try_into().unwrap(),
            ..operation.clone()
        },
        accepted_version: 2,
        incarnation: 11.try_into().unwrap(),
    };
    PreparationCall {
        action: PreparationAction::Prepare,
        plan: PreparationPlan {
            kind: PreparationKind::Restore,
            operation,
            carrier,
            original_prepare: digest(1),
            checkpoint: "checkpoint-a".try_into().unwrap(),
            manifest: digest(2),
            adoption: digest(3),
            runtime_id: "vm-a".try_into().unwrap(),
            runtime_generation: NonZeroU64::new(11).unwrap(),
            scope: "workspace".try_into().unwrap(),
            max_material_bytes: NonZeroU64::new(1_048_576).unwrap(),
            candidates: vec![PreparationCandidate {
                operation_id: "restore-a".try_into().unwrap(),
                candidate_id: "candidate-a".try_into().unwrap(),
                target: GuestTarget {
                    session_id: "session-a".try_into().unwrap(),
                    kind: GuestTargetKind::Session,
                    target_id: "session-a".try_into().unwrap(),
                    generation: NonZeroU64::new(2).unwrap(),
                },
            }],
        },
    }
}

fn save_call(preparation: &PreparationCall) -> SaveCall {
    let parent = preparation.plan.carrier.clone();
    let mut operation = preparation.plan.operation.clone();
    operation.sequence = 2.try_into().unwrap();
    SaveCall {
        observe: false,
        dispatch: SaveDispatch {
            intent: SaveIntent {
                request: CheckpointRequest {
                    protocol_version: sandproof_protocol::checkpoint::PROTOCOL_VERSION,
                    window: operation.window,
                    sequence: operation.sequence,
                    action: Action::Checkpoint {
                        expected: TargetPrecondition {
                            execution: TargetExecution {
                                target: TargetId::Original {
                                    session: parent.session.clone(),
                                },
                                session: parent.session.clone(),
                                incarnation: parent.incarnation,
                                generation: NonZeroU64::new(1).unwrap(),
                            },
                            version: 1,
                        },
                        retention_ms: None,
                    },
                },
                operation,
                node: parent.node.clone(),
                checkpoint: "checkpoint-a".try_into().unwrap(),
                template_revision: "training".try_into().unwrap(),
                scope: preparation.plan.scope.clone(),
                storage_bytes: NonZeroU64::new(1024).unwrap(),
                lifecycle_version: parent.accepted_version,
                checkpoint_expires_at_ms: 360_000,
                physical_parents: vec![],
            },
            parent,
        },
    }
}

#[derive(Default)]
struct State {
    claimed: Option<PreparationPlan>,
    prepared: bool,
    applied: u8,
    observed: u8,
    saved: u8,
}

struct Receiver(Arc<Mutex<State>>);

impl LifecycleReceiver for Receiver {
    async fn observe_resume(
        &self,
        _: AcceptedLifecycleIntent,
        _: AuthenticatedCenterContext,
    ) -> Result<ResumeObservation, ReceiveError> {
        Err(ReceiveError::Unavailable)
    }

    async fn checkpoint_save(
        &self,
        call: SaveCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<SaveAdoption>, ReceiveError> {
        assert_eq!(
            context,
            AuthenticatedCenterContext::from_verified_peer_registration(center(), node())
        );
        self.0.lock().unwrap().saved += 1;
        let intent = call.dispatch.intent;
        let physical_parents = intent.physical_parents.clone();
        Ok(Some(SaveAdoption {
            intent,
            manifest: digest(2),
            adoption: digest(3),
            reserved_bytes: NonZeroU64::new(1024).unwrap(),
            physical_parents,
        }))
    }

    async fn checkpoint_preparation(
        &self,
        call: PreparationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<PreparationReply, ReceiveError> {
        assert_eq!(
            context,
            AuthenticatedCenterContext::from_verified_peer_registration(center(), node())
        );
        let mut state = self.0.lock().unwrap();
        if let Some(original) = &state.claimed {
            if original != &call.plan {
                return Err(ReceiveError::Conflict);
            }
        } else if call.action == PreparationAction::Prepare {
            state.claimed = Some(call.plan);
            state.applied += 1;
            // The receiver applied the write before its reply became unavailable.
            return Err(ReceiveError::Unavailable);
        }
        if call.action == PreparationAction::Observe && state.claimed.is_some() {
            state.observed += 1;
            state.prepared = true;
        }
        let result = if state.prepared {
            PreparationStatus::Prepared(vec![digest(9)])
        } else if state.claimed.is_some() {
            PreparationStatus::Unknown(vec![None])
        } else {
            PreparationStatus::Absent
        };
        Ok(PreparationReply {
            original: call,
            result,
        })
    }
}

impl DataReceiver for Receiver {
    async fn receive_data(
        &self,
        identity: LifecycleAccessIdentity,
        context: AuthenticatedCenterContext,
        request: Request<Body>,
    ) -> Response<Body> {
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

#[tokio::test]
async fn registered_tls_preparation_reads_original_after_ambiguous_write() {
    let certificates = tls::certificates();
    let state = Arc::new(Mutex::new(State::default()));
    let limits = Limits::new(2, Duration::from_secs(5), Duration::from_secs(10)).unwrap();
    let server = InternalServer::new(
        ServerTls::new(
            certificates.host.material(),
            vec![certificates.ca.der().clone()],
            vec![certificates.center.pin(), certificates.other.pin()],
        )
        .unwrap(),
        node(),
        limits,
        RejectTemplateCache::new(Receiver(Arc::clone(&state))),
    )
    .with_center_peer(
        CenterPeerRegistration::new(center(), node(), vec![certificates.center.pin()]).unwrap(),
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, shutdown) = oneshot::channel();
    let task = tokio::spawn(async move { server.serve(listener, shutdown).await });
    let client = |identity: &tls::Identity| {
        InternalClient::new(
            ClientTls::new(
                identity.material(),
                vec![certificates.ca.der().clone()],
                vec![certificates.host.pin()],
            )
            .unwrap(),
            RegisteredEndpoint::new(address, "host.test".into(), node()).unwrap(),
            limits,
        )
    };
    let mut call = call();
    let save = save_call(&call);
    let foreign = client(&certificates.other);
    assert!(foreign.checkpoint_preparation(&call).await.is_err());
    assert!(foreign.checkpoint_save(&save).await.is_err());
    assert_eq!(state.lock().unwrap().applied, 0);
    assert_eq!(state.lock().unwrap().saved, 0);

    let client = client(&certificates.center);
    let saved = client.checkpoint_save(&save).await.unwrap().unwrap();
    assert_eq!(saved.intent, save.dispatch.intent);
    assert_eq!(
        (saved.manifest, saved.adoption),
        (call.plan.manifest, call.plan.adoption)
    );
    assert!(client.checkpoint_preparation(&call).await.is_err());
    call.action = PreparationAction::Read;
    assert_eq!(
        client.checkpoint_preparation(&call).await.unwrap().result,
        PreparationStatus::Unknown(vec![None])
    );
    let mut changed = call.clone();
    changed.plan.adoption = digest(4);
    assert!(matches!(
        client.checkpoint_preparation(&changed).await,
        Err(TransportError::Rejected)
    ));
    call.action = PreparationAction::Prepare;
    assert_eq!(
        client.checkpoint_preparation(&call).await.unwrap().result,
        PreparationStatus::Unknown(vec![None])
    );
    call.action = PreparationAction::Observe;
    assert_eq!(
        client.checkpoint_preparation(&call).await.unwrap().result,
        PreparationStatus::Prepared(vec![digest(9)])
    );
    call.action = PreparationAction::Read;
    assert_eq!(
        client.checkpoint_preparation(&call).await.unwrap().result,
        PreparationStatus::Prepared(vec![digest(9)])
    );
    {
        let state = state.lock().unwrap();
        assert_eq!((state.applied, state.observed, state.saved), (1, 1, 1));
    }
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
}
