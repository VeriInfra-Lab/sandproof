import Qedup
import Proofs.Models.LifecycleKernel
import Proofs.Properties.PauseContinueSafety
import Proofs.Properties.ResumeLineageSafety
import Proofs.Properties.MaterialRetentionSafety
import Proofs.Properties.HostRuntimeSafety
import Proofs.Properties.Mode2BranchdIsolationSafety
import Proofs.Properties.SystemRefinement.Contract
import Proofs.Units.CenterCore.Proof.NextLifecycleVersion
import Proofs.Units.CenterCore.ValidityProof.Proof.ValidityProof
import Proofs.Units.ControllerCore.TerminalCleanup.Proof.TerminalCleanup
import Proofs.Units.ControllerService.DeltaBoxGuard.Proof.DeltaBoxGuard

/-!
# V9 Top-Level System Composition (`SystemCompositionV9`)

Assembles the pure control-plane, host-runtime decision, concurrent write-drain, DeltaBox
kernel-mode guard, V4 terminal cleanup, Mode 2 `sandproof-branchd` isolation, and state-machine
stuttering refinement verification kernel (`L3:KernelProved`, 0 unresolved internal boundaries):
- **Mode 1 crash-resilient pause/unload/restore**: `LC_G1_StateContinuity ∧ LC_G2_UniqueExecution ∧
  LC_G3_SafeMaterialRetention`, genuine stuttering refinement & multi-step trace safety
  (`SystemRefinement`), `LC-G4` historical unload non-interference, formal rejection of
  Counterexamples M1/M2/M3, V1 lifecycle version monotonicity & full validity/quota guards
  (`V9CenterValiditySafety`), V4 terminal cleanup & V5 DeltaBox kernel-mode no-op / active-guard
  non-bypass (`V9DeltaBoxAndCleanupSafety`, eliminating all 4 `.manual` `DeltaBoxNoOp`
  placeholders), V6 `sandbox-runtime` bundle/lineage/anti-PID-reuse guards, and V8 concurrent
  write-drain & `Unload` pre-freeze gate;
- **Mode 2 `sandproof-branchd` multi-branch isolation**: released-branch `401 Unauthorized` gate,
  constant-time token/header/registration/PID-signal guards, and `root_fd` path/symlink containment.

For the explicit TCB-parameterized end-to-end refinement envelope (linking `ConcreteTcbStar` and
Mode 2 isolation to ONLY the 12 pure external OS/VMM/DB/crypto contracts: 10 Mode 1 + 2 Mode 2,
with zero Rust-code placeholders), see `Proofs.Properties.EndToEndTcbEnvelope`.
-/

namespace Proofs.Properties.SystemCompositionV9

open Proofs.Models.LifecycleKernel
open Proofs.Properties.PauseContinueSafety
open Proofs.Properties.ResumeLineageSafety
open Proofs.Properties.MaterialRetentionSafety
open Proofs.Properties.HostRuntimeSafety
open Proofs.Properties.Mode2BranchdIsolationSafety
open Proofs.Properties.SystemRefinement
open Proofs.Units.CenterCore
open Proofs.Units.CenterCore.ValidityProof
open Proofs.Units.ControllerCore.TerminalCleanup
open Proofs.Units.ControllerService.DeltaBoxGuard

/-- V1 Center lifecycle version monotonicity & full state/node/tenant/quota/selection validity
guards (`L3:KernelProved`, retiring the obsolete `.unmodeled` `CenterCore/Validity.lean`). -/
@[qedup.property id := "v9_center_validity_safety",
  uses := [
    "unit:center_core#next_lifecycle_version_stale",
    "unit:center_core#next_lifecycle_version_exhausted",
    "unit:center_core#next_lifecycle_version_increments",
    "unit:center_core::validity_proof#check_center_bounds_sound",
    "unit:center_core::validity_proof#check_center_bounds_rejects_highwater_overflow",
    "unit:center_core::validity_proof#check_allocation_input_guards",
    "unit:center_core::validity_proof#reserve_allocation_numbers_monotone_and_safe",
    "unit:center_core::validity_proof#check_node_entry_valid_iff",
    "unit:center_core::validity_proof#check_node_entry_valid_fail_closed",
    "unit:center_core::validity_proof#check_tenant_entry_valid_iff",
    "unit:center_core::validity_proof#check_state_validity_gates_iff",
    "unit:center_core::validity_proof#check_state_validity_gates_fail_closed",
    "unit:center_core::validity_proof#check_allocation_quotas_enforced",
    "unit:center_core::validity_proof#check_node_candidate_ready_iff",
    "unit:center_core::validity_proof#check_node_candidate_ready_rejects_stale_or_unready",
    "unit:center_core::validity_proof#check_node_candidate_eligible_iff",
    "unit:center_core::validity_proof#decide_select_node_empty_error_classification"
  ],
  stack := "pure_lean"]
def V9CenterValiditySafety : Prop :=
  NextLifecycleVersionStale ∧
  NextLifecycleVersionExhausted ∧
  NextLifecycleVersionIncrements ∧
  CheckCenterBoundsSound ∧
  CheckCenterBoundsRejectsHighwaterOverflow ∧
  CheckAllocationInputGuards ∧
  ReserveAllocationNumbersMonotoneAndSafe ∧
  CheckNodeEntryValidIff ∧
  CheckNodeEntryValidFailClosed ∧
  CheckTenantEntryValidIff ∧
  CheckStateValidityGatesIff ∧
  CheckStateValidityGatesFailClosed ∧
  CheckAllocationQuotasEnforced ∧
  CheckNodeCandidateReadyIff ∧
  CheckNodeCandidateReadyRejectsStaleOrUnready ∧
  CheckNodeCandidateEligibleIff ∧
  DecideSelectNodeEmptyErrorClassification

@[qedup.proof of := V9CenterValiditySafety]
theorem v9_center_validity_safety_ok : V9CenterValiditySafety :=
  ⟨next_lifecycle_version_stale_ok,
   next_lifecycle_version_exhausted_ok,
   next_lifecycle_version_increments_ok,
   check_center_bounds_sound_ok,
   check_center_bounds_rejects_highwater_overflow_ok,
   check_allocation_input_guards_ok,
   reserve_allocation_numbers_monotone_and_safe_ok,
   check_node_entry_valid_iff_ok,
   check_node_entry_valid_fail_closed_ok,
   check_tenant_entry_valid_iff_ok,
   check_state_validity_gates_iff_ok,
   check_state_validity_gates_fail_closed_ok,
   check_allocation_quotas_enforced_ok,
   check_node_candidate_ready_iff_ok,
   check_node_candidate_ready_rejects_stale_or_unready_ok,
   check_node_candidate_eligible_iff_ok,
   decide_select_node_empty_error_classification_ok⟩

/-- V4 terminal cleanup/quiescence/ledger guards + V5 DeltaBox kernel-mode no-op & active
non-bypass guards (`L3:KernelProved`, retiring all 4 `.manual` `DeltaBoxNoOp` placeholders). -/
@[qedup.property id := "v9_deltabox_and_cleanup_safety",
  uses := [
    "unit:controller_core::terminal_cleanup#check_terminal_record_cleanup_rejects_down_or_missing",
    "unit:controller_core::terminal_cleanup#check_terminal_record_cleanup_rejects_non_terminal",
    "unit:controller_core::terminal_cleanup#check_terminal_record_cleanup_iff",
    "unit:controller_core::terminal_cleanup#check_terminal_fence_closed_rejects_unclosed",
    "unit:controller_core::terminal_cleanup#check_terminal_fence_closed_iff",
    "unit:controller_core::terminal_cleanup#check_quiescence_certificate_rejects_mismatch_or_unconfirmed",
    "unit:controller_core::terminal_cleanup#check_quiescence_certificate_iff",
    "unit:controller_core::terminal_cleanup#terminal_ledger_rejects_id_mismatch",
    "unit:controller_core::terminal_cleanup#terminal_ledger_iff",
    "unit:controller_service::delta_box_guard#decide_recording_unload_kernel_mode_noop",
    "unit:controller_service::delta_box_guard#decide_recording_unload_active_deltabox_no_bypass",
    "unit:controller_service::delta_box_guard#decide_window_terminal_kernel_mode_noop",
    "unit:controller_service::delta_box_guard#decide_window_terminal_fenced_exit_veto_no_bypass",
    "unit:controller_service::delta_box_guard#decide_window_terminal_preserve_and_branch_no_bypass",
    "unit:controller_service::delta_box_guard#decide_native_retirement_kernel_mode_noop",
    "unit:controller_service::delta_box_guard#decide_native_retirement_active_fence_no_bypass",
    "unit:controller_service::delta_box_guard#decide_bounded_save_exit_kernel_mode_noop",
    "unit:controller_service::delta_box_guard#decide_bounded_save_exit_active_backing_no_bypass"
  ],
  stack := "pure_lean"]
def V9DeltaBoxAndCleanupSafety : Prop :=
  CheckTerminalRecordCleanupRejectsDownOrMissing ∧
  CheckTerminalRecordCleanupRejectsNonTerminal ∧
  CheckTerminalRecordCleanupIff ∧
  CheckTerminalFenceClosedRejectsUnclosed ∧
  CheckTerminalFenceClosedIff ∧
  CheckQuiescenceCertificateRejectsMismatchOrUnconfirmed ∧
  CheckQuiescenceCertificateIff ∧
  TerminalLedgerRejectsIdMismatch ∧
  TerminalLedgerIff ∧
  DecideRecordingUnloadKernelModeNoOp ∧
  DecideRecordingUnloadActiveDeltaboxNoBypass ∧
  DecideWindowTerminalKernelModeNoOp ∧
  DecideWindowTerminalFencedExitVetoNoBypass ∧
  DecideWindowTerminalPreserveAndBranchNoBypass ∧
  DecideNativeRetirementKernelModeNoOp ∧
  DecideNativeRetirementActiveFenceNoBypass ∧
  DecideBoundedSaveExitKernelModeNoOp ∧
  DecideBoundedSaveExitActiveBackingNoBypass

@[qedup.proof of := V9DeltaBoxAndCleanupSafety]
theorem v9_deltabox_and_cleanup_safety_ok : V9DeltaBoxAndCleanupSafety :=
  ⟨check_terminal_record_cleanup_rejects_down_or_missing_ok,
   check_terminal_record_cleanup_rejects_non_terminal_ok,
   check_terminal_record_cleanup_iff_ok,
   check_terminal_fence_closed_rejects_unclosed_ok,
   check_terminal_fence_closed_iff_ok,
   check_quiescence_certificate_rejects_mismatch_or_unconfirmed_ok,
   check_quiescence_certificate_iff_ok,
   terminal_ledger_rejects_id_mismatch_ok,
   terminal_ledger_iff_ok,
   decide_recording_unload_kernel_mode_noop_ok,
   decide_recording_unload_active_deltabox_no_bypass_ok,
   decide_window_terminal_kernel_mode_noop_ok,
   decide_window_terminal_fenced_exit_veto_no_bypass_ok,
   decide_window_terminal_preserve_and_branch_no_bypass_ok,
   decide_native_retirement_kernel_mode_noop_ok,
   decide_native_retirement_active_fence_no_bypass_ok,
   decide_bounded_save_exit_kernel_mode_noop_ok,
   decide_bounded_save_exit_active_backing_no_bypass_ok⟩

/-- Top-level pure `L3:KernelProved` master theorem covering Mode 1 crash-resilient
pause/unload/restore (`LC-G1..G4`, M1–M3, V1/V2/V3/V4/V5/V6/V8, DeltaBox kernel-mode guards,
V4 terminal cleanup, and stuttering refinement trace safety) and Mode 2 `sandproof-branchd`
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
    "prop:system_refinement#v9_refinement_abstraction_sound",
    "prop:system_refinement#v9_refinement_core_step_simulates_kernel",
    "prop:system_refinement#v9_refinement_core_trace_safety",
    "prop:system_composition_v9#v9_center_validity_safety",
    "prop:system_composition_v9#v9_deltabox_and_cleanup_safety"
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
  V9RefinementAbstractionSound ∧
  V9RefinementCoreStepSimulatesKernel ∧
  V9RefinementCoreTraceSafety ∧
  V9CenterValiditySafety ∧
  V9DeltaBoxAndCleanupSafety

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
   v9_refinement_abstraction_sound_ok,
   v9_refinement_core_step_simulates_kernel_ok,
   v9_refinement_core_trace_safety_ok,
   v9_center_validity_safety_ok,
   v9_deltabox_and_cleanup_safety_ok⟩

end Proofs.Properties.SystemCompositionV9
