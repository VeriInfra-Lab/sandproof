import Qedup
import Aeneas
import Proofs.Units.HostService.Scheduler.Contract

namespace Proofs.Units.HostService.Scheduler

open Aeneas Aeneas.Std Result
open Extracted.SandproofHostService
open Extracted.SandproofHostService.driver.scheduler

@[qedup.proof of := SandboxNeedsSchedulingIff]
theorem sandbox_needs_scheduling_iff_ok : SandboxNeedsSchedulingIff := by
  intro source
  cases source with
  | LifecycleIntent current terminal refused =>
    cases current <;> cases terminal <;> cases refused <;>
      simp [sandbox_needs_scheduling]
  | NativeWorkflow covered_by_intent =>
    cases covered_by_intent <;> simp [sandbox_needs_scheduling]

@[qedup.proof of := ClassifyCandidateExhaustive]
theorem classify_candidate_exhaustive_ok : ClassifyCandidateExhaustive := by
  intro kind
  cases kind with
  | Create => simp [classify_candidate]
  | Renew => simp [classify_candidate]
  | Unload => simp [classify_candidate]
  | Resume => simp [classify_candidate]
  | Native terminal =>
    cases terminal <;> simp [classify_candidate]
  | Maintenance => simp [classify_candidate]

@[qedup.proof of := DecideSchedulerTickSleepIff]
theorem decide_scheduler_tick_sleep_iff_ok : DecideSchedulerTickSleepIff := by
  intro pending_intents transitional_workflows cleanup_workflows
  unfold decide_scheduler_tick
  by_cases hc : cleanup_workflows > 0#usize
  · simp only [hc, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff, not_and]
    intro _ _
    scalar_tac
  · rw [if_neg hc]
    by_cases hp : pending_intents > 0#usize
    · simp only [hp, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff, not_and]
      intro _
      scalar_tac
    · rw [if_neg hp]
      by_cases ht : transitional_workflows > 0#usize
      · simp only [ht, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff, not_and]
        intro _ _
        scalar_tac
      · simp only [ht, ↓reduceIte, ok.injEq, true_iff]
        exact ⟨by scalar_tac, by scalar_tac, by scalar_tac⟩

@[qedup.proof of := DecideSchedulerTickDrainIff]
theorem decide_scheduler_tick_drain_iff_ok : DecideSchedulerTickDrainIff := by
  intro pending_intents transitional_workflows cleanup_workflows
  unfold decide_scheduler_tick
  by_cases hc : cleanup_workflows > 0#usize
  · simp only [hc, ↓reduceIte, ok.injEq, true_iff]
    scalar_tac
  · rw [if_neg hc]
    by_cases hp : pending_intents > 0#usize
    · simp only [hp, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff]
      scalar_tac
    · rw [if_neg hp]
      by_cases ht : transitional_workflows > 0#usize
      · simp only [ht, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff]
        scalar_tac
      · simp only [ht, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff]
        scalar_tac

@[qedup.proof of := DecideSchedulerTickDispatchIff]
theorem decide_scheduler_tick_dispatch_iff_ok : DecideSchedulerTickDispatchIff := by
  intro pending_intents transitional_workflows cleanup_workflows
  unfold decide_scheduler_tick
  by_cases hc : cleanup_workflows > 0#usize
  · simp only [hc, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff, not_and]
    intro h0
    scalar_tac
  · rw [if_neg hc]
    have hc0 : cleanup_workflows.val = 0 := by scalar_tac
    by_cases hp : pending_intents > 0#usize
    · simp only [hp, ↓reduceIte, ok.injEq, true_iff]
      exact ⟨hc0, Or.inl (by scalar_tac)⟩
    · rw [if_neg hp]
      by_cases ht : transitional_workflows > 0#usize
      · simp only [ht, ↓reduceIte, ok.injEq, true_iff]
        exact ⟨hc0, Or.inr (by scalar_tac)⟩
      · simp only [ht, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff, not_and]
        intro _ hOr
        rcases hOr with hp' | ht'
        · exact hp (by scalar_tac)
        · exact ht (by scalar_tac)

@[qedup.proof of := SchedulerQuiescence]
theorem scheduler_quiescence_ok : SchedulerQuiescence := by
  refine ⟨?_, ?_, ?_⟩
  · exact (decide_scheduler_tick_sleep_iff_ok 0#usize 0#usize 0#usize).mpr ⟨rfl, rfl, rfl⟩
  · intro current terminal refused hInactive
    cases current <;> cases terminal <;> cases refused <;>
      simp [sandbox_needs_scheduling] at hInactive ⊢
  · simp [sandbox_needs_scheduling]

@[qedup.proof of := SchedulerProgress]
theorem scheduler_progress_ok : SchedulerProgress := by
  refine ⟨?_, ?_, ?_⟩
  · intro pending_intents transitional_workflows cleanup_workflows hWork
    have hNotSleep :
        decide_scheduler_tick pending_intents transitional_workflows cleanup_workflows ≠
          ok SchedulerTickDecision.Sleep := by
      intro hSleep
      have ⟨hp0, ht0, hc0⟩ :=
        (decide_scheduler_tick_sleep_iff_ok pending_intents transitional_workflows cleanup_workflows).mp
          hSleep
      rcases hWork with hp | ht | hc <;> omega
    refine ⟨hNotSleep, ?_⟩
    by_cases hc : 0 < cleanup_workflows.val
    · exact Or.inr
        ((decide_scheduler_tick_drain_iff_ok pending_intents transitional_workflows cleanup_workflows).mpr
          hc)
    · have hc0 : cleanup_workflows.val = 0 := by omega
      have hFg : 0 < pending_intents.val ∨ 0 < transitional_workflows.val := by
        rcases hWork with hp | ht | hc'
        · exact Or.inl hp
        · exact Or.inr ht
        · exact False.elim (hc hc')
      exact Or.inl
        ((decide_scheduler_tick_dispatch_iff_ok pending_intents transitional_workflows cleanup_workflows).mpr
          ⟨hc0, hFg⟩)
  · simp [sandbox_needs_scheduling]
  · simp [sandbox_needs_scheduling]

@[qedup.proof of := SchedulerDrainPriorityAndNonStarvation]
theorem scheduler_drain_priority_and_non_starvation_ok :
    SchedulerDrainPriorityAndNonStarvation := by
  intro pending_intents transitional_workflows cleanup_workflows
  refine ⟨?_, ?_, ?_⟩
  · intro hc
    exact (decide_scheduler_tick_drain_iff_ok pending_intents transitional_workflows cleanup_workflows).mpr
      hc
  · intro hc0 hFg
    exact (decide_scheduler_tick_dispatch_iff_ok pending_intents transitional_workflows cleanup_workflows).mpr
      ⟨hc0, hFg⟩
  · by_cases hc : 0 < cleanup_workflows.val
    · exact ⟨SchedulerTickDecision.DrainReleasingSlot,
        (decide_scheduler_tick_drain_iff_ok pending_intents transitional_workflows cleanup_workflows).mpr hc⟩
    · have hc0 : cleanup_workflows.val = 0 := by omega
      by_cases hFg : 0 < pending_intents.val ∨ 0 < transitional_workflows.val
      · exact ⟨SchedulerTickDecision.DispatchWork,
          (decide_scheduler_tick_dispatch_iff_ok pending_intents transitional_workflows cleanup_workflows).mpr
            ⟨hc0, hFg⟩⟩
      · have hp0 : pending_intents.val = 0 := by omega
        have ht0 : transitional_workflows.val = 0 := by omega
        exact ⟨SchedulerTickDecision.Sleep,
          (decide_scheduler_tick_sleep_iff_ok pending_intents transitional_workflows cleanup_workflows).mpr
            ⟨hp0, ht0, hc0⟩⟩

@[qedup.proof of := DecideWorkerWakeExhaustive]
theorem decide_worker_wake_exhaustive_ok : DecideWorkerWakeExhaustive := by
  intro worker_outcome short_retry_enabled retry_scheduled
  cases worker_outcome with
  | none =>
    cases short_retry_enabled <;> cases retry_scheduled <;>
      simp [decide_worker_wake]
  | some b =>
    cases b <;> cases short_retry_enabled <;> cases retry_scheduled <;>
      simp [decide_worker_wake]

@[qedup.proof of := MaintenanceNeverSelfWakes]
theorem maintenance_never_self_wakes_ok : MaintenanceNeverSelfWakes := by
  intro short_retry_enabled retry_scheduled
  refine ⟨?_, ?_⟩
  · simp [classify_candidate]
  · simp [decide_worker_wake]

end Proofs.Units.HostService.Scheduler
