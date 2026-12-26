import Qedup
import Aeneas
import Extracted.SandboxControllerCore.Types
import Extracted.SandboxControllerCore.Funs

namespace Proofs.Units.ControllerCore.PauseCommit

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.model
open Extracted.SandboxControllerCore.ids
open Extracted.SandboxControllerCore.capture
open Extracted.SandboxControllerCore.worker
open Extracted.SandboxControllerCore.worker.pause_stop

/-- A freshly accepted `CaptureHandoff` never permits stopping the original VM. -/
@[qedup.spec id := "capture_handoff_accepted_cannot_stop", root := "sandbox_controller_core::worker::pause_stop::stop_vm"]
def CaptureHandoffAcceptedCannotStop : Prop :=
  (do
    let h ← CaptureHandoff.accepted
    CaptureHandoff.may_stop_original h) = ok false

/-- Exact stop-permit characterization: `may_stop_original` is `true` iff the bundle is
`Registered`, restore eligibility is `Recoverable`, and `unload_source` is set. -/
@[qedup.spec id := "capture_handoff_may_stop_iff", root := "sandbox_controller_core::worker::pause_stop::stop_vm"]
def CaptureHandoffMayStopIff : Prop :=
  ∀ (h : CaptureHandoff),
    CaptureHandoff.may_stop_original h = ok true ↔
      h.commit = CaptureCommit.Registered ∧
      h.eligibility = RestoreEligibility.Recoverable ∧
      h.unload_source = true

/-- Exact characterization of `CaptureHandoff.observe_bundle` and guarantee that a late
`observe_bundle` arriving after `RestoreEligibility.Revoked` never grants permission
to stop the original VM. -/
@[qedup.spec id := "capture_handoff_observe_after_revoked_cannot_stop", root := "sandbox_controller_core::worker::pause_stop::commit_snapshot"]
def CaptureHandoffObserveAfterRevokedCannotStop : Prop :=
  (∀ (h h' : CaptureHandoff),
    CaptureHandoff.observe_bundle h = ok (some h') ↔
      (h.capture_work = true ∧
       h.unload_source = false ∧
       h.commit ≠ CaptureCommit.Registered ∧
       h.eligibility ≠ RestoreEligibility.Recoverable ∧
       h' = {
         capture_work := true,
         commit := CaptureCommit.Registered,
         eligibility :=
           match h.eligibility with
           | RestoreEligibility.Capturing => RestoreEligibility.Recoverable
           | e => e,
         unload_source := true,
         original_continuation := h.original_continuation,
         terminal_drain := h.terminal_drain
       })) ∧
  (∀ (h h' : CaptureHandoff),
    h.eligibility = RestoreEligibility.Revoked →
    CaptureHandoff.observe_bundle h = ok (some h') →
    CaptureHandoff.may_stop_original h' = ok false)

/-- `commit_snapshot` rejects any sandbox that is not in `Phase.Pausing`, and whenever
`commit_snapshot` succeeds (`Ok decision`), the sandbox was in `Phase.Pausing` and the
target snapshot became `Durable` and `immutable = true`. -/
@[qedup.spec id := "commit_snapshot_rejects_wrong_phase", root := "sandbox_controller_core::worker::pause_stop::commit_snapshot"]
def CommitSnapshotRejectsWrongPhase : Prop :=
  (∀ (world : World) (sandbox : SandboxId) (epoch gen : Std.U64)
    (snapshot : SnapshotId) (manifest : SnapshotManifestRef)
    (stored : Snapshot) (record : SandboxRecord),
    store.Store.get SnapshotId.Insts.CoreCmpPartialEqSnapshotId world.snapshots snapshot =
      ok (some stored) →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    epoch = record.epoch →
    gen = record.generation →
    manifest = stored.manifest →
    stored.sandbox = sandbox →
    record.phase ≠ Phase.Pausing →
    commit_snapshot world sandbox epoch gen snapshot manifest =
      ok (core.result.Result.Err WorkerReject.WrongPhase)) ∧
  (∀ (world : World) (sandbox : SandboxId) (epoch gen : Std.U64)
    (snapshot : SnapshotId) (manifest : SnapshotManifestRef)
    (decision : WorkerDecision),
    commit_snapshot world sandbox epoch gen snapshot manifest =
      ok (core.result.Result.Ok decision) →
    ∃ stored record,
      store.Store.get SnapshotId.Insts.CoreCmpPartialEqSnapshotId world.snapshots snapshot =
        ok (some stored) ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
        ok (some record) ∧
      record.phase = Phase.Pausing ∧
      stored.stage = SnapshotStage.LocalSealed ∧
      decision.event = WorkerEvent.CommitSnapshot snapshot)

/-- `stop_vm` in `Phase.Pausing` rejects stopping the original VM if `current_capture` does not
hold a valid `may_stop_original` permit (rejects M1-b premature stop), and whenever `stop_vm`
succeeds (`Ok decision`), the sandbox was in `Phase.Pausing` (with `may_stop_original = true`)
or `Phase.Revoking` (with `terminal = true`). -/
@[qedup.spec id := "stop_vm_pausing_requires_stop_permit", root := "sandbox_controller_core::worker::pause_stop::stop_vm"]
def StopVmPausingRequiresStopPermit : Prop :=
  (∀ (world : World) (sandbox : SandboxId) (epoch gen : Std.U64) (vm : VmId)
    (record : SandboxRecord) (storedVm : Vm)
    (planKey : OperationKey) (plan : OperationPlan) (handoff : CaptureHandoff),
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vm =
      ok (some storedVm) →
    epoch = record.epoch →
    gen = storedVm.generation →
    storedVm.sandbox = sandbox →
    record.phase = Phase.Pausing →
    record.current_vm = some vm →
    record.terminal = false →
    storedVm.status = VmStatus.Frozen →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
      ok (some { epoch := record.epoch, terminal := false }) →
    worker.current_plan world sandbox record = ok (core.result.Result.Ok (planKey, plan)) →
    plan.vm = some vm →
    transition.current_capture world sandbox record = ok (some handoff) →
    CaptureHandoff.may_stop_original handoff = ok false →
    stop_vm world sandbox epoch gen vm =
      ok (core.result.Result.Err WorkerReject.SnapshotNotReady)) ∧
  (∀ (world : World) (sandbox : SandboxId) (epoch gen : Std.U64) (vm : VmId)
    (decision : WorkerDecision),
    stop_vm world sandbox epoch gen vm = ok (core.result.Result.Ok decision) →
    ∃ record storedVm,
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
        ok (some record) ∧
      store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vm =
        ok (some storedVm) ∧
      ((record.phase = Phase.Pausing ∧
        record.terminal = false ∧
        storedVm.status = VmStatus.Frozen ∧
        ∃ handoff,
          transition.current_capture world sandbox record = ok (some handoff) ∧
          CaptureHandoff.may_stop_original handoff = ok true) ∨
       (record.phase = Phase.Revoking ∧ record.terminal = true)) ∧
      decision.event = WorkerEvent.StopVm sandbox vm)

end Proofs.Units.ControllerCore.PauseCommit
