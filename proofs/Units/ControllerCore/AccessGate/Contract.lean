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
differs from the sandbox's current generation (when non-terminal and `Running`), preventing
stale pre-pause writers from mutating a restored generation. -/
@[qedup.spec id := "handle_file_write_rejects_wrong_generation", root := "sandbox_controller_core::auxiliary::handle_file_write"]
def HandleFileWriteRejectsWrongGeneration : Prop :=
  ∀ (w : World) (actor : Actor) (sid : ids.SandboxId) (gen : Std.U64) (rec : SandboxRecord),
    store.Store.get ids.SandboxId.Insts.CoreCmpPartialEqSandboxId w.sandboxes sid = ok (some rec) →
    rec.phase = Phase.Running →
    rec.terminal = false →
    gen ≠ rec.generation →
    handle_file_write w actor sid gen = ok (core.result.Result.Err AuxiliaryReject.WrongGeneration)

/-- V4 read admission gate: `handle_file_read` strictly rejects any sandbox whose phase is not
`Phase.Running` or whose `terminal` flag is `true` with `WrongPhase`, even if stale effective
authority remains present. -/
@[qedup.spec id := "handle_file_read_rejects_non_running_or_terminal", root := "sandbox_controller_core::auxiliary::handle_file_read"]
def HandleFileReadRejectsNonRunningOrTerminal : Prop :=
  ∀ (w : World) (actor : Actor) (sid : ids.SandboxId) (gen : Std.U64) (rec : SandboxRecord),
    store.Store.get ids.SandboxId.Insts.CoreCmpPartialEqSandboxId w.sandboxes sid = ok (some rec) →
    (rec.phase ≠ Phase.Running ∨ rec.terminal = true) →
    handle_file_read w actor sid gen = ok (core.result.Result.Err AuxiliaryReject.WrongPhase)

/-- V4 write admission gate: `handle_file_write` strictly rejects any sandbox whose phase is not
`Phase.Running` or whose `terminal` flag is `true` with `WrongPhase`, even if stale effective
authority remains present. -/
@[qedup.spec id := "handle_file_write_rejects_non_running_or_terminal", root := "sandbox_controller_core::auxiliary::handle_file_write"]
def HandleFileWriteRejectsNonRunningOrTerminal : Prop :=
  ∀ (w : World) (actor : Actor) (sid : ids.SandboxId) (gen : Std.U64) (rec : SandboxRecord),
    store.Store.get ids.SandboxId.Insts.CoreCmpPartialEqSandboxId w.sandboxes sid = ok (some rec) →
    (rec.phase ≠ Phase.Running ∨ rec.terminal = true) →
    handle_file_write w actor sid gen = ok (core.result.Result.Err AuxiliaryReject.WrongPhase)

/-- V4 execution admission gate: `handle_exec` strictly rejects any sandbox whose phase is not
`Phase.Running` or whose `terminal` flag is `true` with `WrongPhase`, even if stale effective
authority remains present. -/
@[qedup.spec id := "handle_exec_rejects_non_running_or_terminal", root := "sandbox_controller_core::auxiliary::handle_exec"]
def HandleExecRejectsNonRunningOrTerminal : Prop :=
  ∀ (w : World) (actor : Actor) (sid : ids.SandboxId) (vm : ids.VmId) (rec : SandboxRecord),
    store.Store.get ids.SandboxId.Insts.CoreCmpPartialEqSandboxId w.sandboxes sid = ok (some rec) →
    (rec.phase ≠ Phase.Running ∨ rec.terminal = true) →
    handle_exec w actor sid vm = ok (core.result.Result.Err AuxiliaryReject.WrongPhase)

/-- V4 ingress admission gate: `handle_ingress` strictly rejects any sandbox whose phase is not
`Phase.Running` or whose `terminal` flag is `true` with `WrongPhase`, even if stale effective
authority remains present. -/
@[qedup.spec id := "handle_ingress_rejects_non_running_or_terminal", root := "sandbox_controller_core::auxiliary::handle_ingress"]
def HandleIngressRejectsNonRunningOrTerminal : Prop :=
  ∀ (w : World) (actor : Actor) (sid : ids.SandboxId) (vm : ids.VmId)
    (slot : ids.NetSlotId) (rec : SandboxRecord),
    store.Store.get ids.SandboxId.Insts.CoreCmpPartialEqSandboxId w.sandboxes sid = ok (some rec) →
    (rec.phase ≠ Phase.Running ∨ rec.terminal = true) →
    handle_ingress w actor sid vm slot = ok (core.result.Result.Err AuxiliaryReject.WrongPhase)

/-- V4 egress admission gate: `egress_admission_gate` (called at entry to `handle_egress`)
strictly rejects any sandbox whose phase is not `Phase.Running` or whose `terminal` flag is
`true` with `WrongPhase`, even if stale effective authority remains present. -/
@[qedup.spec id := "handle_egress_rejects_non_running_or_terminal", root := "sandbox_controller_core::auxiliary::egress_admission_gate"]
def HandleEgressRejectsNonRunningOrTerminal : Prop :=
  ∀ (w : World) (sid : ids.SandboxId) (vm : ids.VmId) (slot : ids.NetSlotId)
    (rec : SandboxRecord),
    store.Store.get ids.SandboxId.Insts.CoreCmpPartialEqSandboxId w.sandboxes sid = ok (some rec) →
    (rec.phase ≠ Phase.Running ∨ rec.terminal = true) →
    egress_admission_gate w sid vm slot = ok (core.result.Result.Err AuxiliaryReject.WrongPhase)

end Proofs.Units.ControllerCore.AccessGate
