//! TCP and pinned mutual TLS with a controlled receiver.
use axum::body::Body;
use hyper::{Request, Response};
use sandproof_controller_service::application::branching::{
    BranchBatchIdentity, BranchControlAction, BranchControlRequest, BranchTarget,
    historical::{HistoricalPrepareCall, HistoricalPrepareReply, HistoricalPrepareResult},
};
use sandproof_internal::{
    ClientTls, DataReceiver, InternalClient, InternalServer, LifecycleReceiver, Limits,
    ReceiveError, RegisteredEndpoint, RejectLifecycle, ServerTls, TransportError,
    checkpoint_preparation::{
        GuestTarget, GuestTargetKind, PreparationAction, PreparationCall, PreparationCandidate,
        PreparationKind, PreparationPlan, PreparationReply, PreparationStatus,
    },
    checkpoint_restore::{
        RestoreActivationAction, RestoreActivationCall, RestorePhaseAction, RestorePhaseCall,
        RestorePhaseReceipt, RestorePhaseStatus, RestorePreparationAction, RestorePreparationCall,
    },
    checkpoint_retirement::{CheckpointMaterialRetired, CheckpointMaterialRetirement},
    diagnostic::RejectTemplateCache,
    lifecycle::CenterPeerRegistration,
    template::{ValidationEvidence, ValidationReceiver, ValidationRequest},
};
use sandproof_protocol::{
    checkpoint::{
        Action, Request as CheckpointRequest, TargetExecution, TargetId, TargetPrecondition,
        host::{
            ForkReadIntent, SaveAdoption, SaveCall, SaveCleanup, SaveDispatch, SaveIntent,
            SaveOutcome,
        },
        restore::{
            RestoreActivationPermit, RestoreActivationReceipt, RestoreDispatch,
            RestorePreparationReceipt, RestorePreparationStatus,
        },
    },
    internal::NodeIdentity,
    lifecycle::{
        AcceptedLifecycleIntent, AuthenticatedCenterContext, CenterIdentity, ContentDigest,
        ExpectedSession, LifecycleAccessIdentity, LifecycleOperation, LifecycleRequest,
        OperationBinding, OperationKey, PROTOCOL_VERSION, ResumeObservation, RetentionBinding,
        TerminalLifecycleObservation, TerminalStatus,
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
            source_route: None,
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

fn followups(save: &SaveCall) -> (RestorePreparationCall, HistoricalPrepareCall) {
    let intent = &save.dispatch.intent;
    let parent = &save.dispatch.parent;
    let Action::Checkpoint { expected, .. } = &intent.request.action else {
        panic!("expected original save");
    };
    let mut restore_operation = intent.operation.clone();
    restore_operation.sequence = 4.try_into().unwrap();
    let restore = RestorePreparationCall {
        action: RestorePreparationAction::Observe,
        dispatch: RestoreDispatch {
            source_route: None,
            request: CheckpointRequest {
                sequence: restore_operation.sequence,
                action: Action::Restore {
                    expected: expected.clone(),
                    checkpoint: intent.checkpoint.clone(),
                },
                ..intent.request.clone()
            },
            operation: restore_operation,
            carrier: parent.clone(),
            candidate: TargetExecution {
                generation: NonZeroU64::new(2).unwrap(),
                ..expected.execution.clone()
            },
            template_revision: intent.template_revision.clone(),
            manifest: digest(2),
            adoption: digest(3),
            original_prepare: digest(10),
        },
    };
    let mut fork_operation = intent.operation.clone();
    fork_operation.sequence = 5.try_into().unwrap();
    let fork = HistoricalPrepareCall {
        branches: BranchControlRequest {
            parent: parent.clone(),
            operation: fork_operation.clone(),
            batch: BranchBatchIdentity {
                parent: parent.session.clone(),
                incarnation: parent.incarnation,
                checkpoint: intent.checkpoint.as_str().try_into().unwrap(),
                batch: "fork-a".try_into().unwrap(),
            },
            targets: vec![BranchTarget {
                sandbox: "branch-a".try_into().unwrap(),
                port: 31_001.try_into().unwrap(),
            }],
            action: BranchControlAction::Observe {},
        },
        material: ForkReadIntent {
            destination: parent.clone(),
            reader: fork_operation,
            checkpoint: intent.checkpoint.clone(),
            captured: expected.execution.clone(),
            node: intent.node.clone(),
            template_revision: intent.template_revision.clone(),
            scope: intent.scope.clone(),
            manifest: digest(2),
            adoption: digest(3),
        },
        original_prepare: digest(11),
        selected: vec![],
    };
    (restore, fork)
}

#[derive(Default)]
struct State {
    claimed: Option<PreparationPlan>,
    prepared: bool,
    applied: u8,
    observed: u8,
    saved: u8,
    restored: u8,
    dispatched_terminal: u8,
    terminal_prepared: Option<ContentDigest>,
    selected: Option<RestoreActivationPermit>,
    source_retired: bool,
    source_resumed: Option<RestorePhaseCall>,
    forked: u8,
    retirement: Option<CheckpointMaterialRetirement>,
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

    async fn checkpoint_restore(
        &self,
        call: RestorePreparationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<RestorePreparationReceipt>, ReceiveError> {
        assert_eq!(
            context,
            AuthenticatedCenterContext::from_verified_peer_registration(center(), node())
        );
        let mut state = self.0.lock().unwrap();
        if let RestorePreparationAction::FinishDispatchedAfterTerminal { terminal, .. } =
            call.action
        {
            state.dispatched_terminal += 1;
            return Ok(Some(RestorePreparationReceipt {
                dispatch: call.dispatch,
                status: RestorePreparationStatus::EndedDispatchedAfterTerminal {
                    terminal,
                    prepared: state.terminal_prepared,
                    reader: digest(36),
                    evidence: digest(37),
                },
            }));
        }
        state.restored += 1;
        Ok(Some(RestorePreparationReceipt {
            dispatch: call.dispatch,
            status: RestorePreparationStatus::Prepared {
                prepared: digest(12),
            },
        }))
    }

    async fn checkpoint_restore_activation(
        &self,
        call: RestoreActivationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<RestoreActivationReceipt>, ReceiveError> {
        assert_eq!(
            context,
            AuthenticatedCenterContext::from_verified_peer_registration(center(), node())
        );
        let mut state = self.0.lock().unwrap();
        let Some(original) = &state.selected else {
            if call.action == RestoreActivationAction::Observe {
                return Ok(None);
            }
            state.selected = Some(call.permit);
            return Err(ReceiveError::Unavailable);
        };
        if original != &call.permit {
            return Err(ReceiveError::Conflict);
        }
        Ok(Some(RestoreActivationReceipt {
            permit: call.permit,
            activated: digest(60),
            listener: digest(61),
            source_revoked: digest(63),
        }))
    }

    async fn checkpoint_restore_phase(
        &self,
        call: RestorePhaseCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<RestorePhaseReceipt>, ReceiveError> {
        assert_eq!(
            context,
            AuthenticatedCenterContext::from_verified_peer_registration(center(), node())
        );
        let mut state = self.0.lock().unwrap();
        if let RestorePhaseAction::KeepSource { refusal } = call.action {
            let (expected, _) = followups(&save_call(&self::call()));
            if call.dispatch != expected.dispatch
                || refusal != digest(41)
                || state.selected.is_some()
            {
                return Err(ReceiveError::Conflict);
            }
            if let Some(original) = &state.source_resumed {
                if original != &call {
                    return Err(ReceiveError::Conflict);
                }
            } else {
                state.source_resumed = Some(call);
                // The network caller does not receive the committed host result.
                return Err(ReceiveError::Unavailable);
            }
            let dispatch = call.dispatch;
            return Ok(Some(RestorePhaseReceipt {
                status: RestorePhaseStatus::SourceResumed {
                    refusal,
                    listener: digest(42),
                    reader: sandproof_controller_service::CheckpointMaterialReaderReleased {
                        operation: dispatch.operation.clone(),
                        node: dispatch.carrier.node.clone(),
                        checkpoint: "checkpoint-a".try_into().unwrap(),
                        adoption: dispatch.adoption,
                        manifest: dispatch.manifest,
                    },
                },
                dispatch,
            }));
        }
        let RestorePhaseAction::RetireSource {
            prepared,
            port,
            listener,
            observe_only,
        } = call.action
        else {
            return Err(ReceiveError::Conflict);
        };
        let Some(original) = &state.selected else {
            return Ok(None);
        };
        if original.dispatch != call.dispatch
            || original.prepared != prepared
            || original.port != port
            || listener != digest(61)
        {
            return Err(ReceiveError::Conflict);
        }
        if !state.source_retired {
            if observe_only {
                return Ok(None);
            }
            state.source_retired = true;
            return Err(ReceiveError::Unavailable);
        }
        Ok(Some(RestorePhaseReceipt {
            dispatch: call.dispatch,
            status: RestorePhaseStatus::SourceRetired {
                prepared,
                port,
                listener,
                evidence: digest(62),
                reader: None,
            },
        }))
    }

    async fn historical_prepare(
        &self,
        call: HistoricalPrepareCall,
        context: AuthenticatedCenterContext,
    ) -> Result<HistoricalPrepareReply, ReceiveError> {
        assert_eq!(
            context,
            AuthenticatedCenterContext::from_verified_peer_registration(center(), node())
        );
        self.0.lock().unwrap().forked += 1;
        Ok(HistoricalPrepareReply {
            original: call,
            result: HistoricalPrepareResult::Prepared {
                receipts: vec![digest(13)],
            },
        })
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
            whole_root_material: None,
        }))
    }

    async fn checkpoint_retirement(
        &self,
        permit: CheckpointMaterialRetirement,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<CheckpointMaterialRetired>, ReceiveError> {
        assert_eq!(
            context,
            AuthenticatedCenterContext::from_verified_peer_registration(center(), node())
        );
        let mut state = self.0.lock().unwrap();
        if let Some(original) = &state.retirement {
            if original != &permit {
                return Err(ReceiveError::Conflict);
            }
            return Ok(Some(CheckpointMaterialRetired {
                retirement: permit,
                released_bytes: 1024,
            }));
        }
        state.retirement = Some(permit);
        // Lose the first result after committing the exact input.
        Err(ReceiveError::Unavailable)
    }

    async fn checkpoint_save_outcome(
        &self,
        call: SaveCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<SaveOutcome>, ReceiveError> {
        if !call.observe {
            return self
                .checkpoint_save(call, context)
                .await
                .map(|reply| reply.map(SaveOutcome::Adopted));
        }
        assert_eq!(
            context,
            AuthenticatedCenterContext::from_verified_peer_registration(center(), node())
        );
        Ok(Some(SaveOutcome::Cleanup(SaveCleanup {
            intent: call.dispatch.intent,
            manifest: digest(8),
            host_cleanup: digest(9),
            guest: None,
        })))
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

async fn check_dispatched_terminal(
    client: &InternalClient,
    foreign: &InternalClient,
    restore: &RestorePreparationCall,
    state: &Mutex<State>,
) {
    let carrier = &restore.dispatch.carrier;
    let terminal = TerminalLifecycleObservation {
        request: AcceptedLifecycleIntent {
            request: LifecycleRequest {
                binding: OperationBinding {
                    protocol_version: PROTOCOL_VERSION,
                    node: carrier.node.clone(),
                    session: carrier.session.clone(),
                    key: OperationKey {
                        sequence: 7.try_into().unwrap(),
                        ..carrier.operation.clone()
                    },
                    expected: ExpectedSession::Version(carrier.accepted_version),
                },
                operation: LifecycleOperation::Destroy {},
            },
            accepted_version: carrier.accepted_version + 1,
            center: carrier.center.clone(),
            retention: RetentionBinding {
                slot: 1,
                window: 1.try_into().unwrap(),
            },
        },
        status: TerminalStatus::Cleaned,
    };
    let call = |terminal: TerminalLifecycleObservation, expected_prepared| RestorePreparationCall {
        dispatch: restore.dispatch.clone(),
        action: RestorePreparationAction::FinishDispatchedAfterTerminal {
            terminal: Box::new(terminal),
            expected_prepared,
        },
    };

    let unknown = call(terminal.clone(), None);
    assert!(foreign.checkpoint_restore(&unknown).await.is_err());
    let mut other = terminal.clone();
    other.request.request.binding.key.owner = "foreign-owner".try_into().unwrap();
    assert!(client.checkpoint_restore(&call(other, None)).await.is_err());
    assert!(
        client
            .checkpoint_restore(&call(terminal.clone(), Some(digest(0))))
            .await
            .is_err()
    );
    assert_eq!(state.lock().unwrap().dispatched_terminal, 0);
    let received = client.checkpoint_restore(&unknown).await.unwrap().unwrap();
    assert_eq!(received.dispatch, unknown.dispatch);
    assert_eq!(
        received.status,
        RestorePreparationStatus::EndedDispatchedAfterTerminal {
            terminal: Box::new(terminal.clone()),
            prepared: None,
            reader: digest(36),
            evidence: digest(37),
        }
    );
    state.lock().unwrap().terminal_prepared = Some(digest(12));
    let known = call(terminal.clone(), Some(digest(12)));
    assert_eq!(
        client
            .checkpoint_restore(&known)
            .await
            .unwrap()
            .unwrap()
            .status,
        RestorePreparationStatus::EndedDispatchedAfterTerminal {
            terminal: Box::new(terminal.clone()),
            prepared: Some(digest(12)),
            reader: digest(36),
            evidence: digest(37),
        },
    );
    assert!(
        client
            .checkpoint_restore(&call(terminal, Some(digest(13))))
            .await
            .is_err()
    );
    assert_eq!(state.lock().unwrap().dispatched_terminal, 3);
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one registered mTLS connection exercises compatible typed replies and original replay"
)]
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
    let (restore, fork) = followups(&save);
    let retirement = CheckpointMaterialRetirement {
        saving_operation: save.dispatch.intent.operation.clone(),
        host: node(),
        checkpoint: call.plan.checkpoint.clone(),
        manifest: call.plan.manifest,
        adoption: call.plan.adoption,
        cutoff: sandproof_controller_service::CheckpointMaterialCutoff::Expired { at_ms: 10 },
    };
    let foreign = client(&certificates.other);
    assert!(foreign.checkpoint_preparation(&call).await.is_err());
    assert!(foreign.checkpoint_save(&save).await.is_err());
    assert!(foreign.checkpoint_retirement(&retirement).await.is_err());
    assert!(state.lock().unwrap().retirement.is_none());
    assert_eq!(state.lock().unwrap().applied, 0);
    assert_eq!(state.lock().unwrap().saved, 0);
    assert!(foreign.checkpoint_restore(&restore).await.is_err());
    let selected = RestoreActivationCall {
        permit: RestoreActivationPermit {
            dispatch: restore.dispatch.clone(),
            prepared: digest(12),
            port: 31_099.try_into().unwrap(),
        },
        action: RestoreActivationAction::Activate,
    };
    assert!(
        foreign
            .checkpoint_restore_activation(&selected)
            .await
            .is_err()
    );
    assert!(state.lock().unwrap().selected.is_none());
    assert!(foreign.historical_prepare(&fork).await.is_err());
    {
        let state = state.lock().unwrap();
        assert_eq!((state.restored, state.forked), (0, 0));
    }

    let client = client(&certificates.center);
    let saved = client.checkpoint_save(&save).await.unwrap().unwrap();
    assert_eq!(saved.intent, save.dispatch.intent);
    assert_eq!(
        (saved.manifest, saved.adoption),
        (call.plan.manifest, call.plan.adoption)
    );
    assert_eq!(
        serde_json::to_vec(&saved).unwrap(),
        serde_json::to_vec(&SaveOutcome::Adopted(saved)).unwrap(),
    );
    let mut observe = SaveCall {
        observe: true,
        ..save.clone()
    };
    observe.dispatch.intent.request.sequence = 4.try_into().unwrap();
    observe.dispatch.intent.operation.sequence = observe.dispatch.intent.request.sequence;
    let expected = SaveOutcome::Cleanup(SaveCleanup {
        intent: observe.dispatch.intent.clone(),
        manifest: digest(8),
        host_cleanup: digest(9),
        guest: None,
    });
    assert_eq!(
        client.checkpoint_save_outcome(&observe).await.unwrap(),
        Some(expected)
    );
    assert!(foreign.checkpoint_save_outcome(&observe).await.is_err());
    assert!(matches!(
        client.checkpoint_save(&observe).await,
        Err(TransportError::InvalidResponse)
    ));
    let rollback = RestorePhaseCall {
        dispatch: restore.dispatch.clone(),
        action: RestorePhaseAction::KeepSource {
            refusal: digest(41),
        },
    };
    assert!(foreign.checkpoint_restore_phase(&rollback).await.is_err());
    assert!(state.lock().unwrap().source_resumed.is_none());
    assert!(client.checkpoint_restore_phase(&rollback).await.is_err());
    let mut wrong_adoption = rollback.clone();
    wrong_adoption.dispatch.adoption = digest(44);
    assert!(matches!(
        client.checkpoint_restore_phase(&wrong_adoption).await,
        Err(TransportError::Rejected)
    ));
    let recovered = client
        .checkpoint_restore_phase(&rollback)
        .await
        .unwrap()
        .unwrap();
    assert!(rollback.accepts(&recovered));
    assert_eq!(state.lock().unwrap().source_resumed, Some(rollback));
    let restored = client.checkpoint_restore(&restore).await.unwrap().unwrap();
    assert_eq!(restored.dispatch, restore.dispatch);
    assert_eq!(
        restored.status,
        RestorePreparationStatus::Prepared {
            prepared: digest(12)
        }
    );
    check_dispatched_terminal(&client, &foreign, &restore, &state).await;
    let forked = client.historical_prepare(&fork).await.unwrap();
    assert_eq!(forked.original, fork);
    assert_eq!(
        forked.result,
        HistoricalPrepareResult::Prepared {
            receipts: vec![digest(13)]
        }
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
        assert_eq!(
            (
                state.applied,
                state.observed,
                state.saved,
                state.restored,
                state.forked
            ),
            (1, 1, 1, 1, 1)
        );
    }
    assert_retirement_replays(&client, &retirement).await;
    assert_restore_phase_replays(&client, &selected).await;
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
}

async fn assert_retirement_replays(client: &InternalClient, permit: &CheckpointMaterialRetirement) {
    let mut wrong_node = permit.clone();
    wrong_node.host.node_id = "host-b".try_into().unwrap();
    assert!(matches!(
        client.checkpoint_retirement(&wrong_node).await,
        Err(TransportError::Rejected)
    ));
    assert!(client.checkpoint_retirement(permit).await.is_err());
    let mut changed = permit.clone();
    changed.adoption = digest(99);
    assert!(matches!(
        client.checkpoint_retirement(&changed).await,
        Err(TransportError::Rejected)
    ));
    let receipt = client.checkpoint_retirement(permit).await.unwrap().unwrap();
    assert_eq!(&receipt.retirement, permit);
    assert_eq!(receipt.released_bytes, 1024);
}

async fn assert_restore_phase_replays(client: &InternalClient, selected: &RestoreActivationCall) {
    let permit = &selected.permit;
    let mut observe = selected.clone();
    observe.action = RestoreActivationAction::Observe;
    assert!(
        client
            .checkpoint_restore_activation(&observe)
            .await
            .unwrap()
            .is_none()
    );
    let mut wrong_node = selected.clone();
    wrong_node.permit.dispatch.carrier.node.node_id = "host-b".try_into().unwrap();
    assert!(matches!(
        client.checkpoint_restore_activation(&wrong_node).await,
        Err(TransportError::Rejected)
    ));
    assert!(
        client
            .checkpoint_restore_activation(selected)
            .await
            .is_err()
    );
    let ready = client
        .checkpoint_restore_activation(&observe)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        ready,
        RestoreActivationReceipt {
            permit: permit.clone(),
            activated: digest(60),
            listener: digest(61),
            source_revoked: digest(63),
        }
    );

    let mut changed = observe.clone();
    changed.permit.dispatch.original_prepare = digest(97);
    assert!(matches!(
        client.checkpoint_restore_activation(&changed).await,
        Err(TransportError::Rejected)
    ));
    let mut wrong_port = observe.clone();
    wrong_port.permit.port = 31_098.try_into().unwrap();
    assert!(matches!(
        client.checkpoint_restore_activation(&wrong_port).await,
        Err(TransportError::Rejected)
    ));

    let retire = RestorePhaseCall::retire_published(&ready, false).unwrap();
    let wrong = RestorePhaseCall {
        dispatch: retire.dispatch.clone(),
        action: RestorePhaseAction::RetireSource {
            prepared: permit.prepared,
            port: permit.port,
            listener: ready.activated,
            observe_only: false,
        },
    };
    assert!(matches!(
        client.checkpoint_restore_phase(&wrong).await,
        Err(TransportError::Rejected)
    ));
    assert!(client.checkpoint_restore_phase(&retire).await.is_err());
    let observe = RestorePhaseCall::retire_published(&ready, true).unwrap();
    let exited = client
        .checkpoint_restore_phase(&observe)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(exited.dispatch, permit.dispatch);
    assert_eq!(
        exited.status,
        RestorePhaseStatus::SourceRetired {
            prepared: permit.prepared,
            port: permit.port,
            listener: ready.listener,
            evidence: digest(62),
            reader: None,
        }
    );
}
