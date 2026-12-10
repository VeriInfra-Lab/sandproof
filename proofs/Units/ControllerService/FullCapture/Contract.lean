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

/-- Once a capture end record is present, `FreezeVm` and `SealSnapshot` are never permitted. -/
@[qedup.spec id := "permits_capture_after_end_blocks_freeze_and_seal", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::full::claim::permits_capture_after_end"]
def PermitsCaptureAfterEndBlocksFreezeAndSeal : Prop :=
  ∀ (s : SandboxId) (e g : Std.U64) (v : VmId) (f : FsId) (sn : SnapshotId)
    (m : SnapshotManifestRef)
    (completed : Option sandproof_protocol.lifecycle.digest.ContentDigest)
    (endRec : CaptureEndRecord),
    permits_capture_after_end (Command.FreezeVm s e g v) completed (some endRec) = ok false ∧
    permits_capture_after_end (Command.SealSnapshot s e g v f sn m) completed (some endRec) = ok false

/-- A sandbox row is not ready for `lifecycle_unloaded` if it is terminal, not `Paused`, still
retains a live VM, or has no capture handoff. -/
@[qedup.spec id := "row_ready_for_unloaded_requires_paused_stopped_and_capture", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::full::unloaded::row_ready_for_unloaded"]
def RowReadyForUnloadedRequiresPausedStoppedAndCapture : Prop :=
  ∀ (row : SandboxRecord) (op : OperationId) (plan : OperationPlan),
    (row.terminal = true ∨ row.phase ≠ Phase.Paused ∨ row.current_vm ≠ none ∨ plan.capture = none) →
    row_ready_for_unloaded row op plan = ok false

end Proofs.Units.ControllerService.FullCapture
