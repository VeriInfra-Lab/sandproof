import Qedup
import Proofs.Units.ControllerCore.StateMachine.Contract

namespace Proofs.Units.ControllerCore.StateMachine

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.model
open Extracted.SandboxControllerCore.ids
open Extracted.SandboxControllerCore.transition
open Extracted.SandboxControllerCore.publication
open Extracted.SandboxControllerCore.scheduler
open Extracted.SandboxControllerCore.request

/-! ### Generic monadic & Aeneas inversion helpers -/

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

private theorem store_get_ok {K V : Type}
    (inst : core.cmp.PartialEq K K)
    (hEqTot : ∀ a b : K, ∃ r : Bool, inst.eq a b = ok r)
    (s : store.Store K V) (key : K) :
    ∃ o, store.Store.get inst s key = ok o := by
  unfold store.Store.get store.Store.get_loop
  have hSpec :
      loop (fun index1 => store.Store.get_loop.body inst s key index1) 0#usize ⦃ fun _ => True ⦄ := by
    refine loop.spec_decr_nat
      (measure := fun idx : Std.Usize => (alloc.vec.Vec.len s.entries).val - idx.val)
      (inv := fun idx : Std.Usize => idx.val ≤ (alloc.vec.Vec.len s.entries).val)
      (post := fun _ => True)
      _ 0#usize ?_ (Nat.zero_le _)
    intro idx hInv
    unfold store.Store.get_loop.body
    by_cases hLt : idx < alloc.vec.Vec.len s.entries
    · rw [if_pos hLt]
      have hLtVal : idx.val < s.entries.length := by simpa [alloc.vec.Vec.len_val] using hLt
      have hIdxSpec :
          WP.spec
            (alloc.vec.Vec.index (core.slice.index.SliceIndexUsizeSlice (K × V)) s.entries idx)
            (fun x => x = s.entries.val[idx.val]) := by
        rw [alloc.vec.Vec.index_slice_index]
        exact alloc.vec.Vec.index_usize_spec s.entries idx hLtVal
      rcases wp_spec_exists hIdxSpec with ⟨⟨k0, v0⟩, hIdxEq, _⟩
      rw [hIdxEq, bind_tc_ok]
      rcases hEqTot k0 key with ⟨bEq, hbEq⟩
      change
        (do
          let b ← inst.eq k0 key
          if b = true then ok (ControlFlow.done (some v0))
          else do
            let index1 ← idx + 1#usize
            ok (ControlFlow.cont index1)) ⦃ _ ⦄
      rw [hbEq, bind_tc_ok]
      cases bEq
      · simp only [Bool.false_eq_true, ↓reduceIte]
        have hLenLe : s.entries.length ≤ Usize.max := alloc.vec.Vec.property s.entries
        have hAddBound : idx.val + (1#usize).val ≤ UScalar.max UScalarTy.Usize := by
          have hOne : (1#usize).val = 1 := by simp
          simp only [Usize.max, UScalar.max, Usize.numBits] at hLenLe ⊢
          omega
        have hAddSpec := UScalar.add_spec (x := idx) (y := 1#usize) hAddBound
        rcases wp_spec_exists hAddSpec with ⟨idx1, hAddEq, hAddVal⟩
        have hAddEq' : idx + 1#usize = ok idx1 := hAddEq
        rw [hAddEq', bind_tc_ok]
        refine WP.spec.ret ⟨?_, ?_⟩
        · have hIdx1Val : idx1.val = idx.val + 1 := by simpa using hAddVal
          simp only [alloc.vec.Vec.len_val]
          omega
        · have hIdx1Val : idx1.val = idx.val + 1 := by simpa using hAddVal
          simp only [alloc.vec.Vec.len_val]
          omega
      · simp only [↓reduceIte]
        exact WP.spec.ret trivial
    · rw [if_neg hLt]
      exact WP.spec.ret trivial
  rcases wp_spec_exists hSpec with ⟨o, ho, _⟩
  exact ⟨o, ho⟩

/-! ### Clone identity lemmas -/

private theorem slice_clone_eq {T : Type} {cl : T → Result T} (s : Slice T)
    (hCl : ∀ x, cl x = ok x) :
    Slice.clone cl s = ok s := by
  have h := wp_spec_exists (Slice.clone_spec (s := s) (clone := cl) (fun x _ => by rw [hCl]))
  rcases h with ⟨s', hs', hEq⟩
  rw [hs', hEq]

private theorem vec_clone_eq {T : Type} (inst : core.clone.Clone T) (v : alloc.vec.Vec T)
    (hCl : ∀ x, inst.clone x = ok x) :
    alloc.vec.CloneVec.clone inst v = ok v := by
  unfold alloc.vec.CloneVec.clone
  cases v with
  | mk slice =>
    simp only [slice_clone_eq slice hCl, bind_tc_ok]

private theorem store_clone_eq {K V : Type}
    (instK : core.clone.Clone K) (instV : core.clone.Clone V)
    (s : store.Store K V) :
    store.Store.Insts.CoreCloneClone.clone instK instV s = ok s := by
  unfold store.Store.Insts.CoreCloneClone.clone
  have h := vec_clone_eq (BuiltinClone (K × V)) s.entries (fun _ => rfl)
  cases s with
  | mk entries =>
    simp only [h, bind_tc_ok]

private theorem option_clone_eq {T : Type} (inst : core.clone.Clone T) (o : Option T)
    (hCl : ∀ x, inst.clone x = ok x) :
    core.option.Option.Insts.CoreCloneClone.clone inst o = ok o := by
  unfold core.option.Option.Insts.CoreCloneClone.clone
  cases o with
  | none => rfl
  | some x => simp [hCl, bind_tc_ok]

private theorem endpoint_clone_eq (e : Endpoint) :
    Endpoint.Insts.CoreCloneClone.clone e = ok e := by
  unfold Endpoint.Insts.CoreCloneClone.clone
  cases e with
  | mk addr plen prot port =>
    cases prot <;>
      simp [alloc.string.String.Insts.CoreCloneClone.clone,
        core.clone.impls.CloneU64.clone,
        Protocol.Insts.CoreCloneClone.clone, lift, bind_tc_ok]

private theorem network_policy_clone_eq (p : NetworkPolicy) :
    NetworkPolicy.Insts.CoreCloneClone.clone p = ok p := by
  unfold NetworkPolicy.Insts.CoreCloneClone.clone
  cases p with
  | DenyAll => rfl
  | StaticAllowlist v =>
    have hv := vec_clone_eq Endpoint.Insts.CoreCloneClone v endpoint_clone_eq
    simp [hv, bind_tc_ok]
  | Ipv4 b v1 v2 =>
    have hv1 := vec_clone_eq Ipv4Cidr.Insts.CoreCloneClone v1 (fun _ => rfl)
    have hv2 := vec_clone_eq Ipv4Cidr.Insts.CoreCloneClone v2 (fun _ => rfl)
    simp [core.clone.impls.CloneBool.clone, hv1, hv2, lift, bind_tc_ok]

private theorem authority_clone_eq (a : Authority) :
    Authority.Insts.CoreCloneClone.clone a = ok a := by
  unfold Authority.Insts.CoreCloneClone.clone
  cases a with
  | Closed => rfl
  | Running sb gen vm ws acc sl pol =>
    cases acc
    simp [ids.SandboxId.Insts.CoreCloneClone.clone,
      core.clone.impls.CloneU64.clone,
      ids.VmId.Insts.CoreCloneClone.clone,
      ids.FsId.Insts.CoreCloneClone.clone,
      WorkspaceApiAccess.Insts.CoreCloneClone.clone,
      ids.NetSlotId.Insts.CoreCloneClone.clone,
      network_policy_clone_eq, lift, bind_tc_ok]
  | Paused sb src =>
    simp [ids.SandboxId.Insts.CoreCloneClone.clone,
      RestoreSource.Insts.CoreCloneClone.clone, bind_tc_ok]

private theorem net_slot_clone_eq (s : NetSlot) :
    NetSlot.Insts.CoreCloneClone.clone s = ok s := by
  unfold NetSlot.Insts.CoreCloneClone.clone
  cases s with
  | mk owner sb gen vm pol conf act recl =>
    simp [ids.TenantId.Insts.CoreCloneClone.clone,
      ids.SandboxId.Insts.CoreCloneClone.clone,
      core.clone.impls.CloneU64.clone,
      ids.VmId.Insts.CoreCloneClone.clone,
      core.clone.impls.CloneBool.clone,
      network_policy_clone_eq, lift, bind_tc_ok]

private theorem sandbox_record_clone_eq (r : SandboxRecord) :
    SandboxRecord.Insts.CoreCloneClone.clone r = ok r := by
  unfold SandboxRecord.Insts.CoreCloneClone.clone
  cases r with
  | mk owner phase term ep gen cvm ws wsa fp dsnap rfrom nslot pol des eff cop =>
    have hnp := network_policy_clone_eq pol
    have hdes := authority_clone_eq des
    have heff := authority_clone_eq eff
    have hvm := option_clone_eq ids.VmId.Insts.CoreCloneClone cvm (fun _ => rfl)
    have hds := option_clone_eq RestoreSource.Insts.CoreCloneClone dsnap (fun _ => rfl)
    have hrf := option_clone_eq RestoreSource.Insts.CoreCloneClone rfrom (fun _ => rfl)
    have hns := option_clone_eq ids.NetSlotId.Insts.CoreCloneClone nslot (fun _ => rfl)
    have hop := option_clone_eq Operation.Insts.CoreCloneClone cop (fun _ => rfl)
    simp [ids.TenantId.Insts.CoreCloneClone.clone,
      Phase.Insts.CoreCloneClone.clone,
      core.clone.impls.CloneBool.clone,
      core.clone.impls.CloneU64.clone,
      ids.FsId.Insts.CoreCloneClone.clone,
      WorkspaceApiAccess.Insts.CoreCloneClone.clone,
      FilePolicyRef.Insts.CoreCloneClone.clone,
      hvm, hds, hrf, hns, hnp, hdes, heff, hop, lift, bind_tc_ok]

private theorem world_clone_sandboxes_and_slots (world next : World)
    (h : World.Insts.CoreCloneClone.clone world = ok next) :
    next.sandboxes = world.sandboxes ∧ next.net_slots = world.net_slots := by
  unfold World.Insts.CoreCloneClone.clone at h
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨s, hs, h⟩
  rw [store_clone_eq] at hs
  have hs' : s = world.sandboxes := (Result.ok_injective hs).symm
  subst hs'
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨sl, hsl, h⟩
  rw [store_clone_eq] at hsl
  have hsl' : sl = world.net_slots := (Result.ok_injective hsl).symm
  subst hsl'
  repeat (rcases bind_eq_ok h with ⟨_, _, h⟩)
  have hEq := Result.ok_injective h
  rw [← hEq]
  exact ⟨rfl, rfl⟩

/-! ### Store-preservation lemmas for transition & publication helpers -/

private theorem store_new_operation_sandboxes (world next : World)
    (sb : SandboxId) (op : Operation) (inp : OperationInput)
    (h : store_new_operation world sb op inp = ok next) :
    next.sandboxes = world.sandboxes := by
  unfold store_new_operation at h
  repeat (rcases bind_eq_ok h with ⟨_, _, h⟩)
  rw [← Result.ok_injective h]

private theorem supersede_current_operation_sandboxes (world next : World)
    (sb : SandboxId) (cur : Option Operation)
    (h : supersede_current_operation world sb cur = ok next) :
    next.sandboxes = world.sandboxes := by
  unfold supersede_current_operation at h
  cases cur with
  | none => rw [← Result.ok_injective h]
  | some op =>
    dsimp only at h
    cases hst : op.status with
    | Pending =>
      rw [hst] at h
      dsimp only at h
      rcases bind_eq_ok h with ⟨_, _, h⟩
      rcases bind_eq_ok h with ⟨o, _, h⟩
      cases o with
      | none => rw [← Result.ok_injective h]
      | some ledger =>
        rcases bind_eq_ok h with ⟨b, _, h⟩
        cases b
        · simp only [Bool.false_eq_true, ↓reduceIte] at h
          cases hres : ledger.result with
          | none =>
            simp only [hres, core.option.Option.is_some, Option.isSome_none,
              Bool.false_eq_true, ↓reduceIte] at h
            rcases bind_eq_ok h with ⟨_, _, h⟩
            rcases bind_eq_ok h with ⟨_, _, h⟩
            rw [← Result.ok_injective h]
          | some _ =>
            simp only [hres, core.option.Option.is_some, Option.isSome_some, ↓reduceIte] at h
            rw [← Result.ok_injective h]
        · simp only [↓reduceIte] at h
          rw [← Result.ok_injective h]
    | OutcomeUnknown =>
      rw [hst] at h
      dsimp only at h
      rcases bind_eq_ok h with ⟨_, _, h⟩
      rcases bind_eq_ok h with ⟨o, _, h⟩
      cases o with
      | none => rw [← Result.ok_injective h]
      | some ledger =>
        rcases bind_eq_ok h with ⟨b, _, h⟩
        cases b
        · simp only [Bool.false_eq_true, ↓reduceIte] at h
          cases hres : ledger.result with
          | none =>
            simp only [hres, core.option.Option.is_some, Option.isSome_none,
              Bool.false_eq_true, ↓reduceIte] at h
            rcases bind_eq_ok h with ⟨_, _, h⟩
            rcases bind_eq_ok h with ⟨_, _, h⟩
            rw [← Result.ok_injective h]
          | some _ =>
            simp only [hres, core.option.Option.is_some, Option.isSome_some, ↓reduceIte] at h
            rw [← Result.ok_injective h]
        · simp only [↓reduceIte] at h
          rw [← Result.ok_injective h]
    | Compensating _ =>
      rw [hst] at h
      dsimp only at h
      rcases bind_eq_ok h with ⟨b, _, h⟩
      cases b
      · simp only [Bool.false_eq_true, ↓reduceIte] at h
        rw [← Result.ok_injective h]
      · simp only [↓reduceIte] at h
        rcases bind_eq_ok h with ⟨_, _, h⟩
        rcases bind_eq_ok h with ⟨o, _, h⟩
        cases o with
        | none => rw [← Result.ok_injective h]
        | some ledger =>
          rcases bind_eq_ok h with ⟨b1, _, h⟩
          cases b1
          · simp only [Bool.false_eq_true, ↓reduceIte] at h
            cases hres : ledger.result with
            | none =>
              simp only [hres, core.option.Option.is_some, Option.isSome_none,
                Bool.false_eq_true, ↓reduceIte] at h
              rcases bind_eq_ok h with ⟨_, _, h⟩
              rcases bind_eq_ok h with ⟨_, _, h⟩
              rw [← Result.ok_injective h]
            | some _ =>
              simp only [hres, core.option.Option.is_some, Option.isSome_some, ↓reduceIte] at h
              rw [← Result.ok_injective h]
          · simp only [↓reduceIte] at h
            rw [← Result.ok_injective h]
    | Succeeded =>
      rw [hst] at h
      rw [← Result.ok_injective h]
    | Failed _ =>
      rw [hst] at h
      rw [← Result.ok_injective h]

private theorem commit_effect_sandboxes (world next : World) (cmd : Command)
    (h : commit_effect world cmd = ok next) :
    next.sandboxes = world.sandboxes := by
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
      rw [← Result.ok_injective h]
    · simp only [↓reduceIte] at h
      rw [← Result.ok_injective h]
  · simp only [↓reduceIte] at h
    rw [← Result.ok_injective h]

private theorem enqueue_sandboxes (world next : World) (cmd : Command)
    (h : enqueue world cmd = ok next) :
    next.sandboxes = world.sandboxes := by
  unfold enqueue at h
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨w1, hw1, h⟩
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rw [← Result.ok_injective h]
  exact commit_effect_sandboxes world w1 cmd hw1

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

private theorem update_operation_result_preserves (world next : World)
    (sb : SandboxId) (op : Operation) (res : OperationResult)
    (h : update_operation_result world sb op res = ok next) :
    next.sandboxes = world.sandboxes ∧ next.net_slots = world.net_slots := by
  unfold update_operation_result at h
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨o, _, h⟩
  cases o with
  | none =>
    rw [← Result.ok_injective h]
    exact ⟨rfl, rfl⟩
  | some ledger =>
    rcases bind_eq_ok h with ⟨_, _, h⟩
    rcases bind_eq_ok h with ⟨_, _, h⟩
    rw [← Result.ok_injective h]
    exact ⟨rfl, rfl⟩

/-! ### Equality & discriminant helpers (no DecidableEq required) -/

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

private theorem partial_eq_ne_of_ne {α : Type}
    (inst : core.cmp.PartialEq α α)
    (hNe : ∀ a b : α, a ≠ b → inst.eq a b = ok false)
    {a b : α} (h : a ≠ b) :
    core.cmp.PartialEq.ne.trait_default inst a b = ok true := by
  simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
    hNe a b h, bind_tc_ok]

private theorem partial_eq_ne_of_eq {α : Type}
    (inst : core.cmp.PartialEq α α)
    (hEq : ∀ a : α, inst.eq a a = ok true)
    (a : α) :
    core.cmp.PartialEq.ne.trait_default inst a a = ok false := by
  simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
    hEq a, bind_tc_ok]

private theorem phase_eq_true_iff (a b : Phase) :
    Phase.Insts.CoreCmpPartialEqPhase.eq a b = ok true ↔ a = b := by
  cases a <;> cases b <;>
    simp [Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant]

private theorem phase_eq_false_of_ne (a b : Phase) (h : a ≠ b) :
    Phase.Insts.CoreCmpPartialEqPhase.eq a b = ok false := by
  cases a <;> cases b <;>
    simp [Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant] at h ⊢

private theorem vm_status_eq_true_iff (a b : VmStatus) :
    VmStatus.Insts.CoreCmpPartialEqVmStatus.eq a b = ok true ↔ a = b := by
  cases a <;> cases b <;>
    simp [VmStatus.Insts.CoreCmpPartialEqVmStatus.eq, VmStatus.read_discriminant]

private theorem snapshot_stage_eq_true_iff (a b : SnapshotStage) :
    SnapshotStage.Insts.CoreCmpPartialEqSnapshotStage.eq a b = ok true ↔ a = b := by
  cases a <;> cases b <;>
    simp [SnapshotStage.Insts.CoreCmpPartialEqSnapshotStage.eq, SnapshotStage.read_discriminant]

private theorem operation_kind_eq_true_iff (a b : OperationKind) :
    OperationKind.Insts.CoreCmpPartialEqOperationKind.eq a b = ok true ↔ a = b := by
  cases a <;> cases b <;>
    simp [OperationKind.Insts.CoreCmpPartialEqOperationKind.eq, OperationKind.read_discriminant]

private theorem failure_kind_eq_true_iff (a b : FailureKind) :
    FailureKind.Insts.CoreCmpPartialEqFailureKind.eq a b = ok true ↔ a = b := by
  cases a <;> cases b <;>
    simp [FailureKind.Insts.CoreCmpPartialEqFailureKind.eq, FailureKind.read_discriminant]

private theorem operation_status_eq_true_iff (a b : OperationStatus) :
    OperationStatus.Insts.CoreCmpPartialEqOperationStatus.eq a b = ok true ↔ a = b := by
  cases a <;> cases b <;>
    simp [OperationStatus.Insts.CoreCmpPartialEqOperationStatus.eq,
      OperationStatus.read_discriminant, failure_kind_eq_true_iff]

private theorem operation_status_eq_false_of_ne (a b : OperationStatus) (h : a ≠ b) :
    OperationStatus.Insts.CoreCmpPartialEqOperationStatus.eq a b = ok false := by
  cases a <;> cases b <;>
    simp [OperationStatus.Insts.CoreCmpPartialEqOperationStatus.eq,
      OperationStatus.read_discriminant, FailureKind.Insts.CoreCmpPartialEqFailureKind.eq,
      FailureKind.read_discriminant] at h ⊢
  all_goals (rename_i x y; cases x <;> cases y <;> simp at h ⊢)

private theorem operation_eq_true_iff (a b : Operation) :
    Operation.Insts.CoreCmpPartialEqOperation.eq a b = ok true ↔ a = b := by
  cases a with
  | mk id1 ep1 k1 s1 =>
    cases b with
    | mk id2 ep2 k2 s2 =>
      unfold Operation.Insts.CoreCmpPartialEqOperation.eq
      simp only [ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq, bind_tc_ok]
      by_cases hid : id1 = id2
      · by_cases hep : ep1 = ep2
        · cases k1 <;> cases k2 <;>
            simp [hid, hep, OperationKind.Insts.CoreCmpPartialEqOperationKind.eq,
              OperationKind.read_discriminant, operation_status_eq_true_iff, bind_tc_ok]
        · simp [hid, hep]
      · simp [hid]

private theorem operation_eq_false_of_ne (a b : Operation) (hNe : a ≠ b) :
    Operation.Insts.CoreCmpPartialEqOperation.eq a b = ok false := by
  cases a with
  | mk id1 ep1 k1 s1 =>
    cases b with
    | mk id2 ep2 k2 s2 =>
      unfold Operation.Insts.CoreCmpPartialEqOperation.eq
      simp only [ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq, bind_tc_ok]
      by_cases hid : id1 = id2
      · by_cases hep : ep1 = ep2
        · cases k1 <;> cases k2 <;>
            simp [hid, hep, OperationKind.Insts.CoreCmpPartialEqOperationKind.eq,
              OperationKind.read_discriminant, bind_tc_ok]
          all_goals (
            by_cases hs : s1 = s2
            · subst hs; exact absurd (by subst hid hep; rfl) hNe
            · exact operation_status_eq_false_of_ne s1 s2 hs)
        · simp [hid, hep]
      · simp [hid]

private theorem operation_key_eq_tot (a b : OperationKey) :
    ∃ r : Bool, model.OperationKey.Insts.CoreCmpPartialEqOperationKey.eq a b = ok r := by
  cases a with | mk s1 o1 =>
  cases b with | mk s2 o2 =>
    unfold model.OperationKey.Insts.CoreCmpPartialEqOperationKey.eq
    simp only [ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq,
      ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq, bind_tc_ok]
    by_cases hs : s1 = s2
    · by_cases ho : o1 = o2 <;> simp [hs, ho]
    · simp [hs]

private theorem sandbox_id_eq_true_iff (a b : SandboxId) :
    ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq a b = ok true ↔ a = b := by
  simp [ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq]

private theorem option_vm_eq_true_iff (a b : Option VmId) :
    core.option.Option.Insts.CoreCmpPartialEqOption.eq
      ids.VmId.Insts.CoreCmpPartialEqVmId a b = ok true ↔ a = b := by
  cases a <;> cases b <;>
    simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq,
      ids.VmId.Insts.CoreCmpPartialEqVmId.eq]

private theorem option_vm_eq_false_of_ne (a b : Option VmId) (h : a ≠ b) :
    core.option.Option.Insts.CoreCmpPartialEqOption.eq
      ids.VmId.Insts.CoreCmpPartialEqVmId a b = ok false := by
  cases a <;> cases b <;>
    simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq,
      ids.VmId.Insts.CoreCmpPartialEqVmId.eq] at h ⊢
  exact h

private theorem option_slot_eq_true_iff (a b : Option NetSlotId) :
    core.option.Option.Insts.CoreCmpPartialEqOption.eq
      ids.NetSlotId.Insts.CoreCmpPartialEqNetSlotId a b = ok true ↔ a = b := by
  cases a <;> cases b <;>
    simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq,
      ids.NetSlotId.Insts.CoreCmpPartialEqNetSlotId.eq]

private theorem option_slot_eq_false_of_ne (a b : Option NetSlotId) (h : a ≠ b) :
    core.option.Option.Insts.CoreCmpPartialEqOption.eq
      ids.NetSlotId.Insts.CoreCmpPartialEqNetSlotId a b = ok false := by
  cases a <;> cases b <;>
    simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq,
      ids.NetSlotId.Insts.CoreCmpPartialEqNetSlotId.eq] at h ⊢
  exact h

private theorem vec_eq_refl {T : Type} (inst : core.cmp.PartialEq T T)
    (hRefl : ∀ x : T, inst.eq x x = ok true) (v : alloc.vec.Vec T) :
    alloc.vec.partial_eq.PartialEqVec.eq inst v v = ok true := by
  unfold alloc.vec.partial_eq.PartialEqVec.eq
  rw [if_pos rfl]
  induction v.val with
  | nil => rfl
  | cons a tl ih =>
    simpa [List.allM, hRefl a, bind_tc_ok] using ih

private theorem endpoint_eq_refl (e : Endpoint) :
    Endpoint.Insts.CoreCmpPartialEqEndpoint.eq e e = ok true := by
  cases e with
  | mk addr plen prot port =>
    simp [Endpoint.Insts.CoreCmpPartialEqEndpoint.eq,
      alloc.string.String.Insts.CoreCmpPartialEqString.eq,
      Protocol.Insts.CoreCmpPartialEqProtocol.eq, bind_tc_ok]

private theorem ipv4_cidr_eq_refl (c : Ipv4Cidr) :
    Ipv4Cidr.Insts.CoreCmpPartialEqIpv4Cidr.eq c c = ok true := by
  simp [Ipv4Cidr.Insts.CoreCmpPartialEqIpv4Cidr.eq]

private theorem network_policy_eq_refl (p : NetworkPolicy) :
    NetworkPolicy.Insts.CoreCmpPartialEqNetworkPolicy.eq p p = ok true := by
  cases p with
  | DenyAll =>
    simp [NetworkPolicy.Insts.CoreCmpPartialEqNetworkPolicy.eq, NetworkPolicy.read_discriminant]
  | StaticAllowlist v =>
    simp [NetworkPolicy.Insts.CoreCmpPartialEqNetworkPolicy.eq, NetworkPolicy.read_discriminant,
      vec_eq_refl Endpoint.Insts.CoreCmpPartialEqEndpoint endpoint_eq_refl v]
  | Ipv4 b v1 v2 =>
    simp [NetworkPolicy.Insts.CoreCmpPartialEqNetworkPolicy.eq, NetworkPolicy.read_discriminant,
      core.cmp.impls.PartialEqBool.eq,
      vec_eq_refl Ipv4Cidr.Insts.CoreCmpPartialEqIpv4Cidr ipv4_cidr_eq_refl v1,
      vec_eq_refl Ipv4Cidr.Insts.CoreCmpPartialEqIpv4Cidr ipv4_cidr_eq_refl v2, bind_tc_ok]

private theorem worker_fence_eq_true_iff (a b : WorkerFence) :
    WorkerFence.Insts.CoreCmpPartialEqWorkerFence.eq a b = ok true ↔ a = b := by
  cases a with | mk e1 t1 =>
  cases b with | mk e2 t2 =>
  cases e1; cases e2; cases t1 <;> cases t2 <;>
    simp [WorkerFence.Insts.CoreCmpPartialEqWorkerFence.eq]

private theorem worker_fence_eq_false_of_ne (a b : WorkerFence) (h : a ≠ b) :
    WorkerFence.Insts.CoreCmpPartialEqWorkerFence.eq a b = ok false := by
  cases a with | mk e1 t1 =>
  cases b with | mk e2 t2 =>
  cases e1; cases e2; cases t1 <;> cases t2 <;>
    simp [WorkerFence.Insts.CoreCmpPartialEqWorkerFence.eq] at h ⊢ <;>
    exact h

private theorem option_worker_fence_ne_of_ne (a b : Option WorkerFence) (h : a ≠ b) :
    core.cmp.PartialEq.ne.trait_default
      (core.option.Option.Insts.CoreCmpPartialEqOption
        (core.cmp.PartialEqShared WorkerFence.Insts.CoreCmpPartialEqWorkerFence))
      a b = ok true := by
  cases a <;> cases b <;>
    simp only [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      core.option.Option.Insts.CoreCmpPartialEqOption.eq, core.cmp.impls.PartialEqShared.eq,
      bind_tc_ok] at h ⊢
  · exact absurd rfl h
  · rfl
  · rfl
  · simp [worker_fence_eq_false_of_ne _ _ (fun hEq => h (congrArg some hEq))]

private theorem option_worker_fence_eq_true_iff (a b : Option WorkerFence) :
    core.option.Option.Insts.CoreCmpPartialEqOption.eq
      (core.cmp.PartialEqShared WorkerFence.Insts.CoreCmpPartialEqWorkerFence)
      a b = ok true ↔ a = b := by
  cases a <;> cases b <;>
    simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq,
      core.cmp.impls.PartialEqShared.eq, worker_fence_eq_true_iff]

private theorem applied_file_policy_eq_true_iff (a b : AppliedFilePolicy) :
    AppliedFilePolicy.Insts.CoreCmpPartialEqAppliedFilePolicy.eq a b = ok true ↔ a = b := by
  cases a with | mk s1 g1 w1 p1 =>
  cases b with | mk s2 g2 w2 p2 =>
    unfold AppliedFilePolicy.Insts.CoreCmpPartialEqAppliedFilePolicy.eq
    simp only [ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq,
      ids.FsId.Insts.CoreCmpPartialEqFsId.eq,
      FilePolicyRef.Insts.CoreCmpPartialEqFilePolicyRef.eq,
      ids.PolicyDigest.Insts.CoreCmpPartialEqPolicyDigest.eq, bind_tc_ok]
    cases p1; cases p2
    by_cases hs : s1 = s2 <;> by_cases hg : g1 = g2 <;> by_cases hw : w1 = w2 <;>
      simp [hs, hg, hw]

private theorem option_applied_file_policy_eq_true_iff (a b : Option AppliedFilePolicy) :
    core.option.Option.Insts.CoreCmpPartialEqOption.eq
      AppliedFilePolicy.Insts.CoreCmpPartialEqAppliedFilePolicy a b = ok true ↔ a = b := by
  cases a <;> cases b <;>
    simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq, applied_file_policy_eq_true_iff]

private theorem option_restore_source_eq_true_iff (a b : Option RestoreSource) :
    core.option.Option.Insts.CoreCmpPartialEqOption.eq
      RestoreSource.Insts.CoreCmpPartialEqRestoreSource a b = ok true ↔ a = b := by
  cases a with
  | none =>
    cases b <;>
      simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq]
  | some v1 =>
    cases b with
    | none =>
      simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq]
    | some v2 =>
      cases v1 with | mk s1 m1 =>
      cases v2 with | mk s2 m2 =>
      cases m1; cases m2
      simp only [core.option.Option.Insts.CoreCmpPartialEqOption.eq,
        RestoreSource.Insts.CoreCmpPartialEqRestoreSource.eq,
        ids.SnapshotId.Insts.CoreCmpPartialEqSnapshotId.eq,
        SnapshotManifestRef.Insts.CoreCmpPartialEqSnapshotManifestRef.eq,
        ids.ManifestDigest.Insts.CoreCmpPartialEqManifestDigest.eq, bind_tc_ok]
      by_cases hs : s1 = s2 <;> simp [hs]

private theorem option_worker_fence_ne_self (a : Option WorkerFence) :
    core.cmp.PartialEq.ne.trait_default
      (core.option.Option.Insts.CoreCmpPartialEqOption
        (core.cmp.PartialEqShared WorkerFence.Insts.CoreCmpPartialEqWorkerFence))
      a a = ok false := by
  refine partial_eq_ne_of_eq _ (fun x => ?_) a
  cases x with
  | none => rfl
  | some wf =>
    simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq, core.cmp.impls.PartialEqShared.eq,
      (worker_fence_eq_true_iff wf wf).mpr rfl]

/-! ### Internal publication helper lemmas -/

private theorem publish_running_spec
    (world next : World) (sandbox : SandboxId) (record : SandboxRecord)
    (slotId : NetSlotId) (slot : NetSlot)
    (hPub : publish_running world sandbox record slotId slot = ok next) :
    ∃ updated activeSlot,
      activeSlot = { slot with active := true } ∧
      updated.phase = Phase.Running ∧
      updated.terminal = false ∧
      updated.restore_from = none ∧
      updated.desired = Authority.Running sandbox record.generation slot.vm
        record.workspace record.workspace_access slotId record.policy ∧
      updated.effective = Authority.Running sandbox record.generation slot.vm
        record.workspace record.workspace_access slotId record.policy ∧
      (∀ op, record.current_operation = some op →
        updated.current_operation = some { op with status := OperationStatus.Succeeded }) ∧
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok next.sandboxes ∧
      store.Store.put NetSlotId.Insts.CoreCmpPartialEqNetSlotId world.net_slots slotId activeSlot =
        ok next.net_slots := by
  unfold publish_running at hPub
  rcases bind_eq_ok hPub with ⟨w1, hw1, hPub1⟩
  rcases bind_eq_ok hPub1 with ⟨r1, hr1, hPub2⟩
  rw [sandbox_record_clone_eq] at hr1
  have hr1Eq : r1 = record := (Result.ok_injective hr1).symm
  rcases bind_eq_ok hPub2 with ⟨o, ho, hPub3⟩
  rcases bind_eq_ok hPub3 with ⟨np, hnp, hPub4⟩
  rw [network_policy_clone_eq] at hnp
  have hnpEq : np = r1.policy := (Result.ok_injective hnp).symm
  rcases bind_eq_ok hPub4 with ⟨a, ha, hPub5⟩
  rw [authority_clone_eq] at ha
  have haEq : a = Authority.Running sandbox r1.generation slot.vm
      r1.workspace r1.workspace_access slotId np := (Result.ok_injective ha).symm
  rcases bind_eq_ok hPub5 with ⟨sl1, hsl1, hPub6⟩
  rw [net_slot_clone_eq] at hsl1
  have hsl1Eq : sl1 = slot := (Result.ok_injective hsl1).symm
  rcases bind_eq_ok hPub6 with ⟨sSlots, hsSlots, hPub7⟩
  rcases bind_eq_ok hPub7 with ⟨sr, hsr, hPub8⟩
  rw [sandbox_record_clone_eq] at hsr
  have hsrEq : sr = {
      r1 with
      phase := Phase.Running,
      terminal := false,
      restore_from := none,
      desired := a,
      effective := Authority.Running sandbox r1.generation slot.vm
        r1.workspace r1.workspace_access slotId np,
      current_operation := o } := (Result.ok_injective hsr).symm
  rcases bind_eq_ok hPub8 with ⟨sSandboxes, hsSandboxes, hPub9⟩
  have ⟨hW1Sb, hW1Sl⟩ := world_clone_sandboxes_and_slots world w1 hw1
  rw [hW1Sb] at hsSandboxes
  rw [hW1Sl] at hsSlots
  subst r1 np a sl1 sr
  have hOpSpec : ∀ op, record.current_operation = some op →
      o = some { op with status := OperationStatus.Succeeded } := by
    intro op hCur
    rw [hCur] at ho
    exact (Result.ok_injective ho).symm
  refine ⟨{ record with
      phase := Phase.Running,
      terminal := false,
      restore_from := none,
      desired := Authority.Running sandbox record.generation slot.vm
        record.workspace record.workspace_access slotId record.policy,
      effective := Authority.Running sandbox record.generation slot.vm
        record.workspace record.workspace_access slotId record.policy,
      current_operation := o }, { slot with active := true }, rfl, rfl, rfl, rfl, rfl, rfl, hOpSpec, ?_, ?_⟩
  · cases o with
    | none =>
      rw [← Result.ok_injective hPub9]
      exact hsSandboxes
    | some op =>
      have hUpd := update_operation_result_preserves _ next _ _ _ hPub9
      rw [hUpd.1]
      exact hsSandboxes
  · cases o with
    | none =>
      rw [← Result.ok_injective hPub9]
      exact hsSlots
    | some op =>
      have hUpd := update_operation_result_preserves _ next _ _ _ hPub9
      rw [hUpd.2]
      exact hsSlots

private theorem publish_paused_spec
    (world next : World) (sandbox : SandboxId) (record : SandboxRecord)
    (source : RestoreSource)
    (hPub : publish_paused world sandbox record source = ok next) :
    ∃ updated : SandboxRecord,
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok next.sandboxes ∧
      updated.phase = Phase.Paused ∧
      updated.terminal = record.terminal ∧
      updated.current_vm = none ∧
      updated.net_slot = none ∧
      updated.durable_snapshot = some source ∧
      updated.restore_from = none ∧
      updated.desired = Authority.Paused sandbox source ∧
      updated.effective = Authority.Paused sandbox source ∧
      (∀ op, record.current_operation = some op →
        updated.current_operation = some { op with status := OperationStatus.Succeeded }) := by
  unfold publish_paused at hPub
  rcases bind_eq_ok hPub with ⟨w1, hw1, hPub1⟩
  rcases bind_eq_ok hPub1 with ⟨r1, hr1, hPub2⟩
  rw [sandbox_record_clone_eq] at hr1
  have hr1Eq : r1 = record := (Result.ok_injective hr1).symm
  rcases bind_eq_ok hPub2 with ⟨o, ho, hPub3⟩
  rcases bind_eq_ok hPub3 with ⟨a, ha, hPub4⟩
  rw [authority_clone_eq] at ha
  have haEq : a = Authority.Paused sandbox source := (Result.ok_injective ha).symm
  rcases bind_eq_ok hPub4 with ⟨sr, hsr, hPub5⟩
  rw [sandbox_record_clone_eq] at hsr
  have hsrEq : sr = {
      r1 with
      phase := Phase.Paused,
      current_vm := none,
      durable_snapshot := some source,
      restore_from := none,
      net_slot := none,
      desired := a,
      effective := Authority.Paused sandbox source,
      current_operation := o } := (Result.ok_injective hsr).symm
  rcases bind_eq_ok hPub5 with ⟨sSandboxes, hsSandboxes, hPub6⟩
  have hW1Sb := (world_clone_sandboxes_and_slots world w1 hw1).1
  rw [hW1Sb] at hsSandboxes
  subst r1 a sr
  have hOpSpec : ∀ op, record.current_operation = some op →
      o = some { op with status := OperationStatus.Succeeded } := by
    intro op hCur
    rw [hCur] at ho
    exact (Result.ok_injective ho).symm
  refine ⟨{ record with
      phase := Phase.Paused,
      current_vm := none,
      durable_snapshot := some source,
      restore_from := none,
      net_slot := none,
      desired := Authority.Paused sandbox source,
      effective := Authority.Paused sandbox source,
      current_operation := o }, ?_, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, hOpSpec⟩
  cases o with
  | none =>
    rw [← Result.ok_injective hPub6]
    exact hsSandboxes
  | some op =>
    have hUpd := update_operation_result_preserves _ next _ _ _ hPub6
    rw [hUpd.1]
    exact hsSandboxes

private theorem publish_failure_spec
    (world next : World) (sandbox : SandboxId) (record : SandboxRecord)
    (failure : FailureKind) (op : Operation)
    (hCur : record.current_operation = some op)
    (hPub : publish_failure world sandbox record failure = ok next) :
    ∃ updated : SandboxRecord,
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok next.sandboxes ∧
      updated.phase = Phase.Destroyed ∧
      updated.terminal = true ∧
      updated.current_vm = none ∧
      updated.net_slot = none ∧
      updated.desired = Authority.Closed ∧
      updated.effective = Authority.Closed ∧
      updated.current_operation = some { op with status := OperationStatus.Failed failure } := by
  unfold publish_failure at hPub
  rcases bind_eq_ok hPub with ⟨w1, hw1, hPub1⟩
  rcases bind_eq_ok hPub1 with ⟨r1, hr1, hPub2⟩
  rw [sandbox_record_clone_eq] at hr1
  have hr1Eq : r1 = record := (Result.ok_injective hr1).symm
  rcases bind_eq_ok hPub2 with ⟨o, ho, hPub3⟩
  rw [hr1Eq, hCur] at ho
  have hoEq : o = some { op with status := OperationStatus.Failed failure } :=
    (Result.ok_injective ho).symm
  rcases bind_eq_ok hPub3 with ⟨sr, hsr, hPub4⟩
  rw [sandbox_record_clone_eq] at hsr
  have hsrEq : sr = {
      r1 with
      phase := Phase.Destroyed,
      terminal := true,
      current_vm := none,
      net_slot := none,
      desired := Authority.Closed,
      effective := Authority.Closed,
      current_operation := o } := (Result.ok_injective hsr).symm
  rcases bind_eq_ok hPub4 with ⟨sSandboxes, hsSandboxes, hPub5⟩
  have hW1Sb := (world_clone_sandboxes_and_slots world w1 hw1).1
  rw [hW1Sb] at hsSandboxes
  subst r1 o sr
  have hUpd := update_operation_result_preserves _ next _ _ _ hPub5
  refine ⟨{ record with
      phase := Phase.Destroyed,
      terminal := true,
      current_vm := none,
      net_slot := none,
      desired := Authority.Closed,
      effective := Authority.Closed,
      current_operation := some { op with status := OperationStatus.Failed failure } }, ?_, rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩
  rw [hUpd.1]
  exact hsSandboxes

/-! ### Proofs of the 14 StateMachine specs -/

@[qedup.proof of := AuthorizedIff]
theorem authorized_iff_ok : AuthorizedIff := by
  intro actor owner
  unfold authorized
  cases actor with
  | Tenant t =>
    simp only [model.Actor.Insts.CoreCmpPartialEqActor.eq,
      ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq,
      model.Actor.read_discriminant, bind_tc_ok, ↓reduceIte]
    by_cases h : t = owner
    · subst h
      simp
    · simp [h]
  | SystemController =>
    simp [model.Actor.Insts.CoreCmpPartialEqActor.eq,
      model.Actor.read_discriminant, bind_tc_ok]

@[qedup.proof of := InferredEffectOriginSpec]
theorem inferred_effect_origin_spec_ok : InferredEffectOriginSpec := by
  constructor
  · intro world command sb ep rec op hSb hEp hGet hOp hOpEp
    unfold inferred_effect_origin
    rw [hSb, bind_tc_ok, hEp, bind_tc_ok]
    dsimp only
    rw [hGet, bind_tc_ok]
    dsimp only
    rw [hOp]
    dsimp only
    rw [hOpEp]
    simp [transition.operation_key, bind_tc_ok]
  · intro world command sb hSb hEp
    unfold inferred_effect_origin
    rw [hSb, bind_tc_ok, hEp, bind_tc_ok]
    dsimp only
    rcases store_get_ok ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
      (fun a b => ⟨decide (a = b), by simp [ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq]⟩)
      world.sandboxes sb with ⟨o, ho⟩
    rw [ho, bind_tc_ok]

@[qedup.proof of := SupersedeReadyCheckIff]
theorem supersede_ready_check_iff_ok : SupersedeReadyCheckIff := by
  intro world sandbox current
  cases current with
  | none =>
    simp [supersede_ready_check]
  | some op =>
    unfold supersede_ready_check
    dsimp only
    cases hs : op.status with
    | Pending =>
      simp only [transition.operation_key, bind_tc_ok]
      rcases store_get_ok model.OperationKey.Insts.CoreCmpPartialEqOperationKey
        operation_key_eq_tot world.operations { sandbox := sandbox, operation := op.id } with ⟨o, ho⟩
      rw [ho]
      cases o with
      | none => simp
      | some ledger =>
        by_cases hOp : ledger.operation = op
        · simp only [(operation_eq_true_iff ledger.operation op).2 hOp, bind_tc_ok,
            ↓reduceIte, core.option.Option.is_none]
          cases hr : ledger.result <;> simp [hOp, hr]
        · simp [operation_eq_false_of_ne ledger.operation op hOp, bind_tc_ok, hOp]
    | OutcomeUnknown =>
      simp only [transition.operation_key, bind_tc_ok]
      rcases store_get_ok model.OperationKey.Insts.CoreCmpPartialEqOperationKey
        operation_key_eq_tot world.operations { sandbox := sandbox, operation := op.id } with ⟨o, ho⟩
      rw [ho]
      cases o with
      | none => simp
      | some ledger =>
        by_cases hOp : ledger.operation = op
        · simp only [(operation_eq_true_iff ledger.operation op).2 hOp, bind_tc_ok,
            ↓reduceIte, core.option.Option.is_none]
          cases hr : ledger.result <;> simp [hOp, hr]
        · simp [operation_eq_false_of_ne ledger.operation op hOp, bind_tc_ok, hOp]
    | Compensating _ => simp
    | Succeeded => simp
    | Failed _ => simp

@[qedup.proof of := BeginPauseTransitionsToPausing]
theorem begin_pause_transitions_to_pausing_ok : BeginPauseTransitionsToPausing := by
  intro world next sandbox record opId vm epoch hBegin
  unfold begin_pause at hBegin
  rcases bind_eq_ok hBegin with ⟨w1, hw1, hBegin1⟩
  rcases bind_eq_ok hBegin1 with ⟨r1, hr1, hBegin2⟩
  rw [sandbox_record_clone_eq] at hr1
  have hr1Eq : r1 = record := (Result.ok_injective hr1).symm
  rcases bind_eq_ok hBegin2 with ⟨sSandboxes, hsSandboxes, hBegin3⟩
  rcases bind_eq_ok hBegin3 with ⟨w2, hw2, hBegin4⟩
  rcases bind_eq_ok hBegin4 with ⟨w3, hw3, hBegin5⟩
  have h1 := (world_clone_sandboxes_and_slots world w1 hw1).1
  have h2 := store_new_operation_sandboxes _ w2 _ _ _ hw2
  have h3 := enqueue_sandboxes w2 w3 _ hw3
  have h4 := enqueue_sandboxes w3 next _ hBegin5
  rw [h1] at hsSandboxes
  subst r1
  refine ⟨{ record with
      phase := Phase.Pausing,
      epoch := epoch,
      desired := Authority.Closed,
      current_operation := some {
        id := opId,
        epoch := epoch,
        kind := OperationKind.Pause,
        status := OperationStatus.Pending
      } }, ?_, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩
  rw [h4, h3, h2]
  exact hsSandboxes

@[qedup.proof of := BeginKillSetsRevokingAndClosesAuthority]
theorem begin_kill_sets_revoking_and_closes_authority_ok :
    BeginKillSetsRevokingAndClosesAuthority := by
  intro world next sandbox record opId epoch hBegin
  unfold begin_kill at hBegin
  rcases bind_eq_ok hBegin with ⟨w1, hw1, hBegin1⟩
  rcases bind_eq_ok hBegin1 with ⟨w2, hw2, hBegin2⟩
  rcases bind_eq_ok hBegin2 with ⟨w3, hw3, hBegin3⟩
  rcases bind_eq_ok hBegin3 with ⟨r1, hr1, hBegin4⟩
  rw [sandbox_record_clone_eq] at hr1
  have hr1Eq : r1 = record := (Result.ok_injective hr1).symm
  rcases bind_eq_ok hBegin4 with ⟨eff, heff, hBegin5⟩
  rcases bind_eq_ok hBegin5 with ⟨sSandboxes, hsSandboxes, hBegin6⟩
  rcases bind_eq_ok hBegin6 with ⟨w4, hw4, hBegin7⟩
  have h1 := (world_clone_sandboxes_and_slots world w1 hw1).1
  have h2 := revoke_capture_eligibility_sandboxes world w1 w2 sandbox hw2
  have h3 := supersede_current_operation_sandboxes w2 w3 sandbox record.current_operation hw3
  have h4 := store_new_operation_sandboxes _ w4 _ _ _ hw4
  have h5 := enqueue_sandboxes w4 next _ hBegin7
  rw [h3, h2, h1] at hsSandboxes
  have hPaused : ∀ s src, record.effective = Authority.Paused s src → eff = Authority.Closed := by
    intro s src hP
    rw [hP] at heff
    simp [Authority.without_resume] at heff
    exact heff.symm
  subst r1
  refine ⟨{ record with
      phase := Phase.Revoking,
      terminal := true,
      epoch := epoch,
      desired := Authority.Closed,
      effective := eff,
      current_operation := some {
        id := opId,
        epoch := epoch,
        kind := OperationKind.Kill,
        status := OperationStatus.Pending
      } }, eff, heff, ?_, rfl, rfl, rfl, rfl, rfl, hPaused, rfl⟩
  rw [h5, h4]
  exact hsSandboxes

@[qedup.proof of := HandleKillRejectsDestroyedOrTerminal]
theorem handle_kill_rejects_destroyed_or_terminal_ok : HandleKillRejectsDestroyedOrTerminal := by
  intro world input record hUp hGet hBad
  unfold handle_kill
  rw [hUp, if_pos rfl, hGet, bind_tc_ok]
  dsimp only
  rcases hBad with hDest | hTerm
  · simp [hDest, (phase_eq_true_iff Phase.Destroyed Phase.Destroyed).mpr rfl, bind_tc_ok]
  · cases hp : record.phase <;>
      simp [Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, hTerm, bind_tc_ok]

private theorem handle_publish_running_ok_postconditions
    (world : World) (sandbox : SandboxId) (decision : PublicationDecision)
    (hOk : handle_publish_running world sandbox = ok (core.result.Result.Ok decision)) :
    ∃ record vmId vm slotId slot op ledger updated activeSlot,
      world.controller_up = true ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
        ok (some record) ∧
      record.phase = Phase.Starting ∧
      record.terminal = false ∧
      record.current_vm = some vmId ∧
      store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vmId = ok (some vm) ∧
      vm.status = VmStatus.Executing ∧
      record.net_slot = some slotId ∧
      store.Store.get NetSlotId.Insts.CoreCmpPartialEqNetSlotId world.net_slots slotId =
        ok (some slot) ∧
      indexed_slots_closed world sandbox = ok true ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.applied_file_policies sandbox =
        ok (some {
          sandbox := sandbox,
          generation := record.generation,
          workspace := record.workspace,
          policy := record.file_policy
        }) ∧
      effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch false) = ok true ∧
      effect.effect_succeeded_check world
        (Command.PrepareVm sandbox record.epoch record.generation vmId slotId record.restore_from) =
        ok true ∧
      effect.effect_succeeded_check world
        (Command.ConfigureNetwork sandbox record.epoch record.generation vmId slotId record.policy) =
        ok true ∧
      effect.effect_succeeded_check world
        (Command.ActivateVm sandbox record.epoch record.generation vmId) = ok true ∧
      effect.effect_succeeded_check world
        (Command.ApplyFilePolicy sandbox record.epoch record.generation record.workspace record.file_policy) =
        ok true ∧
      record.current_operation = some op ∧
      store.Store.get model.OperationKey.Insts.CoreCmpPartialEqOperationKey
        world.operations { sandbox := sandbox, operation := op.id } = ok (some ledger) ∧
      ledger.sandbox = sandbox ∧
      ledger.operation = op ∧
      ledger.result = none ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
        ok (some { epoch := record.epoch, terminal := false }) ∧
      activeSlot = { slot with active := true } ∧
      updated.phase = Phase.Running ∧
      updated.terminal = false ∧
      updated.restore_from = none ∧
      updated.desired = Authority.Running sandbox record.generation slot.vm
        record.workspace record.workspace_access slotId record.policy ∧
      updated.effective = Authority.Running sandbox record.generation slot.vm
        record.workspace record.workspace_access slotId record.policy ∧
      updated.current_operation = some { op with status := OperationStatus.Succeeded } ∧
      decision.event = PublicationEvent.PublishRunning sandbox ∧
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok decision.next.sandboxes ∧
      store.Store.put NetSlotId.Insts.CoreCmpPartialEqNetSlotId world.net_slots slotId activeSlot =
        ok decision.next.net_slots := by
  unfold handle_publish_running at hOk
  by_cases hUp : world.controller_up = true
  · rw [if_pos hUp] at hOk
    rcases bind_eq_ok hOk with ⟨oSb, hoSb, h1⟩
    cases hRec : oSb with
    | none => simp [hRec] at h1
    | some record =>
      rw [hRec] at h1 hoSb
      dsimp only at h1
      rcases bind_eq_ok h1 with ⟨bPhase, hbPhase, h3⟩
      rcases if_err_eq_ok h3 with ⟨hbPhaseF, h4⟩
      rw [hbPhaseF] at hbPhase
      have hPhase : record.phase = Phase.Starting :=
        partial_eq_ne_eq_false Phase.Insts.CoreCmpPartialEqPhase phase_eq_true_iff hbPhase
      rcases if_err_eq_ok h4 with ⟨hTermF, h5⟩
      cases hCurVm : record.current_vm with
      | none => simp [hCurVm] at h5
      | some vmId =>
        rw [hCurVm] at h5
        dsimp only at h5
        rcases bind_eq_ok h5 with ⟨oVm, hoVm, h7⟩
        cases hVmSome : oVm with
        | none => simp [hVmSome] at h7
        | some vm =>
          rw [hVmSome] at h7 hoVm
          dsimp only at h7
          rcases bind_eq_ok h7 with ⟨bVm1, _, h9⟩
          rcases if_err_eq_ok h9 with ⟨_, h10⟩
          rcases bind_eq_ok h10 with ⟨bVm2, _, h11⟩
          rcases if_err_eq_ok h11 with ⟨_, h12⟩
          rcases if_err_eq_ok h12 with ⟨_, h13⟩
          rcases bind_eq_ok h13 with ⟨bVmSt, hbVmSt, h14⟩
          rcases if_err_eq_ok h14 with ⟨hbVmStF, h15⟩
          rw [hbVmStF] at hbVmSt
          have hVmExec : vm.status = VmStatus.Executing :=
            partial_eq_ne_eq_false VmStatus.Insts.CoreCmpPartialEqVmStatus vm_status_eq_true_iff hbVmSt
          cases hCurSlot : record.net_slot with
          | none => simp [hCurSlot] at h15
          | some slotId =>
            rw [hCurSlot] at h15
            dsimp only at h15
            rcases bind_eq_ok h15 with ⟨oSlot, hoSlot, h17⟩
            cases hSlotSome : oSlot with
            | none => simp [hSlotSome] at h17
            | some slot =>
              rw [hSlotSome] at h17 hoSlot
              dsimp only at h17
              rcases bind_eq_ok h17 with ⟨_, _, h19⟩
              rcases if_err_eq_ok h19 with ⟨_, h20⟩
              rcases bind_eq_ok h20 with ⟨_, _, h21⟩
              rcases if_err_eq_ok h21 with ⟨_, h22⟩
              rcases if_err_eq_ok h22 with ⟨_, h23⟩
              rcases bind_eq_ok h23 with ⟨_, _, h24⟩
              rcases if_err_eq_ok h24 with ⟨_, h25⟩
              rcases bind_eq_ok h25 with ⟨_, _, h26⟩
              rcases if_err_eq_ok h26 with ⟨_, h27⟩
              rcases if_not_err_eq_ok h27 with ⟨_, h28⟩
              rcases if_err_eq_ok h28 with ⟨_, h29⟩
              rcases bind_eq_ok h29 with ⟨bSlCl, hbSlCl, h30⟩
              rcases if_not_err_eq_ok h30 with ⟨hbSlClT, h31⟩
              rw [hbSlClT] at hbSlCl
              rcases bind_eq_ok h31 with ⟨oPol, hoPol, h32⟩
              rcases bind_eq_ok h32 with ⟨bPol, hbPol, h32b⟩
              rcases if_err_eq_ok h32b with ⟨hbPolF, h33⟩
              rw [hbPolF] at hbPol
              have hPolEq := partial_eq_ne_eq_false
                (core.option.Option.Insts.CoreCmpPartialEqOption
                  AppliedFilePolicy.Insts.CoreCmpPartialEqAppliedFilePolicy)
                option_applied_file_policy_eq_true_iff hbPol
              rw [hPolEq] at hoPol
              rcases bind_eq_ok h33 with ⟨bF, hbF, h34⟩
              rcases if_not_err_eq_ok h34 with ⟨hbFT, h35⟩
              rw [hbFT] at hbF
              rcases bind_eq_ok h35 with ⟨bPr, hbPr, h36⟩
              rcases if_not_err_eq_ok h36 with ⟨hbPrT, h37⟩
              rw [hbPrT] at hbPr
              rcases bind_eq_ok h37 with ⟨np, hnp, h37b⟩
              rw [network_policy_clone_eq] at hnp
              have hnpEq : np = record.policy := (Result.ok_injective hnp).symm
              subst hnpEq
              rcases bind_eq_ok h37b with ⟨bCf, hbCf, h38⟩
              rcases if_not_err_eq_ok h38 with ⟨hbCfT, h39⟩
              rw [hbCfT] at hbCf
              rcases bind_eq_ok h39 with ⟨bAc, hbAc, h40⟩
              rcases if_not_err_eq_ok h40 with ⟨hbAcT, h41⟩
              rw [hbAcT] at hbAc
              rcases bind_eq_ok h41 with ⟨bAp, hbAp, h42⟩
              rcases if_not_err_eq_ok h42 with ⟨hbApT, h43⟩
              rw [hbApT] at hbAp
              cases hCurOp : record.current_operation with
              | none => simp [hCurOp] at h43
              | some op =>
                rw [hCurOp] at h43
                dsimp only at h43
                rcases bind_eq_ok h43 with ⟨key, hKey, h45⟩
                unfold transition.operation_key at hKey
                have hKeyEq : key = { sandbox := sandbox, operation := op.id } :=
                  (Result.ok_injective hKey).symm
                rcases bind_eq_ok h45 with ⟨oLed, hoLed, h46⟩
                cases hLed : oLed with
                | none => simp [hLed] at h46
                | some ledger =>
                  rw [hLed] at h46 hoLed
                  rw [hKeyEq] at hoLed
                  dsimp only at h46
                  rcases bind_eq_ok h46 with ⟨bLs, hbLs, h48⟩
                  rcases if_err_eq_ok h48 with ⟨hbLsF, h49⟩
                  rw [hbLsF] at hbLs
                  have hLedSb : ledger.sandbox = sandbox :=
                    partial_eq_ne_eq_false ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
                      sandbox_id_eq_true_iff hbLs
                  rcases bind_eq_ok h49 with ⟨bLo, hbLo, h50⟩
                  rcases if_err_eq_ok h50 with ⟨hbLoF, h51⟩
                  rw [hbLoF] at hbLo
                  have hLedOp : ledger.operation = op :=
                    partial_eq_ne_eq_false Operation.Insts.CoreCmpPartialEqOperation
                      operation_eq_true_iff hbLo
                  rcases if_err_eq_ok h51 with ⟨hResF, h52⟩
                  have hLedRes : ledger.result = none := by
                    cases hr : ledger.result <;> simp [hr, core.option.Option.is_some] at hResF ⊢
                  rcases bind_eq_ok h52 with ⟨oFence, hoFence, h53⟩
                  rcases bind_eq_ok h53 with ⟨bFence, hbFence, h54⟩
                  rcases if_err_eq_ok h54 with ⟨hbFenceF, h55⟩
                  rw [hbFenceF] at hbFence
                  have hFenceEq := partial_eq_ne_eq_false
                    (core.option.Option.Insts.CoreCmpPartialEqOption
                      (core.cmp.PartialEqShared WorkerFence.Insts.CoreCmpPartialEqWorkerFence))
                    option_worker_fence_eq_true_iff hbFence
                  rw [hFenceEq] at hoFence
                  rcases bind_eq_ok h55 with ⟨wNext, hwNext, h56⟩
                  have hDecEq := core.result.Result.Ok.inj (Result.ok_injective h56)
                  cases hDecEq
                  rcases publish_running_spec world wNext sandbox record slotId slot hwNext with
                    ⟨updated, activeSlot, hAct, hUpdPh, hUpdTerm, hUpdRf, hUpdDes, hUpdEff, hUpdOp, hPutSb, hPutSl⟩
                  exact ⟨record, vmId, vm, slotId, slot, op, ledger, updated, activeSlot,
                    hUp, hoSb, hPhase, hTermF, hCurVm, hoVm, hVmExec, hCurSlot, hoSlot,
                    hbSlCl, hoPol, hbF, hbPr, hbCf, hbAc, hbAp, hCurOp, hoLed, hLedSb, hLedOp,
                    hLedRes, hoFence, hAct, hUpdPh, hUpdTerm, hUpdRf, hUpdDes, hUpdEff,
                    hUpdOp op hCurOp, rfl, hPutSb, hPutSl⟩
  · simp [hUp] at hOk

@[qedup.proof of := HandlePublishRunningContract]
theorem handle_publish_running_contract_ok : HandlePublishRunningContract := by
  refine ⟨⟨?_, ?_⟩, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro world sandbox hDown
    simp [handle_publish_running, hDown]
  · exact handle_publish_running_ok_postconditions
  · intro world sandbox hUp hNone
    unfold handle_publish_running
    rw [hUp, if_pos rfl, hNone, bind_tc_ok]
  · intro world sandbox record hUp hGet hPhase
    unfold handle_publish_running
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [partial_eq_ne_of_ne Phase.Insts.CoreCmpPartialEqPhase phase_eq_false_of_ne hPhase,
      bind_tc_ok]
    simp
  · intro world sandbox record hUp hGet hPhase hTerm
    unfold handle_publish_running
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Starting, bind_tc_ok]
    simp [hTerm]
  · intro world sandbox record hUp hGet hPhase hTerm hNoVm
    unfold handle_publish_running
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Starting, bind_tc_ok]
    simp [hTerm, hNoVm]
  · intro world sandbox record vmId hUp hGet hPhase hTerm hCurVm hNoVm
    unfold handle_publish_running
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Starting, bind_tc_ok]
    simp [hTerm, hCurVm, hNoVm, bind_tc_ok]
  · intro world sandbox record vmId vm hUp hGet hPhase hTerm hCurVm hVm hOwn hSb hGen hStatus
    unfold handle_publish_running
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Starting, bind_tc_ok]
    simp only [hTerm, Bool.false_eq_true, ↓reduceIte, hCurVm, hVm, bind_tc_ok]
    rw [hOwn, partial_eq_ne_of_eq ids.TenantId.Insts.CoreCmpPartialEqTenantId
      (fun a => by simp [ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq]) record.owner,
      bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte]
    rw [hSb, partial_eq_ne_of_eq ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
      (fun a => (sandbox_id_eq_true_iff a a).mpr rfl) sandbox, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hGen, bne_self_eq_false]
    rw [partial_eq_ne_of_ne VmStatus.Insts.CoreCmpPartialEqVmStatus
      (fun a b hNe => by
        cases a <;> cases b <;>
          simp [VmStatus.Insts.CoreCmpPartialEqVmStatus.eq, VmStatus.read_discriminant] at hNe ⊢)
      hStatus, bind_tc_ok]
    rfl
  · intro world sandbox record vmId vm hUp hGet hPhase hTerm hCurVm hVm hOwn hSb hGen hExec hNoSlot
    unfold handle_publish_running
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Starting, bind_tc_ok]
    simp only [hTerm, Bool.false_eq_true, ↓reduceIte, hCurVm, hVm, bind_tc_ok]
    rw [hOwn, partial_eq_ne_of_eq ids.TenantId.Insts.CoreCmpPartialEqTenantId
      (fun a => by simp [ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq]) record.owner,
      bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte]
    rw [hSb, partial_eq_ne_of_eq ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
      (fun a => (sandbox_id_eq_true_iff a a).mpr rfl) sandbox, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hGen, bne_self_eq_false]
    rw [hExec, partial_eq_ne_of_eq VmStatus.Insts.CoreCmpPartialEqVmStatus
      (fun a => (vm_status_eq_true_iff a a).mpr rfl) VmStatus.Executing, bind_tc_ok]
    simp [hNoSlot]
  · intro world sandbox record vmId vm slotId slot hUp hGet hPhase hTerm hCurVm hVm
      hOwn hSb hGen hExec hCurSlot hSlot hSlOwn hSlSb hSlGen hSlVm hSlPol hConf hAct hUnclosed
    unfold handle_publish_running
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Starting, bind_tc_ok]
    simp only [hTerm, Bool.false_eq_true, ↓reduceIte, hCurVm, hVm, bind_tc_ok]
    rw [hOwn, partial_eq_ne_of_eq ids.TenantId.Insts.CoreCmpPartialEqTenantId
      (fun a => by simp [ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq]) record.owner,
      bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte]
    rw [hSb, partial_eq_ne_of_eq ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
      (fun a => (sandbox_id_eq_true_iff a a).mpr rfl) sandbox, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hGen, bne_self_eq_false]
    rw [hExec, partial_eq_ne_of_eq VmStatus.Insts.CoreCmpPartialEqVmStatus
      (fun a => (vm_status_eq_true_iff a a).mpr rfl) VmStatus.Executing, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hCurSlot, hSlot, bind_tc_ok]
    rw [hSlOwn, partial_eq_ne_of_eq ids.TenantId.Insts.CoreCmpPartialEqTenantId
      (fun a => by simp [ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq]) record.owner,
      bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte]
    rw [hSlSb, partial_eq_ne_of_eq ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
      (fun a => (sandbox_id_eq_true_iff a a).mpr rfl) sandbox, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hSlGen, bne_self_eq_false]
    rw [hSlVm, partial_eq_ne_of_eq ids.VmId.Insts.CoreCmpPartialEqVmId
      (fun a => by simp [ids.VmId.Insts.CoreCmpPartialEqVmId.eq]) vmId, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte]
    rw [hSlPol, partial_eq_ne_of_eq NetworkPolicy.Insts.CoreCmpPartialEqNetworkPolicy
      network_policy_eq_refl record.policy, bind_tc_ok]
    simp [hConf, hAct, hUnclosed, bind_tc_ok]
  · intro world sandbox decision hOk
    unfold handle_publish_running at hOk
    by_cases hUp : world.controller_up = true
    · rw [if_pos hUp] at hOk
      rcases bind_eq_ok hOk with ⟨oSb, hoSb, h1⟩
      cases hRec : oSb with
      | none => simp [hRec] at h1
      | some record =>
        rw [hRec] at h1 hoSb
        dsimp only at h1
        rcases bind_eq_ok h1 with ⟨bPhase, hbPhase, h3⟩
        rcases if_err_eq_ok h3 with ⟨hbPhaseF, h4⟩
        rw [hbPhaseF] at hbPhase
        have hPhase : record.phase = Phase.Starting :=
          partial_eq_ne_eq_false Phase.Insts.CoreCmpPartialEqPhase phase_eq_true_iff hbPhase
        rcases if_err_eq_ok h4 with ⟨hTermF, h5⟩
        cases hCurVm : record.current_vm with
        | none => simp [hCurVm] at h5
        | some vmId =>
          rw [hCurVm] at h5
          dsimp only at h5
          rcases bind_eq_ok h5 with ⟨oVm, hoVm, h7⟩
          cases hVmSome : oVm with
          | none => simp [hVmSome] at h7
          | some vm =>
            rw [hVmSome] at h7 hoVm
            dsimp only at h7
            rcases bind_eq_ok h7 with ⟨bVm1, _, h9⟩
            rcases if_err_eq_ok h9 with ⟨_, h10⟩
            rcases bind_eq_ok h10 with ⟨bVm2, _, h11⟩
            rcases if_err_eq_ok h11 with ⟨_, h12⟩
            rcases if_err_eq_ok h12 with ⟨_, h13⟩
            rcases bind_eq_ok h13 with ⟨bVmSt, hbVmSt, h14⟩
            rcases if_err_eq_ok h14 with ⟨hbVmStF, h15⟩
            rw [hbVmStF] at hbVmSt
            have hVmExec : vm.status = VmStatus.Executing :=
              partial_eq_ne_eq_false VmStatus.Insts.CoreCmpPartialEqVmStatus vm_status_eq_true_iff hbVmSt
            cases hCurSlot : record.net_slot with
            | none => simp [hCurSlot] at h15
            | some slotId =>
              rw [hCurSlot] at h15
              dsimp only at h15
              rcases bind_eq_ok h15 with ⟨oSlot, hoSlot, h17⟩
              cases hSlotSome : oSlot with
              | none => simp [hSlotSome] at h17
              | some slot =>
                rw [hSlotSome] at h17 hoSlot
                dsimp only at h17
                rcases bind_eq_ok h17 with ⟨_, _, h19⟩
                rcases if_err_eq_ok h19 with ⟨_, h20⟩
                rcases bind_eq_ok h20 with ⟨_, _, h21⟩
                rcases if_err_eq_ok h21 with ⟨_, h22⟩
                rcases if_err_eq_ok h22 with ⟨_, h23⟩
                rcases bind_eq_ok h23 with ⟨_, _, h24⟩
                rcases if_err_eq_ok h24 with ⟨_, h25⟩
                rcases bind_eq_ok h25 with ⟨_, _, h26⟩
                rcases if_err_eq_ok h26 with ⟨_, h27⟩
                rcases if_not_err_eq_ok h27 with ⟨hConf, h28⟩
                rcases if_err_eq_ok h28 with ⟨hActiveF, h29⟩
                rcases bind_eq_ok h29 with ⟨_, _, h30⟩
                rcases if_not_err_eq_ok h30 with ⟨_, h31⟩
                rcases bind_eq_ok h31 with ⟨_, _, h32⟩
                rcases bind_eq_ok h32 with ⟨_, _, h32b⟩
                rcases if_err_eq_ok h32b with ⟨_, h33⟩
                rcases bind_eq_ok h33 with ⟨_, _, h34⟩
                rcases if_not_err_eq_ok h34 with ⟨_, h35⟩
                rcases bind_eq_ok h35 with ⟨_, _, h36⟩
                rcases if_not_err_eq_ok h36 with ⟨_, h37⟩
                rcases bind_eq_ok h37 with ⟨_, _, h37b⟩
                rcases bind_eq_ok h37b with ⟨_, _, h38⟩
                rcases if_not_err_eq_ok h38 with ⟨_, h39⟩
                rcases bind_eq_ok h39 with ⟨_, _, h40⟩
                rcases if_not_err_eq_ok h40 with ⟨_, h41⟩
                rcases bind_eq_ok h41 with ⟨_, _, h42⟩
                rcases if_not_err_eq_ok h42 with ⟨_, h43⟩
                cases hCurOp : record.current_operation with
                | none => simp [hCurOp] at h43
                | some op =>
                  rw [hCurOp] at h43
                  dsimp only at h43
                  rcases bind_eq_ok h43 with ⟨_, _, h45⟩
                  rcases bind_eq_ok h45 with ⟨oLed, _, h46⟩
                  cases hLed : oLed with
                  | none => simp [hLed] at h46
                  | some ledger =>
                    rw [hLed] at h46
                    dsimp only at h46
                    rcases bind_eq_ok h46 with ⟨_, _, h48⟩
                    rcases if_err_eq_ok h48 with ⟨_, h49⟩
                    rcases bind_eq_ok h49 with ⟨_, _, h50⟩
                    rcases if_err_eq_ok h50 with ⟨_, h51⟩
                    rcases if_err_eq_ok h51 with ⟨_, h52⟩
                    rcases bind_eq_ok h52 with ⟨_, _, h53⟩
                    rcases bind_eq_ok h53 with ⟨_, _, h54⟩
                    rcases if_err_eq_ok h54 with ⟨_, h55⟩
                    rcases bind_eq_ok h55 with ⟨wNext, hwNext, h56⟩
                    have hDecEq := core.result.Result.Ok.inj (Result.ok_injective h56)
                    cases hDecEq
                    rcases publish_running_spec world wNext sandbox record slotId slot hwNext with
                      ⟨updated, activeSlot, hAct, hUpdPh, hUpdTerm, hUpdRf, hUpdDes, hUpdEff, hUpdOp, hPutSb, hPutSl⟩
                    refine ⟨record, vmId, vm, slotId, slot, updated, activeSlot,
                      hoSb, hPhase, hTermF, hCurVm, hoVm, hVmExec, hCurSlot, hoSlot,
                      hConf, hActiveF, hAct, hUpdPh, hUpdTerm, hUpdRf, hUpdDes, hUpdEff, hUpdOp, rfl, hPutSb, hPutSl⟩
    · simp [hUp] at hOk

private theorem handle_publish_paused_ok_postconditions
    (world : World) (sandbox : SandboxId) (source : RestoreSource)
    (decision : PublicationDecision)
    (hOk : handle_publish_paused world sandbox source = ok (core.result.Result.Ok decision)) :
    ∃ record snap vmId op ledger plan handoff updated,
      world.controller_up = true ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
        ok (some record) ∧
      record.phase = Phase.Pausing ∧
      record.terminal = false ∧
      store.Store.get SnapshotId.Insts.CoreCmpPartialEqSnapshotId world.snapshots source.snapshot =
        ok (some snap) ∧
      snap.stage = SnapshotStage.Durable ∧
      snap.immutable = true ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
        ok (some { epoch := record.epoch, terminal := false }) ∧
      record.current_vm = some vmId ∧
      effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch false) = ok true ∧
      effect.effect_succeeded_check world
        (Command.FreezeVm sandbox record.epoch record.generation vmId) = ok true ∧
      effect.effect_succeeded_check world
        (Command.SealSnapshot sandbox record.epoch record.generation vmId
          record.workspace source.snapshot source.manifest) = ok true ∧
      effect.effect_succeeded_check world
        (Command.CommitSnapshot sandbox record.epoch record.generation
          source.snapshot source.manifest) = ok true ∧
      effect.effect_succeeded_check world
        (Command.StopVm sandbox record.epoch record.generation vmId) = ok true ∧
      indexed_vms_closed world sandbox = ok true ∧
      indexed_slots_closed world sandbox = ok true ∧
      record.current_operation = some op ∧
      store.Store.get model.OperationKey.Insts.CoreCmpPartialEqOperationKey
        world.operations { sandbox := sandbox, operation := op.id } = ok (some ledger) ∧
      ledger.sandbox = sandbox ∧
      ledger.operation = op ∧
      ledger.result = none ∧
      store.Store.get model.OperationKey.Insts.CoreCmpPartialEqOperationKey
        world.operation_plans { sandbox := sandbox, operation := op.id } = ok (some plan) ∧
      plan.target_snapshot = some source ∧
      plan.vm = some vmId ∧
      transition.current_capture world sandbox record = ok (some handoff) ∧
      capture.CaptureHandoff.may_stop_original handoff = ok true ∧
      updated.phase = Phase.Paused ∧
      updated.terminal = false ∧
      updated.current_vm = none ∧
      updated.net_slot = none ∧
      updated.durable_snapshot = some source ∧
      updated.restore_from = none ∧
      updated.desired = Authority.Paused sandbox source ∧
      updated.effective = Authority.Paused sandbox source ∧
      updated.current_operation = some { op with status := OperationStatus.Succeeded } ∧
      decision.event = PublicationEvent.PublishPaused sandbox source.snapshot ∧
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok decision.next.sandboxes := by
  unfold handle_publish_paused at hOk
  by_cases hUp : world.controller_up = true
  · rw [if_pos hUp] at hOk
    rcases bind_eq_ok hOk with ⟨oSb, hoSb, h1⟩
    cases hRec : oSb with
    | none => simp [hRec] at h1
    | some record =>
      rw [hRec] at h1 hoSb
      dsimp only at h1
      rcases bind_eq_ok h1 with ⟨bPhase, hbPhase, h3⟩
      rcases if_err_eq_ok h3 with ⟨hbPhaseF, h4⟩
      rw [hbPhaseF] at hbPhase
      have hPhase : record.phase = Phase.Pausing :=
        partial_eq_ne_eq_false Phase.Insts.CoreCmpPartialEqPhase phase_eq_true_iff hbPhase
      rcases if_err_eq_ok h4 with ⟨hTermF, h5⟩
      rcases bind_eq_ok h5 with ⟨oSnap, hoSnap, h6⟩
      cases hSnapSome : oSnap with
      | none => simp [hSnapSome] at h6
      | some snap =>
        rw [hSnapSome] at h6 hoSnap
        dsimp only at h6
        rcases bind_eq_ok h6 with ⟨_, _, h8⟩
        rcases if_err_eq_ok h8 with ⟨_, h9⟩
        rcases bind_eq_ok h9 with ⟨_, _, h10⟩
        rcases if_err_eq_ok h10 with ⟨_, h11⟩
        rcases if_err_eq_ok h11 with ⟨_, h12⟩
        rcases bind_eq_ok h12 with ⟨_, _, h13⟩
        rcases if_err_eq_ok h13 with ⟨_, h14⟩
        rcases bind_eq_ok h14 with ⟨_, _, h15⟩
        rcases if_err_eq_ok h15 with ⟨_, h16⟩
        rcases bind_eq_ok h16 with ⟨bStage, hbStage, h17⟩
        rcases if_err_eq_ok h17 with ⟨hbStageF, h18⟩
        rw [hbStageF] at hbStage
        have hStage : snap.stage = SnapshotStage.Durable :=
          partial_eq_ne_eq_false SnapshotStage.Insts.CoreCmpPartialEqSnapshotStage
            snapshot_stage_eq_true_iff hbStage
        rcases if_not_err_eq_ok h18 with ⟨hImm, h19⟩
        rcases bind_eq_ok h19 with ⟨oFence, hoFence, h20⟩
        rcases bind_eq_ok h20 with ⟨bFence, hbFence, h21⟩
        rcases if_err_eq_ok h21 with ⟨hbFenceF, h22⟩
        rw [hbFenceF] at hbFence
        have hFenceEq := partial_eq_ne_eq_false
          (core.option.Option.Insts.CoreCmpPartialEqOption
            (core.cmp.PartialEqShared WorkerFence.Insts.CoreCmpPartialEqWorkerFence))
          option_worker_fence_eq_true_iff hbFence
        rw [hFenceEq] at hoFence
        cases hCurVm : record.current_vm with
        | none => simp [hCurVm] at h22
        | some vmId =>
          rw [hCurVm] at h22
          dsimp only at h22
          rcases bind_eq_ok h22 with ⟨bF, hbF, h24⟩
          rcases if_not_err_eq_ok h24 with ⟨hbFT, h25⟩
          rw [hbFT] at hbF
          rcases bind_eq_ok h25 with ⟨bFr, hbFr, h26⟩
          rcases if_not_err_eq_ok h26 with ⟨hbFrT, h27⟩
          rw [hbFrT] at hbFr
          rcases bind_eq_ok h27 with ⟨bSe, hbSe, h28⟩
          rcases if_not_err_eq_ok h28 with ⟨hbSeT, h29⟩
          rw [hbSeT] at hbSe
          rcases bind_eq_ok h29 with ⟨bCo, hbCo, h30⟩
          rcases if_not_err_eq_ok h30 with ⟨hbCoT, h31⟩
          rw [hbCoT] at hbCo
          rcases bind_eq_ok h31 with ⟨bSt, hbSt, h32⟩
          rcases if_not_err_eq_ok h32 with ⟨hbStT, h33⟩
          rw [hbStT] at hbSt
          rcases bind_eq_ok h33 with ⟨bVms, hbVms, h34⟩
          rcases if_not_err_eq_ok h34 with ⟨hbVmsT, h35⟩
          rw [hbVmsT] at hbVms
          rcases bind_eq_ok h35 with ⟨bSlots, hbSlots, h36⟩
          rcases if_not_err_eq_ok h36 with ⟨hbSlotsT, h37⟩
          rw [hbSlotsT] at hbSlots
          cases hCurOp : record.current_operation with
          | none => simp [hCurOp] at h37
          | some op =>
            rw [hCurOp] at h37
            dsimp only at h37
            rcases bind_eq_ok h37 with ⟨key, hKey, h39⟩
            unfold transition.operation_key at hKey
            have hKeyEq : key = { sandbox := sandbox, operation := op.id } :=
              (Result.ok_injective hKey).symm
            rcases bind_eq_ok h39 with ⟨oLed, hoLed, h40⟩
            cases hLed : oLed with
            | none => simp [hLed] at h40
            | some ledger =>
              rw [hLed] at h40 hoLed
              rw [hKeyEq] at hoLed
              dsimp only at h40
              rcases bind_eq_ok h40 with ⟨bLs, hbLs, h42⟩
              rcases if_err_eq_ok h42 with ⟨hbLsF, h43⟩
              rw [hbLsF] at hbLs
              have hLedSb : ledger.sandbox = sandbox :=
                partial_eq_ne_eq_false ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
                  sandbox_id_eq_true_iff hbLs
              rcases bind_eq_ok h43 with ⟨bLo, hbLo, h44⟩
              rcases if_err_eq_ok h44 with ⟨hbLoF, h45⟩
              rw [hbLoF] at hbLo
              have hLedOp : ledger.operation = op :=
                partial_eq_ne_eq_false Operation.Insts.CoreCmpPartialEqOperation
                  operation_eq_true_iff hbLo
              rcases if_err_eq_ok h45 with ⟨hResF, h46⟩
              have hLedRes : ledger.result = none := by
                cases hr : ledger.result <;> simp [hr, core.option.Option.is_some] at hResF ⊢
              rcases bind_eq_ok h46 with ⟨oPlan, hoPlan, h47⟩
              cases hPlan : oPlan with
              | none => simp [hPlan] at h47
              | some plan =>
                rw [hPlan] at h47 hoPlan
                rw [hKeyEq] at hoPlan
                dsimp only at h47
                rcases bind_eq_ok h47 with ⟨bTgt, hbTgt, h49⟩
                rcases if_err_eq_ok h49 with ⟨hbTgtF, h50⟩
                rw [hbTgtF] at hbTgt
                have hPlanTgt : plan.target_snapshot = some source :=
                  partial_eq_ne_eq_false
                    (core.option.Option.Insts.CoreCmpPartialEqOption
                      RestoreSource.Insts.CoreCmpPartialEqRestoreSource)
                    option_restore_source_eq_true_iff hbTgt
                rcases bind_eq_ok h50 with ⟨bPvm, hbPvm, h51⟩
                rcases if_err_eq_ok h51 with ⟨hbPvmF, h52⟩
                rw [hbPvmF] at hbPvm
                have hPlanVm : plan.vm = some vmId :=
                  partial_eq_ne_eq_false
                    (core.option.Option.Insts.CoreCmpPartialEqOption
                      ids.VmId.Insts.CoreCmpPartialEqVmId)
                    option_vm_eq_true_iff hbPvm
                rcases bind_eq_ok h52 with ⟨oCap, hoCap, h53⟩
                rcases bind_eq_ok h53 with ⟨bCap, hbCap, h54⟩
                rcases if_not_err_eq_ok h54 with ⟨hbCapT, h55⟩
                rw [hbCapT] at hbCap
                have hCapOk : ∃ handoff,
                    transition.current_capture world sandbox record = ok (some handoff) ∧
                    capture.CaptureHandoff.may_stop_original handoff = ok true := by
                  cases oCap with
                  | none => simp [core.option.Option.is_some_and] at hbCap
                  | some handoff =>
                    simp only [core.option.Option.is_some_and,
                      P.Insts.CoreOpsFunctionFnOnceTupleCaptureHandoffBool.call_once] at hbCap
                    exact ⟨handoff, hoCap, hbCap⟩
                rcases hCapOk with ⟨handoff, hCurCap, hMayStop⟩
                rcases bind_eq_ok h55 with ⟨wNext, hwNext, h56⟩
                have hDecEq := core.result.Result.Ok.inj (Result.ok_injective h56)
                cases hDecEq
                rcases publish_paused_spec world wNext sandbox record source hwNext with
                  ⟨updated, hPutSb, hUpdPh, hUpdTerm', hUpdVm, hUpdSl, hUpdDs, hUpdRf, hUpdDes, hUpdEff, hUpdOp⟩
                have hUpdTerm : updated.terminal = false := hUpdTerm'.trans hTermF
                exact ⟨record, snap, vmId, op, ledger, plan, handoff, updated,
                  hUp, hoSb, hPhase, hTermF, hoSnap, hStage, hImm, hoFence, hCurVm,
                  hbF, hbFr, hbSe, hbCo, hbSt, hbVms, hbSlots, hCurOp, hoLed,
                  hLedSb, hLedOp, hLedRes, hoPlan, hPlanTgt, hPlanVm, hCurCap, hMayStop,
                  hUpdPh, hUpdTerm, hUpdVm, hUpdSl, hUpdDs, hUpdRf, hUpdDes, hUpdEff,
                  hUpdOp op hCurOp, rfl, hPutSb⟩
  · simp [hUp] at hOk

@[qedup.proof of := HandlePublishPausedContract]
theorem handle_publish_paused_contract_ok : HandlePublishPausedContract := by
  refine ⟨⟨?_, ?_⟩, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro world sandbox source hDown
    simp [handle_publish_paused, hDown]
  · exact handle_publish_paused_ok_postconditions
  · intro world sandbox source hUp hNone
    unfold handle_publish_paused
    rw [hUp, if_pos rfl, hNone, bind_tc_ok]
  · intro world sandbox source record hUp hGet hPhase
    unfold handle_publish_paused
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [partial_eq_ne_of_ne Phase.Insts.CoreCmpPartialEqPhase phase_eq_false_of_ne hPhase,
      bind_tc_ok]
    simp
  · intro world sandbox source record hUp hGet hPhase hTerm
    unfold handle_publish_paused
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Pausing, bind_tc_ok]
    simp [hTerm]
  · intro world sandbox source record hUp hGet hPhase hTerm hNoSnap
    unfold handle_publish_paused
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Pausing, bind_tc_ok]
    simp [hTerm, hNoSnap, bind_tc_ok]
  · intro world sandbox source record snap hUp hGet hPhase hTerm hSnap
      hOwn hSb hGen hWs hMan hBad
    unfold handle_publish_paused
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Pausing, bind_tc_ok]
    simp only [hTerm, Bool.false_eq_true, ↓reduceIte, hSnap, bind_tc_ok]
    rw [hOwn, partial_eq_ne_of_eq ids.TenantId.Insts.CoreCmpPartialEqTenantId
      (fun a => by simp [ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq]) record.owner,
      bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte]
    rw [hSb, partial_eq_ne_of_eq ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
      (fun a => (sandbox_id_eq_true_iff a a).mpr rfl) sandbox, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hGen, bne_self_eq_false]
    rw [hWs, partial_eq_ne_of_eq ids.FsId.Insts.CoreCmpPartialEqFsId
      (fun a => by simp [ids.FsId.Insts.CoreCmpPartialEqFsId.eq]) record.workspace,
      bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte]
    rw [hMan, partial_eq_ne_of_eq SnapshotManifestRef.Insts.CoreCmpPartialEqSnapshotManifestRef
      (fun a => by
        simp [SnapshotManifestRef.Insts.CoreCmpPartialEqSnapshotManifestRef.eq,
          ids.ManifestDigest.Insts.CoreCmpPartialEqManifestDigest.eq])
      source.manifest, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte]
    rcases hBad with hSt | hImm
    · rw [partial_eq_ne_of_ne SnapshotStage.Insts.CoreCmpPartialEqSnapshotStage
        (fun a b hNe => by
          cases a <;> cases b <;>
            simp [SnapshotStage.Insts.CoreCmpPartialEqSnapshotStage.eq,
              SnapshotStage.read_discriminant] at hNe ⊢)
        hSt, bind_tc_ok]
      rfl
    · cases snap.stage <;>
        simp [hImm, SnapshotStage.Insts.CoreCmpPartialEqSnapshotStage.eq,
          SnapshotStage.read_discriminant, core.cmp.PartialEq.ne.trait_default,
          core.cmp.PartialEq.ne.default, bind_tc_ok]
  · intro world sandbox source record snap hUp hGet hPhase hTerm hSnap
      hOwn hSb hGen hWs hMan hSt hImm hNoFence
    unfold handle_publish_paused
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Pausing, bind_tc_ok]
    simp only [hTerm, Bool.false_eq_true, ↓reduceIte, hSnap, bind_tc_ok]
    rw [hOwn, partial_eq_ne_of_eq ids.TenantId.Insts.CoreCmpPartialEqTenantId
      (fun a => by simp [ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq]) record.owner,
      bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte]
    rw [hSb, partial_eq_ne_of_eq ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
      (fun a => (sandbox_id_eq_true_iff a a).mpr rfl) sandbox, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hGen, bne_self_eq_false]
    rw [hWs, partial_eq_ne_of_eq ids.FsId.Insts.CoreCmpPartialEqFsId
      (fun a => by simp [ids.FsId.Insts.CoreCmpPartialEqFsId.eq]) record.workspace,
      bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte]
    rw [hMan, partial_eq_ne_of_eq SnapshotManifestRef.Insts.CoreCmpPartialEqSnapshotManifestRef
      (fun a => by
        simp [SnapshotManifestRef.Insts.CoreCmpPartialEqSnapshotManifestRef.eq,
          ids.ManifestDigest.Insts.CoreCmpPartialEqManifestDigest.eq])
      source.manifest, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte]
    rw [hSt, partial_eq_ne_of_eq SnapshotStage.Insts.CoreCmpPartialEqSnapshotStage
      (fun a => (snapshot_stage_eq_true_iff a a).mpr rfl) SnapshotStage.Durable, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hImm, ↓reduceIte]
    rcases store_get_ok ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
      (fun a b => ⟨decide (a = b), by simp [ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq]⟩)
      world.worker_fences sandbox with ⟨oFence, hoFence⟩
    rw [hoFence, bind_tc_ok]
    have hNeFence : oFence ≠ some { epoch := record.epoch, terminal := false } := by
      intro hEq
      exact hNoFence (hoFence.trans (congrArg ok hEq))
    rw [option_worker_fence_ne_of_ne _ _ hNeFence, bind_tc_ok]
    rfl
  · intro world sandbox source record snap hUp hGet hPhase hTerm hSnap
      hOwn hSb hGen hWs hMan hSt hImm hFence hNoVm
    unfold handle_publish_paused
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Pausing, bind_tc_ok]
    simp only [hTerm, Bool.false_eq_true, ↓reduceIte, hSnap, bind_tc_ok]
    rw [hOwn, partial_eq_ne_of_eq ids.TenantId.Insts.CoreCmpPartialEqTenantId
      (fun a => by simp [ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq]) record.owner,
      bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte]
    rw [hSb, partial_eq_ne_of_eq ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
      (fun a => (sandbox_id_eq_true_iff a a).mpr rfl) sandbox, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hGen, bne_self_eq_false]
    rw [hWs, partial_eq_ne_of_eq ids.FsId.Insts.CoreCmpPartialEqFsId
      (fun a => by simp [ids.FsId.Insts.CoreCmpPartialEqFsId.eq]) record.workspace,
      bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte]
    rw [hMan, partial_eq_ne_of_eq SnapshotManifestRef.Insts.CoreCmpPartialEqSnapshotManifestRef
      (fun a => by
        simp [SnapshotManifestRef.Insts.CoreCmpPartialEqSnapshotManifestRef.eq,
          ids.ManifestDigest.Insts.CoreCmpPartialEqManifestDigest.eq])
      source.manifest, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte]
    rw [hSt, partial_eq_ne_of_eq SnapshotStage.Insts.CoreCmpPartialEqSnapshotStage
      (fun a => (snapshot_stage_eq_true_iff a a).mpr rfl) SnapshotStage.Durable, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hImm, ↓reduceIte, hFence, bind_tc_ok]
    rw [option_worker_fence_ne_self, bind_tc_ok]
    simp [hNoVm]
  · intro world sandbox source decision hOk
    unfold handle_publish_paused at hOk
    by_cases hUp : world.controller_up = true
    · rw [if_pos hUp] at hOk
      rcases bind_eq_ok hOk with ⟨oSb, hoSb, h1⟩
      cases hRec : oSb with
      | none => simp [hRec] at h1
      | some record =>
        rw [hRec] at h1 hoSb
        dsimp only at h1
        rcases bind_eq_ok h1 with ⟨bPhase, hbPhase, h3⟩
        rcases if_err_eq_ok h3 with ⟨hbPhaseF, h4⟩
        rw [hbPhaseF] at hbPhase
        have hPhase : record.phase = Phase.Pausing :=
          partial_eq_ne_eq_false Phase.Insts.CoreCmpPartialEqPhase phase_eq_true_iff hbPhase
        rcases if_err_eq_ok h4 with ⟨hTermF, h5⟩
        rcases bind_eq_ok h5 with ⟨oSnap, hoSnap, h6⟩
        cases hSnapSome : oSnap with
        | none => simp [hSnapSome] at h6
        | some snap =>
          rw [hSnapSome] at h6 hoSnap
          dsimp only at h6
          rcases bind_eq_ok h6 with ⟨_, _, h8⟩
          rcases if_err_eq_ok h8 with ⟨_, h9⟩
          rcases bind_eq_ok h9 with ⟨_, _, h10⟩
          rcases if_err_eq_ok h10 with ⟨_, h11⟩
          rcases if_err_eq_ok h11 with ⟨_, h12⟩
          rcases bind_eq_ok h12 with ⟨_, _, h13⟩
          rcases if_err_eq_ok h13 with ⟨_, h14⟩
          rcases bind_eq_ok h14 with ⟨_, _, h15⟩
          rcases if_err_eq_ok h15 with ⟨_, h16⟩
          rcases bind_eq_ok h16 with ⟨bStage, hbStage, h17⟩
          rcases if_err_eq_ok h17 with ⟨hbStageF, h18⟩
          rw [hbStageF] at hbStage
          have hStage : snap.stage = SnapshotStage.Durable :=
            partial_eq_ne_eq_false SnapshotStage.Insts.CoreCmpPartialEqSnapshotStage
              snapshot_stage_eq_true_iff hbStage
          rcases if_not_err_eq_ok h18 with ⟨hImm, h19⟩
          rcases bind_eq_ok h19 with ⟨_, _, h20⟩
          rcases bind_eq_ok h20 with ⟨_, _, h21⟩
          rcases if_err_eq_ok h21 with ⟨_, h22⟩
          cases hCurVm : record.current_vm with
          | none => simp [hCurVm] at h22
          | some vmId =>
            rw [hCurVm] at h22
            dsimp only at h22
            rcases bind_eq_ok h22 with ⟨_, _, h24⟩
            rcases if_not_err_eq_ok h24 with ⟨_, h25⟩
            rcases bind_eq_ok h25 with ⟨_, _, h26⟩
            rcases if_not_err_eq_ok h26 with ⟨_, h27⟩
            rcases bind_eq_ok h27 with ⟨_, _, h28⟩
            rcases if_not_err_eq_ok h28 with ⟨_, h29⟩
            rcases bind_eq_ok h29 with ⟨_, _, h30⟩
            rcases if_not_err_eq_ok h30 with ⟨_, h31⟩
            rcases bind_eq_ok h31 with ⟨_, _, h32⟩
            rcases if_not_err_eq_ok h32 with ⟨_, h33⟩
            rcases bind_eq_ok h33 with ⟨_, _, h34⟩
            rcases if_not_err_eq_ok h34 with ⟨_, h35⟩
            rcases bind_eq_ok h35 with ⟨_, _, h36⟩
            rcases if_not_err_eq_ok h36 with ⟨_, h37⟩
            cases hCurOp : record.current_operation with
            | none => simp [hCurOp] at h37
            | some op =>
              rw [hCurOp] at h37
              dsimp only at h37
              rcases bind_eq_ok h37 with ⟨_, _, h39⟩
              rcases bind_eq_ok h39 with ⟨oLed, _, h40⟩
              cases hLed : oLed with
              | none => simp [hLed] at h40
              | some ledger =>
                rw [hLed] at h40
                dsimp only at h40
                rcases bind_eq_ok h40 with ⟨_, _, h42⟩
                rcases if_err_eq_ok h42 with ⟨_, h43⟩
                rcases bind_eq_ok h43 with ⟨_, _, h44⟩
                rcases if_err_eq_ok h44 with ⟨_, h45⟩
                rcases if_err_eq_ok h45 with ⟨_, h46⟩
                rcases bind_eq_ok h46 with ⟨oPlan, _, h47⟩
                cases hPlan : oPlan with
                | none => simp [hPlan] at h47
                | some plan =>
                  rw [hPlan] at h47
                  dsimp only at h47
                  rcases bind_eq_ok h47 with ⟨_, _, h49⟩
                  rcases if_err_eq_ok h49 with ⟨_, h50⟩
                  rcases bind_eq_ok h50 with ⟨_, _, h51⟩
                  rcases if_err_eq_ok h51 with ⟨_, h52⟩
                  rcases bind_eq_ok h52 with ⟨_, _, h53⟩
                  rcases bind_eq_ok h53 with ⟨_, _, h54⟩
                  rcases if_not_err_eq_ok h54 with ⟨_, h55⟩
                  rcases bind_eq_ok h55 with ⟨wNext, hwNext, h56⟩
                  have hDecEq := core.result.Result.Ok.inj (Result.ok_injective h56)
                  cases hDecEq
                  rcases publish_paused_spec world wNext sandbox record source hwNext with
                    ⟨updated, hPutSb, hUpdPh, _, hUpdVm, hUpdSl, hUpdDs, hUpdRf, hUpdDes, hUpdEff, hUpdOp⟩
                  refine ⟨record, snap, updated,
                    hoSb, hPhase, hTermF, hoSnap, hStage, hImm, hUpdPh, hUpdVm, hUpdSl,
                    hUpdDs, hUpdRf, hUpdDes, hUpdEff, hUpdOp, rfl, hPutSb⟩
    · simp [hUp] at hOk

@[qedup.proof of := PublishDestroyedClosureGuardRejectsUnclosed]
theorem publish_destroyed_closure_guard_rejects_unclosed_ok :
    PublishDestroyedClosureGuardRejectsUnclosed := by
  refine ⟨?_, ?_, ?_, ?_, ?_⟩
  · intro world sandbox record hVms
    unfold publish_destroyed_closure_guard
    simp [hVms, bind_tc_ok]
  · intro world sandbox record hVms hStops
    unfold publish_destroyed_closure_guard
    simp [hVms, hStops, bind_tc_ok]
  · intro world sandbox record hVms hStops hSlots
    unfold publish_destroyed_closure_guard
    simp [hVms, hStops, hSlots, bind_tc_ok]
  · intro world sandbox record hVms hStops hSlots hUnres
    unfold publish_destroyed_closure_guard
    simp [hVms, hStops, hSlots, hUnres, bind_tc_ok]
  · intro world sandbox record hOk
    unfold publish_destroyed_closure_guard at hOk
    rcases bind_eq_ok hOk with ⟨bVms, hbVms, h1⟩
    rcases if_not_err_eq_ok h1 with ⟨hbVmsT, h2⟩
    rw [hbVmsT] at hbVms
    rcases bind_eq_ok h2 with ⟨bStops, hbStops, h3⟩
    rcases if_not_err_eq_ok h3 with ⟨hbStopsT, h4⟩
    rw [hbStopsT] at hbStops
    rcases bind_eq_ok h4 with ⟨bSlots, hbSlots, h5⟩
    rcases if_not_err_eq_ok h5 with ⟨hbSlotsT, h6⟩
    rw [hbSlotsT] at hbSlots
    rcases bind_eq_ok h6 with ⟨bUnres, hbUnres, h7⟩
    rcases if_not_err_eq_ok h7 with ⟨hbUnresT, h7b⟩
    rw [hbUnresT] at hbUnres
    cases hCurOp : record.current_operation with
    | none => simp [hCurOp] at h7b
    | some op =>
      rw [hCurOp] at h7b
      dsimp only at h7b
      rcases bind_eq_ok h7b with ⟨bKill, hbKill, h8⟩
      rcases if_err_eq_ok h8 with ⟨hbKillF, h9⟩
      rw [hbKillF] at hbKill
      have hKill : op.kind = OperationKind.Kill :=
        partial_eq_ne_eq_false OperationKind.Insts.CoreCmpPartialEqOperationKind
          operation_kind_eq_true_iff hbKill
      rcases bind_eq_ok h9 with ⟨bPend, hbPend, h10⟩
      rcases if_not_err_eq_ok h10 with ⟨hbPendT, h11⟩
      rw [hbPendT] at hbPend
      have hPendOrUnk : op.status = OperationStatus.Pending ∨ op.status = OperationStatus.OutcomeUnknown := by
        unfold operation_pending_or_unknown at hbPend
        cases hs : op.status <;> simp [hs] at hbPend
        · exact Or.inl rfl
        · exact Or.inr rfl
      rcases bind_eq_ok h11 with ⟨key, hKey, h12⟩
      unfold transition.operation_key at hKey
      have hKeyEq : key = { sandbox := sandbox, operation := op.id } := (Result.ok_injective hKey).symm
      rcases bind_eq_ok h12 with ⟨oLed, hoLed, h13⟩
      cases hLedSome : oLed with
      | none => simp [hLedSome] at h13
      | some ledger =>
        rw [hLedSome] at h13 hoLed
        dsimp only at h13
        rcases bind_eq_ok h13 with ⟨bSb, hbSb, h15⟩
        rcases if_err_eq_ok h15 with ⟨hbSbF, h16⟩
        rw [hbSbF] at hbSb
        have hLedSb : ledger.sandbox = sandbox :=
          partial_eq_ne_eq_false ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
            sandbox_id_eq_true_iff hbSb
        rcases bind_eq_ok h16 with ⟨bOp, hbOp, h17⟩
        rcases if_err_eq_ok h17 with ⟨hbOpF, h18⟩
        rw [hbOpF] at hbOp
        have hLedOp : ledger.operation = op :=
          partial_eq_ne_eq_false Operation.Insts.CoreCmpPartialEqOperation
            operation_eq_true_iff hbOp
        rcases if_err_eq_ok h18 with ⟨hResF, _⟩
        have hResNone : ledger.result = none := by
          cases hr : ledger.result <;> simp [hr, core.option.Option.is_some] at hResF ⊢
        rw [hKeyEq] at hoLed
        exact ⟨op, ledger, hbVms, hbStops, hbSlots, hbUnres, rfl, hKill, hPendOrUnk,
          hoLed, hLedSb, hLedOp, hResNone⟩

@[qedup.proof of := PublishDestroyedMarksDestroyedTerminalAndClosed]
theorem publish_destroyed_marks_destroyed_terminal_and_closed_ok :
    PublishDestroyedMarksDestroyedTerminalAndClosed := by
  intro world next sandbox record hPub
  unfold publish_destroyed at hPub
  rcases bind_eq_ok hPub with ⟨w1, hw1, hPub1⟩
  rcases bind_eq_ok hPub1 with ⟨r1, hr1, hPub2⟩
  rw [sandbox_record_clone_eq] at hr1
  have hr1Eq : r1 = record := (Result.ok_injective hr1).symm
  rcases bind_eq_ok hPub2 with ⟨o, ho, hPub3⟩
  rcases bind_eq_ok hPub3 with ⟨sr, hsr, hPub4⟩
  rw [sandbox_record_clone_eq] at hsr
  have hsrEq : sr = {
      r1 with
      phase := Phase.Destroyed,
      terminal := true,
      current_vm := none,
      net_slot := none,
      desired := Authority.Closed,
      effective := Authority.Closed,
      current_operation := o } := (Result.ok_injective hsr).symm
  rcases bind_eq_ok hPub4 with ⟨sSandboxes, hsSandboxes, hPub5⟩
  have hW1Sb := (world_clone_sandboxes_and_slots world w1 hw1).1
  rw [hW1Sb] at hsSandboxes
  subst r1 sr
  have hOpSpec : ∀ op, record.current_operation = some op →
      o = some { op with status := OperationStatus.Succeeded } := by
    intro op hCur
    rw [hCur] at ho
    exact (Result.ok_injective ho).symm
  refine ⟨{ record with
      phase := Phase.Destroyed,
      terminal := true,
      current_vm := none,
      net_slot := none,
      desired := Authority.Closed,
      effective := Authority.Closed,
      current_operation := o }, ?_, rfl, rfl, rfl, rfl, rfl, rfl, hOpSpec⟩
  cases o with
  | none =>
    rw [← Result.ok_injective hPub5]
    exact hsSandboxes
  | some op =>
    have hUpd := update_operation_result_preserves _ next _ _ _ hPub5
    rw [hUpd.1]
    exact hsSandboxes

private theorem handle_publish_destroyed_ok_postconditions
    (world : World) (sandbox : SandboxId) (decision : PublicationDecision)
    (hOk : handle_publish_destroyed world sandbox = ok (core.result.Result.Ok decision)) :
    ∃ record op ledger updated,
      world.controller_up = true ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
        ok (some record) ∧
      record.phase = Phase.Revoking ∧
      record.terminal = true ∧
      (maintenance.released_execution.terminal_closed world sandbox = ok true ∨
        (maintenance.released_execution.terminal_closed world sandbox = ok false ∧
          store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
            ok (some { epoch := record.epoch, terminal := true }) ∧
          effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch true) = ok true)) ∧
      indexed_vms_closed world sandbox = ok true ∧
      indexed_stops_succeeded world sandbox = ok true ∧
      indexed_slots_closed world sandbox = ok true ∧
      no_unresolved_effects world sandbox = ok true ∧
      record.current_operation = some op ∧
      op.kind = OperationKind.Kill ∧
      (op.status = OperationStatus.Pending ∨ op.status = OperationStatus.OutcomeUnknown) ∧
      store.Store.get model.OperationKey.Insts.CoreCmpPartialEqOperationKey
        world.operations { sandbox := sandbox, operation := op.id } = ok (some ledger) ∧
      ledger.sandbox = sandbox ∧
      ledger.operation = op ∧
      ledger.result = none ∧
      updated.phase = Phase.Destroyed ∧
      updated.terminal = true ∧
      updated.current_vm = none ∧
      updated.net_slot = none ∧
      updated.desired = Authority.Closed ∧
      updated.effective = Authority.Closed ∧
      updated.current_operation = some { op with status := OperationStatus.Succeeded } ∧
      decision.event = PublicationEvent.PublishDestroyed sandbox ∧
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok decision.next.sandboxes := by
  unfold handle_publish_destroyed at hOk
  by_cases hUp : world.controller_up = true
  · rw [if_pos hUp] at hOk
    rcases bind_eq_ok hOk with ⟨oSb, hoSb, h1⟩
    cases hRec : oSb with
    | none => simp [hRec] at h1
    | some record =>
      rw [hRec] at h1 hoSb
      dsimp only at h1
      rcases bind_eq_ok h1 with ⟨bPhase, hbPhase, h3⟩
      rcases if_err_eq_ok h3 with ⟨hbPhaseF, h4⟩
      rw [hbPhaseF] at hbPhase
      have hPhase : record.phase = Phase.Revoking :=
        partial_eq_ne_eq_false Phase.Insts.CoreCmpPartialEqPhase phase_eq_true_iff hbPhase
      rcases if_not_err_eq_ok h4 with ⟨hTermT, h5⟩
      rcases bind_eq_ok h5 with ⟨bTc, hbTc, h6⟩
      have hGuard :
          (maintenance.released_execution.terminal_closed world sandbox = ok true ∨
            (maintenance.released_execution.terminal_closed world sandbox = ok false ∧
              store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
                ok (some { epoch := record.epoch, terminal := true }) ∧
              effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch true) = ok true)) ∧
          publish_destroyed_closure_guard world sandbox record =
            ok (core.result.Result.Ok PUnit.unit) ∧
          (∃ wNext, publish_destroyed world sandbox record = ok wNext ∧
            decision = { event := PublicationEvent.PublishDestroyed sandbox, next := wNext }) := by
        cases bTc
        · simp only [Bool.false_eq_true, ↓reduceIte] at h6
          rcases bind_eq_ok h6 with ⟨oFence, hoFence, h7⟩
          rcases bind_eq_ok h7 with ⟨bFence, hbFence, h8⟩
          rcases if_err_eq_ok h8 with ⟨hbFenceF, h9⟩
          rw [hbFenceF] at hbFence
          have hFenceEq := partial_eq_ne_eq_false
            (core.option.Option.Insts.CoreCmpPartialEqOption
              (core.cmp.PartialEqShared WorkerFence.Insts.CoreCmpPartialEqWorkerFence))
            option_worker_fence_eq_true_iff hbFence
          rw [hFenceEq] at hoFence
          rcases bind_eq_ok h9 with ⟨bEff, hbEff, h10⟩
          rcases if_not_err_eq_ok h10 with ⟨hbEffT, h11⟩
          rw [hbEffT] at hbEff
          rcases bind_eq_ok h11 with ⟨rG, hrG, h12⟩
          cases rG with
          | Ok u =>
            rcases u with ⟨⟩
            simp only [core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok] at h12
            rcases bind_eq_ok h12 with ⟨wNext, hwNext, h13⟩
            have hDecEq := core.result.Result.Ok.inj (Result.ok_injective h13)
            exact ⟨Or.inr ⟨hbTc, hoFence, hbEff⟩, hrG, wNext, hwNext, hDecEq.symm⟩
          | Err e =>
            simp [core.result.Result.Insts.CoreOpsTry.branch,
              core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
              core.convert.FromSame.from] at h12
        · simp only [↓reduceIte] at h6
          rcases bind_eq_ok h6 with ⟨rG, hrG, h12⟩
          cases rG with
          | Ok u =>
            rcases u with ⟨⟩
            simp only [core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok] at h12
            rcases bind_eq_ok h12 with ⟨wNext, hwNext, h13⟩
            have hDecEq := core.result.Result.Ok.inj (Result.ok_injective h13)
            exact ⟨Or.inl hbTc, hrG, wNext, hwNext, hDecEq.symm⟩
          | Err e =>
            simp [core.result.Result.Insts.CoreOpsTry.branch,
              core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
              core.convert.FromSame.from] at h12
      rcases hGuard with ⟨hFenceGate, hClosure, wNext, hwNext, hDecEq⟩
      rcases publish_destroyed_closure_guard_rejects_unclosed_ok.2.2.2.2 world sandbox record hClosure with
        ⟨op, ledger, hVms, hStops, hSlots, hUnres, hCurOp, hKill, hPend, hLed, hLedSb, hLedOp, hLedRes⟩
      rcases publish_destroyed_marks_destroyed_terminal_and_closed_ok world wNext sandbox record hwNext with
        ⟨updated, hPut, hUpdPh, hUpdTerm, hUpdVm, hUpdSl, hUpdDes, hUpdEff, hUpdOp⟩
      rw [hDecEq]
      exact ⟨record, op, ledger, updated,
        hUp, hoSb, hPhase, hTermT, hFenceGate, hVms, hStops, hSlots, hUnres, hCurOp, hKill, hPend,
        hLed, hLedSb, hLedOp, hLedRes, hUpdPh, hUpdTerm, hUpdVm, hUpdSl, hUpdDes, hUpdEff,
        hUpdOp op hCurOp, rfl, hPut⟩
  · simp [hUp] at hOk

@[qedup.proof of := HandlePublishDestroyedContract]
theorem handle_publish_destroyed_contract_ok : HandlePublishDestroyedContract := by
  refine ⟨⟨?_, ?_⟩, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro world sandbox hDown
    simp [handle_publish_destroyed, hDown]
  · exact handle_publish_destroyed_ok_postconditions
  · intro world sandbox hUp hNone
    unfold handle_publish_destroyed
    rw [hUp, if_pos rfl, hNone, bind_tc_ok]
  · intro world sandbox record hUp hGet hPhase
    unfold handle_publish_destroyed
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [partial_eq_ne_of_ne Phase.Insts.CoreCmpPartialEqPhase phase_eq_false_of_ne hPhase,
      bind_tc_ok]
    simp
  · intro world sandbox record hUp hGet hPhase hTerm
    unfold handle_publish_destroyed
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Revoking, bind_tc_ok]
    simp [hTerm]
  · intro world sandbox record hUp hGet hPhase hTerm hTc hNoFence
    unfold handle_publish_destroyed
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Revoking, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hTerm, hTc, bind_tc_ok]
    rcases store_get_ok ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
      (fun a b => ⟨decide (a = b), by simp [ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq]⟩)
      world.worker_fences sandbox with ⟨oFence, hoFence⟩
    rw [hoFence, bind_tc_ok]
    have hNeFence : oFence ≠ some { epoch := record.epoch, terminal := true } := by
      intro hEq
      exact hNoFence (hoFence.trans (congrArg ok hEq))
    rw [option_worker_fence_ne_of_ne _ _ hNeFence, bind_tc_ok]
    rfl
  · intro world sandbox record hUp hGet hPhase hTerm hFenceGate hVms
    unfold handle_publish_destroyed
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Revoking, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hTerm]
    rcases hFenceGate with hTc | ⟨hTc, hFence, hEff⟩
    · simp [hTc, publish_destroyed_closure_guard, hVms,
        core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
        core.convert.FromSame.from, bind_tc_ok]
    · simp only [hTc, ↓reduceIte, hFence, bind_tc_ok, option_worker_fence_ne_self,
        Bool.false_eq_true, hEff]
      simp [publish_destroyed_closure_guard, hVms,
        core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
        core.convert.FromSame.from, bind_tc_ok]
  · intro world sandbox record hUp hGet hPhase hTerm hFenceGate hVms hStops
    unfold handle_publish_destroyed
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Revoking, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hTerm]
    rcases hFenceGate with hTc | ⟨hTc, hFence, hEff⟩
    · simp [hTc, publish_destroyed_closure_guard, hVms, hStops,
        core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
        core.convert.FromSame.from, bind_tc_ok]
    · simp only [hTc, ↓reduceIte, hFence, bind_tc_ok, option_worker_fence_ne_self,
        Bool.false_eq_true, hEff]
      simp [publish_destroyed_closure_guard, hVms, hStops,
        core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
        core.convert.FromSame.from, bind_tc_ok]
  · intro world sandbox record hUp hGet hPhase hTerm hFenceGate hVms hStops hSlots
    unfold handle_publish_destroyed
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Revoking, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hTerm]
    rcases hFenceGate with hTc | ⟨hTc, hFence, hEff⟩
    · simp [hTc, publish_destroyed_closure_guard, hVms, hStops, hSlots,
        core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
        core.convert.FromSame.from, bind_tc_ok]
    · simp only [hTc, ↓reduceIte, hFence, bind_tc_ok, option_worker_fence_ne_self,
        Bool.false_eq_true, hEff]
      simp [publish_destroyed_closure_guard, hVms, hStops, hSlots,
        core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
        core.convert.FromSame.from, bind_tc_ok]
  · intro world sandbox record hUp hGet hPhase hTerm hFenceGate hVms hStops hSlots hUnres
    unfold handle_publish_destroyed
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Revoking, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hTerm]
    rcases hFenceGate with hTc | ⟨hTc, hFence, hEff⟩
    · simp [hTc, publish_destroyed_closure_guard, hVms, hStops, hSlots, hUnres,
        core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
        core.convert.FromSame.from, bind_tc_ok]
    · simp only [hTc, ↓reduceIte, hFence, bind_tc_ok, option_worker_fence_ne_self,
        Bool.false_eq_true, hEff]
      simp [publish_destroyed_closure_guard, hVms, hStops, hSlots, hUnres,
        core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
        core.convert.FromSame.from, bind_tc_ok]
  · intro world sandbox decision hOk
    unfold handle_publish_destroyed at hOk
    by_cases hUp : world.controller_up = true
    · rw [if_pos hUp] at hOk
      rcases bind_eq_ok hOk with ⟨oSb, hoSb, h1⟩
      cases hRec : oSb with
      | none => simp [hRec] at h1
      | some record =>
        rw [hRec] at h1 hoSb
        dsimp only at h1
        rcases bind_eq_ok h1 with ⟨bPhase, hbPhase, h3⟩
        rcases if_err_eq_ok h3 with ⟨hbPhaseF, h4⟩
        rw [hbPhaseF] at hbPhase
        have hPhase : record.phase = Phase.Revoking :=
          partial_eq_ne_eq_false Phase.Insts.CoreCmpPartialEqPhase phase_eq_true_iff hbPhase
        rcases if_not_err_eq_ok h4 with ⟨hTermT, h5⟩
        rcases bind_eq_ok h5 with ⟨bTc, hbTc, h6⟩
        have hGuard : publish_destroyed_closure_guard world sandbox record =
            ok (core.result.Result.Ok PUnit.unit) ∧
            (∃ wNext, publish_destroyed world sandbox record = ok wNext ∧
              decision = { event := PublicationEvent.PublishDestroyed sandbox, next := wNext }) := by
          cases bTc
          · simp only [Bool.false_eq_true, ↓reduceIte] at h6
            rcases bind_eq_ok h6 with ⟨_, _, h7⟩
            rcases bind_eq_ok h7 with ⟨_, _, h8⟩
            rcases if_err_eq_ok h8 with ⟨_, h9⟩
            rcases bind_eq_ok h9 with ⟨_, _, h10⟩
            rcases if_not_err_eq_ok h10 with ⟨_, h11⟩
            rcases bind_eq_ok h11 with ⟨rG, hrG, h12⟩
            cases rG with
            | Ok u =>
              rcases u with ⟨⟩
              simp only [core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok] at h12
              rcases bind_eq_ok h12 with ⟨wNext, hwNext, h13⟩
              have hDecEq := core.result.Result.Ok.inj (Result.ok_injective h13)
              exact ⟨hrG, wNext, hwNext, hDecEq.symm⟩
            | Err e =>
              simp [core.result.Result.Insts.CoreOpsTry.branch,
                core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
                core.convert.FromSame.from] at h12
          · simp only [↓reduceIte] at h6
            rcases bind_eq_ok h6 with ⟨rG, hrG, h12⟩
            cases rG with
            | Ok u =>
              rcases u with ⟨⟩
              simp only [core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok] at h12
              rcases bind_eq_ok h12 with ⟨wNext, hwNext, h13⟩
              have hDecEq := core.result.Result.Ok.inj (Result.ok_injective h13)
              exact ⟨hrG, wNext, hwNext, hDecEq.symm⟩
            | Err e =>
              simp [core.result.Result.Insts.CoreOpsTry.branch,
                core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
                core.convert.FromSame.from] at h12
        rcases hGuard with ⟨hClosure, wNext, hwNext, hDecEq⟩
        rcases publish_destroyed_closure_guard_rejects_unclosed_ok.2.2.2.2 world sandbox record hClosure with
          ⟨op, ledger, hVms, hStops, hSlots, hUnres, hCurOp, hKill, hPend, hLed, hLedSb, hLedOp, hLedRes⟩
        rcases publish_destroyed_marks_destroyed_terminal_and_closed_ok world wNext sandbox record hwNext with
          ⟨updated, hPut, hUpdPh, hUpdTerm, hUpdVm, hUpdSl, hUpdDes, hUpdEff, hUpdOp⟩
        rw [hDecEq]
        refine ⟨record, op, ledger, updated,
          hoSb, hPhase, hTermT, hVms, hStops, hSlots, hUnres, hCurOp, hKill, hPend,
          hLed, hLedSb, hLedOp, hLedRes, hUpdPh, hUpdTerm, hUpdVm, hUpdSl, hUpdDes, hUpdEff,
          hUpdOp op hCurOp, rfl, hPut⟩
    · simp [hUp] at hOk

private theorem handle_publish_failure_ok_postconditions
    (world : World) (sandbox : SandboxId) (failure : FailureKind)
    (decision : PublicationDecision)
    (hOk : handle_publish_failure world sandbox failure = ok (core.result.Result.Ok decision)) :
    ∃ record op plan ledger updated,
      world.controller_up = true ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
        ok (some record) ∧
      record.phase = Phase.Revoking ∧
      record.terminal = true ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
        ok (some { epoch := record.epoch, terminal := true }) ∧
      effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch true) = ok true ∧
      indexed_vms_closed world sandbox = ok true ∧
      indexed_stops_succeeded world sandbox = ok true ∧
      indexed_slots_closed world sandbox = ok true ∧
      record.current_operation = some op ∧
      op.kind ≠ OperationKind.Kill ∧
      op.status = OperationStatus.Compensating failure ∧
      store.Store.get model.OperationKey.Insts.CoreCmpPartialEqOperationKey
        world.operation_plans { sandbox := sandbox, operation := op.id } = ok (some plan) ∧
      planned_resources_closed world sandbox plan = ok true ∧
      store.Store.get model.OperationKey.Insts.CoreCmpPartialEqOperationKey
        world.operations { sandbox := sandbox, operation := op.id } = ok (some ledger) ∧
      ledger.sandbox = sandbox ∧
      ledger.operation = op ∧
      ledger.result = none ∧
      updated.phase = Phase.Destroyed ∧
      updated.terminal = true ∧
      updated.current_vm = none ∧
      updated.net_slot = none ∧
      updated.desired = Authority.Closed ∧
      updated.effective = Authority.Closed ∧
      updated.current_operation = some { op with status := OperationStatus.Failed failure } ∧
      decision.event = PublicationEvent.PublishFailure sandbox failure ∧
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok decision.next.sandboxes := by
  unfold handle_publish_failure at hOk
  by_cases hUp : world.controller_up = true
  · rw [if_pos hUp] at hOk
    rcases bind_eq_ok hOk with ⟨oSb, hoSb, h1⟩
    cases hRec : oSb with
    | none => simp [hRec] at h1
    | some record =>
      rw [hRec] at h1 hoSb
      dsimp only at h1
      rcases bind_eq_ok h1 with ⟨bPhase, hbPhase, h3⟩
      rcases if_err_eq_ok h3 with ⟨hbPhaseF, h4⟩
      rw [hbPhaseF] at hbPhase
      have hPhase : record.phase = Phase.Revoking :=
        partial_eq_ne_eq_false Phase.Insts.CoreCmpPartialEqPhase phase_eq_true_iff hbPhase
      rcases if_not_err_eq_ok h4 with ⟨hTermT, h5⟩
      rcases bind_eq_ok h5 with ⟨oFence, hoFence, h6⟩
      rcases bind_eq_ok h6 with ⟨bFence, hbFence, h7⟩
      rcases if_err_eq_ok h7 with ⟨hbFenceF, h8⟩
      rw [hbFenceF] at hbFence
      have hFenceEq := partial_eq_ne_eq_false
        (core.option.Option.Insts.CoreCmpPartialEqOption
          (core.cmp.PartialEqShared WorkerFence.Insts.CoreCmpPartialEqWorkerFence))
        option_worker_fence_eq_true_iff hbFence
      rw [hFenceEq] at hoFence
      rcases bind_eq_ok h8 with ⟨bEff, hbEff, h9⟩
      rcases if_not_err_eq_ok h9 with ⟨hbEffT, h10⟩
      rw [hbEffT] at hbEff
      rcases bind_eq_ok h10 with ⟨bVms, hbVms, h11⟩
      rcases if_not_err_eq_ok h11 with ⟨hbVmsT, h12⟩
      rw [hbVmsT] at hbVms
      rcases bind_eq_ok h12 with ⟨bStops, hbStops, h13⟩
      rcases if_not_err_eq_ok h13 with ⟨hbStopsT, h14⟩
      rw [hbStopsT] at hbStops
      rcases bind_eq_ok h14 with ⟨bSlots, hbSlots, h15⟩
      rcases if_not_err_eq_ok h15 with ⟨hbSlotsT, h16⟩
      rw [hbSlotsT] at hbSlots
      cases hCurOp : record.current_operation with
      | none => simp [hCurOp] at h16
      | some op =>
        rw [hCurOp] at h16
        dsimp only at h16
        rcases bind_eq_ok h16 with ⟨bSt, hbSt, h18⟩
        rcases if_err_eq_ok h18 with ⟨hbStF, h19⟩
        rw [hbStF] at hbSt
        have hOpSt : op.status = OperationStatus.Compensating failure :=
          partial_eq_ne_eq_false OperationStatus.Insts.CoreCmpPartialEqOperationStatus
            operation_status_eq_true_iff hbSt
        rcases bind_eq_ok h19 with ⟨bRec, hbRec, h20⟩
        rcases if_not_err_eq_ok h20 with ⟨hbRecT, h21⟩
        rw [hbRecT] at hbRec
        have hNotKill : op.kind ≠ OperationKind.Kill := by
          unfold recoverable_operation_kind at hbRec
          cases hk : op.kind <;> simp [hk] at hbRec ⊢
        rcases bind_eq_ok h21 with ⟨key, hKey, h22⟩
        unfold transition.operation_key at hKey
        have hKeyEq : key = { sandbox := sandbox, operation := op.id } :=
          (Result.ok_injective hKey).symm
        rcases bind_eq_ok h22 with ⟨oPlan, hoPlan, h23⟩
        cases hPlan : oPlan with
        | none => simp [hPlan] at h23
        | some plan =>
          rw [hPlan] at h23 hoPlan
          rw [hKeyEq] at hoPlan
          dsimp only at h23
          rcases bind_eq_ok h23 with ⟨bPl, hbPl, h25⟩
          rcases if_not_err_eq_ok h25 with ⟨hbPlT, h26⟩
          rw [hbPlT] at hbPl
          rcases bind_eq_ok h26 with ⟨oLed, hoLed, h27⟩
          cases hLed : oLed with
          | none => simp [hLed] at h27
          | some ledger =>
            rw [hLed] at h27 hoLed
            rw [hKeyEq] at hoLed
            dsimp only at h27
            rcases bind_eq_ok h27 with ⟨bLs, hbLs, h29⟩
            rcases if_err_eq_ok h29 with ⟨hbLsF, h30⟩
            rw [hbLsF] at hbLs
            have hLedSb : ledger.sandbox = sandbox :=
              partial_eq_ne_eq_false ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
                sandbox_id_eq_true_iff hbLs
            rcases bind_eq_ok h30 with ⟨bLo, hbLo, h31⟩
            rcases if_err_eq_ok h31 with ⟨hbLoF, h32⟩
            rw [hbLoF] at hbLo
            have hLedOp : ledger.operation = op :=
              partial_eq_ne_eq_false Operation.Insts.CoreCmpPartialEqOperation
                operation_eq_true_iff hbLo
            rcases if_err_eq_ok h32 with ⟨hResF, h33⟩
            have hLedRes : ledger.result = none := by
              cases hr : ledger.result <;> simp [hr, core.option.Option.is_some] at hResF ⊢
            rcases bind_eq_ok h33 with ⟨wNext, hwNext, h34⟩
            have hDecEq := core.result.Result.Ok.inj (Result.ok_injective h34)
            cases hDecEq
            rcases publish_failure_spec world wNext sandbox record failure op hCurOp hwNext with
              ⟨updated, hPutSb, hUpdPh, hUpdTerm, hUpdVm, hUpdSl, hUpdDes, hUpdEff, hUpdOp⟩
            exact ⟨record, op, plan, ledger, updated,
              hUp, hoSb, hPhase, hTermT, hoFence, hbEff, hbVms, hbStops, hbSlots,
              hCurOp, hNotKill, hOpSt, hoPlan, hbPl, hoLed, hLedSb, hLedOp, hLedRes,
              hUpdPh, hUpdTerm, hUpdVm, hUpdSl, hUpdDes, hUpdEff, hUpdOp, rfl, hPutSb⟩
  · simp [hUp] at hOk

@[qedup.proof of := HandlePublishFailureContract]
theorem handle_publish_failure_contract_ok : HandlePublishFailureContract := by
  refine ⟨⟨?_, ?_⟩, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro world sandbox failure hDown
    simp [handle_publish_failure, hDown]
  · exact handle_publish_failure_ok_postconditions
  · intro world sandbox failure hUp hNone
    unfold handle_publish_failure
    rw [hUp, if_pos rfl, hNone, bind_tc_ok]
  · intro world sandbox failure record hUp hGet hPhase
    unfold handle_publish_failure
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [partial_eq_ne_of_ne Phase.Insts.CoreCmpPartialEqPhase phase_eq_false_of_ne hPhase,
      bind_tc_ok]
    simp
  · intro world sandbox failure record hUp hGet hPhase hTerm
    unfold handle_publish_failure
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Revoking, bind_tc_ok]
    simp [hTerm]
  · intro world sandbox failure record hUp hGet hPhase hTerm hNoFence
    unfold handle_publish_failure
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Revoking, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hTerm]
    rcases store_get_ok ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
      (fun a b => ⟨decide (a = b), by simp [ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq]⟩)
      world.worker_fences sandbox with ⟨oFence, hoFence⟩
    rw [hoFence, bind_tc_ok]
    have hNeFence : oFence ≠ some { epoch := record.epoch, terminal := true } := by
      intro hEq
      exact hNoFence (hoFence.trans (congrArg ok hEq))
    rw [option_worker_fence_ne_of_ne _ _ hNeFence, bind_tc_ok]
    rfl
  · intro world sandbox failure record hUp hGet hPhase hTerm hFence hEff hVms
    unfold handle_publish_failure
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Revoking, bind_tc_ok]
    simp [Bool.false_eq_true, hTerm, hFence, bind_tc_ok,
      option_worker_fence_ne_self, hEff, hVms]
  · intro world sandbox failure record hUp hGet hPhase hTerm hFence hEff hVms hStops
    unfold handle_publish_failure
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Revoking, bind_tc_ok]
    simp [Bool.false_eq_true, hTerm, hFence, bind_tc_ok,
      option_worker_fence_ne_self, hEff, hVms, hStops]
  · intro world sandbox failure record hUp hGet hPhase hTerm hFence hEff hVms hStops hSlots
    unfold handle_publish_failure
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Revoking, bind_tc_ok]
    simp [Bool.false_eq_true, hTerm, hFence, bind_tc_ok,
      option_worker_fence_ne_self, hEff, hVms, hStops, hSlots]
  · intro world sandbox failure record op hUp hGet hPhase hTerm hFence hEff
      hVms hStops hSlots hCurOp hSt
    unfold handle_publish_failure
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Revoking, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hTerm, hFence, bind_tc_ok,
      option_worker_fence_ne_self, hEff, hVms, hStops, hSlots, hCurOp]
    rw [partial_eq_ne_of_ne OperationStatus.Insts.CoreCmpPartialEqOperationStatus
      operation_status_eq_false_of_ne hSt]
    simp [bind_tc_ok]
  · intro world sandbox failure record op hUp hGet hPhase hTerm hFence hEff
      hVms hStops hSlots hCurOp hSt hKill
    unfold handle_publish_failure
    rw [hUp, if_pos rfl, hGet, bind_tc_ok]
    dsimp only
    rw [hPhase, partial_eq_ne_of_eq Phase.Insts.CoreCmpPartialEqPhase
      (fun a => (phase_eq_true_iff a a).mpr rfl) Phase.Revoking, bind_tc_ok]
    simp only [Bool.false_eq_true, ↓reduceIte, hTerm, hFence, bind_tc_ok,
      option_worker_fence_ne_self, hEff, hVms, hStops, hSlots, hCurOp]
    rw [hSt, partial_eq_ne_of_eq OperationStatus.Insts.CoreCmpPartialEqOperationStatus
      (fun a => (operation_status_eq_true_iff a a).mpr rfl)
      (OperationStatus.Compensating failure), bind_tc_ok]
    simp [hKill, recoverable_operation_kind]
  · intro world sandbox failure decision hOk
    unfold handle_publish_failure at hOk
    by_cases hUp : world.controller_up = true
    · rw [if_pos hUp] at hOk
      rcases bind_eq_ok hOk with ⟨oSb, hoSb, h1⟩
      cases hRec : oSb with
      | none => simp [hRec] at h1
      | some record =>
        rw [hRec] at h1 hoSb
        dsimp only at h1
        rcases bind_eq_ok h1 with ⟨bPhase, hbPhase, h3⟩
        rcases if_err_eq_ok h3 with ⟨hbPhaseF, h4⟩
        rw [hbPhaseF] at hbPhase
        have hPhase : record.phase = Phase.Revoking :=
          partial_eq_ne_eq_false Phase.Insts.CoreCmpPartialEqPhase phase_eq_true_iff hbPhase
        rcases if_not_err_eq_ok h4 with ⟨hTermT, h5⟩
        rcases bind_eq_ok h5 with ⟨_, _, h6⟩
        rcases bind_eq_ok h6 with ⟨_, _, h7⟩
        rcases if_err_eq_ok h7 with ⟨_, h8⟩
        rcases bind_eq_ok h8 with ⟨_, _, h9⟩
        rcases if_not_err_eq_ok h9 with ⟨_, h10⟩
        rcases bind_eq_ok h10 with ⟨_, _, h11⟩
        rcases if_not_err_eq_ok h11 with ⟨_, h12⟩
        rcases bind_eq_ok h12 with ⟨_, _, h13⟩
        rcases if_not_err_eq_ok h13 with ⟨_, h14⟩
        rcases bind_eq_ok h14 with ⟨_, _, h15⟩
        rcases if_not_err_eq_ok h15 with ⟨_, h16⟩
        cases hCurOp : record.current_operation with
        | none => simp [hCurOp] at h16
        | some op =>
          rw [hCurOp] at h16
          dsimp only at h16
          rcases bind_eq_ok h16 with ⟨bSt, hbSt, h18⟩
          rcases if_err_eq_ok h18 with ⟨hbStF, h19⟩
          rw [hbStF] at hbSt
          have hOpSt : op.status = OperationStatus.Compensating failure :=
            partial_eq_ne_eq_false OperationStatus.Insts.CoreCmpPartialEqOperationStatus
              operation_status_eq_true_iff hbSt
          rcases bind_eq_ok h19 with ⟨bRec, hbRec, h20⟩
          rcases if_not_err_eq_ok h20 with ⟨hbRecT, h21⟩
          rw [hbRecT] at hbRec
          have hNotKill : op.kind ≠ OperationKind.Kill := by
            unfold recoverable_operation_kind at hbRec
            cases hk : op.kind <;> simp [hk] at hbRec ⊢
          rcases bind_eq_ok h21 with ⟨_, _, h22⟩
          rcases bind_eq_ok h22 with ⟨oPlan, _, h23⟩
          cases hPlan : oPlan with
          | none => simp [hPlan] at h23
          | some plan =>
            rw [hPlan] at h23
            dsimp only at h23
            rcases bind_eq_ok h23 with ⟨_, _, h25⟩
            rcases if_not_err_eq_ok h25 with ⟨_, h26⟩
            rcases bind_eq_ok h26 with ⟨oLed, _, h27⟩
            cases hLed : oLed with
            | none => simp [hLed] at h27
            | some ledger =>
              rw [hLed] at h27
              dsimp only at h27
              rcases bind_eq_ok h27 with ⟨_, _, h29⟩
              rcases if_err_eq_ok h29 with ⟨_, h30⟩
              rcases bind_eq_ok h30 with ⟨_, _, h31⟩
              rcases if_err_eq_ok h31 with ⟨_, h32⟩
              rcases if_err_eq_ok h32 with ⟨_, h33⟩
              rcases bind_eq_ok h33 with ⟨wNext, hwNext, h34⟩
              have hDecEq := core.result.Result.Ok.inj (Result.ok_injective h34)
              cases hDecEq
              rcases publish_failure_spec world wNext sandbox record failure op hCurOp hwNext with
                ⟨updated, hPutSb, hUpdPh, hUpdTerm, hUpdVm, hUpdSl, hUpdDes, hUpdEff, hUpdOp⟩
              refine ⟨record, op, updated,
                hoSb, hPhase, hTermT, hCurOp, hNotKill, hOpSt,
                hUpdPh, hUpdTerm, hUpdVm, hUpdSl, hUpdDes, hUpdEff, hUpdOp, rfl, hPutSb⟩
    · simp [hUp] at hOk

@[qedup.proof of := NotCurrentVmCheckIff]
theorem not_current_vm_check_iff_ok : NotCurrentVmCheckIff := by
  intro world sandbox vm
  unfold not_current_vm_check
  rcases store_get_ok ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
    (fun a b => ⟨decide (a = b), by simp [ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq]⟩)
    world.sandboxes sandbox with ⟨o, ho⟩
  conv_lhs => rw [ho, bind_tc_ok]
  cases hO : o with
  | none =>
    simp only [true_iff]
    intro rec hRec
    rw [hO] at ho
    rw [ho] at hRec
    cases Result.ok_injective hRec
  | some record =>
    dsimp only
    rw [hO] at ho
    constructor
    · intro hOk rec hRec
      have hEqRec : rec = record := Option.some.inj (Result.ok_injective (hRec.symm.trans ho))
      subst hEqRec
      intro hEq
      have hFalse :
          core.cmp.PartialEq.ne.trait_default
            (core.option.Option.Insts.CoreCmpPartialEqOption ids.VmId.Insts.CoreCmpPartialEqVmId)
            rec.current_vm (some vm) = ok false := by
        rw [hEq]
        exact partial_eq_ne_of_eq _ (fun a => (option_vm_eq_true_iff a a).mpr rfl) (some vm)
      rw [hFalse] at hOk
      cases Result.ok_injective hOk
    · intro hForall
      have hNe := hForall record ho
      exact partial_eq_ne_of_ne _ option_vm_eq_false_of_ne hNe

@[qedup.proof of := NotCurrentSlotCheckIff]
theorem not_current_slot_check_iff_ok : NotCurrentSlotCheckIff := by
  intro world sandbox slot
  unfold not_current_slot_check
  rcases store_get_ok ids.SandboxId.Insts.CoreCmpPartialEqSandboxId
    (fun a b => ⟨decide (a = b), by simp [ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq]⟩)
    world.sandboxes sandbox with ⟨o, ho⟩
  conv_lhs => rw [ho, bind_tc_ok]
  cases hO : o with
  | none =>
    simp only [true_iff]
    intro rec hRec
    rw [hO] at ho
    rw [ho] at hRec
    cases Result.ok_injective hRec
  | some record =>
    dsimp only
    rw [hO] at ho
    constructor
    · intro hOk rec hRec
      have hEqRec : rec = record := Option.some.inj (Result.ok_injective (hRec.symm.trans ho))
      subst hEqRec
      intro hEq
      have hFalse :
          core.cmp.PartialEq.ne.trait_default
            (core.option.Option.Insts.CoreCmpPartialEqOption ids.NetSlotId.Insts.CoreCmpPartialEqNetSlotId)
            rec.net_slot (some slot) = ok false := by
        rw [hEq]
        exact partial_eq_ne_of_eq _ (fun a => (option_slot_eq_true_iff a a).mpr rfl) (some slot)
      rw [hFalse] at hOk
      cases Result.ok_injective hOk
    · intro hForall
      have hNe := hForall record ho
      exact partial_eq_ne_of_ne _ option_slot_eq_false_of_ne hNe

@[qedup.proof of := AbortDispatchCommandAllowedOnlyPermitsAbortCommands]
theorem abort_dispatch_command_allowed_only_permits_abort_commands_ok :
    AbortDispatchCommandAllowedOnlyPermitsAbortCommands := by
  intro command
  cases command <;> simp [abort_dispatch_command_allowed]

end Proofs.Units.ControllerCore.StateMachine
