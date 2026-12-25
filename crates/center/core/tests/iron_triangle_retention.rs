//! `CenterState` iron-triangle regression tests:
//! 1. `slots=1, retention_slots=1, max_sandboxes=1` full lifecycle;
//! 2. `result_retention_ms` window rotation across JSON persistence roundtrip.
use sandproof_center_core::{
    AvailableTemplate, Bounds, CenterState, CreateParameters, DecisionError, LifecycleSubmission,
    LifecycleWindow, NodeMode, NodeRegistration, NodeRole, SessionPhase, TenantBudget,
};
use sandproof_protocol::{
    TenantId,
    internal::INTERNAL_PROTOCOL_VERSION,
    lifecycle::{
        AcceptedLifecycleIntent, CenterIdentity, ClosedLifecycleWindow, ConfirmedLifecycleResult,
        ContentDigest, CreateObservation, CurrentCreateReadiness, CurrentReadyFacts,
        CurrentResumeReadiness, LifecycleOperation, OperationKey, ResumeObservation,
        TerminalLifecycleObservation, TerminalStatus, UnloadObservation, UnloadOutcome,
        UnloadedFacts,
    },
};
#[path = "../../../shared/protocol/tests/support/lifecycle.rs"]
mod fixture;

fn initial_single_slot_state() -> CenterState {
    let limit = fixture::resources(1);
    let identity = fixture::node("host-a");
    let binding = fixture::binding();
    CenterState::new(
        identity.deployment_id.clone(),
        Bounds {
            max_nodes: 1,
            max_templates_per_node: 2,
            max_sandboxes: 1,
            operations_per_sandbox: 8,
            max_options_bytes: 128,
            result_retention_ms: 100,
            platform: limit,
        },
        vec![NodeRegistration {
            identity: identity.clone(),
            retention_slots: 1,
            role: NodeRole::Runtime,
            limit,
            mode: NodeMode::Accepting,
            healthy_until_ms: 2000,
            free: limit,
            free_execution_slots: Some(1),
            templates: vec![AvailableTemplate {
                revision: binding.template_revision,
                digest: binding.template_digest,
            }],
            protocol_version: INTERNAL_PROTOCOL_VERSION,
        }],
        vec![TenantBudget {
            tenant: "1".try_into().unwrap(),
            limit,
        }],
        CenterIdentity {
            deployment: identity.deployment_id,
            center: "center".try_into().unwrap(),
        },
        vec![LifecycleWindow {
            owner: "1".try_into().unwrap(),
            window: 9.try_into().unwrap(),
        }],
    )
    .unwrap()
}

fn create_submission(window: u64, sequence: u64) -> LifecycleSubmission {
    let binding = fixture::binding();
    LifecycleSubmission::Create {
        key: OperationKey {
            deployment: fixture::node("host-a").deployment_id,
            owner: "1".try_into().unwrap(),
            window: window.try_into().unwrap(),
            sequence: sequence.try_into().unwrap(),
        },
        parameters: CreateParameters {
            template_revision: binding.template_revision,
            template_digest: binding.template_digest,
            resources: binding.resources,
            options: binding.options,
            startup_timeout_ms: 1000,
            timeout_ms: 100,
            max_lifetime_ms: 500,
        },
    }
}

fn observed_create(intent: &AcceptedLifecycleIntent, started_at_ms: u64) -> CreateObservation {
    let LifecycleOperation::Create { create, .. } = &intent.request.operation else {
        unreachable!("expected Create");
    };
    CreateObservation {
        request: intent.clone(),
        current_request: intent.clone(),
        historical_create_succeeded: true,
        readiness: CurrentCreateReadiness::Observed {
            facts: CurrentReadyFacts {
                started_at_ms,
                end_at_ms: started_at_ms + 100,
                max_end_at_ms: started_at_ms + 500,
                startup_deadline_ms: create.startup_deadline_ms,
                observed_at_ms: started_at_ms,
            },
        },
    }
}

fn confirm_cleaned(
    state: &CenterState,
    destroy: &AcceptedLifecycleIntent,
    cleaned_at_ms: u64,
) -> (CenterState, TerminalLifecycleObservation) {
    let result = TerminalLifecycleObservation {
        request: destroy.clone(),
        status: TerminalStatus::Cleaned,
    };
    let cleaned = state
        .accept_lifecycle_terminal_observation(&result, cleaned_at_ms)
        .unwrap();
    let confirmed = cleaned
        .confirm_terminal(&ConfirmedLifecycleResult {
            result: result.clone(),
        })
        .unwrap();
    (confirmed, result)
}

#[test]
#[allow(clippy::too_many_lines, reason = "full single-slot lifecycle test")]
fn center_one_slot_one_lane_full_create_pause_resume_destroy() {
    let owner: TenantId = "1".try_into().unwrap();
    let limit = fixture::resources(1);
    let node = fixture::node("host-a");
    let initial = initial_single_slot_state();

    // Create -> Running
    let (created, create_intent) = initial
        .accept_lifecycle(&owner, &create_submission(9, 1), 10)
        .unwrap();
    let running = created
        .accept_lifecycle_create_observation(&observed_create(&create_intent, 100))
        .unwrap();
    assert_eq!(running.sandboxes()[0].phase(), SessionPhase::Running);

    // Unload -> Unloaded
    let mut unload_key = create_intent.request.binding.key.clone();
    unload_key.sequence = 2.try_into().unwrap();
    let (unloading, unload_intent) = running
        .accept_lifecycle(
            &owner,
            &LifecycleSubmission::Unload {
                key: unload_key,
                session: create_intent.request.binding.session.clone(),
                expected_version: create_intent.accepted_version,
            },
            150,
        )
        .unwrap();
    let LifecycleOperation::Unload {
        source_incarnation,
        capture,
    } = unload_intent.request.operation
    else {
        panic!("expected Unload");
    };
    let prior = unloading.sandboxes()[0].last_running().unwrap();
    let unloaded = unloading
        .accept_lifecycle_unload_observation(
            &UnloadObservation {
                request: unload_intent.clone(),
                outcome: UnloadOutcome::Unloaded {
                    facts: UnloadedFacts {
                        source_incarnation,
                        capture,
                        material_bytes: 16,
                        manifest_digest: ContentDigest::from_sha256([7; 32]),
                        started_at_ms: prior.started_at_ms,
                        end_at_ms: prior.end_at_ms,
                        max_end_at_ms: prior.max_end_at_ms,
                        startup_deadline_ms: prior.startup_deadline_ms,
                    },
                },
            },
            160,
        )
        .unwrap();
    assert_eq!(unloaded.sandboxes()[0].phase(), SessionPhase::Unloaded);

    // Paused on 1-slot/1-lane host: free.instances=0, free_execution_slots=Some(1).
    let paused_free = sandproof_protocol::internal::lifecycle::Resources {
        instances: 0,
        cpu: limit.cpu,
        memory_bytes: limit.memory_bytes,
        disk_bytes: 0,
    };
    let refreshed = unloaded
        .refresh_node_capacity(&node, 2000, paused_free, Some(1))
        .unwrap();
    let mut resume_key = unload_intent.request.binding.key.clone();
    resume_key.sequence = 3.try_into().unwrap();
    let (resuming, resume_intent) = refreshed
        .accept_lifecycle(
            &owner,
            &LifecycleSubmission::Resume {
                key: resume_key,
                session: unload_intent.request.binding.session.clone(),
                expected_version: unload_intent.accepted_version,
            },
            170,
        )
        .unwrap();
    let resumed = resuming
        .accept_lifecycle_resume_observation(&ResumeObservation {
            request: resume_intent.clone(),
            current_request: resume_intent.clone(),
            readiness: CurrentResumeReadiness::Observed {
                facts: CurrentReadyFacts {
                    started_at_ms: prior.started_at_ms,
                    end_at_ms: prior.end_at_ms,
                    max_end_at_ms: prior.max_end_at_ms,
                    startup_deadline_ms: prior.startup_deadline_ms,
                    observed_at_ms: 180,
                },
            },
        })
        .unwrap();
    assert_eq!(resumed.sandboxes()[0].phase(), SessionPhase::Running);

    // Destroy -> Cleaned -> confirm -> begin_close -> apply_close_ack.
    let mut destroy_key = resume_intent.request.binding.key.clone();
    destroy_key.sequence = 4.try_into().unwrap();
    let (destroying, destroy_intent) = resumed
        .accept_lifecycle(
            &owner,
            &LifecycleSubmission::Destroy {
                key: destroy_key,
                session: resume_intent.request.binding.session.clone(),
                expected_version: resume_intent.accepted_version,
            },
            190,
        )
        .unwrap();
    let (confirmed, result) = confirm_cleaned(&destroying, &destroy_intent, 200);
    let (closing, close) = confirmed.begin_close(&result, 300).unwrap();
    let closed = closing
        .apply_close_ack(
            &ClosedLifecycleWindow {
                terminal: close.terminal,
                retired_through: 1.try_into().unwrap(),
            },
            301,
        )
        .unwrap();
    assert_eq!(closed.lane(&node, 1).unwrap().retired_through(), 1);
    assert!(closed.sandboxes().is_empty());
}

#[test]
fn center_lifecycle_progresses_across_result_retention_ms_window_rotation() {
    let owner: TenantId = "1".try_into().unwrap();
    let node = fixture::node("host-a");
    let initial = initial_single_slot_state();
    let (created, create_intent) = initial
        .accept_lifecycle(&owner, &create_submission(9, 1), 10)
        .unwrap();
    let running = created
        .accept_lifecycle_create_observation(&observed_create(&create_intent, 100))
        .unwrap();
    let mut destroy_key = create_intent.request.binding.key.clone();
    destroy_key.sequence = 2.try_into().unwrap();
    let (destroying, destroy_intent) = running
        .accept_lifecycle(
            &owner,
            &LifecycleSubmission::Destroy {
                key: destroy_key,
                session: create_intent.request.binding.session.clone(),
                expected_version: create_intent.accepted_version,
            },
            120,
        )
        .unwrap();

    // Confirmed cleaned at t=150 with result_retention_ms=100 -> deadline t=250.
    let (confirmed, result) = confirm_cleaned(&destroying, &destroy_intent, 150);
    assert!(confirmed.retirement_candidates(249).is_empty());
    assert_eq!(
        confirmed.begin_close(&result, 249),
        Err(DecisionError::Unavailable)
    );
    assert_eq!(confirmed.retirement_candidates(250).len(), 1);

    let (closing, close) = confirmed.begin_close(&result, 250).unwrap();
    let closed = closing
        .apply_close_ack(
            &ClosedLifecycleWindow {
                terminal: close.terminal,
                retired_through: 1.try_into().unwrap(),
            },
            250,
        )
        .unwrap();
    let recovered: CenterState =
        serde_json::from_slice(&serde_json::to_vec(&closed).unwrap()).unwrap();
    assert!(recovered.is_valid());
    assert_eq!(recovered.lane(&node, 1).unwrap().retired_through(), 1);

    // Session 2 reuses the single retention lane with rotated retention window 2
    // and rotated request window 11 (retired window 9 must be rejected as Stale).
    assert_eq!(
        recovered.accept_lifecycle(&owner, &create_submission(9, 3), 260),
        Err(DecisionError::Stale)
    );
    let (second_created, second_create_intent) = recovered
        .accept_lifecycle(&owner, &create_submission(11, 1), 260)
        .unwrap();
    assert_eq!(second_create_intent.retention.slot, 1);
    assert_eq!(second_create_intent.retention.window.get(), 2);
    let second_running = second_created
        .accept_lifecycle_create_observation(&observed_create(&second_create_intent, 270))
        .unwrap();
    let mut second_destroy_key = second_create_intent.request.binding.key.clone();
    second_destroy_key.sequence = 4.try_into().unwrap();
    let (second_destroying, second_destroy) = second_running
        .accept_lifecycle(
            &owner,
            &LifecycleSubmission::Destroy {
                key: second_destroy_key,
                session: second_create_intent.request.binding.session.clone(),
                expected_version: second_create_intent.accepted_version,
            },
            280,
        )
        .unwrap();
    let (second_confirmed, _) = confirm_cleaned(&second_destroying, &second_destroy, 290);
    assert_eq!(
        second_confirmed.sandboxes()[0].phase(),
        SessionPhase::Cleaned
    );
}
