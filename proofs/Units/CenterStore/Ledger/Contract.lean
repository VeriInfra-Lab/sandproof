import Qedup
import Aeneas
import Extracted.SandproofCenterStore.Types
import Extracted.SandproofCenterStore.Funs

namespace Proofs.Units.CenterStore.Ledger

open Aeneas Aeneas.Std Result
open Extracted.SandproofCenterStore
open Extracted.SandproofCenterStore.codec
open Extracted.SandproofCenterStore.store

/-- `BoundedWriter` never permits appending bytes that would exceed the configured block limit. -/
@[qedup.spec id := "bounded_write_permits_no_overflow", root := "sandproof_center_store::codec::bounded_write_permits"]
def BoundedWritePermitsNoOverflow : Prop :=
  ∀ (current_len incoming_len limit : Std.Usize),
    (current_len.val ≤ limit.val →
      (bounded_write_permits current_len incoming_len limit = ok true ↔
        current_len.val + incoming_len.val ≤ limit.val)) ∧
    (incoming_len.val > 0 → current_len.val + incoming_len.val > limit.val →
      bounded_write_permits current_len incoming_len limit = ok false)

/-- `decode_frame_bounds_ok` accepts a frame iff its length is strictly positive and within `limit`. -/
@[qedup.spec id := "decode_frame_bounds_iff", root := "sandproof_center_store::codec::decode_frame_bounds_ok"]
def DecodeFrameBoundsIff : Prop :=
  ∀ (len limit : Std.Usize),
    decode_frame_bounds_ok len limit = ok true ↔ (0 < len.val ∧ len.val ≤ limit.val)

/-- `encode_preconditions` checks profile support before state validity and rejects violations. -/
@[qedup.spec id := "encode_preconditions_guards", root := "sandproof_center_store::codec::encode_preconditions"]
def EncodePreconditionsGuards : Prop :=
  (∀ state_valid,
    encode_preconditions false state_valid =
      ok (core.result.Result.Err StoreError.UnsupportedProfile)) ∧
  encode_preconditions true false = ok (core.result.Result.Err StoreError.InvalidState) ∧
  encode_preconditions true true = ok (core.result.Result.Ok ())

/-- A write-fenced `RedisLedger` always refuses new commits with `StoreError.WriteFenced`. -/
@[qedup.spec id := "permits_commit_start_blocks_fenced", root := "sandproof_center_store::store::permits_commit_start"]
def PermitsCommitStartBlocksFenced : Prop :=
  permits_commit_start true = ok (core.result.Result.Err StoreError.WriteFenced) ∧
  permits_commit_start false = ok (core.result.Result.Ok ())

/-- Any transport failure, unrecognized code, or late post-write health failure classifies as
`FenceUnknown`, code `0` with healthy post-check classifies as `Committed`, and codes `1..=4` map
to their exact `StoreError` variants. -/
@[qedup.spec id := "classify_cas_response_safety", root := "sandproof_center_store::store::classify_cas_response"]
def ClassifyCasResponseSafety : Prop :=
  (∀ post_health,
    classify_cas_response none post_health = ok CasWriteOutcome.FenceUnknown) ∧
  classify_cas_response (some 0#i64) false = ok CasWriteOutcome.FenceUnknown ∧
  classify_cas_response (some 0#i64) true = ok CasWriteOutcome.Committed ∧
  (∀ post_health,
    classify_cas_response (some 1#i64) post_health =
      ok (CasWriteOutcome.StoreErr StoreError.Missing)) ∧
  (∀ post_health,
    classify_cas_response (some 2#i64) post_health =
      ok (CasWriteOutcome.StoreErr StoreError.AlreadyInitialized)) ∧
  (∀ post_health,
    classify_cas_response (some 3#i64) post_health =
      ok (CasWriteOutcome.StoreErr StoreError.InvalidRecord)) ∧
  (∀ post_health,
    classify_cas_response (some 4#i64) post_health =
      ok (CasWriteOutcome.StoreErr StoreError.Conflict)) ∧
  (∀ (code : Std.I64) (post_health : Bool),
    code ≠ 0#i64 → code ≠ 1#i64 → code ≠ 2#i64 → code ≠ 3#i64 → code ≠ 4#i64 →
    classify_cas_response (some code) post_health = ok CasWriteOutcome.FenceUnknown)

/-- `next_write_fence` guarantees unknown outcomes always raise the write fence, only
`Committed` clears it, and ordinary CAS errors preserve the prior fence state (`prev`). -/
@[qedup.spec id := "next_write_fence_safety", root := "sandproof_center_store::store::next_write_fence"]
def NextWriteFenceSafety : Prop :=
  (∀ prev, next_write_fence prev CasWriteOutcome.FenceUnknown = ok true) ∧
  (∀ prev, next_write_fence prev CasWriteOutcome.Committed = ok false) ∧
  (∀ prev err, next_write_fence prev (CasWriteOutcome.StoreErr err) = ok prev)

end Proofs.Units.CenterStore.Ledger
