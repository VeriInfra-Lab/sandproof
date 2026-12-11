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

/-- A late `observe_bundle` arriving after `RestoreEligibility.Revoked` never grants permission
to stop the original VM. -/
@[qedup.spec id := "capture_handoff_observe_after_revoked_cannot_stop", root := "sandbox_controller_core::worker::pause_stop::commit_snapshot"]
def CaptureHandoffObserveAfterRevokedCannotStop : Prop :=
  ∀ (h h' : CaptureHandoff),
    h.eligibility = RestoreEligibility.Revoked →
    CaptureHandoff.observe_bundle h = ok (some h') →
    CaptureHandoff.may_stop_original h' = ok false

/-- `commit_snapshot` rejects any sandbox that is not in `Phase.Pausing`. -/
@[qedup.spec id := "commit_snapshot_rejects_wrong_phase", root := "sandbox_controller_core::worker::pause_stop::commit_snapshot"]
def CommitSnapshotRejectsWrongPhase : Prop :=
  ∀ (world : World) (sandbox : SandboxId) (epoch gen : Std.U64)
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
      ok (core.result.Result.Err WorkerReject.WrongPhase)

/-- `stop_vm` in `Phase.Pausing` rejects stopping the original VM if `current_capture` does not
hold a valid `may_stop_original` permit (rejects M1-b premature stop). -/
@[qedup.spec id := "stop_vm_pausing_requires_stop_permit", root := "sandbox_controller_core::worker::pause_stop::stop_vm"]
def StopVmPausingRequiresStopPermit : Prop :=
  ∀ (world : World) (sandbox : SandboxId) (epoch gen : Std.U64) (vm : VmId)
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
      ok (core.result.Result.Err WorkerReject.SnapshotNotReady)

end Proofs.Units.ControllerCore.PauseCommit
