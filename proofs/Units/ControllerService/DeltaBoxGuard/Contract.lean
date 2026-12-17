import Qedup
import Aeneas
import Extracted.SandproofControllerService.Types
import Extracted.SandproofControllerService.Funs

namespace Proofs.Units.ControllerService.DeltaBoxGuard

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.controller.deltabox_guard

/-- **Site 1 Kernel-Mode No-Op (`recording.rs`)**:
When the lifecycle intent is not an `Unload`, OR when in Mode 1 kernel mode
(`has_roster = false`, `branching_registered = false`, `checkpoint_registered = false`),
`decide_recording_unload_hooks` deterministically selects `NoOp` for both DeltaBox hooks. -/
@[qedup.spec id := "decide_recording_unload_kernel_mode_noop", root := "sandproof_controller_service::controller::deltabox_guard::decide_recording_unload_hooks"]
def DecideRecordingUnloadKernelModeNoOp : Prop :=
  ∀ (is_unload has_roster branching_registered checkpoint_registered : Bool),
    (is_unload = false ∨
      (has_roster = false ∧ branching_registered = false ∧ checkpoint_registered = false)) →
    decide_recording_unload_hooks is_unload has_roster branching_registered checkpoint_registered =
      ok {
        branch := RecordingUnloadBranchAction.NoOp,
        material := RecordingUnloadMaterialAction.NoOp
      }

/-- **Site 1 Active-DeltaBox Non-Bypass (`recording.rs`)**:
Exact full-struct decision characterization on `Unload` (`is_unload = true`): every branch
and checkpoint-material `DeltaBox` flag combination maps to its exact struct output with zero
existentials, and whenever any extension or roster is active, the result is never `(NoOp, NoOp)`. -/
@[qedup.spec id := "decide_recording_unload_active_deltabox_no_bypass", root := "sandproof_controller_service::controller::deltabox_guard::decide_recording_unload_hooks"]
def DecideRecordingUnloadActiveDeltaboxNoBypass : Prop :=
  ∀ (has_roster branching_registered checkpoint_registered : Bool),
    decide_recording_unload_hooks true has_roster branching_registered checkpoint_registered =
      ok {
        branch :=
          if has_roster then RecordingUnloadBranchAction.SaveFrozenBranchRoster
          else if branching_registered then RecordingUnloadBranchAction.CheckParentUnload
          else RecordingUnloadBranchAction.NoOp,
        material :=
          if checkpoint_registered then RecordingUnloadMaterialAction.CheckParentUnload
          else RecordingUnloadMaterialAction.NoOp
      } ∧
    ((has_roster = true ∨ branching_registered = true ∨ checkpoint_registered = true) →
      decide_recording_unload_hooks true has_roster branching_registered checkpoint_registered ≠
        ok {
          branch := RecordingUnloadBranchAction.NoOp,
          material := RecordingUnloadMaterialAction.NoOp
        })

/-- **Site 2 Kernel-Mode No-Op (`window.rs`)**:
When there is no local binding (`has_local = false`), OR in Mode 1 kernel mode
(`has_matching_fence = false`, `has_fenced_exit_schema = false`, `branching_registered = false`),
`decide_window_terminal_hooks` deterministically selects `NoOp` for both fenced-exit and
branch-retirement DeltaBox hooks. -/
@[qedup.spec id := "decide_window_terminal_kernel_mode_noop", root := "sandproof_controller_service::controller::deltabox_guard::decide_window_terminal_hooks"]
def DecideWindowTerminalKernelModeNoOp : Prop :=
  ∀ (has_local native_retired has_incarnation has_release_witness has_matching_fence
    has_fenced_exit_schema branching_registered : Bool),
    (has_local = false ∨
      (has_matching_fence = false ∧
       has_fenced_exit_schema = false ∧
       branching_registered = false)) →
    decide_window_terminal_hooks has_local native_retired has_incarnation has_release_witness
      has_matching_fence has_fenced_exit_schema branching_registered =
      ok {
        fenced_exit := WindowFencedExitAction.NoOp,
        branch := WindowBranchAction.NoOp
      }

/-- **Site 2 Active Fenced-Exit Veto Non-Bypass (`window.rs`)**:
When an unretired local session has a matching fenced restore exit (`has_incarnation`,
`has_release_witness`, `has_matching_fence`), window closure deterministically rejects with
`RejectUnresolvedAction` and never bypasses fenced-exit protection. -/
@[qedup.spec id := "decide_window_terminal_fenced_exit_veto_no_bypass", root := "sandproof_controller_service::controller::deltabox_guard::decide_window_terminal_hooks"]
def DecideWindowTerminalFencedExitVetoNoBypass : Prop :=
  ∀ (has_fenced_exit_schema branching_registered : Bool),
    decide_window_terminal_hooks true false true true true
      has_fenced_exit_schema branching_registered =
      ok {
        fenced_exit := WindowFencedExitAction.RejectUnresolvedAction,
        branch := WindowBranchAction.NoOp
      }

/-- **Site 2 Active Terminal Preservation & Branch Retirement Non-Bypass (`window.rs`)**:
Exact full-struct decision characterization (zero existentials): when `native_retired = true`,
`fenced_exit` is `PreserveTerminal` iff `has_fenced_exit_schema = true` and `branch` is
`RetireClosedParent` iff `branching_registered = true`; when `native_retired = false` and the
fenced-exit veto does not fire, `fenced_exit = NoOp` and `branch` is `RetireClosedParent` iff
`branching_registered = true`. -/
@[qedup.spec id := "decide_window_terminal_preserve_and_branch_no_bypass", root := "sandproof_controller_service::controller::deltabox_guard::decide_window_terminal_hooks"]
def DecideWindowTerminalPreserveAndBranchNoBypass : Prop :=
  (∀ (has_incarnation has_release_witness has_matching_fence
      has_fenced_exit_schema branching_registered : Bool),
    decide_window_terminal_hooks true true has_incarnation has_release_witness
      has_matching_fence has_fenced_exit_schema branching_registered =
      ok {
        fenced_exit :=
          if has_fenced_exit_schema then WindowFencedExitAction.PreserveTerminal
          else WindowFencedExitAction.NoOp,
        branch :=
          if branching_registered then WindowBranchAction.RetireClosedParent
          else WindowBranchAction.NoOp
      }) ∧
  (∀ (has_incarnation has_release_witness has_matching_fence
      has_fenced_exit_schema branching_registered : Bool),
    ¬(has_incarnation = true ∧ has_release_witness = true ∧ has_matching_fence = true) →
    decide_window_terminal_hooks true false has_incarnation has_release_witness
      has_matching_fence has_fenced_exit_schema branching_registered =
      ok {
        fenced_exit := WindowFencedExitAction.NoOp,
        branch :=
          if branching_registered then WindowBranchAction.RetireClosedParent
          else WindowBranchAction.NoOp
      })

/-- **Site 3 Kernel-Mode No-Op (`native_retirement.rs`)**:
Whenever any prerequisite for fenced-exit retirement recording is absent (`has_release = false`,
`has_incarnation = false`, or `has_matching_fence = false` as in Mode 1 kernel mode),
`decide_native_retirement_hook` deterministically returns `NoOp`. -/
@[qedup.spec id := "decide_native_retirement_kernel_mode_noop", root := "sandproof_controller_service::controller::deltabox_guard::decide_native_retirement_hook"]
def DecideNativeRetirementKernelModeNoOp : Prop :=
  ∀ (has_release has_incarnation has_matching_fence : Bool),
    (has_release = false ∨ has_incarnation = false ∨ has_matching_fence = false) →
    decide_native_retirement_hook has_release has_incarnation has_matching_fence =
      ok NativeRetirementHookDecision.NoOp

/-- **Site 3 Active Fenced-Exit Non-Bypass (`native_retirement.rs`)**:
When release witness, incarnation, and matching fence are all present,
`decide_native_retirement_hook` deterministically returns `RecordRetirement`. -/
@[qedup.spec id := "decide_native_retirement_active_fence_no_bypass", root := "sandproof_controller_service::controller::deltabox_guard::decide_native_retirement_hook"]
def DecideNativeRetirementActiveFenceNoBypass : Prop :=
  decide_native_retirement_hook true true true =
    ok NativeRetirementHookDecision.RecordRetirement

/-- **Site 4 Kernel-Mode No-Op (`bounded.rs`)**:
When host release is unconfirmed (`confirmed = false`) or no checkpoint save backing is
supplied (`has_backing = false`, as in Mode 1 kernel mode), `decide_bounded_save_exit_hook`
deterministically returns `NoOp`. -/
@[qedup.spec id := "decide_bounded_save_exit_kernel_mode_noop", root := "sandproof_controller_service::controller::deltabox_guard::decide_bounded_save_exit_hook"]
def DecideBoundedSaveExitKernelModeNoOp : Prop :=
  ∀ (confirmed has_backing : Bool),
    (confirmed = false ∨ has_backing = false) →
    decide_bounded_save_exit_hook confirmed has_backing =
      ok BoundedSaveExitHookDecision.NoOp

/-- **Site 4 Active Save-Exit Backing Non-Bypass (`bounded.rs`)**:
When host release is confirmed with a save backing (`confirmed = true ∧ has_backing = true`),
`decide_bounded_save_exit_hook` deterministically returns `ConfirmSaveExit`. -/
@[qedup.spec id := "decide_bounded_save_exit_active_backing_no_bypass", root := "sandproof_controller_service::controller::deltabox_guard::decide_bounded_save_exit_hook"]
def DecideBoundedSaveExitActiveBackingNoBypass : Prop :=
  decide_bounded_save_exit_hook true true =
    ok BoundedSaveExitHookDecision.ConfirmSaveExit

end Proofs.Units.ControllerService.DeltaBoxGuard
