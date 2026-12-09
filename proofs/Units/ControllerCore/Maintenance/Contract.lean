import Qedup
import Aeneas
import Extracted.SandboxControllerCore.Types
import Extracted.SandboxControllerCore.Funs

namespace Proofs.Units.ControllerCore.Maintenance

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.maintenance.slots

/-- Binding a previously unused (`none`) host slot with `expected_previous = none`
occupies the slot with the requested binding. -/
@[qedup.spec id := "slots_bind_fresh_occupies", root := "sandbox_controller_core::maintenance::slots::reduce_slot"]
def SlotsBindFreshOccupies : Prop :=
  ∀ (pos : HostSlotId) (binding : HostBinding),
    reduce_slot none (SlotInput.Bind pos none binding) =
      ok (core.result.Result.Ok { binding := binding, phase := HostSlotPhase.Occupied })

/-- Rebinding a `Free` host slot with a strictly greater `VmId` occupies the slot with the new binding. -/
@[qedup.spec id := "slots_bind_rebind_strictly_newer_occupies", root := "sandbox_controller_core::maintenance::slots::reduce_slot"]
def SlotsBindRebindStrictlyNewerOccupies : Prop :=
  ∀ (pos : HostSlotId) (prior : HostSlotRecord) (binding : HostBinding),
    prior.phase = HostSlotPhase.Free →
    prior.binding.vm.val < binding.vm.val →
    reduce_slot (some prior) (SlotInput.Bind pos (some prior.binding.vm) binding) =
      ok (core.result.Result.Ok { binding := binding, phase := HostSlotPhase.Occupied })

/-- Beginning release on an already `Free` slot rejects with `SlotReject.NotOccupied`. -/
@[qedup.spec id := "slots_begin_release_rejects_free", root := "sandbox_controller_core::maintenance::slots::reduce_slot"]
def SlotsBeginReleaseRejectsFree : Prop :=
  ∀ (pos : HostSlotId) (prior : HostSlotRecord),
    prior.phase = HostSlotPhase.Free →
    reduce_slot (some prior) (SlotInput.BeginRelease pos prior.binding) =
      ok (core.result.Result.Err SlotReject.NotOccupied)

/-- Beginning release on a matching `Occupied` slot transitions cleanly to `HostSlotPhase.Releasing`. -/
@[qedup.spec id := "slots_begin_release_transitions_to_releasing", root := "sandbox_controller_core::maintenance::slots::reduce_slot"]
def SlotsBeginReleaseTransitionsToReleasing : Prop :=
  ∀ (pos : HostSlotId) (prior : HostSlotRecord),
    prior.phase = HostSlotPhase.Occupied →
    reduce_slot (some prior) (SlotInput.BeginRelease pos prior.binding) =
      ok (core.result.Result.Ok { binding := prior.binding, phase := HostSlotPhase.Releasing })

/-- Confirming release on a matching `Releasing` slot transitions cleanly to `HostSlotPhase.Free`. -/
@[qedup.spec id := "slots_confirm_release_transitions_to_free", root := "sandbox_controller_core::maintenance::slots::reduce_slot"]
def SlotsConfirmReleaseTransitionsToFree : Prop :=
  ∀ (pos : HostSlotId) (prior : HostSlotRecord),
    prior.phase = HostSlotPhase.Releasing →
    reduce_slot (some prior) (SlotInput.ConfirmRelease pos prior.binding) =
      ok (core.result.Result.Ok { binding := prior.binding, phase := HostSlotPhase.Free })

end Proofs.Units.ControllerCore.Maintenance
