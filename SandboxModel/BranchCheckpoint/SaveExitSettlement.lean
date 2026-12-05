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
  originalExit : Bool
  stagingRetired : Bool

def accepts (progress : Progress) (receipt : ExactEvidence) : Bool :=
  decide (progress = .hostCleanup) && receipt.originalSave && receipt.authenticatedNode &&
    receipt.sourceGeneration && receipt.hostCleanup && receipt.originalExit && receipt.stagingRetired

/-- Unknown publication grants no operation result. The actual Redis write may
have landed, in which case reacquiring a confirmed envelope can expose it. -/
def terminal (progress : Progress) (receipt : ExactEvidence) (confirmed : Bool) : Option Progress :=
  if accepts progress receipt && confirmed then some .endedFailure else none

theorem target_ended_requires_original_proofs (progress : Progress) (receipt : ExactEvidence)
    (confirmed : Bool) (published : terminal progress receipt confirmed = some .endedFailure) :
    progress = .hostCleanup ∧ receipt.originalSave = true ∧ receipt.authenticatedNode = true ∧
    receipt.sourceGeneration = true ∧ receipt.hostCleanup = true ∧
    receipt.originalExit = true ∧ receipt.stagingRetired = true ∧ confirmed = true := by
  simpa [terminal, accepts, Bool.and_eq_true, and_assoc] using published

theorem unconfirmed_exit_retains_original (progress : Progress) (receipt : ExactEvidence)
    (unconfirmed : receipt.originalExit = false) : terminal progress receipt true = none := by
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
durable row retains both the exact parent and the confirmed target exit. -/
def permitsHistoricalObserve (progress : Progress) (exactParent confirmedExit : Bool)
    (initial : Bool) : Bool :=
  (decide (progress = .claimed) || decide (progress = .hostCleanup)) &&
    exactParent && confirmedExit && !initial

theorem historical_observe_requires_both_original_facts (progress : Progress)
    (exactParent confirmedExit initial : Bool)
    (allowed : permitsHistoricalObserve progress exactParent confirmedExit initial = true) :
    (progress = .claimed ∨ progress = .hostCleanup) ∧ exactParent = true ∧
    confirmedExit = true ∧ initial = false := by
  simpa [permitsHistoricalObserve, Bool.and_eq_true, Bool.or_eq_true, and_assoc] using allowed

theorem legacy_host_cleanup_cannot_recover_historical_route (confirmedExit : Bool) :
    permitsHistoricalObserve .hostCleanup false confirmedExit false = false := by
  simp [permitsHistoricalObserve]

theorem retained_observe_route_never_allows_initial_dispatch (progress : Progress)
    (exactParent confirmedExit : Bool) :
    permitsHistoricalObserve progress exactParent confirmedExit true = false := by
  simp [permitsHistoricalObserve]

theorem historical_observe_can_recover_first_cleanup :
    permitsHistoricalObserve .claimed true true false = true ∧
      terminal .claimed ⟨true, true, true, true, true, true⟩ true = none := by
  decide

/-- A whole-VM Destroy names the current carrier. An independently released
branch must additionally identify its own member and original generation. -/
def exactExit (sameCarrier destroy sameMember originalBranchGeneration released : Bool) : Bool :=
  sameCarrier && (destroy || (sameMember && originalBranchGeneration && released))

theorem older_carrier_never_confers_exit (destroy sameMember generation released : Bool) :
    exactExit false destroy sameMember generation released = false := by
  simp [exactExit]

theorem sibling_release_never_confers_exit (sameCarrier generation released : Bool) :
    exactExit sameCarrier false false generation released = false := by
  simp [exactExit]

theorem release_without_logical_generation_cannot_reclassify_restore (sameCarrier sameMember : Bool) :
    exactExit sameCarrier false sameMember false true = false := by
  simp [exactExit]

#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.target_ended_requires_original_proofs
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.unconfirmed_exit_retains_original
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.unknown_commit_cannot_publish
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.adoption_cannot_be_reclassified
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.original_cleanup_and_exact_exit_are_reachable
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.historical_observe_requires_both_original_facts
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.legacy_host_cleanup_cannot_recover_historical_route
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.retained_observe_route_never_allows_initial_dispatch
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.historical_observe_can_recover_first_cleanup
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.older_carrier_never_confers_exit
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.sibling_release_never_confers_exit
#audit_controller_proof SandboxModel.BranchCheckpoint.SaveExitSettlement.release_without_logical_generation_cannot_reclassify_restore

end SandboxModel.BranchCheckpoint.SaveExitSettlement
