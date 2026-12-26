use super::*;
use sandproof_protocol::lifecycle::{
    AcceptedLifecycleIntent, CurrentReadyFacts, CurrentResumeReadiness, ResumeObservation,
};

fn source() -> (CenterState, AcceptedLifecycleIntent) {
    let (state, observation) = unloaded::pending();
    let state = state
        .accept_lifecycle_unload_observation(&observation, 160)
        .unwrap();
    let mut wire = serde_json::to_value(&state).unwrap();
    wire["bounds"]["operations_per_sandbox"] = 8.into();
    let state: CenterState = serde_json::from_value(wire).unwrap();
    assert!(state.is_valid());
    (state, observation.request)
}
fn input(unload: &AcceptedLifecycleIntent) -> LifecycleSubmission {
    let mut key = unload.request.binding.key.clone();
    key.sequence = 3.try_into().unwrap();
    LifecycleSubmission::Resume {
        key,
        session: unload.request.binding.session.clone(),
        expected_version: unload.accepted_version,
    }
}
fn ready(intent: &AcceptedLifecycleIntent) -> ResumeObservation {
    ResumeObservation {
        request: intent.clone(),
        current_request: intent.clone(),
        readiness: CurrentResumeReadiness::Observed {
            facts: CurrentReadyFacts {
                started_at_ms: 100,
                end_at_ms: 200,
                max_end_at_ms: 600,
                startup_deadline_ms: 1010,
                observed_at_ms: 180,
            },
        },
    }
}

fn continued_resume() -> (
    CenterState,
    ResumeObservation,
    sandproof_protocol::lifecycle::UnloadObservation,
) {
    let (before, unload) = source();
    let owner = "1".try_into().unwrap();
    let (accepted, origin) = before
        .accept_lifecycle(&owner, &input(&unload), 170)
        .unwrap();
    let running = accepted
        .accept_lifecycle_resume_observation(&ready(&origin))
        .unwrap();
    let mut key = origin.request.binding.key.clone();
    key.sequence = 4.try_into().unwrap();
    let (pending, current) = running
        .accept_lifecycle(
            &owner,
            &LifecycleSubmission::Unload {
                key,
                session: origin.request.binding.session.clone(),
                expected_version: origin.accepted_version,
            },
            181,
        )
        .unwrap();
    let mut facts = running.sandboxes()[0].last_running().unwrap().clone();
    facts.observed_at_ms = 185;
    (
        pending,
        ResumeObservation {
            request: origin,
            current_request: current.clone(),
            readiness: CurrentResumeReadiness::StateLost,
        },
        sandproof_protocol::lifecycle::UnloadObservation {
            request: current,
            outcome: sandproof_protocol::lifecycle::UnloadOutcome::OriginalContinued { facts },
        },
    )
}

#[test]
fn observed_continued_resume_rechecks_facts_without_writing_a_running_field_into_unload() {
    let (pending, mut observation, continued) = continued_resume();
    let running = pending
        .accept_lifecycle_unload_observation(&continued, 185)
        .unwrap();
    let mut facts = continued.outcome.continued().unwrap().clone();
    facts.observed_at_ms = 186;
    observation.readiness = CurrentResumeReadiness::Observed {
        facts: facts.clone(),
    };
    assert_eq!(
        running.accept_lifecycle_resume_observation(&observation),
        Ok(running.clone())
    );
    for field in 0..4 {
        let mut changed = facts.clone();
        match field {
            0 => changed.started_at_ms += 1,
            1 => changed.end_at_ms += 1,
            2 => changed.max_end_at_ms += 1,
            _ => changed.startup_deadline_ms += 1,
        }
        observation.readiness = CurrentResumeReadiness::Observed { facts: changed };
        assert_eq!(
            running.accept_lifecycle_resume_observation(&observation),
            Err(DecisionError::Conflict)
        );
    }
}

#[test]
fn continued_resume_loss_requires_saved_continuation_and_survives_reopen_and_history_replay() {
    let (pending, loss, continued) = continued_resume();
    assert!(loss.matches_request(&loss.request));
    assert_eq!(
        pending.accept_lifecycle_resume_observation(&loss),
        Err(DecisionError::Unavailable)
    );
    let running = pending
        .accept_lifecycle_unload_observation(&continued, 185)
        .unwrap();
    let after_exit = running.accept_lifecycle_resume_observation(&loss).unwrap();
    assert_eq!(after_exit.sandboxes()[0].phase(), SessionPhase::StateLost);
    assert_eq!(after_exit.reserved(None, None), Some(resources(1)));
    assert_eq!(
        after_exit.sandboxes()[0]
            .operations()
            .last()
            .unwrap()
            .unloaded(),
        Some(&continued)
    );
    let reopened: CenterState =
        serde_json::from_slice(&serde_json::to_vec(&after_exit).unwrap()).unwrap();
    assert!(reopened.is_valid());
    assert_eq!(reopened, after_exit);
    assert_eq!(
        reopened.accept_lifecycle_unload_observation(&continued, 185),
        Ok(after_exit.clone())
    );
    let mut old_ready = ready(&loss.request);
    old_ready.current_request = loss.current_request.clone();
    assert_eq!(
        after_exit.accept_lifecycle_resume_observation(&old_ready),
        Err(DecisionError::Conflict)
    );
    let mut corrupted = serde_json::to_value(&after_exit).unwrap();
    corrupted["sandboxes"][0]["operations"]
        .as_array_mut()
        .unwrap()
        .last_mut()
        .unwrap()["unloaded"] = serde_json::Value::Null;
    let corrupted: CenterState = serde_json::from_value(corrupted).unwrap();
    assert!(
        !corrupted.is_valid(),
        "a lost Unload cannot invent its own continuation"
    );
}

#[test]
fn continued_resume_loss_rejects_changed_current_and_cannot_override_destroy() {
    let (pending, loss, continued) = continued_resume();
    let running = pending
        .accept_lifecycle_unload_observation(&continued, 185)
        .unwrap();
    let mut changed = loss.clone();
    changed.current_request.accepted_version += 1;
    assert_eq!(
        running.accept_lifecycle_resume_observation(&changed),
        Err(DecisionError::Stale)
    );
    let after_exit = running.accept_lifecycle_resume_observation(&loss).unwrap();
    let current = &loss.current_request;
    let mut key = current.request.binding.key.clone();
    key.sequence = 5.try_into().unwrap();
    let (terminating, _) = after_exit
        .accept_lifecycle(
            &"1".try_into().unwrap(),
            &LifecycleSubmission::Destroy {
                key,
                session: current.request.binding.session.clone(),
                expected_version: current.accepted_version,
            },
            0,
        )
        .unwrap();
    assert!(terminating.is_valid());
    assert_eq!(
        terminating.sandboxes()[0].phase(),
        SessionPhase::Terminating
    );
    assert_eq!(
        terminating.accept_lifecycle_resume_observation(&loss),
        Err(DecisionError::Stale)
    );
}

#[test]
fn resume_derives_one_candidate_and_reacquires_running_capacity_before_dispatch() {
    let (before, unload) = source();
    let input = input(&unload);
    let owner = "1".try_into().unwrap();
    let (accepted, intent) = before.accept_lifecycle(&owner, &input, 170).unwrap();
    assert_eq!(accepted.sandboxes()[0].phase(), SessionPhase::Resuming);
    assert_eq!(accepted.reserved(None, None), Some(resources(1)));
    assert_eq!(accepted.pending_lifecycle(), vec![intent.clone()]);
    let LifecycleOperation::Resume {
        source_incarnation,
        capture,
        target_incarnation,
        manifest_digest,
    } = intent.request.operation
    else {
        panic!("Resume")
    };
    assert_eq!(
        (
            source_incarnation.get(),
            capture.get(),
            target_incarnation.get()
        ),
        (1, 1, 2)
    );
    assert_eq!(
        manifest_digest,
        sandproof_protocol::lifecycle::ContentDigest::from_sha256([7; 32])
    );
    assert_eq!(
        accepted.accept_lifecycle(&owner, &input, u64::MAX),
        Ok((accepted.clone(), intent))
    );
    let mut wrong = input;
    let LifecycleSubmission::Resume {
        expected_version, ..
    } = &mut wrong
    else {
        unreachable!()
    };
    *expected_version += 1;
    assert_eq!(
        accepted.accept_lifecycle(&owner, &wrong, 170),
        Err(DecisionError::Conflict)
    );
    let bytes = serde_json::to_vec(&accepted).unwrap();
    let recovered: CenterState = serde_json::from_slice(&bytes).unwrap();
    assert!(recovered.is_valid());
    assert_eq!(recovered, accepted);
}

#[test]
fn resume_rejects_expired_source_and_busy_running_pool_without_mutation() {
    let (before, unload) = source();
    let owner = "1".try_into().unwrap();
    assert_eq!(
        before.accept_lifecycle(&owner, &input(&unload), 200),
        Err(DecisionError::Stale)
    );
    let (occupied, _) = before
        .accept_lifecycle(&"2".try_into().unwrap(), &create("2", 1), 170)
        .unwrap();
    assert_eq!(
        occupied.accept_lifecycle(&owner, &input(&unload), 170),
        Err(DecisionError::Capacity)
    );
    assert!(occupied.is_valid());
}

#[test]
fn actual_ready_keeps_original_lifetime_and_next_capture_uses_new_incarnation() {
    let (before, unload) = source();
    let owner = "1".try_into().unwrap();
    let (accepted, intent) = before
        .accept_lifecycle(&owner, &input(&unload), 170)
        .unwrap();
    let mut observation = ready(&intent);
    // The initial fixture's exact original deadline is derived from Create.
    let source = before.sandboxes()[0]
        .operations()
        .last()
        .unwrap()
        .unloaded()
        .unwrap()
        .outcome
        .unloaded()
        .unwrap();
    let CurrentResumeReadiness::Observed { facts } = &mut observation.readiness else {
        unreachable!()
    };
    facts.startup_deadline_ms = source.startup_deadline_ms;
    let running = accepted
        .accept_lifecycle_resume_observation(&observation)
        .unwrap();
    assert_eq!(running.sandboxes()[0].phase(), SessionPhase::Running);
    assert_eq!(
        running.sandboxes()[0].last_running().unwrap().end_at_ms,
        source.end_at_ms
    );
    let mut key = intent.request.binding.key.clone();
    key.sequence = 4.try_into().unwrap();
    let next = LifecycleSubmission::Unload {
        key,
        session: intent.request.binding.session.clone(),
        expected_version: 3,
    };
    let (_, capture) = running.accept_lifecycle(&owner, &next, 185).unwrap();
    assert!(
        matches!(capture.request.operation, LifecycleOperation::Unload { source_incarnation, capture } if source_incarnation.get() == 2 && capture.get() == 2)
    );
    let CurrentResumeReadiness::Observed { facts } = &mut observation.readiness else {
        unreachable!()
    };
    facts.end_at_ms += 1;
    assert_eq!(
        accepted.accept_lifecycle_resume_observation(&observation),
        Err(DecisionError::Conflict)
    );
}

#[test]
fn confirmed_loss_is_irreversible_and_old_ready_cannot_resurrect_destroy() {
    let (before, unload) = source();
    let owner = "1".try_into().unwrap();
    let (accepted, intent) = before
        .accept_lifecycle(&owner, &input(&unload), 170)
        .unwrap();
    let mut observation = ready(&intent);
    observation.readiness = CurrentResumeReadiness::Pending;
    assert_eq!(
        accepted.accept_lifecycle_resume_observation(&observation),
        Err(DecisionError::Unavailable)
    );
    observation.readiness = CurrentResumeReadiness::StateLost;
    let lost = accepted
        .accept_lifecycle_resume_observation(&observation)
        .unwrap();
    assert_eq!(lost.sandboxes()[0].phase(), SessionPhase::StateLost);
    assert_eq!(lost.reserved(None, None), Some(resources(1)));
    assert!(
        lost.accept_lifecycle_resume_observation(&ready(&intent))
            .is_err()
    );
    let mut destroy = followup(&intent, 4, true);
    let LifecycleSubmission::Destroy {
        expected_version, ..
    } = &mut destroy
    else {
        unreachable!()
    };
    *expected_version = intent.accepted_version;
    let (terminating, _) = lost.accept_lifecycle(&owner, &destroy, 0).unwrap();
    assert_eq!(
        terminating.sandboxes()[0].phase(),
        SessionPhase::Terminating
    );
    assert_eq!(
        terminating.accept_lifecycle_resume_observation(&observation),
        Err(DecisionError::Stale)
    );
}

#[test]
fn renewal_observes_the_resumed_origin_after_the_old_deadline() {
    let (before, unload) = source();
    let owner = "1".try_into().unwrap();
    let (accepted, intent) = before
        .accept_lifecycle(&owner, &input(&unload), 170)
        .unwrap();
    let source = before.sandboxes()[0]
        .operations()
        .last()
        .unwrap()
        .unloaded()
        .unwrap()
        .outcome
        .unloaded()
        .unwrap();
    let mut observation = ready(&intent);
    let CurrentResumeReadiness::Observed { facts } = &mut observation.readiness else {
        unreachable!()
    };
    facts.startup_deadline_ms = source.startup_deadline_ms;
    let running = accepted
        .accept_lifecycle_resume_observation(&observation)
        .unwrap();
    let mut key = intent.request.binding.key.clone();
    key.sequence = 4.try_into().unwrap();
    let input = LifecycleSubmission::Renew {
        key,
        session: intent.request.binding.session.clone(),
        expected_version: intent.accepted_version,
        timeout_secs: 1,
        extend_only: false,
    };
    let (renewing, renewal) = running.accept_lifecycle(&owner, &input, 185).unwrap();
    assert_eq!(
        renewing.sandboxes()[0].current_execution_origin(),
        Some(&intent)
    );
    observation.current_request = renewal;
    let CurrentResumeReadiness::Observed { facts } = &mut observation.readiness else {
        unreachable!()
    };
    facts.end_at_ms = source.max_end_at_ms;
    facts.observed_at_ms = source.end_at_ms + 1;
    let renewed = renewing
        .accept_lifecycle_resume_observation(&observation)
        .unwrap();
    assert!(renewed.is_valid());
    assert_eq!(renewed.sandboxes()[0].phase(), SessionPhase::Running);
    assert_eq!(
        renewed.sandboxes()[0].last_running().unwrap().started_at_ms,
        source.started_at_ms
    );
    assert_eq!(
        renewed.sandboxes()[0].last_running().unwrap().max_end_at_ms,
        source.max_end_at_ms
    );
}

#[test]
fn resume_rejects_incompatible_draining_node_and_insufficient_free_compute() {
    let (before, unload) = source();
    let owner = "1".try_into().unwrap();

    // Incompatible Draining node must be rejected with Unavailable.
    let mut bad_proto_json = serde_json::to_value(&before).unwrap();
    bad_proto_json["nodes"][0]["mode"] = "draining".into();
    bad_proto_json["nodes"][0]["protocol_version"] =
        (sandproof_protocol::internal::INTERNAL_PROTOCOL_VERSION + 1).into();
    let bad_proto: CenterState = serde_json::from_value(bad_proto_json).unwrap();
    assert!(bad_proto.is_valid());
    assert_eq!(
        bad_proto.accept_lifecycle(&owner, &input(&unload), 170),
        Err(DecisionError::Unavailable)
    );

    // Compatible node with insufficient physical free compute must fail with Capacity.
    for field in ["instances", "cpu", "memory_bytes"] {
        let mut low_free_json = serde_json::to_value(&before).unwrap();
        low_free_json["nodes"][0]["free"][field] = 0.into();
        let low_free: CenterState = serde_json::from_value(low_free_json).unwrap();
        assert!(low_free.is_valid());
        assert_eq!(
            low_free.accept_lifecycle(&owner, &input(&unload), 170),
            Err(DecisionError::Capacity),
            "{field}"
        );
    }

    // Disk capacity was already retained while unloaded, so zero free disk does
    // not block resuming when compute (instances, cpu, memory_bytes) fits.
    let mut low_disk_json = serde_json::to_value(&before).unwrap();
    low_disk_json["nodes"][0]["free"]["disk_bytes"] = 0.into();
    let low_disk: CenterState = serde_json::from_value(low_disk_json).unwrap();
    assert!(low_disk.is_valid());
    assert!(
        low_disk
            .accept_lifecycle(&owner, &input(&unload), 170)
            .is_ok()
    );
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn observed_resume_rejects_pending_unload_as_stale_and_renew_mismatch_as_conflict() {
    let (pending, mut obs, _) = continued_resume();
    obs.readiness = CurrentResumeReadiness::Observed {
        facts: CurrentReadyFacts {
            started_at_ms: 100,
            end_at_ms: 200,
            max_end_at_ms: 600,
            startup_deadline_ms: 1010,
            observed_at_ms: 185,
        },
    };
    assert_eq!(
        pending.accept_lifecycle_resume_observation(&obs),
        Err(DecisionError::Stale)
    );

    let owner = "1".try_into().unwrap();
    let mut create_sub = create("1", 1);
    let LifecycleSubmission::Create { parameters, .. } = &mut create_sub else {
        unreachable!()
    };
    parameters.timeout_ms = 4900;
    parameters.max_lifetime_ms = 10_000;
    let mut base_json = serde_json::to_value(state()).unwrap();
    base_json["bounds"]["operations_per_sandbox"] = 8.into();
    let base: CenterState = serde_json::from_value(base_json).unwrap();
    let (creating, create_intent) = base.accept_lifecycle(&owner, &create_sub, 10).unwrap();
    let mut create_obs = observed(&create_intent);
    if let sandproof_protocol::lifecycle::CurrentCreateReadiness::Observed { facts } =
        &mut create_obs.readiness
    {
        facts.end_at_ms = 5000;
        facts.max_end_at_ms = 10_100;
    }
    let created = creating
        .accept_lifecycle_create_observation(&create_obs)
        .unwrap();
    let (unloading, unload_intent) = created
        .accept_lifecycle(&owner, &followup(&create_intent, 2, false), 150)
        .unwrap();
    let LifecycleOperation::Unload {
        source_incarnation,
        capture,
    } = unload_intent.request.operation
    else {
        unreachable!()
    };
    let prior = unloading.sandboxes()[0].last_running().unwrap();
    let unloaded = unloading
        .accept_lifecycle_unload_observation(
            &sandproof_protocol::lifecycle::UnloadObservation {
                request: unload_intent.clone(),
                outcome: sandproof_protocol::lifecycle::UnloadOutcome::Unloaded {
                    facts: sandproof_protocol::lifecycle::UnloadedFacts {
                        source_incarnation,
                        capture,
                        material_bytes: 7,
                        manifest_digest: sandproof_protocol::lifecycle::ContentDigest::from_sha256(
                            [7; 32],
                        ),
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
    let (resuming, origin) = unloaded
        .accept_lifecycle(&owner, &input(&unload_intent), 170)
        .unwrap();
    let running = resuming
        .accept_lifecycle_resume_observation(&ResumeObservation {
            request: origin.clone(),
            current_request: origin.clone(),
            readiness: CurrentResumeReadiness::Observed {
                facts: CurrentReadyFacts {
                    started_at_ms: prior.started_at_ms,
                    end_at_ms: 5000,
                    max_end_at_ms: 10_100,
                    startup_deadline_ms: prior.startup_deadline_ms,
                    observed_at_ms: 180,
                },
            },
        })
        .unwrap();

    let mut key = origin.request.binding.key.clone();
    key.sequence = 4.try_into().unwrap();
    let (renewing, renewal) = running
        .accept_lifecycle(
            &owner,
            &LifecycleSubmission::Renew {
                key,
                session: origin.request.binding.session.clone(),
                expected_version: origin.accepted_version,
                timeout_secs: 1,
                extend_only: true,
            },
            185,
        )
        .unwrap();
    // Protocol extend_only permits facts.end_at_ms >= 1185, while Center requires exact 5000.
    let mismatch = ResumeObservation {
        request: origin,
        current_request: renewal,
        readiness: CurrentResumeReadiness::Observed {
            facts: CurrentReadyFacts {
                started_at_ms: prior.started_at_ms,
                end_at_ms: 2000,
                max_end_at_ms: 10_100,
                startup_deadline_ms: prior.startup_deadline_ms,
                observed_at_ms: 190,
            },
        },
    };
    assert_eq!(
        renewing.accept_lifecycle_resume_observation(&mismatch),
        Err(DecisionError::Conflict)
    );
}

fn one_slot_unloaded_fixture() -> (
    CenterState,
    AcceptedLifecycleIntent,
    sandproof_protocol::internal::lifecycle::Resources,
) {
    let limit = resources(1);
    let initial = CenterState::new(
        node("host-a").deployment_id,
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
            identity: node("host-a"),
            retention_slots: 1,
            role: NodeRole::Runtime,
            limit,
            mode: NodeMode::Accepting,
            healthy_until_ms: 2000,
            free: limit,
            free_execution_slots: Some(1),
            templates: vec![sandproof_center_core::AvailableTemplate {
                revision: binding().template_revision,
                digest: binding().template_digest,
            }],
            protocol_version: sandproof_protocol::internal::INTERNAL_PROTOCOL_VERSION,
        }],
        vec![TenantBudget {
            tenant: "1".try_into().unwrap(),
            limit,
        }],
        CenterIdentity {
            deployment: node("host-a").deployment_id,
            center: "center".try_into().unwrap(),
        },
        vec![LifecycleWindow {
            owner: "1".try_into().unwrap(),
            window: 9.try_into().unwrap(),
        }],
    )
    .unwrap();
    let owner: sandproof_protocol::TenantId = "1".try_into().unwrap();
    let (created, first) = initial
        .accept_lifecycle(&owner, &create("1", 1), 10)
        .unwrap();
    let running = created
        .accept_lifecycle_create_observation(&observed(&first))
        .unwrap();
    let mut unload_key = first.request.binding.key.clone();
    unload_key.sequence = 2.try_into().unwrap();
    let (unloading, unload_intent) = running
        .accept_lifecycle(
            &owner,
            &LifecycleSubmission::Unload {
                key: unload_key,
                session: first.request.binding.session.clone(),
                expected_version: first.accepted_version,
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
            &sandproof_protocol::lifecycle::UnloadObservation {
                request: unload_intent.clone(),
                outcome: sandproof_protocol::lifecycle::UnloadOutcome::Unloaded {
                    facts: sandproof_protocol::lifecycle::UnloadedFacts {
                        source_incarnation,
                        capture,
                        material_bytes: 7,
                        manifest_digest: sandproof_protocol::lifecycle::ContentDigest::from_sha256(
                            [7; 32],
                        ),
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
    (unloaded, unload_intent, limit)
}

#[test]
fn full_lane_one_slot_paused_host_permits_resume_and_blocks_create_or_full_exec() {
    let (unloaded, unload_intent, limit) = one_slot_unloaded_fixture();
    let owner: sandproof_protocol::TenantId = "1".try_into().unwrap();

    // Host reports 1-slot/1-lane full retention: free.instances = 0, disk = 0,
    // but physical execution slot = 1 and CPU/RAM are free.
    let paused_free = sandproof_protocol::internal::lifecycle::Resources {
        instances: 0,
        cpu: limit.cpu,
        memory_bytes: limit.memory_bytes,
        disk_bytes: 0,
    };
    let refreshed = unloaded
        .refresh_node_capacity(&node("host-a"), 2000, paused_free, Some(1))
        .unwrap();

    // A brand-new Create must still be rejected (all retention lanes occupied).
    assert_eq!(
        refreshed.accept_lifecycle(&owner, &create("1", 3), 170),
        Err(DecisionError::Capacity)
    );

    // Resuming the already-retained paused session must succeed and survive
    // persistence round-trip (simulated restart recovery).
    let (resuming, resume_intent) = refreshed
        .accept_lifecycle(&owner, &input(&unload_intent), 170)
        .unwrap();
    assert_eq!(resuming.sandboxes()[0].phase(), SessionPhase::Resuming);
    assert_eq!(resuming.pending_lifecycle(), vec![resume_intent]);
    let recovered: CenterState =
        serde_json::from_slice(&serde_json::to_vec(&resuming).unwrap()).unwrap();
    assert!(recovered.is_valid());
    assert_eq!(recovered, resuming);

    // Negative test: when physical execution slots are exhausted (0) even with
    // ample free CPU and memory, Resume must still be rejected with Capacity.
    let physically_full = unloaded
        .refresh_node_capacity(&node("host-a"), 2000, paused_free, Some(0))
        .unwrap();
    assert_eq!(
        physically_full.accept_lifecycle(&owner, &input(&unload_intent), 170),
        Err(DecisionError::Capacity)
    );
}

#[test]
fn resume_observation_and_admission_drive_all_paths_without_dummy_bypasses() {
    let (before, unload) = source();
    let owner: sandproof_protocol::TenantId = "1".try_into().unwrap();
    let (resuming, origin) = before
        .accept_lifecycle(&owner, &input(&unload), 170)
        .unwrap();

    // Non-terminal/pending readiness: Unavailable when current & active, Stale when stale/terminating.
    let pending_obs = ResumeObservation {
        request: origin.clone(),
        current_request: origin.clone(),
        readiness: CurrentResumeReadiness::Pending,
    };
    assert_eq!(
        resuming.accept_lifecycle_resume_observation(&pending_obs),
        Err(DecisionError::Unavailable)
    );
    let mut stale_pending = pending_obs.clone();
    stale_pending.current_request.accepted_version += 1;
    assert_eq!(
        resuming.accept_lifecycle_resume_observation(&stale_pending),
        Err(DecisionError::Stale)
    );

    // StateLost is accepted directly for Resume and blocks subsequent Observed with Conflict.
    let loss_obs = ResumeObservation {
        request: origin.clone(),
        current_request: origin.clone(),
        readiness: CurrentResumeReadiness::StateLost,
    };
    let lost = resuming
        .accept_lifecycle_resume_observation(&loss_obs)
        .unwrap();
    assert_eq!(lost.sandboxes()[0].phase(), SessionPhase::StateLost);
    assert_eq!(
        lost.accept_lifecycle_resume_observation(&ready(&origin)),
        Err(DecisionError::Conflict)
    );

    // Observed -> RecordRunning, then identical replay -> KeepExisting, mismatch -> Conflict.
    let running = resuming
        .accept_lifecycle_resume_observation(&ready(&origin))
        .unwrap();
    assert_eq!(running.sandboxes()[0].phase(), SessionPhase::Running);
    assert_eq!(
        running.accept_lifecycle_resume_observation(&ready(&origin)),
        Ok(running.clone())
    );
    let mut mismatched = ready(&origin);
    if let CurrentResumeReadiness::Observed { facts } = &mut mismatched.readiness {
        facts.end_at_ms += 1;
    }
    assert_eq!(
        running.accept_lifecycle_resume_observation(&mismatched),
        Err(DecisionError::Conflict)
    );

    // Resume admission rejects Running phase (without unloaded source) via permits_resume_admission.
    let mut retry_key = origin.request.binding.key.clone();
    retry_key.sequence = 4.try_into().unwrap();
    assert_eq!(
        running.accept_lifecycle(
            &owner,
            &LifecycleSubmission::Resume {
                key: retry_key,
                session: origin.request.binding.session.clone(),
                expected_version: origin.accepted_version,
            },
            180,
        ),
        Err(DecisionError::Conflict)
    );

    // Destroyed/terminating session rejects Pending/StateLost/Observed with Stale.
    let mut destroy_key = origin.request.binding.key.clone();
    destroy_key.sequence = 5.try_into().unwrap();
    let (terminating, _) = lost
        .accept_lifecycle(
            &owner,
            &LifecycleSubmission::Destroy {
                key: destroy_key,
                session: origin.request.binding.session.clone(),
                expected_version: origin.accepted_version,
            },
            185,
        )
        .unwrap();
    assert_eq!(
        terminating.accept_lifecycle_resume_observation(&pending_obs),
        Err(DecisionError::Stale)
    );
    assert_eq!(
        terminating.accept_lifecycle_resume_observation(&ready(&origin)),
        Err(DecisionError::Stale)
    );
}
