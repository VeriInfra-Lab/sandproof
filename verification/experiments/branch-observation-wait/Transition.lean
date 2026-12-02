import BranchObservationGuardProof.Guard
import BranchObservationGuardProof.Waiting
import BranchWaitCorrect.Funs
import BranchWaitLostDeadline.Funs
import BranchWaitReplacedObservation.Funs

namespace BranchObservationTransition

private abbrev Check := BranchWaitCorrect.pre_dispatch.Completion
private abbrev Decision := BranchWaitCorrect.pre_dispatch.Decision
private abbrev decide := BranchWaitCorrect.pre_dispatch.decide

theorem grant_iff_timely (grant : G) (initial expired same : Bool) :
    decide (Observation := O) (Error := E) (.Granted grant) initial expired same =
        .ok (.Grant grant) ↔ expired = false := by
  cases expired <;> simp [BranchWaitCorrect.pre_dispatch.decide]

theorem late_grant_is_refused (grant : G) (initial same : Bool) :
    decide (Observation := O) (Error := E) (.Granted grant) initial true same =
      .ok .RejectLate := rfl

theorem wait_preserves_first_observation (original : O) (initial expired same : Bool) :
    decide (Grant := G) (Error := E) (.ObservationPending original) initial expired same =
        .ok (.WaitForObservation original) ↔
      initial = true ∧ expired = false ∧ same = true := by
  cases initial <;> cases expired <;> cases same <;>
    simp [BranchWaitCorrect.pre_dispatch.decide]

theorem failure_has_no_eligibility (error : E) (initial expired same : Bool) :
    decide (Grant := G) (Observation := O) (.Application error) initial expired same =
        .ok (.Application error) ∧
      decide (Grant := G) (Observation := O) (Error := E) .JoinFailed initial expired same =
        .ok .JoinFailed := ⟨rfl, rfl⟩

/-- The generated decision and original journal metadata check jointly provide
    the premises of the conditional waiting step. The caller supplies the
    original trusted listener check and real clock sample. -/
theorem actual_checks_enable_without_dispatch (grant : G)
    (req center kind parent port initial expired same observed : Bool)
    (exactRoute : BranchObservationGood.route_matches req center kind parent port = .ok true)
    (listener : observed = true)
    (eligible : decide (Observation := O) (Error := E) (.Granted grant) initial expired same =
      .ok (.Grant grant)) :
    BranchObservationWaiting.Step .waiting .eligible 0 := by
  have route := (BranchObservationGuard.checked_metadata_accepts_iff
    req center kind parent port).mp exactRoute
  have timely := (grant_iff_timely grant initial expired same).mp eligible
  exact .grant (same := req && center && kind && parent && port) (timely := !expired)
    (observed := observed) (by simp [route.1, route.2.1, route.2.2.1, route.2.2.2.1,
      route.2.2.2.2, timely, listener])

theorem wrong_deadline_can_grant_late :
    BranchWaitLostDeadline.pre_dispatch.decide (Observation := Unit) (Error := Unit)
      (.Granted ()) true true true =
      .ok (BranchWaitLostDeadline.pre_dispatch.Decision.Grant ()) := rfl

theorem wrong_binding_can_replace_observation :
    BranchWaitReplacedObservation.pre_dispatch.decide (Grant := Unit) (Error := Unit)
      (.ObservationPending ()) true false false =
      .ok (BranchWaitReplacedObservation.pre_dispatch.Decision.WaitForObservation ()) := rfl

end BranchObservationTransition
