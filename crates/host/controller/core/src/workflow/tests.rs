//! Actual original reducer histories; no physical receipt is inferred by time.
use super::*;
use crate::maintenance::{
    MaintenanceInput, MaintenanceLimits,
    slots::{HostBinding, HostSlotId, HostSlotPhase, SlotInput},
    windows::WindowLimits,
};
use crate::{
    Actor, CreateRequest, EffectId, EffectOutcome, FailureKind, FilePolicyRef, FsId, NetworkPolicy,
    OperationId, PolicyDigest, Request, TenantId,
};

const SID: SandboxId = SandboxId(1);
const POSITION: HostSlotId = HostSlotId(0);
const FAILURE: FailureKind = FailureKind::DeadlineExceeded;
fn step(world: &World, input: ControllerInput) -> World {
    crate::handle_controller(world, input).unwrap().next
}
fn effect(world: &World, matches: impl Fn(&Command) -> bool) -> EffectId {
    world
        .effect_ids()
        .iter()
        .find(|id| matches(id.command()))
        .unwrap()
        .clone()
}
fn observe_success(world: &World, id: &EffectId) -> World {
    let world = step(world, ControllerInput::Worker(id.clone()));
    step(
        &world,
        ControllerInput::Effect(EffectInput::Receipt(
            id.clone(),
            EffectOutcome::Succeeded(crate::ResultDigest(1)),
        )),
    )
}
fn finish(world: &World, id: &EffectId) -> World {
    let world = step(
        world,
        ControllerInput::Effect(EffectInput::Dispatch(id.clone())),
    );
    observe_success(&world, id)
}
fn bound_startup() -> (World, HostBinding) {
    let world = step(
        &crate::initial_world(),
        ControllerInput::Maintenance(MaintenanceInput::Enable {
            limits: MaintenanceLimits {
                max_retained_results: 4,
                max_host_slots: 1,
                windows: WindowLimits::new(1, 100).unwrap(),
            },
            now_ms: 0,
        }),
    );
    let world = step(
        &world,
        ControllerInput::Request(Request::Create(CreateRequest {
            actor: Actor::Tenant(TenantId(1)),
            owner: TenantId(1),
            sandbox: SID,
            workspace: FsId(1),
            file_policy: FilePolicyRef {
                digest: PolicyDigest(1),
            },
            policy: NetworkPolicy::DenyAll,
            operation: OperationId(1),
        })),
    );
    let world = step(
        &world,
        ControllerInput::Scheduler(SchedulerInput::ReserveStartup(OperationKey {
            sandbox: SID,
            operation: OperationId(1),
        })),
    );
    let plan = world
        .operation_plan(OperationKey {
            sandbox: SID,
            operation: OperationId(1),
        })
        .unwrap();
    let binding = HostBinding {
        owner: TenantId(1),
        sandbox: SID,
        generation: plan.generation,
        vm: plan.vm.unwrap(),
        network: plan.slot.unwrap(),
    };
    let world = step(
        &world,
        ControllerInput::Maintenance(MaintenanceInput::Slot(SlotInput::Bind {
            position: POSITION,
            expected_previous: None,
            binding,
        })),
    );
    (world, binding)
}
fn unknown_prepare() -> (World, HostBinding, EffectId) {
    let (world, binding) = bound_startup();
    let opening = effect(&world, |c| {
        matches!(
            c,
            Command::InstallFence {
                terminal: false,
                ..
            }
        )
    });
    let world = finish(&world, &opening);
    let world = step(
        &world,
        ControllerInput::Scheduler(SchedulerInput::DispatchPrepare(
            SID,
            binding.vm,
            binding.network,
        )),
    );
    let prepare = effect(&world, |c| matches!(c, Command::PrepareVm { .. }));
    let world = step(
        &world,
        ControllerInput::Effect(EffectInput::Dispatch(prepare.clone())),
    );
    (
        step(
            &world,
            ControllerInput::Effect(EffectInput::Timeout(prepare.clone())),
        ),
        binding,
        prepare,
    )
}
struct AbortStages {
    no_terminal_fence: World,
    waiting_for_abort: World,
    ready: World,
    prepare: EffectId,
    abort: EffectId,
}
fn abort_stages() -> AbortStages {
    let (world, binding, prepare) = unknown_prepare();
    let no_terminal_fence = step(
        &world,
        ControllerInput::Request(Request::Compensate(crate::CompensationRequest {
            sandbox: SID,
            failure: FAILURE,
            evidence: None,
        })),
    );
    let terminal = effect(&no_terminal_fence, |c| {
        matches!(c, Command::InstallFence { terminal: true, .. })
    });
    let world = finish(&no_terminal_fence, &terminal);
    let world = step(
        &world,
        ControllerInput::Scheduler(SchedulerInput::AbortPrepare(
            SID,
            binding.generation,
            binding.vm,
            binding.network,
        )),
    );
    let abort = effect(&world, |c| matches!(c, Command::AbortPrepare { .. }));
    let waiting_for_abort = step(
        &world,
        ControllerInput::Effect(EffectInput::Dispatch(abort.clone())),
    );
    let ready = observe_success(&waiting_for_abort, &abort);
    AbortStages {
        no_terminal_fence,
        waiting_for_abort,
        ready,
        prepare,
        abort,
    }
}

#[test]
fn exact_abort_allows_failed_publication_but_keeps_unknown_prepare_and_occupied_slot() {
    let stages = abort_stages();
    assert!(crate::publication::handle_publish_failure(&stages.ready, SID, FAILURE).is_ok());
    let next = next_step(&stages.ready, SID);
    assert_eq!(
        next,
        apply(ControllerInput::Publication(PublicationInput::Failed(
            SID, FAILURE
        )))
    );
    let WorkflowStep::Apply(input) = next else {
        panic!("expected original publication")
    };
    let published = step(&stages.ready, *input);
    let row = published.sandbox_record(SID).unwrap();
    assert_eq!(row.phase, Phase::Destroyed);
    assert_eq!(
        row.current_operation.unwrap().status,
        OperationStatus::Failed(FAILURE)
    );
    assert_eq!(
        published.effect_status(&stages.prepare),
        Some(EffectStatus::OutcomeUnknown)
    );
    assert_eq!(
        published
            .maintenance_state()
            .unwrap()
            .host_slot(POSITION)
            .unwrap()
            .phase,
        HostSlotPhase::Occupied
    );
    assert_eq!(
        crate::effect::handle_effect_dispatch(&published, stages.prepare).unwrap_err(),
        crate::EffectReject::NotDispatchable
    );
}

#[test]
fn missing_terminal_fence_cannot_publish_failure() {
    let stages = abort_stages();
    assert_eq!(
        crate::publication::handle_publish_failure(&stages.no_terminal_fence, SID, FAILURE)
            .unwrap_err(),
        crate::PublicationReject::FenceNotInstalled
    );
    assert_eq!(
        next_step(&stages.no_terminal_fence, SID),
        WorkflowStep::Claim
    );
}

#[test]
fn another_dispatched_or_unknown_abort_still_blocks_failed_publication() {
    for unknown in [false, true] {
        let stages = abort_stages();
        let world = if unknown {
            step(
                &stages.waiting_for_abort,
                ControllerInput::Effect(EffectInput::Timeout(stages.abort.clone())),
            )
        } else {
            stages.waiting_for_abort
        };
        assert!(crate::publication::handle_publish_failure(&world, SID, FAILURE).is_err());
        assert_eq!(next_step(&world, SID), WorkflowStep::Blocked);
        assert_eq!(
            world.effect_status(&stages.prepare),
            Some(EffectStatus::OutcomeUnknown)
        );
        assert_eq!(
            world
                .maintenance_state()
                .unwrap()
                .host_slot(POSITION)
                .unwrap()
                .phase,
            HostSlotPhase::Occupied
        );
    }
}

fn drive_running_from_bound(world: World) -> (World, HostBinding) {
    let mut world = world;
    for _ in 0..16 {
        match next_step(&world, SID) {
            WorkflowStep::Apply(input) => world = step(&world, *input),
            WorkflowStep::Claim => {
                let id = world
                    .effect_ids()
                    .iter()
                    .find(|id| {
                        world.effect_status(id) == Some(EffectStatus::Committed)
                            && crate::effect::handle_effect_dispatch(&world, (*id).clone())
                                .is_ok_and(|d| crate::worker::handle_worker(&d.next, id).is_ok())
                    })
                    .unwrap()
                    .clone();
                world = finish(&world, &id);
            }
            WorkflowStep::PublishRunning => {
                world = step(
                    &world,
                    ControllerInput::Publication(PublicationInput::Running(SID)),
                );
                break;
            }
            other => panic!("unexpected step during startup: {other:?}"),
        }
    }
    let rec = world.sandbox_record(SID).unwrap();
    assert_eq!(rec.phase, Phase::Running);
    let binding = HostBinding {
        owner: TenantId(1),
        sandbox: SID,
        generation: rec.generation,
        vm: rec.current_vm.unwrap(),
        network: rec.net_slot.unwrap(),
    };
    (world, binding)
}

fn drive_paused(clean_gen1: bool) -> (World, HostBinding) {
    let (bound, _) = bound_startup();
    let (world, binding) = drive_running_from_bound(bound);
    let mut world = step(
        &world,
        ControllerInput::Request(Request::Pause(crate::PauseRequest {
            actor: Actor::Tenant(TenantId(1)),
            sandbox: SID,
            operation: OperationId(2),
        })),
    );
    let fence = effect(&world, |c| {
        matches!(
            c,
            Command::InstallFence {
                epoch: 2,
                terminal: false,
                ..
            }
        )
    });
    world = finish(&world, &fence);
    world = step(
        &world,
        ControllerInput::Scheduler(SchedulerInput::ReservePauseSnapshot(OperationKey {
            sandbox: SID,
            operation: OperationId(2),
        })),
    );
    let freeze = effect(&world, |c| matches!(c, Command::FreezeVm { .. }));
    world = finish(&world, &freeze);
    let target = world
        .operation_plan(OperationKey {
            sandbox: SID,
            operation: OperationId(2),
        })
        .unwrap()
        .target_snapshot
        .unwrap();
    world = step(
        &world,
        ControllerInput::Scheduler(SchedulerInput::SealSnapshot(
            SID,
            target.snapshot,
            target.manifest,
        )),
    );
    let seal = effect(&world, |c| matches!(c, Command::SealSnapshot { .. }));
    world = finish(&world, &seal);
    world = step(
        &world,
        ControllerInput::Scheduler(SchedulerInput::CommitSnapshot(SID, target.snapshot)),
    );
    let commit = effect(&world, |c| matches!(c, Command::CommitSnapshot { .. }));
    world = finish(&world, &commit);
    let stop = effect(&world, |c| matches!(c, Command::StopVm { .. }));
    world = finish(&world, &stop);
    world = step(
        &world,
        ControllerInput::Publication(PublicationInput::Paused(SID, target)),
    );
    if clean_gen1 {
        let vm_cleanup = step(
            &world,
            ControllerInput::Scheduler(SchedulerInput::CleanupVm(
                SID,
                binding.generation,
                binding.vm,
            )),
        );
        let c_vm = effect(&vm_cleanup, |c| matches!(c, Command::CleanupVm { .. }));
        world = finish(&vm_cleanup, &c_vm);
        let slot_cleanup = step(
            &world,
            ControllerInput::Scheduler(SchedulerInput::CleanupSlot(
                SID,
                binding.generation,
                binding.network,
            )),
        );
        let c_slot = effect(&slot_cleanup, |c| matches!(c, Command::CleanupSlot { .. }));
        world = finish(&slot_cleanup, &c_slot);
        world = step(
            &world,
            ControllerInput::Maintenance(MaintenanceInput::Slot(SlotInput::BeginRelease {
                position: POSITION,
                binding,
            })),
        );
        world = step(
            &world,
            ControllerInput::Maintenance(MaintenanceInput::Slot(SlotInput::ConfirmRelease {
                position: POSITION,
                binding,
            })),
        );
    }
    (world, binding)
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn c6_resume_abort_prepare_recovers_definitive_failure_and_pre_dispatch_deadline() {
    // Subcase A: Resume -> ReserveStartup -> DispatchPrepare -> definitive failure -> AbortPrepare -> Destroyed
    {
        let (paused, gen1_binding) = drive_paused(true);
        let mut world = step(
            &paused,
            ControllerInput::Request(Request::Resume(crate::ResumeRequest {
                actor: Actor::Tenant(TenantId(1)),
                sandbox: SID,
                operation: OperationId(3),
            })),
        );
        world = step(
            &world,
            ControllerInput::Scheduler(SchedulerInput::ReserveStartup(OperationKey {
                sandbox: SID,
                operation: OperationId(3),
            })),
        );
        let plan = world
            .operation_plan(OperationKey {
                sandbox: SID,
                operation: OperationId(3),
            })
            .unwrap();
        let gen2_binding = HostBinding {
            owner: TenantId(1),
            sandbox: SID,
            generation: plan.generation,
            vm: plan.vm.unwrap(),
            network: plan.slot.unwrap(),
        };
        world = step(
            &world,
            ControllerInput::Maintenance(MaintenanceInput::Slot(SlotInput::Bind {
                position: POSITION,
                expected_previous: Some(gen1_binding.vm),
                binding: gen2_binding,
            })),
        );
        let fence = effect(&world, |c| {
            matches!(
                c,
                Command::InstallFence {
                    epoch: 3,
                    terminal: false,
                    ..
                }
            )
        });
        world = finish(&world, &fence);
        world = step(
            &world,
            ControllerInput::Scheduler(SchedulerInput::DispatchPrepare(
                SID,
                gen2_binding.vm,
                gen2_binding.network,
            )),
        );
        let prepare = effect(&world, |c| matches!(c, Command::PrepareVm { .. }));
        world = step(
            &world,
            ControllerInput::Effect(EffectInput::Dispatch(prepare.clone())),
        );
        // While PrepareVm is Dispatched/OutcomeUnknown, Resume must NOT allow AbortPrepare.
        let mut comp_during_dispatched = step(
            &world,
            ControllerInput::Request(Request::Compensate(crate::CompensationRequest {
                sandbox: SID,
                failure: FailureKind::DeadlineExceeded,
                evidence: None,
            })),
        );
        let term_fence = effect(&comp_during_dispatched, |c| {
            matches!(
                c,
                Command::InstallFence {
                    epoch: 3,
                    terminal: true,
                    ..
                }
            )
        });
        comp_during_dispatched = finish(&comp_during_dispatched, &term_fence);
        assert!(!crate::scheduler::only_uncertain_prepare_for_abort(
            &comp_during_dispatched,
            SID
        ));
        assert!(
            crate::scheduler::handle_schedule_abort_prepare(
                &comp_during_dispatched,
                SID,
                gen2_binding.generation,
                gen2_binding.vm,
                gen2_binding.network,
            )
            .is_err()
        );
        assert_eq!(
            next_step(&comp_during_dispatched, SID),
            WorkflowStep::Blocked
        );

        // Definitive PolicyFailure on PrepareVm -> workflow drives Compensate -> InstallFence(terminal) -> AbortPrepare -> PublishFailure -> Destroyed!
        let mut world = step(
            &world,
            ControllerInput::Effect(EffectInput::Receipt(
                prepare,
                EffectOutcome::Failed(FailureKind::PolicyFailure),
            )),
        );
        for _ in 0..24 {
            match next_step(&world, SID) {
                WorkflowStep::Apply(input) => world = step(&world, *input),
                WorkflowStep::Claim => {
                    let id = world
                        .effect_ids()
                        .iter()
                        .find(|id| {
                            world.effect_status(id) == Some(EffectStatus::Committed)
                                && crate::effect::handle_effect_dispatch(&world, (*id).clone())
                                    .is_ok()
                        })
                        .unwrap()
                        .clone();
                    world = finish(&world, &id);
                }
                WorkflowStep::Complete => break,
                other => panic!("unexpected step in Resume AbortPrepare recovery: {other:?}"),
            }
        }
        let rec = world.sandbox_record(SID).unwrap();
        assert_eq!(rec.phase, Phase::Destroyed);
        assert_eq!(
            rec.current_operation.unwrap().status,
            OperationStatus::Failed(FailureKind::PolicyFailure)
        );
    }

    // Subcase B: DeadlineExceeded before PrepareVm dispatch -> workflow drives InstallFence(terminal) -> AbortPrepare -> PublishFailure -> Destroyed
    {
        let (paused, _) = drive_paused(true);
        let mut world = step(
            &paused,
            ControllerInput::Request(Request::Resume(crate::ResumeRequest {
                actor: Actor::Tenant(TenantId(1)),
                sandbox: SID,
                operation: OperationId(3),
            })),
        );
        let fence = effect(&world, |c| {
            matches!(
                c,
                Command::InstallFence {
                    epoch: 3,
                    terminal: false,
                    ..
                }
            )
        });
        world = finish(&world, &fence);
        world = step(
            &world,
            ControllerInput::Scheduler(SchedulerInput::ReserveStartup(OperationKey {
                sandbox: SID,
                operation: OperationId(3),
            })),
        );
        world = step(
            &world,
            ControllerInput::Request(Request::Compensate(crate::CompensationRequest {
                sandbox: SID,
                failure: FailureKind::DeadlineExceeded,
                evidence: None,
            })),
        );
        for _ in 0..24 {
            match next_step(&world, SID) {
                WorkflowStep::Apply(input) => world = step(&world, *input),
                WorkflowStep::Claim => {
                    let id = world
                        .effect_ids()
                        .iter()
                        .find(|id| {
                            world.effect_status(id) == Some(EffectStatus::Committed)
                                && crate::effect::handle_effect_dispatch(&world, (*id).clone())
                                    .is_ok()
                        })
                        .unwrap()
                        .clone();
                    world = finish(&world, &id);
                }
                WorkflowStep::Complete => break,
                other => panic!("unexpected step in pre-dispatch Resume expiry: {other:?}"),
            }
        }
        let rec = world.sandbox_record(SID).unwrap();
        assert_eq!(rec.phase, Phase::Destroyed);
        assert_eq!(
            rec.current_operation.unwrap().status,
            OperationStatus::Failed(FailureKind::DeadlineExceeded)
        );
    }
}

#[test]
fn h5_multigen_resume_failure_cleans_up_gen1_resources_and_publishes_failure() {
    // Gen-1 vm0/slot0 Stopped (not yet Reclaimed) -> Gen-2 Resume fails before PrepareVm dispatch.
    let (paused, gen1_binding) = drive_paused(false);
    let mut world = step(
        &paused,
        ControllerInput::Request(Request::Resume(crate::ResumeRequest {
            actor: Actor::Tenant(TenantId(1)),
            sandbox: SID,
            operation: OperationId(3),
        })),
    );
    let fence = effect(&world, |c| {
        matches!(
            c,
            Command::InstallFence {
                epoch: 3,
                terminal: false,
                ..
            }
        )
    });
    world = finish(&world, &fence);
    world = step(
        &world,
        ControllerInput::Scheduler(SchedulerInput::ReserveStartup(OperationKey {
            sandbox: SID,
            operation: OperationId(3),
        })),
    );
    world = step(
        &world,
        ControllerInput::Request(Request::Compensate(crate::CompensationRequest {
            sandbox: SID,
            failure: FailureKind::DeadlineExceeded,
            evidence: None,
        })),
    );
    for _ in 0..32 {
        match next_step(&world, SID) {
            WorkflowStep::Apply(input) => world = step(&world, *input),
            WorkflowStep::Claim => {
                let id = world
                    .effect_ids()
                    .iter()
                    .find(|id| {
                        world.effect_status(id) == Some(EffectStatus::Committed)
                            && crate::effect::handle_effect_dispatch(&world, (*id).clone())
                                .is_ok_and(|d| crate::worker::handle_worker(&d.next, id).is_ok())
                    })
                    .unwrap()
                    .clone();
                world = finish(&world, &id);
            }
            WorkflowStep::Complete => break,
            other => panic!("multigen resume failure must reach Complete: {other:?}"),
        }
    }
    assert_eq!(world.sandbox_record(SID).unwrap().phase, Phase::Destroyed);
    assert_eq!(
        world.vm_record(gen1_binding.vm).unwrap().status,
        VmStatus::Reclaimed
    );
    assert!(world.slot_record(gen1_binding.network).unwrap().reclaimed);
}

#[test]
fn h6_pause_step_blocks_when_capture_revoked_and_skips_capture_when_may_stop_original() {
    // Part A: Pause Compensating (capture Revoked) must return WorkflowStep::Blocked, not ReservePauseSnapshot/Seal/Commit!
    let (bound, _) = bound_startup();
    let (running, _) = drive_running_from_bound(bound);
    let pausing = step(
        &running,
        ControllerInput::Request(Request::Pause(crate::PauseRequest {
            actor: Actor::Tenant(TenantId(1)),
            sandbox: SID,
            operation: OperationId(2),
        })),
    );
    let fence = effect(&pausing, |c| {
        matches!(
            c,
            Command::InstallFence {
                epoch: 2,
                terminal: false,
                ..
            }
        )
    });
    let pausing = finish(&pausing, &fence);
    let compensated = step(
        &pausing,
        ControllerInput::Request(Request::Compensate(crate::CompensationRequest {
            sandbox: SID,
            failure: FailureKind::DeadlineExceeded,
            evidence: None,
        })),
    );
    assert_eq!(next_step(&compensated, SID), WorkflowStep::Blocked);

    // Part B: When CommitSnapshot has succeeded (may_stop_original == true), pause_step only proceeds to StopVm / PublishPaused.
    let mut world = step(
        &pausing,
        ControllerInput::Scheduler(SchedulerInput::ReservePauseSnapshot(OperationKey {
            sandbox: SID,
            operation: OperationId(2),
        })),
    );
    let freeze = effect(&world, |c| matches!(c, Command::FreezeVm { .. }));
    world = finish(&world, &freeze);
    let target = world
        .operation_plan(OperationKey {
            sandbox: SID,
            operation: OperationId(2),
        })
        .unwrap()
        .target_snapshot
        .unwrap();
    world = step(
        &world,
        ControllerInput::Scheduler(SchedulerInput::SealSnapshot(
            SID,
            target.snapshot,
            target.manifest,
        )),
    );
    let seal = effect(&world, |c| matches!(c, Command::SealSnapshot { .. }));
    world = finish(&world, &seal);
    world = step(
        &world,
        ControllerInput::Scheduler(SchedulerInput::CommitSnapshot(SID, target.snapshot)),
    );
    let commit = effect(&world, |c| matches!(c, Command::CommitSnapshot { .. }));
    world = finish(&world, &commit);
    // StopVm was enqueued as Committed by CommitSnapshot worker; next_step claims StopVm (never Seal/Commit).
    assert_eq!(next_step(&world, SID), WorkflowStep::Claim);
    let stop = effect(&world, |c| matches!(c, Command::StopVm { .. }));
    world = step(
        &world,
        ControllerInput::Effect(EffectInput::Dispatch(stop.clone())),
    );
    assert_eq!(next_step(&world, SID), WorkflowStep::Blocked);
    world = step(&world, ControllerInput::Worker(stop.clone()));
    world = step(
        &world,
        ControllerInput::Effect(EffectInput::Receipt(
            stop,
            EffectOutcome::Succeeded(crate::ResultDigest(1)),
        )),
    );
    assert_eq!(
        next_step(&world, SID),
        apply(ControllerInput::Publication(PublicationInput::Paused(
            SID, target
        )))
    );
}
