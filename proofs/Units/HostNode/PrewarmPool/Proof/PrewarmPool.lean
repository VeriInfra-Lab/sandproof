import Qedup
import Aeneas
import Proofs.Units.HostNode.PrewarmPool.Contract

namespace Proofs.Units.HostNode.PrewarmPool

open Aeneas Aeneas.Std Result
open Extracted.SandproofNode.linux.prewarm_pool

@[qedup.proof of := PrewarmClaimExhaustive]
theorem prewarm_claim_exhaustive_ok : PrewarmClaimExhaustive := by
  intro state ever_bound_to_tenant pool_epoch_matches host_boot_matches
  cases ever_bound_to_tenant <;> cases pool_epoch_matches <;> cases host_boot_matches <;>
    cases state <;>
    simp [decide_prewarm_claim]

@[qedup.proof of := PrewarmNeverReusesDirtyTenantSlot]
theorem prewarm_never_reuses_dirty_tenant_slot_ok : PrewarmNeverReusesDirtyTenantSlot := by
  intro state pool_epoch_matches host_boot_matches
  cases pool_epoch_matches <;> cases host_boot_matches <;> cases state <;>
    simp [decide_prewarm_claim]

@[qedup.proof of := PrewarmRejectsStaleBootOrEpoch]
theorem prewarm_rejects_stale_boot_or_epoch_ok : PrewarmRejectsStaleBootOrEpoch := by
  intro state ever_bound_to_tenant pool_epoch_matches host_boot_matches hstale
  rcases hstale with rfl | rfl <;>
    cases ever_bound_to_tenant <;>
    simp [decide_prewarm_claim]

@[qedup.proof of := PrewarmReplenishBoundedAndQuiescent]
theorem prewarm_replenish_bounded_and_quiescent_ok : PrewarmReplenishBoundedAndQuiescent := by
  intro ready_count preparing_count target_pool_size max_pool_size free_exec_slots
    shutdown_requested
  dsimp only
  unfold decide_prewarm_replenish
  set eff : Std.U32 :=
    if target_pool_size ≤ max_pool_size then target_pool_size else max_pool_size
  have heff_bind :
      (if target_pool_size ≤ max_pool_size then ok target_pool_size else ok max_pool_size) =
        ok eff := by
    by_cases h : target_pool_size ≤ max_pool_size <;> simp [eff, h]
  have heff_val : eff.val = min target_pool_size.val max_pool_size.val := by
    by_cases h : target_pool_size ≤ max_pool_size
    · simp only [eff, h, ↓reduceIte]
      exact (Nat.min_eq_left (by scalar_tac)).symm
    · simp only [eff, h, ↓reduceIte]
      exact (Nat.min_eq_right (by scalar_tac)).symm
  rw [heff_bind, bind_tc_ok]
  rw [show min target_pool_size.val max_pool_size.val = eff.val from heff_val.symm]
  by_cases hgt : ready_count > eff
  · have hlt : eff.val < ready_count.val := by scalar_tac
    simp [hgt]
    omega
  · have hle : ready_count.val ≤ eff.val := by scalar_tac
    cases shutdown_requested
    · by_cases hfree : free_exec_slots > 0#u32
      · have hfree_v : 0 < free_exec_slots.val := by scalar_tac
        by_cases hlt : ready_count < eff
        · have hlt_v : ready_count.val < eff.val := by scalar_tac
          have hSubSpec := U32.sub_spec (Nat.le_of_lt hlt_v)
          cases hsub : (eff - ready_count : Result Std.U32) using Result.cases with
          | vis i k => rw [hsub] at hSubSpec; simp at hSubSpec
          | div => rw [hsub] at hSubSpec; simp at hSubSpec
          | ret d =>
            rw [hsub] at hSubSpec
            simp at hSubSpec
            obtain ⟨hdv, _⟩ := hSubSpec
            have hdv_nat : d.val = eff.val - ready_count.val := by scalar_tac
            by_cases hp : preparing_count < d
            · have hp_v : preparing_count.val < d.val := by scalar_tac
              simp [hgt, hfree, hlt, hp_v, bind_tc_ok]
              exact ⟨hle, hfree_v, hlt_v, by omega⟩
            · have hp_v : d.val ≤ preparing_count.val := by scalar_tac
              simp [hgt, hfree, hlt, Nat.not_lt.mpr hp_v, bind_tc_ok]
              omega
        · have hge : eff.val ≤ ready_count.val := by scalar_tac
          simp [hgt, hfree, hlt]
          omega
      · have hzero : free_exec_slots.val = 0 := by scalar_tac
        simp [hgt, hfree]
        omega
    · by_cases hr0 : ready_count > 0#u32
      · have hpos : 0 < ready_count.val := by scalar_tac
        simp [hgt, hr0]
        omega
      · have hzero : ready_count.val = 0 := by scalar_tac
        simp [hgt, hr0]
        omega

@[qedup.proof of := PrewarmStartupReclaimSafety]
theorem prewarm_startup_reclaim_safety_ok : PrewarmStartupReclaimSafety := by
  intro is_prewarm_prefix has_active_sandbox_binding ever_bound_to_tenant
  cases is_prewarm_prefix <;> cases has_active_sandbox_binding <;> cases ever_bound_to_tenant <;>
    simp [decide_prewarm_startup_action]

@[qedup.proof of := PrewarmAndDurableInventoryDisjoint]
theorem prewarm_and_durable_inventory_disjoint_ok : PrewarmAndDurableInventoryDisjoint := by
  refine ⟨?_, ?_, ?_, ?_⟩
  · intro has_active ever_bound
    cases has_active <;> cases ever_bound <;> simp [decide_prewarm_startup_action]
  · intro has_active ever_bound state
    dsimp only
    intro hbound
    cases has_active <;> cases ever_bound <;> cases state <;>
      simp [decide_prewarm_startup_action] at hbound ⊢
  · intro has_active ever_bound
    simp [decide_prewarm_startup_action]
  · intro durable durable_phase observed can_install has_active ever_bound
    dsimp only
    intro hAdm
    refine ⟨by simp [decide_prewarm_startup_action], ?_⟩
    cases durable_phase
    · cases observed with
      | none =>
        simp [Extracted.SandproofControllerService.startup_inventory.startup_slot_launch_action,
          Extracted.SandproofControllerService.startup_inventory.host_slot_requires_launch_options,
          bind_tc_ok,
          Extracted.SandproofNode.linux.inventory.classify_physical_slot_record]
      | some pair =>
        rcases pair with ⟨obs, obs_phase⟩
        cases obs_phase
        · simp [Proofs.Units.HostNode.Inventory.mapHostSlotPhase,
            Extracted.SandproofControllerService.startup_inventory.startup_slot_launch_action,
            Extracted.SandproofControllerService.startup_inventory.host_slot_requires_launch_options,
            bind_tc_ok,
            Extracted.SandproofNode.linux.inventory.classify_physical_slot_record,
            Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup]
        · have hrej :
            Extracted.SandproofControllerService.startup_inventory.audit_host_slot_context_pair
              durable
              Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Occupied
              (some (obs,
                Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Releasing))
              can_install =
            ok Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission.RejectInvalidPhaseLag := rfl
          rw [hrej] at hAdm
          simp at hAdm
        · simp [Proofs.Units.HostNode.Inventory.mapHostSlotPhase,
            Extracted.SandproofControllerService.startup_inventory.startup_slot_launch_action,
            Extracted.SandproofControllerService.startup_inventory.host_slot_requires_launch_options,
            bind_tc_ok,
            Extracted.SandproofNode.linux.inventory.classify_physical_slot_record]
    · cases observed with
      | none =>
        have hrej :
          Extracted.SandproofControllerService.startup_inventory.audit_host_slot_context_pair
            durable
            Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Releasing
            none can_install =
          ok Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission.RejectInvalidPhaseLag := rfl
        rw [hrej] at hAdm
        simp at hAdm
      | some pair =>
        rcases pair with ⟨obs, obs_phase⟩
        cases obs_phase <;>
          simp [Proofs.Units.HostNode.Inventory.mapHostSlotPhase,
            Extracted.SandproofControllerService.startup_inventory.startup_slot_launch_action,
            Extracted.SandproofControllerService.startup_inventory.host_slot_requires_launch_options,
            bind_tc_ok,
            Extracted.SandproofNode.linux.inventory.classify_physical_slot_record,
            Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup]
    · cases observed with
      | none =>
        have hrej :
          Extracted.SandproofControllerService.startup_inventory.audit_host_slot_context_pair
            durable
            Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Free
            none can_install =
          ok Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission.RejectInvalidPhaseLag := rfl
        rw [hrej] at hAdm
        simp at hAdm
      | some pair =>
        rcases pair with ⟨obs, obs_phase⟩
        cases obs_phase
        · have hrej :
            Extracted.SandproofControllerService.startup_inventory.audit_host_slot_context_pair
              durable
              Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Free
              (some (obs,
                Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Occupied))
              can_install =
            ok Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission.RejectInvalidPhaseLag := rfl
          rw [hrej] at hAdm
          simp at hAdm
        · have hrej :
            Extracted.SandproofControllerService.startup_inventory.audit_host_slot_context_pair
              durable
              Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Free
              (some (obs,
                Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Releasing))
              can_install =
            ok Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission.RejectInvalidPhaseLag := rfl
          rw [hrej] at hAdm
          simp at hAdm
        · simp [Proofs.Units.HostNode.Inventory.mapHostSlotPhase,
            Extracted.SandproofControllerService.startup_inventory.startup_slot_launch_action,
            Extracted.SandproofControllerService.startup_inventory.host_slot_requires_launch_options,
            bind_tc_ok,
            Extracted.SandproofNode.linux.inventory.classify_physical_slot_record]

@[qedup.proof of := TemplateFastCreateEligibilityIff]
theorem template_fast_create_eligibility_iff_ok : TemplateFastCreateEligibilityIff := by
  intro has_template_dir has_hot_parent vcpus_match memory_match
    kernel_digest_match rootfs_digest_match template_stamps_valid
  dsimp only
  cases has_template_dir <;> cases has_hot_parent <;> cases vcpus_match <;>
    cases memory_match <;> cases kernel_digest_match <;> cases rootfs_digest_match <;>
    cases template_stamps_valid <;>
    simp [decide_template_fast_create_eligibility]

end Proofs.Units.HostNode.PrewarmPool
