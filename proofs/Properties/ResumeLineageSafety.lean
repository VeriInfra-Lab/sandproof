import Qedup
import Proofs.Models.LifecycleKernel
import Proofs.Models.RestoreLineage
import Proofs.Units.ControllerCore.Resume.Proof.Resume
import Proofs.Units.ControllerService.RestoreClaim.Proof.RestoreClaim
import Proofs.Units.CenterCore.Leaf.Proof.Leaf
import Proofs.Units.CenterCore.Transitions.Proof.Transitions
import Proofs.Units.CenterStore.Ledger.Proof.Ledger
import Proofs.Units.CenterStore.Authority.Proof.Authority

/-!
# V9 Cross-Module Composition: Unique Execution & Restore Lineage (`LC-G2`) & Counterexample M2

Composes verified L3 units across V1 (`sandbox-center-core`), V2 (`sandbox-center-store`),
V4 (`sandbox-controller-core`), V5 (`sandproof-controller-service`), `Models.RestoreLineage`,
and `Models.LifecycleKernel`:
- Strictly monotone capture lineage ensures no capture ID can ever be resumed twice.
- V2 `RedisLedger` write-fence blocks commits after any unknown transport/health outcome,
  requires full `reconnect → read → reaffirm` before lifting the fence, and requires durable
  `ReaffirmOnly` even on unchanged replay across crash-restart.
- V1 `CenterCore` requires `SessionPhase.Unloaded` and valid lifetime window to admit resume,
  and forbids reverting `StateLost` back to `Observed`.
- V4 `handle_resume` / `begin_resume` rejects down/wrong-phase/terminal/missing-snapshot states
  and closes old authority before starting.
- V5 `decide_activation_claim` enforces a write-once `ActivateVm` barrier and `permits_resume_claim`
  rejects reloading any already-activated claim (rejecting Counterexample M2).
-/

namespace Proofs.Properties.ResumeLineageSafety

open Proofs.Models.LifecycleKernel
open Proofs.Models.RestoreLineage
open Proofs.Units.ControllerCore.Resume
open Proofs.Units.ControllerService.RestoreClaim
open Proofs.Units.CenterCore.Leaf
open Proofs.Units.CenterCore.Transitions
open Proofs.Units.CenterStore.Ledger
open Proofs.Units.CenterStore.Authority

/-- Cross-module `LC-G2` unique-execution & crash-restart restore lineage safety across V1/V2/V4/V5. -/
@[qedup.property id := "v9_resume_lineage_safety",
  uses := [
    "model:lifecycle_kernel#lc_g2_unique_execution",
    "model:restore_lineage#restore_lineage_monotone",
    "model:restore_lineage#restore_lineage_unique",
    "model:restore_lineage#restore_lineage_extracted_protocol_bridge",
    "unit:center_core::leaf#replay_operation_idempotent",
    "unit:center_core::leaf#replay_operation_rejects_conflict",
    "unit:center_core::leaf#sandbox_phase_state_lost_dominates",
    "unit:center_core::transitions#permits_resume_admission_guards",
    "unit:center_core::transitions#decide_resume_observation_state_lost_irreversible",
    "unit:center_core::transitions#decide_resume_observation_lost_vs_observed",
    "unit:center_store::ledger#bounded_write_permits_no_overflow",
    "unit:center_store::ledger#decode_frame_bounds_iff",
    "unit:center_store::ledger#encode_preconditions_guards",
    "unit:center_store::ledger#permits_commit_start_blocks_fenced",
    "unit:center_store::ledger#classify_cas_response_safety",
    "unit:center_store::ledger#next_write_fence_safety",
    "unit:center_store::authority#permits_attach_iff",
    "unit:center_store::authority#permits_commit_guards",
    "unit:center_store::authority#decide_lifecycle_persistence_replay_reaffirms",
    "unit:center_store::authority#recover_lifts_fence_requires_reaffirm",
    "unit:controller_core::resume#handle_resume_rejects_controller_down",
    "unit:controller_core::resume#handle_resume_rejects_wrong_phase",
    "unit:controller_core::resume#handle_resume_rejects_terminal",
    "unit:controller_core::resume#handle_resume_rejects_missing_snapshot",
    "unit:controller_core::resume#begin_resume_sets_starting_and_closes_authority",
    "unit:controller_service::restore_claim#decide_activation_claim_rejects_without_material_use",
    "unit:controller_service::restore_claim#decide_activation_claim_records_first_activation",
    "unit:controller_service::restore_claim#decide_activation_claim_allows_same_replay",
    "unit:controller_service::restore_claim#decide_activation_claim_write_once_barrier",
    "unit:controller_service::restore_claim#decide_activation_claim_allows_non_activate",
    "unit:controller_service::restore_claim#permits_resume_claim_rejects_reloaded_or_ineligible",
    "unit:controller_service::restore_claim#permits_resume_claim_iff"
  ],
  stack := "pure_lean"]
def V9ResumeLineageSafety : Prop :=
  LC_G2_UniqueExecution ∧
  RestoreLineageMonotone ∧
  RestoreLineageUnique ∧
  RestoreLineageExtractedProtocolBridge ∧
  ReplayOperationIdempotent ∧
  ReplayOperationRejectsConflict ∧
  SandboxPhaseStateLostDominates ∧
  PermitsResumeAdmissionGuards ∧
  DecideResumeObservationStateLostIrreversible ∧
  DecideResumeObservationLostVsObserved ∧
  BoundedWritePermitsNoOverflow ∧
  DecodeFrameBoundsIff ∧
  EncodePreconditionsGuards ∧
  PermitsCommitStartBlocksFenced ∧
  ClassifyCasResponseSafety ∧
  NextWriteFenceSafety ∧
  PermitsAttachIff ∧
  PermitsCommitGuards ∧
  DecideLifecyclePersistenceReplayReaffirms ∧
  RecoverLiftsFenceRequiresReaffirm ∧
  HandleResumeRejectsControllerDown ∧
  HandleResumeRejectsWrongPhase ∧
  HandleResumeRejectsTerminal ∧
  HandleResumeRejectsMissingSnapshot ∧
  BeginResumeSetsStartingAndClosesAuthority ∧
  DecideActivationClaimRejectsWithoutMaterialUse ∧
  DecideActivationClaimRecordsFirstActivation ∧
  DecideActivationClaimAllowsSameReplay ∧
  DecideActivationClaimWriteOnceBarrier ∧
  DecideActivationClaimAllowsNonActivate ∧
  PermitsResumeClaimRejectsReloadedOrIneligible ∧
  PermitsResumeClaimIff

@[qedup.proof of := V9ResumeLineageSafety]
theorem v9_resume_lineage_safety_ok : V9ResumeLineageSafety :=
  ⟨lc_g2_unique_execution_ok,
   valid_lineage_resume_captures_strictly_grow,
   valid_lineage_resume_captures_unique,
   restore_lineage_extracted_protocol_bridge_ok,
   replay_operation_idempotent_ok,
   replay_operation_rejects_conflict_ok,
   sandbox_phase_state_lost_dominates_ok,
   permits_resume_admission_guards_ok,
   decide_resume_observation_state_lost_irreversible_ok,
   decide_resume_observation_lost_vs_observed_ok,
   bounded_write_permits_no_overflow_ok,
   decode_frame_bounds_iff_ok,
   encode_preconditions_guards_ok,
   permits_commit_start_blocks_fenced_ok,
   classify_cas_response_safety_ok,
   next_write_fence_safety_ok,
   permits_attach_iff_ok,
   permits_commit_guards_ok,
   decide_lifecycle_persistence_replay_reaffirms_ok,
   recover_lifts_fence_requires_reaffirm_ok,
   handle_resume_rejects_controller_down_ok,
   handle_resume_rejects_wrong_phase_ok,
   handle_resume_rejects_terminal_ok,
   handle_resume_rejects_missing_snapshot_ok,
   begin_resume_sets_starting_and_closes_authority_ok,
   decide_activation_claim_rejects_without_material_use_ok,
   decide_activation_claim_records_first_activation_ok,
   decide_activation_claim_allows_same_replay_ok,
   decide_activation_claim_write_once_barrier_ok,
   decide_activation_claim_allows_non_activate_ok,
   permits_resume_claim_rejects_reloaded_or_ineligible_ok,
   permits_resume_claim_iff_ok⟩

/-- Formal rejection of Counterexample M2 (duplicate activation / split-brain reload after
`MayHaveExecuted` or blind commit under an unlifted unknown-write fence). -/
@[qedup.property id := "v9_counterexample_m2_rejected",
  uses := [
    "model:restore_lineage#restore_lineage_unique",
    "unit:controller_service::restore_claim#decide_activation_claim_write_once_barrier",
    "unit:controller_service::restore_claim#permits_resume_claim_rejects_reloaded_or_ineligible",
    "unit:center_store::ledger#permits_commit_start_blocks_fenced",
    "unit:center_store::authority#recover_lifts_fence_requires_reaffirm"
  ],
  stack := "pure_lean"]
def V9CounterexampleM2Rejected : Prop :=
  RestoreLineageUnique ∧
  DecideActivationClaimWriteOnceBarrier ∧
  PermitsResumeClaimRejectsReloadedOrIneligible ∧
  PermitsCommitStartBlocksFenced ∧
  RecoverLiftsFenceRequiresReaffirm

@[qedup.proof of := V9CounterexampleM2Rejected]
theorem v9_counterexample_m2_rejected_ok : V9CounterexampleM2Rejected :=
  ⟨valid_lineage_resume_captures_unique,
   decide_activation_claim_write_once_barrier_ok,
   permits_resume_claim_rejects_reloaded_or_ineligible_ok,
   permits_commit_start_blocks_fenced_ok,
   recover_lifts_fence_requires_reaffirm_ok⟩

end Proofs.Properties.ResumeLineageSafety
