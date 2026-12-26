import Qedup
import Aeneas
import Extracted.SandproofCenterCore.Types
import Extracted.SandproofCenterCore.Funs

namespace Proofs.Units.CenterCore.Leaf

open Aeneas Aeneas.Std Result
open Extracted.SandproofCenterCore
open Extracted.SandproofCenterCore.model
open Extracted.SandproofCenterCore.lifecycle
open Extracted.SandproofCenterCore.lifecycle.resume

/-- Replaying an operation record with the exact original submission returns the saved intent. -/
@[qedup.spec id := "replay_operation_idempotent", root := "sandproof_center_core::lifecycle::replay_operation"]
def ReplayOperationIdempotent : Prop :=
  ∀ (record : LifecycleOperationRecord) (submission : LifecycleSubmission),
    record.submission = submission →
    replay_operation record submission = ok (core.result.Result.Ok record.intent)

/-- Reusing an operation key with any differing submission field is rejected with `Conflict`. -/
@[qedup.spec id := "replay_operation_rejects_conflict", root := "sandproof_center_core::lifecycle::replay_operation"]
def ReplayOperationRejectsConflict : Prop :=
  ∀ (record : LifecycleOperationRecord) (submission : LifecycleSubmission),
    record.submission ≠ submission →
    replay_operation record submission = ok (core.result.Result.Err DecisionError.Conflict)

/-- Exact characterization of `running_incarnation` across all 5 `LifecycleOperation` variants. -/
@[qedup.spec id := "running_incarnation_characterization", root := "sandproof_center_core::lifecycle::resume::running_incarnation"]
def RunningIncarnationCharacterization : Prop :=
  (∀ cb inc,
    running_incarnation (sandproof_protocol.lifecycle.request.LifecycleOperation.Create cb inc) =
      ok (some inc)) ∧
  (∀ src cap target digest,
    running_incarnation (sandproof_protocol.lifecycle.request.LifecycleOperation.Resume src cap target digest) =
      ok (some target)) ∧
  (∀ inc delta flag,
    running_incarnation (sandproof_protocol.lifecycle.request.LifecycleOperation.Renew inc delta flag) =
      ok (some inc)) ∧
  (∀ src cap,
    running_incarnation (sandproof_protocol.lifecycle.request.LifecycleOperation.Unload src cap) =
      ok none) ∧
  (running_incarnation sandproof_protocol.lifecycle.request.LifecycleOperation.Destroy = ok none)

/-- Once `resume_state_lost` is recorded on the latest operation, `sandbox_phase_of` always projects
`SessionPhase.StateLost` (never silently falls back to `Unloaded` or `Running`). -/
@[qedup.spec id := "sandbox_phase_state_lost_dominates", root := "sandproof_center_core::lifecycle::sandbox_phase_of"]
def SandboxPhaseStateLostDominates : Prop :=
  ∀ (op : LifecycleOperationRecord) (released : Bool),
    op.resume_state_lost = true →
    sandbox_phase_of (some op) released = ok SessionPhase.StateLost

/-- Exact phase projection for a non-lost `Unload` operation across `Unloaded`,
`OriginalContinued`, and `none` outcomes. -/
@[qedup.spec id := "sandbox_phase_unload_variants", root := "sandproof_center_core::lifecycle::sandbox_phase_of"]
def SandboxPhaseUnloadVariants : Prop :=
  ∀ (op : LifecycleOperationRecord) (src : sandproof_protocol.lifecycle.identity.IncarnationId)
    (cap : sandproof_protocol.lifecycle.identity.CaptureId) (released : Bool),
    op.resume_state_lost = false →
    op.intent.request.operation =
      sandproof_protocol.lifecycle.request.LifecycleOperation.Unload src cap →
    op.running = none →
    (∀ req facts,
      op.unloaded = some ⟨req, sandproof_protocol.lifecycle.unload.UnloadOutcome.Unloaded facts⟩ →
      sandbox_phase_of (some op) released = ok SessionPhase.Unloaded) ∧
    (∀ req facts,
      op.unloaded = some ⟨req, sandproof_protocol.lifecycle.unload.UnloadOutcome.OriginalContinued facts⟩ →
      sandbox_phase_of (some op) released = ok SessionPhase.Running) ∧
    (op.unloaded = none →
      sandbox_phase_of (some op) released = ok SessionPhase.Unloading)

/-- Exact exhaustive characterization of `sandbox_phase_of` across `none`, `resume_state_lost`,
and all 5 `LifecycleOperation` variants (`Create`, `Renew`, `Resume`, `Unload`, `Destroy`). -/
@[qedup.spec id := "sandbox_phase_of_exhaustive", root := "sandproof_center_core::lifecycle::sandbox_phase_of"]
def SandboxPhaseOfExhaustive : Prop :=
  (∀ released : Bool,
    sandbox_phase_of none released = ok SessionPhase.Creating) ∧
  (∀ (op : LifecycleOperationRecord) (released : Bool),
    op.resume_state_lost = true →
    sandbox_phase_of (some op) released = ok SessionPhase.StateLost) ∧
  (∀ (op : LifecycleOperationRecord) (released : Bool),
    op.resume_state_lost = false →
    (∀ cb inc facts,
      op.intent.request.operation =
        sandproof_protocol.lifecycle.request.LifecycleOperation.Create cb inc →
      op.running = some facts →
      sandbox_phase_of (some op) released = ok SessionPhase.Running) ∧
    (∀ cb inc,
      op.intent.request.operation =
        sandproof_protocol.lifecycle.request.LifecycleOperation.Create cb inc →
      op.running = none →
      sandbox_phase_of (some op) released = ok SessionPhase.Creating) ∧
    (∀ inc delta flag facts,
      op.intent.request.operation =
        sandproof_protocol.lifecycle.request.LifecycleOperation.Renew inc delta flag →
      op.running = some facts →
      sandbox_phase_of (some op) released = ok SessionPhase.Running) ∧
    (∀ inc delta flag,
      op.intent.request.operation =
        sandproof_protocol.lifecycle.request.LifecycleOperation.Renew inc delta flag →
      op.running = none →
      sandbox_phase_of (some op) released = ok SessionPhase.Renewing) ∧
    (∀ src cap target digest facts,
      op.intent.request.operation =
        sandproof_protocol.lifecycle.request.LifecycleOperation.Resume src cap target digest →
      op.running = some facts →
      sandbox_phase_of (some op) released = ok SessionPhase.Running) ∧
    (∀ src cap target digest,
      op.intent.request.operation =
        sandproof_protocol.lifecycle.request.LifecycleOperation.Resume src cap target digest →
      op.running = none →
      sandbox_phase_of (some op) released = ok SessionPhase.Resuming) ∧
    (op.intent.request.operation =
        sandproof_protocol.lifecycle.request.LifecycleOperation.Destroy →
      released = true →
      sandbox_phase_of (some op) released = ok SessionPhase.Cleaned) ∧
    (op.intent.request.operation =
        sandproof_protocol.lifecycle.request.LifecycleOperation.Destroy →
      released = false →
      sandbox_phase_of (some op) released = ok SessionPhase.Terminating) ∧
    (∀ src cap,
      op.intent.request.operation =
        sandproof_protocol.lifecycle.request.LifecycleOperation.Unload src cap →
      ((∀ facts, op.running = some facts →
          sandbox_phase_of (some op) released = ok SessionPhase.Running) ∧
       (op.running = none →
        (∀ req facts,
          op.unloaded = some ⟨req, sandproof_protocol.lifecycle.unload.UnloadOutcome.OriginalContinued facts⟩ →
          sandbox_phase_of (some op) released = ok SessionPhase.Running) ∧
        (∀ req facts,
          op.unloaded = some ⟨req, sandproof_protocol.lifecycle.unload.UnloadOutcome.Unloaded facts⟩ →
          sandbox_phase_of (some op) released = ok SessionPhase.Unloaded) ∧
        (∀ req,
          op.unloaded = some ⟨req, sandproof_protocol.lifecycle.unload.UnloadOutcome.Pending⟩ →
          sandbox_phase_of (some op) released = ok SessionPhase.Unloading) ∧
        (op.unloaded = none →
          sandbox_phase_of (some op) released = ok SessionPhase.Unloading)))))

/-- `normalized_renewal_end` never panics and always equals
`min (now_ms + seconds * 1000) maximum_ms` (without 64-bit overflow or wrap). -/
@[qedup.spec id := "normalized_renewal_end_clamped", root := "sandproof_center_core::lifecycle::normalized_renewal_end"]
def NormalizedRenewalEndClamped : Prop :=
  ∀ (now_ms seconds maximum_ms : Std.U64),
    ∃ res : Std.U64,
      normalized_renewal_end now_ms seconds maximum_ms = ok res ∧
      res.val = min (now_ms.val + seconds.val * 1000) maximum_ms.val

end Proofs.Units.CenterCore.Leaf
