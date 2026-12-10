import Qedup
import Aeneas
import Extracted.SandproofCenterCore.Types
import Extracted.SandproofCenterCore.Funs

namespace Proofs.Units.CenterCore

open Aeneas Aeneas.Std Result
open Extracted.SandproofCenterCore
open Extracted.SandproofCenterCore.lifecycle
open Extracted.SandproofCenterCore.model

/-- A mismatched expected version is always rejected with `DecisionError.Stale`. -/
@[qedup.spec id := "next_lifecycle_version_stale", root := "sandproof_center_core::lifecycle::next_lifecycle_version"]
def NextLifecycleVersionStale : Prop :=
  ∀ (expected current : Std.U64),
    expected ≠ current →
    next_lifecycle_version expected current =
      ok (core.result.Result.Err DecisionError.Stale)

/-- A matching version at `U64.max` is rejected with `DecisionError.Exhausted`. -/
@[qedup.spec id := "next_lifecycle_version_exhausted", root := "sandproof_center_core::lifecycle::next_lifecycle_version"]
def NextLifecycleVersionExhausted : Prop :=
  ∀ (current : Std.U64),
    current.val = Std.U64.max →
    next_lifecycle_version current current =
      ok (core.result.Result.Err DecisionError.Exhausted)

/-- A matching non-maximum version succeeds with exact successor `current + 1`. -/
@[qedup.spec id := "next_lifecycle_version_increments", root := "sandproof_center_core::lifecycle::next_lifecycle_version"]
def NextLifecycleVersionIncrements : Prop :=
  ∀ (current : Std.U64),
    current.val < Std.U64.max →
    ∃ next : Std.U64,
      next_lifecycle_version current current = ok (core.result.Result.Ok next) ∧
      next.val = current.val + 1

end Proofs.Units.CenterCore
