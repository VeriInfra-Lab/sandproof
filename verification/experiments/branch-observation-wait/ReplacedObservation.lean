import BranchWaitReplacedObservation.Funs
import SandboxModel.ProofAuditCommand

namespace BranchWaitReplacedObservation

theorem wrong_binding_can_replace_observation :
    pre_dispatch.decide (Grant := Unit) (Error := Unit) (.ObservationPending ()) true false false =
      .ok (pre_dispatch.Decision.WaitForObservation ()) := rfl

theorem wrong_binding_fails_refusal_contract :
    ¬ (pre_dispatch.decide (Grant := Unit) (Error := Unit) (.ObservationPending ()) true false false =
      .ok pre_dispatch.Decision.RejectObservation) := by
  rw [wrong_binding_can_replace_observation]
  intro impossible
  cases Aeneas.Std.Result.ok_injective impossible

end BranchWaitReplacedObservation

#audit_controller_proof BranchWaitReplacedObservation.wrong_binding_can_replace_observation
#audit_controller_proof BranchWaitReplacedObservation.wrong_binding_fails_refusal_contract
