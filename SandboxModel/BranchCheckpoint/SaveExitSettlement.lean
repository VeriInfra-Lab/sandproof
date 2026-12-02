import SandboxModel.ProofAuditCommand

namespace SandboxModel.BranchCheckpoint.SaveExitSettlement

inductive Progress where
  | claimed | hostCleanup | adopted | continuedFailure | endedFailure
  deriving DecidableEq

structure ExactEvidence where
  originalSave : Bool
  authenticatedNode : Bool
  sourceGeneration : Bool
  hostCleanup : Bool
  originalDestroy : Bool
  stagingRetired : Bool

def accepts (progress : Progress) (receipt : ExactEvidence) : Bool :=
  decide (progress = .hostCleanup) && receipt.originalSave && receipt.authenticatedNode &&
    receipt.sourceGeneration && receipt.hostCleanup && receipt.originalDestroy && receipt.stagingRetired

/-- Unknown publication grants no operation result. The actual Redis write may
have landed, in which case reacquiring a confirmed envelope can expose it. -/
def terminal (progress : Progress) (receipt : ExactEvidence) (confirmed : Bool) : Option Progress :=
  if accepts progress receipt && confirmed then some .endedFailure else none

theorem target_ended_requires_original_proofs (progress : Progress) (receipt : ExactEvidence)
    (confirmed : Bool) (published : terminal progress receipt confirmed = some .endedFailure) :
    progress = .hostCleanup ∧ receipt.originalSave = true ∧ receipt.authenticatedNode = true ∧
    receipt.sourceGeneration = true ∧ receipt.hostCleanup = true ∧
    receipt.originalDestroy = true ∧ receipt.stagingRetired = true ∧ confirmed = true := by
  simpa [terminal, accepts, Bool.and_eq_true, and_assoc] using published

theorem unconfirmed_destroy_retains_original (progress : Progress) (receipt : ExactEvidence)
    (unconfirmed : receipt.originalDestroy = false) : terminal progress receipt true = none := by
  simp [terminal, accepts, unconfirmed]

theorem unknown_commit_cannot_publish (progress : Progress) (receipt : ExactEvidence) :
    terminal progress receipt false = none := by
  simp [terminal]

theorem adoption_cannot_be_reclassified (receipt : ExactEvidence) (confirmed : Bool) :
    terminal .adopted receipt confirmed = none := by
  simp [terminal, accepts]

theorem original_cleanup_and_exact_exit_are_reachable :
    terminal .hostCleanup ⟨true, true, true, true, true, true⟩ true = some .endedFailure := by
  rfl

#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.target_ended_requires_original_proofs
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.unconfirmed_destroy_retains_original
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.unknown_commit_cannot_publish
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.adoption_cannot_be_reclassified
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.original_cleanup_and_exact_exit_are_reachable

end SandboxModel.BranchCheckpoint.SaveExitSettlement
