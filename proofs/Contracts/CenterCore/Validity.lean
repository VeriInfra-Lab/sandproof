import Qedup

/-!
Method-B opaque boundary contracts for `sandproof-center-core`:
- `CenterState::is_valid` (`validation.rs:14-44`)
- `CenterState::allocate_session` (`decision.rs:73-146`)
These allow Wave 3 (`W3-2`, `#1274`) to prove all core center transitions cleanly
before `W3-3` (`#1275`) discharges them to full L3.
-/

namespace Proofs.Contracts.CenterCore

@[qedup.boundary id := "center_state_is_valid", symbol := "sandproof_center_core::validation::CenterState::is_valid", origin := .unmodeled, verified := .rust_test "sandproof-center-core/lib"]
class CenterStateValidityContract (S : Type) (isValid : S → Bool) (inv : S → Prop) : Prop where
  sound : ∀ s, isValid s = true → inv s
  complete : ∀ s, inv s → isValid s = true

@[qedup.boundary id := "center_state_allocate_session", symbol := "sandproof_center_core::decision::CenterState::allocate_session", origin := .unmodeled, verified := .rust_test "sandproof-center-core/lib"]
class CenterStateAllocateSessionContract (S : Type) (allocate : S → Option (S × Nat)) (inv : S → Prop) : Prop where
  preserves_inv : ∀ s s' sid, inv s → allocate s = some (s', sid) → inv s'

end Proofs.Contracts.CenterCore
