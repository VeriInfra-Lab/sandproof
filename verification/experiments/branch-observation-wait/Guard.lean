import BranchObservationGood.Funs
import BranchObservationWrong.Funs

namespace BranchObservationGuard

theorem checked_metadata_exact (req center kind parent port : Bool) :
    BranchObservationGood.route_matches req center kind parent port =
      .ok (req && center && kind && parent && port) := by
  cases req <;> cases center <;> cases kind <;> cases parent <;> cases port <;> rfl

theorem checked_metadata_accepts_iff (req center kind parent port : Bool) :
    BranchObservationGood.route_matches req center kind parent port = .ok true ↔
      req = true ∧ center = true ∧ kind = true ∧ parent = true ∧ port = true := by
  cases req <;> cases center <;> cases kind <;> cases parent <;> cases port <;>
    simp [BranchObservationGood.route_matches,
      BranchObservationGood.observation_guard.metadata_matches]

theorem dropping_parent_comparison_breaks_same_contract :
    ¬ (∀ req center kind parent port : Bool,
      BranchObservationWrong.route_matches req center kind parent port = .ok true ↔
      req = true ∧ center = true ∧ kind = true ∧ parent = true ∧ port = true) := by
  intro h
  have impossible := (h true true true false true).mp rfl
  exact Bool.false_ne_true impossible.2.2.2.1

end BranchObservationGuard
