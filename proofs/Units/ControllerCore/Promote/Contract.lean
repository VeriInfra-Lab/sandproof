import Qedup
import Aeneas
import Extracted.SandboxControllerCore.Types
import Extracted.SandboxControllerCore.Funs

namespace Proofs.Units.ControllerCore.Promote

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.promote

/-- 1. `begin_promote_pin_winner` rejects zero winner IDs with `InvalidWinner`,
transitions `Idle` -> `WinnerPinned` with `winner_pinned_mode2 = true` and `mode1_durable = false`,
replays matching `WinnerPinned` idempotently, rejects conflicting `WinnerPinned` with
`ConflictingWinner`, and rejects all other states with `InvalidState`. -/
@[qedup.spec id := "begin_promote_pin_winner_spec", root := "sandbox_controller_core::promote::begin_promote_pin_winner"]
def BeginPromotePinWinnerSpec : Prop :=
  (∀ (rec : PromoteRecord) (branch_id snapshot_id : Std.U64),
    (branch_id = 0#u64 ∨ snapshot_id = 0#u64) →
    begin_promote_pin_winner rec branch_id snapshot_id =
      ok (core.result.Result.Err PromoteError.InvalidWinner)) ∧
  (∀ (rec : PromoteRecord) (branch_id snapshot_id : Std.U64),
    branch_id ≠ 0#u64 →
    snapshot_id ≠ 0#u64 →
    rec.state = PromoteState.Idle →
    begin_promote_pin_winner rec branch_id snapshot_id =
      ok (core.result.Result.Ok {
        state := PromoteState.WinnerPinned,
        winner_branch_id := branch_id,
        winner_snapshot_id := snapshot_id,
        mode1_commit_version := 0#u64,
        winner_pinned_mode2 := true,
        mode1_durable := false
      })) ∧
  (∀ (rec : PromoteRecord) (branch_id snapshot_id : Std.U64),
    branch_id ≠ 0#u64 →
    snapshot_id ≠ 0#u64 →
    rec.state = PromoteState.WinnerPinned →
    rec.winner_branch_id = branch_id →
    rec.winner_snapshot_id = snapshot_id →
    rec.winner_pinned_mode2 = true →
    rec.mode1_durable = false →
    begin_promote_pin_winner rec branch_id snapshot_id = ok (core.result.Result.Ok rec)) ∧
  (∀ (rec : PromoteRecord) (branch_id snapshot_id : Std.U64),
    branch_id ≠ 0#u64 →
    snapshot_id ≠ 0#u64 →
    rec.state = PromoteState.WinnerPinned →
    ¬ (rec.winner_branch_id = branch_id ∧
       rec.winner_snapshot_id = snapshot_id ∧
       rec.winner_pinned_mode2 = true ∧
       rec.mode1_durable = false) →
    begin_promote_pin_winner rec branch_id snapshot_id =
      ok (core.result.Result.Err PromoteError.ConflictingWinner)) ∧
  (∀ (rec : PromoteRecord) (branch_id snapshot_id : Std.U64),
    branch_id ≠ 0#u64 →
    snapshot_id ≠ 0#u64 →
    rec.state ≠ PromoteState.Idle →
    rec.state ≠ PromoteState.WinnerPinned →
    begin_promote_pin_winner rec branch_id snapshot_id =
      ok (core.result.Result.Err PromoteError.InvalidState))

/-- 2. `begin_promote_mode1_apply` requires `WinnerPinned` or `Mode1Applying` with a pinned
non-zero winner, transitions to `Mode1Applying` preserving `winner_pinned_mode2 = true`, and
rejects `Idle`, `Mode1Committed`, `Settled`, or invalid records with `InvalidState`. -/
@[qedup.spec id := "begin_promote_mode1_apply_spec", root := "sandbox_controller_core::promote::begin_promote_mode1_apply"]
def BeginPromoteMode1ApplySpec : Prop :=
  (∀ (rec : PromoteRecord),
    (rec.state = PromoteState.WinnerPinned ∨ rec.state = PromoteState.Mode1Applying) →
    rec.winner_pinned_mode2 = true →
    0 < rec.winner_branch_id.val →
    0 < rec.winner_snapshot_id.val →
    begin_promote_mode1_apply rec =
      ok (core.result.Result.Ok {
        state := PromoteState.Mode1Applying,
        winner_branch_id := rec.winner_branch_id,
        winner_snapshot_id := rec.winner_snapshot_id,
        mode1_commit_version := rec.mode1_commit_version,
        winner_pinned_mode2 := true,
        mode1_durable := rec.mode1_durable
      })) ∧
  (∀ (rec : PromoteRecord),
    (rec.state = PromoteState.Idle ∨
     rec.state = PromoteState.Mode1Committed ∨
     rec.state = PromoteState.Settled ∨
     rec.winner_pinned_mode2 = false ∨
     rec.winner_branch_id = 0#u64 ∨
     rec.winner_snapshot_id = 0#u64) →
    begin_promote_mode1_apply rec =
      ok (core.result.Result.Err PromoteError.InvalidState))

/-- 3. `commit_promote_mode1` rejects `mode1_version = 0` with `InvalidMode1Version`, requires
`Mode1Applying` (or matching `Mode1Committed` idempotently), sets `state = Mode1Committed`,
`mode1_durable = true`, `mode1_commit_version = mode1_version`, and keeps `winner_pinned_mode2 = true`
on fresh commit. -/
@[qedup.spec id := "commit_promote_mode1_spec", root := "sandbox_controller_core::promote::commit_promote_mode1"]
def CommitPromoteMode1Spec : Prop :=
  (∀ (rec : PromoteRecord) (mode1_version : Std.U64),
    mode1_version = 0#u64 →
    commit_promote_mode1 rec mode1_version =
      ok (core.result.Result.Err PromoteError.InvalidMode1Version)) ∧
  (∀ (rec : PromoteRecord) (mode1_version : Std.U64),
    mode1_version ≠ 0#u64 →
    rec.state = PromoteState.Mode1Applying →
    rec.winner_pinned_mode2 = true →
    0 < rec.winner_branch_id.val →
    0 < rec.winner_snapshot_id.val →
    commit_promote_mode1 rec mode1_version =
      ok (core.result.Result.Ok {
        state := PromoteState.Mode1Committed,
        winner_branch_id := rec.winner_branch_id,
        winner_snapshot_id := rec.winner_snapshot_id,
        mode1_commit_version := mode1_version,
        winner_pinned_mode2 := true,
        mode1_durable := true
      })) ∧
  (∀ (rec : PromoteRecord) (mode1_version : Std.U64),
    mode1_version ≠ 0#u64 →
    rec.state = PromoteState.Mode1Committed →
    rec.mode1_durable = true →
    rec.mode1_commit_version = mode1_version →
    0 < rec.winner_branch_id.val →
    0 < rec.winner_snapshot_id.val →
    commit_promote_mode1 rec mode1_version = ok (core.result.Result.Ok rec)) ∧
  (∀ (rec : PromoteRecord) (mode1_version : Std.U64),
    mode1_version ≠ 0#u64 →
    (rec.state = PromoteState.Idle ∨
     rec.state = PromoteState.WinnerPinned ∨
     rec.state = PromoteState.Settled) →
    commit_promote_mode1 rec mode1_version =
      ok (core.result.Result.Err PromoteError.InvalidState)) ∧
  (∀ (rec : PromoteRecord) (mode1_version : Std.U64),
    mode1_version ≠ 0#u64 →
    rec.state = PromoteState.Mode1Applying →
    (rec.winner_pinned_mode2 = false ∨
     rec.winner_branch_id = 0#u64 ∨
     rec.winner_snapshot_id = 0#u64) →
    commit_promote_mode1 rec mode1_version =
      ok (core.result.Result.Err PromoteError.InvalidState)) ∧
  (∀ (rec : PromoteRecord) (mode1_version : Std.U64),
    mode1_version ≠ 0#u64 →
    rec.state = PromoteState.Mode1Committed →
    (rec.mode1_durable = false ∨
     rec.mode1_commit_version ≠ mode1_version ∨
     rec.winner_branch_id = 0#u64 ∨
     rec.winner_snapshot_id = 0#u64) →
    commit_promote_mode1 rec mode1_version =
      ok (core.result.Result.Err PromoteError.InvalidState))

/-- 4. Exact deletion-guard equivalence: `decide_promote_delete_mode2_winner` returns `true`
if and only if `state = Mode1Committed`, `mode1_durable = true`, and `winner_pinned_mode2 = true`. -/
@[qedup.spec id := "decide_promote_delete_mode2_winner_iff", root := "sandbox_controller_core::promote::decide_promote_delete_mode2_winner"]
def DecidePromoteDeleteMode2WinnerIff : Prop :=
  ∀ (state : PromoteState) (mode1_durable winner_pinned_mode2 : Bool),
    decide_promote_delete_mode2_winner state mode1_durable winner_pinned_mode2 = ok true ↔
      (state = PromoteState.Mode1Committed ∧
       mode1_durable = true ∧
       winner_pinned_mode2 = true)

/-- 5. `settle_promote_delete_winner` forbids settling from `Idle`/`WinnerPinned`/`Mode1Applying`
or whenever `mode1_durable = false` (`Mode1NotCommitted`), transitions valid `Mode1Committed` ->
`Settled` with `winner_pinned_mode2 = false` and `mode1_durable = true`, and replays valid
`Settled` idempotently. -/
@[qedup.spec id := "settle_promote_delete_winner_spec", root := "sandbox_controller_core::promote::settle_promote_delete_winner"]
def SettlePromoteDeleteWinnerSpec : Prop :=
  (∀ (rec : PromoteRecord),
    (rec.state = PromoteState.Idle ∨
     rec.state = PromoteState.WinnerPinned ∨
     rec.state = PromoteState.Mode1Applying ∨
     rec.mode1_durable = false) →
    settle_promote_delete_winner rec =
      ok (core.result.Result.Err PromoteError.Mode1NotCommitted)) ∧
  (∀ (rec : PromoteRecord),
    rec.state = PromoteState.Mode1Committed →
    rec.mode1_durable = true →
    rec.winner_pinned_mode2 = true →
    0 < rec.mode1_commit_version.val →
    settle_promote_delete_winner rec =
      ok (core.result.Result.Ok {
        state := PromoteState.Settled,
        winner_branch_id := rec.winner_branch_id,
        winner_snapshot_id := rec.winner_snapshot_id,
        mode1_commit_version := rec.mode1_commit_version,
        winner_pinned_mode2 := false,
        mode1_durable := true
      })) ∧
  (∀ (rec : PromoteRecord),
    rec.state = PromoteState.Settled →
    rec.mode1_durable = true →
    rec.winner_pinned_mode2 = false →
    0 < rec.mode1_commit_version.val →
    settle_promote_delete_winner rec = ok (core.result.Result.Ok rec)) ∧
  (∀ (rec : PromoteRecord),
    rec.state = PromoteState.Mode1Committed →
    (rec.winner_pinned_mode2 = false ∨
     rec.mode1_commit_version = 0#u64) →
    settle_promote_delete_winner rec =
      ok (core.result.Result.Err PromoteError.Mode1NotCommitted)) ∧
  (∀ (rec : PromoteRecord),
    rec.state = PromoteState.Settled →
    (rec.winner_pinned_mode2 = true ∨
     rec.mode1_commit_version = 0#u64) →
    settle_promote_delete_winner rec =
      ok (core.result.Result.Err PromoteError.Mode1NotCommitted))

/-- 6. Exhaustive recovery action characterization over all 5 `PromoteState` variants. -/
@[qedup.spec id := "recover_promote_after_crash_exhaustive", root := "sandbox_controller_core::promote::recover_promote_after_crash"]
def RecoverPromoteAfterCrashExhaustive : Prop :=
  ∀ (rec : PromoteRecord),
    (rec.state = PromoteState.Idle →
      recover_promote_after_crash rec = ok PromoteRecoveryAction.NothingToRecover) ∧
    (rec.state = PromoteState.WinnerPinned →
      recover_promote_after_crash rec = ok PromoteRecoveryAction.ResumeMode1Apply) ∧
    (rec.state = PromoteState.Mode1Applying →
      recover_promote_after_crash rec = ok PromoteRecoveryAction.ResumeMode1Apply) ∧
    (rec.state = PromoteState.Mode1Committed →
      recover_promote_after_crash rec = ok PromoteRecoveryAction.ResumeDeleteMode2Winner) ∧
    (rec.state = PromoteState.Settled →
      recover_promote_after_crash rec = ok PromoteRecoveryAction.AlreadySettled)

/-- 7. Crash zero-loss inductive invariant: `promote_record_idle` satisfies
`promote_winner_recoverable`, every successful transition preserves it, and any recoverable
non-`Idle` state guarantees either `winner_pinned_mode2 = true` (including all
`ResumeMode1Apply` states) or `mode1_durable = true` (including all `ResumeDeleteMode2Winner`
and `AlreadySettled` states). -/
@[qedup.spec id := "winner_recoverable_before_or_after_crash", root := "sandbox_controller_core::promote::promote_winner_recoverable"]
def WinnerRecoverableBeforeOrAfterCrash : Prop :=
  (do
    let idle ← promote_record_idle
    promote_winner_recoverable idle) = ok true ∧
  (∀ (rec rec' : PromoteRecord) (branch_id snapshot_id : Std.U64),
    promote_winner_recoverable rec = ok true →
    begin_promote_pin_winner rec branch_id snapshot_id = ok (core.result.Result.Ok rec') →
    promote_winner_recoverable rec' = ok true) ∧
  (∀ (rec rec' : PromoteRecord),
    promote_winner_recoverable rec = ok true →
    begin_promote_mode1_apply rec = ok (core.result.Result.Ok rec') →
    promote_winner_recoverable rec' = ok true) ∧
  (∀ (rec rec' : PromoteRecord) (mode1_version : Std.U64),
    promote_winner_recoverable rec = ok true →
    commit_promote_mode1 rec mode1_version = ok (core.result.Result.Ok rec') →
    promote_winner_recoverable rec' = ok true) ∧
  (∀ (rec rec' : PromoteRecord),
    promote_winner_recoverable rec = ok true →
    settle_promote_delete_winner rec = ok (core.result.Result.Ok rec') →
    promote_winner_recoverable rec' = ok true) ∧
  (∀ (rec : PromoteRecord),
    promote_winner_recoverable rec = ok true →
    rec.state ≠ PromoteState.Idle →
    (rec.winner_pinned_mode2 = true ∨ rec.mode1_durable = true)) ∧
  (∀ (rec : PromoteRecord),
    promote_winner_recoverable rec = ok true →
    recover_promote_after_crash rec = ok PromoteRecoveryAction.ResumeMode1Apply →
    rec.winner_pinned_mode2 = true) ∧
  (∀ (rec : PromoteRecord),
    promote_winner_recoverable rec = ok true →
    (recover_promote_after_crash rec = ok PromoteRecoveryAction.ResumeDeleteMode2Winner ∨
     recover_promote_after_crash rec = ok PromoteRecoveryAction.AlreadySettled) →
    rec.mode1_durable = true)

end Proofs.Units.ControllerCore.Promote
