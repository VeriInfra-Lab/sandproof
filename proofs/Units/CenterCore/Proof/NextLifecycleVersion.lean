import Qedup
import Proofs.Units.CenterCore.Contract

namespace Proofs.Units.CenterCore

open Aeneas Aeneas.Std Result
open Extracted.SandproofCenterCore
open Extracted.SandproofCenterCore.lifecycle
open Extracted.SandproofCenterCore.model

@[qedup.proof of := NextLifecycleVersionStale]
theorem next_lifecycle_version_stale_ok : NextLifecycleVersionStale := by
  intro expected current hNe
  simp [next_lifecycle_version, hNe]

@[qedup.proof of := NextLifecycleVersionExhausted]
theorem next_lifecycle_version_exhausted_ok : NextLifecycleVersionExhausted := by
  intro current hMax
  unfold next_lifecycle_version
  simp only [bne_self_eq_false, Bool.false_eq_true, ↓reduceIte]
  have hSpec := U64.checked_add_bv_spec current 1#u64
  cases hAdd : U64.checked_add current 1#u64 with
  | none =>
    simp [lift, core.option.Option.ok_or]
  | some next =>
    rw [hAdd] at hSpec
    have h1 : (1#u64 : U64).val = 1 := rfl
    omega

@[qedup.proof of := NextLifecycleVersionIncrements]
theorem next_lifecycle_version_increments_ok : NextLifecycleVersionIncrements := by
  intro current hLt
  unfold next_lifecycle_version
  simp only [bne_self_eq_false, Bool.false_eq_true, ↓reduceIte]
  have hSpec := U64.checked_add_bv_spec current 1#u64
  cases hAdd : U64.checked_add current 1#u64 with
  | none =>
    rw [hAdd] at hSpec
    have h1 : (1#u64 : U64).val = 1 := rfl
    omega
  | some next =>
    rw [hAdd] at hSpec
    have h1 : (1#u64 : U64).val = 1 := rfl
    refine ⟨next, ?_, ?_⟩
    · simp [lift, core.option.Option.ok_or]
    · omega

end Proofs.Units.CenterCore
