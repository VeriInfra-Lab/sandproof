import Qedup
import Proofs.Units.ControllerCore.Maintenance.Contract

namespace Proofs.Units.ControllerCore.Maintenance

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.maintenance.slots

@[qedup.proof of := SlotsBindFreshOccupies]
theorem slots_bind_fresh_occupies_ok : SlotsBindFreshOccupies := by
  intro pos binding
  simp [reduce_slot]

@[qedup.proof of := SlotsBindRebindStrictlyNewerOccupies]
theorem slots_bind_rebind_strictly_newer_occupies_ok : SlotsBindRebindStrictlyNewerOccupies := by
  intro pos prior binding hFree hLt
  cases prior with
  | mk old phase =>
    subst hFree
    simp [reduce_slot,
      ids.VmId.Insts.CoreCmpPartialEqVmId.eq,
      core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      HostSlotPhase.Insts.CoreCmpPartialEqHostSlotPhase.eq,
      HostSlotPhase.read_discriminant,
      Nat.not_le_of_lt hLt]

@[qedup.proof of := SlotsBeginReleaseRejectsFree]
theorem slots_begin_release_rejects_free_ok : SlotsBeginReleaseRejectsFree := by
  intro pos prior hFree
  cases prior with
  | mk old phase =>
    subst hFree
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

@[qedup.proof of := SlotsBeginReleaseTransitionsToReleasing]
theorem slots_begin_release_transitions_to_releasing_ok : SlotsBeginReleaseTransitionsToReleasing := by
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

@[qedup.proof of := SlotsConfirmReleaseTransitionsToFree]
theorem slots_confirm_release_transitions_to_free_ok : SlotsConfirmReleaseTransitionsToFree := by
  intro pos prior hRel
  cases prior with
  | mk old phase =>
    subst hRel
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

end Proofs.Units.ControllerCore.Maintenance
