import Qedup
import Aeneas
import Extracted.SandboxControllerCore.Types
import Extracted.SandboxControllerCore.Funs

namespace Proofs.Units.ControllerCore.TerminalCleanup

/-!
## Coverage Scope (Exact Verified Predicates Only)

This unit contract proves **only** the four pure validation predicates extracted from
`sandbox_controller_core::maintenance::retirement`:
1. `check_terminal_record_cleanup` (`CheckTerminalRecordCleanupRejectsDownOrMissing`,
   `CheckTerminalRecordCleanupRejectsNonTerminal`, `CheckTerminalRecordCleanupIff`),
2. `check_terminal_fence_closed` (`CheckTerminalFenceClosedRejectsUnclosed`,
   `CheckTerminalFenceClosedIff`),
3. `check_quiescence_certificate` (`CheckQuiescenceCertificateRejectsMismatchOrUnconfirmed`,
   `CheckQuiescenceCertificateIff`), and
4. `terminal_ledger` (`TerminalLedgerRejectsIdMismatch`, `TerminalLedgerIff`).

Outer orchestration in `maintenance::retirement` (`validate_terminal_cleanup`, `retire`,
resource-index / snapshot-history / dependency / retention-capacity / ledger-sweep loops) and
trusted-adapter physical host quiescence observation outside `sandbox_controller_core` are
**not** verified by this unit.
-/

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.ids
open Extracted.SandboxControllerCore.model
open Extracted.SandboxControllerCore.maintenance.retirement

/-- `check_terminal_record_cleanup` rejects `controller_up = false` with `ControllerDown`
and a missing sandbox record (`none`) with `SandboxNotFound`. -/
@[qedup.spec id := "check_terminal_record_cleanup_rejects_down_or_missing", root := "sandbox_controller_core::maintenance::retirement::check_terminal_record_cleanup"]
def CheckTerminalRecordCleanupRejectsDownOrMissing : Prop :=
  (∀ (rec : Option SandboxRecord),
    check_terminal_record_cleanup false rec =
      ok (core.result.Result.Err RetirementReject.ControllerDown)) ∧
  check_terminal_record_cleanup true none =
    ok (core.result.Result.Err RetirementReject.SandboxNotFound)

/-- `check_terminal_record_cleanup` rejects any live record that is not in `Phase.Destroyed`,
lacks `terminal = true`, leaves `desired` or `effective` authority open, or still retains a
`current_vm` or `net_slot`. -/
@[qedup.spec id := "check_terminal_record_cleanup_rejects_non_terminal", root := "sandbox_controller_core::maintenance::retirement::check_terminal_record_cleanup"]
def CheckTerminalRecordCleanupRejectsNonTerminal : Prop :=
  ∀ (rec : SandboxRecord),
    (rec.phase ≠ Phase.Destroyed ∨
     rec.terminal = false ∨
     rec.desired ≠ Authority.Closed ∨
     rec.effective ≠ Authority.Closed ∨
     rec.current_vm.isSome = true ∨
     rec.net_slot.isSome = true) →
    check_terminal_record_cleanup true (some rec) =
      ok (core.result.Result.Err RetirementReject.NotTerminal)

/-- Exact characterization of `check_terminal_record_cleanup` acceptance. -/
@[qedup.spec id := "check_terminal_record_cleanup_iff", root := "sandbox_controller_core::maintenance::retirement::check_terminal_record_cleanup"]
def CheckTerminalRecordCleanupIff : Prop :=
  ∀ (rec : SandboxRecord),
    check_terminal_record_cleanup true (some rec) = ok (core.result.Result.Ok PUnit.unit) ↔
      (rec.phase = Phase.Destroyed ∧
       rec.terminal = true ∧
       rec.desired = Authority.Closed ∧
       rec.effective = Authority.Closed ∧
       rec.current_vm = none ∧
       rec.net_slot = none)

/-- `check_terminal_fence_closed` rejects when `released_execution_closed = false` and either
the observed fence is not `{ epoch := expected_epoch, terminal := true }` or `install_fence`
has not succeeded. -/
@[qedup.spec id := "check_terminal_fence_closed_rejects_unclosed", root := "sandbox_controller_core::maintenance::retirement::check_terminal_fence_closed"]
def CheckTerminalFenceClosedRejectsUnclosed : Prop :=
  ∀ (released : Bool) (obs : Option WorkerFence) (epoch : Std.U64) (inst : Bool),
    released = false →
    (obs ≠ some { epoch := epoch, terminal := true } ∨ inst = false) →
    check_terminal_fence_closed released obs epoch inst =
      ok (core.result.Result.Err RetirementReject.NotTerminal)

/-- Exact characterization of `check_terminal_fence_closed` acceptance. -/
@[qedup.spec id := "check_terminal_fence_closed_iff", root := "sandbox_controller_core::maintenance::retirement::check_terminal_fence_closed"]
def CheckTerminalFenceClosedIff : Prop :=
  ∀ (released : Bool) (obs : Option WorkerFence) (epoch : Std.U64) (inst : Bool),
    check_terminal_fence_closed released obs epoch inst = ok (core.result.Result.Ok PUnit.unit) ↔
      (released = true ∨ (obs = some { epoch := epoch, terminal := true } ∧ inst = true))

/-- `check_quiescence_certificate` rejects any identity mismatch (`sandbox`, `owner`, `epoch`,
`operation`, `workspace`) or any `QuiescenceStatus.Unconfirmed` field (`worker_drained`,
`data_connections_drained`, `host_resources_reclaimed`, `external_pins_released`). -/
@[qedup.spec id := "check_quiescence_certificate_rejects_mismatch_or_unconfirmed", root := "sandbox_controller_core::maintenance::retirement::check_quiescence_certificate"]
def CheckQuiescenceCertificateRejectsMismatchOrUnconfirmed : Prop :=
  ∀ (cert : QuiescenceCertificate) (sb : SandboxId) (owner : TenantId)
    (epoch : Std.U64) (op : OperationId) (ws : FsId),
    (cert.sandbox ≠ sb ∨
     cert.owner ≠ owner ∨
     cert.epoch ≠ epoch ∨
     cert.operation ≠ op ∨
     cert.workspace ≠ ws ∨
     cert.worker_drained ≠ QuiescenceStatus.Confirmed ∨
     cert.data_connections_drained ≠ QuiescenceStatus.Confirmed ∨
     cert.host_resources_reclaimed ≠ QuiescenceStatus.Confirmed ∨
     cert.external_pins_released ≠ QuiescenceStatus.Confirmed) →
    check_quiescence_certificate cert sb owner epoch op ws =
      ok (core.result.Result.Err RetirementReject.CertificateMismatch)

/-- Exact characterization of `check_quiescence_certificate` acceptance. -/
@[qedup.spec id := "check_quiescence_certificate_iff", root := "sandbox_controller_core::maintenance::retirement::check_quiescence_certificate"]
def CheckQuiescenceCertificateIff : Prop :=
  ∀ (cert : QuiescenceCertificate) (sb : SandboxId) (owner : TenantId)
    (epoch : Std.U64) (op : OperationId) (ws : FsId),
    check_quiescence_certificate cert sb owner epoch op ws =
      ok (core.result.Result.Ok PUnit.unit) ↔
      (cert.sandbox = sb ∧
       cert.owner = owner ∧
       cert.epoch = epoch ∧
       cert.operation = op ∧
       cert.workspace = ws ∧
       cert.worker_drained = QuiescenceStatus.Confirmed ∧
       cert.data_connections_drained = QuiescenceStatus.Confirmed ∧
       cert.host_resources_reclaimed = QuiescenceStatus.Confirmed ∧
       cert.external_pins_released = QuiescenceStatus.Confirmed)

/-- `terminal_ledger` returns `false` whenever `key.sandbox ≠ ledger.sandbox` or
`key.operation ≠ ledger.operation.id`. -/
@[qedup.spec id := "terminal_ledger_rejects_id_mismatch", root := "sandbox_controller_core::maintenance::retirement::terminal_ledger"]
def TerminalLedgerRejectsIdMismatch : Prop :=
  ∀ (key : OperationKey) (ledger : OperationLedgerRecord),
    (key.sandbox ≠ ledger.sandbox ∨ key.operation ≠ ledger.operation.id) →
    terminal_ledger key ledger = ok false

/-- Exact characterization of `terminal_ledger` acceptance: exact `(sandbox, operation)` key
match paired with either matching `Failed(f)` status/result or exact `Succeeded` kind/result
pairing (`Create`/`Resume` → `Running`, `Pause` → `Paused`, `Kill` → `Destroyed`). -/
@[qedup.spec id := "terminal_ledger_iff", root := "sandbox_controller_core::maintenance::retirement::terminal_ledger"]
def TerminalLedgerIff : Prop :=
  ∀ (key : OperationKey) (ledger : OperationLedgerRecord),
    terminal_ledger key ledger = ok true ↔
      (key.sandbox = ledger.sandbox ∧
       key.operation = ledger.operation.id ∧
       ((∃ f, ledger.operation.status = OperationStatus.Failed f ∧
              ledger.result = some (OperationResult.Failed f)) ∨
        ((ledger.operation.kind = OperationKind.Create ∨
          ledger.operation.kind = OperationKind.Resume) ∧
         ledger.operation.status = OperationStatus.Succeeded ∧
         ∃ g, ledger.result = some (OperationResult.Running g)) ∨
        (ledger.operation.kind = OperationKind.Pause ∧
         ledger.operation.status = OperationStatus.Succeeded ∧
         ∃ src, ledger.result = some (OperationResult.Paused src)) ∨
        (ledger.operation.kind = OperationKind.Kill ∧
         ledger.operation.status = OperationStatus.Succeeded ∧
         ledger.result = some OperationResult.Destroyed)))

end Proofs.Units.ControllerCore.TerminalCleanup
