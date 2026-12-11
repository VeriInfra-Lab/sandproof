import Qedup
import Proofs.Models.LifecycleKernel
import Proofs.Properties.PauseContinueSafety
import Proofs.Properties.ResumeLineageSafety
import Proofs.Properties.MaterialRetentionSafety
import Proofs.Properties.HostRuntimeSafety
import Proofs.Properties.Mode2BranchdIsolationSafety
import Proofs.Units.CenterCore.Proof.NextLifecycleVersion
import Proofs.Units.CenterCore.ValidityProof.Proof.ValidityProof

/-!
# V9 Top-Level System Composition (`SystemCompositionV9`)

Assembles the pure control-plane, host-runtime decision, concurrent write-drain, and Mode 2
`sandproof-branchd` isolation verification kernel (`L3:KernelProved`, 0 unresolved internal
boundaries):
- **Mode 1 crash-resilient pause/unload/restore**: `LC_G1_StateContinuity ∧ LC_G2_UniqueExecution ∧
  LC_G3_SafeMaterialRetention`, `LC-G4` historical unload non-interference, formal rejection of
  Counterexamples M1/M2/M3, V1 lifecycle version monotonicity & bounds safety, V6 `sandbox-runtime`
  bundle/lineage/anti-PID-reuse guards, and V8 concurrent write-drain & `Unload` pre-freeze gate;
- **Mode 2 `sandproof-branchd` multi-branch isolation**: released-branch `401 Unauthorized` gate,
  constant-time token/header/registration/PID-signal guards, and `root_fd` path/symlink containment.

For the explicit TCB-parameterized end-to-end envelope (linking all 14 narrowed external contracts:
V6 `S-C1..S-C6`, V2 Redis, V5 SQLite & DeltaBox no-op), see `Proofs.Properties.EndToEndTcbEnvelope`.
-/

namespace Proofs.Properties.SystemCompositionV9

open Proofs.Models.LifecycleKernel
open Proofs.Properties.PauseContinueSafety
open Proofs.Properties.ResumeLineageSafety
open Proofs.Properties.MaterialRetentionSafety
open Proofs.Properties.HostRuntimeSafety
open Proofs.Properties.Mode2BranchdIsolationSafety
open Proofs.Units.CenterCore
open Proofs.Units.CenterCore.ValidityProof

/-- Top-level pure `L3:KernelProved` master theorem covering both Mode 1 crash-resilient
pause/unload/restore (`LC-G1..G4`, M1–M3, V1/V2/V3/V4/V5/V6/V8) and Mode 2 `sandproof-branchd`
multi-branch token/path/process isolation. -/
@[qedup.property id := "v9_system_composition_master",
  uses := [
    "prop:pause_continue_safety#v9_pause_continue_safety",
    "prop:pause_continue_safety#v9_counterexample_m1_rejected",
    "prop:resume_lineage_safety#v9_resume_lineage_safety",
    "prop:resume_lineage_safety#v9_counterexample_m2_rejected",
    "prop:material_retention_safety#v9_material_retention_safety",
    "prop:material_retention_safety#v9_counterexample_m3_rejected",
    "prop:material_retention_safety#v9_lc_g4_historical_unload_preserves_active_connection",
    "prop:host_runtime_safety#v9_host_runtime_safety",
    "prop:mode2_branchd_isolation_safety#mode2_branchd_isolation_safety",
    "unit:center_core#next_lifecycle_version_stale",
    "unit:center_core#next_lifecycle_version_exhausted",
    "unit:center_core#next_lifecycle_version_increments",
    "unit:center_core::validity_proof#check_center_bounds_sound",
    "unit:center_core::validity_proof#check_center_bounds_rejects_highwater_overflow",
    "unit:center_core::validity_proof#check_allocation_input_guards",
    "unit:center_core::validity_proof#reserve_allocation_numbers_monotone_and_safe"
  ],
  stack := "pure_lean"]
def V9SystemCompositionMaster : Prop :=
  (LC_G1_StateContinuity ∧ LC_G2_UniqueExecution ∧ LC_G3_SafeMaterialRetention) ∧
  V9PauseContinueSafety ∧
  V9CounterexampleM1Rejected ∧
  V9ResumeLineageSafety ∧
  V9CounterexampleM2Rejected ∧
  V9MaterialRetentionSafety ∧
  V9CounterexampleM3Rejected ∧
  V9LcG4HistoricalUnloadPreservesActiveConnection ∧
  V9HostRuntimeSafety ∧
  Mode2BranchdIsolationSafety ∧
  NextLifecycleVersionStale ∧
  NextLifecycleVersionExhausted ∧
  NextLifecycleVersionIncrements ∧
  CheckCenterBoundsSound ∧
  CheckCenterBoundsRejectsHighwaterOverflow ∧
  CheckAllocationInputGuards ∧
  ReserveAllocationNumbersMonotoneAndSafe

@[qedup.proof of := V9SystemCompositionMaster]
theorem v9_system_composition_master_ok : V9SystemCompositionMaster :=
  ⟨⟨lc_g1_state_continuity_ok, lc_g2_unique_execution_ok, lc_g3_safe_material_retention_ok⟩,
   v9_pause_continue_safety_ok,
   v9_counterexample_m1_rejected_ok,
   v9_resume_lineage_safety_ok,
   v9_counterexample_m2_rejected_ok,
   v9_material_retention_safety_ok,
   v9_counterexample_m3_rejected_ok,
   v9_lc_g4_historical_unload_preserves_active_connection_ok,
   v9_host_runtime_safety_ok,
   mode2_branchd_isolation_safety_ok,
   next_lifecycle_version_stale_ok,
   next_lifecycle_version_exhausted_ok,
   next_lifecycle_version_increments_ok,
   check_center_bounds_sound_ok,
   check_center_bounds_rejects_highwater_overflow_ok,
   check_allocation_input_guards_ok,
   reserve_allocation_numbers_monotone_and_safe_ok⟩

end Proofs.Properties.SystemCompositionV9
