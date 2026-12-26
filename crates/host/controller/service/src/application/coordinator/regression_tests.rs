use super::*;
use crate::application::DataLease;
use crate::application::branching::{BranchAccessSelector, BranchBatchIdentity, BranchTarget};
use crate::application::coordinator::branching::BranchPins;
use crate::application::{HostBranchBatchKey, HostBranchLimits};
use crate::capture::{FullCaptureWorkRequest, RawSourceObservation, SourceProcessIdentity};
use crate::controller::tests_support::lifecycle_application as fixture;
use fixture::fixture::{State, TestClock, TestEpoch, TestHost};
use sandbox_controller_core as core;
use sandproof_protocol::checkpoint::host::{SaveDispatch, SaveIntent};
use sandproof_protocol::checkpoint::restore::RestoreRouteIdentity;
use sandproof_protocol::checkpoint::{TargetExecution, TargetId};
use sandproof_protocol::lifecycle::{
    AcceptedLifecycleIntent, ContentDigest, ExpectedSession, LifecycleAccessIdentity,
    LifecycleOperation, LifecycleWindowClose, TerminalLifecycleObservation, TerminalStatus,
    VmCompatibility, WritableDrive,
};
use std::sync::{Arc, Mutex, atomic::AtomicI64};

fn running_app_with_state(
    path: &std::path::Path,
    state: Arc<Mutex<State>>,
) -> (
    ControllerApplication<TestHost>,
    AcceptedLifecycleIntent,
    crate::InternalLocalBinding,
    Arc<TestClock>,
) {
    let clock = Arc::new(TestClock(AtomicI64::new(10)));
    let app =
        fixture::application(path, state, true).with_clock(Arc::clone(&clock) as Arc<dyn Clock>);
    let create = fixture::request();
    let context = fixture::context();
    app.record_lifecycle_intent(&create, &context).unwrap();
    app.establish_lifecycle_host_epoch().unwrap();
    let work = app
        .advance_lifecycle_create_with_verification(
            &create,
            &context,
            Some(fixture::fixture::template()),
            fixture::fixture::compute(),
            None,
        )
        .unwrap();
    let local = work.local.unwrap();
    (app, create, local, clock)
}

fn prepare_unload_state(
    app: &ControllerApplication<TestHost>,
    state: &Mutex<State>,
    create: &AcceptedLifecycleIntent,
) -> AcceptedLifecycleIntent {
    let context = fixture::context();
    let mut unload = create.clone();
    unload.accepted_version = 2;
    unload.request.binding.expected = ExpectedSession::Version(1);
    unload.request.binding.key.sequence = 2.try_into().unwrap();
    unload.request.operation = LifecycleOperation::Unload {
        source_incarnation: 101.try_into().unwrap(),
        capture: 1.try_into().unwrap(),
    };
    app.record_lifecycle_intent(&unload, &context).unwrap();
    let question = app
        .prepare_lifecycle_source_work(&unload, &context)
        .unwrap();
    state.lock().unwrap().source_probe = Some(Box::new(|r| {
        Ok(RawSourceObservation {
            work_binding: r.work_binding,
            resource: r.resource.clone(),
            source: r.source.clone(),
            configuration: br#"{"vcpu_count":1}"#.to_vec(),
            executable_sha256: [11; 32],
            kernel_sha256: [12; 32],
            kernel_bytes: 100,
            disk_bytes: 4096,
        })
    }));
    let source = app
        .observe_lifecycle_source_work(&question.work, &context)
        .unwrap();
    state.lock().unwrap().full_proposal = Some(FullCaptureWorkRequest {
        pause: source.work.pause_request().unwrap(),
        compatibility: VmCompatibility {
            snapshot_format: 1,
            tool: ContentDigest::from_sha256([1; 32]),
            cpu: ContentDigest::from_sha256([2; 32]),
            devices: ContentDigest::from_sha256([3; 32]),
            image_configuration: ContentDigest::from_sha256([4; 32]),
            writable_drives: vec![WritableDrive {
                drive_id: "rootfs".try_into().unwrap(),
                jail_relative_path: "rootfs.ext4".into(),
            }],
        },
        state_bytes: 4096,
        memory_bytes: 4096,
        disk_bytes: 4096,
        api_timeout_ms: 1000,
        worker_timeout_ms: 1000,
    });
    unload
}

fn running_state() -> Arc<Mutex<State>> {
    Arc::new(Mutex::new(State {
        epoch: TestEpoch::Matching,
        source: Some(SourceProcessIdentity {
            pid: 1234,
            start_time_ticks: 5678,
            boot_id: "fixture-boot".into(),
        }),
        ..State::default()
    }))
}

#[test]
fn h1_admit_pausing_revokes_data_and_spawn_data_relay_rejects_pausing_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let state = running_state();
    let (app, create, local, clock) =
        running_app_with_state(&dir.path().join("db"), Arc::clone(&state));
    let context = fixture::context();
    let identity = LifecycleAccessIdentity {
        protocol_version: sandproof_protocol::lifecycle::PROTOCOL_VERSION,
        center: create.center.clone(),
        node: create.request.binding.node.clone(),
        session: create.request.binding.session.clone(),
        operation: create.request.binding.key.clone(),
        accepted_version: create.accepted_version,
        incarnation: 101.try_into().unwrap(),
    };
    let (permit, _) = app
        .lifecycle_data_authorization(&identity, &context, DataKind::Exec)
        .unwrap();
    assert!(!*permit.revocation.borrow());

    let unload = prepare_unload_state(&app, &state, &create);

    // Block advance_current_workflow at acquire_sandbox so prepare_unload_drain does NOT run yet;
    // admit_lifecycle_frozen_full_capture alone must revoke existing permits when committing Pausing.
    app.inner
        .lock()
        .unwrap()
        .active_sandboxes
        .insert(local.sandbox);
    let res = app.advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node);
    assert_eq!(res, Err(ApplicationError::Busy));
    app.inner
        .lock()
        .unwrap()
        .active_sandboxes
        .remove(&local.sandbox);
    assert!(
        *permit.revocation.borrow(),
        "H1: committing Phase::Pausing must revoke data permits immediately before dropping lock"
    );

    // Test spawn_data_relay with an unrevoked DataPermit while sandbox is in Phase::Pausing
    // and its lifetime is expired: permits_relay_spawn must reject with NotFound BEFORE live_lifetime.
    let (_tx, rx) = watch::channel(false);
    let synthetic_permit = DataPermit {
        sandbox: permit.sandbox,
        kind: DataKind::Exec,
        target: permit.target,
        revocation: rx,
        drain: DataLease::default(),
        helper_gate: None,
        lifecycle: None,
    };
    clock
        .0
        .store(i64::MAX / 2, std::sync::atomic::Ordering::SeqCst);
    let Err(spawn_err) = app.spawn_data_relay(&synthetic_permit, false) else {
        panic!("spawn_data_relay must fail on Pausing sandbox");
    };
    assert_eq!(
        spawn_err,
        ApplicationError::NotFound,
        "H1: spawn_data_relay must pass real record.phase to permits_relay_spawn and reject Pausing immediately"
    );
}

#[test]
fn h2_mode1_prepare_unload_drain_fails_closed_when_phase_mutates_across_host_check() {
    let dir = tempfile::tempdir().unwrap();
    let state = running_state();
    let (app, create, local, _) =
        running_app_with_state(&dir.path().join("db"), Arc::clone(&state));
    let unload = prepare_unload_state(&app, &state, &create);

    app.inner
        .lock()
        .unwrap()
        .active_sandboxes
        .insert(local.sandbox);
    let _ = app.advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node);
    app.inner
        .lock()
        .unwrap()
        .active_sandboxes
        .remove(&local.sandbox);
    assert!(
        app.inner.lock().unwrap().branch_data_pins.is_empty(),
        "Mode 1 test must have no branch_data_pins"
    );

    let app_arc = Arc::new(app);
    let app_hook = Arc::clone(&app_arc);
    let sandbox = local.sandbox;
    state.lock().unwrap().data_gate_drained_hook = Some(Box::new(move |_| {
        let mut inner = app_hook.inner.lock().unwrap();
        let world = inner.journal.world().unwrap();
        let next_op = world
            .sandbox_record(sandbox)
            .and_then(|r| r.current_operation)
            .map_or(10, |o| o.id.0 + 1);
        inner
            .journal
            .apply(
                core::ControllerInput::Request(core::Request::Kill(core::KillRequest {
                    actor: core::Actor::Tenant(local.owner),
                    sandbox,
                    operation: core::OperationId(next_op),
                })),
                &mut NeverCrash,
            )
            .unwrap();
        Ok(true)
    }));

    let host = { Arc::clone(&app_arc.inner.lock().unwrap().host) };
    let result = app_arc.prepare_unload_drain(sandbox, host.as_ref());
    assert!(
        result.is_err(),
        "H2: Mode 1 prepare_unload_drain must fail closed when phase mutates across host.data_gate_drained, got {result:?}"
    );
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn h3_observe_or_dispatch_branch_freeze_checks_host_drain_when_lease_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let state = running_state();
    let (app, create, local, _) =
        running_app_with_state(&dir.path().join("db"), Arc::clone(&state));
    let context = fixture::context();
    let parent = LifecycleAccessIdentity {
        protocol_version: sandproof_protocol::lifecycle::PROTOCOL_VERSION,
        center: create.center.clone(),
        node: create.request.binding.node.clone(),
        session: create.request.binding.session.clone(),
        operation: create.request.binding.key.clone(),
        accepted_version: create.accepted_version,
        incarnation: 101.try_into().unwrap(),
    };
    app.configure_host_branching(HostBranchLimits {
        max_batches: 2,
        max_branches_per_vm: 2,
    })
    .unwrap();
    let mut op = parent.operation.clone();
    op.sequence = 9.try_into().unwrap();
    let key = HostBranchBatchKey {
        operation: op,
        batch: BranchBatchIdentity {
            parent: parent.session.clone(),
            incarnation: parent.incarnation,
            checkpoint: "checkpoint".try_into().unwrap(),
            batch: "batch".try_into().unwrap(),
        },
    };
    let planned = [BranchTarget {
        sandbox: "branch-a".try_into().unwrap(),
        port: 31_000.try_into().unwrap(),
    }];
    app.reserve_host_branch_batch(&parent, &context, &key, &planned)
        .unwrap();
    app.publish_host_branch_batch(&parent, &context, &key, &planned)
        .unwrap();

    // Create an unknown exit on parent data lease (strong_count=1, routes_dropped=true, drained=false).
    let (permit, _) = app
        .lifecycle_data_authorization(&parent, &context, DataKind::Exec)
        .unwrap();
    permit.drain.mark_unknown();
    drop(permit);

    // Build the Unload intent, observe branch snapshot BEFORE recording Unload, then record frozen Unload.
    let mut unload = create.clone();
    unload.accepted_version = 2;
    unload.request.binding.expected = ExpectedSession::Version(1);
    unload.request.binding.key.sequence = 2.try_into().unwrap();
    unload.request.operation = LifecycleOperation::Unload {
        source_incarnation: 101.try_into().unwrap(),
        capture: 1.try_into().unwrap(),
    };
    let snapshot = crate::application::branching::BranchSnapshot::from_observation(
        &unload,
        vec![crate::application::branching::BranchSnapshotMember {
            selector: BranchAccessSelector {
                batch: key.batch,
                operation: key.operation,
                branch: planned[0].sandbox.clone(),
            },
            target: planned[0].clone(),
            restored: None,
        }],
    )
    .unwrap();
    app.record_frozen_branch_unload(&snapshot, &context)
        .unwrap();
    let question = app
        .prepare_lifecycle_source_work(&unload, &context)
        .unwrap();
    state.lock().unwrap().source_probe = Some(Box::new(|r| {
        Ok(RawSourceObservation {
            work_binding: r.work_binding,
            resource: r.resource.clone(),
            source: r.source.clone(),
            configuration: br#"{"vcpu_count":1}"#.to_vec(),
            executable_sha256: [11; 32],
            kernel_sha256: [12; 32],
            kernel_bytes: 100,
            disk_bytes: 4096,
        })
    }));
    let source = app
        .observe_lifecycle_source_work(&question.work, &context)
        .unwrap();
    state.lock().unwrap().full_proposal = Some(FullCaptureWorkRequest {
        pause: source.work.pause_request().unwrap(),
        compatibility: VmCompatibility {
            snapshot_format: 1,
            tool: ContentDigest::from_sha256([1; 32]),
            cpu: ContentDigest::from_sha256([2; 32]),
            devices: ContentDigest::from_sha256([3; 32]),
            image_configuration: ContentDigest::from_sha256([4; 32]),
            writable_drives: vec![WritableDrive {
                drive_id: "rootfs".try_into().unwrap(),
                jail_relative_path: "rootfs.ext4".into(),
            }],
        },
        state_bytes: 4096,
        memory_bytes: 4096,
        disk_bytes: 4096,
        api_timeout_ms: 1000,
        worker_timeout_ms: 1000,
    });

    {
        let mut guard = state.lock().unwrap();
        guard.data_gate_drained_result = Some(false);
        guard.data_gate_drained_checks = 0;
    }

    let err = app
        .advance_recorded_frozen_lifecycle_unload(&unload, &unload.request.binding.node, &snapshot)
        .unwrap_err();
    assert_eq!(err, ApplicationError::Busy);
    assert!(
        state.lock().unwrap().data_gate_drained_checks >= 1,
        "H3: observe_or_dispatch_branch_freeze must consult host.data_gate_drained when DataLease::is_unknown()"
    );
    let world = app.inner.lock().unwrap().journal.world().unwrap();
    assert_eq!(
        world.sandbox_record(local.sandbox).unwrap().phase,
        core::Phase::Running,
        "H3: must not freeze or admit Pausing while host data gate is undrained"
    );
}

#[test]
fn h3_data_permit_and_data_target_reject_once_unload_or_destroy_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let state = running_state();
    let (app, create, local, _) =
        running_app_with_state(&dir.path().join("db"), Arc::clone(&state));
    let context = fixture::context();
    let secret = {
        let inner = app.inner.lock().unwrap();
        let world = inner.journal.world().unwrap();
        let generation = world.sandbox_record(local.sandbox).unwrap().generation;
        super::data_credentials::verify_target(&inner, local.sandbox, generation).unwrap()
    };
    assert!(app.data_permit(&secret, DataKind::Exec).is_ok());

    let mut unload = create.clone();
    unload.accepted_version = 2;
    unload.request.binding.expected = ExpectedSession::Version(1);
    unload.request.binding.key.sequence = 2.try_into().unwrap();
    unload.request.operation = LifecycleOperation::Unload {
        source_incarnation: 101.try_into().unwrap(),
        capture: 1.try_into().unwrap(),
    };
    app.record_lifecycle_intent(&unload, &context).unwrap();

    let Err(err) = app.data_permit(&secret, DataKind::Exec) else {
        panic!("H3: data_permit must fail once Unload is recorded");
    };
    assert_eq!(
        err,
        ApplicationError::NotFound,
        "H3: data_permit/data_target must reject once Unload is recorded in controller_lifecycle_inbox"
    );
}

#[cfg(unix)]
#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn h8_reclaimed_slot_release_propagates_save_backing_and_confirms_save_exit() {
    use crate::controller::checkpoint_material::{
        digest,
        tests::{material_version, plan, save_intent_for_plan},
    };

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("controller.db");
    let material_root = dir.path().canonicalize().unwrap().join("materials");
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700)
        .create(&material_root)
        .unwrap();
    let state = running_state();
    let app = fixture::application(&db, Arc::clone(&state), true);
    app.configure_checkpoint_materials(
        &material_root,
        crate::HostCheckpointMaterialLimits {
            max_checkpoints: 4,
            max_bytes: 1_048_576,
        },
    )
    .unwrap();

    let create = fixture::request();
    let context = fixture::context();
    app.record_lifecycle_intent(&create, &context).unwrap();
    app.establish_lifecycle_host_epoch().unwrap();
    let local = app
        .advance_lifecycle_create_with_verification(
            &create,
            &context,
            Some(fixture::fixture::template()),
            fixture::fixture::compute(),
            None,
        )
        .unwrap()
        .local
        .unwrap();

    let slot = app
        .inner
        .lock()
        .unwrap()
        .journal
        .host_slot_context(local.sandbox)
        .unwrap()
        .unwrap();

    let mut material = plan("whole-root-exit", 2);
    material.scope = sandproof_protocol::checkpoint::host::WHOLE_ROOT_SCOPE
        .try_into()
        .unwrap();
    material.operation.deployment = create.request.binding.node.deployment_id.clone();
    material.source.node = create.request.binding.node.clone();
    material.source.session = create.request.binding.session.clone();
    material.source.incarnation = 101.try_into().unwrap();
    material.operation.owner = create.request.binding.key.owner.clone();
    material.files[0].name = "process".try_into().unwrap();
    material.files[1].name = "layer-00".try_into().unwrap();
    let mut intent: SaveIntent = save_intent_for_plan(&material, 128);
    intent.node = create.request.binding.node.clone();
    let mut parent_key = create.request.binding.key.clone();
    parent_key.sequence = 1.try_into().unwrap();
    let dispatch = SaveDispatch {
        source_route: None,
        parent: LifecycleAccessIdentity {
            protocol_version: sandproof_protocol::lifecycle::PROTOCOL_VERSION,
            center: create.center.clone(),
            node: create.request.binding.node.clone(),
            session: create.request.binding.session.clone(),
            operation: parent_key,
            accepted_version: create.accepted_version,
            incarnation: 101.try_into().unwrap(),
        },
        intent,
    };
    let backing = crate::HostSaveBacking {
        slot,
        source: SourceProcessIdentity {
            pid: 1234,
            start_time_ticks: 5678,
            boot_id: "fixture-boot".into(),
        },
        backing: digest(b"whole-root backing"),
    };
    let version = material_version(
        &material,
        crate::CheckpointMaterialFormat::WholeRootV1,
        b"runtime",
    );
    {
        let mut inner = app.inner.lock().unwrap();
        inner
            .journal
            .register_checkpoint_material_version(&material_root, &version)
            .unwrap();
        material.accepted_request = serde_json::to_vec(&dispatch.intent).unwrap();
        let template = material.template;
        inner
            .journal
            .bind_captured_whole_root_version(&material_root, &mut material, template)
            .unwrap();
        inner
            .journal
            .admit_checkpoint_capture(
                &material_root,
                &dispatch.intent,
                Some(&version.key),
                Some((&dispatch, &backing)),
            )
            .unwrap();
    }
    let operation = material.key().unwrap();
    let (encoded, _) = material.encoding().unwrap();
    let manifest = digest(&encoded);
    {
        let inner = app.inner.lock().unwrap();
        inner
            .journal
            .test_connection()
            .execute(
                "INSERT INTO host_checkpoint_material_failed(operation,checkpoint,digest,plan) VALUES(?1,?2,?3,?4)",
                rusqlite::params![operation, material.checkpoint.as_str(), manifest.as_bytes(), encoded],
            )
            .unwrap();
    }

    // H8 part (b): Unload MUST be rejected while unsettled host_checkpoint_save_exit(released=0) exists.
    let mut unload = create.clone();
    unload.accepted_version = 2;
    unload.request.binding.expected = ExpectedSession::Version(1);
    unload.request.binding.key.sequence = 2.try_into().unwrap();
    unload.request.operation = LifecycleOperation::Unload {
        source_incarnation: 101.try_into().unwrap(),
        capture: 1.try_into().unwrap(),
    };
    assert!(
        app.record_lifecycle_intent(&unload, &context).is_err(),
        "H8(b): Unload must be rejected while unsettled host_checkpoint_save_exit(released=0) exists"
    );

    // H8 part (a): Kill/reclaim + release_reclaimed_slots must propagate backing and mark released=1.
    state.lock().unwrap().save_backing_on_release = Some(backing);
    let mut destroy = unload.clone();
    destroy.request.operation = LifecycleOperation::Destroy {};
    app.record_lifecycle_intent(&destroy, &context).unwrap();
    app.advance_current_workflow(local.sandbox).unwrap();

    let settled = app
        .checkpoint_save_exit(&context, &dispatch, &material_root)
        .unwrap();
    assert!(
        settled.is_some(),
        "H8(a): release_reclaimed_slots must propagate HostSaveBacking into save_exit::confirm so released=1"
    );
}

#[test]
fn h9_unknown_branch_pin_cleaned_on_slot_release_and_window_closes() {
    let dir = tempfile::tempdir().unwrap();
    let state = running_state();
    let (app, create, local, _) =
        running_app_with_state(&dir.path().join("db"), Arc::clone(&state));
    let context = fixture::context();
    let selector = BranchAccessSelector {
        batch: BranchBatchIdentity {
            parent: create.request.binding.session.clone(),
            incarnation: 101.try_into().unwrap(),
            checkpoint: "checkpoint".try_into().unwrap(),
            batch: "batch".try_into().unwrap(),
        },
        operation: create.request.binding.key.clone(),
        branch: "branch-a".try_into().unwrap(),
    };
    app.inner.lock().unwrap().branch_data_pins.insert(
        local.sandbox.0,
        [("branch-a".to_owned(), BranchPins::test_unknown(selector))]
            .into_iter()
            .collect(),
    );

    let mut destroy = create.clone();
    destroy.accepted_version = 2;
    destroy.request.binding.expected = ExpectedSession::Version(1);
    destroy.request.binding.key.sequence = 2.try_into().unwrap();
    destroy.request.operation = LifecycleOperation::Destroy {};
    app.record_lifecycle_intent(&destroy, &context).unwrap();
    app.advance_current_workflow(local.sandbox).unwrap();
    assert!(app.lifecycle_destroy_cleaned(&destroy, &context).unwrap());
    let terminal = TerminalLifecycleObservation {
        request: destroy,
        status: TerminalStatus::Cleaned,
    };
    app.confirm_lifecycle_terminal(&terminal, &context).unwrap();
    let close = LifecycleWindowClose { terminal };
    assert!(
        app.close_lifecycle_window(&close, &context).is_ok(),
        "H9: close_lifecycle_window must succeed after Destroy + slot release even when branch pin hit mark_unknown()"
    );
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct FullTestEvidence {
    resource: sandproof_protocol::ResourceRef,
    command: core::Command,
}
impl sandproof_protocol::ResourceEvidence for FullTestEvidence {
    fn resource(&self) -> &sandproof_protocol::ResourceRef {
        &self.resource
    }
}
impl crate::HostEvidence for FullTestEvidence {
    fn validates(&self, command: &core::Command) -> bool {
        &self.command == command
    }
    fn capture_manifest_digest(&self, command: &core::Command) -> Option<ContentDigest> {
        (self.command == *command
            && matches!(
                command,
                core::Command::SealSnapshot { .. } | core::Command::CommitSnapshot { .. }
            ))
        .then_some(ContentDigest::from_sha256([88; 32]))
    }
    fn capture_material_bytes(&self, command: &core::Command) -> Option<u64> {
        self.capture_manifest_digest(command).map(|_| 12288)
    }
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn m5_kill_sandbox_refuses_host_slot_releasing_race() {
    let dir = tempfile::tempdir().unwrap();
    let state = running_state();
    let (app, create, local, _) =
        running_app_with_state(&dir.path().join("db"), Arc::clone(&state));
    let context = fixture::context();
    let unload = prepare_unload_state(&app, &state, &create);
    let full = state.lock().unwrap().full_proposal.clone().unwrap();

    // Advance into Phase::Pausing via production advance_recorded_lifecycle_unload (blocking
    // advance_current_workflow at active_sandboxes so we drive the Paused steps deterministically).
    app.inner
        .lock()
        .unwrap()
        .active_sandboxes
        .insert(local.sandbox);
    let _ = app.advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node);
    app.inner
        .lock()
        .unwrap()
        .active_sandboxes
        .remove(&local.sandbox);

    // Drive journal capture workflow through Paused (all VM/slot resources reclaimed, non-terminal).
    let external_id = {
        let mut inner = app.inner.lock().unwrap();
        let record = inner
            .journal
            .lifecycle_source_work(&create.request.binding.node)
            .unwrap()
            .into_iter()
            .find(|r| r.work.request() == &unload)
            .unwrap();
        for _ in 0..32 {
            let world = inner.journal.world().unwrap();
            match core::workflow::next_step(&world, local.sandbox) {
                core::workflow::WorkflowStep::Apply(input) => {
                    inner.journal.apply(*input, &mut NeverCrash).unwrap();
                }
                core::workflow::WorkflowStep::Claim => {
                    let action = inner
                        .journal
                        .claim_next(Some(local.sandbox), &mut NeverCrash)
                        .unwrap()
                        .unwrap();
                    let seal_worker =
                        if matches!(action.command.command(), core::Command::SealSnapshot { .. }) {
                            let binding = crate::capture::CaptureWorkerBinding::new(
                                SourceProcessIdentity {
                                    pid: 1235,
                                    start_time_ticks: 5679,
                                    boot_id: "fixture-boot".into(),
                                },
                                ContentDigest::from_sha256([5; 32]),
                            )
                            .unwrap();
                            let _ = inner
                                .journal
                                .authorize_lifecycle_full_capture(
                                    &record.work,
                                    &context,
                                    &action,
                                    binding.clone(),
                                    10,
                                    &mut NeverCrash,
                                )
                                .unwrap();
                            Some(binding)
                        } else {
                            None
                        };
                    let receipt = sandproof_protocol::WorkReceipt {
                        identity: action.identity.clone(),
                        outcome: sandproof_protocol::WorkOutcome::ObservedSuccess(
                            FullTestEvidence {
                                resource: action.identity.resource.clone(),
                                command: action.command.command().clone(),
                            },
                        ),
                    };
                    inner.journal.complete(&receipt, &mut NeverCrash).unwrap();
                    if let Some(binding) = seal_worker {
                        let observation = crate::capture::CaptureRequestEndObservation {
                            action,
                            full_work_binding: full.binding_digest().unwrap(),
                            worker: binding,
                            source: record.work.requirement().source.clone(),
                            outcome: crate::capture::CaptureRequestEndOutcome::Returned {
                                http_status: 204,
                            },
                        };
                        inner
                            .journal
                            .record_lifecycle_capture_request_end(
                                &record.work,
                                &context,
                                observation,
                                &mut NeverCrash,
                            )
                            .unwrap();
                    }
                }
                core::workflow::WorkflowStep::Complete => break,
                other => panic!("unexpected workflow step: {other:?}"),
            }
        }
        let slot = inner
            .journal
            .host_slot_context(local.sandbox)
            .unwrap()
            .unwrap();
        let external_id = inner
            .journal
            .sandbox_id(local.sandbox)
            .unwrap()
            .as_str()
            .to_owned();
        inner
            .journal
            .begin_host_slot_release(slot, &mut NeverCrash)
            .unwrap();
        external_id
    };

    let err = app
        .kill(&local.owner.0.to_string(), &external_id)
        .unwrap_err();
    assert_eq!(
        err,
        ApplicationError::OutcomeUnknown,
        "M5: kill must refuse when host slot is in HostSlotPhase::Releasing"
    );
}

#[cfg(unix)]
#[test]
fn m9_release_reclaimed_slots_retains_live_restored_data_revocations() {
    let dir = tempfile::tempdir().unwrap();
    let state = running_state();
    let (app, create, local, _) =
        running_app_with_state(&dir.path().join("db"), Arc::clone(&state));

    let mut inner = app.inner.lock().unwrap();
    let (tx, rx) = watch::channel(true);
    drop(rx);
    inner.data_revocations.insert(local.sandbox.0, vec![tx]);
    let pin = super::checkpoint_sdk_data::RestoredDataPins::new(RestoreRouteIdentity {
        operation: create.request.binding.key.clone(),
        execution: TargetExecution {
            session: create.request.binding.session.clone(),
            incarnation: 101.try_into().unwrap(),
            generation: 2.try_into().unwrap(),
            target: TargetId::Original {
                session: create.request.binding.session,
            },
        },
        port: 31_000.try_into().unwrap(),
        listener: ContentDigest::from_sha256([9; 32]),
    });
    let _active_rx = pin.subscribe();
    inner
        .restored_data_revocations
        .insert(local.sandbox.0, [(31_000, pin)].into_iter().collect());

    release_reclaimed_slots(&mut inner).unwrap();
    assert!(
        inner
            .restored_data_revocations
            .contains_key(&local.sandbox.0),
        "M9: release_reclaimed_slots must NOT remove live/undrained restored_data_revocations"
    );
}

#[test]
fn h2_mode1_prepare_unload_drain_fails_closed_when_context_mutates_across_host_check() {
    let dir = tempfile::tempdir().unwrap();
    let state = running_state();
    let (app, create, local, _) =
        running_app_with_state(&dir.path().join("db"), Arc::clone(&state));
    let unload = prepare_unload_state(&app, &state, &create);

    app.inner
        .lock()
        .unwrap()
        .active_sandboxes
        .insert(local.sandbox);
    let _ = app.advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node);
    app.inner
        .lock()
        .unwrap()
        .active_sandboxes
        .remove(&local.sandbox);

    // Mutate host_slot_context (unbind/clear slot binding on sandbox via maintenance) while
    // unlocked inside host.data_gate_drained, keeping phase == Pausing!
    let app_arc = Arc::new(app);
    let app_hook = Arc::clone(&app_arc);
    let sandbox = local.sandbox;
    state.lock().unwrap().data_gate_drained_hook = Some(Box::new(move |_| {
        let inner = app_hook.inner.lock().unwrap();
        let slot = inner.journal.host_slot_context(sandbox).unwrap().unwrap();
        // Force slot release/context change directly on host_slots table or via journal.
        // Changing binding.generation in host_slots simulates a slot rebind/context drift.
        inner
            .journal
            .test_connection()
            .execute(
                "DELETE FROM controller_host_slots WHERE position = ?1",
                [i64::try_from(slot.position.0).unwrap()],
            )
            .unwrap();
        Ok(true)
    }));

    let host = { Arc::clone(&app_arc.inner.lock().unwrap().host) };
    let result = app_arc.prepare_unload_drain(sandbox, host.as_ref());
    assert!(
        result.is_err(),
        "H2: Mode 1 prepare_unload_drain must fail closed when host_slot_context changes across host.data_gate_drained, got {result:?}"
    );
}

#[test]
fn h9_branch_pins_routes_dropped_allows_unknown_lease_when_revoked_and_unpinned() {
    let create = fixture::request();
    let selector = BranchAccessSelector {
        batch: BranchBatchIdentity {
            parent: create.request.binding.session,
            incarnation: 101.try_into().unwrap(),
            checkpoint: "checkpoint".try_into().unwrap(),
            batch: "batch".try_into().unwrap(),
        },
        operation: create.request.binding.key,
        branch: "branch-a".try_into().unwrap(),
    };
    let pin = BranchPins::test_unknown(selector);
    assert!(
        !pin.routes_dropped(),
        "unrevoked pin must not report routes_dropped"
    );
    pin.revoke();
    assert!(
        pin.routes_dropped(),
        "H9: revoked & unpinned branch pin with unknown exit must report routes_dropped() so reconfirm_recorded_branch_cleanup reaches host.branch_data_gate_drained"
    );
    assert!(
        !pin.drained(),
        "pin.drained() remains false until host confirms drain"
    );
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn c6_c7_matches_current_stop_and_abort_prepare_accept_resume() {
    let dir = tempfile::tempdir().unwrap();
    let journal = fixture::open(&dir.path().join("db"));
    let ns = "0123456789abcdef";
    let owner = core::TenantId(1);
    let actor = core::Actor::Tenant(owner);
    let sandbox = core::SandboxId(1);
    let workspace = core::FsId(1);
    let file_policy = core::FilePolicyRef {
        digest: core::PolicyDigest(1),
    };
    let mut world = core::handle_controller(
        &core::initial_world(),
        core::ControllerInput::Request(core::Request::Create(core::CreateRequest {
            actor: actor.clone(),
            owner,
            sandbox,
            workspace,
            file_policy,
            policy: core::NetworkPolicy::DenyAll,
            operation: core::OperationId(1),
        })),
    )
    .unwrap()
    .next;

    let drive_to_stable = |w: &mut core::World| {
        for _ in 0..64 {
            let ready = w
                .effect_ids()
                .iter()
                .find(|id| {
                    w.effect_status(id) == Some(core::EffectStatus::Committed)
                        && core::handle_controller(
                            w,
                            core::ControllerInput::Effect(core::EffectInput::Dispatch(
                                (*id).clone(),
                            )),
                        )
                        .is_ok_and(|d| {
                            core::handle_controller(
                                &d.next,
                                core::ControllerInput::Worker((*id).clone()),
                            )
                            .is_ok()
                        })
                })
                .cloned();
            if let Some(id) = ready {
                *w = core::handle_controller(
                    w,
                    core::ControllerInput::Effect(core::EffectInput::Dispatch(id.clone())),
                )
                .unwrap()
                .next;
                *w = core::handle_controller(w, core::ControllerInput::Worker(id.clone()))
                    .unwrap()
                    .next;
                *w = core::handle_controller(
                    w,
                    core::ControllerInput::Effect(core::EffectInput::Receipt(
                        id,
                        core::EffectOutcome::Succeeded(core::ResultDigest(1)),
                    )),
                )
                .unwrap()
                .next;
                continue;
            }
            match core::workflow::next_step(w, sandbox) {
                core::workflow::WorkflowStep::Apply(input) => {
                    *w = core::handle_controller(w, *input).unwrap().next;
                }
                core::workflow::WorkflowStep::PublishRunning => {
                    *w = core::handle_controller(
                        w,
                        core::ControllerInput::Publication(core::PublicationInput::Running(
                            sandbox,
                        )),
                    )
                    .unwrap()
                    .next;
                    break;
                }
                core::workflow::WorkflowStep::Complete => break,
                other => panic!("unexpected workflow step: {other:?}"),
            }
        }
    };

    drive_to_stable(&mut world);
    world = core::handle_controller(
        &world,
        core::ControllerInput::Request(core::Request::Pause(core::PauseRequest {
            actor: actor.clone(),
            sandbox,
            operation: core::OperationId(2),
        })),
    )
    .unwrap()
    .next;
    drive_to_stable(&mut world);
    let resume_op = core::OperationId(3);
    let resumed = core::handle_controller(
        &world,
        core::ControllerInput::Request(core::Request::Resume(core::ResumeRequest {
            actor,
            sandbox,
            operation: resume_op,
        })),
    )
    .unwrap()
    .next;

    let fail_resume_on = |mut w: core::World, fail_activate: bool| -> core::World {
        for _ in 0..32 {
            if w.sandbox_record(sandbox)
                .is_some_and(|r| r.phase == core::Phase::Revoking)
            {
                break;
            }
            let ready = w
                .effect_ids()
                .iter()
                .find(|id| {
                    w.effect_status(id) == Some(core::EffectStatus::Committed)
                        && core::handle_controller(
                            &w,
                            core::ControllerInput::Effect(core::EffectInput::Dispatch(
                                (*id).clone(),
                            )),
                        )
                        .is_ok_and(|d| {
                            let target = if fail_activate {
                                matches!(id.command(), core::Command::ActivateVm { .. })
                            } else {
                                matches!(id.command(), core::Command::PrepareVm { .. })
                            };
                            target
                                || core::handle_controller(
                                    &d.next,
                                    core::ControllerInput::Worker((*id).clone()),
                                )
                                .is_ok()
                        })
                })
                .cloned();
            if let Some(id) = ready {
                w = core::handle_controller(
                    &w,
                    core::ControllerInput::Effect(core::EffectInput::Dispatch(id.clone())),
                )
                .unwrap()
                .next;
                let target = if fail_activate {
                    matches!(id.command(), core::Command::ActivateVm { .. })
                } else {
                    matches!(id.command(), core::Command::PrepareVm { .. })
                };
                if target {
                    w = core::handle_controller(
                        &w,
                        core::ControllerInput::Effect(core::EffectInput::Receipt(
                            id,
                            core::EffectOutcome::Failed(core::FailureKind::InternalFailure),
                        )),
                    )
                    .unwrap()
                    .next;
                    continue;
                }
                w = core::handle_controller(&w, core::ControllerInput::Worker(id.clone()))
                    .unwrap()
                    .next;
                w = core::handle_controller(
                    &w,
                    core::ControllerInput::Effect(core::EffectInput::Receipt(
                        id,
                        core::EffectOutcome::Succeeded(core::ResultDigest(1)),
                    )),
                )
                .unwrap()
                .next;
                continue;
            }
            match core::workflow::next_step(&w, sandbox) {
                core::workflow::WorkflowStep::Apply(input) => {
                    w = core::handle_controller(&w, *input).unwrap().next;
                }
                other => panic!("unexpected resume step: {other:?}"),
            }
        }
        if let core::workflow::WorkflowStep::Apply(input) = core::workflow::next_step(&w, sandbox) {
            w = core::handle_controller(&w, *input).unwrap().next;
        }
        w
    };

    let abort_world = fail_resume_on(resumed.clone(), false);
    let abort_record = abort_world.sandbox_record(sandbox).unwrap();
    assert_eq!(abort_record.phase, core::Phase::Revoking);
    assert_eq!(
        abort_record.current_operation.unwrap().kind,
        core::OperationKind::Resume
    );
    let abort_plan = abort_world
        .operation_plan(core::OperationKey {
            sandbox,
            operation: resume_op,
        })
        .unwrap();

    let stop_world = fail_resume_on(resumed, true);
    let stop_record = stop_world.sandbox_record(sandbox).unwrap();
    assert_eq!(stop_record.phase, core::Phase::Revoking);
    assert_eq!(
        stop_record.current_operation.unwrap().kind,
        core::OperationKind::Resume
    );
    let stop_plan = stop_world
        .operation_plan(core::OperationKey {
            sandbox,
            operation: resume_op,
        })
        .unwrap();

    let make_action = |command: core::Command, epoch, generation, vm: core::VmId| {
        let logical = core::LogicalEffectId { command };
        sandproof_protocol::WorkAction {
            identity: sandproof_protocol::ActionIdentity {
                protocol_version: sandproof_protocol::PROTOCOL_VERSION,
                owner: sandproof_protocol::TenantId::try_from("tenant-1").unwrap(),
                sandbox: sandproof_protocol::SandboxId::try_from(format!("sb-{ns}-1")).unwrap(),
                operation: sandproof_protocol::OperationId::try_from(format!("op-{ns}-1-3"))
                    .unwrap(),
                epoch,
                generation,
                logical_action: sandproof_protocol::LogicalActionId::try_from("act-1").unwrap(),
                attempt: 1,
                resource: sandproof_protocol::ResourceRef {
                    kind: sandproof_protocol::ResourceKind::Vm,
                    id: sandproof_protocol::ResourceId::try_from(format!("vm-{}", vm.0)).unwrap(),
                },
            },
            command: core::EffectId {
                logical,
                attempt: 1,
            },
        }
    };
    let stop_vm = stop_plan.vm.unwrap();
    let stop_action = make_action(
        core::Command::StopVm {
            sandbox,
            epoch: stop_record.epoch,
            generation: stop_record.generation,
            vm: stop_vm,
        },
        stop_record.epoch,
        stop_record.generation,
        stop_vm,
    );
    let abort_vm = abort_plan.vm.unwrap();
    let abort_slot = abort_plan.slot.unwrap();
    let abort_action = make_action(
        core::Command::AbortPrepare {
            sandbox,
            epoch: abort_record.epoch,
            generation: abort_record.generation,
            vm: abort_vm,
            slot: abort_slot,
        },
        abort_record.epoch,
        abort_record.generation,
        abort_vm,
    );
    assert!(
        journal
            .matches_current_stop(&stop_world, &stop_action)
            .unwrap(),
        "C7 glue: matches_current_stop must accept OperationKind::Resume"
    );
    assert!(
        journal
            .matches_current_abort_prepare(&abort_world, &abort_action)
            .unwrap(),
        "C6 glue: matches_current_abort_prepare must accept OperationKind::Resume"
    );
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct CrashCaptureEvidence {
    resource: sandproof_protocol::ResourceRef,
    command: core::Command,
    source: Option<SourceProcessIdentity>,
}

impl sandproof_protocol::ResourceEvidence for CrashCaptureEvidence {
    fn resource(&self) -> &sandproof_protocol::ResourceRef {
        &self.resource
    }
}

impl crate::HostEvidence for CrashCaptureEvidence {
    fn validates(&self, command: &core::Command) -> bool {
        &self.command == command
    }

    fn source_process_identity(
        &self,
        command: &core::Command,
        resource: &sandproof_protocol::ResourceRef,
    ) -> Option<SourceProcessIdentity> {
        (self.command == *command
            && self.resource == *resource
            && matches!(
                command,
                core::Command::PrepareVm { .. } | core::Command::ActivateVm { .. }
            ))
        .then(|| self.source.clone())
        .flatten()
    }

    fn capture_manifest_digest(&self, command: &core::Command) -> Option<ContentDigest> {
        (self.command == *command
            && matches!(
                command,
                core::Command::SealSnapshot { .. } | core::Command::CommitSnapshot { .. }
            ))
        .then_some(ContentDigest::from_sha256([88; 32]))
    }

    fn capture_material_bytes(&self, command: &core::Command) -> Option<u64> {
        self.capture_manifest_digest(command).map(|_| 12_288)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CrashInjectionTarget {
    FreezeVm,
    PostCommitStopVm,
    PostCommitCleanupVm,
    PostBeginReleaseLifecycleSlot,
    TerminalCleanupVm,
    TerminalCleanupSlot,
}

#[derive(Default)]
#[allow(clippy::struct_excessive_bools, reason = "test physical state flags")]
struct CrashCaptureState {
    crash_target: Option<CrashInjectionTarget>,
    physical_frozen: bool,
    physical_sealed: bool,
    physical_committed: bool,
    physical_vm_stopped: bool,
    physical_vm_cleaned: bool,
    physical_slot_closed: bool,
    lifecycle_slot_released: bool,
    observed_capture_none_count: usize,
    executed_capture_commands: Vec<&'static str>,
    reclaimed_terminal_cleanups: usize,
    executed_terminal_slots: usize,
    generic_executed: Vec<sandproof_protocol::WorkAction<core::EffectId>>,
}

struct FakePreparedFullCapture {
    action: sandproof_protocol::WorkAction<core::EffectId>,
    binding: crate::capture::CaptureWorkerBinding,
    capture: Arc<Mutex<CrashCaptureState>>,
}

impl crate::capture::PreparedFullCapture<CrashCaptureEvidence> for FakePreparedFullCapture {
    fn binding(&self) -> crate::capture::CaptureWorkerBinding {
        self.binding.clone()
    }

    fn release(
        self: Box<Self>,
        _permit: crate::capture::FullCaptureLaunchPermit,
    ) -> crate::capture::FullCaptureResult<CrashCaptureEvidence> {
        self.capture.lock().unwrap().physical_sealed = true;
        crate::capture::FullCaptureResult::Captured(sandproof_protocol::WorkReceipt {
            identity: self.action.identity.clone(),
            outcome: sandproof_protocol::WorkOutcome::ObservedSuccess(CrashCaptureEvidence {
                resource: self.action.identity.resource.clone(),
                command: self.action.command.command().clone(),
                source: None,
            }),
        })
    }
}

struct CrashRecoveryHost {
    base: TestHost,
    capture: Arc<Mutex<CrashCaptureState>>,
}

impl CrashRecoveryHost {
    fn receipt(
        action: &sandproof_protocol::WorkAction<core::EffectId>,
        source: Option<SourceProcessIdentity>,
    ) -> sandproof_protocol::WorkReceipt<CrashCaptureEvidence> {
        sandproof_protocol::WorkReceipt {
            identity: action.identity.clone(),
            outcome: sandproof_protocol::WorkOutcome::ObservedSuccess(CrashCaptureEvidence {
                resource: action.identity.resource.clone(),
                command: action.command.command().clone(),
                source,
            }),
        }
    }
}

impl crate::application::WorkEvidence for CrashRecoveryHost {
    type Evidence = CrashCaptureEvidence;
}

impl crate::application::WorkExecution for CrashRecoveryHost {
    fn propose_lifecycle_full(
        &self,
        pause: &crate::capture::PauseWorkRequest,
        source: &crate::capture::SourceObservationRequirement,
        has_frozen_roster: bool,
    ) -> Result<FullCaptureWorkRequest, ApplicationError> {
        self.base
            .propose_lifecycle_full(pause, source, has_frozen_roster)
    }

    fn prepare_lifecycle_capture_worker(
        &self,
        action: &sandproof_protocol::WorkAction<core::EffectId>,
        _full: &FullCaptureWorkRequest,
        _source: &crate::capture::SourceObservationRequirement,
    ) -> Result<Box<dyn crate::capture::PreparedFullCapture<Self::Evidence>>, ApplicationError>
    {
        let binding = crate::capture::CaptureWorkerBinding::new(
            SourceProcessIdentity {
                pid: 2235,
                start_time_ticks: 6679,
                boot_id: "fixture-boot".into(),
            },
            ContentDigest::from_sha256([5; 32]),
        )
        .map_err(|_| ApplicationError::Busy)?;
        Ok(Box::new(FakePreparedFullCapture {
            action: action.clone(),
            binding,
            capture: Arc::clone(&self.capture),
        }))
    }

    fn execute_lifecycle_capture_action(
        &self,
        action: &sandproof_protocol::WorkAction<core::EffectId>,
        _full: &FullCaptureWorkRequest,
        _source: &crate::capture::SourceObservationRequirement,
        _worker: Option<&crate::capture::CaptureWorkerBinding>,
        committed: Option<&crate::capture::CommittedCaptureExpectation>,
    ) -> Result<sandproof_protocol::WorkReceipt<Self::Evidence>, crate::WorkerTransportError> {
        let mut st = self.capture.lock().unwrap();
        match action.command.command() {
            core::Command::FreezeVm { .. } => {
                st.executed_capture_commands.push("FreezeVm");
                if st.crash_target == Some(CrashInjectionTarget::FreezeVm) {
                    st.crash_target = None;
                    return Err(crate::WorkerTransportError::ReplyLost);
                }
                st.physical_frozen = true;
            }
            core::Command::CommitSnapshot { .. } => {
                st.executed_capture_commands.push("CommitSnapshot");
                st.physical_committed = true;
            }
            core::Command::StopVm { .. } => {
                st.executed_capture_commands.push("StopVm");
                if committed.is_none() {
                    return Err(crate::WorkerTransportError::ConnectionLost);
                }
                if st.crash_target == Some(CrashInjectionTarget::PostCommitStopVm) {
                    st.crash_target = None;
                    return Err(crate::WorkerTransportError::ReplyLost);
                }
                st.physical_vm_stopped = true;
            }
            core::Command::CleanupVm { .. } => {
                st.executed_capture_commands.push("CleanupVm");
                if committed.is_none() || !st.physical_vm_stopped {
                    return Err(crate::WorkerTransportError::ConnectionLost);
                }
                if st.crash_target == Some(CrashInjectionTarget::PostCommitCleanupVm) {
                    st.crash_target = None;
                    return Err(crate::WorkerTransportError::ReplyLost);
                }
                st.physical_vm_cleaned = true;
            }
            core::Command::CleanupSlot { .. } => {
                st.executed_capture_commands.push("CleanupSlot");
                if committed.is_none() || !st.physical_vm_cleaned {
                    return Err(crate::WorkerTransportError::ConnectionLost);
                }
                st.physical_slot_closed = true;
            }
            _ => return Err(crate::WorkerTransportError::ConnectionLost),
        }
        Ok(Self::receipt(action, None))
    }

    fn execute(
        &self,
        action: &sandproof_protocol::WorkAction<core::EffectId>,
    ) -> Result<sandproof_protocol::WorkReceipt<Self::Evidence>, crate::WorkerTransportError> {
        {
            let mut st = self.capture.lock().unwrap();
            match action.command.command() {
                core::Command::CleanupVm { .. } => {
                    if st.crash_target == Some(CrashInjectionTarget::TerminalCleanupVm) {
                        st.crash_target = None;
                        return Err(crate::WorkerTransportError::ReplyLost);
                    }
                    st.physical_vm_cleaned = true;
                }
                core::Command::CleanupSlot { .. } => {
                    if st.crash_target == Some(CrashInjectionTarget::TerminalCleanupSlot) {
                        st.crash_target = None;
                        return Err(crate::WorkerTransportError::ReplyLost);
                    }
                    st.executed_terminal_slots += 1;
                    st.physical_slot_closed = true;
                }
                core::Command::StopVm { .. } => {
                    st.physical_vm_stopped = true;
                }
                _ => {}
            }
            st.generic_executed.push(action.clone());
        }
        let source = self.base.0.lock().unwrap().source.clone();
        Ok(Self::receipt(action, source))
    }
}

impl crate::application::WorkRecovery for CrashRecoveryHost {
    fn observe_lifecycle_original_continue_exit(
        &self,
        action: &sandproof_protocol::WorkAction<core::EffectId>,
        work: &crate::capture::OriginalContinueWorkRequest,
    ) -> Option<crate::capture::OriginalContinueExitObservation> {
        self.base
            .observe_lifecycle_original_continue_exit(action, work)
    }

    fn observe_lifecycle_restore_exit(
        &self,
        action: &sandproof_protocol::WorkAction<core::EffectId>,
        work: &crate::capture::RestoreWorkRequest,
    ) -> Option<crate::capture::RestoreCandidateExitObservation> {
        self.base.observe_lifecycle_restore_exit(action, work)
    }

    fn observe_lifecycle_capture_request_end(
        &self,
        action: &sandproof_protocol::WorkAction<core::EffectId>,
        full: &FullCaptureWorkRequest,
        source: &crate::capture::SourceObservationRequirement,
        worker: &crate::capture::CaptureWorkerBinding,
    ) -> Option<crate::capture::CaptureRequestEndObservation> {
        if !self.capture.lock().unwrap().physical_sealed {
            return None;
        }
        Some(crate::capture::CaptureRequestEndObservation {
            action: action.clone(),
            full_work_binding: full.binding_digest().ok()?,
            worker: worker.clone(),
            source: source.source.clone(),
            outcome: crate::capture::CaptureRequestEndOutcome::Returned { http_status: 204 },
        })
    }

    fn observe_lifecycle_capture_action(
        &self,
        action: &sandproof_protocol::WorkAction<core::EffectId>,
        _full: &FullCaptureWorkRequest,
        _source: &crate::capture::SourceObservationRequirement,
        _worker: Option<&crate::capture::CaptureWorkerBinding>,
        committed: Option<&crate::capture::CommittedCaptureExpectation>,
    ) -> Option<sandproof_protocol::WorkReceipt<Self::Evidence>> {
        let mut st = self.capture.lock().unwrap();
        let ready = match action.command.command() {
            core::Command::FreezeVm { .. } => st.physical_frozen,
            core::Command::CommitSnapshot { .. } => st.physical_committed,
            core::Command::StopVm { .. } => committed.is_some() && st.physical_vm_stopped,
            core::Command::CleanupVm { .. } => committed.is_some() && st.physical_vm_cleaned,
            core::Command::CleanupSlot { .. } => committed.is_some() && st.physical_slot_closed,
            _ => false,
        };
        if ready {
            Some(Self::receipt(action, None))
        } else {
            st.observed_capture_none_count += 1;
            None
        }
    }

    fn observe(
        &self,
        action: &sandproof_protocol::WorkAction<core::EffectId>,
    ) -> Option<sandproof_protocol::WorkReceipt<Self::Evidence>> {
        let st = self.capture.lock().unwrap();
        let ready = match action.command.command() {
            core::Command::CleanupVm { .. } => st.physical_vm_cleaned,
            core::Command::CleanupSlot { .. } => st.physical_slot_closed,
            core::Command::StopVm { .. } => st.physical_vm_stopped,
            _ => st.generic_executed.contains(action),
        };
        ready.then(|| Self::receipt(action, None))
    }

    fn reclaim_incomplete_prepare(
        &self,
        action: &sandproof_protocol::WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        self.base.reclaim_incomplete_prepare(action)
    }

    fn reclaim_incomplete_cleanup(
        &self,
        action: &sandproof_protocol::WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        if !matches!(action.command.command(), core::Command::CleanupVm { .. }) {
            return Err(ApplicationError::Busy);
        }
        let mut st = self.capture.lock().unwrap();
        st.reclaimed_terminal_cleanups += 1;
        st.physical_vm_cleaned = true;
        Ok(())
    }
}

impl crate::application::HostSlots for CrashRecoveryHost {
    fn bind_host_slot(
        &self,
        context: &crate::HostSlotContext,
        may_install: bool,
    ) -> Result<(), ApplicationError> {
        self.base.bind_host_slot(context, may_install)
    }

    fn release_host_slot(&self, context: &crate::HostSlotContext) -> Result<(), ApplicationError> {
        self.base.release_host_slot(context)
    }

    fn release_lifecycle_host_slot(
        &self,
        context: &crate::HostSlotContext,
        _full: &FullCaptureWorkRequest,
        _source: &crate::capture::SourceObservationRequirement,
        _committed: &crate::capture::CommittedCaptureExpectation,
    ) -> Result<(), ApplicationError> {
        {
            let mut st = self.capture.lock().unwrap();
            if st.crash_target == Some(CrashInjectionTarget::PostBeginReleaseLifecycleSlot) {
                st.crash_target = None;
                return Err(ApplicationError::Busy);
            }
        }
        self.base.release_host_slot(context)?;
        self.capture.lock().unwrap().lifecycle_slot_released = true;
        Ok(())
    }
}

impl crate::application::DataRelay for CrashRecoveryHost {
    fn acquire_data_gate(
        &self,
        sandbox: core::SandboxId,
        vm: core::VmId,
        generation: core::Generation,
    ) -> Result<Option<std::fs::File>, ApplicationError> {
        self.base.acquire_data_gate(sandbox, vm, generation)
    }

    fn acquire_checkpoint_gate(
        &self,
        sandbox: core::SandboxId,
        vm: core::VmId,
        generation: core::Generation,
    ) -> Result<Option<std::fs::File>, ApplicationError> {
        self.base.acquire_checkpoint_gate(sandbox, vm, generation)
    }

    fn data_gate_drained(
        &self,
        context: &crate::HostSlotContext,
    ) -> Result<bool, ApplicationError> {
        self.base.data_gate_drained(context)
    }
}

impl crate::application::HostCapacity for CrashRecoveryHost {
    fn observe_lifecycle_source(
        &self,
        requirement: &crate::capture::SourceObservationRequirement,
    ) -> Result<RawSourceObservation, crate::WorkerTransportError> {
        self.base.observe_lifecycle_source(requirement)
    }

    fn observe_host_epoch(
        &self,
        requirement: &crate::capture::HostEpochRequirement,
    ) -> Result<crate::capture::HostEpochObservation, crate::WorkerTransportError> {
        self.base.observe_host_epoch(requirement)
    }

    fn available_disk_bytes(&self) -> Result<u64, ApplicationError> {
        self.base.available_disk_bytes()
    }

    fn available_compute(&self) -> Result<(u64, u64), ApplicationError> {
        self.base.available_compute()
    }

    fn validate_physical_storage(
        &self,
        profile: &crate::physical_storage::PhysicalStorageProfile,
        pool: &crate::physical_storage::PhysicalPool,
    ) -> Result<(), ApplicationError> {
        self.base.validate_physical_storage(profile, pool)
    }
}

impl crate::application::LaunchConfiguration for CrashRecoveryHost {
    fn put_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        secret: &str,
    ) -> Result<(), ApplicationError> {
        self.base.put_secret(sandbox, generation, secret)
    }

    fn has_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
    ) -> Result<bool, ApplicationError> {
        self.base.has_secret(sandbox, generation)
    }

    fn token_for(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
    ) -> Result<String, ApplicationError> {
        self.base.token_for(sandbox, generation)
    }

    fn put_bound_launch_config(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        secret: &str,
        options: &crate::CreateOptions,
    ) -> Result<(), ApplicationError> {
        self.base
            .put_bound_launch_config(sandbox, generation, secret, options)
    }

    fn has_bound_launch_config(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        options: &crate::CreateOptions,
    ) -> Result<bool, ApplicationError> {
        self.base
            .has_bound_launch_config(sandbox, generation, options)
    }
}

impl crate::application::TemplateArtifacts for CrashRecoveryHost {
    fn validate_template(
        &self,
        template: &crate::templates::TemplateBinding,
    ) -> Result<(), ApplicationError> {
        self.base.validate_template(template)
    }

    fn cache_candidate_verification(
        &self,
        template: &crate::templates::TemplateBinding,
        verification: &crate::template_registry::CandidateVerification,
    ) {
        self.base
            .cache_candidate_verification(template, verification);
    }
}

fn open_crash_recovery_app(
    db: &std::path::Path,
    base_state: Arc<Mutex<State>>,
    capture_state: Arc<Mutex<CrashCaptureState>>,
    provision: bool,
) -> ControllerApplication<CrashRecoveryHost> {
    let ns = "0123456789abcdef";
    let reserve = fixture::CLEANUP_BYTES + 1000;
    let host_cfg = fixture::fixture::complete_fixture::host(db, ns, 64, 2 * 1024 * 1024, reserve);
    let mut journal =
        ControllerJournal::open_complete(db, ns, host_cfg, fixture::maintenance(), 0).unwrap();
    if provision {
        journal
            .initialize_lifecycle_inbox(
                fixture::config(),
                fixture::source_limits(),
                &mut NeverCrash,
            )
            .unwrap();
    }
    let app_config = ApplicationConfig {
        public_ipv4_enabled: false,
        limits: sandproof_controller_service::AdmissionLimits {
            max_active_global: 64,
            max_active_per_tenant: 64,
            max_disk_bytes_global: reserve + 2 * 1024 * 1024,
            max_disk_bytes_per_tenant: 2 * 1024 * 1024,
            cleanup_reserve_bytes: reserve,
            max_timeout_secs: 300,
            max_lifetime_secs: 300,
            startup_timeout_secs: 300,
        },
        disk_bytes: 4096,
        file_policy_digest: core::PolicyDigest(1),
        cpu_count: 1,
        memory_mb: 128,
        disk_size_mb: 1,
        envd_version: "fixed-envd".into(),
        domain: "example.invalid".into(),
    };
    ControllerApplication::new(
        journal,
        CrashRecoveryHost {
            base: TestHost(base_state),
            capture: capture_state,
        },
        app_config,
    )
    .with_clock(Arc::new(TestClock(AtomicI64::new(10))))
}

fn prepare_crash_unload(
    app: &ControllerApplication<CrashRecoveryHost>,
    base_state: &Mutex<State>,
    create: &AcceptedLifecycleIntent,
) -> AcceptedLifecycleIntent {
    let context = fixture::context();
    let mut unload = create.clone();
    unload.accepted_version = 2;
    unload.request.binding.expected = ExpectedSession::Version(1);
    unload.request.binding.key.sequence = 2.try_into().unwrap();
    unload.request.operation = LifecycleOperation::Unload {
        source_incarnation: 101.try_into().unwrap(),
        capture: 1.try_into().unwrap(),
    };
    app.record_lifecycle_intent(&unload, &context).unwrap();
    let question = app
        .prepare_lifecycle_source_work(&unload, &context)
        .unwrap();
    base_state.lock().unwrap().source_probe = Some(Box::new(|r| {
        Ok(RawSourceObservation {
            work_binding: r.work_binding,
            resource: r.resource.clone(),
            source: r.source.clone(),
            configuration: br#"{"vcpu_count":1}"#.to_vec(),
            executable_sha256: [11; 32],
            kernel_sha256: [12; 32],
            kernel_bytes: 100,
            disk_bytes: 4096,
        })
    }));
    let source = app
        .observe_lifecycle_source_work(&question.work, &context)
        .unwrap();
    base_state.lock().unwrap().full_proposal = Some(FullCaptureWorkRequest {
        pause: source.work.pause_request().unwrap(),
        compatibility: VmCompatibility {
            snapshot_format: 1,
            tool: ContentDigest::from_sha256([1; 32]),
            cpu: ContentDigest::from_sha256([2; 32]),
            devices: ContentDigest::from_sha256([3; 32]),
            image_configuration: ContentDigest::from_sha256([4; 32]),
            writable_drives: vec![WritableDrive {
                drive_id: "rootfs".try_into().unwrap(),
                jail_relative_path: "rootfs.ext4".into(),
            }],
        },
        state_bytes: 4096,
        memory_bytes: 4096,
        disk_bytes: 4096,
        api_timeout_ms: 1000,
        worker_timeout_ms: 1000,
    });
    unload
}

#[test]
#[allow(clippy::too_many_lines, reason = "exhaustive truth-table test")]
fn reconcile_dispatched_post_commit_action_exhaustive_matrix() {
    use super::execution::{DispatchedRecoveryAction, reconcile_dispatched_post_commit_action};

    let s = core::SandboxId(1);
    let e: core::Epoch = 1;
    let g: core::Generation = 1;
    let vm = core::VmId(1);
    let slot = core::NetSlotId(1);
    let fs = core::FsId(1);
    let snap = core::SnapshotId(1);
    let fp = core::FilePolicyRef {
        digest: core::PolicyDigest(1),
    };
    let manifest = core::SnapshotManifestRef {
        digest: core::ManifestDigest(1),
    };
    let commands = [
        core::Command::InstallFence {
            sandbox: s,
            epoch: e,
            terminal: false,
        },
        core::Command::PrepareVm {
            sandbox: s,
            epoch: e,
            generation: g,
            vm,
            slot,
            source: None,
        },
        core::Command::ConfigureNetwork {
            sandbox: s,
            epoch: e,
            generation: g,
            vm,
            slot,
            policy: core::NetworkPolicy::DenyAll,
        },
        core::Command::ActivateVm {
            sandbox: s,
            epoch: e,
            generation: g,
            vm,
        },
        core::Command::FreezeVm {
            sandbox: s,
            epoch: e,
            generation: g,
            vm,
        },
        core::Command::ApplyFilePolicy {
            sandbox: s,
            epoch: e,
            generation: g,
            workspace: fs,
            policy: fp,
        },
        core::Command::SealSnapshot {
            sandbox: s,
            epoch: e,
            generation: g,
            vm,
            workspace: fs,
            snapshot: snap,
            manifest,
        },
        core::Command::CommitSnapshot {
            sandbox: s,
            epoch: e,
            generation: g,
            snapshot: snap,
            manifest,
        },
        core::Command::StopVm {
            sandbox: s,
            epoch: e,
            generation: g,
            vm,
        },
        core::Command::AbortPrepare {
            sandbox: s,
            epoch: e,
            generation: g,
            vm,
            slot,
        },
        core::Command::CleanupVm {
            sandbox: s,
            generation: g,
            vm,
        },
        core::Command::CleanupSlot {
            sandbox: s,
            generation: g,
            slot,
        },
    ];
    let statuses = [
        None,
        Some(core::EffectStatus::Committed),
        Some(core::EffectStatus::Dispatched),
        Some(core::EffectStatus::OutcomeUnknown),
        Some(core::EffectStatus::Acknowledged(
            core::EffectOutcome::Succeeded(core::ResultDigest(1)),
        )),
    ];
    let phases = [
        core::Phase::Starting,
        core::Phase::Running,
        core::Phase::Pausing,
        core::Phase::Paused,
        core::Phase::Revoking,
        core::Phase::Destroyed,
    ];
    let commits = [
        None,
        Some(core::capture::CaptureCommit::NotRegistered),
        Some(core::capture::CaptureCommit::Unknown),
        Some(core::capture::CaptureCommit::Registered),
    ];

    for cmd in &commands {
        for &status in &statuses {
            for &phase in &phases {
                for terminal in [false, true] {
                    for &commit in &commits {
                        for has_committed in [false, true] {
                            for capture_matched in [false, true] {
                                for terminal_matched in [false, true] {
                                    let actual = reconcile_dispatched_post_commit_action(
                                        cmd,
                                        status,
                                        phase,
                                        terminal,
                                        commit,
                                        has_committed,
                                        capture_matched,
                                        terminal_matched,
                                    );
                                    let uncertain = matches!(
                                        status,
                                        Some(
                                            core::EffectStatus::Dispatched
                                                | core::EffectStatus::OutcomeUnknown
                                        )
                                    );
                                    let expected = if !uncertain {
                                        DispatchedRecoveryAction::Reject
                                    } else if terminal {
                                        if matches!(
                                            phase,
                                            core::Phase::Revoking | core::Phase::Destroyed
                                        ) && terminal_matched
                                            && matches!(
                                                cmd,
                                                core::Command::CleanupVm { .. }
                                                    | core::Command::CleanupSlot { .. }
                                            )
                                        {
                                            DispatchedRecoveryAction::ResumeTerminalCleanup
                                        } else {
                                            DispatchedRecoveryAction::Reject
                                        }
                                    } else if matches!(
                                        commit,
                                        Some(core::capture::CaptureCommit::Registered)
                                    ) && has_committed
                                        && capture_matched
                                        && ((matches!(cmd, core::Command::StopVm { .. })
                                            && phase == core::Phase::Pausing)
                                            || (matches!(
                                                cmd,
                                                core::Command::CleanupVm { .. }
                                                    | core::Command::CleanupSlot { .. }
                                            ) && phase == core::Phase::Paused))
                                    {
                                        DispatchedRecoveryAction::ResumePostCommitUnload
                                    } else {
                                        DispatchedRecoveryAction::Reject
                                    };
                                    assert_eq!(actual, expected);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn mid_pause_dispatched_cleanup_vm_crash_reopens_and_completes_unload() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("controller.db");
    let base_state = running_state();
    let capture_state = Arc::new(Mutex::new(CrashCaptureState {
        crash_target: Some(CrashInjectionTarget::PostCommitCleanupVm),
        ..CrashCaptureState::default()
    }));
    let context = fixture::context();
    let create = fixture::request();
    let unload;
    {
        let app = open_crash_recovery_app(
            &db,
            Arc::clone(&base_state),
            Arc::clone(&capture_state),
            true,
        );
        app.record_lifecycle_intent(&create, &context).unwrap();
        app.establish_lifecycle_host_epoch().unwrap();
        app.advance_lifecycle_create_with_verification(
            &create,
            &context,
            Some(fixture::fixture::template()),
            fixture::fixture::compute(),
            None,
        )
        .unwrap();
        unload = prepare_crash_unload(&app, &base_state, &create);

        // Simulate SIGKILL right after CleanupVm is claimed (Dispatched) and before
        // jailer chroot / netns cleanup finishes.
        let progressed = app
            .advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node)
            .unwrap();
        assert!(!progressed, "CleanupVm crash must leave turn incomplete");
        assert!(
            !capture_state.lock().unwrap().physical_vm_cleaned,
            "simulated crash must happen before physical VM cleanup finishes"
        );
    }

    // Reopen fresh ControllerApplication from the persisted SQLite DB.
    let reopened = open_crash_recovery_app(
        &db,
        Arc::clone(&base_state),
        Arc::clone(&capture_state),
        false,
    );
    {
        let inner = reopened.inner.lock().unwrap();
        let uncertain = inner.journal.uncertain_actions().unwrap();
        assert_eq!(uncertain.len(), 1);
        assert!(matches!(
            uncertain[0].command.command(),
            core::Command::CleanupVm { .. }
        ));
    }

    let progressed = reopened
        .advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node)
        .unwrap();
    assert!(
        progressed,
        "reopened host must recover dispatched CleanupVm"
    );

    {
        let st = capture_state.lock().unwrap();
        assert!(
            st.observed_capture_none_count >= 1,
            "initial read-only observe_capture_action must return None before resuming CleanupVm"
        );
        assert!(st.physical_vm_cleaned);
        assert!(st.physical_slot_closed);
        assert!(st.lifecycle_slot_released);
    }
    {
        let inner = reopened.inner.lock().unwrap();
        assert!(
            inner.journal.uncertain_actions().unwrap().is_empty(),
            "all dispatched outbox actions must be settled after recovery"
        );
        assert!(
            inner
                .journal
                .host_slot_inventory()
                .unwrap()
                .iter()
                .all(|(_, phase)| *phase == core::maintenance::slots::HostSlotPhase::Free),
            "host_slot must be released to Free"
        );
    }
    assert!(
        reopened
            .lifecycle_pending_unloads(&unload.request.binding.node)
            .unwrap()
            .is_empty(),
        "completed Unload must no longer appear in lifecycle_pending_unloads"
    );
    let obs = reopened
        .observe_lifecycle_unloaded(&unload, &context)
        .unwrap();
    assert!(
        obs.outcome.unloaded().is_some(),
        "Unload must reach UnloadOutcome::Unloaded, got {:?}",
        obs.outcome
    );
}

#[test]
fn mid_pause_dispatched_post_commit_stop_vm_crash_reopens_and_completes_unload() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("controller.db");
    let base_state = running_state();
    let capture_state = Arc::new(Mutex::new(CrashCaptureState {
        crash_target: Some(CrashInjectionTarget::PostCommitStopVm),
        ..CrashCaptureState::default()
    }));
    let context = fixture::context();
    let create = fixture::request();
    let unload;
    {
        let app = open_crash_recovery_app(
            &db,
            Arc::clone(&base_state),
            Arc::clone(&capture_state),
            true,
        );
        app.record_lifecycle_intent(&create, &context).unwrap();
        app.establish_lifecycle_host_epoch().unwrap();
        app.advance_lifecycle_create_with_verification(
            &create,
            &context,
            Some(fixture::fixture::template()),
            fixture::fixture::compute(),
            None,
        )
        .unwrap();
        unload = prepare_crash_unload(&app, &base_state, &create);

        // Simulate SIGKILL right after CommitSnapshot succeeded and StopVm was Dispatched.
        let progressed = app
            .advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node)
            .unwrap();
        assert!(!progressed);
        assert!(capture_state.lock().unwrap().physical_committed);
        assert!(!capture_state.lock().unwrap().physical_vm_stopped);
    }

    let reopened = open_crash_recovery_app(
        &db,
        Arc::clone(&base_state),
        Arc::clone(&capture_state),
        false,
    );
    {
        let inner = reopened.inner.lock().unwrap();
        let uncertain = inner.journal.uncertain_actions().unwrap();
        assert_eq!(uncertain.len(), 1);
        assert!(matches!(
            uncertain[0].command.command(),
            core::Command::StopVm { .. }
        ));
    }

    let progressed = reopened
        .advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node)
        .unwrap();
    assert!(
        progressed,
        "reopened host must recover post-commit dispatched StopVm"
    );

    {
        let st = capture_state.lock().unwrap();
        assert!(st.observed_capture_none_count >= 1);
        assert!(st.physical_vm_stopped);
        assert!(st.physical_vm_cleaned);
        assert!(st.physical_slot_closed);
        assert!(st.lifecycle_slot_released);
    }
    let obs = reopened
        .observe_lifecycle_unloaded(&unload, &context)
        .unwrap();
    assert!(
        obs.outcome.unloaded().is_some(),
        "post-commit StopVm crash recovery must complete Unload, got {:?}",
        obs.outcome
    );
}

#[test]
fn mid_pause_dispatched_pre_commit_freeze_vm_is_never_reexecuted_on_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("controller.db");
    let base_state = running_state();
    let capture_state = Arc::new(Mutex::new(CrashCaptureState {
        crash_target: Some(CrashInjectionTarget::FreezeVm),
        ..CrashCaptureState::default()
    }));
    let context = fixture::context();
    let create = fixture::request();
    let unload;
    {
        let app = open_crash_recovery_app(
            &db,
            Arc::clone(&base_state),
            Arc::clone(&capture_state),
            true,
        );
        app.record_lifecycle_intent(&create, &context).unwrap();
        app.establish_lifecycle_host_epoch().unwrap();
        app.advance_lifecycle_create_with_verification(
            &create,
            &context,
            Some(fixture::fixture::template()),
            fixture::fixture::compute(),
            None,
        )
        .unwrap();
        unload = prepare_crash_unload(&app, &base_state, &create);
        let progressed = app
            .advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node)
            .unwrap();
        assert!(!progressed);
    }

    capture_state
        .lock()
        .unwrap()
        .executed_capture_commands
        .clear();
    let reopened = open_crash_recovery_app(
        &db,
        Arc::clone(&base_state),
        Arc::clone(&capture_state),
        false,
    );
    let result = reopened.advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node);
    assert_eq!(
        result,
        Err(ApplicationError::OutcomeUnknown),
        "unresolved pre-commit FreezeVm must stay blocked with OutcomeUnknown"
    );
    assert!(
        capture_state
            .lock()
            .unwrap()
            .executed_capture_commands
            .is_empty(),
        "pre-commit FreezeVm must NEVER be re-executed by reconcile_current_actions"
    );
    assert_eq!(
        reopened
            .inner
            .lock()
            .unwrap()
            .journal
            .uncertain_actions()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn terminal_destroy_dispatched_cleanup_vm_and_cleanup_slot_reopen_and_release_slot() {
    for target in [
        CrashInjectionTarget::TerminalCleanupVm,
        CrashInjectionTarget::TerminalCleanupSlot,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("controller.db");
        let base_state = running_state();
        let capture_state = Arc::new(Mutex::new(CrashCaptureState {
            crash_target: Some(target),
            ..CrashCaptureState::default()
        }));
        let context = fixture::context();
        let create = fixture::request();
        let mut destroy = create.clone();
        destroy.accepted_version = 2;
        destroy.request.binding.expected = ExpectedSession::Version(1);
        destroy.request.binding.key.sequence = 2.try_into().unwrap();
        destroy.request.operation = LifecycleOperation::Destroy {};
        let sandbox;
        {
            let app = open_crash_recovery_app(
                &db,
                Arc::clone(&base_state),
                Arc::clone(&capture_state),
                true,
            );
            app.record_lifecycle_intent(&create, &context).unwrap();
            app.establish_lifecycle_host_epoch().unwrap();
            sandbox = app
                .advance_lifecycle_create_with_verification(
                    &create,
                    &context,
                    Some(fixture::fixture::template()),
                    fixture::fixture::compute(),
                    None,
                )
                .unwrap()
                .local
                .unwrap()
                .sandbox;
            app.record_lifecycle_intent(&destroy, &context).unwrap();
            let progressed = app.advance_current_workflow(sandbox).unwrap();
            assert!(!progressed, "crash on {target:?} must pause workflow");
        }

        let reopened = open_crash_recovery_app(
            &db,
            Arc::clone(&base_state),
            Arc::clone(&capture_state),
            false,
        );
        let progressed = reopened.advance_current_workflow(sandbox).unwrap();
        assert!(
            progressed,
            "reopened host must resume terminal {target:?} and release slot"
        );
        assert!(
            reopened
                .lifecycle_destroy_cleaned(&destroy, &context)
                .unwrap(),
            "terminal {target:?} recovery must reach Destroy Cleaned"
        );
        {
            let st = capture_state.lock().unwrap();
            assert!(st.physical_vm_cleaned);
            assert!(st.physical_slot_closed);
            match target {
                CrashInjectionTarget::TerminalCleanupVm => {
                    assert!(st.reclaimed_terminal_cleanups >= 1);
                }
                CrashInjectionTarget::TerminalCleanupSlot => {
                    assert!(st.executed_terminal_slots >= 1);
                }
                _ => unreachable!(),
            }
        }
        assert!(
            reopened
                .inner
                .lock()
                .unwrap()
                .journal
                .host_slot_inventory()
                .unwrap()
                .iter()
                .all(|(_, phase)| *phase == core::maintenance::slots::HostSlotPhase::Free),
            "host_slot must be released to Free after terminal {target:?} recovery"
        );
    }
}

#[test]
fn mid_pause_crash_between_begin_host_slot_release_and_physical_release_reopens_and_frees_slot() {
    use core::maintenance::slots::HostSlotPhase;

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("controller.db");
    let base_state = running_state();
    let capture_state = Arc::new(Mutex::new(CrashCaptureState {
        crash_target: Some(CrashInjectionTarget::PostBeginReleaseLifecycleSlot),
        ..CrashCaptureState::default()
    }));
    let context = fixture::context();
    let create = fixture::request();
    let unload;
    {
        let app = open_crash_recovery_app(
            &db,
            Arc::clone(&base_state),
            Arc::clone(&capture_state),
            true,
        );
        app.record_lifecycle_intent(&create, &context).unwrap();
        app.establish_lifecycle_host_epoch().unwrap();
        app.advance_lifecycle_create_with_verification(
            &create,
            &context,
            Some(fixture::fixture::template()),
            fixture::fixture::compute(),
            None,
        )
        .unwrap();
        unload = prepare_crash_unload(&app, &base_state, &create);

        // Simulate SIGKILL right after durable `begin_host_slot_release` commits
        // `HostSlotPhase::Releasing` and before physical `release_lifecycle_host_slot` runs.
        let err = app
            .advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node)
            .unwrap_err();
        assert_eq!(err, ApplicationError::Busy);
        assert!(
            !capture_state.lock().unwrap().lifecycle_slot_released,
            "simulated crash must happen before physical host slot release completes"
        );
    }

    // Reopen fresh ControllerApplication from persisted SQLite DB.
    let reopened = open_crash_recovery_app(
        &db,
        Arc::clone(&base_state),
        Arc::clone(&capture_state),
        false,
    );
    {
        let inner = reopened.inner.lock().unwrap();
        let inventory = inner.journal.host_slot_inventory().unwrap();
        assert_eq!(inventory.len(), 1);
        assert_eq!(inventory[0].1, HostSlotPhase::Releasing);
        assert!(
            crate::application::host_slot_requires_launch_options(
                inventory[0].1,
                Some(HostSlotPhase::Occupied),
            ),
            "startup inventory must supply launch options for (durable=Releasing, physical=Occupied)"
        );
    }
    assert_eq!(
        reopened
            .lifecycle_pending_unloads(&unload.request.binding.node)
            .unwrap()
            .len(),
        1,
        "incomplete Releasing host slot must remain pending across restart"
    );

    let progressed = reopened
        .advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node)
        .unwrap();
    assert!(
        progressed,
        "reopened host must complete idempotent physical release and ConfirmRelease"
    );
    assert!(capture_state.lock().unwrap().lifecycle_slot_released);
    assert!(
        reopened
            .inner
            .lock()
            .unwrap()
            .journal
            .host_slot_inventory()
            .unwrap()
            .iter()
            .all(|(_, phase)| *phase == HostSlotPhase::Free),
        "host_slot must reach HostSlotPhase::Free after resuming release"
    );
    assert!(
        reopened
            .lifecycle_pending_unloads(&unload.request.binding.node)
            .unwrap()
            .is_empty()
    );
    let obs = reopened
        .observe_lifecycle_unloaded(&unload, &context)
        .unwrap();
    assert!(
        obs.outcome.unloaded().is_some(),
        "Unload must reach UnloadOutcome::Unloaded, got {:?}",
        obs.outcome
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "exhaustive 12-command crash routing matrix"
)]
fn classify_crash_dispatch_route_exhaustive_12_command_matrix() {
    use super::crash_dispatch::{CrashDispatchRoute, classify_crash_dispatch_route};

    let s = core::SandboxId(1);
    let e: core::Epoch = 1;
    let g: core::Generation = 1;
    let vm = core::VmId(1);
    let slot = core::NetSlotId(1);
    let fs = core::FsId(1);
    let snap = core::SnapshotId(1);
    let fp = core::FilePolicyRef {
        digest: core::PolicyDigest(1),
    };
    let manifest = core::SnapshotManifestRef {
        digest: core::ManifestDigest(1),
    };
    let commands = [
        core::Command::InstallFence {
            sandbox: s,
            epoch: e,
            terminal: false,
        },
        core::Command::InstallFence {
            sandbox: s,
            epoch: e,
            terminal: true,
        },
        core::Command::PrepareVm {
            sandbox: s,
            epoch: e,
            generation: g,
            vm,
            slot,
            source: None,
        },
        core::Command::ConfigureNetwork {
            sandbox: s,
            epoch: e,
            generation: g,
            vm,
            slot,
            policy: core::NetworkPolicy::DenyAll,
        },
        core::Command::ConfigureNetwork {
            sandbox: s,
            epoch: e,
            generation: g,
            vm,
            slot,
            policy: core::NetworkPolicy::Ipv4 {
                internet_access: true,
                allow_out: vec![],
                deny_out: vec![],
            },
        },
        core::Command::ConfigureNetwork {
            sandbox: s,
            epoch: e,
            generation: g,
            vm,
            slot,
            policy: core::NetworkPolicy::StaticAllowlist(vec![]),
        },
        core::Command::ActivateVm {
            sandbox: s,
            epoch: e,
            generation: g,
            vm,
        },
        core::Command::FreezeVm {
            sandbox: s,
            epoch: e,
            generation: g,
            vm,
        },
        core::Command::ApplyFilePolicy {
            sandbox: s,
            epoch: e,
            generation: g,
            workspace: fs,
            policy: fp,
        },
        core::Command::SealSnapshot {
            sandbox: s,
            epoch: e,
            generation: g,
            vm,
            workspace: fs,
            snapshot: snap,
            manifest,
        },
        core::Command::CommitSnapshot {
            sandbox: s,
            epoch: e,
            generation: g,
            snapshot: snap,
            manifest,
        },
        core::Command::StopVm {
            sandbox: s,
            epoch: e,
            generation: g,
            vm,
        },
        core::Command::AbortPrepare {
            sandbox: s,
            epoch: e,
            generation: g,
            vm,
            slot,
        },
        core::Command::CleanupVm {
            sandbox: s,
            generation: g,
            vm,
        },
        core::Command::CleanupSlot {
            sandbox: s,
            generation: g,
            slot,
        },
    ];
    let statuses = [
        None,
        Some(core::EffectStatus::Committed),
        Some(core::EffectStatus::Dispatched),
        Some(core::EffectStatus::OutcomeUnknown),
        Some(core::EffectStatus::Acknowledged(
            core::EffectOutcome::Succeeded(core::ResultDigest(1)),
        )),
    ];
    let phases = [
        core::Phase::Starting,
        core::Phase::Running,
        core::Phase::Pausing,
        core::Phase::Paused,
        core::Phase::Revoking,
        core::Phase::Destroyed,
    ];
    let commits = [
        None,
        Some(core::capture::CaptureCommit::NotRegistered),
        Some(core::capture::CaptureCommit::Unknown),
        Some(core::capture::CaptureCommit::Registered),
    ];
    let journal_matches = [None, Some(false), Some(true)];

    for cmd in &commands {
        for &status in &statuses {
            let uncertain = matches!(
                status,
                Some(core::EffectStatus::Dispatched | core::EffectStatus::OutcomeUnknown)
            );
            for &phase in &phases {
                for terminal in [false, true] {
                    for &cc in &commits {
                        for obs in [false, true] {
                            for &jb in &journal_matches {
                                for hce in [false, true] {
                                    for cam in [false, true] {
                                        for tcm in [false, true] {
                                            for huap in [false, true] {
                                                for acm in [false, true] {
                                                    let route = classify_crash_dispatch_route(
                                                        cmd, status, phase, terminal, cc, obs, jb,
                                                        hce, cam, tcm, huap, acm,
                                                    );
                                                    if !uncertain {
                                                        assert_eq!(
                                                            route,
                                                            CrashDispatchRoute::RejectInvalid
                                                        );
                                                        continue;
                                                    }
                                                    // NoUnsafeRedispatch invariant
                                                    if matches!(
                                                        cmd,
                                                        core::Command::FreezeVm { .. }
                                                            | core::Command::SealSnapshot { .. }
                                                            | core::Command::CommitSnapshot { .. }
                                                    ) || (matches!(
                                                        cmd,
                                                        core::Command::StopVm { .. }
                                                    ) && !terminal
                                                        && cc
                                                            != Some(
                                                                core::capture::CaptureCommit::Registered
                                                            ))
                                                    {
                                                        assert_ne!(
                                                            route,
                                                            CrashDispatchRoute::SafeResumeAction
                                                        );
                                                    }
                                                    // DenyAll and ApplyFilePolicy always ObserveOnly or RejectInvalid
                                                    if matches!(
                                                        cmd,
                                                        core::Command::ConfigureNetwork {
                                                            policy: core::NetworkPolicy::DenyAll,
                                                            ..
                                                        } | core::Command::ApplyFilePolicy { .. }
                                                    ) {
                                                        assert!(matches!(
                                                            route,
                                                            CrashDispatchRoute::ObserveOnly
                                                                | CrashDispatchRoute::RejectInvalid
                                                        ));
                                                    }
                                                    // StaticAllowlist always rejected
                                                    if matches!(
                                                        cmd,
                                                        core::Command::ConfigureNetwork {
                                                            policy:
                                                                core::NetworkPolicy::StaticAllowlist(
                                                                    _
                                                                ),
                                                            ..
                                                        }
                                                    ) {
                                                        assert_eq!(
                                                            route,
                                                            CrashDispatchRoute::RejectInvalid
                                                        );
                                                    }
                                                    // Terminal Revoking never resumes or reclaims startup commands
                                                    if terminal
                                                        && phase == core::Phase::Revoking
                                                        && matches!(
                                                            cmd,
                                                            core::Command::InstallFence {
                                                                terminal: false,
                                                                ..
                                                            } | core::Command::PrepareVm { .. }
                                                                | core::Command::ActivateVm { .. }
                                                        )
                                                    {
                                                        assert!(!matches!(
                                                            route,
                                                            CrashDispatchRoute::SafeResumeAction
                                                                | CrashDispatchRoute::SafeCompensateFailLive
                                                                | CrashDispatchRoute::SafeAbortTerminal
                                                        ));
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Spot-check key Linux-grounded routing semantics across all 12 commands.
    let disp = Some(core::EffectStatus::Dispatched);
    let reg = Some(core::capture::CaptureCommit::Registered);
    assert_eq!(
        classify_crash_dispatch_route(
            &commands[0],
            disp,
            core::Phase::Starting,
            false,
            None,
            false,
            Some(true),
            false,
            false,
            false,
            false,
            false,
        ),
        CrashDispatchRoute::SafeResumeAction
    );
    assert_eq!(
        classify_crash_dispatch_route(
            &commands[1],
            disp,
            core::Phase::Revoking,
            true,
            None,
            false,
            Some(true),
            false,
            false,
            false,
            false,
            false,
        ),
        CrashDispatchRoute::SafeAbortTerminal
    );
    assert_eq!(
        classify_crash_dispatch_route(
            &commands[2],
            disp,
            core::Phase::Starting,
            false,
            None,
            false,
            Some(true),
            false,
            false,
            false,
            false,
            false,
        ),
        CrashDispatchRoute::SafeCompensateFailLive
    );
    assert_eq!(
        classify_crash_dispatch_route(
            &commands[3],
            disp,
            core::Phase::Starting,
            false,
            None,
            false,
            None,
            false,
            false,
            false,
            false,
            false,
        ),
        CrashDispatchRoute::ObserveOnly
    );
    assert_eq!(
        classify_crash_dispatch_route(
            &commands[4],
            disp,
            core::Phase::Starting,
            false,
            None,
            false,
            Some(true),
            false,
            false,
            false,
            false,
            false,
        ),
        CrashDispatchRoute::SafeCompensateFailLive
    );
    assert_eq!(
        classify_crash_dispatch_route(
            &commands[8],
            disp,
            core::Phase::Starting,
            false,
            None,
            false,
            None,
            false,
            false,
            false,
            false,
            false,
        ),
        CrashDispatchRoute::ObserveOnly
    );
    assert_eq!(
        classify_crash_dispatch_route(
            &commands[11],
            disp,
            core::Phase::Pausing,
            false,
            reg,
            false,
            None,
            true,
            true,
            false,
            false,
            false,
        ),
        CrashDispatchRoute::SafeResumeAction
    );
    assert_eq!(
        classify_crash_dispatch_route(
            &commands[12],
            disp,
            core::Phase::Revoking,
            true,
            None,
            false,
            Some(true),
            false,
            false,
            false,
            true,
            false,
        ),
        CrashDispatchRoute::ObserveOnly
    );
    assert_eq!(
        classify_crash_dispatch_route(
            &commands[12],
            disp,
            core::Phase::Revoking,
            true,
            None,
            false,
            Some(true),
            false,
            false,
            false,
            false,
            false,
        ),
        CrashDispatchRoute::SafeAbortTerminal
    );
    assert_eq!(
        classify_crash_dispatch_route(
            &commands[13],
            disp,
            core::Phase::Paused,
            false,
            reg,
            false,
            None,
            true,
            true,
            false,
            false,
            false,
        ),
        CrashDispatchRoute::SafeResumeAction
    );
    assert_eq!(
        classify_crash_dispatch_route(
            &commands[14],
            disp,
            core::Phase::Destroyed,
            true,
            None,
            false,
            None,
            false,
            false,
            true,
            false,
            false,
        ),
        CrashDispatchRoute::SafeAbortTerminal
    );
    // PrepareVm in terminal Destroyed remains observable on subsequent recovery passes.
    for obs in [false, true] {
        assert_eq!(
            classify_crash_dispatch_route(
                &commands[2],
                disp,
                core::Phase::Destroyed,
                true,
                None,
                obs,
                None,
                false,
                false,
                false,
                false,
                false,
            ),
            CrashDispatchRoute::ObserveOnly
        );
    }
}

#[test]
fn b4_permits_relay_spawn_rejects_terminal_running_sandbox() {
    use super::data_access::permits_relay_spawn;

    let vm = core::VmId(1);
    assert!(permits_relay_spawn(
        false,
        false,
        core::Phase::Running,
        false,
        Some(vm),
        vm,
        1,
        1,
    ));
    assert!(
        !permits_relay_spawn(false, false, core::Phase::Running, true, Some(vm), vm, 1, 1,),
        "B4: permits_relay_spawn must reject (phase = Running, terminal = true)"
    );
    assert!(
        !permits_relay_spawn(
            false,
            false,
            core::Phase::Pausing,
            false,
            Some(vm),
            vm,
            1,
            1,
        ),
        "B4: permits_relay_spawn must reject non-Running phase"
    );
    assert!(
        !permits_relay_spawn(
            false,
            false,
            core::Phase::Running,
            false,
            Some(core::VmId(2)),
            vm,
            1,
            1,
        ),
        "B4: permits_relay_spawn must reject stale VM"
    );
}

#[test]
fn b8_nonterminal_paused_pending_release_classifies_as_cleanup_workflow() {
    use core::maintenance::slots::HostSlotPhase;

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("controller.db");
    let base_state = running_state();
    let capture_state = Arc::new(Mutex::new(CrashCaptureState {
        crash_target: Some(CrashInjectionTarget::PostBeginReleaseLifecycleSlot),
        ..CrashCaptureState::default()
    }));
    let context = fixture::context();
    let create = fixture::request();
    let unload;
    let sandbox;
    {
        let app = open_crash_recovery_app(
            &db,
            Arc::clone(&base_state),
            Arc::clone(&capture_state),
            true,
        );
        app.record_lifecycle_intent(&create, &context).unwrap();
        app.establish_lifecycle_host_epoch().unwrap();
        app.advance_lifecycle_create_with_verification(
            &create,
            &context,
            Some(fixture::fixture::template()),
            fixture::fixture::compute(),
            None,
        )
        .unwrap();
        let state = app.lifecycle_work_state(&create, &context).unwrap();
        sandbox = state.local.unwrap().sandbox;
        unload = prepare_crash_unload(&app, &base_state, &create);

        let err = app
            .advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node)
            .unwrap_err();
        assert_eq!(err, ApplicationError::Busy);
    }

    let reopened = open_crash_recovery_app(
        &db,
        Arc::clone(&base_state),
        Arc::clone(&capture_state),
        false,
    );
    {
        let inner = reopened.inner.lock().unwrap();
        let world = inner.journal.world().unwrap();
        let record = world.sandbox_record(sandbox).unwrap();
        assert_eq!(record.phase, core::Phase::Paused);
        assert!(!record.terminal);
        let inventory = inner.journal.host_slot_inventory().unwrap();
        assert_eq!(inventory.len(), 1);
        assert_eq!(inventory[0].1, HostSlotPhase::Releasing);
    }

    // Non-terminal Paused with reclaimed resources and a slot still pending release
    // MUST return cleanup=true so scheduler.rs counts it in cleanup_workflows (DrainReleasingSlot).
    assert_eq!(
        reopened.pending_workflows().unwrap(),
        vec![(sandbox, true)],
        "B8: non-terminal Paused sandbox with pending_release must enter cleanup_workflows"
    );

    // Once the host slot is released to Free, an already-released idle Paused sandbox
    // MUST return empty pending_workflows (scheduler sleeps).
    let progressed = reopened
        .advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node)
        .unwrap();
    assert!(progressed);
    assert!(
        reopened.pending_workflows().unwrap().is_empty(),
        "B8: already-released idle Paused sandbox must not stay in pending_workflows"
    );
}

#[test]
fn b9_permits_slot_release_drain_requires_host_drain_when_lease_absent() {
    use super::execution::permits_slot_release_drain;

    assert!(
        !permits_slot_release_drain(true, true, None, false, false, false),
        "B9: lease_sc = None without host_routes_drained must be rejected"
    );
    assert!(
        !permits_slot_release_drain(true, true, None, true, false, false),
        "B9: lease_sc = None (unknown=true) without host_routes_drained must be rejected"
    );
    assert!(
        permits_slot_release_drain(true, true, None, false, true, false),
        "B9: lease_sc = None with host_routes_drained = true must be permitted"
    );
    assert!(
        permits_slot_release_drain(true, true, Some(1), false, false, false),
        "B9: clean in-memory lease (sc=1, unknown=false) remains permitted without host check"
    );
    assert!(
        !permits_slot_release_drain(true, true, Some(1), true, false, false),
        "B9: unknown in-memory lease without host_routes_drained must be rejected"
    );
    assert!(
        permits_slot_release_drain(true, true, Some(1), true, true, false),
        "B9: unknown in-memory lease with host_routes_drained = true must be permitted"
    );
    assert!(
        !permits_slot_release_drain(true, true, Some(2), false, true, false),
        "B9: live in-memory lease pin must still block even when host_routes_drained = true"
    );
    assert!(
        !permits_slot_release_drain(true, true, None, false, true, true),
        "B9: release_pinned = true must still block even when host_routes_drained = true"
    );
}
