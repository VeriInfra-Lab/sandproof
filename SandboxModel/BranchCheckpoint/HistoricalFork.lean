/-!
Decision model for the historical checkpoint fork gate. The typed keys, full
plan equality, a valid reserved target list, and the authenticity of durable
host receipt claims are supplied by the surrounding ledgers. This file does
not model the runtime effects, Redis or SQLite transactions, or Rust mapping.
-/
namespace SandboxModel.BranchCheckpoint.HistoricalFork

structure Execution where
  session : Nat
  incarnation : Nat
  deriving DecidableEq

structure Plan where
  key : Nat
  checkpoint : Nat
  manifest : Nat
  captured : Execution
  placed : Execution
  targets : List Nat
  deriving DecidableEq

inductive Phase
  | pending | ready | cleaningUp | terminal
  deriving DecidableEq

inductive Outcome
  | allReady (targets : List Nat)
  | targetFailed (ordinal : Nat)
  | executionExited (source : Nat)
  | batchCleaned

inductive Decision
  | hold | publish | beginCleanup | fence | confirmCleanup
  deriving DecidableEq

/-- This function models the decision once a receipt has been authenticated. -/
def decide (plan : Plan) (phase : Phase) (current : Option Execution)
    (receipt : Option (Plan × Outcome)) : Option Decision :=
  match receipt with
  | none => some .hold
  | some (bound, outcome) =>
    if bound ≠ plan then none else
      match phase, outcome with
      | .pending, .allReady targets =>
        if targets ≠ plan.targets then none
        else if current = some plan.placed then some .publish else some .hold
      | .pending, .targetFailed ordinal =>
        if ordinal < plan.targets.length then some .beginCleanup else none
      | phase, .executionExited source =>
        if phase = .terminal then some .hold
        else if source = 0 then none else some .fence
      | .cleaningUp, .batchCleaned => some .confirmCleanup
      | _, _ => some .hold

theorem publish_iff_complete_current (plan : Plan) (current : Option Execution)
    (bound : Plan) (targets : List Nat) :
    decide plan .pending current (some (bound, .allReady targets)) = some .publish ↔
      bound = plan ∧ targets = plan.targets ∧ current = some plan.placed := by
  by_cases hPlan : bound = plan <;> by_cases hTargets : targets = plan.targets <;>
    by_cases hCurrent : current = some plan.placed <;>
    simp [decide, hPlan, hTargets, hCurrent]

theorem exited_placement_cannot_publish (plan bound : Plan) (phase : Phase)
    (targets : List Nat) :
    decide plan phase none (some (bound, .allReady targets)) ≠ some .publish := by
  cases phase <;> by_cases hPlan : bound = plan <;>
    by_cases hTargets : targets = plan.targets <;> simp [decide, hPlan, hTargets]

theorem captured_source_exit_cannot_fence_other_placement
    (plan bound : Plan) (phase : Phase) (current : Option Execution) (source : Nat)
    (hManaged : plan.captured ≠ plan.placed) (hSource : bound.placed = plan.captured) :
    decide plan phase current (some (bound, .executionExited source)) = none := by
  have hPlan : bound ≠ plan := by
    intro eq
    apply hManaged
    exact hSource.symm.trans (congrArg Plan.placed eq)
  simp [decide, hPlan]

theorem partial_failure_only_begins_cleanup (plan : Plan) (current : Option Execution)
    (ordinal : Nat) (hOrdinal : ordinal < plan.targets.length) :
    decide plan .pending current (some (plan, .targetFailed ordinal)) =
      some .beginCleanup := by
  simp [decide, hOrdinal]

theorem late_ready_cannot_publish_during_cleanup (plan bound : Plan)
    (current : Option Execution) (targets : List Nat) :
    decide plan .cleaningUp current (some (bound, .allReady targets)) ≠ some .publish := by
  by_cases hPlan : bound = plan <;> simp [decide, hPlan]

theorem unknown_receipt_holds (plan : Plan) (phase : Phase) (current : Option Execution) :
    decide plan phase current none = some .hold := rfl

theorem confirm_cleanup_iff_exact_and_started (plan bound : Plan) (phase : Phase)
    (current : Option Execution) :
    decide plan phase current (some (bound, .batchCleaned)) = some .confirmCleanup ↔
      bound = plan ∧ phase = .cleaningUp := by
  cases phase <;> by_cases hPlan : bound = plan <;> simp [decide, hPlan]

inductive Admission
  | conflict
  | replay (original : Plan)
  | reserve (candidate : Plan)
  deriving DecidableEq

/-- A prior record comes from the original operation lookup. The candidate is
    considered only if lookup authoritatively returned absent. -/
def admitOperation (key checkpoint count : Nat) (original : Option Plan) (candidate : Plan) :
    Admission :=
  match original with
  | none => .reserve candidate
  | some plan =>
    if key = plan.key ∧ checkpoint = plan.checkpoint ∧ count = plan.targets.length
    then .replay plan else .conflict

theorem replay_uses_original (original candidate : Plan) :
    admitOperation original.key original.checkpoint original.targets.length (some original) candidate =
      .replay original := by
  simp [admitOperation]

theorem existing_operation_cannot_reserve (key checkpoint count : Nat)
    (original candidate : Plan) :
    admitOperation key checkpoint count (some original) candidate ≠ .reserve candidate := by
  by_cases hRequest : key = original.key ∧ checkpoint = original.checkpoint ∧
      count = original.targets.length <;> simp [admitOperation, hRequest]

end SandboxModel.BranchCheckpoint.HistoricalFork
