import Qedup
import Proofs.Units.ControllerService.LifecycleInbox.Proof.LifecycleInbox
import Proofs.Units.CenterService.LifecycleDispatch.Proof.LifecycleDispatch
import Proofs.Units.CenterCore.LifecycleState.Proof.LifecycleState
import Proofs.Units.CenterCore.Transitions.Proof.Transitions
import Proofs.Units.CenterCore.Leaf.Proof.Leaf

/-!
# V9 Cross-Service Liveness & Consistency (`Center ↔ Host`)

Composes real Aeneas-extracted Rust decision functions directly across three production crates:
- `sandproof_controller_service` (`decide_lifecycle_capacity_slots`, `unload_completed_locally`)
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
`native_decide`, zero new axioms, and zero new external boundaries.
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
private abbrev SvcSaveOutcome :=
  Extracted.SandproofCenterService.lifecycle_policy.AuthoritySaveOutcome

/-- Mirror a host-reported `LifecycleCapacitySlots` record into the center's
`ResumeNodeSnapshot` (`free.instances = create_slots`,
`free_execution_slots = execution_slots`). -/
private def mirrorHostCapacity (node : CenterNodeSnap) (slots : HostCapSlots) : CenterNodeSnap :=
  { node with
    free := { node.free with instances := slots.create_slots }
    free_execution_slots := slots.execution_slots }

/-! ## 1. Capacity Round-Trip Consistency (`decide_lifecycle_capacity_slots` → `resume_node_fits_free`) -/

/-- **Full-lane paused host**: when `unused_lanes = 0`, `physical ≥ 1`, and
`pending_unmapped_exec = 0`, host `decide_lifecycle_capacity_slots` advertises
`create_slots = 0` (blocking new `Create`) and `execution_slots = physical`, and piping that
output into center `resume_node_fits_free` always permits `Resume` whenever CPU/RAM/instances fit. -/
@[qedup.property id := "cross_service_capacity_full_lane_paused",
  uses := [
    "unit:controller_service::lifecycle_inbox#decide_lifecycle_capacity_slots_exact",
    "unit:center_core::lifecycle_state#resume_node_fits_free_exact"
  ],
  stack := "pure_lean"]
def CrossServiceCapacityFullLanePaused : Prop :=
  ∀ (physical unused_lanes pending_unmapped_exec : Std.U64)
    (node : CenterNodeSnap) (required : CenterResources),
    unused_lanes.val = 0 →
    pending_unmapped_exec.val = 0 →
    1 ≤ physical.val →
    required.instances.val ≤ physical.val →
    required.cpu.val ≤ node.free.cpu.val →
    required.memory_bytes.val ≤ node.free.memory_bytes.val →
    ∃ out : HostCapSlots,
      hostDecideCapSlots physical unused_lanes pending_unmapped_exec = ok out ∧
      out.create_slots.val = 0 ∧
      out.execution_slots = physical ∧
      centerResumeFits (some (mirrorHostCapacity node out)) required = ok true

@[qedup.proof of := CrossServiceCapacityFullLanePaused]
theorem cross_service_capacity_full_lane_paused_ok :
    CrossServiceCapacityFullLanePaused := by
  intro physical unused_lanes pending_unmapped_exec node required hUnused hPending hPhys hInst hCpu hMem
  rcases decide_lifecycle_capacity_slots_exact_ok physical unused_lanes pending_unmapped_exec with
    ⟨out, hCap, hExec, hCreate, _, _⟩
  have hCreate0 : out.create_slots.val = 0 := by omega
  have hExecEq : out.execution_slots = physical := by
    apply UScalar.eq_of_val_eq
    omega
  refine ⟨out, hCap, hCreate0, hExecEq, ?_⟩
  let mirrored := mirrorHostCapacity node out
  exact (resume_node_fits_free_exact_ok (some mirrored) required).2.1 mirrored rfl
    (by change out.create_slots.val = 0; exact hCreate0)
    (by change required.instances.val ≤ out.execution_slots.val; omega)
    (by change required.cpu.val ≤ node.free.cpu.val; exact hCpu)
    (by change required.memory_bytes.val ≤ node.free.memory_bytes.val; exact hMem)

/-- **Physically full host**: when `physical = 0` or `physical ≤ pending_unmapped_exec`, host
`decide_lifecycle_capacity_slots` advertises zero `execution_slots` and zero `create_slots`, and
piping that output into center `resume_node_fits_free` strictly rejects `Resume` whenever
`required.instances > 0`. -/
@[qedup.property id := "cross_service_capacity_physically_full",
  uses := [
    "unit:controller_service::lifecycle_inbox#decide_lifecycle_capacity_slots_exact",
    "unit:center_core::lifecycle_state#resume_node_fits_free_exact"
  ],
  stack := "pure_lean"]
def CrossServiceCapacityPhysicallyFull : Prop :=
  ∀ (physical unused_lanes pending_unmapped_exec : Std.U64)
    (node : CenterNodeSnap) (required : CenterResources),
    (physical.val = 0 ∨ physical.val ≤ pending_unmapped_exec.val) →
    0 < required.instances.val →
    ∃ out : HostCapSlots,
      hostDecideCapSlots physical unused_lanes pending_unmapped_exec = ok out ∧
      out.execution_slots.val = 0 ∧
      out.create_slots.val = 0 ∧
      centerResumeFits (some (mirrorHostCapacity node out)) required = ok false

@[qedup.proof of := CrossServiceCapacityPhysicallyFull]
theorem cross_service_capacity_physically_full_ok :
    CrossServiceCapacityPhysicallyFull := by
  intro physical unused_lanes pending_unmapped_exec node required hFull hPos
  rcases decide_lifecycle_capacity_slots_exact_ok physical unused_lanes pending_unmapped_exec with
    ⟨out, hCap, hExec, hCreate, _, _⟩
  have hExec0 : out.execution_slots.val = 0 := by omega
  have hCreate0 : out.create_slots.val = 0 := by omega
  refine ⟨out, hCap, hExec0, hCreate0, ?_⟩
  let mirrored := mirrorHostCapacity node out
  exact (resume_node_fits_free_exact_ok (some mirrored) required).2.2 mirrored rfl
    (by change out.execution_slots.val = 0; exact hExec0) hPos

/-- **General capacity round-trip equivalence**: directly pipes the output of host
`decide_lifecycle_capacity_slots` into center `resume_node_fits_free` and proves the exact
bidirectional condition — `Resume` fits iff `required.instances ≤ physical - pending_unmapped_exec`
and CPU/memory fit (strictly independent of `unused_lanes`, while preserving
`create_slots ≤ execution_slots ≤ physical`). -/
@[qedup.property id := "cross_service_capacity_round_trip_equiv",
  uses := [
    "unit:controller_service::lifecycle_inbox#decide_lifecycle_capacity_slots_exact",
    "unit:center_core::lifecycle_state#resume_node_fits_free_exact"
  ],
  stack := "pure_lean"]
def CrossServiceCapacityRoundTripEquiv : Prop :=
  ∀ (physical unused_lanes pending_unmapped_exec : Std.U64)
    (node : CenterNodeSnap) (required : CenterResources),
    ∃ out : HostCapSlots,
      hostDecideCapSlots physical unused_lanes pending_unmapped_exec = ok out ∧
      out.create_slots.val ≤ out.execution_slots.val ∧
      out.execution_slots.val ≤ physical.val ∧
      (centerResumeFits (some (mirrorHostCapacity node out)) required = ok true ↔
        (required.instances.val ≤ physical.val - pending_unmapped_exec.val ∧
         required.cpu.val ≤ node.free.cpu.val ∧
         required.memory_bytes.val ≤ node.free.memory_bytes.val))

@[qedup.proof of := CrossServiceCapacityRoundTripEquiv]
theorem cross_service_capacity_round_trip_equiv_ok :
    CrossServiceCapacityRoundTripEquiv := by
  intro physical unused_lanes pending_unmapped_exec node required
  rcases decide_lifecycle_capacity_slots_exact_ok physical unused_lanes pending_unmapped_exec with
    ⟨out, hCap, hExec, _, hLe1, hLe2⟩
  refine ⟨out, hCap, hLe1, hLe2, ?_⟩
  let mirrored := mirrorHostCapacity node out
  rw [(resume_node_fits_free_exact_ok (some mirrored) required).1]
  constructor
  · rintro ⟨n, hEq, hInst, hCpu, hMem⟩
    cases hEq
    change required.instances.val ≤ out.execution_slots.val at hInst
    change required.cpu.val ≤ node.free.cpu.val at hCpu
    change required.memory_bytes.val ≤ node.free.memory_bytes.val at hMem
    exact ⟨by omega, hCpu, hMem⟩
  · rintro ⟨hInst, hCpu, hMem⟩
    exact ⟨mirrored, rfl,
      by change required.instances.val ≤ out.execution_slots.val; omega,
      by change required.cpu.val ≤ node.free.cpu.val; exact hCpu,
      by change required.memory_bytes.val ≤ node.free.memory_bytes.val; exact hMem⟩

/-! ## 2. Observation Convergence (`Host → center_service → center_core`) -/

/-- **`Create` observation convergence**: exact bidirectional acceptance conditions for both
`Observed` (`ProceedToFinalize → AcceptObserved → ReturnRunning / RunningReady`) and `Refused`
(`AcceptRefused` paired with its single `Destroy`, passing `valid_create_refusal_session`). -/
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
  ∀ (before_ms after_ms end_at_ms : Std.U64)
    (deadline_ok matches_request matches_current
     checkpoint_required checkpoint_snapshot_present checkpoint_route_matches
     checkpoint_deadline_ok policy_healthy : Bool),
    ((svcCreateReadiness before_ms after_ms deadline_ok matches_request matches_current .Observed =
        ok .ProceedToFinalize ↔
      (before_ms.val ≤ after_ms.val ∧ deadline_ok = true ∧
       matches_request = true ∧ matches_current = true)) ∧
     (before_ms.val ≤ after_ms.val → deadline_ok = true →
      matches_request = true → matches_current = true →
      (checkpoint_required = false ∨
        (checkpoint_snapshot_present = true ∧
         checkpoint_route_matches = true ∧
         checkpoint_deadline_ok = true)) →
      policy_healthy = true →
      after_ms.val < end_at_ms.val →
      (svcCreateReadiness before_ms after_ms deadline_ok matches_request matches_current .Observed =
         ok .ProceedToFinalize ∧
       svcCreateFinalize checkpoint_required checkpoint_snapshot_present checkpoint_route_matches
         checkpoint_deadline_ok policy_healthy after_ms end_at_ms = ok .AcceptObserved ∧
       svcQueryRunning true .Running after_ms end_at_ms = ok .ReturnRunning ∧
       svcWaitRunning true false true .Running true after_ms end_at_ms true = ok .RunningReady))) ∧
    ((svcCreateReadiness before_ms after_ms deadline_ok matches_request matches_current .Refused =
        ok .AcceptRefused ↔
      (before_ms.val ≤ after_ms.val ∧ deadline_ok = true ∧
       matches_request = true ∧ matches_current = true)) ∧
     centerRefusalValid true 2#usize true false = ok true)

@[qedup.proof of := CrossServiceCreateObservationConvergence]
theorem cross_service_create_observation_convergence_ok :
    CrossServiceCreateObservationConvergence := by
  intro before_ms after_ms end_at_ms deadline_ok matches_request matches_current
    checkpoint_required checkpoint_snapshot_present checkpoint_route_matches
    checkpoint_deadline_ok policy_healthy
  have hObsR := (decide_create_observation_readiness_fail_closed_ok
    before_ms after_ms deadline_ok matches_request matches_current .Observed).2.2.2.1
  have hRefR := (decide_create_observation_readiness_fail_closed_ok
    before_ms after_ms deadline_ok matches_request matches_current .Refused).2.2.2.2.1
  have hFin := (decide_create_observation_finalize_iff_ok
    checkpoint_required checkpoint_snapshot_present checkpoint_route_matches
    checkpoint_deadline_ok policy_healthy after_ms end_at_ms).1
  have hQry := decide_query_projection_running_iff_ok true .Running after_ms end_at_ms
  have hWait := (decide_wait_running_step_iff_ok true false true .Running true after_ms end_at_ms
    true).1
  have hRefValid := (valid_create_refusal_session_exact_ok true 2#usize true false).mpr
    (Or.inr ⟨rfl, rfl, rfl⟩)
  refine ⟨⟨?_, ?_⟩, ⟨?_, hRefValid⟩⟩
  · simpa using hObsR
  · intro hLe hDead hReq hCur hCp hPol hLt
    exact ⟨hObsR.mpr ⟨hLe, hDead, hReq, hCur, rfl⟩,
      hFin.mpr ⟨hCp, hPol, hLt⟩,
      hQry.mpr ⟨rfl, rfl, hLt⟩,
      hWait.mpr ⟨rfl, rfl, rfl, rfl, rfl, hLt, rfl⟩⟩
  · simpa using hRefR

/-- **`Unload` → `Unloaded` convergence & host quiescence**: ties host
`unload_completed_locally` (exact scheduler-quiescence characterization), center-service
`decide_reconcile_unload_observation` (`AcceptUnloaded` iff), center-core
`unload_outcome_lifetime_valid`, `permits_unload_record_clock_domain`, `decide_unload_observation`
(`RecordNew`), and `sandbox_phase_of` (`SessionPhase.Unloaded`). -/
@[qedup.property id := "cross_service_unload_unloaded_convergence",
  uses := [
    "unit:controller_service::lifecycle_inbox#unload_completed_locally_iff",
    "unit:center_service::lifecycle_dispatch#decide_reconcile_unload_observation_iff",
    "unit:center_core::transitions#unload_outcome_lifetime_valid_exact",
    "unit:center_core::lifecycle_state#permits_unload_record_clock_domain_exact",
    "unit:center_core::transitions#decide_unload_observation_saved_idempotent_or_conflict",
    "unit:center_core::leaf#sandbox_phase_unload_variants"
  ],
  stack := "pure_lean"]
def CrossServiceUnloadUnloadedConvergence : Prop :=
  ∀ (terminal : Bool) (hphase : HostPhase)
    (has_current_vm has_net_slot has_durable_snapshot
     all_vms_reclaimed all_slots_reclaimed workflow_complete has_non_free_host_slot : Bool)
    (host_ok matches_request has_unloaded has_continued deadline_ok : Bool)
    (facts : CenterUnloadedFacts) (ps pe pm psd accepted_ms now_ms : Std.U64)
    (op : CenterOpRec) (src : CenterIncId) (cap : CenterCapId) (released : Bool),
    (hostUnloadCompleted terminal hphase has_current_vm has_net_slot has_durable_snapshot
        all_vms_reclaimed all_slots_reclaimed workflow_complete has_non_free_host_slot = ok true ↔
      (terminal = false ∧ hphase = .Paused ∧ has_current_vm = false ∧ has_net_slot = false ∧
       has_durable_snapshot = true ∧ all_vms_reclaimed = true ∧ all_slots_reclaimed = true ∧
       workflow_complete = true ∧ has_non_free_host_slot = false)) ∧
    (svcReconcileUnload host_ok matches_request has_unloaded has_continued deadline_ok =
        ok .AcceptUnloaded ↔
      (host_ok = true ∧ matches_request = true ∧ has_unloaded = true ∧
       has_continued = false ∧ deadline_ok = true)) ∧
    (facts.started_at_ms = ps → facts.end_at_ms = pe →
     facts.max_end_at_ms = pm → facts.startup_deadline_ms = psd →
     accepted_ms.val ≤ now_ms.val → now_ms.val < pe.val →
     svcReconcileUnload true true true false true = ok .AcceptUnloaded ∧
     centerUnloadLtValid
       (Extracted.SandproofCenterCore.sandproof_protocol.lifecycle.unload.UnloadOutcome.Unloaded facts)
       ps pe pm psd accepted_ms now_ms = ok true ∧
     centerUnloadClock
       (Extracted.SandproofCenterCore.sandproof_protocol.lifecycle.unload.UnloadOutcome.Unloaded facts)
       ps pe pm psd accepted_ms now_ms = ok (.Ok ()) ∧
     centerDecideUnload true false false false false true accepted_ms pe now_ms =
       ok (.Ok .RecordNew) ∧
     (op.resume_state_lost = false →
      op.intent.request.operation =
        Extracted.SandproofCenterCore.sandproof_protocol.lifecycle.request.LifecycleOperation.Unload src cap →
      op.running = none →
      ∀ req, op.unloaded =
        some ⟨req, Extracted.SandproofCenterCore.sandproof_protocol.lifecycle.unload.UnloadOutcome.Unloaded facts⟩ →
        centerPhaseOf (some op) released =
          ok Extracted.SandproofCenterCore.lifecycle.SessionPhase.Unloaded))

@[qedup.proof of := CrossServiceUnloadUnloadedConvergence]
theorem cross_service_unload_unloaded_convergence_ok :
    CrossServiceUnloadUnloadedConvergence := by
  intro terminal hphase has_current_vm has_net_slot has_durable_snapshot
    all_vms_reclaimed all_slots_reclaimed workflow_complete has_non_free_host_slot
    host_ok matches_request has_unloaded has_continued deadline_ok
    facts ps pe pm psd accepted_ms now_ms op src cap released
  refine ⟨unload_completed_locally_iff_ok terminal hphase has_current_vm has_net_slot
      has_durable_snapshot all_vms_reclaimed all_slots_reclaimed workflow_complete
      has_non_free_host_slot,
    (decide_reconcile_unload_observation_iff_ok host_ok matches_request has_unloaded
      has_continued deadline_ok).2.1, ?_⟩
  intro hS hE hM hD hAcc hEnd
  have hSvc := (decide_reconcile_unload_observation_iff_ok true true true false true).2.1.mpr
    ⟨rfl, rfl, rfl, rfl, rfl⟩
  have hLt := ((unload_outcome_lifetime_valid_exact_ok ps pe pm psd accepted_ms now_ms).2.1
    facts).mpr ⟨hS, hE, hM, hD⟩
  have hClk := ((permits_unload_record_clock_domain_exact_ok ps pe pm psd accepted_ms now_ms).2.1
    facts).mpr ⟨hS, hE, hM, hD, hAcc, hEnd⟩
  have hDec := (decide_unload_observation_saved_idempotent_or_conflict_ok false false false true
    accepted_ms pe now_ms).2.2.2.2.mpr ⟨rfl, rfl, rfl, hAcc, hEnd⟩
  refine ⟨hSvc, hLt, hClk, hDec, ?_⟩
  intro hNotLost hOp hNoRun req hUnl
  exact (sandbox_phase_unload_variants_ok op src cap released hNotLost hOp hNoRun).1 req facts hUnl

/-- **`Unload` → `OriginalContinued` convergence**: ties center-service
`decide_reconcile_unload_observation` (`AcceptContinued` iff), center-core decoupled host/center
clock-domain check `permits_unload_record_clock_domain`, `decide_unload_observation` (`RecordNew`
plus idempotent replay / conflicting replay rejection), and `sandbox_phase_of`
(`SessionPhase.Running`). -/
@[qedup.property id := "cross_service_unload_continued_convergence",
  uses := [
    "unit:center_service::lifecycle_dispatch#decide_reconcile_unload_observation_iff",
    "unit:center_core::lifecycle_state#permits_unload_record_clock_domain_exact",
    "unit:center_core::transitions#decide_unload_observation_saved_idempotent_or_conflict",
    "unit:center_core::leaf#sandbox_phase_unload_variants"
  ],
  stack := "pure_lean"]
def CrossServiceUnloadContinuedConvergence : Prop :=
  ∀ (host_ok matches_request has_unloaded has_continued deadline_ok : Bool)
    (facts : CenterReadyFacts) (ps pe pm psd accepted_ms now_ms : Std.U64)
    (op : CenterOpRec) (src : CenterIncId) (cap : CenterCapId) (released : Bool),
    (svcReconcileUnload host_ok matches_request has_unloaded has_continued deadline_ok =
        ok .AcceptContinued ↔
      (host_ok = true ∧ matches_request = true ∧ has_continued = true ∧ deadline_ok = true)) ∧
    (facts.started_at_ms = ps → facts.end_at_ms = pe →
     facts.max_end_at_ms = pm → facts.startup_deadline_ms = psd →
     ps.val ≤ facts.observed_at_ms.val → facts.observed_at_ms.val < pe.val →
     accepted_ms.val ≤ now_ms.val → now_ms.val < pe.val →
     svcReconcileUnload true true has_unloaded true true = ok .AcceptContinued ∧
     centerUnloadClock
       (Extracted.SandproofCenterCore.sandproof_protocol.lifecycle.unload.UnloadOutcome.OriginalContinued facts)
       ps pe pm psd accepted_ms now_ms = ok (.Ok ()) ∧
     centerDecideUnload true false false false false true accepted_ms pe now_ms =
       ok (.Ok .RecordNew) ∧
     centerDecideUnload true false false true true true accepted_ms pe now_ms =
       ok (.Ok .NoOp) ∧
     centerDecideUnload true false false true false true accepted_ms pe now_ms =
       ok (.Err .Conflict) ∧
     (op.resume_state_lost = false →
      op.intent.request.operation =
        Extracted.SandproofCenterCore.sandproof_protocol.lifecycle.request.LifecycleOperation.Unload src cap →
      op.running = none →
      ∀ req, op.unloaded =
        some ⟨req, Extracted.SandproofCenterCore.sandproof_protocol.lifecycle.unload.UnloadOutcome.OriginalContinued facts⟩ →
        centerPhaseOf (some op) released =
          ok Extracted.SandproofCenterCore.lifecycle.SessionPhase.Running))

@[qedup.proof of := CrossServiceUnloadContinuedConvergence]
theorem cross_service_unload_continued_convergence_ok :
    CrossServiceUnloadContinuedConvergence := by
  intro host_ok matches_request has_unloaded has_continued deadline_ok
    facts ps pe pm psd accepted_ms now_ms op src cap released
  refine ⟨(decide_reconcile_unload_observation_iff_ok host_ok matches_request has_unloaded
      has_continued deadline_ok).1, ?_⟩
  intro hS hE hM hD hObsGe hObsLt hAcc hEnd
  have hSvc := (decide_reconcile_unload_observation_iff_ok true true has_unloaded true true).1.mpr
    ⟨rfl, rfl, rfl, rfl⟩
  have hClk := ((permits_unload_record_clock_domain_exact_ok ps pe pm psd accepted_ms now_ms).2.2
    facts).mpr ⟨hS, hE, hM, hD, hObsGe, hObsLt, hAcc, hEnd⟩
  have hDec := decide_unload_observation_saved_idempotent_or_conflict_ok false false false true
    accepted_ms pe now_ms
  have hRec := hDec.2.2.2.2.mpr ⟨rfl, rfl, rfl, hAcc, hEnd⟩
  have hReplay := (decide_unload_observation_saved_idempotent_or_conflict_ok false true true true
    accepted_ms pe now_ms).2.1 rfl
  have hConflict := (decide_unload_observation_saved_idempotent_or_conflict_ok false true false true
    accepted_ms pe now_ms).2.2.1 rfl
  refine ⟨hSvc, hClk, hRec, hReplay, hConflict, ?_⟩
  intro hNotLost hOp hNoRun req hCont
  exact (sandbox_phase_unload_variants_ok op src cap released hNotLost hOp hNoRun).2.1 req facts
    hCont

/-- **`Resume` observation convergence**: routes resumed execution intents to `ReconcileTarget.Resume`
(never misrouting unresumed `Resume` to `CreateOrRenew`), maps `Observed` to `RecordRunning`
(and matching replay to `KeepExisting`), maps `StateLost` to `MarkStateLost`, and enforces
irreversible `SessionPhase.StateLost` (rejecting any subsequent `Observed` with `Conflict`). -/
@[qedup.property id := "cross_service_resume_observation_convergence",
  uses := [
    "unit:center_service::lifecycle_dispatch#decide_reconcile_target_routing",
    "unit:center_core::transitions#decide_resume_observation_lost_vs_observed",
    "unit:center_core::transitions#decide_resume_observation_state_lost_irreversible",
    "unit:center_core::leaf#sandbox_phase_state_lost_dominates"
  ],
  stack := "pure_lean"]
def CrossServiceResumeObservationConvergence : Prop :=
  ∀ (lost_origin_ok current_resume_state_lost facts_match
     has_saved_running saved_lifetime_matches : Bool)
    (op : CenterOpRec) (released : Bool),
    svcReconcileTarget true true true .Resume true = ok .Resume ∧
    svcReconcileTarget true true true .Resume false = ok .SkipNotCurrent ∧
    centerDecideResume false true true false lost_origin_ok false true false
      saved_lifetime_matches = ok (.Ok .RecordRunning) ∧
    centerDecideResume false true true false lost_origin_ok false true true true =
      ok (.Ok .KeepExisting) ∧
    centerDecideResume false true true true true current_resume_state_lost facts_match
      has_saved_running saved_lifetime_matches = ok (.Ok .MarkStateLost) ∧
    centerDecideResume false true true false lost_origin_ok true facts_match
      has_saved_running saved_lifetime_matches = ok (.Err .Conflict) ∧
    (op.resume_state_lost = true →
      centerPhaseOf (some op) released =
        ok Extracted.SandproofCenterCore.lifecycle.SessionPhase.StateLost)

@[qedup.proof of := CrossServiceResumeObservationConvergence]
theorem cross_service_resume_observation_convergence_ok :
    CrossServiceResumeObservationConvergence := by
  intro lost_origin_ok current_resume_state_lost facts_match
    has_saved_running saved_lifetime_matches op released
  have hRoute := (decide_reconcile_target_routing_ok true true true .Resume true).2 rfl rfl rfl
  have hRouteSkip := (decide_reconcile_target_routing_ok true true true .Resume false).2 rfl rfl
    rfl
  have hRec := (decide_resume_observation_lost_vs_observed_ok false true true false lost_origin_ok
    false true false saved_lifetime_matches).2 rfl rfl rfl |>.2.2.2.2.2 rfl rfl rfl rfl
  have hKeep := (decide_resume_observation_lost_vs_observed_ok false true true false lost_origin_ok
    false true true true).2 rfl rfl rfl |>.2.2.2.2.1 rfl rfl rfl rfl rfl
  have hLost := (decide_resume_observation_lost_vs_observed_ok false true true true true
    current_resume_state_lost facts_match has_saved_running saved_lifetime_matches).2 rfl rfl rfl
    |>.1 rfl rfl
  have hIrrev := decide_resume_observation_state_lost_irreversible_ok
    lost_origin_ok facts_match has_saved_running saved_lifetime_matches
  exact ⟨hRoute.2.2.2.1 rfl (Or.inr (Or.inr rfl)),
    hRouteSkip.2.2.1,
    hRec,
    hKeep,
    hLost,
    hIrrev,
    fun hFlag => sandbox_phase_state_lost_dominates_ok op released hFlag⟩

/-- **`Terminal` observation convergence**: routes `Destroy` to `ReconcileTarget.Terminal`,
characterizes `PersistTerminal` and persist-before-confirm `ConfirmedDone` bidirectionally,
advances `RecordTerminal` → `StartRetention` in `center_core`, and converges both present and
retired waiters to `CleanedReady`. -/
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
  ∀ (is_resumed_exec host_ok matches_request is_cleaned
     retention_started acceptance_times_ok : Bool)
    (recorded_at_ms now_ms : Std.U64)
    (observe_saved confirm_saved : SvcSaveOutcome)
    (host_confirm_ok host_confirm_matches : Bool),
    svcReconcileTarget true true true .Destroy is_resumed_exec = ok .Terminal ∧
    (svcReconcileTermObs host_ok matches_request is_cleaned = ok .PersistTerminal ↔
      (host_ok = true ∧ matches_request = true ∧ is_cleaned = true)) ∧
    centerDecideTerminal true false false retention_started acceptance_times_ok recorded_at_ms
      now_ms = ok (.Ok .RecordTerminal) ∧
    (recorded_at_ms.val ≤ now_ms.val →
      centerDecideTerminal true false true false true recorded_at_ms now_ms =
        ok (.Ok .StartRetention)) ∧
    (svcReconcileTermConf observe_saved host_confirm_ok host_confirm_matches confirm_saved =
        ok .ConfirmedDone ↔
      (observe_saved = .Ok ∧ host_confirm_ok = true ∧
       host_confirm_matches = true ∧ confirm_saved = .Ok)) ∧
    svcWaitTermPresent true true true true true true = ok .CleanedReady ∧
    svcWaitTermAbsent true true true true = ok .CleanedReady

@[qedup.proof of := CrossServiceTerminalObservationConvergence]
theorem cross_service_terminal_observation_convergence_ok :
    CrossServiceTerminalObservationConvergence := by
  intro is_resumed_exec host_ok matches_request is_cleaned retention_started acceptance_times_ok
    recorded_at_ms now_ms observe_saved confirm_saved host_confirm_ok host_confirm_matches
  have hTarget := ((decide_reconcile_target_routing_ok true true true .Destroy
    is_resumed_exec).2 rfl rfl rfl).2.1
  have hObs := decide_reconcile_terminal_observation_iff_ok host_ok matches_request is_cleaned
  have hRec := (decide_terminal_observation_guards_ok true false false retention_started
    acceptance_times_ok recorded_at_ms now_ms).2.2.2.2 rfl rfl rfl
  have hRet := fun hLe =>
    (decide_terminal_observation_guards_ok true false true false true recorded_at_ms
      now_ms).2.2.2.1 rfl rfl rfl rfl rfl hLe
  have hConf := (decide_reconcile_terminal_confirm_iff_ok observe_saved host_confirm_ok
    host_confirm_matches confirm_saved).1
  have hWaitP := (decide_wait_terminal_present_iff_ok true true true true true true).1.mpr
    ⟨rfl, rfl, rfl, rfl, rfl, rfl⟩
  have hWaitA := (decide_wait_terminal_absent_iff_ok true true true true).1.mpr
    ⟨rfl, rfl, rfl, rfl⟩
  exact ⟨hTarget, hObs, hRec, hRet, hConf, hWaitP, hWaitA⟩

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

/-- **Boundary `Destroy` converges to `Cleaned` + `ConfirmedDone`**: at the exact
regular-operation ceiling `op_count = operations_per_sandbox - 1`, even though `Renew`/`Unload`
and `Resume` are rejected with `Capacity`, `Destroy` is admitted, routed to `Terminal`, persisted
on host `Cleaned`, advances through `RecordTerminal` → `StartRetention`, completes
persist-before-confirm `ConfirmedDone`, and satisfies both present and retired waiters. -/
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
  ∀ (op_count ops_limit : Std.Usize) (operations_per_sandbox : Std.U16)
    (sampled_at_ms end_at_ms max_end_at_ms now_ms recorded_at_ms : Std.U64)
    (is_resumed_exec retention_started acceptance_times_ok : Bool),
    1 ≤ operations_per_sandbox.val →
    op_count.val = operations_per_sandbox.val - 1 →
    ops_limit.val = operations_per_sandbox.val - 1 →
    sampled_at_ms.val ≤ now_ms.val →
    now_ms.val < end_at_ms.val →
    now_ms.val < max_end_at_ms.val →
    recorded_at_ms.val ≤ now_ms.val →
    centerFollowupSlot op_count operations_per_sandbox false = ok false ∧
    centerResumeAdmit .Unloaded false true sampled_at_ms end_at_ms max_end_at_ms now_ms true
      op_count ops_limit = ok (.Err .Capacity) ∧
    centerFollowupSlot op_count operations_per_sandbox true = ok true ∧
    svcReconcileTarget true true true .Destroy is_resumed_exec = ok .Terminal ∧
    svcReconcileTermObs true true true = ok .PersistTerminal ∧
    centerDecideTerminal true false false retention_started acceptance_times_ok recorded_at_ms
      now_ms = ok (.Ok .RecordTerminal) ∧
    centerDecideTerminal true false true false true recorded_at_ms now_ms =
      ok (.Ok .StartRetention) ∧
    svcReconcileTermConf .Ok true true .Ok = ok .ConfirmedDone ∧
    svcWaitTermPresent true true true true true true = ok .CleanedReady ∧
    svcWaitTermAbsent true true true true = ok .CleanedReady

@[qedup.proof of := CrossServiceDestroyBoundaryConverges]
theorem cross_service_destroy_boundary_converges_ok :
    CrossServiceDestroyBoundaryConverges := by
  intro op_count ops_limit operations_per_sandbox sampled_at_ms end_at_ms max_end_at_ms now_ms
    recorded_at_ms is_resumed_exec retention_started acceptance_times_ok
    hPos hAt hLim hS hE hM hRecLe
  rcases cross_service_destroy_slot_reserved_at_boundary_ok op_count ops_limit
    operations_per_sandbox sampled_at_ms end_at_ms max_end_at_ms now_ms hPos hAt hLim hS hE hM with
    ⟨hRegFalse, hResCap, hDestroy, _⟩
  rcases cross_service_terminal_observation_convergence_ok is_resumed_exec true true true
    retention_started acceptance_times_ok recorded_at_ms now_ms .Ok .Ok true true with
    ⟨hTarget, hObsIff, hRecTerm, hRetFn, hConfIff, hWaitP, hWaitA⟩
  exact ⟨hRegFalse, hResCap, hDestroy, hTarget,
    hObsIff.mpr ⟨rfl, rfl, rfl⟩,
    hRecTerm,
    hRetFn hRecLe,
    hConfIff.mpr ⟨rfl, rfl, rfl, rfl⟩,
    hWaitP,
    hWaitA⟩

/-! ## 4. Combined Master Theorem (`CrossServiceLivenessMaster`) -/

/-- Combined PR-4 `Center ↔ Host` cross-service liveness & consistency master theorem uniting
capacity round-trip consistency, `Create`/`Unload`/`Resume`/`Terminal` observation convergence,
host unload quiescence, and reserved `Destroy`-slot termination guarantees across
`sandproof_controller_service`, `sandproof_center_service`, and `sandproof_center_core`. -/
@[qedup.property id := "cross_service_liveness_master",
  uses := [
    "unit:controller_service::lifecycle_inbox#decide_lifecycle_capacity_slots_exact",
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
