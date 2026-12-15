import Qedup
import Proofs.Units.ControllerService.RestoreClaim.Contract

namespace Proofs.Units.ControllerService.RestoreClaim

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.sandbox_controller_core.ids
open Extracted.SandproofControllerService.sandbox_controller_core.request
open Extracted.SandproofControllerService.controller.lifecycle_inbox.model
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.restore

@[qedup.proof of := DecideActivationClaimRejectsWithoutMaterialUse]
theorem decide_activation_claim_rejects_without_material_use_ok :
    DecideActivationClaimRejectsWithoutMaterialUse := by
  intro claim action hMat
  simp [decide_activation_claim, hMat]

@[qedup.proof of := DecideActivationClaimRecordsFirstActivation]
theorem decide_activation_claim_records_first_activation_ok :
    DecideActivationClaimRecordsFirstActivation := by
  intro claim action s e g v hMat hCmd hAct
  simp [decide_activation_claim,
    _root_.sandbox_controller_core.model.EffectId.command,
    hMat, hCmd, hAct, bind_tc_ok]

@[qedup.proof of := DecideActivationClaimAllowsSameReplay]
theorem decide_activation_claim_allows_same_replay_ok :
    DecideActivationClaimAllowsSameReplay := by
  intro claim action s e g v hMat hCmd hAct
  simp [decide_activation_claim,
    _root_.sandbox_controller_core.model.EffectId.command,
    _root_.sandproof_protocol.WorkAction.Insts.CoreCmpPartialEqWorkAction.eq,
    _root_.sandbox_controller_core.model.EffectId.Insts.CoreCmpPartialEqEffectId.eq,
    hMat, hCmd, hAct, bind_tc_ok]

@[qedup.proof of := DecideActivationClaimWriteOnceBarrier]
theorem decide_activation_claim_write_once_barrier_ok :
    DecideActivationClaimWriteOnceBarrier := by
  intro claim orig action s e g v hMat hCmd hAct hNeq
  simp only [decide_activation_claim,
    _root_.sandbox_controller_core.model.EffectId.command,
    hMat, hCmd, hAct, bind_tc_ok, ↓reduceIte]
  rcases orig with ⟨oi, oc⟩
  rcases action with ⟨ai, ac⟩
  simp only [_root_.sandproof_protocol.WorkAction.Insts.CoreCmpPartialEqWorkAction.eq,
    _root_.sandbox_controller_core.model.EffectId.Insts.CoreCmpPartialEqEffectId.eq]
  by_cases hi : oi = ai
  · have hc : oc ≠ ac := by
      intro heq
      apply hNeq
      subst hi heq
      rfl
    simp [hi, hc, bind_tc_ok]
  · simp [hi, bind_tc_ok]

@[qedup.proof of := DecideActivationClaimAllowsNonActivate]
theorem decide_activation_claim_allows_non_activate_ok :
    DecideActivationClaimAllowsNonActivate := by
  intro claim action hMat hNotAct
  cases hCmd : action.command.logical.command
  all_goals
    try (exact False.elim (hNotAct _ _ _ _ hCmd))
  all_goals
    simp [decide_activation_claim, _root_.sandbox_controller_core.model.EffectId.command,
      hMat, hCmd, bind_tc_ok]

private theorem permits_resume_claim_total
    (claim : RestoreClaim) (request : ResumeRequest) (row : SandboxRecord)
    (target_snapshot : Option RestoreSource) :
    ∃ b : Bool, permits_resume_claim claim request row target_snapshot = ok b := by
  unfold permits_resume_claim
  simp only [
    _root_.sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq,
    _root_.sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
    _root_.sandbox_controller_core.model.Actor.Insts.CoreCmpPartialEqActor.eq,
    _root_.sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq,
    _root_.sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
    _root_.core.option.Option.Insts.CoreCmpPartialEqOption.eq,
    _root_.sandbox_controller_core.model.RestoreSource.Insts.CoreCmpPartialEqRestoreSource.eq,
    lift,
    bind_tc_ok]
  by_cases h1 : claim.«local».sandbox = request.sandbox
  · by_cases h2 : claim.«local».operation = request.operation
    · by_cases h3 : request.actor = Actor.Tenant claim.«local».owner
      · by_cases h4 : row.owner = claim.«local».owner
        · cases ht : row.terminal
          · cases hAdd : U64.checked_add row.generation 1#u64 with
            | none => exact ⟨false, by simp [h1, h2, h3, h4]⟩
            | some nextGen =>
              by_cases hGen : nextGen = claim.generation
              · cases hp : row.phase
                · exact ⟨false, by simp [h1, h2, h3, h4, hAdd, hGen, hp,
                    core.cmp.PartialEqU64, core.cmp.impls.PartialEqU64.eq]⟩
                · exact ⟨false, by simp [h1, h2, h3, h4, hAdd, hGen, hp,
                    core.cmp.PartialEqU64, core.cmp.impls.PartialEqU64.eq]⟩
                · exact ⟨false, by simp [h1, h2, h3, h4, hAdd, hGen, hp,
                    core.cmp.PartialEqU64, core.cmp.impls.PartialEqU64.eq]⟩
                · cases hm : claim.material_use
                  · exact ⟨false, by simp [h1, h2, h3, h4, hAdd, hGen, hp, hm,
                      core.cmp.PartialEqU64, core.cmp.impls.PartialEqU64.eq]⟩
                  · cases ha : claim.activation
                    · cases hts : target_snapshot with
                      | none =>
                        exact ⟨false, by simp [h1, h2, h3, h4, hAdd, hGen, hp, hm, ha, hts,
                          core.option.Option.is_none, core.option.Option.is_some,
                          core.cmp.PartialEqU64, core.cmp.impls.PartialEqU64.eq]⟩
                      | some rs1 =>
                        cases hds : row.durable_snapshot with
                        | none =>
                          exact ⟨false, by simp [h1, h2, h3, h4, hAdd, hGen, hp, hm, ha, hts, hds,
                            core.option.Option.is_none, core.option.Option.is_some,
                            core.cmp.PartialEqU64, core.cmp.impls.PartialEqU64.eq]⟩
                        | some rs2 =>
                          by_cases hEq : rs1 = rs2
                          · exact ⟨true, by simp [h1, h2, h3, h4, hAdd, hGen, hp, hm, ha, hts, hds, hEq,
                              core.option.Option.is_none, core.option.Option.is_some,
                              core.cmp.PartialEqU64, core.cmp.impls.PartialEqU64.eq]⟩
                          · exact ⟨false, by simp [h1, h2, h3, h4, hAdd, hGen, hp, hm, ha, hts, hds, hEq,
                              core.option.Option.is_none, core.option.Option.is_some,
                              core.cmp.PartialEqU64, core.cmp.impls.PartialEqU64.eq]⟩
                    · exact ⟨false, by simp [h1, h2, h3, h4, hAdd, hGen, hp, hm, ha,
                        core.option.Option.is_none,
                        core.cmp.PartialEqU64, core.cmp.impls.PartialEqU64.eq]⟩
                · exact ⟨false, by simp [h1, h2, h3, h4, hAdd, hGen, hp,
                    core.cmp.PartialEqU64, core.cmp.impls.PartialEqU64.eq]⟩
                · exact ⟨false, by simp [h1, h2, h3, h4, hAdd, hGen, hp,
                    core.cmp.PartialEqU64, core.cmp.impls.PartialEqU64.eq]⟩
              · exact ⟨false, by simp [h1, h2, h3, h4, hAdd, hGen,
                  core.cmp.PartialEqU64, core.cmp.impls.PartialEqU64.eq]⟩
          · exact ⟨false, by simp [h1, h2, h3, h4, ht]⟩
        · exact ⟨false, by simp [h1, h2, h3, h4]⟩
      · exact ⟨false, by simp [h1, h2, h3]⟩
    · exact ⟨false, by simp [h1, h2]⟩
  · exact ⟨false, by simp [h1]⟩

@[qedup.proof of := PermitsResumeClaimIff]
theorem permits_resume_claim_iff_ok : PermitsResumeClaimIff := by
  intro claim request row target_snapshot
  unfold permits_resume_claim
  simp only [
    _root_.sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq,
    _root_.sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
    _root_.sandbox_controller_core.model.Actor.Insts.CoreCmpPartialEqActor.eq,
    _root_.sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq,
    _root_.sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
    _root_.core.option.Option.Insts.CoreCmpPartialEqOption.eq,
    _root_.sandbox_controller_core.model.RestoreSource.Insts.CoreCmpPartialEqRestoreSource.eq,
    lift,
    bind_tc_ok]
  by_cases h1 : claim.«local».sandbox = request.sandbox
  · by_cases h2 : claim.«local».operation = request.operation
    · by_cases h3 : request.actor = Actor.Tenant claim.«local».owner
      · by_cases h4 : row.owner = claim.«local».owner
        · cases ht : row.terminal
          · cases hAdd : U64.checked_add row.generation 1#u64 with
            | none =>
              simp [h1, h2, h3, h4, ht, hAdd]
            | some nextGen =>
              by_cases hGen : nextGen = claim.generation
              · cases hp : row.phase <;> cases hm : claim.material_use <;>
                  cases ha : claim.activation <;> cases hts : target_snapshot <;>
                  cases hds : row.durable_snapshot <;>
                  simp [h1, h2, h3, h4, ht, hAdd, hGen, hp, hm, ha, hts, hds,
                    core.option.Option.is_none, core.option.Option.is_some,
                    core.cmp.PartialEqU64, core.cmp.impls.PartialEqU64.eq]
              · simp [h1, h2, h3, h4, ht, hAdd, hGen,
                  core.cmp.PartialEqU64, core.cmp.impls.PartialEqU64.eq]
          · simp [h1, h2, h3, h4, ht]
        · simp [h1, h2, h3, h4]
      · simp [h1, h2, h3]
    · simp [h1, h2]
  · simp [h1]

@[qedup.proof of := PermitsResumeClaimRejectsReloadedOrIneligible]
theorem permits_resume_claim_rejects_reloaded_or_ineligible_ok :
    PermitsResumeClaimRejectsReloadedOrIneligible := by
  intro claim request row target_snapshot hInelig
  rcases permits_resume_claim_total claim request row target_snapshot with ⟨b, hb⟩
  cases b
  · exact hb
  · have hAll := (permits_resume_claim_iff_ok claim request row target_snapshot).mp hb
    rcases hAll with ⟨_, _, _, _, hTerm, _, hPhase, hMat, hAct, _, _⟩
    rcases hInelig with hBadAct | hBadMat | hBadTerm | hBadPhase
    · exact absurd hAct hBadAct
    · rw [hMat] at hBadMat; cases hBadMat
    · rw [hTerm] at hBadTerm; cases hBadTerm
    · exact absurd hPhase hBadPhase

@[qedup.proof of := PermitsNewRestoreRecordForbidsRetired]
theorem permits_new_restore_record_forbids_retired_ok :
    PermitsNewRestoreRecordForbidsRetired := by
  intro record state session_inc source_inc target_inc
  unfold permits_new_restore_record
  cases hr : record.retirement <;> cases hc : state.current <;> cases ht : state.terminal <;>
    cases hs : session_inc with
    | none =>
      simp [core.option.Option.is_none,
        _root_.core.option.Option.Insts.CoreCmpPartialEqOption.eq]
    | some si =>
      by_cases hsi : si = source_inc
      · cases hAdd : U64.checked_add source_inc.val 1#u64 with
        | none =>
          simp [core.option.Option.is_none,
            _root_.core.option.Option.Insts.CoreCmpPartialEqOption.eq,
            _root_.sandproof_protocol.lifecycle.identity.IncarnationId.Insts.CoreCmpPartialEqIncarnationId.eq,
            _root_.sandproof_protocol.lifecycle.identity.IncarnationId.checked_next,
            core.result.Result.ok, hr, hc, ht, hsi, hAdd, bind_tc_ok]
        | some next =>
          by_cases hNext : next = target_inc.val
          · have hInc : ({ val := next } : sandproof_protocol.lifecycle.identity.IncarnationId) = target_inc := by
              cases target_inc
              simpa using hNext
            simp [core.option.Option.is_none,
              _root_.core.option.Option.Insts.CoreCmpPartialEqOption.eq,
              _root_.sandproof_protocol.lifecycle.identity.IncarnationId.Insts.CoreCmpPartialEqIncarnationId.eq,
              _root_.sandproof_protocol.lifecycle.identity.IncarnationId.checked_next,
              core.result.Result.ok, hr, hc, ht, hsi, hAdd, hNext, hInc, bind_tc_ok]
          · have hInc : ({ val := next } : sandproof_protocol.lifecycle.identity.IncarnationId) ≠ target_inc := by
              intro hEq
              apply hNext
              cases target_inc
              cases hEq
              rfl
            simp [core.option.Option.is_none,
              _root_.core.option.Option.Insts.CoreCmpPartialEqOption.eq,
              _root_.sandproof_protocol.lifecycle.identity.IncarnationId.Insts.CoreCmpPartialEqIncarnationId.eq,
              _root_.sandproof_protocol.lifecycle.identity.IncarnationId.checked_next,
              core.result.Result.ok, hr, hc, ht, hsi, hAdd, hNext, hInc, bind_tc_ok]
      · simp [core.option.Option.is_none,
          _root_.core.option.Option.Insts.CoreCmpPartialEqOption.eq,
          _root_.sandproof_protocol.lifecycle.identity.IncarnationId.Insts.CoreCmpPartialEqIncarnationId.eq,
          hsi, bind_tc_ok]

end Proofs.Units.ControllerService.RestoreClaim
