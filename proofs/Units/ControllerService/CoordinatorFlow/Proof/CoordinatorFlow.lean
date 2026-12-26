import Qedup
import Aeneas
import Proofs.Units.ControllerService.CoordinatorFlow.Contract

namespace Proofs.Units.ControllerService.CoordinatorFlow

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.sandbox_controller_core.ids
open Extracted.SandproofControllerService.application.coordinator.lifecycle_unload
open Extracted.SandproofControllerService.application.coordinator.recovery
open Extracted.SandproofControllerService.application.coordinator.execution

@[qedup.proof of := DecideBranchFreezeActionExhaustive]
theorem decide_branch_freeze_action_exhaustive_ok :
    DecideBranchFreezeActionExhaustive := by
  intro phase routes_and_pins_drained lease_unknown host_drained has_receipt
  cases phase <;> cases routes_and_pins_drained <;> cases lease_unknown <;>
    cases host_drained <;> cases has_receipt <;>
    simp [decide_branch_freeze_action]

@[qedup.proof of := PermitsUnlaunchedAbortIff]
theorem permits_unlaunched_abort_iff_ok :
    PermitsUnlaunchedAbortIff := by
  intro cmd status sandbox_terminal journal_permit_present
  cases cmd <;> cases status with
  | none =>
    cases sandbox_terminal <;> cases journal_permit_present <;>
      simp [permits_unlaunched_abort]
  | some st =>
    cases st <;> cases sandbox_terminal <;> cases journal_permit_present <;>
      simp [permits_unlaunched_abort]

private theorem operation_key_eq_iff (a b : OperationKey) :
    (a.sandbox = b.sandbox ∧ a.operation = b.operation) ↔ a = b := by
  cases a; cases b; simp

@[qedup.proof of := MatchesCleanupIdentityIff]
theorem matches_cleanup_identity_iff_ok :
    MatchesCleanupIdentityIff := by
  intro key origin generation row plan
  unfold matches_cleanup_identity
  rcases origin with org_key | org_sbx
  · cases row.current_operation <;> simp
  · by_cases horg : org_sbx = key.sandbox
    · subst horg
      cases hterm : row.terminal
      · cases hph : row.phase
        all_goals try (cases row.current_operation <;> simp; done)
        cases row.current_operation with
        | none => simp
        | some op =>
          by_cases hopid : op.id = key.operation
          · by_cases hgen : row.generation = generation
            · by_cases hpks : plan.key.sandbox = key.sandbox
              · by_cases hpko : plan.key.operation = key.operation
                · have hpk : plan.key = key :=
                    (operation_key_eq_iff plan.key key).mp ⟨hpks, hpko⟩
                  by_cases hpg : plan.generation = generation
                  · simp [hopid, hgen, hpk, hpg]
                  · simp [hopid, hgen, hpks, hpko, hpg]
                · have hpkne : plan.key ≠ key := fun h =>
                    hpko ((operation_key_eq_iff plan.key key).mpr h).2
                  simp [hopid, hgen, hpks, hpko, hpkne]
              · have hpkne : plan.key ≠ key := fun h =>
                  hpks ((operation_key_eq_iff plan.key key).mpr h).1
                simp [hopid, hgen, hpks, hpkne]
            · simp [hopid, hgen]
          · simp [hopid]
      · cases row.current_operation <;> simp
    · cases row.current_operation <;> simp [horg]

private theorem operation_origin_match_iff
    (org : EffectOrigin) (s : SandboxId) (op : OperationId) :
    (match org with
     | EffectOrigin.Operation ok_key =>
       if ok_key.sandbox = s then ok (decide (ok_key.operation = op)) else ok false
     | EffectOrigin.Maintenance _ => ok false) = ok true ↔
    org = EffectOrigin.Operation { sandbox := s, operation := op } := by
  cases org with
  | Maintenance _ => simp
  | Operation ok_key =>
    rcases ok_key with ⟨os, oo⟩
    by_cases hs : os = s <;> by_cases ho : oo = op <;> simp [hs, ho]

@[qedup.proof of := MatchesCaptureActionIdentityIff]
theorem matches_capture_action_identity_iff_ok :
    MatchesCaptureActionIdentityIff := by
  intro has_full_capture capture_op cmd action_attempt logical cleanup_target_ok
  unfold matches_capture_action_identity
  cases capture_op with
  | none => simp
  | some op =>
    cases has_full_capture
    · simp
    · by_cases hatt : logical.current_attempt = action_attempt
      · cases cmd <;>
          simp [hatt, command_sandbox, MatchesCaptureActionIdentityIff.cmd_sandbox]
        all_goals
          try (exact operation_origin_match_iff logical.origin _ op)
        all_goals
          try (
            cases cleanup_target_ok with
            | none => simp
            | some b => cases b <;> simp)
      · simp [hatt]

@[qedup.proof of := PermitsHostSlotBindingIff]
theorem permits_host_slot_binding_iff_ok :
    PermitsHostSlotBindingIff := by
  intro record status settled_prior cmd
  unfold permits_host_slot_binding
  cases status with
  | some st =>
    cases st
    all_goals try (simp; done)
    all_goals
      cases settled_prior
      · cases hterm : record.terminal
        · simp
        · cases hph : record.phase
          all_goals try (simp; done)
          cases hvm : record.current_vm with
          | some _ => simp [core.option.Option.is_some]
          | none => cases cmd <;> simp [core.option.Option.is_some]
      · simp
  | none =>
    cases settled_prior
    · cases hterm : record.terminal
      · simp
      · cases hph : record.phase
        all_goals try (simp; done)
        cases hvm : record.current_vm with
        | some _ => simp [core.option.Option.is_some]
        | none => cases cmd <;> simp [core.option.Option.is_some]
    · simp

@[qedup.proof of := NeedsEffectRecoveryIff]
theorem needs_effect_recovery_iff_ok :
    NeedsEffectRecoveryIff := by
  intro discharged status committed_active
  unfold needs_effect_recovery
  cases discharged
  · cases status with
    | none => simp
    | some st =>
      cases st with
      | Committed =>
        cases committed_active with
        | none => simp [bind_tc_ok]
        | some b => cases b <;> simp [bind_tc_ok]
      | Dispatched => simp
      | OutcomeUnknown => simp
      | Acknowledged _ => simp
      | RetiredByStop _ => simp
      | RetiredByCaptureEnd _ => simp
      | RetiredByCaptureDrain _ => simp
  · simp

@[qedup.proof of := MatchesReclaimTargetIff]
theorem matches_reclaim_target_iff_ok :
    MatchesReclaimTargetIff := by
  intro cmd journal_matches terminal_revoking
  unfold matches_reclaim_target classify_reclaim_target
  cases terminal_revoking <;> cases journal_matches with
  | none =>
    cases cmd with
    | ConfigureNetwork _ _ _ _ _ np =>
      cases np <;> simp [MatchesReclaimTargetIff.reclaim_requires_check, bind_tc_ok]
    | InstallFence _ _ b =>
      cases b <;> simp [MatchesReclaimTargetIff.reclaim_requires_check, bind_tc_ok]
    | _ => simp [MatchesReclaimTargetIff.reclaim_requires_check, bind_tc_ok]
  | some b =>
    cases b <;> cases cmd with
    | ConfigureNetwork _ _ _ _ _ np =>
      cases np <;> simp [MatchesReclaimTargetIff.reclaim_requires_check, bind_tc_ok]
    | InstallFence _ _ b =>
      cases b <;> simp [MatchesReclaimTargetIff.reclaim_requires_check, bind_tc_ok]
    | _ => simp [MatchesReclaimTargetIff.reclaim_requires_check, bind_tc_ok]

@[qedup.proof of := PermitsWorkflowResourceReclaimedIff]
theorem permits_workflow_resource_reclaimed_iff_ok :
    PermitsWorkflowResourceReclaimedIff := by
  intro in_reclaimed_set row terminal_cleanup_ok all_vms_reclaimed all_slots_closed_and_reclaimed
  unfold permits_workflow_resource_reclaimed
  cases in_reclaimed_set
  · cases row with
    | none => simp
    | some r =>
      cases hterm : r.terminal
      · cases hph : r.phase <;> cases hsnap : r.durable_snapshot <;>
          cases all_vms_reclaimed <;> cases all_slots_closed_and_reclaimed <;>
          simp [hterm, hph, hsnap]
      · cases terminal_cleanup_ok with
        | none => simp [hterm]
        | some b => cases b <;> simp [hterm]
  · simp

@[qedup.proof of := ReconcileDispatchedPostCommitActionExhaustive]
theorem reconcile_dispatched_post_commit_action_exhaustive_ok :
    ReconcileDispatchedPostCommitActionExhaustive := by
  intro cmd status phase sandbox_terminal capture_commit
    has_committed_expectation capture_action_matched terminal_cleanup_matched
  unfold reconcile_dispatched_post_commit_action
  cases status with
  | none => simp
  | some st =>
    cases st
    all_goals try (simp; done)
    all_goals
      cases sandbox_terminal
      · cases capture_commit with
        | none => simp
        | some cc =>
          cases cc
          all_goals try (simp; done)
          cases has_committed_expectation
          · simp
          · cases capture_action_matched
            · simp
            · cases cmd <;> cases phase <;> simp
      · cases phase
        all_goals try (simp; done)
        all_goals
          cases terminal_cleanup_matched
          · simp
          · cases cmd <;> simp

@[qedup.proof of := HostSlotRequiresLaunchOptionsIff]
theorem host_slot_requires_launch_options_iff_ok :
    HostSlotRequiresLaunchOptionsIff := by
  intro durable_phase observed_phase
  cases durable_phase <;> cases observed_phase with
  | none => simp [host_slot_requires_launch_options, startup_inventory.host_slot_requires_launch_options]
  | some obs => cases obs <;> simp [host_slot_requires_launch_options, startup_inventory.host_slot_requires_launch_options]

end Proofs.Units.ControllerService.CoordinatorFlow
