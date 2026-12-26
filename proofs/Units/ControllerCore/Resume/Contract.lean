import Qedup
import Aeneas
import Extracted.SandboxControllerCore.Types
import Extracted.SandboxControllerCore.Funs

namespace Proofs.Units.ControllerCore.Resume

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.model
open Extracted.SandboxControllerCore.ids
open Extracted.SandboxControllerCore.request
open Extracted.SandboxControllerCore.transition

/-- `handle_resume` rejects with `Reject.ControllerDown` iff `world.controller_up = false`. -/
@[qedup.spec id := "handle_resume_rejects_controller_down", root := "sandbox_controller_core::request::handle_resume"]
def HandleResumeRejectsControllerDown : Prop :=
  ∀ (world : World) (input : ResumeRequest),
    handle_resume world input = ok (core.result.Result.Err Reject.ControllerDown) ↔
      world.controller_up = false

/-- `handle_resume` rejects sandboxes that are not in `Phase.Paused`, and whenever
`handle_resume` accepts (`Ok decision`), `controller_up = true`, the sandbox is in `Phase.Paused`
with `terminal = false`, a usable `durable_snapshot`, authorized actor, non-releasing slot,
and transitions via `begin_resume`. -/
@[qedup.spec id := "handle_resume_rejects_wrong_phase", root := "sandbox_controller_core::request::handle_resume"]
def HandleResumeRejectsWrongPhase : Prop :=
  (∀ (world : World) (input : ResumeRequest) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes input.sandbox =
      ok (some record) →
    record.phase ≠ Phase.Paused →
    handle_resume world input = ok (core.result.Result.Err Reject.WrongPhase)) ∧
  (∀ (world : World) (input : ResumeRequest) (decision : Decision),
    handle_resume world input = ok (core.result.Result.Ok decision) →
    ∃ record source,
      world.controller_up = true ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes input.sandbox =
        ok (some record) ∧
      record.phase = Phase.Paused ∧
      record.terminal = false ∧
      record.durable_snapshot = some source ∧
      usable_snapshot_check world input.sandbox record source = ok true ∧
      authorized input.actor record.owner = ok true ∧
      scheduler.slot_releasing world input.sandbox = ok false ∧
      decision.event = Event.AcceptResume input.actor input.sandbox input.operation)

/-- Given `world.controller_up = true` and a sandbox in `Phase.Paused`, `handle_resume`
rejects with `Reject.Terminal` iff `record.terminal = true`. -/
@[qedup.spec id := "handle_resume_rejects_terminal", root := "sandbox_controller_core::request::handle_resume"]
def HandleResumeRejectsTerminal : Prop :=
  ∀ (world : World) (input : ResumeRequest) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes input.sandbox =
      ok (some record) →
    record.phase = Phase.Paused →
    (handle_resume world input = ok (core.result.Result.Err Reject.Terminal) ↔
      record.terminal = true)

/-- Given `world.controller_up = true` and a non-terminal sandbox in `Phase.Paused`,
`handle_resume` rejects with `Reject.SnapshotUnavailable` iff `record.durable_snapshot = none`
or `usable_snapshot_check` returns `false`. -/
@[qedup.spec id := "handle_resume_rejects_missing_snapshot", root := "sandbox_controller_core::request::handle_resume"]
def HandleResumeRejectsMissingSnapshot : Prop :=
  ∀ (world : World) (input : ResumeRequest) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes input.sandbox =
      ok (some record) →
    record.phase = Phase.Paused →
    record.terminal = false →
    (handle_resume world input = ok (core.result.Result.Err Reject.SnapshotUnavailable) ↔
      (record.durable_snapshot = none ∨
       ∃ src, record.durable_snapshot = some src ∧
         usable_snapshot_check world input.sandbox record src = ok false))

/-- `begin_resume` transitions the sandbox to `Phase.Starting`, clears `current_vm` and
`net_slot`, records `restore_from`, closes both `desired` and `effective`, and updates
`epoch` and `generation`. -/
@[qedup.spec id := "begin_resume_sets_starting_and_closes_authority", root := "sandbox_controller_core::transition::begin_resume"]
def BeginResumeSetsStartingAndClosesAuthority : Prop :=
  ∀ (world next : World) (sandbox : SandboxId) (record : SandboxRecord)
    (opId : OperationId) (source : RestoreSource) (epoch gen : Std.U64),
    begin_resume world sandbox record opId source epoch gen = ok next →
    ∃ updated : SandboxRecord,
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok next.sandboxes ∧
      updated.phase = Phase.Starting ∧
      updated.epoch = epoch ∧
      updated.generation = gen ∧
      updated.current_vm = none ∧
      updated.net_slot = none ∧
      updated.restore_from = some source ∧
      updated.desired = Authority.Closed ∧
      updated.effective = Authority.Closed

end Proofs.Units.ControllerCore.Resume
