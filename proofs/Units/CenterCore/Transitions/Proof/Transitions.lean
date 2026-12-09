import Qedup
import Proofs.Units.CenterCore.Transitions.Contract

namespace Proofs.Units.CenterCore.Transitions

open Aeneas Aeneas.Std Result
open Extracted.SandproofCenterCore
open Extracted.SandproofCenterCore.model
open Extracted.SandproofCenterCore.lifecycle
open Extracted.SandproofCenterCore.lifecycle.unloaded
open Extracted.SandproofCenterCore.lifecycle.resume
open Extracted.SandproofCenterCore.lifecycle.ready

@[qedup.proof of := DecideUnloadObservationRejectsStaleOrTerminating]
theorem decide_unload_observation_rejects_stale_or_terminating_ok :
    DecideUnloadObservationRejectsStaleOrTerminating := by
  intro matches_request terminating is_pending has_saved saved_matches valid_lifetime
    accepted_ms prior_end_at_ms now_ms h
  rcases h with rfl | rfl
  · simp [decide_unload_observation]
  · cases matches_request <;> simp [decide_unload_observation]

@[qedup.proof of := DecideUnloadObservationSavedIdempotentOrConflict]
theorem decide_unload_observation_saved_idempotent_or_conflict_ok :
    DecideUnloadObservationSavedIdempotentOrConflict := by
  intro saved_matches valid_lifetime accepted_ms prior_end_at_ms now_ms
  constructor <;> intro h <;> subst h <;> simp [decide_unload_observation]

@[qedup.proof of := UnloadOutcomeLifetimeValidUnloadedIff]
theorem unload_outcome_lifetime_valid_unloaded_iff_ok :
    UnloadOutcomeLifetimeValidUnloadedIff := by
  intro facts ps pe pm psd acc now_ms
  simp only [unload_outcome_lifetime_valid]
  constructor
  · intro h
    by_cases h1 : facts.started_at_ms = ps
    · rw [if_pos h1] at h
      by_cases h2 : facts.end_at_ms = pe
      · rw [if_pos h2] at h
        by_cases h3 : facts.max_end_at_ms = pm
        · rw [if_pos h3] at h
          simp only [ok.injEq, decide_eq_true_eq] at h
          exact ⟨h1, h2, h3, h⟩
        · rw [if_neg h3] at h
          simp at h
      · rw [if_neg h2] at h
        simp at h
    · rw [if_neg h1] at h
      simp at h
  · rintro ⟨h1, h2, h3, h4⟩
    simp [h1, h2, h3, h4]

@[qedup.proof of := PermitsResumeAdmissionGuards]
theorem permits_resume_admission_guards_ok :
    PermitsResumeAdmissionGuards := by
  intro phase terminating has_unloaded_source node_reachable
    sampled_at_ms end_at_ms max_end_at_ms now_ms op_count ops_limit
  constructor
  · intro h
    cases phase <;>
      simp [permits_resume_admission,
        core.cmp.PartialEq.ne.trait_default,
        core.cmp.PartialEq.ne.default,
        SessionPhase.Insts.CoreCmpPartialEqSessionPhase.eq,
        SessionPhase.read_discriminant,
        bind_tc_ok] at h ⊢
    rcases h with rfl | rfl
    · simp
    · cases terminating <;> simp
  · rintro ⟨rfl, rfl, rfl, hExpired⟩
    unfold permits_resume_admission
    simp only [core.cmp.PartialEq.ne.trait_default,
      core.cmp.PartialEq.ne.default,
      SessionPhase.Insts.CoreCmpPartialEqSessionPhase.eq,
      SessionPhase.read_discriminant,
      bind_tc_ok]
    rw [if_neg (by decide)]
    rw [if_neg (by decide)]
    rw [if_pos trivial]
    by_cases h1 : now_ms < sampled_at_ms
    · rw [if_pos h1]
    · rw [if_neg h1]
      by_cases h2 : now_ms ≥ end_at_ms
      · rw [if_pos h2]
      · rw [if_neg h2]
        have h3 : now_ms ≥ max_end_at_ms := by
          rcases hExpired with h | h | h
          · exact absurd h h1
          · exact absurd h h2
          · exact h
        rw [if_pos h3]

@[qedup.proof of := DecideResumeObservationStateLostIrreversible]
theorem decide_resume_observation_state_lost_irreversible_ok :
    DecideResumeObservationStateLostIrreversible := by
  intro lost_origin_ok facts_match has_saved_running saved_lifetime_matches
  simp [decide_resume_observation]

@[qedup.proof of := DecideResumeObservationLostVsObserved]
theorem decide_resume_observation_lost_vs_observed_ok :
    DecideResumeObservationLostVsObserved := by
  intro facts_match has_saved_running saved_lifetime_matches
  simp [decide_resume_observation]

@[qedup.proof of := DecideTerminalObservationGuards]
theorem decide_terminal_observation_guards_ok :
    DecideTerminalObservationGuards := by
  intro is_pending is_cleaned retention_started acceptance_times_ok recorded_at_ms now_ms
  simp [decide_terminal_observation]

end Proofs.Units.CenterCore.Transitions
