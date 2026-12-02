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

/-- The original Save can be observed after parent retirement only when its
durable row retains both the exact parent and the confirmed Destroy. -/
def permitsHistoricalObserve (progress : Progress) (exactParent confirmedDestroy : Bool)
    (initial : Bool) : Bool :=
  (decide (progress = .claimed) || decide (progress = .hostCleanup)) &&
    exactParent && confirmedDestroy && !initial

theorem historical_observe_requires_both_original_facts (progress : Progress)
    (exactParent confirmedDestroy initial : Bool)
    (allowed : permitsHistoricalObserve progress exactParent confirmedDestroy initial = true) :
    (progress = .claimed ∨ progress = .hostCleanup) ∧ exactParent = true ∧
    confirmedDestroy = true ∧ initial = false := by
  simpa [permitsHistoricalObserve, Bool.and_eq_true, Bool.or_eq_true, and_assoc] using allowed

theorem legacy_host_cleanup_cannot_recover_historical_route (confirmedDestroy : Bool) :
    permitsHistoricalObserve .hostCleanup false confirmedDestroy false = false := by
  simp [permitsHistoricalObserve]

theorem retained_observe_route_never_allows_initial_dispatch (progress : Progress)
    (exactParent confirmedDestroy : Bool) :
    permitsHistoricalObserve progress exactParent confirmedDestroy true = false := by
  simp [permitsHistoricalObserve]

theorem historical_observe_can_recover_first_cleanup :
    permitsHistoricalObserve .claimed true true false = true ∧
      terminal .claimed ⟨true, true, true, true, true, true⟩ true = none := by
  decide

#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.target_ended_requires_original_proofs
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.unconfirmed_destroy_retains_original
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.unknown_commit_cannot_publish
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.adoption_cannot_be_reclassified
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.original_cleanup_and_exact_exit_are_reachable
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.historical_observe_requires_both_original_facts
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.legacy_host_cleanup_cannot_recover_historical_route
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.retained_observe_route_never_allows_initial_dispatch
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.historical_observe_can_recover_first_cleanup

end SandboxModel.BranchCheckpoint.SaveExitSettlement
