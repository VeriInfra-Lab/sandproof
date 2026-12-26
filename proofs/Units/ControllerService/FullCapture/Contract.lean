import Qedup
import Aeneas
import Extracted.SandproofControllerService.Types
import Extracted.SandproofControllerService.Funs

namespace Proofs.Units.ControllerService.FullCapture

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.sandbox_controller_core.ids
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.full.claim
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.full.end
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.full.unloaded

/-- While an unfinished capture is active and not terminally stopped, protected teardown commands
(`StopVm`, `CleanupVm`, `CleanupSlot`) are blocked from dispatch. -/
@[qedup.spec id := "permits_protected_dispatch_blocks_nonterminal_teardown", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::full::claim::permits_protected_dispatch"]
def PermitsProtectedDispatchBlocksNonterminalTeardown : Prop :=
  ∀ (s : SandboxId) (e g : Std.U64) (v : VmId) (slot : NetSlotId),
    permits_protected_dispatch (Command.StopVm s e g v) true false = ok false ∧
    permits_protected_dispatch (Command.CleanupVm s e v) true false = ok false ∧
    permits_protected_dispatch (Command.CleanupSlot s e slot) true false = ok false

/-- Terminal stops are never blocked by `permits_protected_dispatch`. -/
@[qedup.spec id := "permits_protected_dispatch_allows_terminal_stop", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::full::claim::permits_protected_dispatch"]
def PermitsProtectedDispatchAllowsTerminalStop : Prop :=
  ∀ (cmd : Command) (unfinished_capture : Bool),
    permits_protected_dispatch cmd unfinished_capture true = ok true

/-- Full bidirectional characterization of `permits_capture_after_end`: permits dispatch iff
no capture end record exists, OR the command is `CommitSnapshot`, `completed.isSome = true`,
and the end record is `CaptureEndRecord.WorkerEnded`. All other commands (including `FreezeVm`
and `SealSnapshot`) and non-`WorkerEnded` / incomplete cases are strictly blocked. -/
@[qedup.spec id := "permits_capture_after_end_blocks_freeze_and_seal", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::full::claim::permits_capture_after_end"]
def PermitsCaptureAfterEndBlocksFreezeAndSeal : Prop :=
  ∀ (cmd : Command)
    (completed : Option sandproof_protocol.lifecycle.digest.ContentDigest)
    (endRec : Option CaptureEndRecord),
    permits_capture_after_end cmd completed endRec = ok true ↔
      (endRec = none ∨
       ((∃ s e g sn m, cmd = Command.CommitSnapshot s e g sn m) ∧
        completed.isSome = true ∧
        (∃ obs, endRec = some (CaptureEndRecord.WorkerEnded obs))))

/-- Full bidirectional characterization of `row_ready_for_unloaded`: checks `!row.terminal`,
`row.phase = .Paused`, `row.current_vm = none`, `row.current_operation` matches `op`,
`row.durable_snapshot` is `some _` and matches `plan.target_snapshot` (rejecting `(none, none)`),
and `plan.capture` permits `may_stop_original`.
(The `Option.map Sum.inl = match ...` encoding enforces `row.durable_snapshot.isSome = true`
and `row.durable_snapshot = plan.target_snapshot` while remaining `rfl`-reducible on concrete
`some` witnesses in downstream property proofs.) -/
@[qedup.spec id := "row_ready_for_unloaded_iff", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::full::unloaded::row_ready_for_unloaded"]
def RowReadyForUnloadedIff : Prop :=
  ∀ (row : SandboxRecord) (op : OperationId) (plan : OperationPlan),
    row_ready_for_unloaded row op plan = ok true ↔
      (row.terminal = false ∧
       row.phase = Phase.Paused ∧
       row.current_vm = none ∧
       (∃ cur, row.current_operation = some cur ∧ cur.id = op) ∧
       row.durable_snapshot.map (Sum.inl : RestoreSource → RestoreSource ⊕ Unit) =
         (match plan.target_snapshot with
          | some p => some (Sum.inl p)
          | none => some (Sum.inr Unit.unit)) ∧
       (∃ cap, plan.capture = some cap ∧
         cap.commit_val = CaptureHandoffCommitTag.registered ∧
         cap.eligibility_val = CaptureHandoffEligibilityTag.recoverable ∧
         cap.unload_source = true))

/-- A sandbox row is not ready for `lifecycle_unloaded` if it is terminal, not `Paused`, still
retains a live VM, lacks a `durable_snapshot`, or has no capture handoff. -/
@[qedup.spec id := "row_ready_for_unloaded_requires_paused_stopped_and_capture", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::full::unloaded::row_ready_for_unloaded"]
def RowReadyForUnloadedRequiresPausedStoppedAndCapture : Prop :=
  ∀ (row : SandboxRecord) (op : OperationId) (plan : OperationPlan),
    (row.terminal = true ∨ row.phase ≠ Phase.Paused ∨ row.current_vm ≠ none ∨
     row.durable_snapshot = none ∨ plan.capture = none) →
    row_ready_for_unloaded row op plan = ok false

end Proofs.Units.ControllerService.FullCapture
