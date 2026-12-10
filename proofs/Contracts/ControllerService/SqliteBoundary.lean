import Qedup

/-!
V5 local persistence boundary contract for `sandproof-controller-service`:
- `WorldTransaction` ACID commit & rollback via `rusqlite`
-/

namespace Proofs.Contracts.ControllerService

@[qedup.boundary id := "sqlite_world_transaction_acid", symbol := "sandproof_controller_service::storage::WorldTransaction::commit", origin := .external_crate, verified := .rust_test "sandproof-controller-service/lib"]
class SqliteWorldTransactionContract (W : Type) (commit : W → W → Bool) (persisted : W → Prop) : Prop where
  atomic_commit : ∀ before after, commit before after = true → persisted after

end Proofs.Contracts.ControllerService
