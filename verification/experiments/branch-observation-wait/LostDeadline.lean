import BranchWaitLostDeadline.Funs
import SandboxModel.ProofAuditCommand

namespace BranchWaitLostDeadline

theorem wrong_deadline_can_grant_late :
    pre_dispatch.decide (Observation := Unit) (Error := Unit) (.Granted ()) true true true =
      .ok (pre_dispatch.Decision.Grant ()) := rfl

theorem wrong_deadline_fails_refusal_contract :
    ¬ (pre_dispatch.decide (Observation := Unit) (Error := Unit) (.Granted ()) true true true =
      .ok pre_dispatch.Decision.RejectLate) := by
  rw [wrong_deadline_can_grant_late]
  intro impossible
  cases Aeneas.Std.Result.ok_injective impossible

end BranchWaitLostDeadline

#audit_controller_proof BranchWaitLostDeadline.wrong_deadline_can_grant_late
#audit_controller_proof BranchWaitLostDeadline.wrong_deadline_fails_refusal_contract
