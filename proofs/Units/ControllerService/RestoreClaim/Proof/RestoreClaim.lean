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

@[qedup.proof of := PermitsResumeClaimRejectsReloadedOrIneligible]
theorem permits_resume_claim_rejects_reloaded_or_ineligible_ok :
    PermitsResumeClaimRejectsReloadedOrIneligible := by
  intro claim request row target_snapshot hInelig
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
  rcases hInelig with hAct | hMat | hTerm | hPhase
  · cases hca : claim.activation with
    | none => exact absurd hca hAct
    | some _ =>
      cases U64.checked_add row.generation 1#u64 <;>
        simp [core.option.Option.is_none]
  · cases U64.checked_add row.generation 1#u64 <;>
      simp [hMat]
  · simp [hTerm]
  · cases U64.checked_add row.generation 1#u64 <;>
      simp [hPhase]

@[qedup.proof of := PermitsNewRestoreRecordForbidsRetired]
theorem permits_new_restore_record_forbids_retired_ok :
    PermitsNewRestoreRecordForbidsRetired := by
  intro record state session_inc source_inc target_inc hForbid
  unfold permits_new_restore_record
  rcases hForbid with hRet | hCurr | hTerm
  · cases hr : record.retirement with
    | none => exact absurd hr hRet
    | some _ => simp [core.option.Option.is_none]
  · simp [hCurr]
  · simp [hTerm]

end Proofs.Units.ControllerService.RestoreClaim
