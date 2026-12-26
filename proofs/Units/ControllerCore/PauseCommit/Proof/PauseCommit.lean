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

private theorem bind_eq_ok {α β : Type} {m : Result α} {f : α → Result β} {b : β}
    (h : (m >>= f) = ok b) : ∃ a, m = ok a ∧ f a = ok b := by
  cases m using Result.cases with
  | ret a => exact ⟨a, rfl, by simpa [bind_tc_ok] using h⟩
  | vis i k => simp [bind_vis] at h
  | div => simp [bind_div] at h

@[qedup.proof of := CaptureHandoffObserveAfterRevokedCannotStop]
theorem capture_handoff_observe_after_revoked_cannot_stop_ok :
    CaptureHandoffObserveAfterRevokedCannotStop := by
  constructor
  · intro h h'
    rcases h with ⟨hc, he, hcw, hus, hoc, htd⟩
    cases hcw <;> cases hus <;> cases hc <;> cases he <;>
      simp [CaptureHandoff.observe_bundle,
        CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
        CaptureCommit.read_discriminant,
        RestoreEligibility.Insts.CoreCmpPartialEqRestoreEligibility.eq,
        RestoreEligibility.read_discriminant, bind_tc_ok, eq_comm]
  · intro h h' hRev hObs
    cases hcw : h.capture_work <;> cases hus : h.unload_source <;>
      cases hc : h.commit <;>
      simp [CaptureHandoff.observe_bundle, hcw, hus, hc, hRev,
        CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
        CaptureCommit.read_discriminant,
        RestoreEligibility.Insts.CoreCmpPartialEqRestoreEligibility.eq,
        RestoreEligibility.read_discriminant, bind_tc_ok] at hObs
    all_goals
      subst hObs
      simp [CaptureHandoff.may_stop_original, hRev,
        CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
        CaptureCommit.read_discriminant,
        RestoreEligibility.Insts.CoreCmpPartialEqRestoreEligibility.eq,
        RestoreEligibility.read_discriminant, bind_tc_ok]

@[qedup.proof of := CommitSnapshotRejectsWrongPhase]
theorem commit_snapshot_rejects_wrong_phase_ok : CommitSnapshotRejectsWrongPhase := by
  constructor
  · intro world sandbox epoch gen snapshot manifest stored record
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
  · intro world sandbox epoch gen snapshot manifest decision hOk
    unfold commit_snapshot at hOk
    rcases bind_eq_ok hOk with ⟨oSnap, hoSnap, h1⟩
    cases oSnap with
    | none => simp at h1
    | some stored =>
      dsimp only at h1
      rcases bind_eq_ok h1 with ⟨oSb, hoSb, h2⟩
      cases oSb with
      | none => simp at h2
      | some record =>
        dsimp only at h2
        by_cases h1 : (epoch != record.epoch) = true
        · simp [h1] at h2
        · simp only [h1, ↓reduceIte] at h2
          by_cases h1b : (gen != record.generation) = true
          · simp [h1b] at h2
          · simp only [h1b, ↓reduceIte] at h2
            rcases bind_eq_ok h2 with ⟨b2, _, h4⟩
            cases b2
            · simp only [Bool.false_eq_true, ↓reduceIte] at h4
              rcases bind_eq_ok h4 with ⟨b2b, _, h4b⟩
              cases b2b
              · simp only [Bool.false_eq_true, ↓reduceIte] at h4b
                rcases bind_eq_ok h4b with ⟨bPh, hbPh, h5⟩
                cases bPh
                · simp only [Bool.false_eq_true, ↓reduceIte] at h5
                  have hPh : record.phase = Phase.Pausing := by
                    cases hp : record.phase <;>
                      simp [hp, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
                        Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok] at hbPh
                    rfl
                  cases hvm : record.current_vm with
                  | none => simp [hvm] at h5
                  | some vm =>
                    simp only [hvm] at h5
                    by_cases h5g : (stored.source_generation != record.generation) = true
                    · simp [h5g] at h5
                    · simp only [h5g, ↓reduceIte] at h5
                      rcases bind_eq_ok h5 with ⟨b3, _, h6⟩
                      cases b3
                      · simp only [Bool.false_eq_true, ↓reduceIte] at h6
                        rcases bind_eq_ok h6 with ⟨bSt, hbSt, h7⟩
                        cases bSt
                        · simp only [Bool.false_eq_true, ↓reduceIte] at h7
                          have hStage : stored.stage = SnapshotStage.LocalSealed := by
                            cases hs : stored.stage <;>
                              simp [hs, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
                                SnapshotStage.Insts.CoreCmpPartialEqSnapshotStage.eq,
                                SnapshotStage.read_discriminant, bind_tc_ok] at hbSt
                            rfl
                          rcases bind_eq_ok h7 with ⟨rPlan, hrPlan, h8⟩
                          cases rPlan with
                          | Err e =>
                            simp [core.result.Result.Insts.CoreOpsTry.branch,
                              core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
                              core.convert.FromSame.from] at h8
                          | Ok p =>
                            simp only [core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok] at h8
                            rcases bind_eq_ok h8 with ⟨b4, _, h9⟩
                            cases b4
                            · simp only [Bool.false_eq_true, ↓reduceIte] at h9
                              rcases bind_eq_ok h9 with ⟨b5, _, h10⟩
                              cases b5
                              · simp only [Bool.false_eq_true, ↓reduceIte] at h10
                                rcases bind_eq_ok h10 with ⟨oCap, _, h10b⟩
                                rcases bind_eq_ok h10b with ⟨oH, _, h11⟩
                                cases oH with
                                | none => simp at h11
                                | some handoff =>
                                  dsimp only at h11
                                  rcases bind_eq_ok h11 with ⟨_, _, h12⟩
                                  rcases bind_eq_ok h12 with ⟨_, _, h13⟩
                                  rcases bind_eq_ok h13 with ⟨_, _, h14⟩
                                  rcases bind_eq_ok h14 with ⟨_, _, h15⟩
                                  rcases bind_eq_ok h15 with ⟨_, _, h16⟩
                                  split_ifs at h16
                                  · rcases bind_eq_ok h16 with ⟨_, _, h18⟩
                                    have hDec := core.result.Result.Ok.inj (Result.ok_injective h18)
                                    exact ⟨stored, record, hoSnap, hoSb, hPh, hStage, by rw [← hDec]⟩
                                  · have hDec := core.result.Result.Ok.inj (Result.ok_injective h16)
                                    exact ⟨stored, record, hoSnap, hoSb, hPh, hStage, by rw [← hDec]⟩
                              · simp at h10
                            · simp at h9
                        · simp at h7
                      · simp at h6
                · simp at h5
              · simp at h4b
            · simp at h4

@[qedup.proof of := StopVmPausingRequiresStopPermit]
theorem stop_vm_pausing_requires_stop_permit_ok : StopVmPausingRequiresStopPermit := by
  constructor
  · intro world sandbox epoch gen vm record storedVm planKey plan handoff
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
  · intro world sandbox epoch gen vm decision hOk
    unfold stop_vm at hOk
    rcases bind_eq_ok hOk with ⟨oSb, hoSb, h1⟩
    cases oSb with
    | none => simp at h1
    | some record =>
      dsimp only at h1
      rcases bind_eq_ok h1 with ⟨oVm, hoVm, h2⟩
      cases oVm with
      | none => simp at h2
      | some storedVm =>
        dsimp only at h2
        by_cases h0a : (epoch != record.epoch) = true
        · simp [h0a] at h2
        · simp only [h0a, ↓reduceIte] at h2
          by_cases h0b : (gen != storedVm.generation) = true
          · simp [h0b] at h2
          · simp only [h0b, ↓reduceIte] at h2
            rcases bind_eq_ok h2 with ⟨b0, _, h2b⟩
            cases b0
            · simp only [Bool.false_eq_true, ↓reduceIte] at h2b
              rcases bind_eq_ok h2b with ⟨b1, _, h3⟩
              cases b1
              · simp at h3
              · simp only [↓reduceIte] at h3
                rcases bind_eq_ok h3 with ⟨b2, hbPausing, h4⟩
                cases b2
                · simp only [Bool.false_eq_true, ↓reduceIte] at h4
                  rcases bind_eq_ok h4 with ⟨bRevoking, hbRevoking, h5⟩
                  cases bRevoking
                  · simp at h5
                  · simp only [↓reduceIte] at h5
                    have hRev : record.phase = Phase.Revoking := by
                      cases hp : record.phase <;>
                        simp [hp, Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant] at hbRevoking
                      rfl
                    cases hTerm : record.terminal
                    · simp [hTerm] at h5
                    · simp only [hTerm, ↓reduceIte] at h5
                      rcases bind_eq_ok h5 with ⟨_, _, h6⟩
                      rcases bind_eq_ok h6 with ⟨b4, _, h7⟩
                      cases b4
                      · simp only [Bool.false_eq_true, ↓reduceIte] at h7
                        rcases bind_eq_ok h7 with ⟨_, _, h8⟩
                        rcases bind_eq_ok h8 with ⟨_, _, h9⟩
                        have hDec := core.result.Result.Ok.inj (Result.ok_injective h9)
                        exact ⟨record, storedVm, hoSb, hoVm, Or.inr ⟨hRev, hTerm⟩, by rw [← hDec]⟩
                      · simp at h7
                · simp only [↓reduceIte] at h4
                  have hPausing : record.phase = Phase.Pausing := by
                    cases hp : record.phase <;>
                      simp [hp, Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant] at hbPausing
                    rfl
                  rcases bind_eq_ok h4 with ⟨b3, _, h5⟩
                  cases b3
                  · simp only [Bool.false_eq_true, ↓reduceIte] at h5
                    cases hTerm : record.terminal
                    · simp only [hTerm, Bool.false_eq_true, ↓reduceIte] at h5
                      rcases bind_eq_ok h5 with ⟨b4, hb4, h6⟩
                      cases b4
                      · simp only [Bool.false_eq_true, ↓reduceIte] at h6
                        have hFrozen : storedVm.status = VmStatus.Frozen := by
                          cases hs : storedVm.status <;>
                            simp [hs, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
                              model.VmStatus.Insts.CoreCmpPartialEqVmStatus.eq,
                              model.VmStatus.read_discriminant, bind_tc_ok] at hb4
                          rfl
                        rcases bind_eq_ok h6 with ⟨_, _, h7⟩
                        rcases bind_eq_ok h7 with ⟨b5, _, h8⟩
                        cases b5
                        · simp only [Bool.false_eq_true, ↓reduceIte] at h8
                          rcases bind_eq_ok h8 with ⟨rPlan, _, h9⟩
                          cases rPlan with
                          | Err _ =>
                            simp [core.result.Result.Insts.CoreOpsTry.branch,
                              core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
                              core.convert.FromSame.from] at h9
                          | Ok pair =>
                            simp only [core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok] at h9
                            rcases bind_eq_ok h9 with ⟨b6, _, h11⟩
                            cases b6
                            · simp only [Bool.false_eq_true, ↓reduceIte] at h11
                              rcases bind_eq_ok h11 with ⟨oCap, hoCap, h12⟩
                              rcases bind_eq_ok h12 with ⟨b7, hb7, h13⟩
                              cases b7
                              · simp at h13
                              · simp only [↓reduceIte] at h13
                                have hCapOk : ∃ handoff, transition.current_capture world sandbox record = ok (some handoff) ∧
                                    CaptureHandoff.may_stop_original handoff = ok true := by
                                  cases hO : oCap with
                                  | none => simp [hO, core.option.Option.is_some_and] at hb7
                                  | some handoff =>
                                    rw [hO] at hoCap hb7
                                    simp only [core.option.Option.is_some_and,
                                      P.Insts.CoreOpsFunctionFnOnceTupleCaptureHandoffBool.call_once] at hb7
                                    exact ⟨handoff, hoCap, hb7⟩
                                cases hTgt : pair.2.target_snapshot with
                                | none => simp [hTgt] at h13
                                | some target =>
                                  simp only [hTgt] at h13
                                  rcases bind_eq_ok h13 with ⟨oSn, _, h14⟩
                                  cases oSn with
                                  | none => simp at h14
                                  | some storedSnap =>
                                    dsimp only at h14
                                    rcases bind_eq_ok h14 with ⟨b8, _, h15⟩
                                    cases b8
                                    · simp only [Bool.false_eq_true, ↓reduceIte] at h15
                                      rcases bind_eq_ok h15 with ⟨b9, _, h16⟩
                                      cases b9
                                      · simp only [Bool.false_eq_true, ↓reduceIte] at h16
                                        by_cases hGen : (storedSnap.source_generation != record.generation) = true
                                        · simp [hGen] at h16
                                        · simp only [hGen, ↓reduceIte] at h16
                                          rcases bind_eq_ok h16 with ⟨b10, _, h17⟩
                                          cases b10
                                          · simp only [Bool.false_eq_true, ↓reduceIte] at h17
                                            rcases bind_eq_ok h17 with ⟨b11, _, h18⟩
                                            cases b11
                                            · simp only [Bool.false_eq_true, ↓reduceIte] at h18
                                              rcases bind_eq_ok h18 with ⟨b12, _, h19⟩
                                              cases b12
                                              · simp only [Bool.false_eq_true, ↓reduceIte] at h19
                                                cases hImm : storedSnap.immutable
                                                · simp [hImm] at h19
                                                · simp only [hImm, ↓reduceIte] at h19
                                                  rcases bind_eq_ok h19 with ⟨_, _, h20⟩
                                                  rcases bind_eq_ok h20 with ⟨_, _, h21⟩
                                                  have hDec := core.result.Result.Ok.inj (Result.ok_injective h21)
                                                  exact ⟨record, storedVm, hoSb, hoVm,
                                                    Or.inl ⟨hPausing, hTerm, hFrozen, hCapOk⟩, by rw [← hDec]⟩
                                              · simp at h19
                                            · simp at h18
                                          · simp at h17
                                      · simp at h16
                                    · simp at h15
                            · simp at h11
                        · simp at h8
                      · simp at h6
                    · simp [hTerm] at h5
                  · simp at h5
            · simp at h2b

end Proofs.Units.ControllerCore.PauseCommit
