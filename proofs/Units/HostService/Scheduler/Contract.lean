import Qedup
import Aeneas
import Extracted.SandproofHostService.Types
import Extracted.SandproofHostService.Funs

namespace Proofs.Units.HostService.Scheduler

open Aeneas Aeneas.Std Result
open Extracted.SandproofHostService
open Extracted.SandproofHostService.driver.scheduler

/-- Exact `↔` classification of `sandbox_needs_scheduling`:
- `LifecycleIntent current terminal refused` needs scheduling iff `current = true ∧ terminal = false ∧ refused = false`;
- `NativeWorkflow covered_by_intent` needs scheduling iff `covered_by_intent = false`. -/
@[qedup.spec id := "sandbox_needs_scheduling_iff", root := "sandproof_host_service::driver::scheduler::sandbox_needs_scheduling"]
def SandboxNeedsSchedulingIff : Prop :=
  ∀ (source : SandboxCandidateSource),
    sandbox_needs_scheduling source = ok true ↔
      match source with
      | SandboxCandidateSource.LifecycleIntent current terminal refused =>
        current = true ∧ terminal = false ∧ refused = false
      | SandboxCandidateSource.NativeWorkflow covered_by_intent =>
        covered_by_intent = false

/-- Exhaustive 3-way classification of `classify_candidate`:
- `Create`, `Renew`, `Unload`, `Resume`, and `Native false` map to `ForegroundWork`;
- `Native true` maps to `TerminalCleanup`;
- `Maintenance` maps to `BackgroundMaintenance`. -/
@[qedup.spec id := "classify_candidate_exhaustive", root := "sandproof_host_service::driver::scheduler::classify_candidate"]
def ClassifyCandidateExhaustive : Prop :=
  ∀ (kind : CandidateKind),
    (classify_candidate kind = ok CandidateWorkClass.ForegroundWork ↔
      (kind = CandidateKind.Create ∨
       kind = CandidateKind.Renew ∨
       kind = CandidateKind.Unload ∨
       kind = CandidateKind.Resume ∨
       kind = CandidateKind.Native false)) ∧
    (classify_candidate kind = ok CandidateWorkClass.TerminalCleanup ↔
      kind = CandidateKind.Native true) ∧
    (classify_candidate kind = ok CandidateWorkClass.BackgroundMaintenance ↔
      kind = CandidateKind.Maintenance)

/-- Exact `↔` characterization of `SchedulerTickDecision.Sleep`:
the scheduler sleeps (dispatches zero foreground/cleanup work, running only passive
maintenance) iff `pending_intents = 0`, `transitional_workflows = 0`, and
`cleanup_workflows = 0`. -/
@[qedup.spec id := "decide_scheduler_tick_sleep_iff", root := "sandproof_host_service::driver::scheduler::decide_scheduler_tick"]
def DecideSchedulerTickSleepIff : Prop :=
  ∀ (pending_intents transitional_workflows cleanup_workflows : Std.Usize),
    decide_scheduler_tick pending_intents transitional_workflows cleanup_workflows =
        ok SchedulerTickDecision.Sleep ↔
      (pending_intents.val = 0 ∧
       transitional_workflows.val = 0 ∧
       cleanup_workflows.val = 0)

/-- Exact `↔` characterization of `SchedulerTickDecision.DrainReleasingSlot`:
cleanup / releasing-slot drainage is selected iff `cleanup_workflows > 0`. -/
@[qedup.spec id := "decide_scheduler_tick_drain_iff", root := "sandproof_host_service::driver::scheduler::decide_scheduler_tick"]
def DecideSchedulerTickDrainIff : Prop :=
  ∀ (pending_intents transitional_workflows cleanup_workflows : Std.Usize),
    decide_scheduler_tick pending_intents transitional_workflows cleanup_workflows =
        ok SchedulerTickDecision.DrainReleasingSlot ↔
      0 < cleanup_workflows.val

/-- Exact `↔` characterization of `SchedulerTickDecision.DispatchWork`:
foreground work dispatch is selected iff `cleanup_workflows = 0` and either
`pending_intents > 0` or `transitional_workflows > 0`. -/
@[qedup.spec id := "decide_scheduler_tick_dispatch_iff", root := "sandproof_host_service::driver::scheduler::decide_scheduler_tick"]
def DecideSchedulerTickDispatchIff : Prop :=
  ∀ (pending_intents transitional_workflows cleanup_workflows : Std.Usize),
    decide_scheduler_tick pending_intents transitional_workflows cleanup_workflows =
        ok SchedulerTickDecision.DispatchWork ↔
      (cleanup_workflows.val = 0 ∧
       (0 < pending_intents.val ∨ 0 < transitional_workflows.val))

/-- **Scheduler Quiescence (`SchedulerQuiescence`)**:
when all sandboxes are in quiescent steady state (zero pending intents, zero
transitional workflows, and zero cleanup/releasing-slot workflows; and any
non-current/terminal/refused intent or intent-covered workflow evaluates to `false`),
`sandbox_needs_scheduling` returns `ok false` and `decide_scheduler_tick` returns
`ok SchedulerTickDecision.Sleep`. -/
@[qedup.spec id := "scheduler_quiescence", root := "sandproof_host_service::driver::scheduler::decide_scheduler_tick"]
def SchedulerQuiescence : Prop :=
  decide_scheduler_tick 0#usize 0#usize 0#usize = ok SchedulerTickDecision.Sleep ∧
  (∀ (current terminal refused : Bool),
    (current = false ∨ terminal = true ∨ refused = true) →
    sandbox_needs_scheduling (SandboxCandidateSource.LifecycleIntent current terminal refused) =
      ok false) ∧
  sandbox_needs_scheduling (SandboxCandidateSource.NativeWorkflow true) = ok false

/-- **Scheduler Progress (`SchedulerProgress`)**:
whenever any pending lifecycle intent, transitional sandbox workflow, or
cleanup/releasing-slot workflow exists (`0 < pending_intents ∨ 0 < transitional_workflows ∨ 0 < cleanup_workflows`),
`decide_scheduler_tick` returns `DispatchWork` or `DrainReleasingSlot` (never `Sleep`),
and both active non-refused intents and uncovered native workflows satisfy
`sandbox_needs_scheduling = ok true`. -/
@[qedup.spec id := "scheduler_progress", root := "sandproof_host_service::driver::scheduler::decide_scheduler_tick"]
def SchedulerProgress : Prop :=
  (∀ (pending_intents transitional_workflows cleanup_workflows : Std.Usize),
    (0 < pending_intents.val ∨ 0 < transitional_workflows.val ∨ 0 < cleanup_workflows.val) →
    decide_scheduler_tick pending_intents transitional_workflows cleanup_workflows ≠
      ok SchedulerTickDecision.Sleep ∧
    (decide_scheduler_tick pending_intents transitional_workflows cleanup_workflows =
        ok SchedulerTickDecision.DispatchWork ∨
     decide_scheduler_tick pending_intents transitional_workflows cleanup_workflows =
        ok SchedulerTickDecision.DrainReleasingSlot)) ∧
  sandbox_needs_scheduling (SandboxCandidateSource.LifecycleIntent true false false) = ok true ∧
  sandbox_needs_scheduling (SandboxCandidateSource.NativeWorkflow false) = ok true

/-- **Priority & Non-Starvation (`SchedulerDrainPriorityAndNonStarvation`)**:
`DrainReleasingSlot` strictly takes priority whenever `cleanup_workflows > 0` regardless
of `pending_intents` and `transitional_workflows`; when `cleanup_workflows = 0`, pending
intents and transitional workflows are never starved (`DispatchWork`); and every input
produces a total `ok` decision. -/
@[qedup.spec id := "scheduler_drain_priority_and_non_starvation", root := "sandproof_host_service::driver::scheduler::decide_scheduler_tick"]
def SchedulerDrainPriorityAndNonStarvation : Prop :=
  ∀ (pending_intents transitional_workflows cleanup_workflows : Std.Usize),
    (0 < cleanup_workflows.val →
      decide_scheduler_tick pending_intents transitional_workflows cleanup_workflows =
        ok SchedulerTickDecision.DrainReleasingSlot) ∧
    (cleanup_workflows.val = 0 →
      (0 < pending_intents.val ∨ 0 < transitional_workflows.val) →
      decide_scheduler_tick pending_intents transitional_workflows cleanup_workflows =
        ok SchedulerTickDecision.DispatchWork) ∧
    (∃ d : SchedulerTickDecision,
      decide_scheduler_tick pending_intents transitional_workflows cleanup_workflows = ok d)

/-- Exhaustive `↔` classification of `decide_worker_wake`:
- `WakeAndClearRetry` iff `worker_outcome = some true`;
- `ScheduleShortRetry` iff `worker_outcome = some false`, `short_retry_enabled = true`,
  and `retry_scheduled = false`;
- `KeepQuiescent` iff `worker_outcome = none` OR (`worker_outcome = some false` with
  `short_retry_enabled = false ∨ retry_scheduled = true`). -/
@[qedup.spec id := "decide_worker_wake_exhaustive", root := "sandproof_host_service::driver::scheduler::decide_worker_wake"]
def DecideWorkerWakeExhaustive : Prop :=
  ∀ (worker_outcome : Option Bool) (short_retry_enabled retry_scheduled : Bool),
    (decide_worker_wake worker_outcome short_retry_enabled retry_scheduled =
        ok WorkerWakeDecision.WakeAndClearRetry ↔
      worker_outcome = some true) ∧
    (decide_worker_wake worker_outcome short_retry_enabled retry_scheduled =
        ok WorkerWakeDecision.ScheduleShortRetry ↔
      (worker_outcome = some false ∧
       short_retry_enabled = true ∧
       retry_scheduled = false)) ∧
    (decide_worker_wake worker_outcome short_retry_enabled retry_scheduled =
        ok WorkerWakeDecision.KeepQuiescent ↔
      (worker_outcome = none ∨
       (worker_outcome = some false ∧
        (short_retry_enabled = false ∨ retry_scheduled = true))))

/-- **Maintenance Never Self-Wakes (`MaintenanceNeverSelfWakes`)**:
`Candidate::Maintenance` classifies as `BackgroundMaintenance` (returning `none` from
the worker task) and `decide_worker_wake none ...` unconditionally returns
`KeepQuiescent`, preventing idle maintenance ticks from busy-spinning `run_driver`. -/
@[qedup.spec id := "maintenance_never_self_wakes", root := "sandproof_host_service::driver::scheduler::decide_worker_wake"]
def MaintenanceNeverSelfWakes : Prop :=
  ∀ (short_retry_enabled retry_scheduled : Bool),
    classify_candidate CandidateKind.Maintenance =
      ok CandidateWorkClass.BackgroundMaintenance ∧
    decide_worker_wake none short_retry_enabled retry_scheduled =
      ok WorkerWakeDecision.KeepQuiescent

end Proofs.Units.HostService.Scheduler
