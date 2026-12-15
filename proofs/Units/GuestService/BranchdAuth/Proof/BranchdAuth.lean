import Qedup
import Aeneas
import Proofs.Units.GuestService.BranchdAuth.Contract

namespace Proofs.Units.GuestService.BranchdAuth

open Aeneas Aeneas.Std Result
open Extracted.SandproofGuestService
open Extracted.SandproofGuestService.branchd.registry
open Extracted.SandproofGuestService.branchd.http_plane

@[qedup.proof of := DecideHttpAuthInactiveAlways401]
theorem decide_http_auth_inactive_always_401_ok : DecideHttpAuthInactiveAlways401 := by
  intro route hdr_ok init_ok
  unfold decide_http_auth
  simp

@[qedup.proof of := DecideHttpAuthHealthIff]
theorem decide_http_auth_health_iff_ok : DecideHttpAuthHealthIff := by
  intro active hdr_ok init_ok
  unfold decide_http_auth
  cases active <;> simp

@[qedup.proof of := DecideHttpAuthProtectedIff]
theorem decide_http_auth_protected_iff_ok : DecideHttpAuthProtectedIff := by
  intro active hdr_ok init_ok
  unfold decide_http_auth
  cases active <;> cases hdr_ok <;> simp

@[qedup.proof of := DecideHttpAuthInitIff]
theorem decide_http_auth_init_iff_ok : DecideHttpAuthInitIff := by
  intro active hdr_ok init_ok
  unfold decide_http_auth
  cases active <;> cases init_ok <;> simp

@[qedup.proof of := PermitsHeaderAuthIff]
theorem permits_header_auth_iff_ok : PermitsHeaderAuthIff := by
  intro cnt syntax_ok digest_ok
  unfold permits_header_auth
  cases cnt <;> cases syntax_ok <;> cases digest_ok <;> simp

@[qedup.proof of := ValidTokenLenBounds]
theorem valid_token_len_bounds_ok : ValidTokenLenBounds := by
  intro len
  unfold valid_token_len MAX_TOKEN_BYTES
  by_cases h1 : len ≥ 1#usize
  · by_cases h2 : len ≤ 4096#usize
    · simp only [h1, h2, ↓reduceIte, decide_true, true_iff]
      exact ⟨by scalar_tac, by scalar_tac⟩
    · simp only [h1, h2, ↓reduceIte, decide_false, ok.injEq, Bool.false_eq_true, false_iff]
      intro ⟨_, hle⟩
      have : len ≤ 4096#usize := by scalar_tac
      exact h2 this
  · simp only [h1, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff]
    intro ⟨hge, _⟩
    have : len ≥ 1#usize := by scalar_tac
    exact h1 this

@[qedup.proof of := ValidTokenByteBounds]
theorem valid_token_byte_bounds_ok : ValidTokenByteBounds := by
  intro b
  unfold valid_token_byte
  by_cases h1 : b ≥ 33#u8
  · by_cases h2 : b ≤ 126#u8
    · simp only [h1, h2, ↓reduceIte, decide_true, true_iff]
      exact ⟨by scalar_tac, by scalar_tac⟩
    · simp only [h1, h2, ↓reduceIte, decide_false, ok.injEq, Bool.false_eq_true, false_iff]
      intro ⟨_, hle⟩
      have : b ≤ 126#u8 := by scalar_tac
      exact h2 this
  · simp only [h1, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff]
    intro ⟨hge, _⟩
    have : b ≥ 33#u8 := by scalar_tac
    exact h1 this

@[qedup.proof of := ValidBranchIdMetaIff]
theorem valid_branch_id_meta_iff_ok : ValidBranchIdMetaIff := by
  intro len has_bad is_dot
  unfold valid_branch_id_meta
  by_cases h1 : len ≥ 1#usize
  · by_cases h2 : len ≤ 256#usize
    · cases has_bad <;> cases is_dot
      · simp [h1, h2]
        exact ⟨by scalar_tac, by scalar_tac⟩
      · simp [h1, h2]
      · simp [h1, h2]
      · simp [h1, h2]
    · simp only [h1, h2, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff]
      intro ⟨_, hle, _, _⟩
      have : len ≤ 256#usize := by scalar_tac
      exact h2 this
  · simp only [h1, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff]
    intro ⟨hge, _, _, _⟩
    have : len ≥ 1#usize := by scalar_tac
    exact h1 this

@[qedup.proof of := ValidKeeperPidRejectsZero]
theorem valid_keeper_pid_rejects_zero_ok : ValidKeeperPidRejectsZero := by
  intro pid
  unfold valid_keeper_pid MAX_LINUX_PID
  cases pid with
  | none => simp
  | some p =>
    by_cases h0 : p = 0#u32
    · subst h0
      simp only [bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, ok.injEq, false_iff, not_forall,
        exists_prop]
      refine ⟨0#u32, rfl, ?_⟩
      intro ⟨hge, _⟩
      scalar_tac
    · have hne : (p != 0#u32) = true := by simp [h0]
      by_cases hle : p ≤ 2147483647#u32
      · simp only [hne, ↓reduceIte, hle, decide_true, ok.injEq, true_iff]
        intro q hq
        cases hq
        exact ⟨by scalar_tac, by scalar_tac⟩
      · simp only [hne, ↓reduceIte, hle, decide_false, ok.injEq, Bool.false_eq_true, false_iff,
          not_forall, exists_prop]
        refine ⟨p, rfl, ?_⟩
        intro ⟨_, hle'⟩
        have : p ≤ 2147483647#u32 := by scalar_tac
        exact hle this

@[qedup.proof of := PermitsBranchSignalIff]
theorem permits_branch_signal_iff_ok : PermitsBranchSignalIff := by
  intro active in_table
  unfold permits_branch_signal
  cases active <;> cases in_table <;> simp

end Proofs.Units.GuestService.BranchdAuth
