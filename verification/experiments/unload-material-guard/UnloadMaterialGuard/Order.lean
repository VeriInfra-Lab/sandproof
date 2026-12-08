import UnloadGuardsGood.Funs
import UnloadGuardsWrong.Funs

open Aeneas Aeneas.Std Result

namespace UnloadMaterialGuard

theorem branch_error_is_preserved {E B M : Type}
    (branch : core.ops.function.FnOnce B Unit (core.result.Result Unit E))
    (material : core.ops.function.FnOnce M Unit (core.result.Result Unit E))
    (b : B) (m : M) (error : E)
    (observed : branch.call_once b () = .ok (.Err error)) :
    UnloadGuardsGood.run_guards branch material b m = .ok (.Err error) := by
  simp [UnloadGuardsGood.run_guards, UnloadGuardsGood.unload_guards.branch_then_material,
    observed, core.result.Result.Insts.CoreOpsTry.branch,
    core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual]

theorem branch_success_returns_exact_material_outcome {E B M : Type}
    (branch : core.ops.function.FnOnce B Unit (core.result.Result Unit E))
    (material : core.ops.function.FnOnce M Unit (core.result.Result Unit E))
    (b : B) (m : M)
    (observed : branch.call_once b () = .ok (.Ok ())) :
    UnloadGuardsGood.run_guards branch material b m = material.call_once m () := by
  simp [UnloadGuardsGood.run_guards, UnloadGuardsGood.unload_guards.branch_then_material,
    observed, core.result.Result.Insts.CoreOpsTry.branch]

theorem reordering_breaks_branch_error_precedence :
    ¬ (∀ (branch material : core.ops.function.FnOnce Unit Unit (core.result.Result Unit Nat))
      (error : Nat), branch.call_once () () = .ok (.Err error) →
        UnloadGuardsWrong.run_guards branch material () () = .ok (.Err error)) := by
  intro claims
  let denyBranch : core.ops.function.FnOnce Unit Unit (core.result.Result Unit Nat) :=
    ⟨fun _ _ => .ok (.Err 1)⟩
  let materialSqlError : core.ops.function.FnOnce Unit Unit (core.result.Result Unit Nat) :=
    ⟨fun _ _ => .ok (.Err 2)⟩
  have contradiction := claims denyBranch materialSqlError 1 rfl
  simpa [UnloadGuardsWrong.run_guards, UnloadGuardsWrong.unload_guards.branch_then_material,
    denyBranch, materialSqlError, core.result.Result.Insts.CoreOpsTry.branch,
    core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual] using contradiction

end UnloadMaterialGuard
