import Qedup
import Aeneas
import Extracted.SandproofCenterStore.Types
import Extracted.SandproofCenterStore.Funs

namespace Proofs.Units.CenterStore.Authority

open Aeneas Aeneas.Std Result
open Extracted.SandproofCenterStore
open Extracted.SandproofCenterStore.authority
open Extracted.SandproofCenterStore.authority.lifecycle

/-- `CenterAuthority::attach` succeeds iff the required block size fits within `max_block_bytes`
and the observed deployment matches the configured deployment. -/
@[qedup.spec id := "permits_attach_iff", root := "sandproof_center_store::authority::permits_attach"]
def PermitsAttachIff : Prop :=
  ∀ (required_block_bytes max_block_bytes : Std.Usize) (deployment_matches : Bool),
    permits_attach required_block_bytes max_block_bytes deployment_matches =
      ok (core.result.Result.Ok ()) ↔
      (required_block_bytes.val ≤ max_block_bytes.val ∧ deployment_matches = true)

/-- `CenterAuthority::commit` rejects oversized blocks with `Decision(Capacity)` and missing
observed views with `RecoveryRequired`. -/
@[qedup.spec id := "permits_commit_guards", root := "sandproof_center_store::authority::permits_commit"]
def PermitsCommitGuards : Prop :=
  ∀ (required_block_bytes max_block_bytes : Std.Usize) (has_observed : Bool),
    (required_block_bytes.val > max_block_bytes.val →
      permits_commit required_block_bytes max_block_bytes has_observed =
        ok (core.result.Result.Err (AuthorityError.Decision sandproof_center_core.model.DecisionError.Capacity))) ∧
    (required_block_bytes.val ≤ max_block_bytes.val → has_observed = false →
      permits_commit required_block_bytes max_block_bytes has_observed =
        ok (core.result.Result.Err AuthorityError.RecoveryRequired)) ∧
    (required_block_bytes.val ≤ max_block_bytes.val → has_observed = true →
      permits_commit required_block_bytes max_block_bytes has_observed =
        ok (core.result.Result.Ok ()))

/-- Replaying an unchanged lifecycle acceptance still requires durable reaffirm (`ReaffirmOnly`)
rather than returning an unconfirmed cached result; state mutations commit (`CommitNew`). -/
@[qedup.spec id := "decide_lifecycle_persistence_replay_reaffirms", root := "sandproof_center_store::authority::lifecycle::decide_lifecycle_persistence"]
def DecideLifecyclePersistenceReplayReaffirms : Prop :=
  decide_lifecycle_persistence false = ok LifecyclePersistAction.ReaffirmOnly ∧
  decide_lifecycle_persistence true = ok LifecyclePersistAction.CommitNew

/-- Recovery lifts the unknown-write fence iff all three steps (`reconnect → read → reaffirm`)
succeeded; reconnecting or reading alone never lifts the fence. -/
@[qedup.spec id := "recover_lifts_fence_requires_reaffirm", root := "sandproof_center_store::authority::recover_lifts_fence"]
def RecoverLiftsFenceRequiresReaffirm : Prop :=
  ∀ (reconnected read_ok reaffirmed : Bool),
    recover_lifts_fence reconnected read_ok reaffirmed = ok true ↔
      (reconnected = true ∧ read_ok = true ∧ reaffirmed = true)

end Proofs.Units.CenterStore.Authority
