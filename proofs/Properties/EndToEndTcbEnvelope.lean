import Qedup
import Proofs.Models.LifecycleKernel
import Proofs.Properties.SystemCompositionV9
import Proofs.Contracts.HostExecution.ScContracts
import Proofs.Contracts.CenterStore.RedisBoundary
import Proofs.Contracts.ControllerService.SqliteBoundary
import Proofs.Contracts.ControllerService.DeltaBoxNoOp

/-!
# V9 End-to-End TCB Boundary Envelope (`EndToEndTcbEnvelope`)

Explicitly links the pure `L3:KernelProved` control-plane master theorem
(`Proofs.Properties.SystemCompositionV9.V9SystemCompositionMaster`) to all 14 external TCB
boundary contracts (`S-C1..S-C6` host/KVM execution, Redis CAS/AOF/flock, SQLite ACID,
and 4 DeltaBox kernel-mode no-op hooks) so `qedup bounds` exposes the exact trust tree
with zero hidden assumptions while keeping `V9SystemCompositionMaster` cleanly at pure L3.
-/

namespace Proofs.Properties.EndToEndTcbEnvelope

open Proofs.Models.LifecycleKernel
open Proofs.Properties.SystemCompositionV9
open Proofs.Contracts.HostExecution
open Proofs.Contracts.CenterStore
open Proofs.Contracts.ControllerService

/-- End-to-end pause/unload → crash-restart → restore safety theorem parameterized explicitly
over all 14 TCB external boundary contracts so `qedup bounds` reports the complete trust tree. -/
@[qedup.property id := "v9_end_to_end_with_tcb_boundaries",
  uses := [
    "prop:system_composition_v9#v9_system_composition_master"
  ],
  stack := "pure_lean"]
def V9EndToEndWithTcbBoundaries : Prop :=
  ∀ {S W : Type}
    {captureSnapshot : Nat → Nat → Prop} [Sc1FreezeCaptureContract captureSnapshot]
    {sealedDigest : Nat → Nat → Prop} [Sc2ImmutableBundleContract sealedDigest]
    {loadedExecuting : Nat → Bool} [Sc3LoadPausedInactiveContract loadedExecuting]
    {stopReceipt : Nat → Bool → Prop} [Sc4ExactStopContract stopReceipt]
    {deleteMaterial : Nat → Bool → Prop} [Sc5SafeDeletionContract deleteMaterial]
    {activated : Nat → Nat → Prop} [Sc6SingleActivationContract activated]
    {cas : S → Nat → Nat → S → Bool} [RedisCasAtomicContract S cas]
    {committed durableAfterRestart : Nat → Prop} [RedisDurabilityContract committed durableAfterRestart]
    {holdsLease : Nat → Prop} [WriterLeaseFlockContract holdsLease]
    {sqliteCommit : W → W → Bool} {sqlitePersisted : W → Prop}
      [SqliteWorldTransactionContract W sqliteCommit sqlitePersisted]
    {dbRec dbWin dbRet dbSave : Nat → Bool}
      [DeltaBoxRecordingNoOpContract dbRec]
      [DeltaBoxWindowNoOpContract dbWin]
      [DeltaBoxNativeRetirementNoOpContract dbRet]
      [DeltaBoxBoundedSaveExitNoOpContract dbSave],
    V9SystemCompositionMaster ∧
    (∀ s s', KernelSafe s → KernelStep s s' → KernelSafe s') ∧
    (∀ cap d1 d2, sealedDigest cap d1 → sealedDigest cap d2 → d1 = d2) ∧
    (∀ vm exited, stopReceipt vm exited → exited = true) ∧
    (∀ ver, committed ver → durableAfterRestart ver) ∧
    (∀ cap vm1 vm2, activated cap vm1 → activated cap vm2 → vm1 = vm2) ∧
    (∀ cap pinsClosed, deleteMaterial cap pinsClosed → pinsClosed = true) ∧
    (∀ before after, sqliteCommit before after = true → sqlitePersisted after)

@[qedup.proof of := V9EndToEndWithTcbBoundaries]
theorem v9_end_to_end_with_tcb_boundaries_ok : V9EndToEndWithTcbBoundaries := by
  intro S W captureSnapshot _ sealedDigest _ loadedExecuting _ stopReceipt _
    deleteMaterial _ activated _ cas _ committed durableAfterRestart _
    holdsLease _ sqliteCommit sqlitePersisted _ dbRec dbWin dbRet dbSave _ _ _ _
  refine ⟨v9_system_composition_master_ok, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro s s' hSafe hStep
    exact ⟨lc_g1_state_continuity_ok s s' hSafe hStep,
           lc_g2_unique_execution_ok s s' hSafe hStep,
           lc_g3_safe_material_retention_ok s s' hSafe hStep⟩
  · exact Sc2ImmutableBundleContract.digest_deterministic
  · exact Sc4ExactStopContract.stopped_implies_exited
  · exact RedisDurabilityContract.committed_survives_restart
  · exact Sc6SingleActivationContract.unique_vm_per_activation
  · exact Sc5SafeDeletionContract.no_live_readers_on_delete
  · exact SqliteWorldTransactionContract.atomic_commit

end Proofs.Properties.EndToEndTcbEnvelope
