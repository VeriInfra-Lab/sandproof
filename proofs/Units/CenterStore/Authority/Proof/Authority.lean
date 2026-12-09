import Qedup
import Proofs.Units.CenterStore.Authority.Contract

namespace Proofs.Units.CenterStore.Authority

open Aeneas Aeneas.Std Result
open Extracted.SandproofCenterStore
open Extracted.SandproofCenterStore.authority
open Extracted.SandproofCenterStore.authority.lifecycle

@[qedup.proof of := PermitsAttachIff]
theorem permits_attach_iff_ok : PermitsAttachIff := by
  intro required_block_bytes max_block_bytes deployment_matches
  unfold permits_attach
  by_cases hGt : required_block_bytes > max_block_bytes
  · have hGtVal : required_block_bytes.val > max_block_bytes.val := by scalar_tac
    rw [if_pos hGt]
    constructor
    · intro h
      simp at h
    · intro ⟨hLe, _⟩
      omega
  · have hLeVal : required_block_bytes.val ≤ max_block_bytes.val := by scalar_tac
    rw [if_neg hGt]
    cases deployment_matches <;> simp [hLeVal]

@[qedup.proof of := PermitsCommitGuards]
theorem permits_commit_guards_ok : PermitsCommitGuards := by
  intro required_block_bytes max_block_bytes has_observed
  refine ⟨?_, ?_, ?_⟩
  · intro hGtVal
    unfold permits_commit
    have hGt : required_block_bytes > max_block_bytes := by scalar_tac
    rw [if_pos hGt]
    simp [core.convert.IntoFrom.into,
      AuthorityError.Insts.CoreConvertFromDecisionError.from,
      bind_tc_ok]
  · intro hLeVal hObs
    unfold permits_commit
    have hNotGt : ¬ (required_block_bytes > max_block_bytes) := by scalar_tac
    rw [if_neg hNotGt, hObs]
    simp
  · intro hLeVal hObs
    unfold permits_commit
    have hNotGt : ¬ (required_block_bytes > max_block_bytes) := by scalar_tac
    rw [if_neg hNotGt, hObs]
    simp

@[qedup.proof of := DecideLifecyclePersistenceReplayReaffirms]
theorem decide_lifecycle_persistence_replay_reaffirms_ok :
    DecideLifecyclePersistenceReplayReaffirms := by
  simp [DecideLifecyclePersistenceReplayReaffirms, decide_lifecycle_persistence]

@[qedup.proof of := RecoverLiftsFenceRequiresReaffirm]
theorem recover_lifts_fence_requires_reaffirm_ok :
    RecoverLiftsFenceRequiresReaffirm := by
  intro reconnected read_ok reaffirmed
  cases reconnected <;> cases read_ok <;> cases reaffirmed <;>
    simp [recover_lifts_fence]

end Proofs.Units.CenterStore.Authority
