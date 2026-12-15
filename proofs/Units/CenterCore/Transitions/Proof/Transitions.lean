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
  intro is_pending has_saved saved_matches valid_lifetime accepted_ms prior_end_at_ms now_ms
  refine ⟨?_, ?_, ?_, ?_, ?_⟩
  · cases has_saved <;> simp [decide_unload_observation]
  · intro h; subst h; simp [decide_unload_observation]
  · intro h; subst h; simp [decide_unload_observation]
  · intro hBad
    unfold decide_unload_observation
    simp only [↓reduceIte, Bool.false_eq_true]
    rcases hBad with hInv | hEarly | hLate
    · subst hInv; simp
    · have hEarly' : now_ms < accepted_ms := by scalar_tac
      cases valid_lifetime <;> simp [hEarly']
    · have hLate' : now_ms ≥ prior_end_at_ms := by scalar_tac
      cases valid_lifetime <;> by_cases hE : now_ms < accepted_ms <;> simp [hE, hLate']
  · constructor
    · intro hRec
      unfold decide_unload_observation at hRec
      cases is_pending
      · cases has_saved
        · cases valid_lifetime
          · simp at hRec
          · by_cases hE : now_ms < accepted_ms
            · simp [hE] at hRec
            · by_cases hL : now_ms ≥ prior_end_at_ms
              · simp [hE, hL] at hRec
              · exact ⟨rfl, rfl, rfl, by scalar_tac, by scalar_tac⟩
        · cases saved_matches <;> simp at hRec
      · simp at hRec
    · rintro ⟨hPend, hSaved, hValid, hAcc, hEnd⟩
      subst hPend hSaved hValid
      have hNotEarly : ¬(now_ms < accepted_ms) := by scalar_tac
      have hNotLate : ¬(now_ms ≥ prior_end_at_ms) := by scalar_tac
      simp [decide_unload_observation, hNotEarly, hNotLate]

@[qedup.proof of := UnloadOutcomeLifetimeValidExact]
theorem unload_outcome_lifetime_valid_exact_ok :
    UnloadOutcomeLifetimeValidExact := by
  intro ps pe pm psd acc now_ms
  refine ⟨?_, ?_, ?_⟩
  · rfl
  · intro facts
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
          · rw [if_neg h3] at h; simp at h
        · rw [if_neg h2] at h; simp at h
      · rw [if_neg h1] at h; simp at h
    · rintro ⟨h1, h2, h3, h4⟩
      simp [h1, h2, h3, h4]
  · intro facts
    simp only [unload_outcome_lifetime_valid]
    constructor
    · intro h
      by_cases h1 : facts.started_at_ms = ps
      · rw [if_pos h1] at h
        by_cases h2 : facts.end_at_ms = pe
        · rw [if_pos h2] at h
          by_cases h3 : facts.max_end_at_ms = pm
          · rw [if_pos h3] at h
            by_cases h4 : facts.startup_deadline_ms = psd
            · rw [if_pos h4] at h
              by_cases h5 : facts.observed_at_ms >= ps
              · rw [if_pos h5] at h
                simp only [ok.injEq, decide_eq_true_eq] at h
                exact ⟨h1, h2, h3, h4, by scalar_tac, by scalar_tac⟩
              · rw [if_neg h5] at h; simp at h
            · rw [if_neg h4] at h; simp at h
          · rw [if_neg h3] at h; simp at h
        · rw [if_neg h2] at h; simp at h
      · rw [if_neg h1] at h; simp at h
    · rintro ⟨h1, h2, h3, h4, h5, h6⟩
      have h5' : facts.observed_at_ms >= ps := by scalar_tac
      have h6' : facts.observed_at_ms < pe := by scalar_tac
      simp [h1, h2, h3, h4, h5', h6']

@[qedup.proof of := UnloadOutcomeLifetimeValidUnloadedIff]
theorem unload_outcome_lifetime_valid_unloaded_iff_ok :
    UnloadOutcomeLifetimeValidUnloadedIff :=
  fun facts ps pe pm psd acc now_ms =>
    (unload_outcome_lifetime_valid_exact_ok ps pe pm psd acc now_ms).2.1 facts

@[qedup.proof of := PermitsResumeAdmissionGuards]
theorem permits_resume_admission_guards_ok :
    PermitsResumeAdmissionGuards := by
  intro phase terminating has_unloaded_source node_reachable
    sampled_at_ms end_at_ms max_end_at_ms now_ms op_count ops_limit
  refine ⟨?_, ?_, ?_, ?_, ?_⟩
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
    rw [if_neg (by decide), if_neg (by decide), if_pos trivial]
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
  · rintro ⟨rfl, rfl, rfl, h1, h2, h3, rfl⟩
    unfold permits_resume_admission
    simp only [core.cmp.PartialEq.ne.trait_default,
      core.cmp.PartialEq.ne.default,
      SessionPhase.Insts.CoreCmpPartialEqSessionPhase.eq,
      SessionPhase.read_discriminant,
      bind_tc_ok]
    have hn1 : ¬(now_ms < sampled_at_ms) := by scalar_tac
    have hn2 : ¬(now_ms ≥ end_at_ms) := by scalar_tac
    have hn3 : ¬(now_ms ≥ max_end_at_ms) := by scalar_tac
    simp [hn1, hn2, hn3]
  · rintro ⟨rfl, rfl, rfl, h1, h2, h3, rfl, hCap⟩
    unfold permits_resume_admission
    simp only [core.cmp.PartialEq.ne.trait_default,
      core.cmp.PartialEq.ne.default,
      SessionPhase.Insts.CoreCmpPartialEqSessionPhase.eq,
      SessionPhase.read_discriminant,
      bind_tc_ok]
    have hn1 : ¬(now_ms < sampled_at_ms) := by scalar_tac
    have hn2 : ¬(now_ms ≥ end_at_ms) := by scalar_tac
    have hn3 : ¬(now_ms ≥ max_end_at_ms) := by scalar_tac
    have hGe : op_count ≥ ops_limit := by scalar_tac
    simp [hn1, hn2, hn3, hGe]
  · constructor
    · intro hOk
      unfold permits_resume_admission at hOk
      simp only [core.cmp.PartialEq.ne.trait_default,
        core.cmp.PartialEq.ne.default,
        SessionPhase.Insts.CoreCmpPartialEqSessionPhase.eq,
        SessionPhase.read_discriminant,
        bind_tc_ok] at hOk
      cases phase <;> simp at hOk
      cases terminating <;> simp at hOk
      cases has_unloaded_source <;> simp at hOk
      split_ifs at hOk <;> try simp at hOk
      exact ⟨rfl, rfl, rfl, by scalar_tac, by scalar_tac, by scalar_tac, ‹_›, by scalar_tac⟩
    · rintro ⟨rfl, rfl, rfl, h1, h2, h3, rfl, hCap⟩
      unfold permits_resume_admission
      simp only [core.cmp.PartialEq.ne.trait_default,
        core.cmp.PartialEq.ne.default,
        SessionPhase.Insts.CoreCmpPartialEqSessionPhase.eq,
        SessionPhase.read_discriminant,
        bind_tc_ok]
      have hn1 : ¬(now_ms < sampled_at_ms) := by scalar_tac
      have hn2 : ¬(now_ms ≥ end_at_ms) := by scalar_tac
      have hn3 : ¬(now_ms ≥ max_end_at_ms) := by scalar_tac
      have hNotGe : ¬(op_count ≥ ops_limit) := by scalar_tac
      simp [hn1, hn2, hn3, hNotGe]

@[qedup.proof of := DecideResumeObservationStateLostIrreversible]
theorem decide_resume_observation_state_lost_irreversible_ok :
    DecideResumeObservationStateLostIrreversible := by
  intro lost_origin_ok facts_match has_saved_running saved_lifetime_matches
  simp [decide_resume_observation]

@[qedup.proof of := DecideResumeObservationLostVsObserved]
theorem decide_resume_observation_lost_vs_observed_ok :
    DecideResumeObservationLostVsObserved := by
  intro terminating current_matches origin_matches is_state_lost lost_origin_ok
    current_resume_state_lost facts_match has_saved_running saved_lifetime_matches
  refine ⟨?_, ?_⟩
  · intro hStale
    rcases hStale with rfl | rfl | rfl
    · simp [decide_resume_observation]
    · cases terminating <;> simp [decide_resume_observation]
    · cases terminating <;> cases current_matches <;> simp [decide_resume_observation]
  · intro hT hC hO
    subst hT hC hO
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_⟩
    · intro hL hOrigin; subst hL hOrigin; simp [decide_resume_observation]
    · intro hL hOrigin; subst hL hOrigin; simp [decide_resume_observation]
    · intro hL hBad
      subst hL
      rcases hBad with rfl | rfl
      · simp [decide_resume_observation]
      · cases current_resume_state_lost <;> simp [decide_resume_observation]
    · intro hL hCrl hFm hHas hMatch
      subst hL hCrl hFm hHas hMatch
      simp [decide_resume_observation]
    · intro hL hCrl hFm hHas hMatch
      subst hL hCrl hFm hHas hMatch
      simp [decide_resume_observation]
    · intro hL hCrl hFm hHas
      subst hL hCrl hFm hHas
      simp [decide_resume_observation]

@[qedup.proof of := DecideTerminalObservationGuards]
theorem decide_terminal_observation_guards_ok :
    DecideTerminalObservationGuards := by
  intro matches_request is_pending is_cleaned retention_started acceptance_times_ok
    recorded_at_ms now_ms
  refine ⟨?_, ?_, ?_, ?_, ?_⟩
  · intro hMis; subst hMis; simp [decide_terminal_observation]
  · intro hM hP; subst hM hP; simp [decide_terminal_observation]
  · intro hM hP hC hNoOp
    subst hM hP hC
    rcases hNoOp with rfl | rfl | hRb
    · simp [decide_terminal_observation]
    · cases retention_started <;> simp [decide_terminal_observation]
    · have hRb' : now_ms < recorded_at_ms := by scalar_tac
      cases retention_started <;> cases acceptance_times_ok <;>
        simp [decide_terminal_observation, hRb']
  · intro hM hP hC hRs hAt hLe
    subst hM hP hC hRs hAt
    have hNotRb : ¬(now_ms < recorded_at_ms) := by scalar_tac
    simp [decide_terminal_observation, hNotRb]
  · intro hM hP hC
    subst hM hP hC
    simp [decide_terminal_observation]

end Proofs.Units.CenterCore.Transitions
