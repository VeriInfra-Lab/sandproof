import Qedup
import Proofs.Units.ControllerCore.Contract

namespace Proofs.Units.ControllerCore

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.maintenance.slots

@[qedup.proof of := SlotsBindRequiresFree]
theorem slots_bind_requires_free_ok : SlotsBindRequiresFree := by
  intro pos prior binding hNotFree
  cases prior with
  | mk old phase =>
    cases phase <;> simp_all [reduce_slot,
      ids.VmId.Insts.CoreCmpPartialEqVmId.eq,
      core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      HostSlotPhase.Insts.CoreCmpPartialEqHostSlotPhase.eq,
      HostSlotPhase.read_discriminant]

@[qedup.proof of := SlotsBindRejectsStaleVm]
theorem slots_bind_rejects_stale_vm_ok : SlotsBindRejectsStaleVm := by
  intro pos prior binding hFree hLe
  cases prior with
  | mk old phase =>
    subst hFree
    simp [reduce_slot,
      ids.VmId.Insts.CoreCmpPartialEqVmId.eq,
      core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      HostSlotPhase.Insts.CoreCmpPartialEqHostSlotPhase.eq,
      HostSlotPhase.read_discriminant, hLe]

@[qedup.proof of := SlotsConfirmRequiresReleasing]
theorem slots_confirm_requires_releasing_ok : SlotsConfirmRequiresReleasing := by
  intro pos prior hOcc
  cases prior with
  | mk old phase =>
    subst hOcc
    simp [reduce_slot,
      core.result.Result.Insts.CoreOpsTry.branch,
      HostBinding.Insts.CoreCmpPartialEqHostBinding.eq,
      core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      HostSlotPhase.Insts.CoreCmpPartialEqHostSlotPhase.eq,
      HostSlotPhase.read_discriminant,
      ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq,
      ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq,
      ids.VmId.Insts.CoreCmpPartialEqVmId.eq,
      ids.NetSlotId.Insts.CoreCmpPartialEqNetSlotId.eq]

end Proofs.Units.ControllerCore
