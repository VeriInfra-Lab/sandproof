import Qedup
import Aeneas
import Extracted.SandboxControllerCore.Types
import Extracted.SandboxControllerCore.Funs

namespace Proofs.Units.ControllerCore.PauseContinue

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.model
open Extracted.SandboxControllerCore.ids
open Extracted.SandboxControllerCore.transition
open Extracted.SandboxControllerCore.capture

/-- When compensating a `Pause` operation, `begin_compensation` preserves the original
`phase`, `terminal` flag, and `current_vm` while closing `desired` authority (never revoking). -/
@[qedup.spec id := "pause_compensation_preserves_phase_and_vm", root := "sandbox_controller_core::transition::begin_compensation"]
def PauseCompensationPreservesPhaseAndVm : Prop :=
  ∀ (world next : World) (sandbox : SandboxId) (record : SandboxRecord)
    (operation : Operation) (failure : FailureKind),
    operation.kind = OperationKind.Pause →
    begin_compensation world sandbox record operation failure = ok next →
    ∃ updated : SandboxRecord,
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok next.sandboxes ∧
      updated.phase = record.phase ∧
      updated.terminal = record.terminal ∧
      updated.current_vm = record.current_vm ∧
      updated.desired = Authority.Closed

/-- Counterexample M1 contrast: compensating any non-`Pause` operation moves the sandbox
into `Phase.Revoking` and `terminal = true` (closing both `desired` and `effective`). -/
@[qedup.spec id := "non_pause_compensation_revokes_and_terminates", root := "sandbox_controller_core::transition::begin_compensation"]
def NonPauseCompensationRevokesAndTerminates : Prop :=
  ∀ (world next : World) (sandbox : SandboxId) (record : SandboxRecord)
    (operation : Operation) (failure : FailureKind),
    operation.kind ≠ OperationKind.Pause →
    begin_compensation world sandbox record operation failure = ok next →
    ∃ baseSandboxes updated : _,
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId baseSandboxes sandbox updated =
        ok next.sandboxes ∧
      updated.phase = Phase.Revoking ∧
      updated.terminal = true ∧
      updated.desired = Authority.Closed ∧
      updated.effective = Authority.Closed

/-- Before bundle registration, `CaptureHandoff.ordinary_failure` revokes restore eligibility
and guarantees the original VM cannot be stopped (`may_stop_original = false`). -/
@[qedup.spec id := "ordinary_failure_revokes_unregistered_capture", root := "sandbox_controller_core::transition::begin_compensation"]
def OrdinaryFailureRevokesUnregisteredCapture : Prop :=
  ∀ (h : CaptureHandoff),
    h.commit ≠ CaptureCommit.Registered →
    ∃ h' : CaptureHandoff,
      CaptureHandoff.ordinary_failure h = ok h' ∧
      h'.eligibility = RestoreEligibility.Revoked ∧
      CaptureHandoff.may_stop_original h' = ok false

/-- Once a capture bundle is already registered, `CaptureHandoff.ordinary_failure` preserves
the handoff unchanged so the registered snapshot is not lost. -/
@[qedup.spec id := "ordinary_failure_preserves_registered_capture", root := "sandbox_controller_core::transition::begin_compensation"]
def OrdinaryFailurePreservesRegisteredCapture : Prop :=
  ∀ (h : CaptureHandoff),
    h.commit = CaptureCommit.Registered →
    CaptureHandoff.ordinary_failure h = ok h

end Proofs.Units.ControllerCore.PauseContinue
