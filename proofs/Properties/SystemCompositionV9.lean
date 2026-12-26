import Qedup
import Proofs.Models.LifecycleKernel
import Proofs.Properties.PauseContinueSafety
import Proofs.Properties.ResumeLineageSafety
import Proofs.Properties.MaterialRetentionSafety
import Proofs.Properties.CrossServiceLiveness.CrossServiceLiveness
import Proofs.Properties.HostRuntimeSafety
import Proofs.Properties.Mode2BranchdIsolationSafety
import Proofs.Properties.SystemRefinement.Contract
import Proofs.Units.CenterCore.LifecycleState.Proof.LifecycleState
import Proofs.Units.CenterCore.Proof.NextLifecycleVersion
import Proofs.Units.CenterCore.ValidityProof.Proof.ValidityProof
import Proofs.Units.CenterService.LifecycleDispatch.Proof.LifecycleDispatch
import Proofs.Units.ControllerCore.Promote.Proof.Promote
import Proofs.Units.ControllerCore.StateMachine.Proof.StateMachine
import Proofs.Units.ControllerCore.TerminalCleanup.Proof.TerminalCleanup
import Proofs.Units.ControllerCore.WorkflowEffects.Proof.WorkflowEffects
import Proofs.Units.ControllerService.CoordinatorFlow.Proof.CoordinatorFlow
import Proofs.Units.ControllerService.CrashDispatch.Proof.CrashDispatch
import Proofs.Units.ControllerService.DeltaBoxGuard.Proof.DeltaBoxGuard
import Proofs.Units.ControllerService.LifecycleInbox.Proof.LifecycleInbox
import Proofs.Units.ControllerService.StartupInventory.Proof.StartupInventory
import Proofs.Units.HostNode.Inventory.Proof.Inventory
import Proofs.Units.HostNode.PrewarmPool.Proof.PrewarmPool
import Proofs.Units.HostService.Scheduler.Proof.Scheduler
import Proofs.Units.Protocol.Lifecycle.Proof.Lifecycle
import Proofs.Units.SandboxRuntime.RetirementPlan.Proof.RetirementPlan
import Proofs.Units.SandboxRuntime.TemplateRestore.Proof.TemplateRestore

/-!
# V9 Top-Level System Composition (`SystemCompositionV9`)

Assembles the pure control-plane, lifecycle protocol, center dispatch/reconcile routing, main
host-controller state machine, host-runtime decision & retirement verification, concurrent
write-drain, DeltaBox kernel-mode guard, V4 terminal cleanup, Mode 2 `sandproof-branchd`
isolation, and state-machine stuttering refinement verification kernel (`L3:KernelProved`,
0 unresolved internal boundaries) across 11 verified Rust crates:
- **Mode 1 crash-resilient pause/unload/restore**: `LC_G1_StateContinuity ∧ LC_G2_UniqueExecution ∧
  LC_G3_SafeMaterialRetention`, genuine stuttering refinement & multi-step trace safety
  (`SystemRefinement`), `LC-G4` historical unload non-interference, formal rejection of
  Counterexamples M1/M2/M3, V1 lifecycle version monotonicity & full validity/quota guards
  (`V9CenterValiditySafety`), V3 `sandproof-protocol` wire/intent/observation/manifest invariants
  (`V9ProtocolLifecycleSafety`), center orchestration/reconcile/wait dispatch routing
  (`V9CenterServiceDispatchSafety`), V4 main state-machine transitions/publication/scheduler guards
  (`V9ControllerStateMachineSafety`), V4 terminal cleanup & V5 DeltaBox kernel-mode no-op /
  active-guard non-bypass (`V9DeltaBoxAndCleanupSafety`), V6 `sandbox-runtime` bundle/lineage/
  anti-PID-reuse & physical retirement manifest/birth-identity guards (`HostRuntimeSafety`,
  `V9RuntimeRetirementSafety`), and V8 concurrent write-drain & `Unload` pre-freeze gate;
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
open Proofs.Properties.CrossServiceLiveness
open Proofs.Properties.HostRuntimeSafety
open Proofs.Properties.Mode2BranchdIsolationSafety
open Proofs.Properties.SystemRefinement
open Proofs.Units.CenterCore
open Proofs.Units.CenterCore.LifecycleState
open Proofs.Units.CenterCore.ValidityProof
open Proofs.Units.CenterService.LifecycleDispatch
open Proofs.Units.ControllerCore.Promote
open Proofs.Units.ControllerCore.StateMachine
open Proofs.Units.ControllerCore.TerminalCleanup
open Proofs.Units.ControllerCore.WorkflowEffects
open Proofs.Units.ControllerService.CoordinatorFlow
open Proofs.Units.ControllerService.CrashDispatch
open Proofs.Units.ControllerService.DeltaBoxGuard
open Proofs.Units.ControllerService.LifecycleInbox
open Proofs.Units.ControllerService.StartupInventory
open Proofs.Units.HostNode.Inventory
open Proofs.Units.HostNode.PrewarmPool
open Proofs.Units.HostService.Scheduler
open Proofs.Units.Protocol.Lifecycle
open Proofs.Units.SandboxRuntime.RetirementPlan
open Proofs.Units.SandboxRuntime.TemplateRestore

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

/-- V3 `sandproof-protocol` lifecycle wire/authority/observation/manifest/promote invariants
(`L3:KernelProved`, 0 external axioms). -/
@[qedup.property id := "v9_protocol_lifecycle_safety",
  uses := [
    "unit:protocol::lifecycle#incarnation_id_checked_next_spec",
    "unit:protocol::lifecycle#retention_binding_valid_for_iff",
    "unit:protocol::lifecycle#expected_accepted_version_spec",
    "unit:protocol::lifecycle#validate_lifecycle_request_guards",
    "unit:protocol::lifecycle#validate_accepted_intent_guards",
    "unit:protocol::lifecycle#is_terminal_result_requires_cleaned_destroy",
    "unit:protocol::lifecycle#closed_window_matches_iff",
    "unit:protocol::lifecycle#unload_matches_request_spec",
    "unit:protocol::lifecycle#facts_match_resumed_lineage_iff",
    "unit:protocol::lifecycle#facts_match_resumed_renewal_guards",
    "unit:protocol::lifecycle#resume_observation_guards",
    "unit:protocol::lifecycle#is_sdk_renewal_guards",
    "unit:protocol::lifecycle#create_observation_guards",
    "unit:protocol::lifecycle#manifest_file_and_drive_bounds_spec",
    "unit:protocol::lifecycle#validate_public_promote_request_exhaustive",
    "unit:protocol::lifecycle#promote_diff_entry_exhaustive",
    "unit:protocol::lifecycle#promote_diff_forbids_symlink_escape",
    "unit:protocol::lifecycle#promote_diff_quota_monotone"
  ],
  stack := "pure_lean"]
def V9ProtocolLifecycleSafety : Prop :=
  IncarnationIdCheckedNextSpec ∧
  RetentionBindingValidForIff ∧
  ExpectedAcceptedVersionSpec ∧
  ValidateLifecycleRequestGuards ∧
  ValidateAcceptedIntentGuards ∧
  IsTerminalResultRequiresCleanedDestroy ∧
  ClosedWindowMatchesIff ∧
  UnloadMatchesRequestSpec ∧
  FactsMatchResumedLineageIff ∧
  FactsMatchResumedRenewalGuards ∧
  ResumeObservationGuards ∧
  IsSdkRenewalGuards ∧
  CreateObservationGuards ∧
  ManifestFileAndDriveBoundsSpec ∧
  ValidatePublicPromoteRequestExhaustive ∧
  PromoteDiffEntryExhaustive ∧
  PromoteDiffForbidsSymlinkEscape ∧
  PromoteDiffQuotaMonotone

@[qedup.proof of := V9ProtocolLifecycleSafety]
theorem v9_protocol_lifecycle_safety_ok : V9ProtocolLifecycleSafety :=
  ⟨incarnation_id_checked_next_spec_ok,
   retention_binding_valid_for_iff_ok,
   expected_accepted_version_spec_ok,
   validate_lifecycle_request_guards_ok,
   validate_accepted_intent_guards_ok,
   is_terminal_result_requires_cleaned_destroy_ok,
   closed_window_matches_iff_ok,
   unload_matches_request_spec_ok,
   facts_match_resumed_lineage_iff_ok,
   facts_match_resumed_renewal_guards_ok,
   resume_observation_guards_ok,
   is_sdk_renewal_guards_ok,
   create_observation_guards_ok,
   manifest_file_and_drive_bounds_spec_ok,
   validate_public_promote_request_exhaustive_ok,
   promote_diff_entry_exhaustive_ok,
   promote_diff_forbids_symlink_escape_ok,
   promote_diff_quota_monotone_ok⟩

/-- Center orchestration (`sandproof-center-service`) lifecycle dispatch, retry, reconcile,
and wait-loop routing invariants (`L3:KernelProved`, 0 external axioms). -/
@[qedup.property id := "v9_center_service_dispatch_safety",
  uses := [
    "unit:center_service::lifecycle_dispatch#decide_renewal_checkpoint_route_exact",
    "unit:center_service::lifecycle_dispatch#decide_create_observation_readiness_fail_closed",
    "unit:center_service::lifecycle_dispatch#decide_create_observation_finalize_iff",
    "unit:center_service::lifecycle_dispatch#decide_unload_admission_guards",
    "unit:center_service::lifecycle_dispatch#decide_unload_retry_replay_and_bounds",
    "unit:center_service::lifecycle_dispatch#decide_query_projection_running_iff",
    "unit:center_service::lifecycle_dispatch#decide_lifecycle_background_pending_iff",
    "unit:center_service::lifecycle_dispatch#decide_reconcile_target_routing",
    "unit:center_service::lifecycle_dispatch#decide_reconcile_unload_observation_iff",
    "unit:center_service::lifecycle_dispatch#decide_reconcile_terminal_observation_iff",
    "unit:center_service::lifecycle_dispatch#decide_reconcile_terminal_confirm_iff",
    "unit:center_service::lifecycle_dispatch#decide_wait_running_step_iff",
    "unit:center_service::lifecycle_dispatch#decide_wait_terminal_absent_iff",
    "unit:center_service::lifecycle_dispatch#decide_wait_terminal_present_iff"
  ],
  stack := "pure_lean"]
def V9CenterServiceDispatchSafety : Prop :=
  DecideRenewalCheckpointRouteExact ∧
  DecideCreateObservationReadinessFailClosed ∧
  DecideCreateObservationFinalizeIff ∧
  DecideUnloadAdmissionGuards ∧
  DecideUnloadRetryReplayAndBounds ∧
  DecideQueryProjectionRunningIff ∧
  DecideLifecycleBackgroundPendingIff ∧
  DecideReconcileTargetRouting ∧
  DecideReconcileUnloadObservationIff ∧
  DecideReconcileTerminalObservationIff ∧
  DecideReconcileTerminalConfirmIff ∧
  DecideWaitRunningStepIff ∧
  DecideWaitTerminalAbsentIff ∧
  DecideWaitTerminalPresentIff

@[qedup.proof of := V9CenterServiceDispatchSafety]
theorem v9_center_service_dispatch_safety_ok : V9CenterServiceDispatchSafety :=
  ⟨decide_renewal_checkpoint_route_exact_ok,
   decide_create_observation_readiness_fail_closed_ok,
   decide_create_observation_finalize_iff_ok,
   decide_unload_admission_guards_ok,
   decide_unload_retry_replay_and_bounds_ok,
   decide_query_projection_running_iff_ok,
   decide_lifecycle_background_pending_iff_ok,
   decide_reconcile_target_routing_ok,
   decide_reconcile_unload_observation_iff_ok,
   decide_reconcile_terminal_observation_iff_ok,
   decide_reconcile_terminal_confirm_iff_ok,
   decide_wait_running_step_iff_ok,
   decide_wait_terminal_absent_iff_ok,
   decide_wait_terminal_present_iff_ok⟩

/-- V4 `sandbox-controller-core` main state-machine transitions, publication gates, and
scheduler abort-dispatch guards (`L3:KernelProved`, 0 external axioms). -/
@[qedup.property id := "v9_controller_state_machine_safety",
  uses := [
    "unit:controller_core::state_machine#authorized_iff",
    "unit:controller_core::state_machine#inferred_effect_origin_spec",
    "unit:controller_core::state_machine#supersede_ready_check_iff",
    "unit:controller_core::state_machine#begin_pause_transitions_to_pausing",
    "unit:controller_core::state_machine#begin_kill_sets_revoking_and_closes_authority",
    "unit:controller_core::state_machine#handle_kill_rejects_destroyed_or_terminal",
    "unit:controller_core::state_machine#handle_publish_running_contract",
    "unit:controller_core::state_machine#handle_publish_paused_contract",
    "unit:controller_core::state_machine#publish_destroyed_closure_guard_rejects_unclosed",
    "unit:controller_core::state_machine#publish_destroyed_marks_destroyed_terminal_and_closed",
    "unit:controller_core::state_machine#handle_publish_destroyed_contract",
    "unit:controller_core::state_machine#handle_publish_failure_contract",
    "unit:controller_core::state_machine#not_current_vm_check_iff",
    "unit:controller_core::state_machine#not_current_slot_check_iff",
    "unit:controller_core::state_machine#abort_dispatch_command_allowed_only_permits_abort_commands"
  ],
  stack := "pure_lean"]
def V9ControllerStateMachineSafety : Prop :=
  AuthorizedIff ∧
  InferredEffectOriginSpec ∧
  SupersedeReadyCheckIff ∧
  BeginPauseTransitionsToPausing ∧
  BeginKillSetsRevokingAndClosesAuthority ∧
  HandleKillRejectsDestroyedOrTerminal ∧
  HandlePublishRunningContract ∧
  HandlePublishPausedContract ∧
  PublishDestroyedClosureGuardRejectsUnclosed ∧
  PublishDestroyedMarksDestroyedTerminalAndClosed ∧
  HandlePublishDestroyedContract ∧
  HandlePublishFailureContract ∧
  NotCurrentVmCheckIff ∧
  NotCurrentSlotCheckIff ∧
  AbortDispatchCommandAllowedOnlyPermitsAbortCommands

@[qedup.proof of := V9ControllerStateMachineSafety]
theorem v9_controller_state_machine_safety_ok : V9ControllerStateMachineSafety :=
  ⟨authorized_iff_ok,
   inferred_effect_origin_spec_ok,
   supersede_ready_check_iff_ok,
   begin_pause_transitions_to_pausing_ok,
   begin_kill_sets_revoking_and_closes_authority_ok,
   handle_kill_rejects_destroyed_or_terminal_ok,
   handle_publish_running_contract_ok,
   handle_publish_paused_contract_ok,
   publish_destroyed_closure_guard_rejects_unclosed_ok,
   publish_destroyed_marks_destroyed_terminal_and_closed_ok,
   handle_publish_destroyed_contract_ok,
   handle_publish_failure_contract_ok,
   not_current_vm_check_iff_ok,
   not_current_slot_check_iff_ok,
   abort_dispatch_command_allowed_only_permits_abort_commands_ok⟩

/-- V6 `sandbox-runtime` physical retirement manifest, birth-identity anti-reuse, claim-dir,
and observation completeness invariants (`L3:KernelProved`, 0 external axioms). -/
@[qedup.property id := "v9_runtime_retirement_safety",
  uses := [
    "unit:sandbox_runtime::retirement_plan#claim_dir_identity_matches_iff",
    "unit:sandbox_runtime::retirement_plan#retired_file_birth_matches_iff",
    "unit:sandbox_runtime::retirement_plan#retired_file_entry_valid_iff",
    "unit:sandbox_runtime::retirement_plan#permits_unlaunched_namespace_absence_iff",
    "unit:sandbox_runtime::retirement_plan#validate_retirement_manifest_iff",
    "unit:sandbox_runtime::retirement_plan#retirement_paths_absent_iff",
    "unit:sandbox_runtime::retirement_plan#namespace_holder_matches_iff",
    "unit:sandbox_runtime::retirement_plan#retirement_physical_clear_iff",
    "unit:sandbox_runtime::retirement_plan#retirement_observation_ok_iff",
    "unit:sandbox_runtime::retirement_plan#permits_released_save_backing_iff",
    "unit:sandbox_runtime::retirement_plan#checked_record_read_limit_bounds",
    "unit:sandbox_runtime::retirement_plan#checked_u64_from_usize_bounds",
    "unit:sandbox_runtime::retirement_plan#base_template_never_retired"
  ],
  stack := "pure_lean"]
def V9RuntimeRetirementSafety : Prop :=
  ClaimDirIdentityMatchesIff ∧
  RetiredFileBirthMatchesIff ∧
  RetiredFileEntryValidIff ∧
  PermitsUnlaunchedNamespaceAbsenceIff ∧
  ValidateRetirementManifestIff ∧
  RetirementPathsAbsentIff ∧
  NamespaceHolderMatchesIff ∧
  RetirementPhysicalClearIff ∧
  RetirementObservationOkIff ∧
  PermitsReleasedSaveBackingIff ∧
  CheckedRecordReadLimitBounds ∧
  CheckedU64FromUsizeBounds ∧
  BaseTemplateNeverRetired

@[qedup.proof of := V9RuntimeRetirementSafety]
theorem v9_runtime_retirement_safety_ok : V9RuntimeRetirementSafety :=
  ⟨claim_dir_identity_matches_iff_ok,
   retired_file_birth_matches_iff_ok,
   retired_file_entry_valid_iff_ok,
   permits_unlaunched_namespace_absence_iff_ok,
   validate_retirement_manifest_iff_ok,
   retirement_paths_absent_iff_ok,
   namespace_holder_matches_iff_ok,
   retirement_physical_clear_iff_ok,
   retirement_observation_ok_iff_ok,
   permits_released_save_backing_iff_ok,
   checked_record_read_limit_bounds_ok,
   checked_u64_from_usize_bounds_ok,
   base_template_never_retired_ok⟩

/-- Cross-layer Mode 2 -> Mode 1 `Promote` pure state-machine safety, deletion-order
enforcement, exhaustive crash recovery, and zero-loss inductive invariant (`L3:KernelProved`,
0 external axioms). -/
@[qedup.property id := "v9_promote_safety",
  uses := [
    "unit:controller_core::promote#begin_promote_pin_winner_spec",
    "unit:controller_core::promote#begin_promote_mode1_apply_spec",
    "unit:controller_core::promote#commit_promote_mode1_spec",
    "unit:controller_core::promote#decide_promote_delete_mode2_winner_iff",
    "unit:controller_core::promote#settle_promote_delete_winner_spec",
    "unit:controller_core::promote#recover_promote_after_crash_exhaustive",
    "unit:controller_core::promote#winner_recoverable_before_or_after_crash"
  ],
  stack := "pure_lean"]
def V9PromoteSafety : Prop :=
  BeginPromotePinWinnerSpec ∧
  BeginPromoteMode1ApplySpec ∧
  CommitPromoteMode1Spec ∧
  DecidePromoteDeleteMode2WinnerIff ∧
  SettlePromoteDeleteWinnerSpec ∧
  RecoverPromoteAfterCrashExhaustive ∧
  WinnerRecoverableBeforeOrAfterCrash

@[qedup.proof of := V9PromoteSafety]
theorem v9_promote_safety_ok : V9PromoteSafety :=
  ⟨begin_promote_pin_winner_spec_ok,
   begin_promote_mode1_apply_spec_ok,
   commit_promote_mode1_spec_ok,
   decide_promote_delete_mode2_winner_iff_ok,
   settle_promote_delete_winner_spec_ok,
   recover_promote_after_crash_exhaustive_ok,
   winner_recoverable_before_or_after_crash_ok⟩

/-- V4 `sandbox-controller-core` remaining state machine (effect dispatch/timeout, scheduler
abort-prepare, C7 Create/Resume abort coverage, worker fences, workflow reclamation & H6 pause
step) (`L3:KernelProved`, 0 external axioms). -/
@[qedup.property id := "v9_controller_workflow_effects_safety",
  uses := [
    "unit:controller_core::workflow_effects#command_result_present_iff",
    "unit:controller_core::workflow_effects#effect_outcome_valid_iff",
    "unit:controller_core::workflow_effects#is_startup_command_iff",
    "unit:controller_core::workflow_effects#startup_dispatch_revoked_iff",
    "unit:controller_core::workflow_effects#handle_effect_dispatch_contract",
    "unit:controller_core::workflow_effects#handle_effect_timeout_contract",
    "unit:controller_core::workflow_effects#stoppable_vm_status_iff",
    "unit:controller_core::workflow_effects#handle_schedule_abort_prepare_contract",
    "unit:controller_core::workflow_effects#prepare_abort_dispatch_allowed_iff",
    "unit:controller_core::workflow_effects#startup_effect_in_current_abort_iff",
    "unit:controller_core::workflow_effects#activation_in_current_abort_iff",
    "unit:controller_core::workflow_effects#activation_stop_iff",
    "unit:controller_core::workflow_effects#activation_stop_covered_iff",
    "unit:controller_core::workflow_effects#fence_can_advance_iff",
    "unit:controller_core::workflow_effects#revocation_phase_iff",
    "unit:controller_core::workflow_effects#operation_is_compensating_iff",
    "unit:controller_core::workflow_effects#vm_reclaimed_iff",
    "unit:controller_core::workflow_effects#slot_reclaimed_iff",
    "unit:controller_core::workflow_effects#vm_needs_stop_iff",
    "unit:controller_core::workflow_effects#pause_step_h6_contract"
  ],
  stack := "pure_lean"]
def V9ControllerWorkflowEffectsSafety : Prop :=
  CommandResultPresentIff ∧
  EffectOutcomeValidIff ∧
  IsStartupCommandIff ∧
  StartupDispatchRevokedIff ∧
  HandleEffectDispatchContract ∧
  HandleEffectTimeoutContract ∧
  StoppableVmStatusIff ∧
  HandleScheduleAbortPrepareContract ∧
  PrepareAbortDispatchAllowedIff ∧
  StartupEffectInCurrentAbortIff ∧
  ActivationInCurrentAbortIff ∧
  ActivationStopIff ∧
  ActivationStopCoveredIff ∧
  FenceCanAdvanceIff ∧
  RevocationPhaseIff ∧
  OperationIsCompensatingIff ∧
  VmReclaimedIff ∧
  SlotReclaimedIff ∧
  VmNeedsStopIff ∧
  PauseStepH6Contract

@[qedup.proof of := V9ControllerWorkflowEffectsSafety]
theorem v9_controller_workflow_effects_safety_ok : V9ControllerWorkflowEffectsSafety :=
  ⟨command_result_present_iff_ok,
   effect_outcome_valid_iff_ok,
   is_startup_command_iff_ok,
   startup_dispatch_revoked_iff_ok,
   handle_effect_dispatch_contract_ok,
   handle_effect_timeout_contract_ok,
   stoppable_vm_status_iff_ok,
   handle_schedule_abort_prepare_contract_ok,
   prepare_abort_dispatch_allowed_iff_ok,
   startup_effect_in_current_abort_iff_ok,
   activation_in_current_abort_iff_ok,
   activation_stop_iff_ok,
   activation_stop_covered_iff_ok,
   fence_can_advance_iff_ok,
   revocation_phase_iff_ok,
   operation_is_compensating_iff_ok,
   vm_reclaimed_iff_ok,
   slot_reclaimed_iff_ok,
   vm_needs_stop_iff_ok,
   pause_step_h6_contract_ok⟩

/-- V1 `sandproof-center-core` lifecycle validation, renewal confirmation, resume placement,
and unloaded capture progression guards (`L3:KernelProved`, 0 external axioms). -/
@[qedup.property id := "v9_center_lifecycle_state_safety",
  uses := [
    "unit:center_core::lifecycle_state#valid_predecessor_effective_end_exact",
    "unit:center_core::lifecycle_state#valid_unload_observation_lifetime_exact",
    "unit:center_core::lifecycle_state#valid_renew_followup_core_exact",
    "unit:center_core::lifecycle_state#valid_create_record_core_exact",
    "unit:center_core::lifecycle_state#valid_create_refusal_session_exact",
    "unit:center_core::lifecycle_state#valid_version_link_fields_exact",
    "unit:center_core::lifecycle_state#valid_renewal_checkpoint_core_exact",
    "unit:center_core::lifecycle_state#decide_confirm_renewal_exact",
    "unit:center_core::lifecycle_state#resume_node_reachable_exact",
    "unit:center_core::lifecycle_state#resume_node_fits_free_exact",
    "unit:center_core::lifecycle_state#next_capture_step_exact",
    "unit:center_core::lifecycle_state#next_capture_value_exact",
    "unit:center_core::lifecycle_state#resumed_renew_facts_match_prior_exact",
    "unit:center_core::lifecycle_state#permits_unload_record_clock_domain_exact",
    "unit:center_core::lifecycle_state#permits_followup_operation_slot_exact"
  ],
  stack := "pure_lean"]
def V9CenterLifecycleStateSafety : Prop :=
  ValidPredecessorEffectiveEndExact ∧
  ValidUnloadObservationLifetimeExact ∧
  ValidRenewFollowupCoreExact ∧
  ValidCreateRecordCoreExact ∧
  ValidCreateRefusalSessionExact ∧
  ValidVersionLinkFieldsExact ∧
  ValidRenewalCheckpointCoreExact ∧
  DecideConfirmRenewalExact ∧
  ResumeNodeReachableExact ∧
  ResumeNodeFitsFreeExact ∧
  NextCaptureStepExact ∧
  NextCaptureValueExact ∧
  ResumedRenewFactsMatchPriorExact ∧
  PermitsUnloadRecordClockDomainExact ∧
  PermitsFollowupOperationSlotExact

@[qedup.proof of := V9CenterLifecycleStateSafety]
theorem v9_center_lifecycle_state_safety_ok : V9CenterLifecycleStateSafety :=
  ⟨valid_predecessor_effective_end_exact_ok,
   valid_unload_observation_lifetime_exact_ok,
   valid_renew_followup_core_exact_ok,
   valid_create_record_core_exact_ok,
   valid_create_refusal_session_exact_ok,
   valid_version_link_fields_exact_ok,
   valid_renewal_checkpoint_core_exact_ok,
   decide_confirm_renewal_exact_ok,
   resume_node_reachable_exact_ok,
   resume_node_fits_free_exact_ok,
   next_capture_step_exact_ok,
   next_capture_value_exact_ok,
   resumed_renew_facts_match_prior_exact_ok,
   permits_unload_record_clock_domain_exact_ok,
   permits_followup_operation_slot_exact_ok⟩

/-- V5 `sandproof-controller-service` lifecycle inbox bounds, SQLite row/codec guards,
native retirement readiness, full-capture reservation, and local access/checkpoint routing
(`L3:KernelProved`, 0 external axioms). -/
@[qedup.property id := "v9_controller_lifecycle_inbox_safety",
  uses := [
    "unit:controller_service::lifecycle_inbox#config_bounds_valid_iff",
    "unit:controller_service::lifecycle_inbox#retention_slot_decision_classified",
    "unit:controller_service::lifecycle_inbox#sessions_conflict_iff",
    "unit:controller_service::lifecycle_inbox#sql_i64_iff",
    "unit:controller_service::lifecycle_inbox#source_work_rows_valid_iff",
    "unit:controller_service::lifecycle_inbox#inbox_row_bounds_valid_iff",
    "unit:controller_service::lifecycle_inbox#compute_charged_bytes_classified",
    "unit:controller_service::lifecycle_inbox#permits_native_retirement_ready_iff",
    "unit:controller_service::lifecycle_inbox#native_retirement_receipt_valid_iff",
    "unit:controller_service::lifecycle_inbox#full_capture_reservation_iff",
    "unit:controller_service::lifecycle_inbox#unload_cleanup_matches_capture_iff",
    "unit:controller_service::lifecycle_inbox#native_post_continuation_readiness_classified",
    "unit:controller_service::lifecycle_inbox#decide_lifecycle_local_access_classified",
    "unit:controller_service::lifecycle_inbox#decide_checkpoint_route_classified",
    "unit:controller_service::lifecycle_inbox#decide_lifecycle_capacity_slots_exact",
    "unit:controller_service::lifecycle_inbox#unload_completed_locally_iff"
  ],
  stack := "pure_lean"]
def V9ControllerLifecycleInboxSafety : Prop :=
  ConfigBoundsValidIff ∧
  RetentionSlotDecisionClassified ∧
  SessionsConflictIff ∧
  SqlI64Iff ∧
  SourceWorkRowsValidIff ∧
  InboxRowBoundsValidIff ∧
  ComputeChargedBytesClassified ∧
  PermitsNativeRetirementReadyIff ∧
  NativeRetirementReceiptValidIff ∧
  FullCaptureReservationIff ∧
  UnloadCleanupMatchesCaptureIff ∧
  NativePostContinuationReadinessClassified ∧
  DecideLifecycleLocalAccessClassified ∧
  DecideCheckpointRouteClassified ∧
  DecideLifecycleCapacitySlotsExact ∧
  UnloadCompletedLocallyIff

@[qedup.proof of := V9ControllerLifecycleInboxSafety]
theorem v9_controller_lifecycle_inbox_safety_ok : V9ControllerLifecycleInboxSafety :=
  ⟨config_bounds_valid_iff_ok,
   retention_slot_decision_classified_ok,
   sessions_conflict_iff_ok,
   sql_i64_iff_ok,
   source_work_rows_valid_iff_ok,
   inbox_row_bounds_valid_iff_ok,
   compute_charged_bytes_classified_ok,
   permits_native_retirement_ready_iff_ok,
   native_retirement_receipt_valid_iff_ok,
   full_capture_reservation_iff_ok,
   unload_cleanup_matches_capture_iff_ok,
   native_post_continuation_readiness_classified_ok,
   decide_lifecycle_local_access_classified_ok,
   decide_checkpoint_route_classified_ok,
   decide_lifecycle_capacity_slots_exact_ok,
   unload_completed_locally_iff_ok⟩

/-- V6 `sandbox-runtime` template-snapshot restore ordering state machine (H11: intent before
load, loaded persisted before activate, strict monotonicity) (`L3:KernelProved`, 0 external axioms). -/
@[qedup.property id := "v9_runtime_template_restore_safety",
  uses := [
    "unit:sandbox_runtime::template_restore#validate_template_spec_iff",
    "unit:sandbox_runtime::template_restore#advance_template_restore_exhaustive",
    "unit:sandbox_runtime::template_restore#template_restore_forbids_load_before_intent",
    "unit:sandbox_runtime::template_restore#template_restore_forbids_activate_before_loaded_persisted",
    "unit:sandbox_runtime::template_restore#permits_template_activate_iff",
    "unit:sandbox_runtime::template_restore#template_restore_strictly_monotone"
  ],
  stack := "pure_lean"]
def V9RuntimeTemplateRestoreSafety : Prop :=
  ValidateTemplateSpecIff ∧
  AdvanceTemplateRestoreExhaustive ∧
  TemplateRestoreForbidsLoadBeforeIntent ∧
  TemplateRestoreForbidsActivateBeforeLoadedPersisted ∧
  PermitsTemplateActivateIff ∧
  TemplateRestoreStrictlyMonotone

@[qedup.proof of := V9RuntimeTemplateRestoreSafety]
theorem v9_runtime_template_restore_safety_ok : V9RuntimeTemplateRestoreSafety :=
  ⟨validate_template_spec_iff_ok,
   advance_template_restore_exhaustive_ok,
   template_restore_forbids_load_before_intent_ok,
   template_restore_forbids_activate_before_loaded_persisted_ok,
   permits_template_activate_iff_ok,
   template_restore_strictly_monotone_ok⟩

/-- V5 `sandproof-controller-service` coordinator execution, branch-freeze, unlaunched-abort,
and recovery identity guards (`L3:KernelProved`, 0 external axioms). -/
@[qedup.property id := "v9_controller_coordinator_flow_safety",
  uses := [
    "unit:controller_service::coordinator_flow#decide_branch_freeze_action_exhaustive",
    "unit:controller_service::coordinator_flow#permits_unlaunched_abort_iff",
    "unit:controller_service::coordinator_flow#matches_cleanup_identity_iff",
    "unit:controller_service::coordinator_flow#matches_capture_action_identity_iff",
    "unit:controller_service::coordinator_flow#permits_host_slot_binding_iff",
    "unit:controller_service::coordinator_flow#needs_effect_recovery_iff",
    "unit:controller_service::coordinator_flow#matches_reclaim_target_iff",
    "unit:controller_service::coordinator_flow#permits_workflow_resource_reclaimed_iff",
    "unit:controller_service::coordinator_flow#reconcile_dispatched_post_commit_action_exhaustive",
    "unit:controller_service::coordinator_flow#host_slot_requires_launch_options_iff"
  ],
  stack := "pure_lean"]
def V9ControllerCoordinatorFlowSafety : Prop :=
  DecideBranchFreezeActionExhaustive ∧
  PermitsUnlaunchedAbortIff ∧
  MatchesCleanupIdentityIff ∧
  MatchesCaptureActionIdentityIff ∧
  PermitsHostSlotBindingIff ∧
  NeedsEffectRecoveryIff ∧
  MatchesReclaimTargetIff ∧
  PermitsWorkflowResourceReclaimedIff ∧
  ReconcileDispatchedPostCommitActionExhaustive ∧
  HostSlotRequiresLaunchOptionsIff

@[qedup.proof of := V9ControllerCoordinatorFlowSafety]
theorem v9_controller_coordinator_flow_safety_ok : V9ControllerCoordinatorFlowSafety :=
  ⟨decide_branch_freeze_action_exhaustive_ok,
   permits_unlaunched_abort_iff_ok,
   matches_cleanup_identity_iff_ok,
   matches_capture_action_identity_iff_ok,
   permits_host_slot_binding_iff_ok,
   needs_effect_recovery_iff_ok,
   matches_reclaim_target_iff_ok,
   permits_workflow_resource_reclaimed_iff_ok,
   reconcile_dispatched_post_commit_action_exhaustive_ok,
   host_slot_requires_launch_options_iff_ok⟩

/-- Cold-start host-slot inventory completeness across `sandproof-controller-service`
(`startup_inventory`) and `sandproof-node` (`linux::inventory`), proving exact admission
of all 6 legal WAL lag pairs and 100% launch-option agreement (`L3:KernelProved`,
0 external axioms). -/
@[qedup.property id := "v9_startup_inventory_completeness_safety",
  uses := [
    "unit:controller_service::startup_inventory#host_slot_contexts_equal_iff",
    "unit:controller_service::startup_inventory#classify_slot_record_uniqueness_exhaustive",
    "unit:controller_service::startup_inventory#classify_observed_slot_ownership_exhaustive",
    "unit:controller_service::startup_inventory#audit_host_slot_context_pair_exhaustive",
    "unit:controller_service::startup_inventory#audit_host_slot_context_pair_rejects_non_monotone_and_mismatch",
    "unit:controller_service::startup_inventory#startup_slot_launch_action_exhaustive",
    "unit:controller_service::startup_inventory#audit_observed_slot_state_exhaustive",
    "unit:controller_service::startup_inventory#audit_observed_slot_state_lazy_query_resolves",
    "unit:controller_service::startup_inventory#audit_observed_slot_state_guards_destroyed_and_reclaimed",
    "unit:host_node::inventory#classify_physical_slot_record_exhaustive",
    "unit:host_node::inventory#decide_inventory_launch_lookup_exhaustive",
    "unit:host_node::inventory#node_inventory_launch_agreement",
    "unit:host_node::inventory#crash_startup_admission_completeness",
    "unit:host_node::inventory#crash_startup_admission_completeness_rejects_invalid_lag"
  ],
  stack := "pure_lean"]
def V9StartupInventoryCompletenessSafety : Prop :=
  HostSlotContextsEqualIff ∧
  ClassifySlotRecordUniquenessExhaustive ∧
  ClassifyObservedSlotOwnershipExhaustive ∧
  AuditHostSlotContextPairExhaustive ∧
  AuditHostSlotContextPairRejectsNonMonotoneAndMismatch ∧
  StartupSlotLaunchActionExhaustive ∧
  AuditObservedSlotStateExhaustive ∧
  AuditObservedSlotStateLazyQueryResolves ∧
  AuditObservedSlotStateGuardsDestroyedAndReclaimed ∧
  ClassifyPhysicalSlotRecordExhaustive ∧
  DecideInventoryLaunchLookupExhaustive ∧
  NodeInventoryLaunchAgreement ∧
  CrashStartupAdmissionCompleteness ∧
  CrashStartupAdmissionCompletenessRejectsInvalidLag

@[qedup.proof of := V9StartupInventoryCompletenessSafety]
theorem v9_startup_inventory_completeness_safety_ok : V9StartupInventoryCompletenessSafety :=
  ⟨host_slot_contexts_equal_iff_ok,
   classify_slot_record_uniqueness_exhaustive_ok,
   classify_observed_slot_ownership_exhaustive_ok,
   audit_host_slot_context_pair_exhaustive_ok,
   audit_host_slot_context_pair_rejects_non_monotone_and_mismatch_ok,
   startup_slot_launch_action_exhaustive_ok,
   audit_observed_slot_state_exhaustive_ok,
   audit_observed_slot_state_lazy_query_resolves_ok,
   audit_observed_slot_state_guards_destroyed_and_reclaimed_ok,
   classify_physical_slot_record_exhaustive_ok,
   decide_inventory_launch_lookup_exhaustive_ok,
   node_inventory_launch_agreement_ok,
   crash_startup_admission_completeness_ok,
   crash_startup_admission_completeness_rejects_invalid_lag_ok⟩

/-- All-12-command `Dispatched` crash-dispatch routing table across `execution.rs` and
`recovery.rs` (`L3:KernelProved`, 0 external axioms). -/
@[qedup.property id := "v9_crash_dispatch_routing_safety",
  uses := [
    "unit:controller_service::crash_dispatch#open_fence_crash_route_exhaustive",
    "unit:controller_service::crash_dispatch#terminal_fence_crash_route_exhaustive",
    "unit:controller_service::crash_dispatch#prepare_vm_crash_route_exhaustive",
    "unit:controller_service::crash_dispatch#configure_network_deny_all_crash_route_exhaustive",
    "unit:controller_service::crash_dispatch#configure_network_ipv4_crash_route_exhaustive",
    "unit:controller_service::crash_dispatch#configure_network_static_allowlist_rejected_iff",
    "unit:controller_service::crash_dispatch#activate_vm_crash_route_exhaustive",
    "unit:controller_service::crash_dispatch#freeze_vm_crash_route_exhaustive",
    "unit:controller_service::crash_dispatch#apply_file_policy_crash_route_exhaustive",
    "unit:controller_service::crash_dispatch#seal_snapshot_crash_route_exhaustive",
    "unit:controller_service::crash_dispatch#commit_snapshot_crash_route_exhaustive",
    "unit:controller_service::crash_dispatch#stop_vm_crash_route_exhaustive",
    "unit:controller_service::crash_dispatch#abort_prepare_crash_route_exhaustive",
    "unit:controller_service::crash_dispatch#cleanup_vm_and_slot_crash_route_exhaustive",
    "unit:controller_service::crash_dispatch#no_unsafe_redispatch",
    "unit:controller_service::crash_dispatch#deny_all_and_file_policy_always_observe_only",
    "unit:controller_service::crash_dispatch#terminal_startup_never_resumed_or_reclaimed",
    "unit:controller_service::crash_dispatch#post_commit_and_terminal_cleanup_exact",
    "unit:controller_service::crash_dispatch#startup_commands_crash_progress",
    "unit:controller_service::crash_dispatch#pause_and_terminal_commands_crash_progress",
    "unit:controller_service::crash_dispatch#all12_commands_crash_progress"
  ],
  stack := "pure_lean"]
def V9CrashDispatchRoutingSafety : Prop :=
  OpenFenceCrashRouteExhaustive ∧
  TerminalFenceCrashRouteExhaustive ∧
  PrepareVmCrashRouteExhaustive ∧
  ConfigureNetworkDenyAllCrashRouteExhaustive ∧
  ConfigureNetworkIpv4CrashRouteExhaustive ∧
  ConfigureNetworkStaticAllowlistRejectedIff ∧
  ActivateVmCrashRouteExhaustive ∧
  FreezeVmCrashRouteExhaustive ∧
  ApplyFilePolicyCrashRouteExhaustive ∧
  SealSnapshotCrashRouteExhaustive ∧
  CommitSnapshotCrashRouteExhaustive ∧
  StopVmCrashRouteExhaustive ∧
  AbortPrepareCrashRouteExhaustive ∧
  CleanupVmAndSlotCrashRouteExhaustive ∧
  NoUnsafeRedispatch ∧
  DenyAllAndFilePolicyAlwaysObserveOnly ∧
  TerminalStartupNeverResumedOrReclaimed ∧
  PostCommitAndTerminalCleanupExact ∧
  StartupCommandsCrashProgress ∧
  PauseAndTerminalCommandsCrashProgress ∧
  All12CommandsCrashProgress

@[qedup.proof of := V9CrashDispatchRoutingSafety]
theorem v9_crash_dispatch_routing_safety_ok : V9CrashDispatchRoutingSafety :=
  ⟨open_fence_crash_route_exhaustive_ok,
   terminal_fence_crash_route_exhaustive_ok,
   prepare_vm_crash_route_exhaustive_ok,
   configure_network_deny_all_crash_route_exhaustive_ok,
   configure_network_ipv4_crash_route_exhaustive_ok,
   configure_network_static_allowlist_rejected_iff_ok,
   activate_vm_crash_route_exhaustive_ok,
   freeze_vm_crash_route_exhaustive_ok,
   apply_file_policy_crash_route_exhaustive_ok,
   seal_snapshot_crash_route_exhaustive_ok,
   commit_snapshot_crash_route_exhaustive_ok,
   stop_vm_crash_route_exhaustive_ok,
   abort_prepare_crash_route_exhaustive_ok,
   cleanup_vm_and_slot_crash_route_exhaustive_ok,
   no_unsafe_redispatch_ok,
   deny_all_and_file_policy_always_observe_only_ok,
   terminal_startup_never_resumed_or_reclaimed_ok,
   post_commit_and_terminal_cleanup_exact_ok,
   startup_commands_crash_progress_ok,
   pause_and_terminal_commands_crash_progress_ok,
   all12_commands_crash_progress_ok⟩

/-- `sandproof-host-service` scheduler quiescence, non-empty progress, drain priority,
and maintenance non-self-wake invariants (`L3:KernelProved`, 0 external axioms). -/
@[qedup.property id := "v9_host_scheduler_safety",
  uses := [
    "unit:host_service::scheduler#sandbox_needs_scheduling_iff",
    "unit:host_service::scheduler#classify_candidate_exhaustive",
    "unit:host_service::scheduler#decide_scheduler_tick_sleep_iff",
    "unit:host_service::scheduler#decide_scheduler_tick_drain_iff",
    "unit:host_service::scheduler#decide_scheduler_tick_dispatch_iff",
    "unit:host_service::scheduler#scheduler_quiescence",
    "unit:host_service::scheduler#scheduler_progress",
    "unit:host_service::scheduler#scheduler_drain_priority_and_non_starvation",
    "unit:host_service::scheduler#decide_worker_wake_exhaustive",
    "unit:host_service::scheduler#maintenance_never_self_wakes"
  ],
  stack := "pure_lean"]
def V9HostSchedulerSafety : Prop :=
  SandboxNeedsSchedulingIff ∧
  ClassifyCandidateExhaustive ∧
  DecideSchedulerTickSleepIff ∧
  DecideSchedulerTickDrainIff ∧
  DecideSchedulerTickDispatchIff ∧
  SchedulerQuiescence ∧
  SchedulerProgress ∧
  SchedulerDrainPriorityAndNonStarvation ∧
  DecideWorkerWakeExhaustive ∧
  MaintenanceNeverSelfWakes

@[qedup.proof of := V9HostSchedulerSafety]
theorem v9_host_scheduler_safety_ok : V9HostSchedulerSafety :=
  ⟨sandbox_needs_scheduling_iff_ok,
   classify_candidate_exhaustive_ok,
   decide_scheduler_tick_sleep_iff_ok,
   decide_scheduler_tick_drain_iff_ok,
   decide_scheduler_tick_dispatch_iff_ok,
   scheduler_quiescence_ok,
   scheduler_progress_ok,
   scheduler_drain_priority_and_non_starvation_ok,
   decide_worker_wake_exhaustive_ok,
   maintenance_never_self_wakes_ok⟩

/-- `sandproof-node` fresh-empty prewarmed slot pool & template fast-create eligibility
invariants (`L3:KernelProved`, 0 external axioms). -/
@[qedup.property id := "v9_host_prewarm_pool_safety",
  uses := [
    "unit:host_node::prewarm_pool#prewarm_claim_exhaustive",
    "unit:host_node::prewarm_pool#prewarm_never_reuses_dirty_tenant_slot",
    "unit:host_node::prewarm_pool#prewarm_rejects_stale_boot_or_epoch",
    "unit:host_node::prewarm_pool#prewarm_replenish_bounded_and_quiescent",
    "unit:host_node::prewarm_pool#prewarm_startup_reclaim_safety",
    "unit:host_node::prewarm_pool#prewarm_and_durable_inventory_disjoint",
    "unit:host_node::prewarm_pool#template_fast_create_eligibility_iff"
  ],
  stack := "pure_lean"]
def V9HostPrewarmPoolSafety : Prop :=
  PrewarmClaimExhaustive ∧
  PrewarmNeverReusesDirtyTenantSlot ∧
  PrewarmRejectsStaleBootOrEpoch ∧
  PrewarmReplenishBoundedAndQuiescent ∧
  PrewarmStartupReclaimSafety ∧
  PrewarmAndDurableInventoryDisjoint ∧
  TemplateFastCreateEligibilityIff

@[qedup.proof of := V9HostPrewarmPoolSafety]
theorem v9_host_prewarm_pool_safety_ok : V9HostPrewarmPoolSafety :=
  ⟨prewarm_claim_exhaustive_ok,
   prewarm_never_reuses_dirty_tenant_slot_ok,
   prewarm_rejects_stale_boot_or_epoch_ok,
   prewarm_replenish_bounded_and_quiescent_ok,
   prewarm_startup_reclaim_safety_ok,
   prewarm_and_durable_inventory_disjoint_ok,
   template_fast_create_eligibility_iff_ok⟩

/-- Top-level pure `L3:KernelProved` master theorem covering Mode 1 crash-resilient
pause/unload/restore (`LC-G1..G4`, bounded transition-state liveness, M1–M3, V1/V2/V3/V4/V5/V6/V8,
center dispatch routing, protocol invariants, main controller state machine, cross-layer `Promote`,
DeltaBox kernel-mode guards, V4/V6 terminal cleanup & physical retirement, and genuine
stuttering refinement trace safety) and Mode 2 `sandproof-branchd` multi-branch token/path/process
isolation across 11 verified crates. -/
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
    "prop:system_composition_v9#v9_deltabox_and_cleanup_safety",
    "prop:system_composition_v9#v9_protocol_lifecycle_safety",
    "prop:system_composition_v9#v9_center_service_dispatch_safety",
    "prop:system_composition_v9#v9_controller_state_machine_safety",
    "prop:system_composition_v9#v9_runtime_retirement_safety",
    "prop:system_composition_v9#v9_promote_safety",
    "prop:system_composition_v9#v9_controller_workflow_effects_safety",
    "prop:system_composition_v9#v9_center_lifecycle_state_safety",
    "prop:system_composition_v9#v9_controller_lifecycle_inbox_safety",
    "prop:system_composition_v9#v9_runtime_template_restore_safety",
    "prop:system_composition_v9#v9_controller_coordinator_flow_safety",
    "prop:system_composition_v9#v9_startup_inventory_completeness_safety",
    "prop:system_composition_v9#v9_crash_dispatch_routing_safety",
    "prop:cross_service_liveness::cross_service_liveness#cross_service_liveness_master",
    "prop:system_composition_v9#v9_host_scheduler_safety",
    "prop:system_composition_v9#v9_host_prewarm_pool_safety"
  ],
  stack := "pure_lean"]
def V9SystemCompositionMaster : Prop :=
  (LC_G1_StateContinuity ∧ LC_G2_UniqueExecution ∧ LC_G3_SafeMaterialRetention ∧
   LC_G4_DestroyAbsorbingAndMonotone ∧
   LC_Liveness_PausingExitsInOneStep ∧ LC_Liveness_PausedCanResume) ∧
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
  V9DeltaBoxAndCleanupSafety ∧
  V9ProtocolLifecycleSafety ∧
  V9CenterServiceDispatchSafety ∧
  V9ControllerStateMachineSafety ∧
  V9RuntimeRetirementSafety ∧
  V9PromoteSafety ∧
  V9ControllerWorkflowEffectsSafety ∧
  V9CenterLifecycleStateSafety ∧
  V9ControllerLifecycleInboxSafety ∧
  V9RuntimeTemplateRestoreSafety ∧
  V9ControllerCoordinatorFlowSafety ∧
  V9StartupInventoryCompletenessSafety ∧
  V9CrashDispatchRoutingSafety ∧
  CrossServiceLivenessMaster ∧
  V9HostSchedulerSafety ∧
  V9HostPrewarmPoolSafety

@[qedup.proof of := V9SystemCompositionMaster]
theorem v9_system_composition_master_ok : V9SystemCompositionMaster :=
  ⟨⟨lc_g1_state_continuity_ok, lc_g2_unique_execution_ok, lc_g3_safe_material_retention_ok,
    lc_g4_destroy_absorbing_and_monotone_ok,
    lc_liveness_pausing_exits_in_one_step_ok, lc_liveness_paused_can_resume_ok⟩,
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
   v9_deltabox_and_cleanup_safety_ok,
   v9_protocol_lifecycle_safety_ok,
   v9_center_service_dispatch_safety_ok,
   v9_controller_state_machine_safety_ok,
   v9_runtime_retirement_safety_ok,
   v9_promote_safety_ok,
   v9_controller_workflow_effects_safety_ok,
   v9_center_lifecycle_state_safety_ok,
   v9_controller_lifecycle_inbox_safety_ok,
   v9_runtime_template_restore_safety_ok,
   v9_controller_coordinator_flow_safety_ok,
   v9_startup_inventory_completeness_safety_ok,
   v9_crash_dispatch_routing_safety_ok,
   cross_service_liveness_master_ok,
   v9_host_scheduler_safety_ok,
   v9_host_prewarm_pool_safety_ok⟩

end Proofs.Properties.SystemCompositionV9
