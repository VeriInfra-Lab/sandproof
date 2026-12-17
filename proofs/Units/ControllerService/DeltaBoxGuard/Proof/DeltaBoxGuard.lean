import Qedup
import Aeneas
import Proofs.Units.ControllerService.DeltaBoxGuard.Contract

namespace Proofs.Units.ControllerService.DeltaBoxGuard

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.controller.deltabox_guard

@[qedup.proof of := DecideRecordingUnloadKernelModeNoOp]
theorem decide_recording_unload_kernel_mode_noop_ok :
    DecideRecordingUnloadKernelModeNoOp := by
  intro is_unload has_roster branching_registered checkpoint_registered h
  rcases h with hNotUnload | ⟨hRoster, hBranch, hMat⟩
  · subst hNotUnload
    simp [decide_recording_unload_hooks]
  · subst hRoster hBranch hMat
    cases is_unload <;> simp [decide_recording_unload_hooks]

@[qedup.proof of := DecideRecordingUnloadActiveDeltaboxNoBypass]
theorem decide_recording_unload_active_deltabox_no_bypass_ok :
    DecideRecordingUnloadActiveDeltaboxNoBypass := by
  intro has_roster branching_registered checkpoint_registered
  constructor
  · cases has_roster <;> cases branching_registered <;> cases checkpoint_registered <;>
      simp [decide_recording_unload_hooks]
  · intro hActive
    rcases hActive with hR | hB | hC <;>
      cases has_roster <;> cases branching_registered <;> cases checkpoint_registered <;>
      simp_all [decide_recording_unload_hooks]

@[qedup.proof of := DecideWindowTerminalKernelModeNoOp]
theorem decide_window_terminal_kernel_mode_noop_ok :
    DecideWindowTerminalKernelModeNoOp := by
  intro has_local native_retired has_incarnation has_release_witness has_matching_fence
    has_fenced_exit_schema branching_registered h
  rcases h with hNoLocal | ⟨hFence, hSchema, hBranch⟩
  · subst hNoLocal
    simp [decide_window_terminal_hooks]
  · subst hFence hSchema hBranch
    cases has_local <;> cases native_retired <;> cases has_incarnation <;>
      cases has_release_witness <;> simp [decide_window_terminal_hooks]

@[qedup.proof of := DecideWindowTerminalFencedExitVetoNoBypass]
theorem decide_window_terminal_fenced_exit_veto_no_bypass_ok :
    DecideWindowTerminalFencedExitVetoNoBypass := by
  intro has_fenced_exit_schema branching_registered
  simp [decide_window_terminal_hooks]

@[qedup.proof of := DecideWindowTerminalPreserveAndBranchNoBypass]
theorem decide_window_terminal_preserve_and_branch_no_bypass_ok :
    DecideWindowTerminalPreserveAndBranchNoBypass := by
  constructor
  · intro has_incarnation has_release_witness has_matching_fence
      has_fenced_exit_schema branching_registered
    cases has_fenced_exit_schema <;> cases branching_registered <;>
      simp [decide_window_terminal_hooks]
  · intro has_incarnation has_release_witness has_matching_fence
      has_fenced_exit_schema branching_registered hNotVeto
    cases has_incarnation <;> cases has_release_witness <;> cases has_matching_fence <;>
      cases branching_registered <;> simp_all [decide_window_terminal_hooks]

@[qedup.proof of := DecideNativeRetirementKernelModeNoOp]
theorem decide_native_retirement_kernel_mode_noop_ok :
    DecideNativeRetirementKernelModeNoOp := by
  intro has_release has_incarnation has_matching_fence h
  rcases h with h1 | h2 | h3
  · subst h1
    simp [decide_native_retirement_hook]
  · subst h2
    cases has_release <;> simp [decide_native_retirement_hook]
  · subst h3
    cases has_release <;> cases has_incarnation <;> simp [decide_native_retirement_hook]

@[qedup.proof of := DecideNativeRetirementActiveFenceNoBypass]
theorem decide_native_retirement_active_fence_no_bypass_ok :
    DecideNativeRetirementActiveFenceNoBypass := by
  rfl

@[qedup.proof of := DecideBoundedSaveExitKernelModeNoOp]
theorem decide_bounded_save_exit_kernel_mode_noop_ok :
    DecideBoundedSaveExitKernelModeNoOp := by
  intro confirmed has_backing h
  rcases h with h1 | h2
  · subst h1
    simp [decide_bounded_save_exit_hook]
  · subst h2
    cases confirmed <;> simp [decide_bounded_save_exit_hook]

@[qedup.proof of := DecideBoundedSaveExitActiveBackingNoBypass]
theorem decide_bounded_save_exit_active_backing_no_bypass_ok :
    DecideBoundedSaveExitActiveBackingNoBypass := by
  rfl

end Proofs.Units.ControllerService.DeltaBoxGuard
