//! Already-Free history remains distinct from permission to release anew.
use super::*;
use crate::maintenance::slots::{HostBinding, SlotInput};

fn unloaded() -> (World, HostBinding) {
    let world = unload::drain(&unload::commit_planned());
    let target = unload::target(&world);
    let world = step(
        &world,
        ControllerInput::Publication(PublicationInput::Paused(SandboxId(10), target)),
    );
    let binding = world
        .maintenance_state()
        .unwrap()
        .host_slot(HostSlotId(0))
        .unwrap()
        .binding;
    (cleanup(&world, binding), binding)
}
fn accept_kill(world: &World) -> World {
    handle_controller(
        world,
        ControllerInput::Request(Request::Kill(KillRequest {
            actor: Actor::Tenant(OWNER),
            sandbox: SandboxId(10),
            operation: OperationId(3),
        })),
    )
    .unwrap()
    .next
}

#[test]
fn released_unload_roundtrips_through_new_terminal_fence_uncertainty_without_erasing_material() {
    let (world, binding) = unloaded();
    let world = release(&world, 0, binding);
    let snapshots = world.resource_index(binding.sandbox).snapshots.clone();
    assert!(!snapshots.is_empty());
    let world = accept_kill(&world);
    roundtrip(&world);
    assert!(crate::maintenance::released_unload_termination_history(
        &world, binding
    ));
    let fence = effect(&world, binding.sandbox, |c| {
        matches!(c, Command::InstallFence { terminal: true, .. })
    });
    let world = step(
        &world,
        ControllerInput::Effect(EffectInput::Dispatch(fence.clone())),
    );
    let world = step(
        &world,
        ControllerInput::Effect(EffectInput::Timeout(fence.clone())),
    );
    assert!(crate::maintenance::released_unload_termination_history(
        &world, binding
    ));
    assert_eq!(
        world.effect_status(&fence),
        Some(EffectStatus::OutcomeUnknown)
    );
    let world = step(&world, ControllerInput::Worker(fence.clone()));
    let world = step(
        &world,
        ControllerInput::Effect(EffectInput::Receipt(
            fence,
            EffectOutcome::Succeeded(ResultDigest(1)),
        )),
    );
    let world = step(
        &world,
        ControllerInput::Publication(PublicationInput::Destroyed(binding.sandbox)),
    );
    assert_eq!(world.resource_index(binding.sandbox).snapshots, snapshots);
    assert_eq!(
        world
            .maintenance_state()
            .unwrap()
            .host_slot(HostSlotId(0))
            .unwrap()
            .phase,
        HostSlotPhase::Free
    );
}

#[test]
fn released_unload_does_not_accept_wrong_generation_vm_network_owner_or_old_uncertainty() {
    let (world, binding) = unloaded();
    let world = release(&world, 0, binding);
    let (world, other) = reserve(&world, SandboxId(11));
    let world = running(&bind(&world, 1, other), other);
    let world = accept_kill(&world);
    for wrong in [
        HostBinding {
            generation: 2,
            ..binding
        },
        HostBinding {
            vm: other.vm,
            ..binding
        },
        HostBinding {
            network: other.network,
            ..binding
        },
        HostBinding {
            owner: TenantId(99),
            ..binding
        },
    ] {
        assert!(!crate::maintenance::released_unload_termination_history(
            &world, wrong
        ));
        let mut image = capture(&world, LIMITS).unwrap();
        image.0.maintenance.as_mut().unwrap().slots[0].1.binding = wrong;
        assert!(restore(image, LIMITS).is_err());
    }
    let mut old_unknown = world.clone();
    let seal = effect(&world, binding.sandbox, |c| {
        matches!(c, Command::SealSnapshot { .. })
    });
    old_unknown.effects.put(seal, EffectStatus::OutcomeUnknown);
    assert!(!crate::maintenance::released_unload_termination_history(
        &old_unknown,
        binding
    ));
    assert!(capture(&old_unknown, LIMITS).is_err());
}

#[test]
fn terminal_history_cannot_release_occupied_or_validate_releasing_slot() {
    let (world, binding) = unloaded();
    assert_eq!(
        world
            .maintenance_state()
            .unwrap()
            .host_slot(HostSlotId(0))
            .unwrap()
            .phase,
        HostSlotPhase::Occupied
    );
    let killed = accept_kill(&world);
    roundtrip(&killed);
    for input in [
        SlotInput::BeginRelease {
            position: HostSlotId(0),
            binding,
        },
        SlotInput::ConfirmRelease {
            position: HostSlotId(0),
            binding,
        },
    ] {
        assert!(
            handle_controller(
                &killed,
                ControllerInput::Maintenance(MaintenanceInput::Slot(input))
            )
            .is_err()
        );
    }
    // A corrupt image cannot relabel already Free as Releasing. Production
    // admission separately refuses Kill while a real release is in flight.
    let free = accept_kill(&release(&world, 0, binding));
    let mut image = capture(&free, LIMITS).unwrap();
    image.0.maintenance.as_mut().unwrap().slots[0].1.phase = HostSlotPhase::Releasing;
    assert_eq!(
        restore(image, LIMITS),
        Err(CheckpointReject::InvalidMaintenance)
    );
}

#[test]
fn released_execution_closure_roundtrips_without_manufacturing_fence_success() {
    use crate::maintenance::released_execution::{ReleasedExecution, discharged};
    let (world, binding) = unloaded();
    let world = accept_kill(&release(&world, 0, binding));
    let fence = effect(&world, binding.sandbox, |c| {
        matches!(c, Command::InstallFence { terminal: true, .. })
    });
    let world = step(
        &world,
        ControllerInput::Effect(EffectInput::Dispatch(fence.clone())),
    );
    let world = step(
        &world,
        ControllerInput::Effect(EffectInput::Timeout(fence.clone())),
    );
    let basis = ReleasedExecution {
        key: OperationKey {
            sandbox: binding.sandbox,
            operation: OperationId(3),
        },
        epoch: world.sandbox_record(binding.sandbox).unwrap().epoch,
        position: HostSlotId(0),
        expected_previous: None,
        binding,
        release_input_sequence: 1,
    };
    let world = step(
        &world,
        ControllerInput::Maintenance(MaintenanceInput::CloseReleasedExecution(basis)),
    );
    assert!(discharged(&world, &fence));
    assert_eq!(
        world.effect_status(&fence),
        Some(EffectStatus::OutcomeUnknown)
    );
    assert!(!effect::effect_succeeded_check(&world, fence.command()));
    assert!(effect::handle_effect_dispatch(&world, fence.clone()).is_err());
    assert!(worker::handle_worker(&world, &fence).is_err());
    roundtrip(&world);
    let destroyed = step(
        &world,
        ControllerInput::Publication(PublicationInput::Destroyed(binding.sandbox)),
    );
    assert!(
        destroyed
            .worker_fences
            .get(&binding.sandbox)
            .is_some_and(|f| f.epoch < basis.epoch && !f.terminal)
    );
    roundtrip(&destroyed);
    let crashed = step(&destroyed, ControllerInput::Runtime(RuntimeInput::Crash));
    roundtrip(&crashed);
}

#[test]
fn released_execution_closure_cannot_discharge_an_old_unknown_or_a_new_generation() {
    use crate::maintenance::released_execution::{ReleasedExecution, valid_basis};
    let (world, binding) = unloaded();
    let world = release(&world, 0, binding);
    let killed = accept_kill(&world);
    let basis = ReleasedExecution {
        key: OperationKey {
            sandbox: binding.sandbox,
            operation: OperationId(3),
        },
        epoch: killed.sandbox_record(binding.sandbox).unwrap().epoch,
        position: HostSlotId(0),
        expected_previous: None,
        binding,
        release_input_sequence: 1,
    };
    assert!(valid_basis(&killed, basis));
    let seal = effect(&killed, binding.sandbox, |c| {
        matches!(c, Command::SealSnapshot { .. })
    });
    let mut unknown = killed.clone();
    unknown.effects.put(seal, EffectStatus::OutcomeUnknown);
    assert!(!valid_basis(&unknown, basis));
    let resumed = step(
        &world,
        ControllerInput::Request(Request::Resume(ResumeRequest {
            actor: Actor::Tenant(OWNER),
            sandbox: binding.sandbox,
            operation: OperationId(3),
        })),
    );
    let new_kill = step(
        &resumed,
        ControllerInput::Request(Request::Kill(KillRequest {
            actor: Actor::Tenant(OWNER),
            sandbox: binding.sandbox,
            operation: OperationId(4),
        })),
    );
    let wrong = ReleasedExecution {
        key: OperationKey {
            sandbox: binding.sandbox,
            operation: OperationId(4),
        },
        epoch: new_kill.sandbox_record(binding.sandbox).unwrap().epoch,
        ..basis
    };
    assert!(!valid_basis(&new_kill, wrong));
    assert!(
        handle_controller(
            &new_kill,
            ControllerInput::Maintenance(MaintenanceInput::CloseReleasedExecution(wrong))
        )
        .is_err()
    );
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn m5_released_execution_accepts_prior_retried_attempts_and_obsolete_committed_capture() {
    use crate::maintenance::released_execution::{ReleasedExecution, valid_basis};
    let finish_effect = |world: &World, id: EffectId| {
        let w = step(
            world,
            ControllerInput::Effect(EffectInput::Dispatch(id.clone())),
        );
        let w = step(&w, ControllerInput::Worker(id.clone()));
        step(
            &w,
            ControllerInput::Effect(EffectInput::Receipt(
                id,
                EffectOutcome::Succeeded(ResultDigest(1)),
            )),
        )
    };

    // Case 1: prior failed retryable attempt on terminal fence + current attempt OutcomeUnknown
    let (world, binding) = unloaded();
    let world = accept_kill(&release(&world, 0, binding));
    let fence0 = effect(&world, binding.sandbox, |c| {
        matches!(c, Command::InstallFence { terminal: true, .. })
    });
    let world = step(
        &world,
        ControllerInput::Effect(EffectInput::Dispatch(fence0.clone())),
    );
    let world = step(
        &world,
        ControllerInput::Effect(EffectInput::Receipt(
            fence0.clone(),
            EffectOutcome::Failed(FailureKind::ResourceFailure),
        )),
    );
    let world = step(
        &world,
        ControllerInput::Effect(EffectInput::Retry(
            fence0.logical.clone(),
            FailureKind::ResourceFailure,
        )),
    );
    let fence1 = EffectId {
        logical: fence0.logical,
        attempt: 1,
    };
    let world = step(
        &world,
        ControllerInput::Effect(EffectInput::Dispatch(fence1.clone())),
    );
    let world = step(
        &world,
        ControllerInput::Effect(EffectInput::Timeout(fence1)),
    );
    let basis = ReleasedExecution {
        key: OperationKey {
            sandbox: binding.sandbox,
            operation: OperationId(3),
        },
        epoch: world.sandbox_record(binding.sandbox).unwrap().epoch,
        position: HostSlotId(0),
        expected_previous: None,
        binding,
        release_input_sequence: 1,
    };
    assert!(valid_basis(&world, basis));
    let closed = step(
        &world,
        ControllerInput::Maintenance(MaintenanceInput::CloseReleasedExecution(basis)),
    );
    let destroyed = step(
        &closed,
        ControllerInput::Publication(PublicationInput::Destroyed(binding.sandbox)),
    );
    assert_eq!(
        destroyed.sandbox_record(binding.sandbox).unwrap().phase,
        Phase::Destroyed
    );

    // Case 2: OriginalContinue leaves an obsolete Committed FreezeVm from an earlier Pause.
    let (live_world, live_binding) = live();
    let p1 = step(
        &live_world,
        ControllerInput::Request(Request::Pause(PauseRequest {
            actor: Actor::Tenant(OWNER),
            sandbox: live_binding.sandbox,
            operation: OperationId(10),
        })),
    );
    let p1_epoch = p1.sandbox_record(live_binding.sandbox).unwrap().epoch;
    let p1_fence = effect(
        &p1,
        live_binding.sandbox,
        |c| matches!(c, Command::InstallFence { epoch, terminal: false, .. } if *epoch == p1_epoch),
    );
    let p1 = finish_effect(&p1, p1_fence);
    let p1_key = OperationKey {
        sandbox: live_binding.sandbox,
        operation: OperationId(10),
    };
    let p1 = step(
        &p1,
        ControllerInput::Scheduler(SchedulerInput::ReservePauseSnapshot(p1_key)),
    );
    // FreezeVm is now Committed (not dispatched). Compensate and PrepareOriginalContinue!
    let p1 = step(
        &p1,
        ControllerInput::Request(Request::Compensate(CompensationRequest {
            sandbox: live_binding.sandbox,
            failure: FailureKind::Cancelled,
            evidence: None,
        })),
    );
    let cont_id = crate::capture::OriginalContinueIdentity {
        key: p1_key,
        epoch: p1_epoch,
        generation: live_binding.generation,
        vm: live_binding.vm,
    };
    let p1 = step(
        &p1,
        ControllerInput::Capture(crate::capture::CaptureInput::PrepareOriginalContinue {
            identity: cont_id,
            end_receipt: crate::capture::CaptureWorkEndReceipt {
                work_binding: [3; 32],
                end_binding: [4; 32],
                end: crate::capture::CaptureWorkEnd::NeverReleased { seal: None },
            },
        }),
    );
    let act = effect(&p1, live_binding.sandbox, |c| {
        *c == cont_id.activation_command()
    });
    let p1 = finish_effect(&p1, act);
    let running = step(
        &p1,
        ControllerInput::Capture(crate::capture::CaptureInput::PublishOriginalContinued {
            identity: cont_id,
        }),
    );
    // Now run a second Pause -> Unload -> Cleanup -> Release -> Kill -> CloseReleasedExecution!
    let p2 = step(
        &running,
        ControllerInput::Request(Request::Pause(PauseRequest {
            actor: Actor::Tenant(OWNER),
            sandbox: live_binding.sandbox,
            operation: OperationId(11),
        })),
    );
    let p2_epoch = p2.sandbox_record(live_binding.sandbox).unwrap().epoch;
    let p2_fence = effect(
        &p2,
        live_binding.sandbox,
        |c| matches!(c, Command::InstallFence { epoch, terminal: false, .. } if *epoch == p2_epoch),
    );
    let p2 = finish_effect(&p2, p2_fence);
    let p2 = step(
        &p2,
        ControllerInput::Scheduler(SchedulerInput::ReservePauseSnapshot(OperationKey {
            sandbox: live_binding.sandbox,
            operation: OperationId(11),
        })),
    );
    let p2_freeze = effect(
        &p2,
        live_binding.sandbox,
        |c| matches!(c, Command::FreezeVm { epoch, .. } if *epoch == p2_epoch),
    );
    let p2 = finish_effect(&p2, p2_freeze);
    let p2_target = p2
        .operation_plan(OperationKey {
            sandbox: live_binding.sandbox,
            operation: OperationId(11),
        })
        .unwrap()
        .target_snapshot
        .unwrap();
    let p2 = step(
        &p2,
        ControllerInput::Scheduler(SchedulerInput::SealSnapshot(
            live_binding.sandbox,
            p2_target.snapshot,
            p2_target.manifest,
        )),
    );
    let p2_seal = effect(
        &p2,
        live_binding.sandbox,
        |c| matches!(c, Command::SealSnapshot { epoch, .. } if *epoch == p2_epoch),
    );
    let p2 = finish_effect(&p2, p2_seal);
    let p2 = step(
        &p2,
        ControllerInput::Scheduler(SchedulerInput::CommitSnapshot(
            live_binding.sandbox,
            p2_target.snapshot,
        )),
    );
    let p2_commit = effect(
        &p2,
        live_binding.sandbox,
        |c| matches!(c, Command::CommitSnapshot { epoch, .. } if *epoch == p2_epoch),
    );
    let p2 = finish_effect(&p2, p2_commit);
    let p2_stop = effect(
        &p2,
        live_binding.sandbox,
        |c| matches!(c, Command::StopVm { epoch, .. } if *epoch == p2_epoch),
    );
    let p2 = finish_effect(&p2, p2_stop);
    let paused = step(
        &p2,
        ControllerInput::Publication(PublicationInput::Paused(live_binding.sandbox, p2_target)),
    );
    let cleaned = cleanup(&paused, live_binding);
    let released = release(&cleaned, 0, live_binding);
    let killed = step(
        &released,
        ControllerInput::Request(Request::Kill(KillRequest {
            actor: Actor::Tenant(OWNER),
            sandbox: live_binding.sandbox,
            operation: OperationId(12),
        })),
    );
    let basis2 = ReleasedExecution {
        key: OperationKey {
            sandbox: live_binding.sandbox,
            operation: OperationId(12),
        },
        epoch: killed.sandbox_record(live_binding.sandbox).unwrap().epoch,
        position: HostSlotId(0),
        expected_previous: None,
        binding: live_binding,
        release_input_sequence: 1,
    };
    assert!(valid_basis(&killed, basis2));
    let closed2 = step(
        &killed,
        ControllerInput::Maintenance(MaintenanceInput::CloseReleasedExecution(basis2)),
    );
    let destroyed2 = step(
        &closed2,
        ControllerInput::Publication(PublicationInput::Destroyed(live_binding.sandbox)),
    );
    assert_eq!(
        destroyed2
            .sandbox_record(live_binding.sandbox)
            .unwrap()
            .phase,
        Phase::Destroyed
    );
}
