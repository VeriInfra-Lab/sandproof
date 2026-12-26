import Qedup
import Aeneas
import Proofs.Units.ControllerService.DataDrain.Contract

namespace Proofs.Units.ControllerService.DataDrain

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.application.data_drain
open Extracted.SandproofControllerService.application.coordinator.lifecycle_intent
open Extracted.SandproofControllerService.application.coordinator.lifecycle_unload
open Extracted.SandproofControllerService.application.coordinator.execution
open Extracted.SandproofControllerService.application.coordinator.data_access

@[qedup.proof of := LeaseDrainedIff]
theorem lease_drained_iff_ok : LeaseDrainedIff := by
  intro strong_count unknown
  cases unknown <;> by_cases hsc : strong_count = 1#usize <;>
    simp [lease_drained, lease_routes_dropped, bind_tc_ok, hsc]

@[qedup.proof of := LeaseLiveOrUnknownNeverDrained]
theorem lease_live_or_unknown_never_drained_ok : LeaseLiveOrUnknownNeverDrained := by
  intro strong_count unknown
  constructor
  · intro hNe
    simp [lease_drained, lease_routes_dropped, bind_tc_ok, hNe]
  · intro _
    by_cases hsc : strong_count = 1#usize <;>
      simp [lease_drained, lease_routes_dropped, bind_tc_ok, hsc]

@[qedup.proof of := PinDrainedIff]
theorem pin_drained_iff_ok : PinDrainedIff := by
  intro revoked receiver_count strong_count unknown
  cases revoked <;> cases unknown <;>
    by_cases hrc : receiver_count = 0#usize <;>
    by_cases hsc : strong_count = 1#usize <;>
    simp [pin_drained, lease_drained, lease_routes_dropped, bind_tc_ok, hrc, hsc]

@[qedup.proof of := DecideDataRevocationGuards]
theorem decide_data_revocation_guards_ok : DecideDataRevocationGuards := by
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro outcome
    simp [decide_data_revocation]
  · intro sid
    simp [decide_data_revocation]
  · simp [decide_data_revocation]
  · intro sid
    simp [decide_data_revocation]
  · simp [decide_data_revocation]
  · simp [decide_data_revocation]

@[qedup.proof of := RenewRequiresRevocationGuards]
theorem renew_requires_revocation_guards_ok : RenewRequiresRevocationGuards := by
  intro committed_current eff_end now_ms uncertain before_cur before_term short_exp
  by_cases hle : eff_end.val ≤ now_ms.val
  · have hle' : eff_end ≤ now_ms := hle
    cases committed_current <;> cases uncertain <;> cases before_cur <;>
      cases before_term <;> cases short_exp <;>
      simp [renew_requires_revocation, hle, hle']
  · have hle' : ¬(eff_end ≤ now_ms) := hle
    cases committed_current <;> cases uncertain <;> cases before_cur <;>
      cases before_term <;> cases short_exp <;>
      simp [renew_requires_revocation, hle, hle']

@[qedup.proof of := DecidePreFreezeDrainIff]
theorem decide_pre_freeze_drain_iff_ok : DecidePreFreezeDrainIff := by
  intro watches_ok lease_sc branches_ok host_ok ctx_ok branches_still_ok
  cases lease_sc with
  | none =>
    cases watches_ok <;> cases branches_ok <;> cases host_ok <;> cases ctx_ok <;> cases branches_still_ok <;>
      simp [decide_pre_freeze_drain,
        core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
        sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
        bind_tc_ok]
  | some sc =>
    by_cases hsc : sc = 1#usize <;>
      cases watches_ok <;> cases branches_ok <;> cases host_ok <;> cases ctx_ok <;> cases branches_still_ok <;>
      simp [decide_pre_freeze_drain,
        core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
        sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
        lease_routes_dropped, bind_tc_ok, hsc]

@[qedup.proof of := DecidePreFreezeDrainBlocksInflightWriter]
theorem decide_pre_freeze_drain_blocks_inflight_writer_ok :
    DecidePreFreezeDrainBlocksInflightWriter := by
  intro sc watches_ok branches_ok host_ok ctx_ok branches_still_ok hsc
  cases watches_ok <;>
    simp [decide_pre_freeze_drain,
      core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
      lease_routes_dropped, bind_tc_ok, hsc]

@[qedup.proof of := PermitsSlotReleaseDrainRequiresHostOnUnknown]
theorem permits_slot_release_drain_requires_host_on_unknown_ok :
    PermitsSlotReleaseDrainRequiresHostOnUnknown := by
  refine ⟨?_, ?_, ?_, ?_⟩
  · intro res_ok watches_ok unk pinned
    cases res_ok <;> cases watches_ok <;> cases unk <;> cases pinned <;>
      simp [permits_slot_release_drain]
  · intro res_ok watches_ok sc pinned
    cases res_ok <;> cases watches_ok <;> cases pinned <;>
      by_cases hsc : sc = 1#usize <;>
      simp [permits_slot_release_drain, lease_routes_dropped, lease_drained, bind_tc_ok, hsc]
  · intro res_ok watches_ok lease_sc unk host_ok
    cases res_ok <;> cases watches_ok <;> simp [permits_slot_release_drain]
  · intro res_ok watches_ok lease_sc unk host_ok pinned
    cases lease_sc with
    | none =>
      cases res_ok <;> cases watches_ok <;> cases unk <;> cases host_ok <;> cases pinned <;>
        simp [permits_slot_release_drain]
    | some sc =>
      by_cases hsc : sc = 1#usize <;>
        cases res_ok <;> cases watches_ok <;> cases unk <;> cases host_ok <;> cases pinned <;>
        simp [permits_slot_release_drain, lease_routes_dropped, lease_drained, bind_tc_ok, hsc]

@[qedup.proof of := PermitsRelaySpawnRejectsRevokedOrNonRunning]
theorem permits_relay_spawn_rejects_revoked_or_non_running_ok :
    PermitsRelaySpawnRejectsRevokedOrNonRunning := by
  intro revoked ingress_closed phase record_terminal rec_vm tgt_vm rec_gen tgt_gen
  cases revoked <;> cases ingress_closed <;> cases record_terminal
  · by_cases hph : phase = sandbox_controller_core.model.Phase.Running
    · cases rec_vm with
      | none =>
        simp [permits_relay_spawn,
          core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
          sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
          bind_tc_ok, hph]
      | some vm =>
        by_cases hvm : vm = tgt_vm <;> by_cases hgen : rec_gen = tgt_gen <;>
          simp [permits_relay_spawn,
            core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
            sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
            sandbox_controller_core.ids.VmId.Insts.CoreCmpPartialEqVmId.eq,
            bind_tc_ok, hph, hvm, hgen]
    · simp [permits_relay_spawn,
        core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
        sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
        bind_tc_ok, hph]
  · by_cases hph : phase = sandbox_controller_core.model.Phase.Running <;>
      simp [permits_relay_spawn,
        core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
        sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
        bind_tc_ok, hph]
  · simp [permits_relay_spawn]
  · simp [permits_relay_spawn]
  · simp [permits_relay_spawn]
  · simp [permits_relay_spawn]
  · simp [permits_relay_spawn]
  · simp [permits_relay_spawn]

end Proofs.Units.ControllerService.DataDrain
