import Qedup
import Aeneas
import Extracted.SandboxControllerCore.Types
import Extracted.SandboxControllerCore.Funs

namespace Proofs.Units.ControllerCore.AccessGate

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.auxiliary
open Extracted.SandboxControllerCore.model

/-- V4 write admission gate: `handle_file_write` strictly rejects any write when the sandbox
is in `Phase.Pausing`, `Phase.Paused`, or any non-`Running` phase, preventing new concurrent
writes after `Unload` enters `Pausing`. -/
@[qedup.spec id := "handle_file_write_rejects_non_running", root := "sandbox_controller_core::auxiliary::handle_file_write"]
def HandleFileWriteRejectsNonRunning : Prop :=
  ∀ (w : World) (actor : Actor) (sid : ids.SandboxId) (gen : Std.U64) (rec : SandboxRecord),
    store.Store.get ids.SandboxId.Insts.CoreCmpPartialEqSandboxId w.sandboxes sid = ok (some rec) →
    rec.phase ≠ Phase.Running →
    handle_file_write w actor sid gen = ok (core.result.Result.Err AuxiliaryReject.WrongPhase)

/-- V4 write admission gate: `handle_file_write` strictly rejects any write whose generation
differs from the sandbox's current generation, preventing stale pre-pause writers from
mutating a restored generation. -/
@[qedup.spec id := "handle_file_write_rejects_wrong_generation", root := "sandbox_controller_core::auxiliary::handle_file_write"]
def HandleFileWriteRejectsWrongGeneration : Prop :=
  ∀ (w : World) (actor : Actor) (sid : ids.SandboxId) (gen : Std.U64) (rec : SandboxRecord),
    store.Store.get ids.SandboxId.Insts.CoreCmpPartialEqSandboxId w.sandboxes sid = ok (some rec) →
    rec.phase = Phase.Running →
    gen ≠ rec.generation →
    handle_file_write w actor sid gen = ok (core.result.Result.Err AuxiliaryReject.WrongGeneration)

end Proofs.Units.ControllerCore.AccessGate
