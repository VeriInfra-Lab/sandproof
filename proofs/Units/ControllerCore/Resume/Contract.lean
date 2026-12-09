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

/-- `handle_resume` rejects any request while `world.controller_up = false`. -/
@[qedup.spec id := "handle_resume_rejects_controller_down", root := "sandbox_controller_core::request::handle_resume"]
def HandleResumeRejectsControllerDown : Prop :=
  ∀ (world : World) (input : ResumeRequest),
    world.controller_up = false →
    handle_resume world input = ok (core.result.Result.Err Reject.ControllerDown)

/-- `handle_resume` rejects sandboxes that are not in `Phase.Paused`. -/
@[qedup.spec id := "handle_resume_rejects_wrong_phase", root := "sandbox_controller_core::request::handle_resume"]
def HandleResumeRejectsWrongPhase : Prop :=
  ∀ (world : World) (input : ResumeRequest) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes input.sandbox =
      ok (some record) →
    record.phase ≠ Phase.Paused →
    handle_resume world input = ok (core.result.Result.Err Reject.WrongPhase)

/-- `handle_resume` rejects any terminal sandbox even if its phase is `Paused`. -/
@[qedup.spec id := "handle_resume_rejects_terminal", root := "sandbox_controller_core::request::handle_resume"]
def HandleResumeRejectsTerminal : Prop :=
  ∀ (world : World) (input : ResumeRequest) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes input.sandbox =
      ok (some record) →
    record.phase = Phase.Paused →
    record.terminal = true →
    handle_resume world input = ok (core.result.Result.Err Reject.Terminal)

/-- `handle_resume` rejects a paused sandbox with no durable snapshot. -/
@[qedup.spec id := "handle_resume_rejects_missing_snapshot", root := "sandbox_controller_core::request::handle_resume"]
def HandleResumeRejectsMissingSnapshot : Prop :=
  ∀ (world : World) (input : ResumeRequest) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes input.sandbox =
      ok (some record) →
    record.phase = Phase.Paused →
    record.terminal = false →
    record.durable_snapshot = none →
    handle_resume world input = ok (core.result.Result.Err Reject.SnapshotUnavailable)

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
