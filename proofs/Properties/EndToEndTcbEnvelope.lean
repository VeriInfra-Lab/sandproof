import Qedup
import Aeneas
import Proofs.Models.LifecycleKernel
import Proofs.Properties.SystemCompositionV9
import Proofs.Properties.SystemRefinement.Contract
import Proofs.Contracts.HostExecution.ScContracts
import Proofs.Contracts.HostExecution.Mode2Contracts
import Proofs.Contracts.CenterStore.RedisBoundary
import Proofs.Contracts.ControllerService.SqliteBoundary

/-!
# V9 End-to-End TCB Refinement Envelope (`EndToEndTcbEnvelope`)

Links the pure `L3:KernelProved` control-plane, runtime-decision, DeltaBox-guard, Mode 2
isolation, and state-machine stuttering refinement kernel (`SystemCompositionV9` +
`SystemRefinement`) to ONLY the **12 pure external OS/VMM/DB/crypto primitive contracts**:
- **Mode 1 (10 pure external primitives)**: V6 `S-C1..S-C6` (Firecracker 1.16.1, Linux `pidfd_*`,
  XFS `FICLONE`/`unlinkat`, SHA-256/Merkle4M), V2 Redis CAS/AOF & `flock` (3), V5 SQLite WAL ACID (1).
- **Mode 2 (2 pure external primitives)**: Linux mount/pid/user namespace isolation and Btrfs
  COW subvolume isolation (`Mode2Contracts`).

Zero `.manual` or `.unmodeled` Rust placeholders remain: all 4 `DeltaBoxNoOp` hooks are discharged
by real `L3:KernelProved` Rust proofs (`ControllerService/DeltaBoxGuard`), and `CenterCore`
validity/quota/selection guards are discharged at `L3:KernelProved` (`CenterCore/ValidityProof`).
-/

namespace Proofs.Properties.EndToEndTcbEnvelope

open Aeneas Aeneas.Std Result
open Proofs.Models.LifecycleKernel
open Proofs.Properties.SystemCompositionV9
open Proofs.Properties.SystemRefinement
open Proofs.Contracts.HostExecution
open Proofs.Contracts.CenterStore
open Proofs.Contracts.ControllerService

/-- End-to-end concrete transition system parameterized explicitly over ONLY the 10 Mode 1
external OS/VMM/DB primitive contracts (`S-C1..S-C6`, Redis 3, SQLite 1). -/
inductive ConcreteTcbStep
    {S W : Type}
    {captureSnapshot : Nat → Nat → Prop} [Sc1FreezeCaptureContract captureSnapshot]
    {sealedDigestRel : Nat → Nat → Prop} [Sc2ImmutableBundleContract sealedDigestRel]
    {loadedExecuting : Nat → Bool} [Sc3LoadPausedInactiveContract loadedExecuting]
    {stopReceipt : Nat → Bool → Prop} [Sc4ExactStopContract stopReceipt]
    {deleteMaterial : Nat → Bool → Prop} [Sc5SafeDeletionContract deleteMaterial]
    {activated : Nat → Nat → Prop} [Sc6SingleActivationContract activated]
    {cas : S → Nat → Nat → S → Bool} [RedisCasAtomicContract S cas]
    {redisCommitted redisDurable : Nat → Prop} [RedisDurabilityContract redisCommitted redisDurable]
    {holdsLease : Nat → Prop} [WriterLeaseFlockContract holdsLease]
    {sqliteCommit : W → W → Bool} {sqlitePersisted : W → Prop}
      [SqliteWorldTransactionContract W sqliteCommit sqlitePersisted] :
    ConcreteWorld → ConcreteWorld → Prop where
  | beginPause (w : ConcreteWorld) (vm : CoreVmId) (h0 : CoreCaptureHandoff) :
      w.record.phase = .Running →
      w.record.current_vm = some vm →
      Extracted.SandboxControllerCore.capture.CaptureHandoff.accepted = ok h0 →
      ConcreteTcbStep w
        { w with
          record := { w.record with phase := .Pausing }
          handoff := h0
          drainPending := true
          routesDropped := false
          sessionPhase := .Unloading }

  | pauseFailContinue (w : ConcreteWorld) (vm : CoreVmId) (nextWorld : CoreWorld)
      (op : CoreOperation) (failure : CoreFailureKind) (h' : CoreCaptureHandoff) :
      w.record.phase = .Pausing →
      w.record.current_vm = some vm →
      op.kind = .Pause →
      Extracted.SandboxControllerCore.transition.begin_compensation
        w.coreWorld w.sandboxId w.record op failure = ok nextWorld →
      w.handoff.commit ≠ .Registered →
      Extracted.SandboxControllerCore.capture.CaptureHandoff.ordinary_failure w.handoff = ok h' →
      ConcreteTcbStep w
        { w with
          coreWorld := nextWorld
          record :=
            { w.record with
              phase := .Running
              desired := .Closed }
          handoff := h'
          drainPending := false
          routesDropped := false
          sessionPhase := .Running }

  | pauseCommitAndUnload (w : ConcreteWorld) (vm : CoreVmId)
      (capId : CoreSnapshotId) (manifest : CoreManifestRef) (digest : Nat)
      (watchesOk branchesOk hostOk ctxOk branchesStillOk : Bool)
      (leaseSc : Option Std.Usize) (opId : SvcOperationId) (svcPlan : SvcOperationPlan)
      (facts : CenterUnloadedFacts) (ps pe pm psd acc nowMs : Std.U64)
      (exited : Bool) (redisBefore redisAfter : S) (nextVer : Nat) (sqlBefore sqlAfter : W) :
      w.record.phase = .Pausing →
      w.record.current_vm = some vm →
      w.centerFenced = false →
      Extracted.SandproofCenterStore.store.permits_commit_start w.centerFenced =
        ok (core.result.Result.Ok ()) →
      Extracted.SandproofControllerService.application.coordinator.lifecycle_unload.decide_pre_freeze_drain
        .Pausing watchesOk leaseSc branchesOk hostOk ctxOk branchesStillOk =
        ok .ProceedToFreeze →
      Extracted.SandboxControllerCore.capture.CaptureHandoff.may_stop_original w.handoff = ok true →
      Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.full.unloaded.row_ready_for_unloaded
        (toSvcRecord { w.record with
          phase := .Paused
          current_vm := none
          durable_snapshot := some ⟨capId, manifest⟩ })
        opId svcPlan = ok true →
      Extracted.SandproofCenterCore.lifecycle.unloaded.unload_outcome_lifetime_valid
        (.Unloaded facts) ps pe pm psd acc nowMs = ok true →
      -- External OS/VMM/DB boundary checks
      captureSnapshot vm.val capId.val →
      sealedDigestRel capId.val digest →
      stopReceipt vm.val exited →
      cas redisBefore w.centerVersion nextVer redisAfter = true →
      redisCommitted nextVer →
      sqliteCommit sqlBefore sqlAfter = true →
      ConcreteTcbStep w
        { w with
          record :=
            { w.record with
              phase := .Paused
              current_vm := none
              durable_snapshot := some ⟨capId, manifest⟩ }
          claim := { w.claim with activation := none, material_use := true }
          drainPending := false
          routesDropped := true
          materialPhase := .Held
          openPins := w.openPins + 1
          successorAdopted := false
          sessionPhase := .Unloaded
          centerVersion := nextVer
          durableVersion := nextVer
          sealedDigest := some digest
          vmExited := exited }

  | resumeActivate (w : ConcreteWorld) (capSrc : CoreRestoreSource)
      (resumeReq : SvcResumeRequest) (targetSnap : Option SvcRestoreSource)
      (action : SvcWorkAction) (s : SvcSandboxId) (e g : Std.U64) (newVm : SvcVmId)
      (terminating hasUnloaded nodeReachable : Bool)
      (sampled endAt maxEnd nowMs : Std.U64) (opCount opsLimit : Std.Usize)
      (resumeVm clockRt netEmpty : Bool) :
      w.record.phase = .Paused →
      w.record.durable_snapshot = some capSrc →
      Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.restore.permits_resume_claim
        w.claim resumeReq (toSvcRecord w.record) targetSnap = ok true →
      action.command.logical.command = .ActivateVm s e g newVm →
      Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.restore.decide_activation_claim
        w.claim action = ok .RecordNew →
      Extracted.SandproofCenterCore.lifecycle.resume.permits_resume_admission
        w.sessionPhase terminating hasUnloaded sampled endAt maxEnd nowMs
        nodeReachable opCount opsLimit = ok (core.result.Result.Ok ()) →
      Extracted.SandboxRuntime.linux.snapshot_restore.load_request_paused_only
        resumeVm clockRt netEmpty = ok true →
      -- External Firecracker load-paused & single-activation boundary checks
      loadedExecuting newVm.val = false →
      activated capSrc.snapshot.val newVm.val →
      ConcreteTcbStep w
        { w with
          record :=
            { w.record with
              phase := .Running
              current_vm := some newVm
              epoch := e
              generation := g
              restore_from := some capSrc }
          claim := { w.claim with activation := some action }
          sessionPhase := .Running
          vmExited := false }

  | retireSettleMaterial (w : ConcreteWorld)
      (facts : SvcMaterialReleaseFacts) (restored writerAndCleanupClosed : Bool)
      (plan : SvcMaterialRetirementPlan) (settlement : SvcMaterialRetirementSettlement)
      (capId : Nat) (pinsClosed : Bool) :
      Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.retirement.closure.permits_terminal_retirement
        facts restored (toSvcRecord w.record) writerAndCleanupClosed (decide (w.openPins = 0)) =
        ok true →
      -- External S-C5 safe deletion boundary check
      deleteMaterial capId pinsClosed →
      ConcreteTcbStep w
        { w with
          materialPhase := .Settled
          sourceWork :=
            { w.sourceWork with
              retirement := some (.Settled plan settlement)
              material_release := facts } }

  | crashRestartRecovery (w : ConcreteWorld) (reconnected readOk reaffirmed : Bool)
      (sqlState : W) (writerId : Nat) :
      Extracted.SandproofCenterStore.authority.recover_lifts_fence
        reconnected readOk reaffirmed = ok true →
      -- External SQLite + Redis durability + flock lease checks
      sqlitePersisted sqlState →
      redisCommitted w.durableVersion →
      holdsLease writerId →
      ConcreteTcbStep w
        { w with
          centerFenced := false
          centerVersion := w.durableVersion
          drainPending := false
          routesDropped := false }

/-- Reflexive-transitive multi-step execution closure of `ConcreteTcbStep`. -/
inductive ConcreteTcbStar
    {S W : Type}
    {captureSnapshot : Nat → Nat → Prop} [Sc1FreezeCaptureContract captureSnapshot]
    {sealedDigestRel : Nat → Nat → Prop} [Sc2ImmutableBundleContract sealedDigestRel]
    {loadedExecuting : Nat → Bool} [Sc3LoadPausedInactiveContract loadedExecuting]
    {stopReceipt : Nat → Bool → Prop} [Sc4ExactStopContract stopReceipt]
    {deleteMaterial : Nat → Bool → Prop} [Sc5SafeDeletionContract deleteMaterial]
    {activated : Nat → Nat → Prop} [Sc6SingleActivationContract activated]
    {cas : S → Nat → Nat → S → Bool} [RedisCasAtomicContract S cas]
    {redisCommitted redisDurable : Nat → Prop} [RedisDurabilityContract redisCommitted redisDurable]
    {holdsLease : Nat → Prop} [WriterLeaseFlockContract holdsLease]
    {sqliteCommit : W → W → Bool} {sqlitePersisted : W → Prop}
      [SqliteWorldTransactionContract W sqliteCommit sqlitePersisted] :
    ConcreteWorld → ConcreteWorld → Prop where
  | refl (w : ConcreteWorld) : ConcreteTcbStar w w
  | step {w w₁ w₂ : ConcreteWorld} :
      ConcreteTcbStep
        (S := S) (W := W)
        (captureSnapshot := captureSnapshot) (sealedDigestRel := sealedDigestRel)
        (loadedExecuting := loadedExecuting) (stopReceipt := stopReceipt)
        (deleteMaterial := deleteMaterial) (activated := activated)
        (cas := cas) (redisCommitted := redisCommitted) (redisDurable := redisDurable)
        (holdsLease := holdsLease) (sqliteCommit := sqliteCommit) (sqlitePersisted := sqlitePersisted)
        w w₁ →
      ConcreteTcbStar
        (S := S) (W := W)
        (captureSnapshot := captureSnapshot) (sealedDigestRel := sealedDigestRel)
        (loadedExecuting := loadedExecuting) (stopReceipt := stopReceipt)
        (deleteMaterial := deleteMaterial) (activated := activated)
        (cas := cas) (redisCommitted := redisCommitted) (redisDurable := redisDurable)
        (holdsLease := holdsLease) (sqliteCommit := sqliteCommit) (sqlitePersisted := sqlitePersisted)
        w₁ w₂ →
      ConcreteTcbStar w w₂

private theorem concreteTcbStep_to_coreStep
    {S W : Type}
    {captureSnapshot : Nat → Nat → Prop} [Sc1FreezeCaptureContract captureSnapshot]
    {sealedDigestRel : Nat → Nat → Prop} [Sc2ImmutableBundleContract sealedDigestRel]
    {loadedExecuting : Nat → Bool} [Sc3LoadPausedInactiveContract loadedExecuting]
    {stopReceipt : Nat → Bool → Prop} [Sc4ExactStopContract stopReceipt]
    {deleteMaterial : Nat → Bool → Prop} [Sc5SafeDeletionContract deleteMaterial]
    {activated : Nat → Nat → Prop} [Sc6SingleActivationContract activated]
    {cas : S → Nat → Nat → S → Bool} [RedisCasAtomicContract S cas]
    {redisCommitted redisDurable : Nat → Prop} [RedisDurabilityContract redisCommitted redisDurable]
    {holdsLease : Nat → Prop} [WriterLeaseFlockContract holdsLease]
    {sqliteCommit : W → W → Bool} {sqlitePersisted : W → Prop}
      [SqliteWorldTransactionContract W sqliteCommit sqlitePersisted]
    {w w' : ConcreteWorld}
    (hStep : ConcreteTcbStep
      (S := S) (W := W)
      (captureSnapshot := captureSnapshot) (sealedDigestRel := sealedDigestRel)
      (loadedExecuting := loadedExecuting) (stopReceipt := stopReceipt)
      (deleteMaterial := deleteMaterial) (activated := activated)
      (cas := cas) (redisCommitted := redisCommitted) (redisDurable := redisDurable)
      (holdsLease := holdsLease) (sqliteCommit := sqliteCommit) (sqlitePersisted := sqlitePersisted)
      w w') :
    ConcreteCoreStep w w' := by
  cases hStep with
  | beginPause vm h0 hPhase hVm hAcc =>
    exact ConcreteCoreStep.beginPause w vm h0 hPhase hVm hAcc
  | pauseFailContinue vm nextWorld op failure h' hPhase hVm hKind hComp hUnreg hFail =>
    exact ConcreteCoreStep.pauseFailContinue w vm nextWorld op failure h' hPhase hVm hKind hComp hUnreg hFail
  | pauseCommitAndUnload vm capId manifest digest watchesOk branchesOk hostOk ctxOk branchesStillOk
      leaseSc opId svcPlan facts ps pe pm psd acc nowMs exited redisBefore redisAfter nextVer
      sqlBefore sqlAfter hPhase hVm hUnfenced hCommitStart hDrain hStop hRow hLife
      hCap hSeal hStopRec hCas hRedis hSql =>
    have _hCapPos : capId.val > 0 := Sc1FreezeCaptureContract.single_quiesced_cut vm.val capId.val hCap
    have _hDigestDet := Sc2ImmutableBundleContract.digest_deterministic capId.val digest digest hSeal hSeal
    have hExited : exited = true := Sc4ExactStopContract.stopped_implies_exited vm.val exited hStopRec
    have hNextVer : nextVer = w.centerVersion + 1 :=
      RedisCasAtomicContract.version_guard redisBefore w.centerVersion nextVer redisAfter hCas
    have _hDur := @RedisDurabilityContract.committed_survives_restart
      redisCommitted redisDurable _ nextVer hRedis
    have _hSqlPersisted : sqlitePersisted sqlAfter :=
      SqliteWorldTransactionContract.atomic_commit sqlBefore sqlAfter hSql
    subst hExited hNextVer
    exact ConcreteCoreStep.pauseCommitAndUnload w vm capId manifest digest
      watchesOk branchesOk hostOk ctxOk branchesStillOk leaseSc opId svcPlan
      facts ps pe pm psd acc nowMs hPhase hVm hUnfenced hCommitStart hDrain hStop hRow hLife
  | resumeActivate capSrc resumeReq targetSnap action s e g newVm
      terminating hasUnloaded nodeReachable sampled endAt maxEnd nowMs opCount opsLimit
      resumeVm clockRt netEmpty hPhase hSnap hClaim hCmd hAct hAdm hLoad hInactive hActiv =>
    have _hNotExec := @Sc3LoadPausedInactiveContract.not_executing_before_activate
      loadedExecuting _ newVm.val
    have _hUnique := Sc6SingleActivationContract.unique_vm_per_activation
      capSrc.snapshot.val newVm.val newVm.val hActiv hActiv
    exact ConcreteCoreStep.resumeActivate w capSrc resumeReq targetSnap action s e g newVm
      terminating hasUnloaded nodeReachable sampled endAt maxEnd nowMs opCount opsLimit
      resumeVm clockRt netEmpty hPhase hSnap hClaim hCmd hAct hAdm hLoad
  | retireSettleMaterial facts restored writerAndCleanupClosed plan settlement capId pinsClosed
      hRet hDel =>
    have _hPinsClosed : pinsClosed = true :=
      Sc5SafeDeletionContract.no_live_readers_on_delete capId pinsClosed hDel
    exact ConcreteCoreStep.retireSettleMaterial w facts restored writerAndCleanupClosed
      plan settlement hRet
  | crashRestartRecovery reconnected readOk reaffirmed sqlState writerId hRec hSql hRedis hLease =>
    have _hDur := @RedisDurabilityContract.committed_survives_restart
      redisCommitted redisDurable _ w.durableVersion hRedis
    have _hSingle := WriterLeaseFlockContract.single_writer writerId writerId hLease hLease
    exact ConcreteCoreStep.crashRestartRecovery w reconnected readOk reaffirmed hRec

/-- End-to-end Mode 1 + Mode 2 TCB refinement theorem parameterized explicitly over ONLY the 12
pure external OS/VMM/DB/crypto primitive contracts (10 Mode 1 + 2 Mode 2, 0 Rust placeholders),
proving:
1. Full `V9SystemCompositionMaster` (all unit/composition/DeltaBox-guard/refinement L3 proofs);
2. Single-step & arbitrary multi-step trace safety (`ConcreteTcbStep` & `ConcreteTcbStar`)
   refining to `LifecycleKernel` (`LC_G1 ∧ LC_G2 ∧ LC_G3`) across crash-restarts;
3. Mode 2 cross-branch Linux namespace (FS + PID) and Btrfs COW subvolume write isolation. -/
@[qedup.property id := "v9_end_to_end_with_tcb_boundaries",
  uses := [
    "prop:system_composition_v9#v9_system_composition_master",
    "prop:system_refinement#v9_refinement_core_step_simulates_kernel",
    "prop:system_refinement#v9_refinement_core_trace_safety"
  ],
  stack := "pure_lean"]
def V9EndToEndWithTcbBoundaries : Prop :=
  ∀ {S W B : Type}
    {captureSnapshot : Nat → Nat → Prop} [Sc1FreezeCaptureContract captureSnapshot]
    {sealedDigestRel : Nat → Nat → Prop} [Sc2ImmutableBundleContract sealedDigestRel]
    {loadedExecuting : Nat → Bool} [Sc3LoadPausedInactiveContract loadedExecuting]
    {stopReceipt : Nat → Bool → Prop} [Sc4ExactStopContract stopReceipt]
    {deleteMaterial : Nat → Bool → Prop} [Sc5SafeDeletionContract deleteMaterial]
    {activated : Nat → Nat → Prop} [Sc6SingleActivationContract activated]
    {cas : S → Nat → Nat → S → Bool} [RedisCasAtomicContract S cas]
    {redisCommitted redisDurable : Nat → Prop} [RedisDurabilityContract redisCommitted redisDurable]
    {holdsLease : Nat → Prop} [WriterLeaseFlockContract holdsLease]
    {sqliteCommit : W → W → Bool} {sqlitePersisted : W → Prop}
      [SqliteWorldTransactionContract W sqliteCommit sqlitePersisted]
    {canAccessFs canSignalPid : Nat → Nat → Bool}
      [Mode2NamespaceIsolationContract canAccessFs canSignalPid]
    {writeBranch : B → Nat → Nat → B} {readBranch : B → Nat → Nat}
      [Mode2BtrfsSubvolumeIsolationContract B writeBranch readBranch],
    V9SystemCompositionMaster ∧
    (∀ (w w' : ConcreteWorld),
      ConcreteInv w →
      ConcreteTcbStep
        (S := S) (W := W)
        (captureSnapshot := captureSnapshot) (sealedDigestRel := sealedDigestRel)
        (loadedExecuting := loadedExecuting) (stopReceipt := stopReceipt)
        (deleteMaterial := deleteMaterial) (activated := activated)
        (cas := cas) (redisCommitted := redisCommitted) (redisDurable := redisDurable)
        (holdsLease := holdsLease) (sqliteCommit := sqliteCommit) (sqlitePersisted := sqlitePersisted)
        w w' →
      ConcreteInv w' ∧
      (KernelStep (abstractState w) (abstractState w') ∨ abstractState w' = abstractState w)) ∧
    (∀ (w₀ w : ConcreteWorld),
      ConcreteInv w₀ →
      ConcreteTcbStar
        (S := S) (W := W)
        (captureSnapshot := captureSnapshot) (sealedDigestRel := sealedDigestRel)
        (loadedExecuting := loadedExecuting) (stopReceipt := stopReceipt)
        (deleteMaterial := deleteMaterial) (activated := activated)
        (cas := cas) (redisCommitted := redisCommitted) (redisDurable := redisDurable)
        (holdsLease := holdsLease) (sqliteCommit := sqliteCommit) (sqlitePersisted := sqlitePersisted)
        w₀ w →
      ConcreteInv w ∧ KernelSafe (abstractState w)) ∧
    (∀ (b1 b2 : Nat), b1 ≠ b2 → canAccessFs b1 b2 = false ∧ canSignalPid b1 b2 = false) ∧
    (∀ (st : B) (b1 b2 data : Nat), b1 ≠ b2 → readBranch (writeBranch st b1 data) b2 = readBranch st b2)

@[qedup.proof of := V9EndToEndWithTcbBoundaries]
theorem v9_end_to_end_with_tcb_boundaries_ok : V9EndToEndWithTcbBoundaries := by
  intro S W B captureSnapshot _ sealedDigestRel _ loadedExecuting _ stopReceipt _
    deleteMaterial _ activated _ cas _ redisCommitted redisDurable _
    holdsLease _ sqliteCommit sqlitePersisted _ canAccessFs canSignalPid hNs
    writeBranch readBranch hBtrfs
  refine ⟨v9_system_composition_master_ok, ?_, ?_, ?_, ?_⟩
  · intro w w' hInv hTcbStep
    exact v9_refinement_core_step_simulates_kernel_ok w w' hInv
      (concreteTcbStep_to_coreStep hTcbStep)
  · intro w₀ w hInv₀ hTcbStar
    have hCoreStar : ConcreteCoreStar w₀ w := by
      clear hInv₀
      induction hTcbStar with
      | refl w0 => exact ConcreteCoreStar.refl w0
      | step hStep _ ih =>
        exact ConcreteCoreStar.step (concreteTcbStep_to_coreStep hStep) ih
    exact v9_refinement_core_trace_safety_ok w₀ w hInv₀ hCoreStar
  · intro b1 b2 hNe
    exact ⟨hNs.fs_namespace_disjoint b1 b2 hNe,
           hNs.pid_namespace_disjoint b1 b2 hNe⟩
  · intro st b1 b2 data hNe
    exact hBtrfs.cow_write_isolation st b1 b2 data hNe

end Proofs.Properties.EndToEndTcbEnvelope
