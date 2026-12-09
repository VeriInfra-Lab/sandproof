import Qedup
import Aeneas
import Extracted.SandboxControllerCore.Types
import Extracted.SandboxControllerCore.Funs

namespace Proofs.Units.ControllerCore

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.maintenance.slots

/-- Binding a host slot whose prior phase is not `Free` is rejected with `SlotReject.NotFree`. -/
@[qedup.spec id := "slots_bind_requires_free", root := "sandbox_controller_core::maintenance::slots::reduce_slot"]
def SlotsBindRequiresFree : Prop :=
  ∀ (pos : HostSlotId) (prior : HostSlotRecord) (binding : HostBinding),
    prior.phase ≠ HostSlotPhase.Free →
    reduce_slot (some prior) (SlotInput.Bind pos (some prior.binding.vm) binding) =
      ok (core.result.Result.Err SlotReject.NotFree)

/-- Rebinding a freed host slot rejects any non-increasing VM identity (`StaleIdentity`). -/
@[qedup.spec id := "slots_bind_rejects_stale_vm", root := "sandbox_controller_core::maintenance::slots::reduce_slot"]
def SlotsBindRejectsStaleVm : Prop :=
  ∀ (pos : HostSlotId) (prior : HostSlotRecord) (binding : HostBinding),
    prior.phase = HostSlotPhase.Free →
    binding.vm.val ≤ prior.binding.vm.val →
    reduce_slot (some prior) (SlotInput.Bind pos (some prior.binding.vm) binding) =
      ok (core.result.Result.Err SlotReject.StaleIdentity)

/-- Confirming release on an `Occupied` host slot is rejected with `SlotReject.NotReleasing`. -/
@[qedup.spec id := "slots_confirm_requires_releasing", root := "sandbox_controller_core::maintenance::slots::reduce_slot"]
def SlotsConfirmRequiresReleasing : Prop :=
  ∀ (pos : HostSlotId) (prior : HostSlotRecord),
    prior.phase = HostSlotPhase.Occupied →
    reduce_slot (some prior) (SlotInput.ConfirmRelease pos prior.binding) =
      ok (core.result.Result.Err SlotReject.NotReleasing)

end Proofs.Units.ControllerCore
