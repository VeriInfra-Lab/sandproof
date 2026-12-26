import Qedup
import Aeneas
import Proofs.Units.HostNode.Inventory.Contract

namespace Proofs.Units.HostNode.Inventory

open Aeneas Aeneas.Std Result

@[qedup.proof of := ClassifyPhysicalSlotRecordExhaustive]
theorem classify_physical_slot_record_exhaustive_ok :
    ClassifyPhysicalSlotRecordExhaustive := by
  intro physical_phase
  cases physical_phase with
  | none =>
    simp [Extracted.SandproofNode.linux.inventory.classify_physical_slot_record]
  | some p =>
    cases p <;>
      simp [Extracted.SandproofNode.linux.inventory.classify_physical_slot_record]

@[qedup.proof of := DecideInventoryLaunchLookupExhaustive]
theorem decide_inventory_launch_lookup_exhaustive_ok :
    DecideInventoryLaunchLookupExhaustive := by
  intro has_launch_options matching_stored_phase
  cases has_launch_options with
  | false =>
    simp [Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup]
  | true =>
    cases matching_stored_phase with
    | none =>
      simp [Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup,
        Extracted.SandproofNode.linux.inventory.classify_physical_slot_record]
    | some p =>
      cases p <;>
        simp [Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup,
          Extracted.SandproofNode.linux.inventory.classify_physical_slot_record]

@[qedup.proof of := NodeInventoryLaunchAgreement]
theorem node_inventory_launch_agreement_ok :
    NodeInventoryLaunchAgreement := by
  intro p
  cases p with
  | none =>
    simp [Extracted.SandproofNode.linux.inventory.classify_physical_slot_record,
      Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup]
  | some ph =>
    cases ph <;>
      simp [Extracted.SandproofNode.linux.inventory.classify_physical_slot_record,
        Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup]

@[qedup.proof of := CrashStartupAdmissionCompleteness]
theorem crash_startup_admission_completeness_ok :
    CrashStartupAdmissionCompleteness := by
  constructor
  · intro durable durable_phase observed can_install
    dsimp only
    intro hAdm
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
        · simp [mapHostSlotPhase,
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
        · simp [mapHostSlotPhase,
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
          simp [mapHostSlotPhase,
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
        · simp [mapHostSlotPhase,
            Extracted.SandproofControllerService.startup_inventory.startup_slot_launch_action,
            Extracted.SandproofControllerService.startup_inventory.host_slot_requires_launch_options,
            bind_tc_ok,
            Extracted.SandproofNode.linux.inventory.classify_physical_slot_record]
  · intro durable can_install
    have hEqSelf :
        Extracted.SandproofControllerService.startup_inventory.host_slot_contexts_equal
          durable durable = ok true := by
      rcases durable with ⟨p, prev, ⟨o, s, g, v, n⟩⟩
      unfold Extracted.SandproofControllerService.startup_inventory.host_slot_contexts_equal
      cases prev <;> simp [bind_tc_ok]
    have hrel :
        Extracted.SandproofControllerService.startup_inventory.audit_host_slot_context_pair
          durable
          Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Releasing
          (some (durable,
            Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Occupied))
          can_install =
        ok Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission.AdmitReleaseLagOccupied := by
      have heval :
          Extracted.SandproofControllerService.startup_inventory.audit_host_slot_context_pair
            durable
            Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Releasing
            (some (durable,
              Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots.HostSlotPhase.Occupied))
            can_install =
          (do let b ← Extracted.SandproofControllerService.startup_inventory.host_slot_contexts_equal
                durable durable
              if b then
                ok Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission.AdmitReleaseLagOccupied
              else
                ok Extracted.SandproofControllerService.startup_inventory.ContextPairAdmission.RejectBindingMismatch) := rfl
      rw [heval, hEqSelf]
      simp [bind_tc_ok]
    exact ⟨hrel,
      by simp [Extracted.SandproofControllerService.startup_inventory.startup_slot_launch_action,
        Extracted.SandproofControllerService.startup_inventory.host_slot_requires_launch_options,
        bind_tc_ok],
      by simp [Extracted.SandproofNode.linux.inventory.classify_physical_slot_record],
      by simp [Extracted.SandproofNode.linux.inventory.decide_inventory_launch_lookup,
        Extracted.SandproofNode.linux.inventory.classify_physical_slot_record]⟩

@[qedup.proof of := CrashStartupAdmissionCompletenessRejectsInvalidLag]
theorem crash_startup_admission_completeness_rejects_invalid_lag_ok :
    CrashStartupAdmissionCompletenessRejectsInvalidLag := by
  intro durable current can_install
  exact ⟨
    by simp [mapHostSlotPhase,
      Extracted.SandproofNode.linux.inventory.classify_physical_slot_record],
    by simp [Extracted.SandproofControllerService.startup_inventory.startup_slot_launch_action,
      Extracted.SandproofControllerService.startup_inventory.host_slot_requires_launch_options,
      bind_tc_ok],
    rfl⟩

end Proofs.Units.HostNode.Inventory
