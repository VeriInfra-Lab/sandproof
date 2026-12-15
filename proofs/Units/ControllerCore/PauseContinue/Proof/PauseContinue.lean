import Qedup
import Proofs.Units.ControllerCore.PauseContinue.Contract

namespace Proofs.Units.ControllerCore.PauseContinue

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.model
open Extracted.SandboxControllerCore.ids
open Extracted.SandboxControllerCore.transition
open Extracted.SandboxControllerCore.capture

private theorem wp_spec_exists {α : Type} {m : Result α} {p : α → Prop}
    (h : WP.spec m p) : ∃ x, m = ok x ∧ p x := by
  cases h with
  | ret hx => exact ⟨_, rfl, hx⟩

private theorem bind_eq_ok {α β : Type} {m : Result α} {f : α → Result β} {b : β}
    (h : (m >>= f) = ok b) : ∃ a, m = ok a ∧ f a = ok b := by
  refine Result.cases (motive := fun m => (m >>= f) = ok b → ∃ a, m = ok a ∧ f a = ok b) m ?_ ?_ ?_ h
  · intro a ha
    exact ⟨a, rfl, by simpa [Bind.bind] using ha⟩
  · intro i k hk
    simp only [Bind.bind, bind_vis] at hk
    exact absurd hk vis_not_ok
  · intro hd
    simp only [Bind.bind, bind_div] at hd
    exact absurd hd div_not_ok

private theorem loop_eq_ok_inv {α β : Type}
    (measure : α → Nat)
    (inv : α → Prop)
    (post : β → Prop)
    (body : α → Result (ControlFlow α β))
    (hStep : ∀ x r, inv x → body x = ok r →
      match r with
      | ControlFlow.done y => post y
      | ControlFlow.cont x' => inv x' ∧ measure x' < measure x)
    (x : α) (y : β)
    (hInv : inv x) (hOk : loop body x = ok y) :
    post y := by
  suffices ∀ n x, measure x = n → inv x → loop body x = ok y → post y from
    this (measure x) x rfl hInv hOk
  intro n
  refine Nat.strongRecOn n (fun n ih x hMeas hInv hOk => ?_)
  unfold loop at hOk
  rcases bind_eq_ok hOk with ⟨r, hr, hNext⟩
  have hS := hStep x r hInv hr
  cases r with
  | done y' =>
    have hEq := Result.ok_injective hNext
    rw [← hEq]
    exact hS
  | cont x' =>
    have hLt : measure x' < n := by rw [← hMeas]; exact hS.2
    exact ih (measure x') hLt x' rfl hS.1 hNext

private theorem revoke_capture_eligibility_sandboxes (world next out : World) (sb : SandboxId)
    (h : revoke_capture_eligibility world next sb = ok out) :
    out.sandboxes = next.sandboxes := by
  unfold revoke_capture_eligibility at h
  rcases bind_eq_ok h with ⟨s, _, h1⟩
  rcases bind_eq_ok h1 with ⟨iter, _, hLoop⟩
  unfold revoke_capture_eligibility_loop at hLoop
  refine loop_eq_ok_inv
    (measure := fun p : (core.slice.iter.Iter (OperationKey × OperationPlan) × World) =>
      p.1.slice.len - p.1.i)
    (inv := fun p => p.2.sandboxes = next.sandboxes)
    (post := fun res => res.sandboxes = next.sandboxes)
    (fun (iter1, next1) => revoke_capture_eligibility_loop.body sb iter1 next1)
    ?_ (iter, next) out rfl hLoop
  intro ⟨iter1, next1⟩ r hInv hBody
  unfold revoke_capture_eligibility_loop.body at hBody
  dsimp only at hBody
  rcases bind_eq_ok hBody with ⟨⟨o, iter2⟩, hNext, hBody2⟩
  cases o with
  | none =>
    have hEq := Result.ok_injective hBody2
    rw [← hEq]
    exact hInv
  | some p =>
    have hIter : iter2.i = iter1.i + 1 ∧ iter2.slice = iter1.slice ∧ iter1.i < iter1.slice.len := by
      unfold core.slice.iter.IteratorSliceIter.next at hNext
      split at hNext
      · have hEq := Prod.mk.inj (Result.ok_injective hNext)
        refine ⟨by rw [← hEq.2], by rw [← hEq.2], by assumption⟩
      · cases (Prod.mk.inj (Result.ok_injective hNext)).1
    rcases bind_eq_ok hBody2 with ⟨b, _, h2⟩
    cases b
    · simp only [Bool.false_eq_true, ↓reduceIte] at h2
      have hEq := Result.ok_injective h2
      rw [← hEq]
      exact ⟨hInv, by dsimp only; rw [hIter.1, hIter.2.1]; exact Nat.sub_lt_sub_left hIter.2.2 (Nat.lt_succ_self _)⟩
    · simp only [↓reduceIte] at h2
      cases hB1 : core.option.Option.is_some p.2.capture
      · simp only [hB1, Bool.false_eq_true, ↓reduceIte] at h2
        have hEq := Result.ok_injective h2
        rw [← hEq]
        exact ⟨hInv, by dsimp only; rw [hIter.1, hIter.2.1]; exact Nat.sub_lt_sub_left hIter.2.2 (Nat.lt_succ_self _)⟩
      · simp only [hB1, ↓reduceIte] at h2
        rcases bind_eq_ok h2 with ⟨_, _, h2⟩
        rcases bind_eq_ok h2 with ⟨_, _, h2⟩
        rcases bind_eq_ok h2 with ⟨_, _, h2⟩
        have hEq := Result.ok_injective h2
        rw [← hEq]
        exact ⟨hInv, by dsimp only; rw [hIter.1, hIter.2.1]; exact Nat.sub_lt_sub_left hIter.2.2 (Nat.lt_succ_self _)⟩

private theorem store_clone_eq {K V : Type}
    (instK : core.clone.Clone K) (instV : core.clone.Clone V)
    (s : store.Store K V) :
    store.Store.Insts.CoreCloneClone.clone instK instV s = ok s := by
  unfold store.Store.Insts.CoreCloneClone.clone alloc.vec.CloneVec.clone
  have hSlice := wp_spec_exists (Slice.clone_spec (s := s.entries.slice)
    (clone := (BuiltinClone (K × V)).clone) (fun _ _ => rfl))
  rcases hSlice with ⟨s', hs', hEq⟩
  cases s with
  | mk entries =>
    cases entries with
    | mk slice =>
      simp only [hs', bind_tc_ok, ← hEq]

private theorem world_clone_sandboxes (world next : World)
    (h : model.World.Insts.CoreCloneClone.clone world = ok next) :
    next.sandboxes = world.sandboxes := by
  unfold model.World.Insts.CoreCloneClone.clone at h
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨s, hs, h⟩
  rw [store_clone_eq] at hs
  have hs' : s = world.sandboxes := (Result.ok_injective hs).symm
  subst hs'
  repeat (rcases bind_eq_ok h with ⟨_, _, h⟩)
  have hEq := Result.ok_injective h
  rw [← hEq]

private theorem sandbox_record_clone_fields (record updated : SandboxRecord)
    (h : model.SandboxRecord.Insts.CoreCloneClone.clone record = ok updated) :
    updated.phase = record.phase ∧
    updated.terminal = record.terminal ∧
    updated.current_vm = record.current_vm := by
  unfold model.SandboxRecord.Insts.CoreCloneClone.clone at h
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨p, hp, h⟩
  have hp' : p = record.phase := (Result.ok_injective hp).symm
  subst hp'
  rcases bind_eq_ok h with ⟨b, hb, h⟩
  have hb' : b = record.terminal := (Result.ok_injective hb).symm
  subst hb'
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨o, ho, h⟩
  have ho' : o = record.current_vm := by
    unfold core.option.Option.Insts.CoreCloneClone.clone at ho
    cases hvm : record.current_vm with
    | none =>
      rw [hvm] at ho
      dsimp only at ho
      exact (Result.ok_injective ho).symm
    | some v =>
      rw [hvm] at ho
      simp only [ids.VmId.Insts.CoreCloneClone.clone, bind_tc_ok] at ho
      exact (Result.ok_injective ho).symm
  subst ho'
  repeat (rcases bind_eq_ok h with ⟨_, _, h⟩)
  have hEq := Result.ok_injective h
  rw [← hEq]
  exact ⟨rfl, rfl, rfl⟩

private theorem enqueue_sandboxes (world next : World) (cmd : Command)
    (h : transition.enqueue world cmd = ok next) :
    next.sandboxes = world.sandboxes := by
  unfold transition.enqueue transition.commit_effect at h
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨world1, hw1, h⟩
  rcases bind_eq_ok hw1 with ⟨_, _, hw1⟩
  rcases bind_eq_ok hw1 with ⟨_, _, hw1⟩
  rcases bind_eq_ok hw1 with ⟨b, _, hw1⟩
  cases b
  · simp only [Bool.false_eq_true, ↓reduceIte] at hw1
    rcases bind_eq_ok hw1 with ⟨_, _, hw1⟩
    rcases bind_eq_ok hw1 with ⟨_, _, hw1⟩
    rcases bind_eq_ok hw1 with ⟨_, _, hw1⟩
    rcases bind_eq_ok hw1 with ⟨b1, _, hw1⟩
    cases b1
    · simp only [Bool.false_eq_true, ↓reduceIte] at hw1
      rcases bind_eq_ok hw1 with ⟨_, _, hw1⟩
      rcases bind_eq_ok hw1 with ⟨_, _, hw1⟩
      have hw1Eq := Result.ok_injective hw1
      rcases bind_eq_ok h with ⟨_, _, h⟩
      have hEq := Result.ok_injective h
      rw [← hEq, ← hw1Eq]
    · simp only [↓reduceIte] at hw1
      have hw1Eq := Result.ok_injective hw1
      rcases bind_eq_ok h with ⟨_, _, h⟩
      have hEq := Result.ok_injective h
      rw [← hEq, ← hw1Eq]
  · simp only [↓reduceIte] at hw1
    have hw1Eq := Result.ok_injective hw1
    rcases bind_eq_ok h with ⟨_, _, h⟩
    have hEq := Result.ok_injective h
    rw [← hEq, ← hw1Eq]

@[qedup.proof of := PauseCompensationPreservesPhaseAndVm]
theorem pause_compensation_preserves_phase_and_vm_ok :
    PauseCompensationPreservesPhaseAndVm := by
  intro world next sandbox record operation failure hPause hComp
  unfold begin_compensation at hComp
  rcases bind_eq_ok hComp with ⟨next0, hCloneW, hComp⟩
  have hSandboxes := world_clone_sandboxes world next0 hCloneW
  rcases bind_eq_ok hComp with ⟨b, hb, hComp⟩
  have hbTrue : b = true := by
    simp [hPause, model.OperationKind.Insts.CoreCmpPartialEqOperationKind.eq,
      model.OperationKind.read_discriminant] at hb
    exact hb
  subst hbTrue
  simp only [↓reduceIte] at hComp
  rcases bind_eq_ok hComp with ⟨updated0, hCloneR, hComp⟩
  have ⟨hPhase, hTerm, hVm⟩ := sandbox_record_clone_fields record updated0 hCloneR
  rcases bind_eq_ok hComp with ⟨s, hs, hComp⟩
  rw [hSandboxes] at hs
  rcases bind_eq_ok hComp with ⟨key, _, hComp⟩
  rcases bind_eq_ok hComp with ⟨o, _, hComp⟩
  rcases bind_eq_ok hComp with ⟨s1, _, hComp⟩
  rcases bind_eq_ok hComp with ⟨o1, _, hComp⟩
  refine ⟨{ updated0 with
      desired := Authority.Closed,
      current_operation := some { operation with status := OperationStatus.Compensating failure } },
    ?_, hPhase, hTerm, hVm, rfl⟩
  cases o1 with
  | none =>
    have hEq := Result.ok_injective hComp
    rw [← hEq]
    exact hs
  | some stored =>
    rcases bind_eq_ok hComp with ⟨_, _, hComp⟩
    rcases bind_eq_ok hComp with ⟨_, _, hComp⟩
    rcases bind_eq_ok hComp with ⟨_, _, hComp⟩
    have hEq := Result.ok_injective hComp
    rw [← hEq]
    exact hs

@[qedup.proof of := NonPauseCompensationRevokesAndTerminates]
theorem non_pause_compensation_revokes_and_terminates_ok :
    NonPauseCompensationRevokesAndTerminates := by
  intro world next sandbox record operation failure hNotPause hComp
  unfold begin_compensation at hComp
  rcases bind_eq_ok hComp with ⟨next0, hCloneW, hComp⟩
  have hSandboxes0 := world_clone_sandboxes world next0 hCloneW
  rcases bind_eq_ok hComp with ⟨b, hb, hComp⟩
  have hbFalse : b = false := by
    cases hk : operation.kind with
    | Pause => exact absurd hk hNotPause
    | Create | Resume | Kill =>
      simp [hk, model.OperationKind.Insts.CoreCmpPartialEqOperationKind.eq,
        model.OperationKind.read_discriminant] at hb
      exact hb
  subst hbFalse
  simp only [Bool.false_eq_true, ↓reduceIte] at hComp
  rcases bind_eq_ok hComp with ⟨next1, hRevoke, hComp⟩
  have hSandboxes1 := revoke_capture_eligibility_sandboxes world next0 next1 sandbox hRevoke
  rcases bind_eq_ok hComp with ⟨updated0, _, hComp⟩
  rcases bind_eq_ok hComp with ⟨s, hs, hComp⟩
  rw [hSandboxes1, hSandboxes0] at hs
  rcases bind_eq_ok hComp with ⟨key, _, hComp⟩
  rcases bind_eq_ok hComp with ⟨o, _, hComp⟩
  rcases bind_eq_ok hComp with ⟨s1, _, hComp⟩
  rcases bind_eq_ok hComp with ⟨b1, _, hComp⟩
  rcases bind_eq_ok hComp with ⟨s2, _, hComp⟩
  have hEnq := enqueue_sandboxes { next1 with sandboxes := s, operations := s1, operation_plans := s2 } next _ hComp
  refine ⟨{ updated0 with
      phase := Phase.Revoking,
      terminal := true,
      desired := Authority.Closed,
      effective := Authority.Closed,
      current_operation := some { operation with status := OperationStatus.Compensating failure } },
    ?_, rfl, rfl, rfl, rfl⟩
  rw [hEnq]
  exact hs

@[qedup.proof of := OrdinaryFailureRevokesUnregisteredCapture]
theorem ordinary_failure_revokes_unregistered_capture_ok :
    OrdinaryFailureRevokesUnregisteredCapture := by
  intro h hNe
  refine ⟨{ h with eligibility := RestoreEligibility.Revoked }, ?_, rfl, ?_⟩
  · cases hc : h.commit with
    | Registered => exact absurd hc hNe
    | NotRegistered | Unknown =>
      simp [CaptureHandoff.ordinary_failure, hc,
        core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
        CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
        CaptureCommit.read_discriminant]
  · cases hc : h.commit with
    | Registered => exact absurd hc hNe
    | NotRegistered | Unknown =>
      simp [CaptureHandoff.may_stop_original,
        CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
        CaptureCommit.read_discriminant]

@[qedup.proof of := OrdinaryFailurePreservesRegisteredCapture]
theorem ordinary_failure_preserves_registered_capture_ok :
    OrdinaryFailurePreservesRegisteredCapture := by
  intro h hReg
  simp [CaptureHandoff.ordinary_failure, hReg,
    core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
    CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
    CaptureCommit.read_discriminant]

end Proofs.Units.ControllerCore.PauseContinue
