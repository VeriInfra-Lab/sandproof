import Qedup
import Proofs.Units.CenterStore.Ledger.Contract

namespace Proofs.Units.CenterStore.Ledger

open Aeneas Aeneas.Std Result
open Extracted.SandproofCenterStore
open Extracted.SandproofCenterStore.codec
open Extracted.SandproofCenterStore.store

@[qedup.proof of := BoundedWritePermitsNoOverflow]
theorem bounded_write_permits_no_overflow_ok :
    BoundedWritePermitsNoOverflow := by
  intro current_len incoming_len limit
  unfold bounded_write_permits
  simp only [lift, bind_tc_ok]
  set sub := core.num.Usize.saturating_sub limit current_len
  have hSub : sub.val = limit.val - current_len.val := by
    simp only [sub, core.num.Usize.saturating_sub, UScalar.saturating_sub, UScalar.val]
    have hLimit := limit.hmax
    simp only [Nat.max_eq_right (Nat.zero_le _), BitVec.toNat_ofNat]
    exact Nat.mod_eq_of_lt (by omega)
  constructor
  · intro hLe
    simp only [ok.injEq, decide_eq_true_eq]
    constructor
    · intro hCmp
      have hCmpVal : incoming_len.val ≤ sub.val := by scalar_tac
      omega
    · intro hSum
      have hCmpVal : incoming_len.val ≤ sub.val := by omega
      scalar_tac
  · intro hPos hGt
    simp only [ok.injEq, decide_eq_false_iff_not]
    intro hCmp
    have hCmpVal : incoming_len.val ≤ sub.val := by scalar_tac
    omega

@[qedup.proof of := DecodeFrameBoundsIff]
theorem decode_frame_bounds_iff_ok : DecodeFrameBoundsIff := by
  intro len limit
  unfold decode_frame_bounds_ok
  by_cases hPos : len > 0#usize
  · rw [if_pos hPos]
    have hPosVal : 0 < len.val := by scalar_tac
    simp only [ok.injEq, decide_eq_true_eq]
    constructor
    · intro hLe
      exact ⟨hPosVal, by scalar_tac⟩
    · intro ⟨_, hLe⟩
      scalar_tac
  · rw [if_neg hPos]
    have hZero : len.val = 0 := by scalar_tac
    simp [hZero]

@[qedup.proof of := EncodePreconditionsGuards]
theorem encode_preconditions_guards_ok : EncodePreconditionsGuards := by
  simp [EncodePreconditionsGuards, encode_preconditions]

@[qedup.proof of := PermitsCommitStartBlocksFenced]
theorem permits_commit_start_blocks_fenced_ok :
    PermitsCommitStartBlocksFenced := by
  simp [PermitsCommitStartBlocksFenced, permits_commit_start]

@[qedup.proof of := ClassifyCasResponseSafety]
theorem classify_cas_response_safety_ok : ClassifyCasResponseSafety := by
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro post_health
    rfl
  · rfl
  · rfl
  · intro post_health; rfl
  · intro post_health; rfl
  · intro post_health; rfl
  · intro post_health; rfl
  · intro code post_health h0 h1 h2 h3 h4
    dsimp [classify_cas_response]
    split
    · exact absurd rfl h0
    · exact absurd rfl h1
    · exact absurd rfl h2
    · exact absurd rfl h3
    · exact absurd rfl h4
    · rfl

@[qedup.proof of := NextWriteFenceSafety]
theorem next_write_fence_safety_ok : NextWriteFenceSafety := by
  refine ⟨?_, ?_, ?_⟩
  · intro prev; cases prev <;> rfl
  · intro prev; cases prev <;> rfl
  · intro prev err; cases prev <;> rfl

end Proofs.Units.CenterStore.Ledger
