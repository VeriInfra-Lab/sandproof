import Qedup
import Aeneas
import Extracted.SandproofNode.Types
import Extracted.SandproofNode.Funs
import Proofs.Units.ControllerService.StartupInventory.Contract

namespace Proofs.Units.HostNode.Inventory

open Aeneas Aeneas.Std Result

abbrev NodePhase := Extracted.SandproofNode.sandbox_controller_core.maintenance.slots.HostSlotPhase
abbrev SvcPhase :=
  Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase
abbrev SvcContext := Extracted.SandproofControllerService.host_contract.HostSlotContext
abbrev SvcAdmission := Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission
abbrev SvcLaunchAction :=
  Extracted.SandproofControllerService.startup_inventory.StartupSlotLaunchAction
abbrev NodeSlotAction := Extracted.SandproofNode.linux.inventory.PhysicalSlotRecordAction
abbrev NodeLookupDecision := Extracted.SandproofNode.linux.inventory.InventoryLaunchLookupDecision

/-- Exact bijection mapping `sandproof-controller-service`'s extracted `HostSlotPhase`
to `sandproof-node`'s extracted `HostSlotPhase`. -/
def mapHostSlotPhase : SvcPhase → NodePhase
  | .Occupied => .Occupied
  | .Releasing => .Releasing
  | .Free => .Free

/-- Exact exhaustive 3-way classification of `classify_physical_slot_record`. -/
@[qedup.spec id := "classify_physical_slot_record_exhaustive", root := "sandproof_node::linux::inventory::classify_physical_slot_record"]
def ClassifyPhysicalSlotRecordExhaustive : Prop :=
  ∀ (physical_phase : Option NodePhase),
    (Extracted.SandproofNode.linux.inventory.classify_physical_slot_record physical_phase =
        ok Extracted.SandproofNode.linux.inventory.PhysicalSlotRecordAction.InspectOccupied ↔
      physical_phase =
        some Extracted.SandproofNode.sandbox_controller_core.maintenance.slots.HostSlotPhase.Occupied) ∧
    (Extracted.SandproofNode.linux.inventory.classify_physical_slot_record physical_phase =
        ok Extracted.SandproofNode.linux.inventory.PhysicalSlotRecordAction.SkipRetiring ↔
      (physical_phase =
          some Extracted.SandproofNode.sandbox_controller_core.maintenance.slots.HostSlotPhase.Releasing ∨
       physical_phase =
          some Extracted.SandproofNode.sandbox_controller_core.maintenance.slots.HostSlotPhase.Free)) ∧
    (Extracted.SandproofNode.linux.inventory.classify_physical_slot_record physical_phase =
        ok Extracted.SandproofNode.linux.inventory.PhysicalSlotRecordAction.RejectMissingHostSlot ↔
      physical_phase = none)

/-- Exact exhaustive 3-way classification of `decide_inventory_launch_lookup`. -/
@[qedup.spec id := "decide_inventory_launch_lookup_exhaustive", root := "sandproof_node::linux::inventory::decide_inventory_launch_lookup"]
def DecideInventoryLaunchLookupExhaustive : Prop :=
  ∀ (has_launch_options : Bool) (matching_stored_phase : Option NodePhase),
    (Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup
        has_launch_options matching_stored_phase =
        ok Extracted.SandproofNode.linux.inventory.InventoryLaunchLookupDecision.UseLaunchOptions ↔
      (has_launch_options = true ∧
       matching_stored_phase =
         some Extracted.SandproofNode.sandbox_controller_core.maintenance.slots.HostSlotPhase.Occupied)) ∧
    (Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup
        has_launch_options matching_stored_phase =
        ok Extracted.SandproofNode.linux.inventory.InventoryLaunchLookupDecision.RejectMissingLaunchInputs ↔
      has_launch_options = false) ∧
    (Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup
        has_launch_options matching_stored_phase =
        ok Extracted.SandproofNode.linux.inventory.InventoryLaunchLookupDecision.RejectMismatchedHostContext ↔
      (has_launch_options = true ∧
       matching_stored_phase ≠
         some Extracted.SandproofNode.sandbox_controller_core.maintenance.slots.HostSlotPhase.Occupied))

/-- Exact agreement between `classify_physical_slot_record` and
`decide_inventory_launch_lookup` inside `sandproof-node`. -/
@[qedup.spec id := "node_inventory_launch_agreement", root := "sandproof_node::linux::inventory::decide_inventory_launch_lookup"]
def NodeInventoryLaunchAgreement : Prop :=
  ∀ (p : Option NodePhase),
    (Extracted.SandproofNode.linux.inventory.classify_physical_slot_record p =
        ok Extracted.SandproofNode.linux.inventory.PhysicalSlotRecordAction.InspectOccupied ↔
      Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup true p =
        ok Extracted.SandproofNode.linux.inventory.InventoryLaunchLookupDecision.UseLaunchOptions) ∧
    ((Extracted.SandproofNode.linux.inventory.classify_physical_slot_record p =
        ok Extracted.SandproofNode.linux.inventory.PhysicalSlotRecordAction.SkipRetiring ∨
      Extracted.SandproofNode.linux.inventory.classify_physical_slot_record p =
        ok Extracted.SandproofNode.linux.inventory.PhysicalSlotRecordAction.RejectMissingHostSlot) →
      Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup true p =
        ok Extracted.SandproofNode.linux.inventory.InventoryLaunchLookupDecision.RejectMismatchedHostContext) ∧
    (Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup false p =
      ok Extracted.SandproofNode.linux.inventory.InventoryLaunchLookupDecision.RejectMissingLaunchInputs)

/-- **Master cross-function completeness theorem** permanently eliminating the PR #1335 bug class:
for every one of the 6 legal WAL lag shapes admitted by `audit_host_slot_context_pair`,
`startup_slot_launch_action` (`sandproof-controller-service`) and
`classify_physical_slot_record` / `decide_inventory_launch_lookup` (`sandproof-node`) agree 100%. -/
@[qedup.spec id := "crash_startup_admission_completeness", root := "sandproof_node::linux::inventory::classify_physical_slot_record"]
def CrashStartupAdmissionCompleteness : Prop :=
  (∀ (durable : SvcContext) (durable_phase : SvcPhase)
    (observed : Option (SvcContext × SvcPhase)) (can_install : Bool),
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
      let nodePhase := obsPhase.map mapHostSlotPhase
      let launchAct :=
        Extracted.SandproofControllerService.startup_inventory.startup_slot_launch_action
          durable_phase obsPhase
      let physAct :=
        Extracted.SandproofNode.linux.inventory.classify_physical_slot_record nodePhase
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
        launchAct = ok Extracted.SandproofControllerService.startup_inventory.StartupSlotLaunchAction.SkipSlot)) ∧
  (∀ (durable : SvcContext) (can_install : Bool),
    Extracted.SandproofControllerService.startup_inventory.audit_host_slot_context_pair
        durable
        Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Releasing
        (some (durable,
          Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Occupied))
        can_install =
      ok Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission.AdmitReleaseLagOccupied ∧
    Extracted.SandproofControllerService.startup_inventory.startup_slot_launch_action
        Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Releasing
        (some Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Occupied) =
      ok Extracted.SandproofControllerService.startup_inventory.StartupSlotLaunchAction.IncludeLaunchOptions ∧
    Extracted.SandproofNode.linux.inventory.classify_physical_slot_record
        (some Extracted.SandproofNode.sandbox_controller_core.maintenance.slots.HostSlotPhase.Occupied) =
      ok Extracted.SandproofNode.linux.inventory.PhysicalSlotRecordAction.InspectOccupied ∧
    Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup
        true
        (some Extracted.SandproofNode.sandbox_controller_core.maintenance.slots.HostSlotPhase.Occupied) =
      ok Extracted.SandproofNode.linux.inventory.InventoryLaunchLookupDecision.UseLaunchOptions)

/-- The sole phase pair where `classify_physical_slot_record` returns `InspectOccupied`
while `startup_slot_launch_action` returns `SkipSlot` is `(Free, some Occupied)`, which
`audit_host_slot_context_pair` unconditionally rejects with `RejectInvalidPhaseLag`. -/
@[qedup.spec id := "crash_startup_admission_completeness_rejects_invalid_lag", root := "sandproof_node::linux::inventory::classify_physical_slot_record"]
def CrashStartupAdmissionCompletenessRejectsInvalidLag : Prop :=
  ∀ (durable current : SvcContext) (can_install : Bool),
    Extracted.SandproofNode.linux.inventory.classify_physical_slot_record
        (some (mapHostSlotPhase
          Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Occupied)) =
      ok Extracted.SandproofNode.linux.inventory.PhysicalSlotRecordAction.InspectOccupied ∧
    Extracted.SandproofControllerService.startup_inventory.startup_slot_launch_action
        Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Free
        (some Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Occupied) =
      ok Extracted.SandproofControllerService.startup_inventory.StartupSlotLaunchAction.SkipSlot ∧
    Extracted.SandproofControllerService.startup_inventory.audit_host_slot_context_pair
        durable
        Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Free
        (some (current,
          Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Occupied))
        can_install =
      ok Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission.RejectInvalidPhaseLag

end Proofs.Units.HostNode.Inventory
