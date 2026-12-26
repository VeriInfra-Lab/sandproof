import Qedup
import Proofs.Units.ControllerService.LifecycleInbox.Proof.LifecycleInbox
import Proofs.Units.CenterService.LifecycleDispatch.Proof.LifecycleDispatch
import Proofs.Units.CenterCore.LifecycleState.Proof.LifecycleState
import Proofs.Units.CenterCore.Transitions.Proof.Transitions
import Proofs.Units.CenterCore.Leaf.Proof.Leaf

/-!
# V9 Cross-Service Liveness & Consistency (`Center ↔ Host`)

Composes real Aeneas-extracted Rust decision functions directly across three production crates:
- `sandproof_controller_service` (`decide_lifecycle_capacity_slots`, `available_resource`,
  `unload_completed_locally`)
- `sandproof_center_service` (`decide_create_observation_readiness`,
  `decide_create_observation_finalize`, `decide_query_projection_running`,
  `decide_wait_running_step`, `decide_reconcile_target`,
  `decide_reconcile_unload_observation`, `decide_reconcile_terminal_observation`,
  `decide_reconcile_terminal_confirm`, `decide_wait_terminal_present`,
  `decide_wait_terminal_absent`)
- `sandproof_center_core` (`permits_followup_operation_slot`, `permits_resume_admission`,
  `resume_node_fits_free`, `valid_create_refusal_session`, `unload_outcome_lifetime_valid`,
  `permits_unload_record_clock_domain`, `decide_unload_observation`,
  `decide_resume_observation`, `decide_terminal_observation`, `sandbox_phase_of`)

All theorems are pure `L3:KernelProved` (`eff_L3 = L3:KernelProved`), zero `sorry`/`admit`/
`native_decide`, zero new axioms, zero handwritten capacity mirrors, and zero literal-`true`
fake cross-step gluing.
-/

namespace Proofs.Properties.CrossServiceLiveness

open Aeneas Aeneas.Std Result
open Proofs.Units.ControllerService.LifecycleInbox
open Proofs.Units.CenterService.LifecycleDispatch
open Proofs.Units.CenterCore.LifecycleState
open Proofs.Units.CenterCore.Transitions
open Proofs.Units.CenterCore.Leaf

private abbrev HostCapSlots :=
  Extracted.SandproofControllerService.controller.lifecycle_inbox.audit.LifecycleCapacitySlots
private abbrev hostDecideCapSlots :=
  Extracted.SandproofControllerService.controller.lifecycle_inbox.audit.decide_lifecycle_capacity_slots
private abbrev hostAvailableResource :=
  Extracted.SandproofControllerService.application.coordinator.internal_health.available_resource
private abbrev hostUnloadCompleted :=
  Extracted.SandproofControllerService.controller.lifecycle_inbox.pending.unload_completed_locally
private abbrev HostPhase :=
  Extracted.SandproofControllerService.sandbox_controller_core.model.Phase

private abbrev CenterNodeSnap :=
  Extracted.SandproofCenterCore.lifecycle.resume.ResumeNodeSnapshot
private abbrev CenterResources :=
  Extracted.SandproofCenterCore.sandproof_protocol.internal.lifecycle.Resources
private abbrev centerResumeFits :=
  Extracted.SandproofCenterCore.lifecycle.resume.resume_node_fits_free
private abbrev centerFollowupSlot :=
  Extracted.SandproofCenterCore.lifecycle.permits_followup_operation_slot
private abbrev centerResumeAdmit :=
  Extracted.SandproofCenterCore.lifecycle.resume.permits_resume_admission
private abbrev centerRefusalValid :=
  Extracted.SandproofCenterCore.lifecycle.validation.valid_create_refusal_session
private abbrev centerUnloadLtValid :=
  Extracted.SandproofCenterCore.lifecycle.unloaded.unload_outcome_lifetime_valid
private abbrev centerUnloadClock :=
  Extracted.SandproofCenterCore.lifecycle.unloaded.permits_unload_record_clock_domain
private abbrev centerDecideUnload :=
  Extracted.SandproofCenterCore.lifecycle.unloaded.decide_unload_observation
private abbrev centerDecideResume :=
  Extracted.SandproofCenterCore.lifecycle.resume.decide_resume_observation
private abbrev centerDecideTerminal :=
  Extracted.SandproofCenterCore.lifecycle.ready.decide_terminal_observation
private abbrev centerPhaseOf :=
  Extracted.SandproofCenterCore.lifecycle.sandbox_phase_of
private abbrev CenterOpRec :=
  Extracted.SandproofCenterCore.lifecycle.LifecycleOperationRecord
private abbrev CenterUnloadedFacts :=
  Extracted.SandproofCenterCore.sandproof_protocol.lifecycle.unload.UnloadedFacts
private abbrev CenterReadyFacts :=
  Extracted.SandproofCenterCore.sandproof_protocol.lifecycle.observation.CurrentReadyFacts
private abbrev CenterUnloadOutcome :=
  Extracted.SandproofCenterCore.sandproof_protocol.lifecycle.unload.UnloadOutcome
private abbrev CenterDecisionError :=
  Extracted.SandproofCenterCore.model.DecisionError
private abbrev CenterIncId :=
  sandproof_protocol.lifecycle.identity.IncarnationId
private abbrev CenterCapId :=
  sandproof_protocol.lifecycle.identity.CaptureId

private abbrev svcCreateReadiness :=
  Extracted.SandproofCenterService.lifecycle_policy.decide_create_observation_readiness
private abbrev svcCreateFinalize :=
  Extracted.SandproofCenterService.lifecycle_policy.decide_create_observation_finalize
private abbrev svcQueryRunning :=
  Extracted.SandproofCenterService.lifecycle_policy.decide_query_projection_running
private abbrev svcWaitRunning :=
  Extracted.SandproofCenterService.lifecycle_policy.decide_wait_running_step
private abbrev svcReconcileTarget :=
  Extracted.SandproofCenterService.lifecycle_policy.decide_reconcile_target
private abbrev svcReconcileUnload :=
  Extracted.SandproofCenterService.lifecycle_policy.decide_reconcile_unload_observation
private abbrev svcReconcileTermObs :=
  Extracted.SandproofCenterService.lifecycle_policy.decide_reconcile_terminal_observation
private abbrev svcReconcileTermConf :=
  Extracted.SandproofCenterService.lifecycle_policy.decide_reconcile_terminal_confirm
private abbrev svcWaitTermPresent :=
  Extracted.SandproofCenterService.lifecycle_policy.decide_wait_terminal_present
private abbrev svcWaitTermAbsent :=
  Extracted.SandproofCenterService.lifecycle_policy.decide_wait_terminal_absent
private abbrev SvcCreateReadinessKind :=
  Extracted.SandproofCenterService.lifecycle_policy.CreateReadinessKind
private abbrev SvcCreateReadinessDec :=
  Extracted.SandproofCenterService.lifecycle_policy.CreateObservationReadinessDecision
private abbrev SvcCreateFinalizeDec :=
  Extracted.SandproofCenterService.lifecycle_policy.CreateObservationFinalizeDecision
private abbrev SvcPhaseKind :=
  Extracted.SandproofCenterService.lifecycle_policy.LifecyclePhaseKind
private abbrev SvcReconcileOpKind :=
  Extracted.SandproofCenterService.lifecycle_policy.ReconcileOperationKind
private abbrev SvcReconcileTarget :=
  Extracted.SandproofCenterService.lifecycle_policy.ReconcileTarget
private abbrev SvcUnloadObsDec :=
  Extracted.SandproofCenterService.lifecycle_policy.UnloadObserveDecision
private abbrev SvcTermObsDec :=
  Extracted.SandproofCenterService.lifecycle_policy.TerminalObserveDecision
private abbrev SvcTermConfDec :=
  Extracted.SandproofCenterService.lifecycle_policy.TerminalConfirmDecision
private abbrev SvcSaveOutcome :=
  Extracted.SandproofCenterService.lifecycle_policy.AuthoritySaveOutcome

/-! ## 1. Capacity Round-Trip Consistency (`decide_lifecycle_capacity_slots` → `available_resource` → `resume_node_fits_free`) -/

/-- Host global resource limits, retained usage, and physical availability inputs used by
`internal_free_capacity` (`internal_health.rs`). -/
structure HostResourceBudgets where
  max_active_global : Std.U64
  used_instances : Std.U64
  max_vcpus_global : Std.U64
  used_cpu : Std.U64
  max_memory_bytes_global : Std.U64
  used_memory_bytes : Std.U64
  rootfs_budget_bytes : Std.U64
  used_disk_bytes : Std.U64
  host_cpu : Std.U64
  host_memory_bytes : Std.U64
  host_disk_bytes : Std.U64

/-- Project host-reported `LifecycleCapacitySlots` and hardware availability into the center's
`ResumeNodeSnapshot` by calling the **real extracted `available_resource`** from
`internal_health.rs` (zero handwritten Lean clamping mirror). -/
private def mirrorHostCapacity
    (node : CenterNodeSnap)
    (budgets : HostResourceBudgets)
    (slots : HostCapSlots) : Result CenterNodeSnap := do
  let free_instances ←
    hostAvailableResource budgets.max_active_global budgets.used_instances slots.create_slots
  let free_cpu ←
    hostAvailableResource budgets.max_vcpus_global budgets.used_cpu budgets.host_cpu
  let free_mem ←
    hostAvailableResource budgets.max_memory_bytes_global budgets.used_memory_bytes
      budgets.host_memory_bytes
  let free_disk ←
    hostAvailableResource budgets.rootfs_budget_bytes budgets.used_disk_bytes
      budgets.host_disk_bytes
  let free_exec ←
    hostAvailableResource budgets.max_active_global budgets.used_instances slots.execution_slots
  ok { node with
    free :=
      { instances := free_instances
        cpu := free_cpu
        memory_bytes := free_mem
        disk_bytes := free_disk }
    free_execution_slots := free_exec }

private lemma mirrorHostCapacity_eval
    (node : CenterNodeSnap) (budgets : HostResourceBudgets) (slots : HostCapSlots) :
    ∃ mirrored : CenterNodeSnap,
      mirrorHostCapacity node budgets slots = ok mirrored ∧
      mirrored.free.instances.val =
        min (budgets.max_active_global.val - budgets.used_instances.val) slots.create_slots.val ∧
      mirrored.free.cpu.val =
        min (budgets.max_vcpus_global.val - budgets.used_cpu.val) budgets.host_cpu.val ∧
      mirrored.free.memory_bytes.val =
        min (budgets.max_memory_bytes_global.val - budgets.used_memory_bytes.val)
          budgets.host_memory_bytes.val ∧
      mirrored.free.disk_bytes.val =
        min (budgets.rootfs_budget_bytes.val - budgets.used_disk_bytes.val)
          budgets.host_disk_bytes.val ∧
      mirrored.free_execution_slots.val =
        min (budgets.max_active_global.val - budgets.used_instances.val)
          slots.execution_slots.val := by
  rcases (available_resource_exact_ok budgets.max_active_global budgets.used_instances
    slots.create_slots).1 with ⟨fi, hfi, hfiVal⟩
  rcases (available_resource_exact_ok budgets.max_vcpus_global budgets.used_cpu
    budgets.host_cpu).1 with ⟨fc, hfc, hfcVal⟩
  rcases (available_resource_exact_ok budgets.max_memory_bytes_global budgets.used_memory_bytes
    budgets.host_memory_bytes).1 with ⟨fm, hfm, hfmVal⟩
  rcases (available_resource_exact_ok budgets.rootfs_budget_bytes budgets.used_disk_bytes
    budgets.host_disk_bytes).1 with ⟨fd, hfd, hfdVal⟩
  rcases (available_resource_exact_ok budgets.max_active_global budgets.used_instances
    slots.execution_slots).1 with ⟨fe, hfe, hfeVal⟩
  let mirrored : CenterNodeSnap :=
    { node with
      free :=
        { instances := fi
          cpu := fc
          memory_bytes := fm
          disk_bytes := fd }
      free_execution_slots := fe }
  refine ⟨mirrored, ?_, hfiVal, hfcVal, hfmVal, hfdVal, hfeVal⟩
  dsimp only [mirrorHostCapacity, hostAvailableResource]
  rw [hfi, bind_tc_ok, hfc, bind_tc_ok, hfm, bind_tc_ok, hfd, bind_tc_ok, hfe, bind_tc_ok]

/-- **Full-lane paused host**: when `unused_lanes = 0`, `physical ≥ 1`, and
`pending_unmapped_exec = 0`, host `decide_lifecycle_capacity_slots` advertises
`create_slots = 0` (blocking new `Create`) and `execution_slots = physical`, and piping that
output through the real extracted `available_resource` into center `resume_node_fits_free`
always permits `Resume` whenever clamped instances, CPU, and memory fit. -/
@[qedup.property id := "cross_service_capacity_full_lane_paused",
  uses := [
    "unit:controller_service::lifecycle_inbox#decide_lifecycle_capacity_slots_exact",
    "unit:controller_service::lifecycle_inbox#available_resource_exact",
    "unit:center_core::lifecycle_state#resume_node_fits_free_exact"
  ],
  stack := "pure_lean"]
def CrossServiceCapacityFullLanePaused : Prop :=
  ∀ (physical unused_lanes pending_unmapped_exec : Std.U64)
    (node : CenterNodeSnap) (budgets : HostResourceBudgets) (required : CenterResources),
    unused_lanes.val = 0 →
    pending_unmapped_exec.val = 0 →
    1 ≤ physical.val →
    required.instances.val ≤
      min (budgets.max_active_global.val - budgets.used_instances.val) physical.val →
    required.cpu.val ≤
      min (budgets.max_vcpus_global.val - budgets.used_cpu.val) budgets.host_cpu.val →
    required.memory_bytes.val ≤
      min (budgets.max_memory_bytes_global.val - budgets.used_memory_bytes.val)
        budgets.host_memory_bytes.val →
    ∃ (out : HostCapSlots) (mirrored : CenterNodeSnap),
      hostDecideCapSlots physical unused_lanes pending_unmapped_exec = ok out ∧
      out.create_slots.val = 0 ∧
      out.execution_slots = physical ∧
      mirrorHostCapacity node budgets out = ok mirrored ∧
      mirrored.free.instances.val = 0 ∧
      centerResumeFits (some mirrored) required = ok true

@[qedup.proof of := CrossServiceCapacityFullLanePaused]
theorem cross_service_capacity_full_lane_paused_ok :
    CrossServiceCapacityFullLanePaused := by
  intro physical unused_lanes pending_unmapped_exec node budgets required
    hUnused hPending hPhys hInst hCpu hMem
  rcases decide_lifecycle_capacity_slots_exact_ok physical unused_lanes pending_unmapped_exec with
    ⟨out, hCap, hExec, hCreate, _, _⟩
  have hCreate0 : out.create_slots.val = 0 := by omega
  have hExecEq : out.execution_slots = physical := by
    apply UScalar.eq_of_val_eq
    omega
  rcases mirrorHostCapacity_eval node budgets out with
    ⟨mirrored, hMir, hMirInst, hMirCpu, hMirMem, _, hMirExec⟩
  have hMirInst0 : mirrored.free.instances.val = 0 := by omega
  refine ⟨out, mirrored, hCap, hCreate0, hExecEq, hMir, hMirInst0, ?_⟩
  exact (resume_node_fits_free_exact_ok (some mirrored) required).2.1 mirrored rfl
    hMirInst0
    (by omega)
    (by omega)
    (by omega)

/-- **Physically full host**: when `physical = 0`, `physical ≤ pending_unmapped_exec`, or global
active instances are saturated (`max_active_global ≤ used_instances`), piping host
`decide_lifecycle_capacity_slots` through the real extracted `available_resource` yields
`free_execution_slots = 0` and `free.instances = 0`, and center `resume_node_fits_free` strictly
rejects `Resume` whenever `required.instances > 0`. -/
@[qedup.property id := "cross_service_capacity_physically_full",
  uses := [
    "unit:controller_service::lifecycle_inbox#decide_lifecycle_capacity_slots_exact",
    "unit:controller_service::lifecycle_inbox#available_resource_exact",
    "unit:center_core::lifecycle_state#resume_node_fits_free_exact"
  ],
  stack := "pure_lean"]
def CrossServiceCapacityPhysicallyFull : Prop :=
  ∀ (physical unused_lanes pending_unmapped_exec : Std.U64)
    (node : CenterNodeSnap) (budgets : HostResourceBudgets) (required : CenterResources),
    (physical.val = 0 ∨ physical.val ≤ pending_unmapped_exec.val ∨
      budgets.max_active_global.val ≤ budgets.used_instances.val) →
    0 < required.instances.val →
    ∃ (out : HostCapSlots) (mirrored : CenterNodeSnap),
      hostDecideCapSlots physical unused_lanes pending_unmapped_exec = ok out ∧
      mirrorHostCapacity node budgets out = ok mirrored ∧
      mirrored.free_execution_slots.val = 0 ∧
      mirrored.free.instances.val = 0 ∧
      centerResumeFits (some mirrored) required = ok false

@[qedup.proof of := CrossServiceCapacityPhysicallyFull]
theorem cross_service_capacity_physically_full_ok :
    CrossServiceCapacityPhysicallyFull := by
  intro physical unused_lanes pending_unmapped_exec node budgets required hFull hPos
  rcases decide_lifecycle_capacity_slots_exact_ok physical unused_lanes pending_unmapped_exec with
    ⟨out, hCap, hExec, hCreate, _, _⟩
  rcases mirrorHostCapacity_eval node budgets out with
    ⟨mirrored, hMir, hMirInst, _, _, _, hMirExec⟩
  have hExec0 : mirrored.free_execution_slots.val = 0 := by omega
  have hCreate0 : mirrored.free.instances.val = 0 := by omega
  refine ⟨out, mirrored, hCap, hMir, hExec0, hCreate0, ?_⟩
  exact (resume_node_fits_free_exact_ok (some mirrored) required).2.2 mirrored rfl hExec0 hPos

/-- **General capacity round-trip equivalence**: directly pipes the output of host
`decide_lifecycle_capacity_slots` through the real extracted `available_resource` into center
`resume_node_fits_free` and proves the exact bidirectional condition — `Resume` fits iff
`required.instances ≤ min (max_active_global - used_instances) (physical - pending_unmapped_exec)`
and clamped CPU/memory fit (strictly independent of `unused_lanes`, while preserving
`free.instances ≤ free_execution_slots ≤ out.execution_slots ≤ physical`). -/
@[qedup.property id := "cross_service_capacity_round_trip_equiv",
  uses := [
    "unit:controller_service::lifecycle_inbox#decide_lifecycle_capacity_slots_exact",
    "unit:controller_service::lifecycle_inbox#available_resource_exact",
    "unit:center_core::lifecycle_state#resume_node_fits_free_exact"
  ],
  stack := "pure_lean"]
def CrossServiceCapacityRoundTripEquiv : Prop :=
  ∀ (physical unused_lanes pending_unmapped_exec : Std.U64)
    (node : CenterNodeSnap) (budgets : HostResourceBudgets) (required : CenterResources),
    ∃ (out : HostCapSlots) (mirrored : CenterNodeSnap),
      hostDecideCapSlots physical unused_lanes pending_unmapped_exec = ok out ∧
      mirrorHostCapacity node budgets out = ok mirrored ∧
      mirrored.free.instances.val ≤ mirrored.free_execution_slots.val ∧
      mirrored.free_execution_slots.val ≤ out.execution_slots.val ∧
      out.execution_slots.val ≤ physical.val ∧
      (centerResumeFits (some mirrored) required = ok true ↔
        (required.instances.val ≤
           min (budgets.max_active_global.val - budgets.used_instances.val)
             (physical.val - pending_unmapped_exec.val) ∧
         required.cpu.val ≤
           min (budgets.max_vcpus_global.val - budgets.used_cpu.val) budgets.host_cpu.val ∧
         required.memory_bytes.val ≤
           min (budgets.max_memory_bytes_global.val - budgets.used_memory_bytes.val)
             budgets.host_memory_bytes.val))

@[qedup.proof of := CrossServiceCapacityRoundTripEquiv]
theorem cross_service_capacity_round_trip_equiv_ok :
    CrossServiceCapacityRoundTripEquiv := by
  intro physical unused_lanes pending_unmapped_exec node budgets required
  rcases decide_lifecycle_capacity_slots_exact_ok physical unused_lanes pending_unmapped_exec with
    ⟨out, hCap, hExec, _, hLe1, hLe2⟩
  rcases mirrorHostCapacity_eval node budgets out with
    ⟨mirrored, hMir, hMirInst, hMirCpu, hMirMem, _, hMirExec⟩
  refine ⟨out, mirrored, hCap, hMir, by omega, by omega, hLe2, ?_⟩
  rw [(resume_node_fits_free_exact_ok (some mirrored) required).1]
  constructor
  · rintro ⟨n, hEq, hInst, hCpu, hMem⟩
    cases hEq
    exact ⟨by omega, by omega, by omega⟩
  · rintro ⟨hInst, hCpu, hMem⟩
    exact ⟨mirrored, rfl, by omega, by omega, by omega⟩

/-! ## 2. Observation Convergence (`Host → center_service → center_core`) -/

/-- Shared cross-service state for `Create` observation readiness, finalization, query
projection, wait-running, and refusal validation. -/
structure CrossServiceCreateState where
  before_ms : Std.U64
  after_ms : Std.U64
  end_at_ms : Std.U64
  deadline_ok : Bool
  matches_request : Bool
  matches_current : Bool
  readiness : SvcCreateReadinessKind
  checkpoint_required : Bool
  checkpoint_snapshot_present : Bool
  checkpoint_route_matches : Bool
  checkpoint_deadline_ok : Bool
  policy_healthy : Bool
  is_terminating : Bool
  post_deadline_ok : Bool
  refusal_operations_len : Std.Usize
  refusal_last_is_destroy : Bool
  refusal_any_running : Bool

private def createReadinessProceeds (d : SvcCreateReadinessDec) : Bool :=
  match d with
  | .ProceedToFinalize => true
  | _ => false

private def createRefusalAccepted (d : SvcCreateReadinessDec) : Bool :=
  match d with
  | .AcceptRefused => true
  | _ => false

private def createFinalizeAccepted (d : SvcCreateFinalizeDec) : Bool :=
  match d with
  | .AcceptObserved => true
  | _ => false

private def createObservedPhase
    (rDec : SvcCreateReadinessDec) (fDec : SvcCreateFinalizeDec) : SvcPhaseKind :=
  if createReadinessProceeds rDec && createFinalizeAccepted fDec then .Running else .Creating

private def createQueryIntentMatches
    (st : CrossServiceCreateState) (rDec : SvcCreateReadinessDec) : Bool :=
  st.matches_request && st.matches_current && createReadinessProceeds rDec

private def createWaitObserved
    (rDec : SvcCreateReadinessDec) (fDec : SvcCreateFinalizeDec) : Bool :=
  createReadinessProceeds rDec && createFinalizeAccepted fDec

private lemma svcCreateReadiness_total
    (before_ms after_ms : Std.U64)
    (deadline_ok matches_request matches_current : Bool)
    (readiness : SvcCreateReadinessKind) :
    ∃ d : SvcCreateReadinessDec,
      svcCreateReadiness before_ms after_ms deadline_ok matches_request matches_current
        readiness = ok d := by
  unfold svcCreateReadiness
    Extracted.SandproofCenterService.lifecycle_policy.decide_create_observation_readiness
  by_cases hLt : after_ms < before_ms
  · simp [hLt]
  · cases deadline_ok <;> cases matches_request <;> cases matches_current <;>
      cases readiness <;> simp [hLt]

private lemma svcCreateFinalize_total
    (checkpoint_required checkpoint_snapshot_present checkpoint_route_matches
     checkpoint_deadline_ok policy_healthy : Bool)
    (after_ms end_at_ms : Std.U64) :
    ∃ d : SvcCreateFinalizeDec,
      svcCreateFinalize checkpoint_required checkpoint_snapshot_present
        checkpoint_route_matches checkpoint_deadline_ok policy_healthy
        after_ms end_at_ms = ok d := by
  unfold svcCreateFinalize
    Extracted.SandproofCenterService.lifecycle_policy.decide_create_observation_finalize
  cases checkpoint_required
  · cases policy_healthy <;> by_cases hExp : after_ms >= end_at_ms <;> simp [hExp]
  · cases checkpoint_snapshot_present <;> cases checkpoint_route_matches <;>
      cases checkpoint_deadline_ok <;> cases policy_healthy <;>
      by_cases hExp : after_ms >= end_at_ms <;> simp [hExp]

/-- **`Create` observation convergence**: threads the actual output `rDec` of
`decide_create_observation_readiness` and `fDec` of `decide_create_observation_finalize`
through structural projections into `decide_query_projection_running`,
`decide_wait_running_step`, and `valid_create_refusal_session` (zero hardcoded literal-`true`
or dummy-constant gluing), proving exact bidirectional conditions for both `Observed` and
`Refused`. -/
@[qedup.property id := "cross_service_create_observation_convergence",
  uses := [
    "unit:center_service::lifecycle_dispatch#decide_create_observation_readiness_fail_closed",
    "unit:center_service::lifecycle_dispatch#decide_create_observation_finalize_iff",
    "unit:center_service::lifecycle_dispatch#decide_query_projection_running_iff",
    "unit:center_service::lifecycle_dispatch#decide_wait_running_step_iff",
    "unit:center_core::lifecycle_state#valid_create_refusal_session_exact"
  ],
  stack := "pure_lean"]
def CrossServiceCreateObservationConvergence : Prop :=
  ∀ (st : CrossServiceCreateState),
    ∃ (rDec : SvcCreateReadinessDec) (fDec : SvcCreateFinalizeDec),
      svcCreateReadiness st.before_ms st.after_ms st.deadline_ok st.matches_request
        st.matches_current st.readiness = ok rDec ∧
      svcCreateFinalize st.checkpoint_required st.checkpoint_snapshot_present
        st.checkpoint_route_matches st.checkpoint_deadline_ok st.policy_healthy
        st.after_ms st.end_at_ms = ok fDec ∧
      ((rDec = .ProceedToFinalize ↔
        (st.before_ms.val ≤ st.after_ms.val ∧ st.deadline_ok = true ∧
         st.matches_request = true ∧ st.matches_current = true ∧ st.readiness = .Observed)) ∧
       (fDec = .AcceptObserved ↔
        ((st.checkpoint_required = false ∨
           (st.checkpoint_snapshot_present = true ∧
            st.checkpoint_route_matches = true ∧
            st.checkpoint_deadline_ok = true)) ∧
         st.policy_healthy = true ∧
         st.after_ms.val < st.end_at_ms.val)) ∧
       (svcQueryRunning (createQueryIntentMatches st rDec) (createObservedPhase rDec fDec)
           st.after_ms st.end_at_ms = ok .ReturnRunning ↔
         (rDec = .ProceedToFinalize ∧ fDec = .AcceptObserved ∧
          st.after_ms.val < st.end_at_ms.val)) ∧
       (svcWaitRunning (createQueryIntentMatches st rDec) st.is_terminating
           (createWaitObserved rDec fDec) (createObservedPhase rDec fDec)
           (createFinalizeAccepted fDec) st.after_ms st.end_at_ms st.post_deadline_ok =
           ok .RunningReady ↔
         (rDec = .ProceedToFinalize ∧ fDec = .AcceptObserved ∧
          st.is_terminating = false ∧ st.after_ms.val < st.end_at_ms.val ∧
          st.post_deadline_ok = true))) ∧
      ((rDec = .AcceptRefused ↔
        (st.before_ms.val ≤ st.after_ms.val ∧ st.deadline_ok = true ∧
         st.matches_request = true ∧ st.matches_current = true ∧ st.readiness = .Refused)) ∧
       (centerRefusalValid (createRefusalAccepted rDec) st.refusal_operations_len
           st.refusal_last_is_destroy st.refusal_any_running = ok true ↔
         (rDec ≠ .AcceptRefused ∨
          (st.refusal_operations_len.val = 2 ∧
           st.refusal_last_is_destroy = true ∧
           st.refusal_any_running = false))))

@[qedup.proof of := CrossServiceCreateObservationConvergence]
theorem cross_service_create_observation_convergence_ok :
    CrossServiceCreateObservationConvergence := by
  intro st
  rcases svcCreateReadiness_total st.before_ms st.after_ms st.deadline_ok st.matches_request
    st.matches_current st.readiness with ⟨rDec, hR⟩
  rcases svcCreateFinalize_total st.checkpoint_required st.checkpoint_snapshot_present
    st.checkpoint_route_matches st.checkpoint_deadline_ok st.policy_healthy
    st.after_ms st.end_at_ms with ⟨fDec, hF⟩
  have hReadSpec := decide_create_observation_readiness_fail_closed_ok
    st.before_ms st.after_ms st.deadline_ok st.matches_request st.matches_current st.readiness
  have hObsR : rDec = .ProceedToFinalize ↔
      (st.before_ms.val ≤ st.after_ms.val ∧ st.deadline_ok = true ∧
       st.matches_request = true ∧ st.matches_current = true ∧ st.readiness = .Observed) := by
    simpa [hR] using hReadSpec.2.2.2.1
  have hRefR : rDec = .AcceptRefused ↔
      (st.before_ms.val ≤ st.after_ms.val ∧ st.deadline_ok = true ∧
       st.matches_request = true ∧ st.matches_current = true ∧ st.readiness = .Refused) := by
    simpa [hR] using hReadSpec.2.2.2.2.1
  have hFinIff : fDec = .AcceptObserved ↔
      ((st.checkpoint_required = false ∨
         (st.checkpoint_snapshot_present = true ∧
          st.checkpoint_route_matches = true ∧
          st.checkpoint_deadline_ok = true)) ∧
       st.policy_healthy = true ∧
       st.after_ms.val < st.end_at_ms.val) := by
    simpa [hF] using (decide_create_observation_finalize_iff_ok st.checkpoint_required
      st.checkpoint_snapshot_present st.checkpoint_route_matches st.checkpoint_deadline_ok
      st.policy_healthy st.after_ms st.end_at_ms).1
  have hQry : svcQueryRunning (createQueryIntentMatches st rDec) (createObservedPhase rDec fDec)
      st.after_ms st.end_at_ms = ok .ReturnRunning ↔
      (rDec = .ProceedToFinalize ∧ fDec = .AcceptObserved ∧
       st.after_ms.val < st.end_at_ms.val) := by
    rw [decide_query_projection_running_iff_ok]
    constructor
    · rintro ⟨hIntent, hPhase, hLt⟩
      have hProc : createReadinessProceeds rDec = true := by
        cases hIntent' : createReadinessProceeds rDec
        · simp [createQueryIntentMatches, hIntent'] at hIntent
        · rfl
      have hFin : createFinalizeAccepted fDec = true := by
        cases hFin' : createFinalizeAccepted fDec
        · simp [createObservedPhase, hProc, hFin'] at hPhase
        · rfl
      have hR' : rDec = .ProceedToFinalize := by
        cases rDec <;> simp [createReadinessProceeds] at hProc; rfl
      have hF' : fDec = .AcceptObserved := by
        cases fDec <;> simp [createFinalizeAccepted] at hFin; rfl
      exact ⟨hR', hF', hLt⟩
    · rintro ⟨hR', hF', hLt⟩
      have hGuards := hObsR.mp hR'
      refine ⟨?_, ?_, hLt⟩
      · simp [createQueryIntentMatches, createReadinessProceeds, hR', hGuards.2.2.1, hGuards.2.2.2.1]
      · simp [createObservedPhase, createReadinessProceeds, createFinalizeAccepted, hR', hF']
  have hWait : svcWaitRunning (createQueryIntentMatches st rDec) st.is_terminating
      (createWaitObserved rDec fDec) (createObservedPhase rDec fDec)
      (createFinalizeAccepted fDec) st.after_ms st.end_at_ms st.post_deadline_ok =
      ok .RunningReady ↔
      (rDec = .ProceedToFinalize ∧ fDec = .AcceptObserved ∧
       st.is_terminating = false ∧ st.after_ms.val < st.end_at_ms.val ∧
       st.post_deadline_ok = true) := by
    rw [(decide_wait_running_step_iff_ok _ _ _ _ _ _ _ _).1]
    constructor
    · rintro ⟨hIntent, hTerm, _, hPhase, hFin, hLt, hPost⟩
      have hProc : createReadinessProceeds rDec = true := by
        cases hIntent' : createReadinessProceeds rDec
        · simp [createQueryIntentMatches, hIntent'] at hIntent
        · rfl
      have hR' : rDec = .ProceedToFinalize := by
        cases rDec <;> simp [createReadinessProceeds] at hProc; rfl
      have hF' : fDec = .AcceptObserved := by
        cases fDec <;> simp [createFinalizeAccepted] at hFin; rfl
      exact ⟨hR', hF', hTerm, hLt, hPost⟩
    · rintro ⟨hR', hF', hTerm, hLt, hPost⟩
      have hGuards := hObsR.mp hR'
      refine ⟨?_, hTerm, ?_, ?_, ?_, hLt, hPost⟩
      · simp [createQueryIntentMatches, createReadinessProceeds, hR', hGuards.2.2.1, hGuards.2.2.2.1]
      · simp [createWaitObserved, createReadinessProceeds, createFinalizeAccepted, hR', hF']
      · simp [createObservedPhase, createReadinessProceeds, createFinalizeAccepted, hR', hF']
      · simp [createFinalizeAccepted, hF']
  have hRefValid : centerRefusalValid (createRefusalAccepted rDec) st.refusal_operations_len
      st.refusal_last_is_destroy st.refusal_any_running = ok true ↔
      (rDec ≠ .AcceptRefused ∨
       (st.refusal_operations_len.val = 2 ∧
        st.refusal_last_is_destroy = true ∧
        st.refusal_any_running = false)) := by
    rw [valid_create_refusal_session_exact_ok]
    have hEq : (createRefusalAccepted rDec = false) ↔ rDec ≠ .AcceptRefused := by
      cases rDec <;> simp [createRefusalAccepted]
    rw [hEq]
  exact ⟨rDec, fDec, hR, hF, ⟨hObsR, hFinIff, hQry, hWait⟩, ⟨hRefR, hRefValid⟩⟩

/-- Shared cross-service state for `Unload` convergence (`Unloaded` and `OriginalContinued`),
host scheduler quiescence, decoupled clock-domain checks, transition validation, and phase
projection. -/
structure CrossServiceUnloadState where
  terminal : Bool
  hphase : HostPhase
  has_current_vm : Bool
  has_net_slot : Bool
  has_durable_snapshot : Bool
  all_vms_reclaimed : Bool
  all_slots_reclaimed : Bool
  workflow_complete : Bool
  has_non_free_host_slot : Bool
  host_ok : Bool
  matches_request : Bool
  has_unloaded : Bool
  has_continued : Bool
  deadline_ok : Bool
  terminating : Bool
  is_pending : Bool
  has_saved : Bool
  saved_matches : Bool
  unloaded_facts : CenterUnloadedFacts
  continued_facts : CenterReadyFacts
  ps : Std.U64
  pe : Std.U64
  pm : Std.U64
  psd : Std.U64
  accepted_ms : Std.U64
  now_ms : Std.U64
  op : CenterOpRec
  src : CenterIncId
  cap : CenterCapId
  released : Bool

private def unloadServiceAccepted (d : SvcUnloadObsDec) : Bool :=
  match d with
  | .AcceptUnloaded => true
  | .AcceptContinued => true
  | _ => false

private def unloadServiceMatchesRequest
    (st : CrossServiceUnloadState) (d : SvcUnloadObsDec) : Bool :=
  st.matches_request && unloadServiceAccepted d

private def unloadOutcomeOfDecision
    (d : SvcUnloadObsDec)
    (unloaded_facts : CenterUnloadedFacts)
    (cont_facts : CenterReadyFacts) : CenterUnloadOutcome :=
  match d with
  | .AcceptUnloaded => .Unloaded unloaded_facts
  | .AcceptContinued => .OriginalContinued cont_facts
  | _ => .Pending

private def unloadClockValid
    (r : core.result.Result Unit CenterDecisionError) : Bool :=
  match r with
  | .Ok () => true
  | .Err _ => false

private lemma svcReconcileUnload_total
    (host_ok matches_request has_unloaded has_continued deadline_ok : Bool) :
    ∃ d : SvcUnloadObsDec,
      svcReconcileUnload host_ok matches_request has_unloaded has_continued deadline_ok = ok d := by
  unfold svcReconcileUnload
    Extracted.SandproofCenterService.lifecycle_policy.decide_reconcile_unload_observation
  cases host_ok <;> cases matches_request <;> cases has_unloaded <;>
    cases has_continued <;> cases deadline_ok <;> simp

/-- **`Unload` → `Unloaded` convergence & host quiescence**: ties host
`unload_completed_locally`, center-service `decide_reconcile_unload_observation` (piping its
actual output `svcDec` into `unloadOutcomeOfDecision` and `unloadServiceMatchesRequest`),
center-core `unload_outcome_lifetime_valid`, `permits_unload_record_clock_domain`,
`decide_unload_observation` (characterizing `RecordNew` ↔, idempotent `NoOp` replay,
conflicting `Conflict` replay, and stale rejection when `svcDec` did not accept), and
`sandbox_phase_of` (`SessionPhase.Unloaded`). -/
@[qedup.property id := "cross_service_unload_unloaded_convergence",
  uses := [
    "unit:controller_service::lifecycle_inbox#unload_completed_locally_iff",
    "unit:center_service::lifecycle_dispatch#decide_reconcile_unload_observation_iff",
    "unit:center_core::transitions#unload_outcome_lifetime_valid_exact",
    "unit:center_core::lifecycle_state#permits_unload_record_clock_domain_exact",
    "unit:center_core::transitions#decide_unload_observation_rejects_stale_or_terminating",
    "unit:center_core::transitions#decide_unload_observation_saved_idempotent_or_conflict",
    "unit:center_core::leaf#sandbox_phase_unload_variants"
  ],
  stack := "pure_lean"]
def CrossServiceUnloadUnloadedConvergence : Prop :=
  ∀ (st : CrossServiceUnloadState),
    (hostUnloadCompleted st.terminal st.hphase st.has_current_vm st.has_net_slot
        st.has_durable_snapshot st.all_vms_reclaimed st.all_slots_reclaimed
        st.workflow_complete st.has_non_free_host_slot = ok true ↔
      (st.terminal = false ∧ st.hphase = .Paused ∧ st.has_current_vm = false ∧
       st.has_net_slot = false ∧ st.has_durable_snapshot = true ∧
       st.all_vms_reclaimed = true ∧ st.all_slots_reclaimed = true ∧
       st.workflow_complete = true ∧ st.has_non_free_host_slot = false)) ∧
    (∃ svcDec : SvcUnloadObsDec,
      svcReconcileUnload st.host_ok st.matches_request st.has_unloaded st.has_continued
        st.deadline_ok = ok svcDec ∧
      (svcDec = .AcceptUnloaded ↔
        (st.host_ok = true ∧ st.matches_request = true ∧ st.has_unloaded = true ∧
         st.has_continued = false ∧ st.deadline_ok = true)) ∧
      (let outcome := unloadOutcomeOfDecision svcDec st.unloaded_facts st.continued_facts
       (svcDec ≠ .AcceptUnloaded → svcDec ≠ .AcceptContinued →
         centerUnloadLtValid outcome st.ps st.pe st.pm st.psd st.accepted_ms st.now_ms =
           ok false ∧
         centerUnloadClock outcome st.ps st.pe st.pm st.psd st.accepted_ms st.now_ms =
           ok (.Err .Stale) ∧
         centerDecideUnload (unloadServiceMatchesRequest st svcDec) st.terminating
           st.is_pending st.has_saved st.saved_matches false st.accepted_ms st.pe st.now_ms =
           ok (.Err .Stale)) ∧
       (svcDec = .AcceptUnloaded →
        st.unloaded_facts.started_at_ms = st.ps →
        st.unloaded_facts.end_at_ms = st.pe →
        st.unloaded_facts.max_end_at_ms = st.pm →
        st.unloaded_facts.startup_deadline_ms = st.psd →
        st.accepted_ms.val ≤ st.now_ms.val →
        st.now_ms.val < st.pe.val →
        ∃ (ltValid : Bool) (clockRes : core.result.Result Unit CenterDecisionError),
          centerUnloadLtValid outcome st.ps st.pe st.pm st.psd st.accepted_ms st.now_ms =
            ok ltValid ∧
          centerUnloadClock outcome st.ps st.pe st.pm st.psd st.accepted_ms st.now_ms =
            ok clockRes ∧
          ltValid = true ∧
          clockRes = .Ok () ∧
          (st.terminating = false →
            (centerDecideUnload (unloadServiceMatchesRequest st svcDec) st.terminating
                st.is_pending st.has_saved st.saved_matches
                (ltValid && unloadClockValid clockRes) st.accepted_ms st.pe st.now_ms =
                ok (.Ok .RecordNew) ↔
              (st.is_pending = false ∧ st.has_saved = false)) ∧
            (st.is_pending = false → st.has_saved = true →
              (st.saved_matches = true →
                centerDecideUnload (unloadServiceMatchesRequest st svcDec) st.terminating
                  st.is_pending st.has_saved st.saved_matches
                  (ltValid && unloadClockValid clockRes) st.accepted_ms st.pe st.now_ms =
                  ok (.Ok .NoOp)) ∧
              (st.saved_matches = false →
                centerDecideUnload (unloadServiceMatchesRequest st svcDec) st.terminating
                  st.is_pending st.has_saved st.saved_matches
                  (ltValid && unloadClockValid clockRes) st.accepted_ms st.pe st.now_ms =
                  ok (.Err .Conflict)))) ∧
          (st.op.resume_state_lost = false →
           st.op.intent.request.operation =
             Extracted.SandproofCenterCore.sandproof_protocol.lifecycle.request.LifecycleOperation.Unload
               st.src st.cap →
           st.op.running = none →
           ∀ req, st.op.unloaded = some ⟨req, outcome⟩ →
             centerPhaseOf (some st.op) st.released =
               ok Extracted.SandproofCenterCore.lifecycle.SessionPhase.Unloaded))))

@[qedup.proof of := CrossServiceUnloadUnloadedConvergence]
theorem cross_service_unload_unloaded_convergence_ok :
    CrossServiceUnloadUnloadedConvergence := by
  intro st
  refine ⟨unload_completed_locally_iff_ok st.terminal st.hphase st.has_current_vm st.has_net_slot
      st.has_durable_snapshot st.all_vms_reclaimed st.all_slots_reclaimed st.workflow_complete
      st.has_non_free_host_slot, ?_⟩
  rcases svcReconcileUnload_total st.host_ok st.matches_request st.has_unloaded st.has_continued
    st.deadline_ok with ⟨svcDec, hSvc⟩
  have hAccUnl : svcDec = .AcceptUnloaded ↔
      (st.host_ok = true ∧ st.matches_request = true ∧ st.has_unloaded = true ∧
       st.has_continued = false ∧ st.deadline_ok = true) := by
    simpa [hSvc] using (decide_reconcile_unload_observation_iff_ok st.host_ok st.matches_request
      st.has_unloaded st.has_continued st.deadline_ok).2.1
  refine ⟨svcDec, hSvc, hAccUnl, ?_, ?_⟩
  · intro hNotUnl hNotCont
    have hOutPend : unloadOutcomeOfDecision svcDec st.unloaded_facts st.continued_facts =
        .Pending := by
      cases svcDec <;> simp [unloadOutcomeOfDecision] at hNotUnl hNotCont ⊢
    have hMatchFalse : unloadServiceMatchesRequest st svcDec = false := by
      cases svcDec <;> simp [unloadServiceMatchesRequest, unloadServiceAccepted] at hNotUnl hNotCont ⊢
    rw [hOutPend, hMatchFalse]
    refine ⟨(unload_outcome_lifetime_valid_exact_ok st.ps st.pe st.pm st.psd st.accepted_ms
        st.now_ms).1,
      (permits_unload_record_clock_domain_exact_ok st.ps st.pe st.pm st.psd st.accepted_ms
        st.now_ms).1,
      decide_unload_observation_rejects_stale_or_terminating_ok false st.terminating st.is_pending
        st.has_saved st.saved_matches false st.accepted_ms st.pe st.now_ms (Or.inl rfl)⟩
  · intro hUnl hS hE hM hD hAcc hEnd
    have hGuards := hAccUnl.mp hUnl
    have hMatchTrue : unloadServiceMatchesRequest st svcDec = true := by
      simp [unloadServiceMatchesRequest, unloadServiceAccepted, hUnl, hGuards.2.1]
    have hOutUnl : unloadOutcomeOfDecision svcDec st.unloaded_facts st.continued_facts =
        .Unloaded st.unloaded_facts := by
      simp [unloadOutcomeOfDecision, hUnl]
    have hLt := ((unload_outcome_lifetime_valid_exact_ok st.ps st.pe st.pm st.psd st.accepted_ms
      st.now_ms).2.1 st.unloaded_facts).mpr ⟨hS, hE, hM, hD⟩
    have hClk := ((permits_unload_record_clock_domain_exact_ok st.ps st.pe st.pm st.psd
      st.accepted_ms st.now_ms).2.1 st.unloaded_facts).mpr ⟨hS, hE, hM, hD, hAcc, hEnd⟩
    refine ⟨true, .Ok (), by rw [hOutUnl]; exact hLt, by rw [hOutUnl]; exact hClk, rfl, rfl,
      ?_, ?_⟩
    · intro hNotTerm
      rw [hMatchTrue, hNotTerm]
      have hValidTrue : (true && unloadClockValid (.Ok ())) = true := rfl
      rw [hValidTrue]
      have hDec := decide_unload_observation_saved_idempotent_or_conflict_ok st.is_pending
        st.has_saved st.saved_matches true st.accepted_ms st.pe st.now_ms
      refine ⟨?_, ?_⟩
      · constructor
        · intro hRec
          have hG := hDec.2.2.2.2.mp hRec
          exact ⟨hG.1, hG.2.1⟩
        · rintro ⟨hPend, hSaved⟩
          exact hDec.2.2.2.2.mpr ⟨hPend, hSaved, rfl, hAcc, hEnd⟩
      · intro hPend hSaved
        rw [hPend, hSaved] at hDec ⊢
        exact ⟨fun hSm => hDec.2.1 hSm, fun hSm => hDec.2.2.1 hSm⟩
    · intro hNotLost hOp hNoRun req hRec
      rw [hOutUnl] at hRec
      exact (sandbox_phase_unload_variants_ok st.op st.src st.cap st.released hNotLost hOp
        hNoRun).1 req st.unloaded_facts hRec

/-- **`Unload` → `OriginalContinued` convergence**: shares `CrossServiceUnloadState` and pipes
the actual `svcReconcileUnload` output `svcDec` into `unloadOutcomeOfDecision` and
`unloadServiceMatchesRequest`, tying decoupled host/center clock-domain checks
(`permits_unload_record_clock_domain`), `decide_unload_observation` (`RecordNew` ↔, idempotent
`NoOp` replay, and `Conflict` replay rejection), and `sandbox_phase_of`
(`SessionPhase.Running`). -/
@[qedup.property id := "cross_service_unload_continued_convergence",
  uses := [
    "unit:center_service::lifecycle_dispatch#decide_reconcile_unload_observation_iff",
    "unit:center_core::transitions#unload_outcome_lifetime_valid_exact",
    "unit:center_core::lifecycle_state#permits_unload_record_clock_domain_exact",
    "unit:center_core::transitions#decide_unload_observation_saved_idempotent_or_conflict",
    "unit:center_core::leaf#sandbox_phase_unload_variants"
  ],
  stack := "pure_lean"]
def CrossServiceUnloadContinuedConvergence : Prop :=
  ∀ (st : CrossServiceUnloadState),
    ∃ svcDec : SvcUnloadObsDec,
      svcReconcileUnload st.host_ok st.matches_request st.has_unloaded st.has_continued
        st.deadline_ok = ok svcDec ∧
      (svcDec = .AcceptContinued ↔
        (st.host_ok = true ∧ st.matches_request = true ∧
         st.has_continued = true ∧ st.deadline_ok = true)) ∧
      (let outcome := unloadOutcomeOfDecision svcDec st.unloaded_facts st.continued_facts
       svcDec = .AcceptContinued →
       st.continued_facts.started_at_ms = st.ps →
       st.continued_facts.end_at_ms = st.pe →
       st.continued_facts.max_end_at_ms = st.pm →
       st.continued_facts.startup_deadline_ms = st.psd →
       st.ps.val ≤ st.continued_facts.observed_at_ms.val →
       st.continued_facts.observed_at_ms.val < st.pe.val →
       st.accepted_ms.val ≤ st.now_ms.val →
       st.now_ms.val < st.pe.val →
       ∃ (ltValid : Bool) (clockRes : core.result.Result Unit CenterDecisionError),
         centerUnloadLtValid outcome st.ps st.pe st.pm st.psd st.accepted_ms st.now_ms =
           ok ltValid ∧
         centerUnloadClock outcome st.ps st.pe st.pm st.psd st.accepted_ms st.now_ms =
           ok clockRes ∧
         ltValid = true ∧
         clockRes = .Ok () ∧
         (st.terminating = false →
           (centerDecideUnload (unloadServiceMatchesRequest st svcDec) st.terminating
               st.is_pending st.has_saved st.saved_matches
               (ltValid && unloadClockValid clockRes) st.accepted_ms st.pe st.now_ms =
               ok (.Ok .RecordNew) ↔
             (st.is_pending = false ∧ st.has_saved = false)) ∧
           (st.is_pending = false → st.has_saved = true →
             (st.saved_matches = true →
               centerDecideUnload (unloadServiceMatchesRequest st svcDec) st.terminating
                 st.is_pending st.has_saved st.saved_matches
                 (ltValid && unloadClockValid clockRes) st.accepted_ms st.pe st.now_ms =
                 ok (.Ok .NoOp)) ∧
             (st.saved_matches = false →
               centerDecideUnload (unloadServiceMatchesRequest st svcDec) st.terminating
                 st.is_pending st.has_saved st.saved_matches
                 (ltValid && unloadClockValid clockRes) st.accepted_ms st.pe st.now_ms =
                 ok (.Err .Conflict)))) ∧
         (st.op.resume_state_lost = false →
          st.op.intent.request.operation =
            Extracted.SandproofCenterCore.sandproof_protocol.lifecycle.request.LifecycleOperation.Unload
              st.src st.cap →
          st.op.running = none →
          ∀ req, st.op.unloaded = some ⟨req, outcome⟩ →
            centerPhaseOf (some st.op) st.released =
              ok Extracted.SandproofCenterCore.lifecycle.SessionPhase.Running))

@[qedup.proof of := CrossServiceUnloadContinuedConvergence]
theorem cross_service_unload_continued_convergence_ok :
    CrossServiceUnloadContinuedConvergence := by
  intro st
  rcases svcReconcileUnload_total st.host_ok st.matches_request st.has_unloaded st.has_continued
    st.deadline_ok with ⟨svcDec, hSvc⟩
  have hAccCont : svcDec = .AcceptContinued ↔
      (st.host_ok = true ∧ st.matches_request = true ∧
       st.has_continued = true ∧ st.deadline_ok = true) := by
    simpa [hSvc] using (decide_reconcile_unload_observation_iff_ok st.host_ok st.matches_request
      st.has_unloaded st.has_continued st.deadline_ok).1
  refine ⟨svcDec, hSvc, hAccCont, ?_⟩
  dsimp only
  intro hCont hS hE hM hD hObsGe hObsLt hAcc hEnd
  have hGuards := hAccCont.mp hCont
  have hMatchTrue : unloadServiceMatchesRequest st svcDec = true := by
    simp [unloadServiceMatchesRequest, unloadServiceAccepted, hCont, hGuards.2.1]
  have hOutCont : unloadOutcomeOfDecision svcDec st.unloaded_facts st.continued_facts =
      .OriginalContinued st.continued_facts := by
    simp [unloadOutcomeOfDecision, hCont]
  have hLt := ((unload_outcome_lifetime_valid_exact_ok st.ps st.pe st.pm st.psd st.accepted_ms
    st.now_ms).2.2 st.continued_facts).mpr ⟨hS, hE, hM, hD, hObsGe, hObsLt⟩
  have hClk := ((permits_unload_record_clock_domain_exact_ok st.ps st.pe st.pm st.psd
    st.accepted_ms st.now_ms).2.2 st.continued_facts).mpr
    ⟨hS, hE, hM, hD, hObsGe, hObsLt, hAcc, hEnd⟩
  refine ⟨true, .Ok (), by rw [hOutCont]; exact hLt, by rw [hOutCont]; exact hClk, rfl, rfl,
    ?_, ?_⟩
  · intro hNotTerm
    rw [hMatchTrue, hNotTerm]
    have hValidTrue : (true && unloadClockValid (.Ok ())) = true := rfl
    rw [hValidTrue]
    have hDec := decide_unload_observation_saved_idempotent_or_conflict_ok st.is_pending
      st.has_saved st.saved_matches true st.accepted_ms st.pe st.now_ms
    refine ⟨?_, ?_⟩
    · constructor
      · intro hRec
        have hG := hDec.2.2.2.2.mp hRec
        exact ⟨hG.1, hG.2.1⟩
      · rintro ⟨hPend, hSaved⟩
        exact hDec.2.2.2.2.mpr ⟨hPend, hSaved, rfl, hAcc, hEnd⟩
    · intro hPend hSaved
      rw [hPend, hSaved] at hDec ⊢
      exact ⟨fun hSm => hDec.2.1 hSm, fun hSm => hDec.2.2.1 hSm⟩
  · intro hNotLost hOp hNoRun req hRec
    rw [hOutCont] at hRec
    exact (sandbox_phase_unload_variants_ok st.op st.src st.cap st.released hNotLost hOp
      hNoRun).2.1 req st.continued_facts hRec

/-- Shared cross-service state for `Resume` target routing, observation transition,
state-lost irreversibility, and `SessionPhase.StateLost` dominance. -/
structure CrossServiceResumeState where
  record_ok : Bool
  record_matches : Bool
  record_current : Bool
  reconcile_op : SvcReconcileOpKind
  is_resumed_exec : Bool
  terminating : Bool
  current_matches : Bool
  origin_matches : Bool
  is_state_lost : Bool
  lost_origin_ok : Bool
  current_resume_state_lost : Bool
  facts_match : Bool
  has_saved_running : Bool
  saved_lifetime_matches : Bool
  op : CenterOpRec
  released : Bool

private def resumeTargetRouted (t : SvcReconcileTarget) : Bool :=
  match t with
  | .Resume => true
  | _ => false

private def resumeCurrentMatches
    (st : CrossServiceResumeState) (t : SvcReconcileTarget) : Bool :=
  st.current_matches && resumeTargetRouted t

private def resumeOriginMatches
    (st : CrossServiceResumeState) (t : SvcReconcileTarget) : Bool :=
  st.origin_matches && resumeTargetRouted t

private lemma svcReconcileTarget_total
    (record_ok record_matches record_current : Bool)
    (op : SvcReconcileOpKind) (is_resumed_exec : Bool) :
    ∃ t : SvcReconcileTarget,
      svcReconcileTarget record_ok record_matches record_current op is_resumed_exec = ok t := by
  unfold svcReconcileTarget
    Extracted.SandproofCenterService.lifecycle_policy.decide_reconcile_target
  cases record_ok <;> cases record_matches <;> cases record_current <;>
    cases op <;> cases is_resumed_exec <;> simp

/-- **`Resume` observation convergence**: routes `st` through `decide_reconcile_target` to obtain
`target`, derives `resumeCurrentMatches`/`resumeOriginMatches` strictly from `target` (blocking
unresumed `Resume` or stale records with `Stale`), and characterizes `RecordRunning`,
`KeepExisting`, `MarkStateLost`, irreversible `Conflict`, and `SessionPhase.StateLost` dominance
with zero literal-`true` fake gluing. -/
@[qedup.property id := "cross_service_resume_observation_convergence",
  uses := [
    "unit:center_service::lifecycle_dispatch#decide_reconcile_target_routing",
    "unit:center_core::transitions#decide_resume_observation_lost_vs_observed",
    "unit:center_core::transitions#decide_resume_observation_state_lost_irreversible",
    "unit:center_core::leaf#sandbox_phase_state_lost_dominates"
  ],
  stack := "pure_lean"]
def CrossServiceResumeObservationConvergence : Prop :=
  ∀ (st : CrossServiceResumeState),
    ∃ target : SvcReconcileTarget,
      svcReconcileTarget st.record_ok st.record_matches st.record_current st.reconcile_op
        st.is_resumed_exec = ok target ∧
      (st.reconcile_op = .Resume → st.record_ok = true → st.record_matches = true →
       st.record_current = true →
       ((st.is_resumed_exec = true → target = .Resume) ∧
        (st.is_resumed_exec = false → target = .SkipNotCurrent))) ∧
      (target ≠ .Resume →
        centerDecideResume st.terminating (resumeCurrentMatches st target)
          (resumeOriginMatches st target) st.is_state_lost st.lost_origin_ok
          st.current_resume_state_lost st.facts_match st.has_saved_running
          st.saved_lifetime_matches = ok (.Err .Stale)) ∧
      (target = .Resume → st.terminating = false → st.current_matches = true →
       st.origin_matches = true →
       ((st.is_state_lost = false → st.current_resume_state_lost = false →
         st.facts_match = true → st.has_saved_running = false →
         centerDecideResume st.terminating (resumeCurrentMatches st target)
           (resumeOriginMatches st target) st.is_state_lost st.lost_origin_ok
           st.current_resume_state_lost st.facts_match st.has_saved_running
           st.saved_lifetime_matches = ok (.Ok .RecordRunning)) ∧
        (st.is_state_lost = false → st.current_resume_state_lost = false →
         st.facts_match = true → st.has_saved_running = true →
         st.saved_lifetime_matches = true →
         centerDecideResume st.terminating (resumeCurrentMatches st target)
           (resumeOriginMatches st target) st.is_state_lost st.lost_origin_ok
           st.current_resume_state_lost st.facts_match st.has_saved_running
           st.saved_lifetime_matches = ok (.Ok .KeepExisting)) ∧
        (st.is_state_lost = true → st.lost_origin_ok = true →
         centerDecideResume st.terminating (resumeCurrentMatches st target)
           (resumeOriginMatches st target) st.is_state_lost st.lost_origin_ok
           st.current_resume_state_lost st.facts_match st.has_saved_running
           st.saved_lifetime_matches = ok (.Ok .MarkStateLost)) ∧
        (st.is_state_lost = false → st.current_resume_state_lost = true →
         centerDecideResume st.terminating (resumeCurrentMatches st target)
           (resumeOriginMatches st target) st.is_state_lost st.lost_origin_ok
           st.current_resume_state_lost st.facts_match st.has_saved_running
           st.saved_lifetime_matches = ok (.Err .Conflict)))) ∧
      (st.op.resume_state_lost = true →
        centerPhaseOf (some st.op) st.released =
          ok Extracted.SandproofCenterCore.lifecycle.SessionPhase.StateLost)

@[qedup.proof of := CrossServiceResumeObservationConvergence]
theorem cross_service_resume_observation_convergence_ok :
    CrossServiceResumeObservationConvergence := by
  intro st
  rcases svcReconcileTarget_total st.record_ok st.record_matches st.record_current st.reconcile_op
    st.is_resumed_exec with ⟨target, hTgt⟩
  refine ⟨target, hTgt, ?_, ?_, ?_, ?_⟩
  · intro hOp hOk hMatch hCur
    rw [hOp] at hTgt
    have hRoute := (decide_reconcile_target_routing_ok st.record_ok st.record_matches
      st.record_current .Resume st.is_resumed_exec).2 hOk hMatch hCur
    dsimp only [svcReconcileTarget] at hTgt
    refine ⟨fun hRes => ?_, fun hNotRes => ?_⟩
    · have hEq := hRoute.2.2.2.1 hRes (Or.inr (Or.inr rfl))
      rw [hTgt, ok.injEq] at hEq
      exact hEq
    · rw [hNotRes] at hTgt hRoute
      have hEq := hRoute.2.2.1
      rw [hTgt, ok.injEq] at hEq
      exact hEq
  · intro hNotRes
    have hCurFalse : resumeCurrentMatches st target = false := by
      cases target <;> simp [resumeCurrentMatches, resumeTargetRouted] at hNotRes ⊢
    rw [hCurFalse]
    exact (decide_resume_observation_lost_vs_observed_ok st.terminating false
      (resumeOriginMatches st target) st.is_state_lost st.lost_origin_ok
      st.current_resume_state_lost st.facts_match st.has_saved_running
      st.saved_lifetime_matches).1 (Or.inr (Or.inl rfl))
  · intro hTgtRes hNotTerm hCurM hOrigM
    have hCurTrue : resumeCurrentMatches st target = true := by
      simp [resumeCurrentMatches, resumeTargetRouted, hTgtRes, hCurM]
    have hOrigTrue : resumeOriginMatches st target = true := by
      simp [resumeOriginMatches, resumeTargetRouted, hTgtRes, hOrigM]
    rw [hCurTrue, hOrigTrue, hNotTerm]
    have hObs := (decide_resume_observation_lost_vs_observed_ok false true true st.is_state_lost
      st.lost_origin_ok st.current_resume_state_lost st.facts_match st.has_saved_running
      st.saved_lifetime_matches).2 rfl rfl rfl
    refine ⟨?_, ?_, ?_, ?_⟩
    · intro hNotLost hNotCur hFacts hNoSaved
      exact hObs.2.2.2.2.2 hNotLost hNotCur hFacts hNoSaved
    · intro hNotLost hNotCur hFacts hSaved hLife
      exact hObs.2.2.2.2.1 hNotLost hNotCur hFacts hSaved hLife
    · intro hLost hLostOrig
      exact hObs.1 hLost hLostOrig
    · intro hNotLost hCurLost
      rw [hNotLost, hCurLost]
      exact decide_resume_observation_state_lost_irreversible_ok st.lost_origin_ok st.facts_match
        st.has_saved_running st.saved_lifetime_matches
  · intro hFlag
    exact sandbox_phase_state_lost_dominates_ok st.op st.released hFlag

/-- Shared cross-service state for `Terminal` reconciliation, authority persistence,
host confirmation, and present/absent waiters. -/
structure CrossServiceTerminalState where
  record_ok : Bool
  record_matches : Bool
  record_current : Bool
  reconcile_op : SvcReconcileOpKind
  is_resumed_exec : Bool
  host_ok : Bool
  matches_request : Bool
  is_cleaned : Bool
  is_pending : Bool
  retention_started : Bool
  acceptance_times_ok : Bool
  recorded_at_ms : Std.U64
  now_ms : Std.U64
  observe_saved : SvcSaveOutcome
  host_confirm_ok : Bool
  host_confirm_matches : Bool
  confirm_saved : SvcSaveOutcome
  has_current_op : Bool
  has_terminal : Bool
  wait_deadline_ok : Bool
  last_retired_present : Bool
  last_retired_cleaned : Bool
  last_retired_matches : Bool

private def targetIsTerminal (t : SvcReconcileTarget) : Bool :=
  match t with
  | .Terminal => true
  | _ => false

private def termObsPersisted (d : SvcTermObsDec) : Bool :=
  match d with
  | .PersistTerminal => true
  | _ => false

private def termMatchesRequest
    (st : CrossServiceTerminalState) (t : SvcReconcileTarget) : Bool :=
  st.matches_request && targetIsTerminal t

private def termConfirmObserveSaved
    (st : CrossServiceTerminalState) (d : SvcTermObsDec) : SvcSaveOutcome :=
  if termObsPersisted d then st.observe_saved else .FatalError

private def termConfirmedDone (d : SvcTermConfDec) : Bool :=
  match d with
  | .ConfirmedDone => true
  | _ => false

private lemma svcReconcileTermObs_total (host_ok matches_request is_cleaned : Bool) :
    ∃ d : SvcTermObsDec,
      svcReconcileTermObs host_ok matches_request is_cleaned = ok d := by
  unfold svcReconcileTermObs
    Extracted.SandproofCenterService.lifecycle_policy.decide_reconcile_terminal_observation
  cases host_ok <;> cases matches_request <;> cases is_cleaned <;> simp

private lemma svcReconcileTermConf_total
    (observe_saved : SvcSaveOutcome) (host_confirm_ok host_confirm_matches : Bool)
    (confirm_saved : SvcSaveOutcome) :
    ∃ d : SvcTermConfDec,
      svcReconcileTermConf observe_saved host_confirm_ok host_confirm_matches
        confirm_saved = ok d := by
  unfold svcReconcileTermConf
    Extracted.SandproofCenterService.lifecycle_policy.decide_reconcile_terminal_confirm
  cases observe_saved <;> cases host_confirm_ok <;> cases host_confirm_matches <;>
    cases confirm_saved <;> simp

/-- **`Terminal` observation convergence**: chains `decide_reconcile_target` →
`decide_reconcile_terminal_observation` → `decide_terminal_observation` (`RecordTerminal` /
`StartRetention` / `Stale`) → `decide_reconcile_terminal_confirm` (`ConfirmedDone`) →
`decide_wait_terminal_present` / `decide_wait_terminal_absent` (`CleanedReady`) by piping each
step's actual output directly into downstream inputs with zero literal-`true` fake gluing. -/
@[qedup.property id := "cross_service_terminal_observation_convergence",
  uses := [
    "unit:center_service::lifecycle_dispatch#decide_reconcile_target_routing",
    "unit:center_service::lifecycle_dispatch#decide_reconcile_terminal_observation_iff",
    "unit:center_service::lifecycle_dispatch#decide_reconcile_terminal_confirm_iff",
    "unit:center_service::lifecycle_dispatch#decide_wait_terminal_present_iff",
    "unit:center_service::lifecycle_dispatch#decide_wait_terminal_absent_iff",
    "unit:center_core::transitions#decide_terminal_observation_guards"
  ],
  stack := "pure_lean"]
def CrossServiceTerminalObservationConvergence : Prop :=
  ∀ (st : CrossServiceTerminalState),
    ∃ (target : SvcReconcileTarget) (obsDec : SvcTermObsDec) (confDec : SvcTermConfDec),
      svcReconcileTarget st.record_ok st.record_matches st.record_current st.reconcile_op
        st.is_resumed_exec = ok target ∧
      svcReconcileTermObs (st.host_ok && targetIsTerminal target)
        (termMatchesRequest st target) st.is_cleaned = ok obsDec ∧
      svcReconcileTermConf (termConfirmObserveSaved st obsDec) st.host_confirm_ok
        st.host_confirm_matches st.confirm_saved = ok confDec ∧
      (st.record_ok = true → st.record_matches = true → st.record_current = true →
       st.reconcile_op = .Destroy → target = .Terminal) ∧
      (obsDec = .PersistTerminal ↔
        (target = .Terminal ∧ st.host_ok = true ∧
         st.matches_request = true ∧ st.is_cleaned = true)) ∧
      ((target ≠ .Terminal ∨ st.matches_request = false) →
        centerDecideTerminal (termMatchesRequest st target) st.is_pending st.is_cleaned
          st.retention_started st.acceptance_times_ok st.recorded_at_ms st.now_ms =
          ok (.Err .Stale)) ∧
      (target = .Terminal → st.matches_request = true → st.is_pending = false →
       st.is_cleaned = false →
       centerDecideTerminal (termMatchesRequest st target) st.is_pending st.is_cleaned
         st.retention_started st.acceptance_times_ok st.recorded_at_ms st.now_ms =
         ok (.Ok .RecordTerminal)) ∧
      (target = .Terminal → st.matches_request = true → st.is_pending = false →
       st.is_cleaned = true → st.retention_started = false →
       st.acceptance_times_ok = true → st.recorded_at_ms.val ≤ st.now_ms.val →
       centerDecideTerminal (termMatchesRequest st target) st.is_pending st.is_cleaned
         st.retention_started st.acceptance_times_ok st.recorded_at_ms st.now_ms =
         ok (.Ok .StartRetention)) ∧
      (confDec = .ConfirmedDone ↔
        (obsDec = .PersistTerminal ∧ st.observe_saved = .Ok ∧ st.host_confirm_ok = true ∧
         st.host_confirm_matches = true ∧ st.confirm_saved = .Ok)) ∧
      (svcWaitTermPresent st.has_current_op (termMatchesRequest st target) st.has_terminal
         (st.is_cleaned && termObsPersisted obsDec)
         (st.host_confirm_matches && termConfirmedDone confDec) st.wait_deadline_ok =
         ok .CleanedReady ↔
        (target = .Terminal ∧ st.has_current_op = true ∧ st.matches_request = true ∧
         st.has_terminal = true ∧ obsDec = .PersistTerminal ∧ confDec = .ConfirmedDone ∧
         st.wait_deadline_ok = true)) ∧
      (svcWaitTermAbsent st.last_retired_present
         (st.last_retired_cleaned && termConfirmedDone confDec)
         (st.last_retired_matches && termConfirmedDone confDec) st.wait_deadline_ok =
         ok .CleanedReady ↔
        (st.wait_deadline_ok = true ∧ st.last_retired_present = true ∧
         st.last_retired_cleaned = true ∧ st.last_retired_matches = true ∧
         confDec = .ConfirmedDone))

@[qedup.proof of := CrossServiceTerminalObservationConvergence]
theorem cross_service_terminal_observation_convergence_ok :
    CrossServiceTerminalObservationConvergence := by
  intro st
  rcases svcReconcileTarget_total st.record_ok st.record_matches st.record_current st.reconcile_op
    st.is_resumed_exec with ⟨target, hTgt⟩
  rcases svcReconcileTermObs_total (st.host_ok && targetIsTerminal target)
    (termMatchesRequest st target) st.is_cleaned with ⟨obsDec, hObs⟩
  rcases svcReconcileTermConf_total (termConfirmObserveSaved st obsDec) st.host_confirm_ok
    st.host_confirm_matches st.confirm_saved with ⟨confDec, hConf⟩
  have hObsIff : obsDec = .PersistTerminal ↔
      (target = .Terminal ∧ st.host_ok = true ∧
       st.matches_request = true ∧ st.is_cleaned = true) := by
    have hSpec := decide_reconcile_terminal_observation_iff_ok
      (st.host_ok && targetIsTerminal target) (termMatchesRequest st target) st.is_cleaned
    dsimp only [svcReconcileTermObs] at hObs
    rw [hObs, ok.injEq] at hSpec
    rw [hSpec]
    constructor
    · rintro ⟨h1, h2, h3⟩
      have hT : target = .Terminal := by
        cases target <;> simp [targetIsTerminal] at h1; rfl
      have hH : st.host_ok = true := by
        cases hHost : st.host_ok <;> simp [hHost] at h1; rfl
      have hM : st.matches_request = true := by
        cases hMat : st.matches_request <;> simp [termMatchesRequest, hMat] at h2; rfl
      exact ⟨hT, hH, hM, h3⟩
    · rintro ⟨hT, hH, hM, h3⟩
      exact ⟨by simp [hH, targetIsTerminal, hT], by simp [termMatchesRequest, hM, targetIsTerminal, hT], h3⟩
  have hConfIff : confDec = .ConfirmedDone ↔
      (obsDec = .PersistTerminal ∧ st.observe_saved = .Ok ∧ st.host_confirm_ok = true ∧
       st.host_confirm_matches = true ∧ st.confirm_saved = .Ok) := by
    have hSpec := (decide_reconcile_terminal_confirm_iff_ok (termConfirmObserveSaved st obsDec)
      st.host_confirm_ok st.host_confirm_matches st.confirm_saved).1
    dsimp only [svcReconcileTermConf] at hConf
    rw [hConf, ok.injEq] at hSpec
    rw [hSpec]
    constructor
    · rintro ⟨hObsSaved, h1, h2, h3⟩
      have hObsP : obsDec = .PersistTerminal := by
        cases obsDec <;> simp [termConfirmObserveSaved, termObsPersisted] at hObsSaved
        rfl
      have hSavedOk : st.observe_saved = .Ok := by
        simpa [termConfirmObserveSaved, termObsPersisted, hObsP] using hObsSaved
      exact ⟨hObsP, hSavedOk, h1, h2, h3⟩
    · rintro ⟨hObsP, hSavedOk, h1, h2, h3⟩
      refine ⟨?_, h1, h2, h3⟩
      simpa [termConfirmObserveSaved, termObsPersisted, hObsP] using hSavedOk
  have hWaitP : svcWaitTermPresent st.has_current_op (termMatchesRequest st target) st.has_terminal
      (st.is_cleaned && termObsPersisted obsDec)
      (st.host_confirm_matches && termConfirmedDone confDec) st.wait_deadline_ok =
      ok .CleanedReady ↔
      (target = .Terminal ∧ st.has_current_op = true ∧ st.matches_request = true ∧
       st.has_terminal = true ∧ obsDec = .PersistTerminal ∧ confDec = .ConfirmedDone ∧
       st.wait_deadline_ok = true) := by
    rw [(decide_wait_terminal_present_iff_ok _ _ _ _ _ _).1]
    constructor
    · rintro ⟨hCurOp, hMatch, hTerm, hCln, hConfM, hDl⟩
      have hT : target = .Terminal := by
        cases target <;> simp [termMatchesRequest, targetIsTerminal] at hMatch; rfl
      have hM : st.matches_request = true := by
        cases hMat : st.matches_request <;> simp [termMatchesRequest, hMat] at hMatch; rfl
      have hObsP : obsDec = .PersistTerminal := by
        cases obsDec <;> simp [termObsPersisted] at hCln; rfl
      have hConfD : confDec = .ConfirmedDone := by
        cases confDec <;> simp [termConfirmedDone] at hConfM; rfl
      exact ⟨hT, hCurOp, hM, hTerm, hObsP, hConfD, hDl⟩
    · rintro ⟨hT, hCurOp, hM, hTerm, hObsP, hConfD, hDl⟩
      have hObsG := hObsIff.mp hObsP
      have hConfG := hConfIff.mp hConfD
      exact ⟨hCurOp, by simp [termMatchesRequest, targetIsTerminal, hT, hM], hTerm,
        by simp [hObsG.2.2.2, termObsPersisted, hObsP],
        by simp [hConfG.2.2.2.1, termConfirmedDone, hConfD], hDl⟩
  have hWaitA : svcWaitTermAbsent st.last_retired_present
      (st.last_retired_cleaned && termConfirmedDone confDec)
      (st.last_retired_matches && termConfirmedDone confDec) st.wait_deadline_ok =
      ok .CleanedReady ↔
      (st.wait_deadline_ok = true ∧ st.last_retired_present = true ∧
       st.last_retired_cleaned = true ∧ st.last_retired_matches = true ∧
       confDec = .ConfirmedDone) := by
    rw [(decide_wait_terminal_absent_iff_ok _ _ _ _).1]
    constructor
    · rintro ⟨hDl, hPres, hCln, hMat⟩
      have hConfD : confDec = .ConfirmedDone := by
        cases confDec <;> simp [termConfirmedDone] at hCln; rfl
      have hCln' : st.last_retired_cleaned = true := by
        simpa [termConfirmedDone, hConfD] using hCln
      have hMat' : st.last_retired_matches = true := by
        simpa [termConfirmedDone, hConfD] using hMat
      exact ⟨hDl, hPres, hCln', hMat', hConfD⟩
    · rintro ⟨hDl, hPres, hCln, hMat, hConfD⟩
      exact ⟨hDl, hPres, by simp [hCln, termConfirmedDone, hConfD],
        by simp [hMat, termConfirmedDone, hConfD]⟩
  refine ⟨target, obsDec, confDec, hTgt, hObs, hConf, ?_, hObsIff, ?_, ?_, ?_, hConfIff, hWaitP,
    hWaitA⟩
  · intro hOk hMatch hCur hOp
    rw [hOp] at hTgt
    dsimp only [svcReconcileTarget] at hTgt
    have hEq := ((decide_reconcile_target_routing_ok st.record_ok st.record_matches
      st.record_current .Destroy st.is_resumed_exec).2 hOk hMatch hCur).2.1
    rw [hTgt, ok.injEq] at hEq
    exact hEq
  · intro hBad
    have hMatchFalse : termMatchesRequest st target = false := by
      rcases hBad with hNotT | hNotM
      · cases target <;> simp [termMatchesRequest, targetIsTerminal] at hNotT ⊢
      · simp [termMatchesRequest, hNotM]
    rw [hMatchFalse]
    exact (decide_terminal_observation_guards_ok false st.is_pending st.is_cleaned
      st.retention_started st.acceptance_times_ok st.recorded_at_ms st.now_ms).1 rfl
  · intro hT hM hNotPend hNotCln
    have hMatchTrue : termMatchesRequest st target = true := by
      simp [termMatchesRequest, targetIsTerminal, hT, hM]
    rw [hMatchTrue]
    exact (decide_terminal_observation_guards_ok true st.is_pending st.is_cleaned
      st.retention_started st.acceptance_times_ok st.recorded_at_ms st.now_ms).2.2.2.2
      rfl hNotPend hNotCln
  · intro hT hM hNotPend hCln hNotRet hAcc hRecLe
    have hMatchTrue : termMatchesRequest st target = true := by
      simp [termMatchesRequest, targetIsTerminal, hT, hM]
    rw [hMatchTrue]
    exact (decide_terminal_observation_guards_ok true st.is_pending st.is_cleaned
      st.retention_started st.acceptance_times_ok st.recorded_at_ms st.now_ms).2.2.2.1
      rfl hNotPend hCln hNotRet hAcc hRecLe

/-! ## 3. Destroy Slot Always Reserved (`permits_followup_operation_slot` + `permits_resume_admission`) -/

private lemma followup_slot_eq_false_of_not_lt
    (op_count : Std.Usize) (ops : Std.U16)
    (hNot : ¬(op_count.val < ops.val - 1)) :
    centerFollowupSlot op_count ops false = ok false := by
  have hFalse : ¬(op_count.val <
      (core.num.Usize.saturating_sub (core.convert.num.FromUsizeU16.from ops) 1#usize).val) := by
    intro hLt
    have hTrue : centerFollowupSlot op_count ops false = ok true := by
      simp [centerFollowupSlot,
        Extracted.SandproofCenterCore.lifecycle.permits_followup_operation_slot,
        lift, bind_tc_ok]
      exact hLt
    have hSpec := (permits_followup_operation_slot_exact_ok op_count ops false).mp hTrue
    simp only [Bool.false_eq_true, ↓reduceIte] at hSpec
    exact hNot hSpec
  simp [centerFollowupSlot,
    Extracted.SandproofCenterCore.lifecycle.permits_followup_operation_slot,
    lift, bind_tc_ok]
  exact Nat.le_of_not_lt hFalse

/-- **Regular followup vs. `Resume` capacity equivalence**: directly equates the capacity gate
of `lifecycle.rs` (`permits_followup_operation_slot op_count operations_per_sandbox false`) with
the capacity gate of `lifecycle/resume.rs:312` (`permits_resume_admission` with
`ops_limit = operations_per_sandbox - 1`). -/
@[qedup.property id := "cross_service_followup_slot_resume_equiv",
  uses := [
    "unit:center_core::lifecycle_state#permits_followup_operation_slot_exact",
    "unit:center_core::transitions#permits_resume_admission_guards"
  ],
  stack := "pure_lean"]
def CrossServiceFollowupSlotResumeEquiv : Prop :=
  ∀ (op_count ops_limit : Std.Usize) (operations_per_sandbox : Std.U16)
    (sampled_at_ms end_at_ms max_end_at_ms now_ms : Std.U64),
    ops_limit.val = operations_per_sandbox.val - 1 →
    sampled_at_ms.val ≤ now_ms.val →
    now_ms.val < end_at_ms.val →
    now_ms.val < max_end_at_ms.val →
    (centerResumeAdmit .Unloaded false true sampled_at_ms end_at_ms max_end_at_ms now_ms true
        op_count ops_limit = ok (.Ok ()) ↔
      centerFollowupSlot op_count operations_per_sandbox false = ok true) ∧
    (centerResumeAdmit .Unloaded false true sampled_at_ms end_at_ms max_end_at_ms now_ms true
        op_count ops_limit = ok (.Err .Capacity) ↔
      centerFollowupSlot op_count operations_per_sandbox false = ok false)

@[qedup.proof of := CrossServiceFollowupSlotResumeEquiv]
theorem cross_service_followup_slot_resume_equiv_ok :
    CrossServiceFollowupSlotResumeEquiv := by
  intro op_count ops_limit operations_per_sandbox sampled_at_ms end_at_ms max_end_at_ms now_ms
    hLim hS hE hM
  have hSlot := permits_followup_operation_slot_exact_ok op_count operations_per_sandbox false
  have hAdm := permits_resume_admission_guards_ok .Unloaded false true true
    sampled_at_ms end_at_ms max_end_at_ms now_ms op_count ops_limit
  simp only [Bool.false_eq_true, ↓reduceIte] at hSlot
  constructor
  · change Extracted.SandproofCenterCore.lifecycle.resume.permits_resume_admission _ _ _ _ _ _ _ _ _ _ = _ ↔ _
    rw [hAdm.2.2.2.2, hSlot]
    constructor
    · rintro ⟨_, _, _, _, _, _, _, hLt⟩; omega
    · intro hLt; exact ⟨rfl, rfl, rfl, hS, hE, hM, rfl, by omega⟩
  · constructor
    · intro hCap
      by_cases hLt : op_count.val < operations_per_sandbox.val - 1
      · have hOk := hAdm.2.2.2.2.mpr ⟨rfl, rfl, rfl, hS, hE, hM, rfl, by omega⟩
        change Extracted.SandproofCenterCore.lifecycle.resume.permits_resume_admission _ _ _ _ _ _ _ _ _ _ = _ at hCap
        rw [hOk] at hCap
        simp at hCap
      · exact followup_slot_eq_false_of_not_lt op_count operations_per_sandbox hLt
    · intro hFalse
      have hNotLt : ¬(op_count.val < operations_per_sandbox.val - 1) := by
        intro hLt
        have hTrue := hSlot.mpr hLt
        change Extracted.SandproofCenterCore.lifecycle.permits_followup_operation_slot _ _ _ = _ at hFalse
        rw [hFalse] at hTrue
        simp at hTrue
      exact hAdm.2.2.2.1 ⟨rfl, rfl, rfl, hS, hE, hM, rfl, by omega⟩

/-- **Destroy slot always reserved at the regular-operation boundary**: for any
`operations_per_sandbox ≥ 1` (all valid configs enforce `≥ 3`), once a non-terminal sandbox hits
`op_count = operations_per_sandbox - 1`, regular followups (`Renew`/`Unload`) are rejected,
`Resume` is rejected with `DecisionError.Capacity`, and `Destroy` is strictly guaranteed admitted
without exceeding `operations_per_sandbox`. -/
@[qedup.property id := "cross_service_destroy_slot_reserved_at_boundary",
  uses := [
    "unit:center_core::lifecycle_state#permits_followup_operation_slot_exact",
    "unit:center_core::transitions#permits_resume_admission_guards"
  ],
  stack := "pure_lean"]
def CrossServiceDestroySlotReservedAtBoundary : Prop :=
  ∀ (op_count ops_limit : Std.Usize) (operations_per_sandbox : Std.U16)
    (sampled_at_ms end_at_ms max_end_at_ms now_ms : Std.U64),
    1 ≤ operations_per_sandbox.val →
    op_count.val = operations_per_sandbox.val - 1 →
    ops_limit.val = operations_per_sandbox.val - 1 →
    sampled_at_ms.val ≤ now_ms.val →
    now_ms.val < end_at_ms.val →
    now_ms.val < max_end_at_ms.val →
    centerFollowupSlot op_count operations_per_sandbox false = ok false ∧
    centerResumeAdmit .Unloaded false true sampled_at_ms end_at_ms max_end_at_ms now_ms true
      op_count ops_limit = ok (.Err .Capacity) ∧
    centerFollowupSlot op_count operations_per_sandbox true = ok true ∧
    op_count.val + 1 = operations_per_sandbox.val

@[qedup.proof of := CrossServiceDestroySlotReservedAtBoundary]
theorem cross_service_destroy_slot_reserved_at_boundary_ok :
    CrossServiceDestroySlotReservedAtBoundary := by
  intro op_count ops_limit operations_per_sandbox sampled_at_ms end_at_ms max_end_at_ms now_ms
    hPos hAt hLim hS hE hM
  have hDestroy : centerFollowupSlot op_count operations_per_sandbox true = ok true := by
    have hSlot := permits_followup_operation_slot_exact_ok op_count operations_per_sandbox true
    simp only [↓reduceIte] at hSlot
    exact hSlot.mpr (by omega)
  have hRegFalse : centerFollowupSlot op_count operations_per_sandbox false = ok false :=
    followup_slot_eq_false_of_not_lt op_count operations_per_sandbox (by omega)
  have hResCap := (permits_resume_admission_guards_ok .Unloaded false true true
    sampled_at_ms end_at_ms max_end_at_ms now_ms op_count ops_limit).2.2.2.1
    ⟨rfl, rfl, rfl, hS, hE, hM, rfl, by omega⟩
  exact ⟨hRegFalse, hResCap, hDestroy, by omega⟩

/-- Shared cross-service state at the regular-operation ceiling (`op_count = operations_per_sandbox - 1`)
combining slot admission with `CrossServiceTerminalState`. -/
structure CrossServiceDestroyBoundaryState where
  op_count : Std.Usize
  ops_limit : Std.Usize
  operations_per_sandbox : Std.U16
  sampled_at_ms : Std.U64
  end_at_ms : Std.U64
  max_end_at_ms : Std.U64
  term : CrossServiceTerminalState

/-- **Boundary `Destroy` converges to `Cleaned` + `ConfirmedDone`**: at the exact
regular-operation ceiling `op_count = operations_per_sandbox - 1`, even though `Renew`/`Unload`
and `Resume` are rejected with `Capacity`, `Destroy` is admitted via
`permits_followup_operation_slot`, and piping `destroyAdmitted` directly into the full
terminal pipeline (`decide_reconcile_target` → `decide_reconcile_terminal_observation` →
`decide_terminal_observation` → `decide_reconcile_terminal_confirm` →
`decide_wait_terminal_present`/`absent`) converges cleanly with zero literal-`true` gluing. -/
@[qedup.property id := "cross_service_destroy_boundary_converges",
  uses := [
    "unit:center_core::lifecycle_state#permits_followup_operation_slot_exact",
    "unit:center_core::transitions#permits_resume_admission_guards",
    "unit:center_service::lifecycle_dispatch#decide_reconcile_target_routing",
    "unit:center_service::lifecycle_dispatch#decide_reconcile_terminal_observation_iff",
    "unit:center_service::lifecycle_dispatch#decide_reconcile_terminal_confirm_iff",
    "unit:center_service::lifecycle_dispatch#decide_wait_terminal_present_iff",
    "unit:center_service::lifecycle_dispatch#decide_wait_terminal_absent_iff",
    "unit:center_core::transitions#decide_terminal_observation_guards"
  ],
  stack := "pure_lean"]
def CrossServiceDestroyBoundaryConverges : Prop :=
  ∀ (st : CrossServiceDestroyBoundaryState),
    1 ≤ st.operations_per_sandbox.val →
    st.op_count.val = st.operations_per_sandbox.val - 1 →
    st.ops_limit.val = st.operations_per_sandbox.val - 1 →
    st.sampled_at_ms.val ≤ st.term.now_ms.val →
    st.term.now_ms.val < st.end_at_ms.val →
    st.term.now_ms.val < st.max_end_at_ms.val →
    ∃ (destroyAdmitted : Bool) (target : SvcReconcileTarget)
      (obsDec : SvcTermObsDec) (confDec : SvcTermConfDec),
      centerFollowupSlot st.op_count st.operations_per_sandbox false = ok false ∧
      centerResumeAdmit .Unloaded false true st.sampled_at_ms st.end_at_ms st.max_end_at_ms
        st.term.now_ms true st.op_count st.ops_limit = ok (.Err .Capacity) ∧
      centerFollowupSlot st.op_count st.operations_per_sandbox true = ok destroyAdmitted ∧
      destroyAdmitted = true ∧
      let tSt : CrossServiceTerminalState :=
        { st.term with record_ok := st.term.record_ok && destroyAdmitted }
      svcReconcileTarget tSt.record_ok tSt.record_matches tSt.record_current tSt.reconcile_op
        tSt.is_resumed_exec = ok target ∧
      svcReconcileTermObs (tSt.host_ok && targetIsTerminal target)
        (termMatchesRequest tSt target) tSt.is_cleaned = ok obsDec ∧
      svcReconcileTermConf (termConfirmObserveSaved tSt obsDec) tSt.host_confirm_ok
        tSt.host_confirm_matches tSt.confirm_saved = ok confDec ∧
      (tSt.record_ok = true → tSt.record_matches = true → tSt.record_current = true →
       tSt.reconcile_op = .Destroy → target = .Terminal) ∧
      (obsDec = .PersistTerminal ↔
        (target = .Terminal ∧ tSt.host_ok = true ∧
         tSt.matches_request = true ∧ tSt.is_cleaned = true)) ∧
      (target = .Terminal → tSt.matches_request = true → tSt.is_pending = false →
       tSt.is_cleaned = false →
       centerDecideTerminal (termMatchesRequest tSt target) tSt.is_pending tSt.is_cleaned
         tSt.retention_started tSt.acceptance_times_ok tSt.recorded_at_ms tSt.now_ms =
         ok (.Ok .RecordTerminal)) ∧
      (target = .Terminal → tSt.matches_request = true → tSt.is_pending = false →
       tSt.is_cleaned = true → tSt.retention_started = false →
       tSt.acceptance_times_ok = true → tSt.recorded_at_ms.val ≤ tSt.now_ms.val →
       centerDecideTerminal (termMatchesRequest tSt target) tSt.is_pending tSt.is_cleaned
         tSt.retention_started tSt.acceptance_times_ok tSt.recorded_at_ms tSt.now_ms =
         ok (.Ok .StartRetention)) ∧
      (confDec = .ConfirmedDone ↔
        (obsDec = .PersistTerminal ∧ tSt.observe_saved = .Ok ∧ tSt.host_confirm_ok = true ∧
         tSt.host_confirm_matches = true ∧ tSt.confirm_saved = .Ok)) ∧
      (svcWaitTermPresent tSt.has_current_op (termMatchesRequest tSt target) tSt.has_terminal
         (tSt.is_cleaned && termObsPersisted obsDec)
         (tSt.host_confirm_matches && termConfirmedDone confDec) tSt.wait_deadline_ok =
         ok .CleanedReady ↔
        (target = .Terminal ∧ tSt.has_current_op = true ∧ tSt.matches_request = true ∧
         tSt.has_terminal = true ∧ obsDec = .PersistTerminal ∧ confDec = .ConfirmedDone ∧
         tSt.wait_deadline_ok = true)) ∧
      (svcWaitTermAbsent tSt.last_retired_present
         (tSt.last_retired_cleaned && termConfirmedDone confDec)
         (tSt.last_retired_matches && termConfirmedDone confDec) tSt.wait_deadline_ok =
         ok .CleanedReady ↔
        (tSt.wait_deadline_ok = true ∧ tSt.last_retired_present = true ∧
         tSt.last_retired_cleaned = true ∧ tSt.last_retired_matches = true ∧
         confDec = .ConfirmedDone))

@[qedup.proof of := CrossServiceDestroyBoundaryConverges]
theorem cross_service_destroy_boundary_converges_ok :
    CrossServiceDestroyBoundaryConverges := by
  intro st hPos hAt hLim hS hE hM
  rcases cross_service_destroy_slot_reserved_at_boundary_ok st.op_count st.ops_limit
    st.operations_per_sandbox st.sampled_at_ms st.end_at_ms st.max_end_at_ms st.term.now_ms
    hPos hAt hLim hS hE hM with
    ⟨hRegFalse, hResCap, hDestroy, _⟩
  let tSt : CrossServiceTerminalState :=
    { st.term with record_ok := st.term.record_ok && true }
  rcases cross_service_terminal_observation_convergence_ok tSt with
    ⟨target, obsDec, confDec, hTgt, hObs, hConf, hRoute, hObsIff, _, hRec, hRet, hConfIff,
     hWaitP, hWaitA⟩
  exact ⟨true, target, obsDec, confDec, hRegFalse, hResCap, hDestroy, rfl,
    hTgt, hObs, hConf, hRoute, hObsIff, hRec, hRet, hConfIff, hWaitP, hWaitA⟩

/-! ## 4. Combined Master Theorem (`CrossServiceLivenessMaster`) -/

/-- Combined PR-4 `Center ↔ Host` cross-service liveness & consistency master theorem uniting
capacity round-trip consistency (via real extracted `available_resource` +
`decide_lifecycle_capacity_slots`), `Create`/`Unload`/`Resume`/`Terminal` observation
convergence, host unload quiescence, and reserved `Destroy`-slot termination guarantees across
`sandproof_controller_service`, `sandproof_center_service`, and `sandproof_center_core`. -/
@[qedup.property id := "cross_service_liveness_master",
  uses := [
    "unit:controller_service::lifecycle_inbox#decide_lifecycle_capacity_slots_exact",
    "unit:controller_service::lifecycle_inbox#available_resource_exact",
    "unit:controller_service::lifecycle_inbox#unload_completed_locally_iff",
    "unit:center_service::lifecycle_dispatch#decide_create_observation_readiness_fail_closed",
    "unit:center_service::lifecycle_dispatch#decide_create_observation_finalize_iff",
    "unit:center_service::lifecycle_dispatch#decide_query_projection_running_iff",
    "unit:center_service::lifecycle_dispatch#decide_wait_running_step_iff",
    "unit:center_service::lifecycle_dispatch#decide_reconcile_target_routing",
    "unit:center_service::lifecycle_dispatch#decide_reconcile_unload_observation_iff",
    "unit:center_service::lifecycle_dispatch#decide_reconcile_terminal_observation_iff",
    "unit:center_service::lifecycle_dispatch#decide_reconcile_terminal_confirm_iff",
    "unit:center_service::lifecycle_dispatch#decide_wait_terminal_present_iff",
    "unit:center_service::lifecycle_dispatch#decide_wait_terminal_absent_iff",
    "unit:center_core::lifecycle_state#permits_followup_operation_slot_exact",
    "unit:center_core::lifecycle_state#resume_node_fits_free_exact",
    "unit:center_core::lifecycle_state#valid_create_refusal_session_exact",
    "unit:center_core::lifecycle_state#permits_unload_record_clock_domain_exact",
    "unit:center_core::transitions#unload_outcome_lifetime_valid_exact",
    "unit:center_core::transitions#decide_unload_observation_rejects_stale_or_terminating",
    "unit:center_core::transitions#decide_unload_observation_saved_idempotent_or_conflict",
    "unit:center_core::transitions#permits_resume_admission_guards",
    "unit:center_core::transitions#decide_resume_observation_lost_vs_observed",
    "unit:center_core::transitions#decide_resume_observation_state_lost_irreversible",
    "unit:center_core::transitions#decide_terminal_observation_guards",
    "unit:center_core::leaf#sandbox_phase_unload_variants",
    "unit:center_core::leaf#sandbox_phase_state_lost_dominates"
  ],
  stack := "pure_lean"]
def CrossServiceLivenessMaster : Prop :=
  CrossServiceCapacityFullLanePaused ∧
  CrossServiceCapacityPhysicallyFull ∧
  CrossServiceCapacityRoundTripEquiv ∧
  CrossServiceCreateObservationConvergence ∧
  CrossServiceUnloadUnloadedConvergence ∧
  CrossServiceUnloadContinuedConvergence ∧
  CrossServiceResumeObservationConvergence ∧
  CrossServiceTerminalObservationConvergence ∧
  CrossServiceFollowupSlotResumeEquiv ∧
  CrossServiceDestroySlotReservedAtBoundary ∧
  CrossServiceDestroyBoundaryConverges

@[qedup.proof of := CrossServiceLivenessMaster]
theorem cross_service_liveness_master_ok : CrossServiceLivenessMaster :=
  ⟨cross_service_capacity_full_lane_paused_ok,
   cross_service_capacity_physically_full_ok,
   cross_service_capacity_round_trip_equiv_ok,
   cross_service_create_observation_convergence_ok,
   cross_service_unload_unloaded_convergence_ok,
   cross_service_unload_continued_convergence_ok,
   cross_service_resume_observation_convergence_ok,
   cross_service_terminal_observation_convergence_ok,
   cross_service_followup_slot_resume_equiv_ok,
   cross_service_destroy_slot_reserved_at_boundary_ok,
   cross_service_destroy_boundary_converges_ok⟩

end Proofs.Properties.CrossServiceLiveness
