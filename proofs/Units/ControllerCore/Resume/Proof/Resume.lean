import Qedup
import Proofs.Units.ControllerCore.Resume.Contract

namespace Proofs.Units.ControllerCore.Resume

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.model
open Extracted.SandboxControllerCore.ids
open Extracted.SandboxControllerCore.request
open Extracted.SandboxControllerCore.transition

private theorem bind_eq_ok {α β : Type} {x : Result α} {f : α → Result β} {y : β}
    (h : (do let a ← x; f a) = ok y) : ∃ a, x = ok a ∧ f a = ok y := by
  cases x using Result.cases with
  | ret a => exact ⟨a, rfl, by simpa [bind_tc_ok] using h⟩
  | vis i k => simp [bind_tc_vis] at h
  | div => simp [bind_tc_div] at h

private theorem slice_clone_ok {T : Type} (s : Slice T) :
    Slice.clone Result.ok s = ok s := by
  have h := Slice.clone_spec (s := s) (clone := Result.ok) (fun _ _ => rfl)
  generalize heq : Slice.clone Result.ok s = r at h
  cases h with
  | ret a => rw [← a]

private theorem store_clone_eq_ok {K V : Type}
    (cK : core.clone.Clone K) (cV : core.clone.Clone V) (s : store.Store K V) :
    store.Store.Insts.CoreCloneClone.clone cK cV s = ok s := by
  unfold store.Store.Insts.CoreCloneClone.clone alloc.vec.CloneVec.clone
  have hs : Slice.clone (BuiltinClone (K × V)).clone s.entries.slice = ok s.entries.slice :=
    slice_clone_ok s.entries.slice
  simp only [hs, bind_tc_ok]

private theorem world_clone_sandboxes {w w' : World}
    (h : World.Insts.CoreCloneClone.clone w = ok w') :
    w'.sandboxes = w.sandboxes := by
  unfold World.Insts.CoreCloneClone.clone at h
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨s, hs, h⟩
  rw [store_clone_eq_ok, Result.ok.injEq] at hs
  repeat rcases bind_eq_ok h with ⟨_, _, h⟩
  rw [Result.ok.injEq] at h
  rw [← h]
  exact hs.symm

private theorem store_new_operation_sandboxes {w w' : World} {sb : SandboxId}
    {op : Operation} {inp : OperationInput}
    (h : store_new_operation w sb op inp = ok w') :
    w'.sandboxes = w.sandboxes := by
  unfold store_new_operation at h
  repeat rcases bind_eq_ok h with ⟨_, _, h⟩
  rw [Result.ok.injEq] at h
  rw [← h]

private theorem commit_effect_sandboxes {w w' : World} {cmd : Command}
    (h : commit_effect w cmd = ok w') :
    w'.sandboxes = w.sandboxes := by
  unfold commit_effect at h
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨b, _, h⟩
  cases b
  · simp only [Bool.false_eq_true, ↓reduceIte] at h
    rcases bind_eq_ok h with ⟨_, _, h⟩
    rcases bind_eq_ok h with ⟨_, _, h⟩
    rcases bind_eq_ok h with ⟨_, _, h⟩
    rcases bind_eq_ok h with ⟨b1, _, h⟩
    cases b1
    · simp only [Bool.false_eq_true, ↓reduceIte] at h
      rcases bind_eq_ok h with ⟨_, _, h⟩
      rcases bind_eq_ok h with ⟨_, _, h⟩
      rw [Result.ok.injEq] at h
      rw [← h]
    · simp only [↓reduceIte] at h
      rw [Result.ok.injEq] at h
      rw [← h]
  · simp only [↓reduceIte] at h
    rw [Result.ok.injEq] at h
    rw [← h]

private theorem enqueue_sandboxes {w w' : World} {cmd : Command}
    (h : enqueue w cmd = ok w') :
    w'.sandboxes = w.sandboxes := by
  unfold enqueue at h
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨w1, hw1, h⟩
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rw [Result.ok.injEq] at h
  rw [← h]
  dsimp only
  exact commit_effect_sandboxes hw1

private theorem if_err_eq_ok {α ε : Type} {b : Bool} {e : ε}
    {k : Result (core.result.Result α ε)} {d : α}
    (h : (if b then ok (core.result.Result.Err e) else k) = ok (core.result.Result.Ok d)) :
    b = false ∧ k = ok (core.result.Result.Ok d) := by
  cases b
  · exact ⟨rfl, by simpa using h⟩
  · simp at h

private theorem if_not_err_eq_ok {α ε : Type} {b : Bool} {e : ε}
    {k : Result (core.result.Result α ε)} {d : α}
    (h : (if b then k else ok (core.result.Result.Err e)) = ok (core.result.Result.Ok d)) :
    b = true ∧ k = ok (core.result.Result.Ok d) := by
  cases b
  · simp at h
  · exact ⟨rfl, by simpa using h⟩

private theorem if_err_eq_err {α ε : Type} {b : Bool} {e e' : ε}
    {k : Result (core.result.Result α ε)}
    (hne : e ≠ e')
    (h : (if b then ok (core.result.Result.Err e) else k) = ok (core.result.Result.Err e')) :
    k = ok (core.result.Result.Err e') := by
  cases b
  · simpa using h
  · simp [hne] at h

private theorem if_not_err_eq_err {α ε : Type} {b : Bool} {e e' : ε}
    {k : Result (core.result.Result α ε)}
    (hne : e ≠ e')
    (h : (if b then k else ok (core.result.Result.Err e)) = ok (core.result.Result.Err e')) :
    k = ok (core.result.Result.Err e') := by
  cases b
  · simp [hne] at h
  · simpa using h

private theorem phase_eq_true_iff (a b : Phase) :
    Phase.Insts.CoreCmpPartialEqPhase.eq a b = ok true ↔ a = b := by
  cases a <;> cases b <;>
    simp [Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant]

private theorem partial_eq_ne_eq_false {α : Type}
    (inst : core.cmp.PartialEq α α)
    (hEq : ∀ a b : α, inst.eq a b = ok true ↔ a = b)
    {a b : α}
    (hNe : core.cmp.PartialEq.ne.trait_default inst a b = ok false) : a = b := by
  simp only [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default] at hNe
  rcases bind_eq_ok hNe with ⟨r, hr, hrF⟩
  cases r
  · simp at hrF
  · exact (hEq a b).mp hr

private theorem handle_resume_err_after_record
    (world : World) (input : ResumeRequest) (record : SandboxRecord) (e : Reject)
    (hUp : world.controller_up = true)
    (hGet : store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes input.sandbox =
      ok (some record))
    (h : handle_resume world input = ok (core.result.Result.Err e)) :
    (record.phase ≠ Phase.Paused ∧ e = Reject.WrongPhase) ∨
    (record.phase = Phase.Paused ∧ record.terminal = true ∧ e = Reject.Terminal) ∨
    (record.phase = Phase.Paused ∧ record.terminal = false ∧
      (record.durable_snapshot = none ∨
       ∃ src, record.durable_snapshot = some src ∧
         usable_snapshot_check world input.sandbox record src = ok false) ∧
      e = Reject.SnapshotUnavailable) ∨
    (e ≠ Reject.ControllerDown ∧ e ≠ Reject.Terminal ∧ e ≠ Reject.SnapshotUnavailable) := by
  unfold handle_resume at h
  rw [hUp, if_pos rfl, hGet, bind_tc_ok] at h
  dsimp only at h
  rcases bind_eq_ok h with ⟨bPh, hbPh, h2⟩
  cases bPh
  · simp only [Bool.false_eq_true, ↓reduceIte] at h2
    have hPaused : record.phase = Phase.Paused :=
      partial_eq_ne_eq_false Phase.Insts.CoreCmpPartialEqPhase phase_eq_true_iff hbPh
    cases hTerm : record.terminal
    · simp only [hTerm, Bool.false_eq_true, ↓reduceIte] at h2
      cases hSnap : record.durable_snapshot with
      | none =>
        simp only [hSnap] at h2
        have he := core.result.Result.Err.inj (Result.ok_injective h2)
        exact Or.inr (Or.inr (Or.inl ⟨hPaused, rfl, Or.inl rfl, he.symm⟩))
      | some src =>
        simp only [hSnap] at h2
        rcases bind_eq_ok h2 with ⟨bUse, hbUse, h3⟩
        cases bUse
        · simp only [Bool.false_eq_true, ↓reduceIte] at h3
          have he := core.result.Result.Err.inj (Result.ok_injective h3)
          exact Or.inr (Or.inr (Or.inl ⟨hPaused, rfl, Or.inr ⟨src, rfl, hbUse⟩, he.symm⟩))
        · simp only [↓reduceIte] at h3
          rcases bind_eq_ok h3 with ⟨_, _, h4⟩
          rcases bind_eq_ok h4 with ⟨bEx1, _, h5⟩
          cases bEx1
          · simp only [Bool.false_eq_true, ↓reduceIte] at h5
            rcases bind_eq_ok h5 with ⟨bEx2, _, h6⟩
            cases bEx2
            · simp only [Bool.false_eq_true, ↓reduceIte] at h6
              rcases bind_eq_ok h6 with ⟨bAuth, _, h7⟩
              cases bAuth
              · simp only [Bool.false_eq_true, ↓reduceIte] at h7
                have he := core.result.Result.Err.inj (Result.ok_injective h7)
                subst he
                exact Or.inr (Or.inr (Or.inr (by simp)))
              · simp only [↓reduceIte] at h7
                rcases bind_eq_ok h7 with ⟨bRel, _, h8⟩
                cases bRel
                · simp only [Bool.false_eq_true, ↓reduceIte] at h8
                  split_ifs at h8
                  · have he := core.result.Result.Err.inj (Result.ok_injective h8)
                    subst he
                    exact Or.inr (Or.inr (Or.inr (by simp)))
                  · have he := core.result.Result.Err.inj (Result.ok_injective h8)
                    subst he
                    exact Or.inr (Or.inr (Or.inr (by simp)))
                  · rcases bind_eq_ok h8 with ⟨_, _, h9⟩
                    rcases bind_eq_ok h9 with ⟨_, _, h10⟩
                    rcases bind_eq_ok h10 with ⟨_, _, h11⟩
                    simp at h11
                · simp only [↓reduceIte] at h8
                  have he := core.result.Result.Err.inj (Result.ok_injective h8)
                  subst he
                  exact Or.inr (Or.inr (Or.inr (by simp)))
            · simp only [↓reduceIte] at h6
              have he := core.result.Result.Err.inj (Result.ok_injective h6)
              subst he
              exact Or.inr (Or.inr (Or.inr (by simp)))
          · simp only [↓reduceIte] at h5
            have he := core.result.Result.Err.inj (Result.ok_injective h5)
            subst he
            exact Or.inr (Or.inr (Or.inr (by simp)))
    · simp only [hTerm, ↓reduceIte] at h2
      have he := core.result.Result.Err.inj (Result.ok_injective h2)
      exact Or.inr (Or.inl ⟨hPaused, rfl, he.symm⟩)
  · simp only [↓reduceIte] at h2
    have hNotPaused : record.phase ≠ Phase.Paused := by
      intro hp
      rw [hp] at hbPh
      have : core.cmp.PartialEq.ne.trait_default Phase.Insts.CoreCmpPartialEqPhase Phase.Paused Phase.Paused = ok false := by
        simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
          Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
      rw [this] at hbPh
      cases Result.ok_injective hbPh
    have he := core.result.Result.Err.inj (Result.ok_injective h2)
    exact Or.inl ⟨hNotPaused, he.symm⟩

private theorem handle_resume_err_after_up
    (world : World) (input : ResumeRequest) (e : Reject)
    (hUp : world.controller_up = true)
    (hNe : e ≠ Reject.SandboxNotFound)
    (hErr : handle_resume world input = ok (core.result.Result.Err e)) :
    ∃ record,
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes input.sandbox =
        ok (some record) ∧
      ((record.phase ≠ Phase.Paused ∧ e = Reject.WrongPhase) ∨
       (record.phase = Phase.Paused ∧ record.terminal = true ∧ e = Reject.Terminal) ∨
       (record.phase = Phase.Paused ∧ record.terminal = false ∧
         (record.durable_snapshot = none ∨
          ∃ src, record.durable_snapshot = some src ∧
            usable_snapshot_check world input.sandbox record src = ok false) ∧
         e = Reject.SnapshotUnavailable) ∨
       (e ≠ Reject.ControllerDown ∧ e ≠ Reject.Terminal ∧ e ≠ Reject.SnapshotUnavailable)) := by
  have hErrOrig := hErr
  unfold handle_resume at hErr
  rw [hUp, if_pos rfl] at hErr
  rcases bind_eq_ok hErr with ⟨oSb, hoSb, h1⟩
  cases oSb with
  | none =>
    simp at h1
    exact absurd h1.symm hNe
  | some record =>
    exact ⟨record, hoSb,
      handle_resume_err_after_record world input record e hUp hoSb hErrOrig⟩

@[qedup.proof of := HandleResumeRejectsControllerDown]
theorem handle_resume_rejects_controller_down_ok : HandleResumeRejectsControllerDown := by
  intro world input
  constructor
  · intro hErr
    cases hUp : world.controller_up
    · rfl
    · unfold handle_resume at hErr
      rw [hUp, if_pos rfl] at hErr
      rcases bind_eq_ok hErr with ⟨oSb, hoSb, h1⟩
      cases oSb with
      | none => simp at h1
      | some record =>
        have hErr' : handle_resume world input = ok (core.result.Result.Err Reject.ControllerDown) := by
          unfold handle_resume
          rw [hUp, if_pos rfl, hoSb, bind_tc_ok]
          exact h1
        rcases handle_resume_err_after_record world input record Reject.ControllerDown hUp hoSb hErr' with
          ⟨_, hW⟩ | ⟨_, _, hT⟩ | ⟨_, _, _, hS⟩ | ⟨hC, _, _⟩
        · cases hW
        · cases hT
        · cases hS
        · exact absurd rfl hC
  · intro hDown
    simp [handle_resume, hDown]

@[qedup.proof of := HandleResumeRejectsWrongPhase]
theorem handle_resume_rejects_wrong_phase_ok : HandleResumeRejectsWrongPhase := by
  constructor
  · intro world input record hUp hGet hPhase
    unfold handle_resume
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    cases hrec : record.phase <;>
      simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
        Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
    exact absurd hrec hPhase
  · intro world input decision hOk
    unfold handle_resume at hOk
    by_cases hUp : world.controller_up = true
    · rw [if_pos hUp] at hOk
      rcases bind_eq_ok hOk with ⟨oSb, hoSb, h1⟩
      cases oSb with
      | none => simp at h1
      | some record =>
        dsimp only at h1
        rcases bind_eq_ok h1 with ⟨bPh, hbPh, h2⟩
        rcases if_err_eq_ok h2 with ⟨hbPhF, h3⟩
        rw [hbPhF] at hbPh
        have hPaused : record.phase = Phase.Paused :=
          partial_eq_ne_eq_false Phase.Insts.CoreCmpPartialEqPhase phase_eq_true_iff hbPh
        rcases if_err_eq_ok h3 with ⟨hTermF, h4⟩
        cases hSnap : record.durable_snapshot with
        | none => simp [hSnap] at h4
        | some source =>
          rw [hSnap] at h4
          dsimp only at h4
          rcases bind_eq_ok h4 with ⟨bUse, hbUse, h5⟩
          rcases if_not_err_eq_ok h5 with ⟨hbUseT, h6⟩
          rw [hbUseT] at hbUse
          rcases bind_eq_ok h6 with ⟨_, _, h7⟩
          rcases bind_eq_ok h7 with ⟨bEx1, _, h8⟩
          rcases if_err_eq_ok h8 with ⟨_, h9⟩
          rcases bind_eq_ok h9 with ⟨bEx2, _, h10⟩
          rcases if_err_eq_ok h10 with ⟨_, h11⟩
          rcases bind_eq_ok h11 with ⟨bAuth, hbAuth, h12⟩
          rcases if_not_err_eq_ok h12 with ⟨hbAuthT, h13⟩
          rw [hbAuthT] at hbAuth
          rcases bind_eq_ok h13 with ⟨bRel, hbRel, h14⟩
          rcases if_err_eq_ok h14 with ⟨hbRelF, h15⟩
          rw [hbRelF] at hbRel
          by_cases hEpMax : record.epoch = core.num.U64.MAX
          · simp [hEpMax] at h15
          · simp only [hEpMax, ↓reduceIte] at h15
            by_cases hGenMax : record.generation = core.num.U64.MAX
            · simp [hGenMax] at h15
            · simp only [hGenMax, ↓reduceIte] at h15
              rcases bind_eq_ok h15 with ⟨_, _, h17⟩
              rcases bind_eq_ok h17 with ⟨_, _, h18⟩
              rcases bind_eq_ok h18 with ⟨_, _, h19⟩
              have hDec := core.result.Result.Ok.inj (Result.ok_injective h19)
              exact ⟨record, source, hUp, hoSb, hPaused, hTermF, hSnap, hbUse, hbAuth, hbRel, by rw [← hDec]⟩
    · simp [hUp] at hOk

@[qedup.proof of := HandleResumeRejectsTerminal]
theorem handle_resume_rejects_terminal_ok : HandleResumeRejectsTerminal := by
  intro world input record hUp hGet hPhase
  constructor
  · intro hErr
    rcases handle_resume_err_after_up world input Reject.Terminal hUp (fun h => nomatch h) hErr with
      ⟨rec', hoSb, hCases⟩
    have hEq : rec' = record := Option.some.inj (Result.ok_injective (hoSb.symm.trans hGet))
    subst hEq
    rcases hCases with ⟨hNp, hWrong⟩ | ⟨_, hTerm, _⟩ | ⟨_, _, _, hSnap⟩ | ⟨_, hNe, _⟩
    · cases hWrong
    · exact hTerm
    · cases hSnap
    · exact absurd rfl hNe
  · intro hTerm
    unfold handle_resume
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase]
    simp [hTerm, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]

@[qedup.proof of := HandleResumeRejectsMissingSnapshot]
theorem handle_resume_rejects_missing_snapshot_ok : HandleResumeRejectsMissingSnapshot := by
  intro world input record hUp hGet hPhase hTerm
  constructor
  · intro hErr
    rcases handle_resume_err_after_up world input Reject.SnapshotUnavailable hUp (fun h => nomatch h) hErr with
      ⟨rec', hoSb, hCases⟩
    have hEq : rec' = record := Option.some.inj (Result.ok_injective (hoSb.symm.trans hGet))
    subst hEq
    rcases hCases with ⟨_, hWrong⟩ | ⟨_, _, hT⟩ | ⟨_, _, hMiss, _⟩ | ⟨_, _, hNe⟩
    · cases hWrong
    · cases hT
    · exact hMiss
    · exact absurd rfl hNe
  · rintro (hNone | ⟨src, hSome, hBad⟩)
    · unfold handle_resume
      rw [hUp, if_pos rfl, hGet, bind_tc_ok]
      dsimp only
      rw [hPhase]
      simp [hTerm, hNone, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
        Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
    · unfold handle_resume
      rw [hUp, if_pos rfl, hGet, bind_tc_ok]
      dsimp only
      rw [hPhase]
      simp [hTerm, hSome, hBad, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
        Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]

@[qedup.proof of := BeginResumeSetsStartingAndClosesAuthority]
theorem begin_resume_sets_starting_and_closes_authority_ok :
    BeginResumeSetsStartingAndClosesAuthority := by
  intro world next sandbox record opId source epoch gen hBegin
  unfold begin_resume at hBegin
  rcases bind_eq_ok hBegin with ⟨w1, hw1, hBegin⟩
  rcases bind_eq_ok hBegin with ⟨rec1, _, hBegin⟩
  rcases bind_eq_ok hBegin with ⟨s, hs, hBegin⟩
  rcases bind_eq_ok hBegin with ⟨w2, hw2, hBegin⟩
  have h1 : w1.sandboxes = world.sandboxes := world_clone_sandboxes hw1
  have h2 : w2.sandboxes = s := store_new_operation_sandboxes hw2
  have h3 : next.sandboxes = w2.sandboxes := enqueue_sandboxes hBegin
  refine ⟨{ rec1 with
      phase := Phase.Starting,
      epoch := epoch,
      generation := gen,
      current_vm := none,
      restore_from := some source,
      net_slot := none,
      desired := Authority.Closed,
      effective := Authority.Closed,
      current_operation := some {
        id := opId,
        epoch := epoch,
        kind := OperationKind.Resume,
        status := OperationStatus.Pending
      } }, ?_, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩
  rw [← h1, h3, h2]
  exact hs

end Proofs.Units.ControllerCore.Resume
