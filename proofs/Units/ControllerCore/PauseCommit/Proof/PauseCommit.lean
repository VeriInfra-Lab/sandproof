import Qedup
import Proofs.Units.ControllerCore.PauseCommit.Contract

namespace Proofs.Units.ControllerCore.PauseCommit

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.model
open Extracted.SandboxControllerCore.ids
open Extracted.SandboxControllerCore.capture
open Extracted.SandboxControllerCore.worker
open Extracted.SandboxControllerCore.worker.pause_stop

@[qedup.proof of := CaptureHandoffAcceptedCannotStop]
theorem capture_handoff_accepted_cannot_stop_ok : CaptureHandoffAcceptedCannotStop := by
  simp [CaptureHandoffAcceptedCannotStop, CaptureHandoff.accepted,
    CaptureHandoff.may_stop_original,
    CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
    CaptureCommit.read_discriminant, bind_tc_ok]

@[qedup.proof of := CaptureHandoffMayStopIff]
theorem capture_handoff_may_stop_iff_ok : CaptureHandoffMayStopIff := by
  intro h
  cases hc : h.commit <;> cases he : h.eligibility <;> cases hu : h.unload_source <;>
    simp [CaptureHandoff.may_stop_original, hc, he, hu,
      CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
      CaptureCommit.read_discriminant,
      RestoreEligibility.Insts.CoreCmpPartialEqRestoreEligibility.eq,
      RestoreEligibility.read_discriminant, bind_tc_ok]

@[qedup.proof of := CaptureHandoffObserveAfterRevokedCannotStop]
theorem capture_handoff_observe_after_revoked_cannot_stop_ok :
    CaptureHandoffObserveAfterRevokedCannotStop := by
  intro h h' hRev hObs
  cases hcw : h.capture_work
  · simp [CaptureHandoff.observe_bundle, hcw] at hObs
  · cases hus : h.unload_source
    · cases hc : h.commit
      · simp [CaptureHandoff.observe_bundle, hcw, hus, hc, hRev,
          CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
          CaptureCommit.read_discriminant,
          RestoreEligibility.Insts.CoreCmpPartialEqRestoreEligibility.eq,
          RestoreEligibility.read_discriminant, bind_tc_ok] at hObs
        subst hObs
        simp [CaptureHandoff.may_stop_original, hRev,
          CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
          CaptureCommit.read_discriminant,
          RestoreEligibility.Insts.CoreCmpPartialEqRestoreEligibility.eq,
          RestoreEligibility.read_discriminant, bind_tc_ok]
      · simp [CaptureHandoff.observe_bundle, hcw, hus, hc, hRev,
          CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
          CaptureCommit.read_discriminant,
          RestoreEligibility.Insts.CoreCmpPartialEqRestoreEligibility.eq,
          RestoreEligibility.read_discriminant, bind_tc_ok] at hObs
        subst hObs
        simp [CaptureHandoff.may_stop_original, hRev,
          CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
          CaptureCommit.read_discriminant,
          RestoreEligibility.Insts.CoreCmpPartialEqRestoreEligibility.eq,
          RestoreEligibility.read_discriminant, bind_tc_ok]
      · simp [CaptureHandoff.observe_bundle, hcw, hus, hc,
          CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
          CaptureCommit.read_discriminant, bind_tc_ok] at hObs
    · simp [CaptureHandoff.observe_bundle, hcw, hus] at hObs

@[qedup.proof of := CommitSnapshotRejectsWrongPhase]
theorem commit_snapshot_rejects_wrong_phase_ok : CommitSnapshotRejectsWrongPhase := by
  intro world sandbox epoch gen snapshot manifest stored record
    hSnap hSandbox hEpoch hGen hManifest hStoredSandbox hWrongPhase
  subst hEpoch hGen hManifest
  unfold commit_snapshot
  rw [hSnap, bind_tc_ok]
  dsimp only
  rw [hSandbox, bind_tc_ok]
  dsimp only
  simp only [bne_self_eq_false, Bool.false_eq_true, ↓reduceIte]
  simp only [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
    SnapshotManifestRef.Insts.CoreCmpPartialEqSnapshotManifestRef,
    SnapshotManifestRef.Insts.CoreCmpPartialEqSnapshotManifestRef.eq,
    ids.ManifestDigest.Insts.CoreCmpPartialEqManifestDigest.eq,
    ids.SandboxId.Insts.CoreCmpPartialEqSandboxId,
    ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq,
    hStoredSandbox, decide_true, Bool.not_true, bind_tc_ok, Bool.false_eq_true, ↓reduceIte]
  cases hp : record.phase
  · simp [Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
  · simp [Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
  · exact absurd hp hWrongPhase
  · simp [Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
  · simp [Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
  · simp [Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]

@[qedup.proof of := StopVmPausingRequiresStopPermit]
theorem stop_vm_pausing_requires_stop_permit_ok : StopVmPausingRequiresStopPermit := by
  intro world sandbox epoch gen vm record storedVm planKey plan handoff
    hSandbox hVm hEpoch hGen hStoredVmSandbox hPhase hCurrentVm hTerm hStatus
    hFence hPlan hPlanVm hCapture hNoStop
  subst hEpoch hGen
  unfold stop_vm
  rw [hSandbox, bind_tc_ok]
  dsimp only
  rw [hVm, bind_tc_ok]
  dsimp only
  simp only [bne_self_eq_false, Bool.false_eq_true, ↓reduceIte]
  have hSameSandbox :
      core.cmp.PartialEq.ne.trait_default
        ids.SandboxId.Insts.CoreCmpPartialEqSandboxId storedVm.sandbox sandbox = ok false := by
    simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq, hStoredVmSandbox]
  rw [hSameSandbox, bind_tc_ok]
  simp only [Bool.false_eq_true, ↓reduceIte]
  rw [hStatus]
  simp only [stoppable_vm_status, bind_tc_ok, ↓reduceIte]
  rw [hPhase]
  simp only [Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant,
    decide_true, bind_tc_ok, ↓reduceIte]
  have hSameVm :
      core.cmp.PartialEq.ne.trait_default
        (core.option.Option.Insts.CoreCmpPartialEqOption
          ids.VmId.Insts.CoreCmpPartialEqVmId)
        record.current_vm (some vm) = ok false := by
    simp [hCurrentVm, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      core.option.Option.Insts.CoreCmpPartialEqOption.eq,
      ids.VmId.Insts.CoreCmpPartialEqVmId.eq]
  rw [hSameVm, bind_tc_ok]
  simp only [Bool.false_eq_true, ↓reduceIte, hTerm]
  have hFrozen :
      core.cmp.PartialEq.ne.trait_default
        model.VmStatus.Insts.CoreCmpPartialEqVmStatus
        VmStatus.Frozen VmStatus.Frozen = ok false := by
    simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      VmStatus.Insts.CoreCmpPartialEqVmStatus.eq,
      VmStatus.read_discriminant]
  rw [hFrozen, bind_tc_ok]
  simp only [Bool.false_eq_true, ↓reduceIte]
  rw [hFence, bind_tc_ok]
  have hFenceEq :
      core.cmp.PartialEq.ne.trait_default
        (core.option.Option.Insts.CoreCmpPartialEqOption
          (core.cmp.PartialEqShared
            model.WorkerFence.Insts.CoreCmpPartialEqWorkerFence))
        (some { epoch := record.epoch, terminal := false })
        (some { epoch := record.epoch, terminal := false }) = ok false := by
    simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      core.option.Option.Insts.CoreCmpPartialEqOption.eq,
      core.cmp.impls.PartialEqShared.eq,
      WorkerFence.Insts.CoreCmpPartialEqWorkerFence.eq]
  rw [hFenceEq, bind_tc_ok]
  simp only [Bool.false_eq_true, ↓reduceIte]
  have hPlanVmEq :
      core.cmp.PartialEq.ne.trait_default
        (core.option.Option.Insts.CoreCmpPartialEqOption
          ids.VmId.Insts.CoreCmpPartialEqVmId)
        plan.vm (some vm) = ok false := by
    simp [hPlanVm, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      core.option.Option.Insts.CoreCmpPartialEqOption.eq,
      ids.VmId.Insts.CoreCmpPartialEqVmId.eq]
  rw [hPlan, bind_tc_ok]
  simp [core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok,
    hPlanVmEq, hCapture, core.option.Option.is_some_and,
    P.Insts.CoreOpsFunctionFnOnceTupleCaptureHandoffBool.call_once, hNoStop]

end Proofs.Units.ControllerCore.PauseCommit
