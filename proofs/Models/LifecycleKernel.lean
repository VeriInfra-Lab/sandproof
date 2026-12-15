import Qedup

namespace Proofs.Models.LifecycleKernel

/-!
# Abstract Lifecycle Kernel (`LifecycleKernel`)

Minimal abstract transition kernel for CertiBox crash-resilient pause/unload → restart → restore,
cross-layer Mode 2 → Mode 1 winner promotion, terminal destroy/cancel, and bounded liveness:
- **Multi-VM execution set (`activeVms : List Nat`)**: genuinely encodes mutual exclusion
  (`activeVms.length ≤ 1`) rather than making single-VM execution vacuous via `Option Nat`.
- **Abstract data & version continuity (`dataDigest`, `savedDigest`, `centerVersion`,
  `durableVersion`, `crashed`)**: models volatile memory loss on `crash` and durable recovery on
  `recover`, guaranteeing resumed executions recover the exact pre-pause `dataDigest`.
- **Safe material retention (`materialPhase`, `openPins`, `successorAdopted`)**: closes the
  `settleMaterial`/`resumeActivated` loophole — physically deleted (`Settled`) material can never
  occur while `Paused` and can never be resumed.
- **Cross-layer `Promote` zero-loss (`promotePhase`, `winnerPinnedMode2`, `mode1PromoteDurable`)**:
  guarantees Mode 2 winner material stays pinned until Mode 1 commit is durable.
- **Explicit `Destroy`/`Cancel` (`LC-G4`)** and **bounded 1-step liveness** out of `Pausing` and
  `Paused`.
-/

/-- Abstract lifecycle phase for the verified pause/unload → restart → restore + destroy kernel. -/
inductive KernelPhase where
  | Running
  | Pausing
  | Paused
  | Resuming
  | Terminated
  deriving Repr, BEq, DecidableEq

/-- Monotonic activation barrier for a captured snapshot material. -/
inductive ActivationBarrier where
  | NeverActivated
  | MayHaveExecuted
  deriving Repr, BEq, DecidableEq

/-- Monotonic retention lifecycle for a captured snapshot bundle. -/
inductive MaterialPhase where
  | Held
  | Retiring
  | Settled
  deriving Repr, BEq, DecidableEq

/-- Cross-layer Mode 2 → Mode 1 winner promotion phase. -/
inductive PromotePhase where
  | Idle
  | WinnerPinned
  | Mode1Applying
  | Mode1Committed
  | Settled
  deriving Repr, BEq, DecidableEq

/-- Abstract projection of the CertiBox system state across control plane, runtime, and promote. -/
structure KernelState where
  phase : KernelPhase
  activeVms : List Nat
  dataDigest : Nat
  savedCapture : Option Nat
  savedDigest : Option Nat
  captureBarrier : ActivationBarrier
  materialPhase : MaterialPhase
  openPins : Nat
  successorAdopted : Bool
  centerVersion : Nat
  durableVersion : Nat
  crashed : Bool
  promotePhase : PromotePhase
  winnerPinnedMode2 : Bool
  mode1PromoteDurable : Bool
  deriving Repr, BEq, DecidableEq

/-- **LC-G1 (State & Data Continuity + Promote Zero-Loss)**:
1. `Running` / `Pausing` maintains exactly one live executing VM (`activeVms.length = 1`).
2. `Paused` owns a durable saved capture carrying the exact `dataDigest`, has no live VM, and
   has NOT physically deleted (`Settled`) that snapshot material.
3. `Resuming` owns the durable saved capture carrying `dataDigest` and has not deleted it.
4. Once cross-layer `Promote` leaves `Idle`, either the Mode 2 winner remains pinned OR the
   Mode 1 commit is already durable (zero-loss across crashes). -/
def StateContinuityInv (s : KernelState) : Prop :=
  ((s.phase = .Running ∨ s.phase = .Pausing) → s.activeVms.length = 1) ∧
  (s.phase = .Paused →
    s.savedCapture.isSome = true ∧
    s.savedDigest = some s.dataDigest ∧
    s.activeVms = [] ∧
    s.materialPhase ≠ .Settled) ∧
  (s.phase = .Resuming →
    s.savedCapture.isSome = true ∧
    s.savedDigest = some s.dataDigest ∧
    s.activeVms = [] ∧
    s.materialPhase ≠ .Settled) ∧
  (s.promotePhase ≠ .Idle →
    s.winnerPinnedMode2 = true ∨ s.mode1PromoteDurable = true)

/-- **LC-G2 (Unique Execution & Single-Activation Barrier)**:
1. At most one VM executes at any point (`activeVms.length ≤ 1` — genuinely non-vacuous on `List`).
2. A paused sandbox has `captureBarrier = .NeverActivated` (cannot reload an already-activated
   snapshot without a fresh capture).
3. A terminated sandbox has zero live executing VMs (`activeVms = []`). -/
def UniqueExecutionInv (s : KernelState) : Prop :=
  s.activeVms.length ≤ 1 ∧
  (s.phase = .Paused → s.captureBarrier = .NeverActivated) ∧
  (s.phase = .Terminated → s.activeVms = [])

/-- **LC-G3 (Safe Material Retention)**:
Physical deletion (`Settled`) can only occur when `openPins = 0`, the sandbox is not `Paused` or
`Resuming`, and either a successor has adopted continuity or the sandbox is `Terminated`. -/
def SafeMaterialRetentionInv (s : KernelState) : Prop :=
  s.materialPhase = .Settled →
    s.openPins = 0 ∧
    s.phase ≠ .Paused ∧
    s.phase ≠ .Resuming ∧
    (s.successorAdopted = true ∨ s.phase = .Terminated)

/-- **LC-G4 (Durable Version Monotonicity & Crash-Recovery Coherence)**:
When not crashed, the live control-plane version matches the durable ledger version
(`centerVersion = durableVersion`); when crashed, durable state remains intact so recovery
restores `durableVersion`. -/
def DurableCoherenceInv (s : KernelState) : Prop :=
  (s.crashed = false → s.centerVersion = s.durableVersion) ∧
  (s.promotePhase = .Mode1Committed ∨ s.promotePhase = .Settled → s.mode1PromoteDurable = true) ∧
  (s.promotePhase = .WinnerPinned ∨ s.promotePhase = .Mode1Applying → s.winnerPinnedMode2 = true)

/-- Combined abstract kernel invariant (`LC-G1 ∧ LC-G2 ∧ LC-G3 ∧ LC-G4`). -/
def KernelSafe (s : KernelState) : Prop :=
  StateContinuityInv s ∧ UniqueExecutionInv s ∧ SafeMaterialRetentionInv s ∧ DurableCoherenceInv s

/-- Allowed abstract lifecycle kernel transitions, including explicit `Destroy`/`Cancel`,
volatile-wiping `crash`, durable `recover`, and 4-phase cross-layer `Promote`. -/
inductive KernelStep : KernelState → KernelState → Prop where
  | beginPause (s : KernelState) (vm : Nat) :
      s.crashed = false →
      s.phase = .Running →
      s.activeVms = [vm] →
      KernelStep s { s with phase := .Pausing }
  | pauseFailedContinue (s : KernelState) (vm : Nat) :
      s.crashed = false →
      s.phase = .Pausing →
      s.activeVms = [vm] →
      KernelStep s { s with phase := .Running }
  | pauseCommitted (s : KernelState) (vm cap : Nat) :
      s.crashed = false →
      s.phase = .Pausing →
      s.activeVms = [vm] →
      KernelStep s
        { s with
          phase := .Paused
          activeVms := []
          savedCapture := some cap
          savedDigest := some s.dataDigest
          captureBarrier := .NeverActivated
          materialPhase := .Held
          openPins := s.openPins + 1
          successorAdopted := false
          centerVersion := s.centerVersion + 1
          durableVersion := s.durableVersion + 1 }
  | beginResume (s : KernelState) (cap d : Nat) :
      s.crashed = false →
      s.phase = .Paused →
      s.savedCapture = some cap →
      s.savedDigest = some d →
      s.materialPhase ≠ .Settled →
      s.captureBarrier = .NeverActivated →
      KernelStep s { s with phase := .Resuming }
  | resumeActivated (s : KernelState) (cap d newVm : Nat) :
      s.crashed = false →
      (s.phase = .Paused ∨ s.phase = .Resuming) →
      s.savedCapture = some cap →
      s.savedDigest = some d →
      s.materialPhase ≠ .Settled →
      s.captureBarrier = .NeverActivated →
      KernelStep s
        { s with
          phase := .Running
          activeVms := [newVm]
          dataDigest := d
          captureBarrier := .MayHaveExecuted }
  | adoptSuccessor (s : KernelState) :
      s.crashed = false →
      s.phase = .Running →
      KernelStep s { s with successorAdopted := true }
  | releasePin (s : KernelState) (n : Nat) :
      s.crashed = false →
      s.openPins = n + 1 →
      KernelStep s { s with openPins := n }
  | settleMaterial (s : KernelState) :
      s.crashed = false →
      s.openPins = 0 →
      s.phase ≠ .Paused →
      s.phase ≠ .Resuming →
      (s.successorAdopted = true ∨ s.phase = .Terminated) →
      KernelStep s { s with materialPhase := .Settled }
  | crash (s : KernelState) :
      s.crashed = false →
      KernelStep s
        { s with
          crashed := true
          centerVersion := 0 }
  | recover (s : KernelState) :
      s.crashed = true →
      KernelStep s
        { s with
          crashed := false
          centerVersion := s.durableVersion }
  | promotePinWinner (s : KernelState) :
      s.crashed = false →
      s.phase ≠ .Terminated →
      s.promotePhase = .Idle →
      KernelStep s
        { s with
          promotePhase := .WinnerPinned
          winnerPinnedMode2 := true
          mode1PromoteDurable := false }
  | promoteApplyMode1 (s : KernelState) :
      s.crashed = false →
      s.phase ≠ .Terminated →
      s.promotePhase = .WinnerPinned →
      s.winnerPinnedMode2 = true →
      KernelStep s { s with promotePhase := .Mode1Applying }
  | promoteCommitMode1 (s : KernelState) :
      s.crashed = false →
      s.phase ≠ .Terminated →
      s.promotePhase = .Mode1Applying →
      s.winnerPinnedMode2 = true →
      KernelStep s
        { s with
          promotePhase := .Mode1Committed
          mode1PromoteDurable := true
          centerVersion := s.centerVersion + 1
          durableVersion := s.durableVersion + 1 }
  | promoteSettle (s : KernelState) :
      s.crashed = false →
      s.promotePhase = .Mode1Committed →
      s.mode1PromoteDurable = true →
      s.winnerPinnedMode2 = true →
      KernelStep s
        { s with
          promotePhase := .Settled
          winnerPinnedMode2 := false }
  | cancelPausing (s : KernelState) :
      s.crashed = false →
      s.phase = .Pausing →
      KernelStep s
        { s with
          phase := .Terminated
          activeVms := [] }
  | destroySandbox (s : KernelState) :
      s.crashed = false →
      (s.phase = .Running ∨ s.phase = .Paused ∨ s.phase = .Resuming) →
      KernelStep s
        { s with
          phase := .Terminated
          activeVms := [] }

@[qedup.spec id := "lc_g1_state_continuity", stack := "pure_lean"]
def LC_G1_StateContinuity : Prop :=
  ∀ s s', KernelSafe s → KernelStep s s' → StateContinuityInv s'

@[qedup.spec id := "lc_g2_unique_execution", stack := "pure_lean"]
def LC_G2_UniqueExecution : Prop :=
  ∀ s s', KernelSafe s → KernelStep s s' → UniqueExecutionInv s'

@[qedup.spec id := "lc_g3_safe_material_retention", stack := "pure_lean"]
def LC_G3_SafeMaterialRetention : Prop :=
  ∀ s s', KernelSafe s → KernelStep s s' → SafeMaterialRetentionInv s'

/-- **LC-G4**: Terminated sandboxes are permanently absorbing (`phase = .Terminated` never reverts),
`durableVersion` is strictly non-decreasing across every step (including `crash`/`recover`), and
`DurableCoherenceInv` is preserved inductively. -/
@[qedup.spec id := "lc_g4_destroy_absorbing_and_monotone", stack := "pure_lean"]
def LC_G4_DestroyAbsorbingAndMonotone : Prop :=
  ∀ s s', KernelSafe s → KernelStep s s' →
    DurableCoherenceInv s' ∧
    (s.phase = .Terminated → s'.phase = .Terminated) ∧
    s.durableVersion ≤ s'.durableVersion

/-- **Bounded Liveness 1 (Pausing exits in 1 step)**: From any non-crashed safe `Pausing` state,
all three resolutions — continuing to `Running`, committing to `Paused`, or cancelling to
`Terminated` — are reachable in a single `KernelStep` (no deadlock in `Pausing`). -/
@[qedup.spec id := "lc_liveness_pausing_exits_in_one_step", stack := "pure_lean"]
def LC_Liveness_PausingExitsInOneStep : Prop :=
  ∀ (s : KernelState) (cap : Nat),
    KernelSafe s →
    s.phase = .Pausing →
    s.crashed = false →
    (∃ s1, KernelStep s s1 ∧ s1.phase = .Running ∧ s1.dataDigest = s.dataDigest) ∧
    (∃ s2, KernelStep s s2 ∧ s2.phase = .Paused ∧
      s2.savedCapture = some cap ∧ s2.savedDigest = some s.dataDigest) ∧
    (∃ s3, KernelStep s s3 ∧ s3.phase = .Terminated ∧ s3.activeVms = [])

/-- **Bounded Liveness 2 (Paused can resume in 1 step preserving exact data)**: From any
non-crashed safe `Paused` state and any fresh VM ID, there exists a 1-step `KernelStep` back to
`Running` executing `[newVm]` with identical `dataDigest`. -/
@[qedup.spec id := "lc_liveness_paused_can_resume", stack := "pure_lean"]
def LC_Liveness_PausedCanResume : Prop :=
  ∀ (s : KernelState) (newVm : Nat),
    KernelSafe s →
    s.phase = .Paused →
    s.crashed = false →
    ∃ s', KernelStep s s' ∧
      s'.phase = .Running ∧
      s'.activeVms = [newVm] ∧
      s'.dataDigest = s.dataDigest

@[qedup.proof of := LC_G1_StateContinuity]
theorem lc_g1_state_continuity_ok : LC_G1_StateContinuity := by
  intro s s' hSafe hStep
  rcases hSafe with ⟨⟨hRun, hPaused, hResuming, hProm⟩, _, _, _⟩
  cases hStep with
  | beginPause vm _ _ hVm =>
    refine ⟨?_, ?_, ?_, hProm⟩
    · intro _; simp [hVm]
    · intro h; cases h
    · intro h; cases h
  | pauseFailedContinue vm _ _ hVm =>
    refine ⟨?_, ?_, ?_, hProm⟩
    · intro _; simp [hVm]
    · intro h; cases h
    · intro h; cases h
  | pauseCommitted vm cap _ _ _ =>
    refine ⟨?_, ?_, ?_, hProm⟩
    · intro h; rcases h with h | h <;> cases h
    · intro _; refine ⟨rfl, rfl, rfl, by simp⟩
    · intro h; cases h
  | beginResume cap d _ hPh _ _ _ _ =>
    have hP := hPaused hPh
    refine ⟨?_, ?_, ?_, hProm⟩
    · intro h; rcases h with h | h <;> cases h
    · intro h; cases h
    · intro _; exact hP
  | resumeActivated cap d newVm _ _ _ _ _ _ =>
    refine ⟨?_, ?_, ?_, hProm⟩
    · intro _; simp
    · intro h; cases h
    · intro h; cases h
  | adoptSuccessor _ _ => exact ⟨hRun, hPaused, hResuming, hProm⟩
  | releasePin n _ _ => exact ⟨hRun, hPaused, hResuming, hProm⟩
  | settleMaterial _ _ hNotPaused hNotResuming _ =>
    refine ⟨hRun, ?_, ?_, hProm⟩
    · intro hP; exact False.elim (hNotPaused hP)
    · intro hR; exact False.elim (hNotResuming hR)
  | crash _ => exact ⟨hRun, hPaused, hResuming, hProm⟩
  | recover _ => exact ⟨hRun, hPaused, hResuming, hProm⟩
  | promotePinWinner _ _ _ =>
    exact ⟨hRun, hPaused, hResuming, fun _ => Or.inl rfl⟩
  | promoteApplyMode1 _ _ _ hPin =>
    exact ⟨hRun, hPaused, hResuming, fun _ => Or.inl hPin⟩
  | promoteCommitMode1 _ _ _ _ =>
    exact ⟨hRun, hPaused, hResuming, fun _ => Or.inr rfl⟩
  | promoteSettle _ _ hDur _ =>
    exact ⟨hRun, hPaused, hResuming, fun _ => Or.inr hDur⟩
  | cancelPausing _ _ =>
    refine ⟨?_, ?_, ?_, hProm⟩
    · intro h; rcases h with h | h <;> cases h
    · intro h; cases h
    · intro h; cases h
  | destroySandbox _ _ =>
    refine ⟨?_, ?_, ?_, hProm⟩
    · intro h; rcases h with h | h <;> cases h
    · intro h; cases h
    · intro h; cases h

@[qedup.proof of := LC_G2_UniqueExecution]
theorem lc_g2_unique_execution_ok : LC_G2_UniqueExecution := by
  intro s s' hSafe hStep
  rcases hSafe with ⟨_, ⟨hLen, hBar, hTerm⟩, _, _⟩
  cases hStep with
  | beginPause _ _ _ _ =>
    exact ⟨hLen, (by intro h; cases h), (by intro h; cases h)⟩
  | pauseFailedContinue _ _ _ _ =>
    exact ⟨hLen, (by intro h; cases h), (by intro h; cases h)⟩
  | pauseCommitted _ _ _ _ _ =>
    exact ⟨Nat.zero_le 1, (by intro _; rfl), (by intro h; cases h)⟩
  | beginResume _ _ _ _ _ _ _ _ =>
    exact ⟨hLen, (by intro h; cases h), (by intro h; cases h)⟩
  | resumeActivated _ _ _ _ _ _ _ _ _ =>
    exact ⟨Nat.le_refl 1, (by intro h; cases h), (by intro h; cases h)⟩
  | adoptSuccessor _ _ => exact ⟨hLen, hBar, hTerm⟩
  | releasePin _ _ _ => exact ⟨hLen, hBar, hTerm⟩
  | settleMaterial _ _ _ _ _ => exact ⟨hLen, hBar, hTerm⟩
  | crash _ => exact ⟨hLen, hBar, hTerm⟩
  | recover _ => exact ⟨hLen, hBar, hTerm⟩
  | promotePinWinner _ _ _ => exact ⟨hLen, hBar, hTerm⟩
  | promoteApplyMode1 _ _ _ _ => exact ⟨hLen, hBar, hTerm⟩
  | promoteCommitMode1 _ _ _ _ => exact ⟨hLen, hBar, hTerm⟩
  | promoteSettle _ _ _ _ => exact ⟨hLen, hBar, hTerm⟩
  | cancelPausing _ _ =>
    exact ⟨Nat.zero_le 1, (by intro h; cases h), (by intro _; rfl)⟩
  | destroySandbox _ _ =>
    exact ⟨Nat.zero_le 1, (by intro h; cases h), (by intro _; rfl)⟩

@[qedup.proof of := LC_G3_SafeMaterialRetention]
theorem lc_g3_safe_material_retention_ok : LC_G3_SafeMaterialRetention := by
  intro s s' hSafe hStep
  rcases hSafe with ⟨_, _, hMat, _⟩
  cases hStep with
  | beginPause _ _ hPhase _ =>
    intro hSettled
    rcases hMat hSettled with ⟨hPins, _, _, hAdopt | hTerm⟩
    · exact ⟨hPins, by simp, by simp, Or.inl hAdopt⟩
    · rw [hPhase] at hTerm; cases hTerm
  | pauseFailedContinue _ _ hPhase _ =>
    intro hSettled
    rcases hMat hSettled with ⟨hPins, _, _, hAdopt | hTerm⟩
    · exact ⟨hPins, by simp, by simp, Or.inl hAdopt⟩
    · rw [hPhase] at hTerm; cases hTerm
  | pauseCommitted _ _ _ _ _ =>
    intro hSettled; cases hSettled
  | beginResume _ _ _ _ _ _ hNotSet _ =>
    intro hSettled; exact False.elim (hNotSet hSettled)
  | resumeActivated _ _ _ _ _ _ _ hNotSet _ =>
    intro hSettled; exact False.elim (hNotSet hSettled)
  | adoptSuccessor _ hPhase =>
    intro hSettled
    rcases hMat hSettled with ⟨hPins, hNP, hNR, _⟩
    exact ⟨hPins, hNP, hNR, Or.inl rfl⟩
  | releasePin n _ hPinsEq =>
    intro hSettled
    rcases hMat hSettled with ⟨hPinsZero, _, _, _⟩
    rw [hPinsEq] at hPinsZero
    exact Nat.noConfusion hPinsZero
  | settleMaterial _ hPins hNP hNR hReason =>
    intro _
    exact ⟨hPins, hNP, hNR, hReason⟩
  | crash _ => exact hMat
  | recover _ => exact hMat
  | promotePinWinner _ _ _ => exact hMat
  | promoteApplyMode1 _ _ _ _ => exact hMat
  | promoteCommitMode1 _ _ _ _ => exact hMat
  | promoteSettle _ _ _ _ => exact hMat
  | cancelPausing _ _ =>
    intro hSettled
    rcases hMat hSettled with ⟨hPins, _, _, _⟩
    exact ⟨hPins, by simp, by simp, Or.inr rfl⟩
  | destroySandbox _ _ =>
    intro hSettled
    rcases hMat hSettled with ⟨hPins, _, _, _⟩
    exact ⟨hPins, by simp, by simp, Or.inr rfl⟩

@[qedup.proof of := LC_G4_DestroyAbsorbingAndMonotone]
theorem lc_g4_destroy_absorbing_and_monotone_ok : LC_G4_DestroyAbsorbingAndMonotone := by
  intro s s' hSafe hStep
  rcases hSafe with ⟨_, _, _, ⟨hVer, hPromDur, hPromPin⟩⟩
  cases hStep with
  | beginPause _ _ hPhase _ =>
    refine ⟨⟨hVer, hPromDur, hPromPin⟩, ?_, Nat.le_refl _⟩
    intro hTerm; rw [hPhase] at hTerm; cases hTerm
  | pauseFailedContinue _ _ hPhase _ =>
    refine ⟨⟨hVer, hPromDur, hPromPin⟩, ?_, Nat.le_refl _⟩
    intro hTerm; rw [hPhase] at hTerm; cases hTerm
  | pauseCommitted _ _ hNotCrash hPhase _ =>
    refine ⟨⟨?_, hPromDur, hPromPin⟩, ?_, Nat.le_succ _⟩
    · intro _; rw [hVer hNotCrash]
    · intro hTerm; rw [hPhase] at hTerm; cases hTerm
  | beginResume _ _ _ hPhase _ _ _ _ =>
    refine ⟨⟨hVer, hPromDur, hPromPin⟩, ?_, Nat.le_refl _⟩
    intro hTerm; rw [hPhase] at hTerm; cases hTerm
  | resumeActivated _ _ _ _ hPhase _ _ _ _ =>
    refine ⟨⟨hVer, hPromDur, hPromPin⟩, ?_, Nat.le_refl _⟩
    intro hTerm; rcases hPhase with hP | hR
    · rw [hP] at hTerm; cases hTerm
    · rw [hR] at hTerm; cases hTerm
  | adoptSuccessor _ _ =>
    exact ⟨⟨hVer, hPromDur, hPromPin⟩, id, Nat.le_refl _⟩
  | releasePin _ _ _ =>
    exact ⟨⟨hVer, hPromDur, hPromPin⟩, id, Nat.le_refl _⟩
  | settleMaterial _ _ _ _ _ =>
    exact ⟨⟨hVer, hPromDur, hPromPin⟩, id, Nat.le_refl _⟩
  | crash _ =>
    exact ⟨⟨(by intro h; cases h), hPromDur, hPromPin⟩, id, Nat.le_refl _⟩
  | recover _ =>
    exact ⟨⟨fun _ => rfl, hPromDur, hPromPin⟩, id, Nat.le_refl _⟩
  | promotePinWinner _ _ _ =>
    refine ⟨⟨hVer, ?_, ?_⟩, id, Nat.le_refl _⟩
    · intro h; rcases h with h | h <;> cases h
    · intro _; rfl
  | promoteApplyMode1 _ _ _ hPin =>
    refine ⟨⟨hVer, ?_, ?_⟩, id, Nat.le_refl _⟩
    · intro h; rcases h with h | h <;> cases h
    · intro _; exact hPin
  | promoteCommitMode1 hNotCrash _ _ _ =>
    refine ⟨⟨?_, ?_, ?_⟩, id, Nat.le_succ _⟩
    · intro _; rw [hVer hNotCrash]
    · intro _; rfl
    · intro h; rcases h with h | h <;> cases h
  | promoteSettle _ _ hDur _ =>
    refine ⟨⟨hVer, ?_, ?_⟩, id, Nat.le_refl _⟩
    · intro _; exact hDur
    · intro h; rcases h with h | h <;> cases h
  | cancelPausing _ _ =>
    exact ⟨⟨hVer, hPromDur, hPromPin⟩, fun _ => rfl, Nat.le_refl _⟩
  | destroySandbox _ _ =>
    exact ⟨⟨hVer, hPromDur, hPromPin⟩, fun _ => rfl, Nat.le_refl _⟩

@[qedup.proof of := LC_Liveness_PausingExitsInOneStep]
theorem lc_liveness_pausing_exits_in_one_step_ok : LC_Liveness_PausingExitsInOneStep := by
  intro s cap hSafe hPhase hNotCrash
  rcases hSafe with ⟨⟨hRun, _, _, _⟩, _, _, _⟩
  have hLen1 : s.activeVms.length = 1 := hRun (Or.inr hPhase)
  cases hVms : s.activeVms with
  | nil => simp [hVms] at hLen1
  | cons vm rest =>
    cases rest with
    | cons _ _ => simp [hVms] at hLen1
    | nil =>
      refine ⟨?_, ?_, ?_⟩
      · exact ⟨{ s with phase := .Running },
          KernelStep.pauseFailedContinue s vm hNotCrash hPhase hVms, rfl, rfl⟩
      · exact ⟨{ s with
            phase := .Paused
            activeVms := []
            savedCapture := some cap
            savedDigest := some s.dataDigest
            captureBarrier := .NeverActivated
            materialPhase := .Held
            openPins := s.openPins + 1
            successorAdopted := false
            centerVersion := s.centerVersion + 1
            durableVersion := s.durableVersion + 1 },
          KernelStep.pauseCommitted s vm cap hNotCrash hPhase hVms, rfl, rfl, rfl⟩
      · exact ⟨{ s with phase := .Terminated, activeVms := [] },
          KernelStep.cancelPausing s hNotCrash hPhase, rfl, rfl⟩

@[qedup.proof of := LC_Liveness_PausedCanResume]
theorem lc_liveness_paused_can_resume_ok : LC_Liveness_PausedCanResume := by
  intro s newVm hSafe hPhase hNotCrash
  rcases hSafe with ⟨⟨_, hPaused, _, _⟩, ⟨_, hBar, _⟩, _, _⟩
  rcases hPaused hPhase with ⟨hCapSome, hDig, _, hNotSet⟩
  cases hCap : s.savedCapture with
  | none => simp [hCap] at hCapSome
  | some cap =>
    exact ⟨{ s with
        phase := .Running
        activeVms := [newVm]
        dataDigest := s.dataDigest
        captureBarrier := .MayHaveExecuted },
      KernelStep.resumeActivated s cap s.dataDigest newVm hNotCrash (Or.inl hPhase) hCap hDig hNotSet (hBar hPhase),
      rfl, rfl, rfl⟩

end Proofs.Models.LifecycleKernel
