import Qedup

/-!
Explicit v0.3 kernel-mode no-op contracts for the 4 DeltaBox callback sites in
`sandproof-controller-service`:
1. `lifecycle_inbox/recording.rs:291-314`
2. `lifecycle_inbox/window.rs:152-175`
3. `lifecycle_inbox/native_retirement.rs:195-207`
4. `controller/bounded.rs:349-351`
-/

namespace Proofs.Contracts.ControllerService

@[qedup.boundary id := "deltabox_recording_noop", symbol := "sandproof_controller_service::controller::lifecycle_inbox::recording::deltabox_parent_unload_hook", origin := .unmodeled, verified := .manual "v0.3-kernel-freeze-deltabox-disabled"]
class DeltaBoxRecordingNoOpContract (checkParentUnload : Nat → Bool) : Prop where
  kernel_mode_allows : ∀ id, checkParentUnload id = true

@[qedup.boundary id := "deltabox_window_noop", symbol := "sandproof_controller_service::controller::lifecycle_inbox::window::deltabox_fenced_exit_hook", origin := .unmodeled, verified := .manual "v0.3-kernel-freeze-deltabox-disabled"]
class DeltaBoxWindowNoOpContract (fencedExit : Nat → Bool) : Prop where
  kernel_mode_noop : ∀ id, fencedExit id = true

@[qedup.boundary id := "deltabox_native_retirement_noop", symbol := "sandproof_controller_service::controller::lifecycle_inbox::native_retirement::deltabox_record_retirement_hook", origin := .unmodeled, verified := .manual "v0.3-kernel-freeze-deltabox-disabled"]
class DeltaBoxNativeRetirementNoOpContract (recordRetirement : Nat → Bool) : Prop where
  kernel_mode_noop : ∀ id, recordRetirement id = true

@[qedup.boundary id := "deltabox_bounded_save_exit_noop", symbol := "sandproof_controller_service::controller::bounded::deltabox_save_exit_confirm_hook", origin := .unmodeled, verified := .manual "v0.3-kernel-freeze-deltabox-disabled"]
class DeltaBoxBoundedSaveExitNoOpContract (confirmSaveExit : Nat → Bool) : Prop where
  kernel_mode_noop : ∀ id, confirmSaveExit id = true

end Proofs.Contracts.ControllerService
