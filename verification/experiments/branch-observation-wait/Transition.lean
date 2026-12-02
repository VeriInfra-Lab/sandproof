import BranchObservationGuardProof.Guard
import BranchObservationGuardProof.Waiting
import BranchWaitCorrect.Funs

namespace BranchObservationTransition

open BranchWaitCorrect.pre_dispatch
open Aeneas.Std (Result)

variable {G O E : Type}

theorem grant_iff_timely (grant : G) (initial expired same : Bool) :
    BranchWaitCorrect.pre_dispatch.decide (Observation := O) (Error := E)
      (.Granted grant) initial expired same = .ok (.Grant grant) ↔ expired = false := by
  cases expired with
  | false => exact ⟨fun _ => rfl, fun _ => rfl⟩
  | true =>
    constructor
    · intro h
      change Result.ok (Decision.RejectLate : Decision G O E) = .ok (.Grant grant) at h
      cases Result.ok_injective h
    · intro h
      cases h

theorem late_grant_is_refused (grant : G) (initial same : Bool) :
    BranchWaitCorrect.pre_dispatch.decide (Observation := O) (Error := E)
      (.Granted grant) initial true same = .ok .RejectLate := rfl

private theorem observation_decision (original : O) (initial expired same : Bool) :
    BranchWaitCorrect.pre_dispatch.decide (Grant := G) (Error := E)
      (.ObservationPending original) initial expired same =
      if initial = true ∧ expired = false ∧ same = true
      then .ok (.WaitForObservation original) else .ok .RejectObservation := by
  cases initial <;> cases expired <;> cases same <;> rfl

theorem wait_preserves_first_observation (original : O) (initial expired same : Bool) :
    BranchWaitCorrect.pre_dispatch.decide (Grant := G) (Error := E)
      (.ObservationPending original) initial expired same = .ok (.WaitForObservation original) ↔
      initial = true ∧ expired = false ∧ same = true := by
  rw [observation_decision]
  split
  next valid => exact ⟨fun _ => valid, fun _ => rfl⟩
  next invalid =>
    constructor
    · intro h
      cases Result.ok_injective h
    · intro valid
      exact (invalid valid).elim

theorem failure_has_no_eligibility (error : E) (initial expired same : Bool) :
    BranchWaitCorrect.pre_dispatch.decide (Grant := G) (Observation := O)
      (.Application error) initial expired same = .ok (.Application error) ∧
    BranchWaitCorrect.pre_dispatch.decide (Grant := G) (Observation := O) (Error := E)
      .JoinFailed initial expired same = .ok .JoinFailed := ⟨rfl, rfl⟩

/-- The generated decision and original journal metadata check jointly provide
    the premises of the conditional waiting step. The caller supplies the
    original trusted listener check and real clock sample. -/
theorem actual_checks_enable_without_dispatch (grant : G)
    (req center kind parent port initial expired same observed : Bool)
    (exactRoute : BranchObservationGood.route_matches req center kind parent port = .ok true)
    (listener : observed = true)
    (eligible : BranchWaitCorrect.pre_dispatch.decide (Observation := O) (Error := E)
      (.Granted grant) initial expired same = .ok (.Grant grant)) :
    BranchObservationWaiting.Step .waiting .eligible 0 := by
  have route := (BranchObservationGuard.checked_metadata_accepts_iff
    req center kind parent port).mp exactRoute
  have timely := (grant_iff_timely (O := O) (E := E) grant initial expired same).mp eligible
  refine .grant (same := req && center && kind && parent && port) (timely := !expired)
    (observed := observed) ?_
  rcases route with ⟨rfl, rfl, rfl, rfl, rfl⟩
  subst expired
  subst observed
  exact ⟨rfl, rfl, rfl⟩

end BranchObservationTransition
