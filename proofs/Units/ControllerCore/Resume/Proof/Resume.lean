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

@[qedup.proof of := HandleResumeRejectsControllerDown]
theorem handle_resume_rejects_controller_down_ok : HandleResumeRejectsControllerDown := by
  intro world input hDown
  simp [handle_resume, hDown]

@[qedup.proof of := HandleResumeRejectsWrongPhase]
theorem handle_resume_rejects_wrong_phase_ok : HandleResumeRejectsWrongPhase := by
  intro world input record hUp hGet hPhase
  unfold handle_resume
  rw [hUp, if_pos rfl, hGet, bind_tc_ok]
  dsimp only
  cases hrec : record.phase
  · simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
  · simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
  · simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
  · exact absurd hrec hPhase
  · simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
  · simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]

@[qedup.proof of := HandleResumeRejectsTerminal]
theorem handle_resume_rejects_terminal_ok : HandleResumeRejectsTerminal := by
  intro world input record hUp hGet hPhase hTerm
  unfold handle_resume
  rw [hUp, if_pos rfl, hGet, bind_tc_ok]
  dsimp only
  rw [hPhase]
  simp [hTerm, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
    Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]

@[qedup.proof of := HandleResumeRejectsMissingSnapshot]
theorem handle_resume_rejects_missing_snapshot_ok : HandleResumeRejectsMissingSnapshot := by
  intro world input record hUp hGet hPhase hTerm hSnap
  unfold handle_resume
  rw [hUp, if_pos rfl, hGet, bind_tc_ok]
  dsimp only
  rw [hPhase]
  simp [hTerm, hSnap, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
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
