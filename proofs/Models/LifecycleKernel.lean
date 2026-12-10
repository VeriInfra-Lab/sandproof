import Qedup

namespace Proofs.Models.LifecycleKernel

/-- Minimal abstract lifecycle phase for the v0.3 pause/unload -> restart -> restore kernel. -/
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

/-- Abstract projection of the v0.3 system state (`S × O × C × H × J × Q`). -/
structure KernelState where
  phase : KernelPhase
  activeVm : Option Nat
  savedCapture : Option Nat
  captureBarrier : ActivationBarrier
  materialPhase : MaterialPhase
  openPins : Nat
  successorAdopted : Bool
  deriving Repr, BEq, DecidableEq

/-- Safety invariant LC-G1: a paused sandbox owns a saved capture, and a running/pausing
sandbox keeps a live executing VM until capture commits. -/
def StateContinuityInv (s : KernelState) : Prop :=
  (s.phase = .Running ∨ s.phase = .Pausing → s.activeVm.isSome = true) ∧
  (s.phase = .Paused → s.savedCapture.isSome = true ∧ s.activeVm = none)

/-- Safety invariant LC-G2: at most one VM executes and a snapshot marked `MayHaveExecuted`
cannot be paused-reloaded again without a fresh capture. -/
def UniqueExecutionInv (s : KernelState) : Prop :=
  (s.phase = .Paused → s.captureBarrier = .NeverActivated) ∧
  (s.phase = .Terminated → s.activeVm = none)

/-- Safety invariant LC-G3: snapshot material can never reach `Settled` (physical deletion)
while any pin remains open or while still needed as an unadopted active backup. -/
def SafeMaterialRetentionInv (s : KernelState) : Prop :=
  s.materialPhase = .Settled →
    s.openPins = 0 ∧ (s.successorAdopted = true ∨ s.phase = .Terminated)

/-- Combined abstract kernel invariant. -/
def KernelSafe (s : KernelState) : Prop :=
  StateContinuityInv s ∧ UniqueExecutionInv s ∧ SafeMaterialRetentionInv s

/-- Allowed abstract lifecycle kernel transitions. -/
inductive KernelStep : KernelState → KernelState → Prop where
  | beginPause (s : KernelState) (vm : Nat) :
      s.phase = .Running →
      s.activeVm = some vm →
      KernelStep s { s with phase := .Pausing }
  | pauseFailedContinue (s : KernelState) (vm : Nat) :
      s.phase = .Pausing →
      s.activeVm = some vm →
      KernelStep s { s with phase := .Running }
  | pauseCommitted (s : KernelState) (vm cap : Nat) :
      s.phase = .Pausing →
      s.activeVm = some vm →
      KernelStep s
        { s with
          phase := .Paused
          activeVm := none
          savedCapture := some cap
          captureBarrier := .NeverActivated
          materialPhase := .Held
          openPins := s.openPins + 1
          successorAdopted := false }
  | resumeActivated (s : KernelState) (cap newVm : Nat) :
      s.phase = .Paused →
      s.savedCapture = some cap →
      s.captureBarrier = .NeverActivated →
      KernelStep s
        { s with
          phase := .Running
          activeVm := some newVm
          captureBarrier := .MayHaveExecuted }
  | settleMaterial (s : KernelState) :
      s.openPins = 0 →
      (s.successorAdopted = true ∨ s.phase = .Terminated) →
      KernelStep s { s with materialPhase := .Settled }

@[qedup.spec id := "lc_g1_state_continuity", stack := "pure_lean"]
def LC_G1_StateContinuity : Prop :=
  ∀ s s', KernelSafe s → KernelStep s s' → StateContinuityInv s'

@[qedup.spec id := "lc_g2_unique_execution", stack := "pure_lean"]
def LC_G2_UniqueExecution : Prop :=
  ∀ s s', KernelSafe s → KernelStep s s' → UniqueExecutionInv s'

@[qedup.spec id := "lc_g3_safe_material_retention", stack := "pure_lean"]
def LC_G3_SafeMaterialRetention : Prop :=
  ∀ s s', KernelSafe s → KernelStep s s' → SafeMaterialRetentionInv s'

@[qedup.proof of := LC_G1_StateContinuity]
theorem lc_g1_state_continuity_ok : LC_G1_StateContinuity := by
  intro s s' hSafe hStep
  rcases hSafe with ⟨⟨hRun, hPaused⟩, _, _⟩
  cases hStep with
  | beginPause vm _ hVm =>
    refine ⟨?_, ?_⟩
    · intro _; simp [hVm]
    · intro h; cases h
  | pauseFailedContinue vm _ hVm =>
    refine ⟨?_, ?_⟩
    · intro _; simp [hVm]
    · intro h; cases h
  | pauseCommitted vm cap _ _ =>
    refine ⟨?_, ?_⟩
    · intro h; rcases h with h | h <;> cases h
    · intro _; simp
  | resumeActivated cap newVm _ _ _ =>
    refine ⟨?_, ?_⟩
    · intro _; simp
    · intro h; cases h
  | settleMaterial _ _ =>
    exact ⟨hRun, hPaused⟩

@[qedup.proof of := LC_G2_UniqueExecution]
theorem lc_g2_unique_execution_ok : LC_G2_UniqueExecution := by
  intro s s' hSafe hStep
  rcases hSafe with ⟨_, ⟨hBar, hTerm⟩, _⟩
  cases hStep with
  | beginPause _ _ _ =>
    exact ⟨(by intro h; cases h), (by intro h; cases h)⟩
  | pauseFailedContinue _ _ _ =>
    exact ⟨(by intro h; cases h), (by intro h; cases h)⟩
  | pauseCommitted _ _ _ _ =>
    exact ⟨(by intro _; rfl), (by intro h; cases h)⟩
  | resumeActivated _ _ _ _ _ =>
    exact ⟨(by intro h; cases h), (by intro h; cases h)⟩
  | settleMaterial _ _ =>
    exact ⟨hBar, hTerm⟩

@[qedup.proof of := LC_G3_SafeMaterialRetention]
theorem lc_g3_safe_material_retention_ok : LC_G3_SafeMaterialRetention := by
  intro s s' hSafe hStep
  rcases hSafe with ⟨_, _, hMat⟩
  cases hStep with
  | beginPause _ hPhase _ =>
    intro hSettled
    rcases hMat hSettled with ⟨hPins, hAdopt | hTerm⟩
    · exact ⟨hPins, Or.inl hAdopt⟩
    · rw [hPhase] at hTerm; cases hTerm
  | pauseFailedContinue _ hPhase _ =>
    intro hSettled
    rcases hMat hSettled with ⟨hPins, hAdopt | hTerm⟩
    · exact ⟨hPins, Or.inl hAdopt⟩
    · rw [hPhase] at hTerm; cases hTerm
  | pauseCommitted _ _ _ _ =>
    intro hSettled
    cases hSettled
  | resumeActivated _ _ hPhase _ _ =>
    intro hSettled
    rcases hMat hSettled with ⟨hPins, hAdopt | hTerm⟩
    · exact ⟨hPins, Or.inl hAdopt⟩
    · rw [hPhase] at hTerm; cases hTerm
  | settleMaterial hPins hReason =>
    intro _
    exact ⟨hPins, hReason⟩

end Proofs.Models.LifecycleKernel
