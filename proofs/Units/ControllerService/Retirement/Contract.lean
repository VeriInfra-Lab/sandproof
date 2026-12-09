import Qedup
import Aeneas
import Extracted.SandproofControllerService.Types
import Extracted.SandproofControllerService.Funs

namespace Proofs.Units.ControllerService.Retirement

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.controller.checkpoint
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.retirement
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.retirement.release
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.retirement.closure

/-- Material release is complete iff the producer witness is present and, whenever the source
was restored, the consumer witness is also present. -/
@[qedup.spec id := "release_complete_iff", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::retirement::release::complete"]
def ReleaseCompleteIff : Prop :=
  ∀ (facts : MaterialReleaseFacts) (restored : Bool),
    complete facts restored = ok true ↔
      (facts.producer.isSome = true ∧ (restored = true → facts.consumer.isSome = true))

/-- `decide_keep_witness` enforces write-once host release witnesses: records when absent,
accepts identical replays, and rejects conflicting witnesses. -/
@[qedup.spec id := "decide_keep_witness_write_once", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::retirement::release::decide_keep_witness"]
def DecideKeepWitnessWriteOnce : Prop :=
  ∀ (w1 w2 : HostReleaseWitness),
    decide_keep_witness none w1 = ok KeepWitnessDecision.RecordNew ∧
    decide_keep_witness (some w1) w1 = ok KeepWitnessDecision.KeepUnchanged ∧
    (w1 ≠ w2 → decide_keep_witness (some w1) w2 = ok KeepWitnessDecision.Conflict)

/-- Monotonicity of saved retirement facts: once settled, retirement can never revert to `none`
or `Retiring`, and preserves its settlement and plan bindings. -/
@[qedup.spec id := "preserves_saved_facts_settled_stays_settled", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::retirement::preserves_saved_facts"]
def PreservesSavedFactsSettledStaysSettled : Prop :=
  ∀ (old new : SourceWorkRecord) (p : MaterialRetirementPlan) (s : MaterialRetirementSettlement),
    old.retirement = some (MaterialRetirementState.Settled p s) →
    preserves_saved_facts old new = ok true →
    ∃ p' s',
      new.retirement = some (MaterialRetirementState.Settled p' s') ∧
      p'.work_binding = p.work_binding ∧
      p'.plan_binding = p.plan_binding ∧
      p'.closure = p.closure ∧
      s' = s

/-- Monotonicity of saved retirement facts: a `Retiring` record can never drop back to `none`. -/
@[qedup.spec id := "preserves_saved_facts_retiring_cannot_clear", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::retirement::preserves_saved_facts"]
def PreservesSavedFactsRetiringCannotClear : Prop :=
  ∀ (old new : SourceWorkRecord) (p : MaterialRetirementPlan),
    old.retirement = some (MaterialRetirementState.Retiring p) →
    new.retirement = none →
    preserves_saved_facts old new = ok false

/-- M3 safe material retention gate: terminal retirement is forbidden unless pins are closed,
writer/cleanup are closed, the sandbox is terminally destroyed, and release facts are complete. -/
@[qedup.spec id := "permits_terminal_retirement_requires_closure", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::retirement::closure::permits_terminal_retirement"]
def PermitsTerminalRetirementRequiresClosure : Prop :=
  ∀ (facts : MaterialReleaseFacts) (restored : Bool) (row : SandboxRecord)
    (writer_and_cleanup_closed pins_closed : Bool),
    (pins_closed = false ∨
     writer_and_cleanup_closed = false ∨
     row.terminal = false ∨
     row.phase ≠ Phase.Destroyed ∨
     facts.producer = none ∨
     (restored = true ∧ facts.consumer = none)) →
    permits_terminal_retirement facts restored row writer_and_cleanup_closed pins_closed = ok false

/-- `SuccessorAdopted` gate: successor capture is ineligible unless capture completed with material
bytes, the ledger records a succeeded `Pause` operation, and the writer is closed. -/
@[qedup.spec id := "successor_capture_eligible_requires_registered_pause", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::retirement::closure::successor_capture_eligible"]
def SuccessorCaptureEligibleRequiresRegisteredPause : Prop :=
  ∀ (completed : Option sandproof_protocol.lifecycle.digest.ContentDigest)
    (material_bytes : Option Std.U64)
    (plan : OperationPlan) (operation : OperationLedgerRecord) (writer_closed : Bool),
    (completed = none ∨
     material_bytes = none ∨
     operation.operation.kind ≠ OperationKind.Pause ∨
     operation.operation.status ≠ OperationStatus.Succeeded ∨
     writer_closed = false) →
    successor_capture_eligible completed material_bytes plan operation writer_closed = ok false

end Proofs.Units.ControllerService.Retirement
