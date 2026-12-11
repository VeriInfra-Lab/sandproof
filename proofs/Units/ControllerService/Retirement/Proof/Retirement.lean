import Qedup
import Proofs.Units.ControllerService.Retirement.Contract

namespace Proofs.Units.ControllerService.Retirement

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.controller.checkpoint
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.retirement
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.retirement.release
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.retirement.closure

private theorem bind_eq_ok {α β : Type} {x : Result α} {f : α → Result β} {y : β}
    (h : (do let a ← x; f a) = ok y) : ∃ a, x = ok a ∧ f a = ok y := by
  cases x using Result.cases with
  | ret a => exact ⟨a, rfl, by simpa [bind_tc_ok] using h⟩
  | vis i k => simp [bind_tc_vis] at h
  | div => simp [bind_tc_div] at h

private theorem option_eq_iff {T : Type} (inst : core.cmp.PartialEq T T)
    (hInst : ∀ x y : T, ∃ b, inst.eq x y = ok b ∧ (b = true ↔ x = y))
    (a b : Option T) :
    ∃ r, core.option.Option.Insts.CoreCmpPartialEqOption.eq inst a b = ok r ∧ (r = true ↔ a = b) := by
  cases a <;> cases b
  · exact ⟨true, rfl, by simp⟩
  · exact ⟨false, rfl, by simp⟩
  · exact ⟨false, rfl, by simp⟩
  · rename_i x y
    rcases hInst x y with ⟨r, hr, hiff⟩
    exact ⟨r, by simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq, hr], by simpa using hiff⟩

private theorem host_slot_context_eq_iff (a b : host_contract.HostSlotContext) :
    ∃ r, host_contract.HostSlotContext.Insts.CoreCmpPartialEqHostSlotContext.eq a b = ok r ∧
      (r = true ↔ a = b) := by
  cases a with
  | mk p1 e1 b1 =>
    cases b with
    | mk p2 e2 b2 =>
      rcases option_eq_iff sandbox_controller_core.ids.VmId.Insts.CoreCmpPartialEqVmId
        (fun x y => ⟨decide (x = y), rfl, by simp⟩) e1 e2 with ⟨re, hre, heiff⟩
      unfold host_contract.HostSlotContext.Insts.CoreCmpPartialEqHostSlotContext.eq
      simp only [sandbox_controller_core.maintenance.slots.HostSlotId.Insts.CoreCmpPartialEqHostSlotId.eq,
        sandbox_controller_core.maintenance.slots.HostBinding.Insts.CoreCmpPartialEqHostBinding.eq,
        bind_tc_ok]
      by_cases hp : p1 = p2
      · subst hp
        simp only [decide_true, ↓reduceIte]
        rw [hre, bind_tc_ok]
        cases re
        · simp only [Bool.false_eq_true, ↓reduceIte]
          refine ⟨false, rfl, ?_⟩
          constructor
          · intro h; cases h
          · intro h
            cases h
            exact heiff.mpr rfl
        · simp only [↓reduceIte]
          have he : e1 = e2 := heiff.mp rfl
          subst he
          by_cases hb : b1 = b2
          · subst hb
            exact ⟨true, by simp, by simp⟩
          · exact ⟨false, by simp [hb], by simp [hb]⟩
      · simp only [decide_eq_false hp, Bool.false_eq_true, ↓reduceIte]
        exact ⟨false, rfl, by simp [hp]⟩

private theorem host_release_witness_eq_iff (a b : HostReleaseWitness) :
    ∃ r, HostReleaseWitness.Insts.CoreCmpPartialEqHostReleaseWitness.eq a b = ok r ∧
      (r = true ↔ a = b) := by
  cases a with
  | mk c1 s1 =>
    cases b with
    | mk c2 s2 =>
      rcases host_slot_context_eq_iff c1 c2 with ⟨rc, hrc, hciff⟩
      unfold HostReleaseWitness.Insts.CoreCmpPartialEqHostReleaseWitness.eq
      by_cases hs : s1 = s2
      · subst hs
        simp only [↓reduceIte, hrc]
        exact ⟨rc, rfl, by simpa using hciff⟩
      · simp only [hs, ↓reduceIte]
        exact ⟨false, rfl, by simp [hs]⟩

private theorem material_retirement_reason_eq_true {r1 r2 : MaterialRetirementReason}
    (h : MaterialRetirementReason.Insts.CoreCmpPartialEqMaterialRetirementReason.eq r1 r2 = ok true) :
    r1 = r2 := by
  unfold MaterialRetirementReason.Insts.CoreCmpPartialEqMaterialRetirementReason.eq at h
  cases r1 <;> cases r2
  · rename_i s0 s1 s2 a0 a1 a2
    simp only [read_discriminant, MaterialRetirementReason.read_discriminant, ↓reduceIte,
      _root_.sandbox_controller_core.model.OperationKey.Insts.CoreCmpPartialEqOperationKey.eq,
      bind_tc_ok] at h
    by_cases h0 : s0 = a0
    · subst h0
      simp only [decide_true, ↓reduceIte] at h
      rcases bind_eq_ok h with ⟨b1, hb1, h⟩
      cases b1
      · simp at h
      · simp only [↓reduceIte, sandbox_controller_core.ids.FsId.Insts.CoreCmpPartialEqFsId.eq] at h
        have h1 : s1 = a1 := by
          simp [lift, core.cmp.impls.PartialEqU64.eq] at hb1
          exact hb1
        have h2 : s2 = a2 := by
          simp at h
          exact h
        subst h1 h2
        rfl
    · simp [h0] at h
  · simp [read_discriminant, MaterialRetirementReason.read_discriminant] at h
  · simp [read_discriminant, MaterialRetirementReason.read_discriminant] at h
  · rename_i s0 s1 s2 a0 a1 a2
    simp only [read_discriminant, MaterialRetirementReason.read_discriminant, ↓reduceIte,
      sandproof_protocol.lifecycle.digest.ContentDigest.Insts.CoreCmpPartialEqContentDigest.eq,
      bind_tc_ok] at h
    by_cases h0 : s0 = a0
    · subst h0
      simp only [decide_true, ↓reduceIte] at h
      by_cases h1 : s1 = a1
      · subst h1
        simp only [decide_true, ↓reduceIte] at h
        have h2 : s2 = a2 := by simpa using h
        subst h2
        rfl
      · simp [h1] at h
    · simp [h0] at h

private theorem material_retirement_closure_eq_true {c1 c2 : MaterialRetirementClosure}
    (h : MaterialRetirementClosure.Insts.CoreCmpPartialEqMaterialRetirementClosure.eq c1 c2 = ok true) :
    c1 = c2 := by
  cases c1 with
  | mk rel1 res1 rea1 =>
    cases c2 with
    | mk rel2 res2 rea2 =>
      unfold MaterialRetirementClosure.Insts.CoreCmpPartialEqMaterialRetirementClosure.eq at h
      simp only [sandproof_protocol.lifecycle.digest.ContentDigest.Insts.CoreCmpPartialEqContentDigest.eq,
        bind_tc_ok] at h
      by_cases hrel : rel1 = rel2
      · subst hrel
        simp only [decide_true, ↓reduceIte] at h
        rcases option_eq_iff
          sandproof_protocol.lifecycle.digest.ContentDigest.Insts.CoreCmpPartialEqContentDigest
          (fun x y => ⟨decide (x = y), rfl, by simp⟩) res1 res2 with ⟨rres, hrres, hresiff⟩
        rw [hrres, bind_tc_ok] at h
        cases rres
        · simp at h
        · simp only [↓reduceIte] at h
          have hres : res1 = res2 := hresiff.mp rfl
          have hrea : rea1 = rea2 := material_retirement_reason_eq_true h
          subst hres hrea
          rfl
      · simp [hrel] at h

private theorem material_retirement_plan_eq_fields {p1 p2 : MaterialRetirementPlan}
    (h : MaterialRetirementPlan.Insts.CoreCmpPartialEqMaterialRetirementPlan.eq p1 p2 = ok true) :
    p1.work_binding = p2.work_binding ∧
    p1.plan_binding = p2.plan_binding ∧
    p1.closure = p2.closure := by
  unfold MaterialRetirementPlan.Insts.CoreCmpPartialEqMaterialRetirementPlan.eq at h
  rcases bind_eq_ok h with ⟨b0, _, h⟩
  cases b0
  · simp at h
  · simp only [↓reduceIte,
      sandproof_protocol.lifecycle.digest.ContentDigest.Insts.CoreCmpPartialEqContentDigest.eq,
      bind_tc_ok] at h
    by_cases hw : p1.work_binding = p2.work_binding
    · simp only [hw, decide_true, ↓reduceIte] at h
      by_cases hp : p1.plan_binding = p2.plan_binding
      · simp only [hp, decide_true, ↓reduceIte] at h
        exact ⟨hw, hp, material_retirement_closure_eq_true h⟩
      · simp [hp] at h
    · simp [hw] at h

private theorem material_retirement_settlement_eq_true {s1 s2 : MaterialRetirementSettlement}
    (h : MaterialRetirementSettlement.Insts.CoreCmpPartialEqMaterialRetirementSettlement.eq s1 s2 = ok true) :
    s1 = s2 := by
  cases s1 with
  | mk wb1 pb1 rmb1 =>
    cases s2 with
    | mk wb2 pb2 rmb2 =>
      unfold MaterialRetirementSettlement.Insts.CoreCmpPartialEqMaterialRetirementSettlement.eq at h
      simp only [sandproof_protocol.lifecycle.digest.ContentDigest.Insts.CoreCmpPartialEqContentDigest.eq,
        bind_tc_ok] at h
      by_cases hrmb : rmb1 = rmb2
      · subst hrmb
        simp only [↓reduceIte] at h
        by_cases hwb : wb1 = wb2
        · subst hwb
          simp only [decide_true, ↓reduceIte] at h
          have hpb : pb1 = pb2 := by simpa using h
          subst hpb
          rfl
        · simp [hwb] at h
      · simp [hrmb] at h

@[qedup.proof of := ReleaseCompleteIff]
theorem release_complete_iff_ok : ReleaseCompleteIff := by
  intro facts restored
  cases hp : facts.producer <;> cases restored <;> cases hc : facts.consumer <;>
    simp [complete, core.option.Option.is_some, hp, hc]

@[qedup.proof of := DecideKeepWitnessWriteOnce]
theorem decide_keep_witness_write_once_ok : DecideKeepWitnessWriteOnce := by
  intro w1 w2
  refine ⟨?_, ?_, ?_⟩
  · simp [decide_keep_witness]
  · rcases host_release_witness_eq_iff w1 w1 with ⟨r, hr, hiff⟩
    have hrT : r = true := hiff.mpr rfl
    subst hrT
    simp [decide_keep_witness, hr]
  · intro hNe
    rcases host_release_witness_eq_iff w1 w2 with ⟨r, hr, hiff⟩
    have hrF : r = false := by
      cases r
      · rfl
      · exact absurd (hiff.mp rfl) hNe
    subst hrF
    simp [decide_keep_witness, hr]

@[qedup.proof of := PreservesSavedFactsSettledStaysSettled]
theorem preserves_saved_facts_settled_stays_settled_ok :
    PreservesSavedFactsSettledStaysSettled := by
  intro old new p s hOld hPres
  unfold preserves_saved_facts at hPres
  rcases bind_eq_ok hPres with ⟨b, _, hPres⟩
  cases b
  · simp only [Bool.false_eq_true, ↓reduceIte] at hPres
    rcases bind_eq_ok hPres with ⟨b1, _, hPres⟩
    cases b1
    · simp only [Bool.false_eq_true, ↓reduceIte, hOld] at hPres
      cases hNew : new.retirement with
      | none =>
        simp [hNew, core.option.Option.Insts.CoreCmpPartialEqOption.eq] at hPres
      | some mrs' =>
        simp only [hNew, core.option.Option.Insts.CoreCmpPartialEqOption.eq] at hPres
        cases mrs' with
        | Retiring p' =>
          simp [MaterialRetirementState.Insts.CoreCmpPartialEqMaterialRetirementState.eq,
            read_discriminant, MaterialRetirementState.read_discriminant] at hPres
        | Settled p' s' =>
          simp only [MaterialRetirementState.Insts.CoreCmpPartialEqMaterialRetirementState.eq,
            read_discriminant, MaterialRetirementState.read_discriminant, ↓reduceIte] at hPres
          rcases bind_eq_ok hPres with ⟨bPlan, hbPlan, hPres⟩
          cases bPlan
          · simp at hPres
          · simp only [↓reduceIte] at hPres
            rcases material_retirement_plan_eq_fields hbPlan with ⟨hw, hp, hc⟩
            have hs : s' = s := material_retirement_settlement_eq_true hPres
            exact ⟨p', s', rfl, hw, hp, hc, hs⟩
    · simp at hPres
  · simp at hPres

@[qedup.proof of := PreservesSavedFactsRetiringCannotClear]
theorem preserves_saved_facts_retiring_cannot_clear_ok :
    PreservesSavedFactsRetiringCannotClear := by
  intro old new p hOld hNew
  unfold preserves_saved_facts
  have hProd : ∃ b,
      core.option.Option.is_some_and
        preserves_saved_facts.closure.Insts.CoreOpsFunctionFnOnceTupleHostReleaseWitnessBool
        old.material_release.producer new = ok b := by
    cases old.material_release.producer with
    | none => exact ⟨false, rfl⟩
    | some w =>
      rcases option_eq_iff HostReleaseWitness.Insts.CoreCmpPartialEqHostReleaseWitness
        host_release_witness_eq_iff new.material_release.producer (some w) with ⟨r, hr, _⟩
      exact ⟨!r, by
        simp [core.option.Option.is_some_and,
          preserves_saved_facts.closure.Insts.CoreOpsFunctionFnOnceTupleHostReleaseWitnessBool.call_once,
          core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default, hr]⟩
  rcases hProd with ⟨b, hb⟩
  rw [hb, bind_tc_ok]
  cases b
  · simp only [Bool.false_eq_true, ↓reduceIte]
    have hCons : ∃ b1,
        core.option.Option.is_some_and
          preserves_saved_facts.closure_1.Insts.CoreOpsFunctionFnOnceTupleHostReleaseWitnessBool
          old.material_release.consumer new = ok b1 := by
      cases old.material_release.consumer with
      | none => exact ⟨false, rfl⟩
      | some w =>
        rcases option_eq_iff HostReleaseWitness.Insts.CoreCmpPartialEqHostReleaseWitness
          host_release_witness_eq_iff new.material_release.consumer (some w) with ⟨r, hr, _⟩
        exact ⟨!r, by
          simp [core.option.Option.is_some_and,
            preserves_saved_facts.closure_1.Insts.CoreOpsFunctionFnOnceTupleHostReleaseWitnessBool.call_once,
            core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default, hr]⟩
    rcases hCons with ⟨b1, hb1⟩
    rw [hb1, bind_tc_ok]
    cases b1
    · simp [hOld, hNew]
    · simp
  · simp

@[qedup.proof of := PermitsTerminalRetirementRequiresClosure]
theorem permits_terminal_retirement_requires_closure_ok :
    PermitsTerminalRetirementRequiresClosure := by
  intro facts restored row writer_and_cleanup_closed pins_closed hCond
  unfold permits_terminal_retirement
  rcases hCond with hPins | hWriter | hTerm | hPhase | hProd | ⟨hRest, hCons⟩
  · subst hPins
    cases hp : facts.producer <;> cases restored <;> cases hc : facts.consumer <;>
      cases ht : row.terminal <;> cases hph : row.phase <;> cases writer_and_cleanup_closed <;>
      simp [complete, core.option.Option.is_some, hp, hc, ht, hph,
        _root_.sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq, bind_tc_ok]
  · subst hWriter
    cases hp : facts.producer <;> cases restored <;> cases hc : facts.consumer <;>
      cases ht : row.terminal <;> cases hph : row.phase <;>
      simp [complete, core.option.Option.is_some, hp, hc, ht, hph,
        _root_.sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq, bind_tc_ok]
  · cases hp : facts.producer <;> cases restored <;> cases hc : facts.consumer <;>
      simp [complete, core.option.Option.is_some, hp, hc, hTerm, bind_tc_ok]
  · cases hp : facts.producer <;> cases restored <;> cases hc : facts.consumer <;>
      cases ht : row.terminal <;> cases hph : row.phase
    all_goals
      try (exact absurd hph hPhase)
    all_goals
      simp [complete, core.option.Option.is_some, hp, hc, ht, hph,
        _root_.sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq, bind_tc_ok]
  · simp [complete, core.option.Option.is_some, hProd, bind_tc_ok]
  · subst hRest
    cases hp : facts.producer <;>
      simp [complete, core.option.Option.is_some, hp, hCons, bind_tc_ok]

private theorem successor_capture_handoff_ok
    (c : Option _root_.sandbox_controller_core.capture.CaptureHandoff) :
    ∃ b, core.option.Option.is_some_and
      successor_capture_eligible.closure.Insts.CoreOpsFunctionFnOnceTupleCaptureHandoffBool c () = ok b := by
  cases c with
  | none => exact ⟨false, rfl⟩
  | some ch =>
    cases hc : ch.commit_val
    · exact ⟨false, by
        simp [core.option.Option.is_some_and,
          successor_capture_eligible.closure.Insts.CoreOpsFunctionFnOnceTupleCaptureHandoffBool.call_once,
          _root_.sandbox_controller_core.capture.CaptureHandoff.commit,
          _root_.sandbox_controller_core.capture.CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
          hc, bind_tc_ok]⟩
    · exact ⟨false, by
        simp [core.option.Option.is_some_and,
          successor_capture_eligible.closure.Insts.CoreOpsFunctionFnOnceTupleCaptureHandoffBool.call_once,
          _root_.sandbox_controller_core.capture.CaptureHandoff.commit,
          _root_.sandbox_controller_core.capture.CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
          hc, bind_tc_ok]⟩
    · exact ⟨true, by
        simp [core.option.Option.is_some_and,
          successor_capture_eligible.closure.Insts.CoreOpsFunctionFnOnceTupleCaptureHandoffBool.call_once,
          _root_.sandbox_controller_core.capture.CaptureHandoff.commit,
          _root_.sandbox_controller_core.capture.CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
          hc, bind_tc_ok]⟩

@[qedup.proof of := SuccessorCaptureEligibleRequiresRegisteredPause]
theorem successor_capture_eligible_requires_registered_pause_ok :
    SuccessorCaptureEligibleRequiresRegisteredPause := by
  intro completed material_bytes plan operation writer_closed hCond
  unfold successor_capture_eligible
  rcases hCond with hComp | hBytes | hKind | hStatus | hWriter
  · simp [hComp, core.option.Option.is_some]
  · cases completed <;> simp [hBytes, core.option.Option.is_some]
  · cases completed <;> cases material_bytes
    · simp [core.option.Option.is_some]
    · simp [core.option.Option.is_some]
    · simp [core.option.Option.is_some]
    · simp only [core.option.Option.is_some, ↓reduceIte]
      rcases successor_capture_handoff_ok plan.capture with ⟨b2, hb2⟩
      rw [hb2, bind_tc_ok]
      cases b2
      · simp
      · simp only [↓reduceIte]
        cases plan.target_snapshot
        · simp [core.option.Option.is_some]
        · simp [core.option.Option.is_some,
            _root_.sandbox_controller_core.model.OperationKind.Insts.CoreCmpPartialEqOperationKind.eq,
            hKind, bind_tc_ok]
  · cases completed <;> cases material_bytes
    · simp [core.option.Option.is_some]
    · simp [core.option.Option.is_some]
    · simp [core.option.Option.is_some]
    · simp only [core.option.Option.is_some, ↓reduceIte]
      rcases successor_capture_handoff_ok plan.capture with ⟨b2, hb2⟩
      rw [hb2, bind_tc_ok]
      cases b2
      · simp
      · simp only [↓reduceIte]
        cases plan.target_snapshot
        · simp [core.option.Option.is_some]
        · simp only [core.option.Option.is_some, ↓reduceIte,
            _root_.sandbox_controller_core.model.OperationKind.Insts.CoreCmpPartialEqOperationKind.eq,
            bind_tc_ok]
          by_cases hk : operation.operation.kind = OperationKind.Pause
          · simp [hk,
              _root_.sandbox_controller_core.model.OperationStatus.Insts.CoreCmpPartialEqOperationStatus.eq,
              hStatus, bind_tc_ok]
          · simp [hk]
  · subst hWriter
    cases completed <;> cases material_bytes
    · simp [core.option.Option.is_some]
    · simp [core.option.Option.is_some]
    · simp [core.option.Option.is_some]
    · simp only [core.option.Option.is_some, ↓reduceIte]
      rcases successor_capture_handoff_ok plan.capture with ⟨b2, hb2⟩
      rw [hb2, bind_tc_ok]
      cases b2
      · simp
      · simp only [↓reduceIte]
        cases hts : plan.target_snapshot with
        | none => simp [core.option.Option.is_some]
        | some rs =>
          simp only [core.option.Option.is_some, ↓reduceIte,
            _root_.sandbox_controller_core.model.OperationKind.Insts.CoreCmpPartialEqOperationKind.eq,
            bind_tc_ok]
          by_cases hk : operation.operation.kind = OperationKind.Pause
          · simp only [hk, decide_true, ↓reduceIte,
              _root_.sandbox_controller_core.model.OperationStatus.Insts.CoreCmpPartialEqOperationStatus.eq,
              bind_tc_ok]
            by_cases hs : operation.operation.status = OperationStatus.Succeeded
            · simp only [hs, decide_true, ↓reduceIte, core.option.Option.map,
                P.Insts.CoreOpsFunctionFnOnceTupleRestoreSourceOperationResult.call_once,
                _root_.sandbox_controller_core.model.OperationResult.Paused.constructor,
                bind_tc_ok]
              cases hres : operation.result with
              | none => simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq]
              | some r =>
                simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq,
                  OperationResult.Insts.CoreCmpPartialEqOperationResult,
                  _root_.sandbox_controller_core.model.OperationResult.Insts.CoreCmpPartialEqOperationResult.eq,
                  bind_tc_ok]
            · simp [hs]
          · simp [hk]

end Proofs.Units.ControllerService.Retirement
