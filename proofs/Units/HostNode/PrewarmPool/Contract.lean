import Qedup
import Aeneas
import Extracted.SandproofNode.Types
import Extracted.SandproofNode.Funs
import Proofs.Units.HostNode.Inventory.Contract

namespace Proofs.Units.HostNode.PrewarmPool

open Aeneas Aeneas.Std Result
open Extracted.SandproofNode.linux.prewarm_pool

abbrev NodeInvPhase := Proofs.Units.HostNode.Inventory.NodePhase
abbrev SvcContext := Proofs.Units.HostNode.Inventory.SvcContext
abbrev SvcPhase := Proofs.Units.HostNode.Inventory.SvcPhase

/-- Exact exhaustive 3-way classification of `decide_prewarm_claim`. -/
@[qedup.spec id := "prewarm_claim_exhaustive", root := "sandproof_node::linux::prewarm_pool::decide_prewarm_claim"]
def PrewarmClaimExhaustive : Prop :=
  ∀ (state : PrewarmSlotState) (ever_bound_to_tenant pool_epoch_matches host_boot_matches : Bool),
    (decide_prewarm_claim state ever_bound_to_tenant pool_epoch_matches host_boot_matches =
        ok PrewarmClaimDecision.ClaimFreshSlot ↔
      (ever_bound_to_tenant = false ∧
       pool_epoch_matches = true ∧
       host_boot_matches = true ∧
       state = PrewarmSlotState.ReadyFresh)) ∧
    (decide_prewarm_claim state ever_bound_to_tenant pool_epoch_matches host_boot_matches =
        ok PrewarmClaimDecision.DiscardCorruptSlot ↔
      (ever_bound_to_tenant = true ∨
       pool_epoch_matches = false ∨
       host_boot_matches = false ∨
       state = PrewarmSlotState.Quarantined)) ∧
    (decide_prewarm_claim state ever_bound_to_tenant pool_epoch_matches host_boot_matches =
        ok PrewarmClaimDecision.FallbackColdProvision ↔
      (ever_bound_to_tenant = false ∧
       pool_epoch_matches = true ∧
       host_boot_matches = true ∧
       (state = PrewarmSlotState.Empty ∨
        state = PrewarmSlotState.Preparing ∨
        state = PrewarmSlotState.Claimed)))

/-- A prewarm slot that was ever bound to a tenant is always discarded and never claimed fresh. -/
@[qedup.spec id := "prewarm_never_reuses_dirty_tenant_slot", root := "sandproof_node::linux::prewarm_pool::decide_prewarm_claim"]
def PrewarmNeverReusesDirtyTenantSlot : Prop :=
  ∀ (state : PrewarmSlotState) (pool_epoch_matches host_boot_matches : Bool),
    decide_prewarm_claim state true pool_epoch_matches host_boot_matches =
      ok PrewarmClaimDecision.DiscardCorruptSlot ∧
    decide_prewarm_claim state true pool_epoch_matches host_boot_matches ≠
      ok PrewarmClaimDecision.ClaimFreshSlot

/-- A prewarm slot with mismatched pool epoch or host boot ID is always discarded and never claimed fresh. -/
@[qedup.spec id := "prewarm_rejects_stale_boot_or_epoch", root := "sandproof_node::linux::prewarm_pool::decide_prewarm_claim"]
def PrewarmRejectsStaleBootOrEpoch : Prop :=
  ∀ (state : PrewarmSlotState) (ever_bound_to_tenant pool_epoch_matches host_boot_matches : Bool),
    (pool_epoch_matches = false ∨ host_boot_matches = false) →
      decide_prewarm_claim state ever_bound_to_tenant pool_epoch_matches host_boot_matches =
        ok PrewarmClaimDecision.DiscardCorruptSlot ∧
      decide_prewarm_claim state ever_bound_to_tenant pool_epoch_matches host_boot_matches ≠
        ok PrewarmClaimDecision.ClaimFreshSlot

/-- Exact exhaustive 3-way classification of `decide_prewarm_replenish`, bounded by
`min target_pool_size max_pool_size` and quiescent on shutdown or saturation. -/
@[qedup.spec id := "prewarm_replenish_bounded_and_quiescent", root := "sandproof_node::linux::prewarm_pool::decide_prewarm_replenish"]
def PrewarmReplenishBoundedAndQuiescent : Prop :=
  ∀ (ready_count preparing_count target_pool_size max_pool_size free_exec_slots : Std.U32)
    (shutdown_requested : Bool),
    let effective := min target_pool_size.val max_pool_size.val
    (decide_prewarm_replenish ready_count preparing_count target_pool_size max_pool_size
        free_exec_slots shutdown_requested =
        ok PrewarmReplenishDecision.TrimExcess ↔
      (effective < ready_count.val ∨
       (shutdown_requested = true ∧ 0 < ready_count.val))) ∧
    (decide_prewarm_replenish ready_count preparing_count target_pool_size max_pool_size
        free_exec_slots shutdown_requested =
        ok PrewarmReplenishDecision.SpawnOneFresh ↔
      (shutdown_requested = false ∧
       0 < free_exec_slots.val ∧
       ready_count.val < effective ∧
       preparing_count.val < effective - ready_count.val)) ∧
    (decide_prewarm_replenish ready_count preparing_count target_pool_size max_pool_size
        free_exec_slots shutdown_requested =
        ok PrewarmReplenishDecision.IdleQuiescent ↔
      (ready_count.val ≤ effective ∧
       (shutdown_requested = false ∨ ready_count.val = 0) ∧
       (shutdown_requested = true ∨
        free_exec_slots.val = 0 ∨
        ready_count.val = effective ∨
        effective - ready_count.val ≤ preparing_count.val)))

/-- Exact exhaustive 3-way classification of `decide_prewarm_startup_action`. -/
@[qedup.spec id := "prewarm_startup_reclaim_safety", root := "sandproof_node::linux::prewarm_pool::decide_prewarm_startup_action"]
def PrewarmStartupReclaimSafety : Prop :=
  ∀ (is_prewarm_prefix has_active_sandbox_binding ever_bound_to_tenant : Bool),
    (decide_prewarm_startup_action is_prewarm_prefix has_active_sandbox_binding ever_bound_to_tenant =
        ok PrewarmStartupAction.HandOffToDurableAudit ↔
      is_prewarm_prefix = false) ∧
    (decide_prewarm_startup_action is_prewarm_prefix has_active_sandbox_binding ever_bound_to_tenant =
        ok PrewarmStartupAction.RejectAmbiguousResource ↔
      (is_prewarm_prefix = true ∧
       (has_active_sandbox_binding = true ∨ ever_bound_to_tenant = true))) ∧
    (decide_prewarm_startup_action is_prewarm_prefix has_active_sandbox_binding ever_bound_to_tenant =
        ok PrewarmStartupAction.ReclaimUnboundPrewarmed ↔
      (is_prewarm_prefix = true ∧
       has_active_sandbox_binding = false ∧
       ever_bound_to_tenant = false))

/-- Prewarm-prefixed resources and durable host-slot inventory are strictly disjoint:
prewarm-prefixed resources never hand off to durable audit; whenever a prewarm-prefixed
resource has `has_active_sandbox_binding = true`, `ever_bound_to_tenant = true`, or
`PrewarmSlotState.Claimed`, `decide_prewarm_startup_action` strictly returns
`RejectAmbiguousResource` and never `ReclaimUnboundPrewarmed` or `HandOffToDurableAudit`;
non-prewarm resources always hand off to durable audit (never reclaimed or rejected as prewarm);
and every admitted durable host slot agrees between `startup_slot_launch_action` and
`classify_physical_slot_record`.
Note: `has_active_sandbox_binding : Bool` is an abstract boolean input to the pure decision
function; physical `(dev, ino)` aliasing inspection and fail-closed metadata checks are
enforced in Rust (`PrewarmPool::has_active_sandbox_binding` / `inspect_startup_meta_bound`),
not by Lean-extracted IO. -/
@[qedup.spec id := "prewarm_and_durable_inventory_disjoint", root := "sandproof_node::linux::prewarm_pool::decide_prewarm_startup_action"]
def PrewarmAndDurableInventoryDisjoint : Prop :=
  (∀ (has_active_sandbox_binding ever_bound_to_tenant : Bool),
    decide_prewarm_startup_action true has_active_sandbox_binding ever_bound_to_tenant ≠
      ok PrewarmStartupAction.HandOffToDurableAudit) ∧
  (∀ (has_active_sandbox_binding ever_bound_to_tenant : Bool) (state : PrewarmSlotState),
    let meta_bound : Bool :=
      ever_bound_to_tenant ||
        match state with
        | PrewarmSlotState.Claimed => true
        | PrewarmSlotState.Empty => false
        | PrewarmSlotState.Preparing => false
        | PrewarmSlotState.ReadyFresh => false
        | PrewarmSlotState.Quarantined => false
    (has_active_sandbox_binding = true ∨
      ever_bound_to_tenant = true ∨
      state = PrewarmSlotState.Claimed) →
      decide_prewarm_startup_action true has_active_sandbox_binding meta_bound =
        ok PrewarmStartupAction.RejectAmbiguousResource ∧
      decide_prewarm_startup_action true has_active_sandbox_binding meta_bound ≠
        ok PrewarmStartupAction.ReclaimUnboundPrewarmed ∧
      decide_prewarm_startup_action true has_active_sandbox_binding meta_bound ≠
        ok PrewarmStartupAction.HandOffToDurableAudit) ∧
  (∀ (has_active_sandbox_binding ever_bound_to_tenant : Bool),
    decide_prewarm_startup_action false has_active_sandbox_binding ever_bound_to_tenant =
      ok PrewarmStartupAction.HandOffToDurableAudit ∧
    decide_prewarm_startup_action false has_active_sandbox_binding ever_bound_to_tenant ≠
      ok PrewarmStartupAction.ReclaimUnboundPrewarmed ∧
    decide_prewarm_startup_action false has_active_sandbox_binding ever_bound_to_tenant ≠
      ok PrewarmStartupAction.RejectAmbiguousResource) ∧
  (∀ (durable : SvcContext) (durable_phase : SvcPhase)
    (observed : Option (SvcContext × SvcPhase))
    (can_install has_active_sandbox_binding ever_bound_to_tenant : Bool),
    let admission :=
      Extracted.SandproofControllerService.startup_inventory.audit_host_slot_context_pair
        durable durable_phase observed can_install
    let isAdmitted :=
      admission = ok Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission.AdmitFreshInstall ∨
      admission = ok Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission.AdmitRebindAfterFree ∨
      admission = ok Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission.AdmitExactMatch ∨
      admission = ok Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission.AdmitReleaseLagOccupied ∨
      admission = ok Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission.AdmitReleaseLagRetiring ∨
      admission = ok Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission.AdmitFreeTombstone
    isAdmitted →
      let obsPhase := observed.map Prod.snd
      let nodePhase := obsPhase.map Proofs.Units.HostNode.Inventory.mapHostSlotPhase
      let launchAct :=
        Extracted.SandproofControllerService.startup_inventory.startup_slot_launch_action
          durable_phase obsPhase
      let physAct :=
        Extracted.SandproofNode.linux.inventory.classify_physical_slot_record nodePhase
      decide_prewarm_startup_action false has_active_sandbox_binding ever_bound_to_tenant =
        ok PrewarmStartupAction.HandOffToDurableAudit ∧
      (launchAct = ok Extracted.SandproofControllerService.startup_inventory.StartupSlotLaunchAction.IncludeLaunchOptions ↔
        physAct = ok Extracted.SandproofNode.linux.inventory.PhysicalSlotRecordAction.InspectOccupied) ∧
      (launchAct = ok Extracted.SandproofControllerService.startup_inventory.StartupSlotLaunchAction.SkipSlot ↔
        (obsPhase = none ∨
         physAct = ok Extracted.SandproofNode.linux.inventory.PhysicalSlotRecordAction.SkipRetiring)) ∧
      (physAct = ok Extracted.SandproofNode.linux.inventory.PhysicalSlotRecordAction.InspectOccupied →
        launchAct = ok Extracted.SandproofControllerService.startup_inventory.StartupSlotLaunchAction.IncludeLaunchOptions ∧
        Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup true nodePhase =
          ok Extracted.SandproofNode.linux.inventory.InventoryLaunchLookupDecision.UseLaunchOptions ∧
        Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup false nodePhase =
          ok Extracted.SandproofNode.linux.inventory.InventoryLaunchLookupDecision.RejectMissingLaunchInputs) ∧
      (physAct = ok Extracted.SandproofNode.linux.inventory.PhysicalSlotRecordAction.SkipRetiring →
        launchAct = ok Extracted.SandproofControllerService.startup_inventory.StartupSlotLaunchAction.SkipSlot))

/-- Exact exhaustive 2-way classification of `decide_template_fast_create_eligibility`. -/
@[qedup.spec id := "template_fast_create_eligibility_iff", root := "sandproof_node::linux::prewarm_pool::decide_template_fast_create_eligibility"]
def TemplateFastCreateEligibilityIff : Prop :=
  ∀ (has_template_dir has_hot_parent vcpus_match memory_match
      kernel_digest_match rootfs_digest_match template_stamps_valid : Bool),
    let eligible :=
      has_template_dir = true ∧
      has_hot_parent = false ∧
      vcpus_match = true ∧
      memory_match = true ∧
      kernel_digest_match = true ∧
      rootfs_digest_match = true ∧
      template_stamps_valid = true
    (decide_template_fast_create_eligibility has_template_dir has_hot_parent
        vcpus_match memory_match kernel_digest_match rootfs_digest_match template_stamps_valid =
        ok TemplateCreateEligibility.UseTemplateFastCreate ↔
      eligible) ∧
    (decide_template_fast_create_eligibility has_template_dir has_hot_parent
        vcpus_match memory_match kernel_digest_match rootfs_digest_match template_stamps_valid =
        ok TemplateCreateEligibility.FallbackColdBoot ↔
      ¬eligible)

end Proofs.Units.HostNode.PrewarmPool
