//! The public lifecycle and background actor share the real Redis envelope.
use super::*;
use sandproof_center_service::{
    CenterApplication, CenterConfig, HostPort, NodeObservationPolicy,
    business::{
        BusinessTemplates, CandidatePort, PreparationError, ProtectedCandidate,
        ValidationEvidencePort,
    },
};
use sandproof_controller_service::application::{
    ApplicationError, Clock,
    branching::{BranchResumeCleanup, BranchSnapshot},
};
use sandproof_internal::{
    frozen_lifecycle::{FrozenLifecycleCall, FrozenLifecycleReply},
    template::{ValidationEvidence, ValidationRequest},
};
use sandproof_protocol::{
    TenantId,
    checkpoint::host::IsolatedSaveValidation,
    lifecycle::{AcceptedLifecycleIntent, PublicSessionPhase},
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};

struct ClockAt(AtomicI64);
impl Clock for ClockAt {
    fn now_ms(&self) -> Result<i64, ApplicationError> {
        Ok(self.0.load(Ordering::SeqCst))
    }
}

struct NoTemplateWork;
impl CandidatePort for NoTemplateWork {
    fn verified(&self, _: &TenantId, _: &str) -> Result<ProtectedCandidate, PortError> {
        panic!("lifecycle actor must not provision")
    }

    fn prepare(&self, _: &ProtectedCandidate, _: Duration) -> Result<(), PreparationError> {
        panic!("lifecycle actor must not prepare")
    }
}
impl ValidationEvidencePort for NoTemplateWork {
    fn evidence(
        &self,
        _: &ValidationRequest,
        _: Duration,
    ) -> Result<ValidationEvidence, PortError> {
        panic!("lifecycle actor must not validate a new candidate")
    }
}

#[derive(Default)]
struct DurableEffects {
    capture: Option<(BranchSnapshot, BranchFreezeReceipt)>,
    resume: Option<BranchResumeReceipt>,
    cleanup: Option<BranchResumeCleanupReceipt>,
}

// Use the original host wire format in both directions after a lost acknowledgement.
fn wire_reply(kind: &str, receipt: &impl serde::Serialize) -> FrozenLifecycleReply {
    let wire = serde_json::json!({ "kind": kind, "receipt": receipt });
    let reply: FrozenLifecycleReply = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&reply).unwrap(), wire);
    reply
}

#[derive(Clone)]
struct Host {
    create: CreateObservation,
    clock: Arc<ClockAt>,
    member_count: usize,
    journal: Arc<Mutex<DurableEffects>>,
}
impl Host {
    fn facts(&self) -> CurrentReadyFacts {
        let CurrentCreateReadiness::Observed { facts } = &self.create.readiness else {
            panic!("controlled source must have an original Create");
        };
        facts.clone()
    }

    fn freeze(
        &self,
        roster: &BranchSnapshot,
        trace: &mut DurableEffects,
    ) -> Result<FrozenLifecycleReply, PortError> {
        if let Some((original, receipt)) = &trace.capture {
            assert_eq!(original, roster);
            return Ok(wire_reply("unload", receipt));
        }
        let LifecycleOperation::Unload {
            source_incarnation,
            capture,
        } = roster.unload().request.operation
        else {
            panic!("the accepted Unload must be carried with the roster");
        };
        assert_eq!(roster.members().len(), self.member_count);
        let facts = self.facts();
        let receipt = BranchFreezeReceipt {
            frozen_members: roster.digest().unwrap(),
            drained: digest(17),
            observation: UnloadObservation {
                request: roster.unload().clone(),
                outcome: UnloadOutcome::Unloaded {
                    facts: UnloadedFacts {
                        source_incarnation,
                        capture,
                        manifest_digest: digest(18),
                        material_bytes: 8,
                        started_at_ms: facts.started_at_ms,
                        end_at_ms: facts.end_at_ms,
                        max_end_at_ms: facts.max_end_at_ms,
                        startup_deadline_ms: facts.startup_deadline_ms,
                    },
                },
            },
        };
        trace.capture = Some((roster.clone(), receipt));
        Err(PortError::OutcomeUnknown)
    }

    fn resume(
        &self,
        permit: &BranchResumePermit,
        trace: &mut DurableEffects,
    ) -> Result<FrozenLifecycleReply, PortError> {
        if let Some(original) = &trace.resume {
            assert_eq!(&original.permit, permit);
            let mut receipt = original.clone();
            if let Some(closed) = &trace.cleanup {
                receipt
                    .retained_receipts
                    .retain(|proof| proof.member != closed.cleanup.member);
            }
            return Ok(wire_reply("resume", &receipt));
        }
        let (_, captured) = trace.capture.as_ref().unwrap();
        assert_eq!(permit.frozen_members, captured.frozen_members);
        assert_eq!(permit.selection.retained.len(), self.member_count);
        assert!(permit.selection.discard.is_empty());
        trace.resume = Some(answer(
            permit.clone(),
            ResumeObservation {
                request: permit.resume.clone(),
                current_request: permit.resume.clone(),
                readiness: CurrentResumeReadiness::Observed {
                    facts: CurrentReadyFacts {
                        observed_at_ms: 28,
                        ..self.facts()
                    },
                },
            },
        ));
        Err(PortError::OutcomeUnknown)
    }
}

impl HostPort for Host {
    fn observe_lifecycle_create(
        &self,
        request: &AcceptedLifecycleIntent,
        _: Duration,
    ) -> Result<CreateObservation, PortError> {
        assert_eq!(request, &self.create.request);
        let mut view = self.create.clone();
        let CurrentCreateReadiness::Observed { facts } = &mut view.readiness else {
            panic!("controlled source must have an original Create");
        };
        facts.observed_at_ms = u64::try_from(self.clock.0.load(Ordering::SeqCst)).unwrap();
        Ok(view)
    }

    fn observe_lifecycle_resume(
        &self,
        request: &AcceptedLifecycleIntent,
        _: Duration,
    ) -> Result<ResumeObservation, PortError> {
        let trace = self.journal.lock().unwrap();
        let original = trace.resume.as_ref().unwrap();
        assert_eq!(request, &original.permit.resume);
        Ok(original.observation.clone())
    }

    fn frozen_lifecycle(
        &self,
        call: &FrozenLifecycleCall,
        _: Duration,
    ) -> Result<FrozenLifecycleReply, PortError> {
        let mut trace = self.journal.lock().unwrap();
        match call {
            FrozenLifecycleCall::Unload(roster) => self.freeze(roster, &mut trace),
            FrozenLifecycleCall::Resume(permit) => self.resume(permit, &mut trace),
        }
    }

    fn branch_resume_cleanup(
        &self,
        work: &BranchResumeCleanup,
        _: Duration,
    ) -> Result<Option<BranchResumeCleanupReceipt>, PortError> {
        let mut trace = self.journal.lock().unwrap();
        if let Some(receipt) = &trace.cleanup {
            assert_eq!(work, &receipt.cleanup);
            return Ok(Some(receipt.clone()));
        }
        let original = trace.resume.as_ref().unwrap();
        assert_eq!(work.resume, original.permit.resume);
        assert_eq!(work.initial_decision, original.permit.digest().unwrap());
        assert!(original.permit.selection.retained.contains(&work.member));
        trace.cleanup = Some(BranchResumeCleanupReceipt {
            cleanup: work.clone(),
            removed: digest(19),
        });
        Err(PortError::OutcomeUnknown)
    }

    fn record_lifecycle(
        &self,
        _: &AcceptedLifecycleIntent,
        _: Duration,
    ) -> Result<sandproof_protocol::lifecycle::RecordedLifecycleIntent, PortError> {
        panic!("frozen work must never go through ordinary recording")
    }
}

fn application(
    authority: &SharedBusinessAuthority,
    host: Host,
    clock: Arc<ClockAt>,
    scope: Option<IsolatedSaveValidation>,
) -> CenterApplication<
    SharedBusinessAuthority,
    Host,
    BusinessTemplates<NoTemplateWork, NoTemplateWork>,
> {
    CenterApplication::new(
        authority.clone(),
        host,
        BusinessTemplates::new(authority.clone(), NoTemplateWork, NoTemplateWork).unwrap(),
        CenterConfig {
            domain: "sandbox.test".into(),
            max_timeout_secs: 300,
            max_lifetime_secs: 300,
            startup_timeout_secs: 1,
            reply_timeout: Duration::from_millis(500),
            poll_interval: Duration::from_millis(1),
            public_ipv4_enabled: false,
        },
        &[4; 32],
    )
    .unwrap()
    .with_lifecycle_observation_policy(NodeObservationPolicy {
        health_window_ms: 1000,
        max_clock_skew_ms: 0,
    })
    .unwrap()
    .with_clock(clock)
    .with_whole_machine_branch_lifecycle(scope)
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one public operation history across reply loss and Redis restart"
)]
fn product_actors_resume_original_roster_after_host_reply_loss_and_redis_restart() {
    let mut engine = engine::Engine::new();
    let proxy = reply_loss::ReplyLoss::new(engine.address);
    let (mut authority, mut request, limit) =
        support::authority_at_with_limit(&engine, proxy.address);
    request.parameters.timeout_ms = 1000;
    let (create, _, branches) = start_branches(&mut authority, &request);
    let session = &branches.batch.parent;
    let scope = IsolatedSaveValidation {
        deployment: branches.parent.node.deployment_id.clone(),
        tenant: 8.try_into().unwrap(),
        descriptor_digest: ContentDigest::from_sha256(request.parameters.template_digest),
    };
    let unload = PublicUnloadRequest {
        window: request.window,
        sequence: 3.try_into().unwrap(),
        expected_version: create.request.accepted_version,
    };
    let clock = Arc::new(ClockAt(AtomicI64::new(25)));
    let host = Host {
        create,
        clock: clock.clone(),
        member_count: 2,
        journal: Arc::new(Mutex::new(DurableEffects::default())),
    };
    let disabled = application(&authority, host.clone(), clock.clone(), None);
    assert_eq!(
        disabled.unload_lifecycle("8", session, &unload),
        Err(PortError::Conflict)
    );
    let wrong_descriptor = application(
        &authority,
        host.clone(),
        clock.clone(),
        Some(IsolatedSaveValidation {
            descriptor_digest: digest(24),
            ..scope.clone()
        }),
    );
    assert_eq!(
        wrong_descriptor.unload_lifecycle("8", session, &unload),
        Err(PortError::Conflict)
    );
    drop(wrong_descriptor);
    drop(disabled);
    let app = application(&authority, host.clone(), clock.clone(), Some(scope.clone()));
    let accepted = app.unload_lifecycle("8", session, &unload).unwrap();
    assert_eq!(
        app.unload_lifecycle("8", session, &unload).unwrap(),
        accepted
    );
    assert_eq!(app.reconcile_once().unwrap(), 0);
    drop(app);
    // A different current writer cannot redirect the already recorded Unload.
    let app = application(
        &authority,
        host.clone(),
        clock.clone(),
        Some(IsolatedSaveValidation {
            descriptor_digest: digest(24),
            ..scope
        }),
    );
    assert_eq!(
        app.unload_lifecycle("8", session, &unload).unwrap(),
        accepted
    );
    assert!(
        authority
            .public_snapshot()
            .unwrap()
            .branch_routes
            .is_empty()
    );
    assert_eq!(
        app.query_lifecycle("8", session).unwrap().phase,
        PublicSessionPhase::Unloaded
    );

    clock.0.store(28, Ordering::SeqCst);
    let resume = PublicResumeRequest {
        window: request.window,
        sequence: 4.try_into().unwrap(),
        expected_version: accepted.accepted_version,
    };
    let accepted = app.resume_lifecycle("8", session, &resume).unwrap();
    assert_eq!(app.reconcile_once().unwrap(), 0);
    let closed = &branches.targets[0].sandbox;
    proxy.lose_after(1);
    assert_eq!(
        authority.revoke_branch(&branches.operation.owner, closed),
        Err(PortError::OutcomeUnknown)
    );
    assert!(app.query_lifecycle("8", session).is_err());
    drop(app);
    drop(authority);

    engine.stop();
    engine.start();
    let mut authority = support::reopen_at(&engine, proxy.address, limit);
    let app = application(&authority, host.clone(), clock, None);
    assert_eq!(
        app.resume_lifecycle("8", session, &resume).unwrap(),
        accepted
    );
    assert_eq!(
        app.query_lifecycle("8", session).unwrap().phase,
        PublicSessionPhase::Resuming
    );
    assert!(
        authority
            .public_snapshot()
            .unwrap()
            .branch_routes
            .is_empty()
    );
    assert_eq!(app.reconcile_once().unwrap(), 0);
    assert!(
        authority
            .public_snapshot()
            .unwrap()
            .branch_routes
            .is_empty()
    );
    assert_eq!(app.reconcile_once().unwrap(), 1);
    let state = authority.public_snapshot().unwrap();
    assert_eq!(state.branch_routes.len(), 1);
    assert_ne!(&state.branch_routes[0].branch, closed);
    assert_eq!(state.branch_routes[0].branch, branches.targets[1].sandbox);
    assert_ne!(
        state.branch_routes[0].batch.incarnation,
        branches.batch.incarnation
    );
    assert_eq!(
        app.query_lifecycle("8", session).unwrap().phase,
        PublicSessionPhase::Running
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one public operation history and its exact replays"
)]
fn product_public_empty_roster_requires_gate_c_and_publishes_same_resume() {
    let engine = engine::Engine::new();
    let (mut authority, mut request) = support::authority(&engine);
    request.parameters.timeout_ms = 1000;
    let create = start_parent(&mut authority, &request);
    let binding = &create.request.request.binding;
    let session = binding.session.clone();
    let owner = binding.key.owner.clone();
    let node = binding.node.clone();
    let unload = PublicUnloadRequest {
        window: request.window,
        sequence: 2.try_into().unwrap(),
        expected_version: create.request.accepted_version,
    };
    let scope = IsolatedSaveValidation {
        deployment: node.deployment_id.clone(),
        tenant: 8.try_into().unwrap(),
        descriptor_digest: ContentDigest::from_sha256(request.parameters.template_digest),
    };
    let clock = Arc::new(ClockAt(AtomicI64::new(25)));
    let host = Host {
        create,
        clock: clock.clone(),
        member_count: 0,
        journal: Arc::new(Mutex::new(DurableEffects::default())),
    };
    let disabled = application(&authority, host.clone(), clock.clone(), None);
    assert_eq!(
        disabled.unload_lifecycle("8", &session, &unload),
        Err(PortError::Conflict)
    );
    assert!(host.journal.lock().unwrap().capture.is_none());
    drop(disabled);
    let app = application(&authority, host.clone(), clock.clone(), Some(scope));
    let accepted = app.unload_lifecycle("8", &session, &unload).unwrap();
    assert_eq!(
        app.unload_lifecycle("8", &session, &unload),
        Ok(accepted.clone())
    );
    assert_eq!(app.reconcile_once(), Ok(0));
    {
        let trace = host.journal.lock().unwrap();
        let (roster, _) = trace.capture.as_ref().unwrap();
        assert!(roster.members().is_empty());
        assert_eq!(roster.unload().request.binding.key, accepted.key);
        assert_eq!(roster.unload().request.binding.node, node);
        assert!(trace.resume.is_none());
    }
    let unloaded = app.query_lifecycle("8", &session).unwrap();
    assert_eq!(unloaded.phase, PublicSessionPhase::Unloaded);
    assert_eq!(unloaded.operation, accepted.key);

    clock.0.store(28, Ordering::SeqCst);
    let resume = PublicResumeRequest {
        window: request.window,
        sequence: 3.try_into().unwrap(),
        expected_version: accepted.accepted_version,
    };
    let accepted = app.resume_lifecycle("8", &session, &resume).unwrap();
    assert_eq!(app.reconcile_once(), Ok(0));
    {
        let trace = host.journal.lock().unwrap();
        let receipt = trace.resume.as_ref().unwrap();
        assert!(receipt.retained_receipts.is_empty() && receipt.discard_receipts.is_empty());
        assert_eq!(receipt.permit.resume.request.binding.key, accepted.key);
        assert_eq!(receipt.permit.resume.request.binding.session, session);
        assert_eq!(receipt.permit.resume.request.binding.node, node);
        assert_eq!(
            authority.branch_resume_publication(&node, &receipt.permit.resume),
            Ok(None)
        );
    }
    assert_eq!(
        app.resume_lifecycle("8", &session, &resume),
        Ok(accepted.clone())
    );
    let resumed = app.query_lifecycle("8", &session).unwrap();
    assert_eq!(resumed.phase, PublicSessionPhase::Running);
    assert_eq!(resumed.operation, accepted.key);
    assert_eq!(resumed.current_version, accepted.accepted_version);
    let view = authority.public_snapshot().unwrap();
    assert!(view.branch_routes.is_empty());
    assert_eq!(
        view.state
            .lifecycle_session(&owner, &session)
            .unwrap()
            .phase(),
        SessionPhase::Running
    );
    assert!(host.journal.lock().unwrap().cleanup.is_none());
}
