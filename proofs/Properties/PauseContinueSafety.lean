import Qedup
import Proofs.Models.LifecycleKernel
import Proofs.Units.ControllerCore.PauseContinue.Proof.PauseContinue
import Proofs.Units.ControllerCore.PauseCommit.Proof.PauseCommit
import Proofs.Units.ControllerService.FullCapture.Proof.FullCapture
import Proofs.Units.CenterCore.Transitions.Proof.Transitions

/-!
# V9 Cross-Module Composition: Pause / Continue Safety (`LC-G1`) & Counterexample M1

Composes verified L3 units across V4 (`sandbox-controller-core`), V5 (`sandproof-controller-service`),
V1 (`sandproof-center-core`), and `Models.LifecycleKernel`:
- Pause failure preserves original `phase`, `terminal`, and live `current_vm` (V4 `PauseContinue`),
  revokes unregistered capture so `may_stop_original = false` (V4 `PauseContinue`), and blocks
  non-terminal `StopVm`/`CleanupVm`/`CleanupSlot` while capture is unfinished (V5 `FullCapture`).
- Stopping the original VM in `Phase.Pausing` requires an exact `may_stop_original` permit
  (V4 `PauseCommit`), and publishing `Unloaded` requires `Paused` + `current_vm = none` (V5)
  plus exact 4-field lifetime preservation in V1 Center (`Transitions`).
- Abstract kernel inductive step preserves `StateContinuityInv` (`LC-G1`).
-/

namespace Proofs.Properties.PauseContinueSafety

open Proofs.Models.LifecycleKernel
open Proofs.Units.ControllerCore.PauseContinue
open Proofs.Units.ControllerCore.PauseCommit
open Proofs.Units.ControllerService.FullCapture
open Proofs.Units.CenterCore.Transitions

/-- Cross-module `LC-G1` pause/continue safety composition across V4, V5, V1, and `LifecycleKernel`. -/
@[qedup.property id := "v9_pause_continue_safety",
  uses := [
    "model:lifecycle_kernel#lc_g1_state_continuity",
    "unit:controller_core::pause_continue#pause_compensation_preserves_phase_and_vm",
    "unit:controller_core::pause_continue#ordinary_failure_revokes_unregistered_capture",
    "unit:controller_core::pause_continue#ordinary_failure_preserves_registered_capture",
    "unit:controller_core::pause_commit#capture_handoff_accepted_cannot_stop",
    "unit:controller_core::pause_commit#capture_handoff_may_stop_iff",
    "unit:controller_core::pause_commit#capture_handoff_observe_after_revoked_cannot_stop",
    "unit:controller_core::pause_commit#commit_snapshot_rejects_wrong_phase",
    "unit:controller_core::pause_commit#stop_vm_pausing_requires_stop_permit",
    "unit:controller_service::full_capture#permits_protected_dispatch_blocks_nonterminal_teardown",
    "unit:controller_service::full_capture#permits_capture_after_end_blocks_freeze_and_seal",
    "unit:controller_service::full_capture#row_ready_for_unloaded_requires_paused_stopped_and_capture",
    "unit:center_core::transitions#unload_outcome_lifetime_valid_unloaded_iff"
  ],
  stack := "pure_lean"]
def V9PauseContinueSafety : Prop :=
  LC_G1_StateContinuity ∧
  PauseCompensationPreservesPhaseAndVm ∧
  OrdinaryFailureRevokesUnregisteredCapture ∧
  OrdinaryFailurePreservesRegisteredCapture ∧
  CaptureHandoffAcceptedCannotStop ∧
  CaptureHandoffMayStopIff ∧
  CaptureHandoffObserveAfterRevokedCannotStop ∧
  CommitSnapshotRejectsWrongPhase ∧
  StopVmPausingRequiresStopPermit ∧
  PermitsProtectedDispatchBlocksNonterminalTeardown ∧
  PermitsCaptureAfterEndBlocksFreezeAndSeal ∧
  RowReadyForUnloadedRequiresPausedStoppedAndCapture ∧
  UnloadOutcomeLifetimeValidUnloadedIff

@[qedup.proof of := V9PauseContinueSafety]
theorem v9_pause_continue_safety_ok : V9PauseContinueSafety :=
  ⟨lc_g1_state_continuity_ok,
   pause_compensation_preserves_phase_and_vm_ok,
   ordinary_failure_revokes_unregistered_capture_ok,
   ordinary_failure_preserves_registered_capture_ok,
   capture_handoff_accepted_cannot_stop_ok,
   capture_handoff_may_stop_iff_ok,
   capture_handoff_observe_after_revoked_cannot_stop_ok,
   commit_snapshot_rejects_wrong_phase_ok,
   stop_vm_pausing_requires_stop_permit_ok,
   permits_protected_dispatch_blocks_nonterminal_teardown_ok,
   permits_capture_after_end_blocks_freeze_and_seal_ok,
   row_ready_for_unloaded_requires_paused_stopped_and_capture_ok,
   unload_outcome_lifetime_valid_unloaded_iff_ok⟩

/-- Formal rejection of Counterexample M1 (both M1-a premature revocation on pause failure and
M1-b premature stop of the original VM without a registered stop permit). -/
@[qedup.property id := "v9_counterexample_m1_rejected",
  uses := [
    "unit:controller_core::pause_continue#pause_compensation_preserves_phase_and_vm",
    "unit:controller_core::pause_continue#non_pause_compensation_revokes_and_terminates",
    "unit:controller_core::pause_commit#stop_vm_pausing_requires_stop_permit",
    "unit:controller_service::full_capture#permits_protected_dispatch_blocks_nonterminal_teardown"
  ],
  stack := "pure_lean"]
def V9CounterexampleM1Rejected : Prop :=
  PauseCompensationPreservesPhaseAndVm ∧
  NonPauseCompensationRevokesAndTerminates ∧
  StopVmPausingRequiresStopPermit ∧
  PermitsProtectedDispatchBlocksNonterminalTeardown

@[qedup.proof of := V9CounterexampleM1Rejected]
theorem v9_counterexample_m1_rejected_ok : V9CounterexampleM1Rejected :=
  ⟨pause_compensation_preserves_phase_and_vm_ok,
   non_pause_compensation_revokes_and_terminates_ok,
   stop_vm_pausing_requires_stop_permit_ok,
   permits_protected_dispatch_blocks_nonterminal_teardown_ok⟩

end Proofs.Properties.PauseContinueSafety
