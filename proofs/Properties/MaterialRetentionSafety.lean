import Qedup
import Proofs.Models.LifecycleKernel
import Proofs.Units.ControllerCore.Proof.SlotsGuard
import Proofs.Units.ControllerCore.Maintenance.Proof.SlotsFull
import Proofs.Units.ControllerService.Retirement.Proof.Retirement
import Proofs.Units.ControllerService.RestoreClaim.Proof.RestoreClaim
import Proofs.Units.ControllerService.InboxAdmission.Proof.InboxAdmission
import Proofs.Units.CenterCore.Leaf.Proof.Leaf
import Proofs.Units.CenterCore.Transitions.Proof.Transitions

/-!
# V9 Cross-Module Composition: Safe Material Retention (`LC-G3`), Historical Unload Safety (`LC-G4` / #1122), & Counterexample M3

Composes verified L3 units across V4 (`sandbox-controller-core` host slots),
V5 (`sandproof-controller-service` retirement, restore mutual exclusion, lifetime admission),
V1 (`sandproof-center-core` unload/terminal/renewal guards), and `Models.LifecycleKernel`:
- Host slot reuse requires `Free` + strictly increasing `VmId` (V4).
- Material release witnesses are write-once, `release::complete` requires producer + consumer when
  restored, `Settled` is immutable, and `Retiring` never clears to `none` (V5).
- Terminal retirement is refused while pins/writer/release are not closed, and `SuccessorAdopted`
  requires completed capture + succeeded `Pause` + closed writer (V5).
- Counterexample M3 (concurrent restore + retirement / premature deletion with open pins) is
  formally rejected by mutual exclusion (`permits_new_restore_record` + `permits_terminal_retirement`).
- `LC-G4` (#1122): historical `Unload` replays cannot revoke a resumed active execution or extend
  its lifetime (`decide_unload_observation` + `compute_running_lifetime` + `normalized_renewal_end`).
-/

namespace Proofs.Properties.MaterialRetentionSafety

open Proofs.Models.LifecycleKernel
open Proofs.Units.ControllerCore
open Proofs.Units.ControllerCore.Maintenance
open Proofs.Units.ControllerService.Retirement
open Proofs.Units.ControllerService.RestoreClaim
open Proofs.Units.ControllerService.InboxAdmission
open Proofs.Units.CenterCore.Leaf
open Proofs.Units.CenterCore.Transitions

/-- Cross-module `LC-G3` safe material retention across V4 host slots, V5 retirement/lifetime,
and `LifecycleKernel`. -/
@[qedup.property id := "v9_material_retention_safety",
  uses := [
    "model:lifecycle_kernel#lc_g3_safe_material_retention",
    "unit:controller_core#slots_bind_requires_free",
    "unit:controller_core#slots_bind_rejects_stale_vm",
    "unit:controller_core#slots_confirm_requires_releasing",
    "unit:controller_core::maintenance#slots_bind_fresh_occupies",
    "unit:controller_core::maintenance#slots_bind_rebind_strictly_newer_occupies",
    "unit:controller_core::maintenance#slots_begin_release_rejects_free",
    "unit:controller_core::maintenance#slots_begin_release_transitions_to_releasing",
    "unit:controller_core::maintenance#slots_confirm_release_transitions_to_free",
    "unit:controller_service::retirement#release_complete_iff",
    "unit:controller_service::retirement#decide_keep_witness_write_once",
    "unit:controller_service::retirement#preserves_saved_facts_settled_stays_settled",
    "unit:controller_service::retirement#preserves_saved_facts_retiring_cannot_clear",
    "unit:controller_service::retirement#permits_terminal_retirement_requires_closure",
    "unit:controller_service::retirement#permits_terminal_retirement_iff",
    "unit:controller_service::retirement#successor_capture_eligible_requires_registered_pause",
    "unit:controller_service::restore_claim#permits_new_restore_record_forbids_retired",
    "unit:controller_service::inbox_admission#compute_running_lifetime_resume_never_refreshes",
    "unit:controller_service::inbox_admission#compute_running_lifetime_resume_rejects_expired",
    "unit:controller_service::inbox_admission#compute_running_lifetime_missing_start_is_corrupt",
    "unit:controller_service::inbox_admission#compute_running_lifetime_create_rejects",
    "unit:controller_service::inbox_admission#compute_running_lifetime_create_refreshes",
    "unit:controller_service::inbox_admission#compute_running_lifetime_rejects_pause_and_kill",
    "unit:center_core::transitions#decide_terminal_observation_guards"
  ],
  stack := "pure_lean"]
def V9MaterialRetentionSafety : Prop :=
  LC_G3_SafeMaterialRetention ∧
  SlotsBindRequiresFree ∧
  SlotsBindRejectsStaleVm ∧
  SlotsConfirmRequiresReleasing ∧
  SlotsBindFreshOccupies ∧
  SlotsBindRebindStrictlyNewerOccupies ∧
  SlotsBeginReleaseRejectsFree ∧
  SlotsBeginReleaseTransitionsToReleasing ∧
  SlotsConfirmReleaseTransitionsToFree ∧
  ReleaseCompleteIff ∧
  DecideKeepWitnessWriteOnce ∧
  PreservesSavedFactsSettledStaysSettled ∧
  PreservesSavedFactsRetiringCannotClear ∧
  PermitsTerminalRetirementRequiresClosure ∧
  PermitsTerminalRetirementIff ∧
  SuccessorCaptureEligibleRequiresRegisteredPause ∧
  PermitsNewRestoreRecordForbidsRetired ∧
  ComputeRunningLifetimeResumeNeverRefreshes ∧
  ComputeRunningLifetimeResumeRejectsExpired ∧
  ComputeRunningLifetimeMissingStartIsCorrupt ∧
  ComputeRunningLifetimeCreateRejects ∧
  ComputeRunningLifetimeCreateRefreshes ∧
  ComputeRunningLifetimeRejectsPauseAndKill ∧
  DecideTerminalObservationGuards

@[qedup.proof of := V9MaterialRetentionSafety]
theorem v9_material_retention_safety_ok : V9MaterialRetentionSafety :=
  ⟨lc_g3_safe_material_retention_ok,
   slots_bind_requires_free_ok,
   slots_bind_rejects_stale_vm_ok,
   slots_confirm_requires_releasing_ok,
   slots_bind_fresh_occupies_ok,
   slots_bind_rebind_strictly_newer_occupies_ok,
   slots_begin_release_rejects_free_ok,
   slots_begin_release_transitions_to_releasing_ok,
   slots_confirm_release_transitions_to_free_ok,
   release_complete_iff_ok,
   decide_keep_witness_write_once_ok,
   preserves_saved_facts_settled_stays_settled_ok,
   preserves_saved_facts_retiring_cannot_clear_ok,
   permits_terminal_retirement_requires_closure_ok,
   permits_terminal_retirement_iff_ok,
   successor_capture_eligible_requires_registered_pause_ok,
   permits_new_restore_record_forbids_retired_ok,
   compute_running_lifetime_resume_never_refreshes_ok,
   compute_running_lifetime_resume_rejects_expired_ok,
   compute_running_lifetime_missing_start_is_corrupt_ok,
   compute_running_lifetime_create_rejects_ok,
   compute_running_lifetime_create_refreshes_ok,
   compute_running_lifetime_rejects_pause_and_kill_ok,
   decide_terminal_observation_guards_ok⟩

/-- Formal rejection of Counterexample M3 (premature material deletion while pins/release are open,
or admitting a restore record after retirement has started). -/
@[qedup.property id := "v9_counterexample_m3_rejected",
  uses := [
    "unit:controller_service::retirement#permits_terminal_retirement_requires_closure",
    "unit:controller_service::retirement#preserves_saved_facts_settled_stays_settled",
    "unit:controller_service::restore_claim#permits_new_restore_record_forbids_retired"
  ],
  stack := "pure_lean"]
def V9CounterexampleM3Rejected : Prop :=
  PermitsTerminalRetirementRequiresClosure ∧
  PreservesSavedFactsSettledStaysSettled ∧
  PermitsNewRestoreRecordForbidsRetired

@[qedup.proof of := V9CounterexampleM3Rejected]
theorem v9_counterexample_m3_rejected_ok : V9CounterexampleM3Rejected :=
  ⟨permits_terminal_retirement_requires_closure_ok,
   preserves_saved_facts_settled_stays_settled_ok,
   permits_new_restore_record_forbids_retired_ok⟩

/-- `LC-G4` (#1122): historical `Unload` replays cannot revoke a post-resume active execution,
mutate saved unload facts, or extend lifetime deadlines. -/
@[qedup.property id := "v9_lc_g4_historical_unload_preserves_active_connection",
  uses := [
    "unit:center_core::transitions#decide_unload_observation_rejects_stale_or_terminating",
    "unit:center_core::transitions#decide_unload_observation_saved_idempotent_or_conflict",
    "unit:center_core::leaf#normalized_renewal_end_clamped",
    "unit:controller_service::inbox_admission#compute_running_lifetime_resume_never_refreshes"
  ],
  stack := "pure_lean"]
def V9LcG4HistoricalUnloadPreservesActiveConnection : Prop :=
  DecideUnloadObservationRejectsStaleOrTerminating ∧
  DecideUnloadObservationSavedIdempotentOrConflict ∧
  NormalizedRenewalEndClamped ∧
  ComputeRunningLifetimeResumeNeverRefreshes

@[qedup.proof of := V9LcG4HistoricalUnloadPreservesActiveConnection]
theorem v9_lc_g4_historical_unload_preserves_active_connection_ok :
    V9LcG4HistoricalUnloadPreservesActiveConnection :=
  ⟨decide_unload_observation_rejects_stale_or_terminating_ok,
   decide_unload_observation_saved_idempotent_or_conflict_ok,
   normalized_renewal_end_clamped_ok,
   compute_running_lifetime_resume_never_refreshes_ok⟩

end Proofs.Properties.MaterialRetentionSafety
