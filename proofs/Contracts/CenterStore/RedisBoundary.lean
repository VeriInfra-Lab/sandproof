import Qedup

/-!
V2 external persistence boundary contracts for `sandproof-center-store`:
- Redis Lua `CAS` single-envelope atomicity (`sandproof_center_store::scripts::CAS`)
- Redis durability configuration (`appendfsync always`, `noeviction`, verified in
  `sandproof_center_store::store::check_health`)
- `WriterLease` POSIX `flock` mutual exclusion (`sandproof_center_store::writer::WriterLease`)
-/

namespace Proofs.Contracts.CenterStore

@[qedup.boundary id := "redis_cas_atomic", symbol := "sandproof_center_store::scripts::CAS", origin := .external_crate, verified := .rust_test "sandproof-center-store/lib"]
class RedisCasAtomicContract (S : Type) (cas : S → Nat → Nat → S → Bool) : Prop where
  version_guard : ∀ s expected next s', cas s expected next s' = true → next = expected + 1

@[qedup.boundary id := "redis_aof_durable", symbol := "sandproof_center_store::store::check_health", origin := .external_crate, verified := .rust_test "sandproof-center-store/lib"]
class RedisDurabilityContract (committed : Nat → Prop) (durableAfterRestart : Nat → Prop) : Prop where
  committed_survives_restart : ∀ ver, committed ver → durableAfterRestart ver

@[qedup.boundary id := "writer_lease_flock", symbol := "sandproof_center_store::writer::WriterLease", origin := .ffi, verified := .rust_test "sandproof-center-store/lib"]
class WriterLeaseFlockContract (holdsLease : Nat → Prop) : Prop where
  single_writer : ∀ w1 w2, holdsLease w1 → holdsLease w2 → w1 = w2

end Proofs.Contracts.CenterStore
