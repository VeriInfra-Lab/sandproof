import Qedup
import Aeneas
import Extracted.SandproofCenterCore.Types
import Extracted.SandproofCenterCore.Funs

namespace Proofs.Units.CenterCore.Transitions

open Aeneas Aeneas.Std Result
open Extracted.SandproofCenterCore
open Extracted.SandproofCenterCore.model
open Extracted.SandproofCenterCore.lifecycle
open Extracted.SandproofCenterCore.lifecycle.unloaded
open Extracted.SandproofCenterCore.lifecycle.resume
open Extracted.SandproofCenterCore.lifecycle.ready

/-- Foreign or terminating unload observations are always rejected as `Stale`. -/
@[qedup.spec id := "decide_unload_observation_rejects_stale_or_terminating", root := "sandproof_center_core::lifecycle::unloaded::decide_unload_observation"]
def DecideUnloadObservationRejectsStaleOrTerminating : Prop :=
  ∀ (matches_request terminating is_pending has_saved saved_matches valid_lifetime : Bool)
    (accepted_ms prior_end_at_ms now_ms : Std.U64),
    (matches_request = false ∨ terminating = true) →
    decide_unload_observation matches_request terminating is_pending has_saved saved_matches
      valid_lifetime accepted_ms prior_end_at_ms now_ms =
      ok (core.result.Result.Err DecisionError.Stale)

/-- Complete classification of `decide_unload_observation`: pending observations are `NoOp`,
saved observations replay (`NoOp`) or conflict (`Conflict`), invalid/early/expired observations
are rejected with `Stale`, and valid fresh observations yield `RecordNew`. -/
@[qedup.spec id := "decide_unload_observation_saved_idempotent_or_conflict", root := "sandproof_center_core::lifecycle::unloaded::decide_unload_observation"]
def DecideUnloadObservationSavedIdempotentOrConflict : Prop :=
  ∀ (is_pending has_saved saved_matches valid_lifetime : Bool)
    (accepted_ms prior_end_at_ms now_ms : Std.U64),
    decide_unload_observation true false true has_saved saved_matches valid_lifetime
      accepted_ms prior_end_at_ms now_ms =
      ok (core.result.Result.Ok UnloadObservationDecision.NoOp) ∧
    (saved_matches = true →
      decide_unload_observation true false false true saved_matches valid_lifetime
        accepted_ms prior_end_at_ms now_ms =
        ok (core.result.Result.Ok UnloadObservationDecision.NoOp)) ∧
    (saved_matches = false →
      decide_unload_observation true false false true saved_matches valid_lifetime
        accepted_ms prior_end_at_ms now_ms =
        ok (core.result.Result.Err DecisionError.Conflict)) ∧
    ((valid_lifetime = false ∨ now_ms < accepted_ms ∨ now_ms ≥ prior_end_at_ms) →
      decide_unload_observation true false false false saved_matches valid_lifetime
        accepted_ms prior_end_at_ms now_ms =
        ok (core.result.Result.Err DecisionError.Stale)) ∧
    (decide_unload_observation true false is_pending has_saved saved_matches valid_lifetime
        accepted_ms prior_end_at_ms now_ms =
        ok (core.result.Result.Ok UnloadObservationDecision.RecordNew) ↔
      (is_pending = false ∧
       has_saved = false ∧
       valid_lifetime = true ∧
       accepted_ms.val ≤ now_ms.val ∧
       now_ms.val < prior_end_at_ms.val))

/-- An `Unloaded` outcome passes lifetime validation iff all 4 lifetime bounds match the prior
running execution exactly. -/
@[qedup.spec id := "unload_outcome_lifetime_valid_unloaded_iff", root := "sandproof_center_core::lifecycle::unloaded::unload_outcome_lifetime_valid"]
def UnloadOutcomeLifetimeValidUnloadedIff : Prop :=
  ∀ (facts : sandproof_protocol.lifecycle.unload.UnloadedFacts)
    (ps pe pm psd acc now_ms : Std.U64),
    unload_outcome_lifetime_valid
      (sandproof_protocol.lifecycle.unload.UnloadOutcome.Unloaded facts)
      ps pe pm psd acc now_ms = ok true ↔
      (facts.started_at_ms = ps ∧
       facts.end_at_ms = pe ∧
       facts.max_end_at_ms = pm ∧
       facts.startup_deadline_ms = psd)

/-- Exact iff characterization of `unload_outcome_lifetime_valid` across all 3 `UnloadOutcome`
variants (`Pending`, `Unloaded`, and `OriginalContinued` in the host's own clock domain). -/
@[qedup.spec id := "unload_outcome_lifetime_valid_exact", root := "sandproof_center_core::lifecycle::unloaded::unload_outcome_lifetime_valid"]
def UnloadOutcomeLifetimeValidExact : Prop :=
  ∀ (ps pe pm psd acc now_ms : Std.U64),
    unload_outcome_lifetime_valid
      sandproof_protocol.lifecycle.unload.UnloadOutcome.Pending
      ps pe pm psd acc now_ms = ok false ∧
    (∀ (facts : sandproof_protocol.lifecycle.unload.UnloadedFacts),
      unload_outcome_lifetime_valid
        (sandproof_protocol.lifecycle.unload.UnloadOutcome.Unloaded facts)
        ps pe pm psd acc now_ms = ok true ↔
        (facts.started_at_ms = ps ∧
         facts.end_at_ms = pe ∧
         facts.max_end_at_ms = pm ∧
         facts.startup_deadline_ms = psd)) ∧
    (∀ (facts : sandproof_protocol.lifecycle.observation.CurrentReadyFacts),
      unload_outcome_lifetime_valid
        (sandproof_protocol.lifecycle.unload.UnloadOutcome.OriginalContinued facts)
        ps pe pm psd acc now_ms = ok true ↔
        (facts.started_at_ms = ps ∧
         facts.end_at_ms = pe ∧
         facts.max_end_at_ms = pm ∧
         facts.startup_deadline_ms = psd ∧
         ps.val ≤ facts.observed_at_ms.val ∧
         facts.observed_at_ms.val < pe.val))

/-- Resume admission requires `SessionPhase.Unloaded`, non-terminating, an unloaded source, a
non-expired clock within `[sampled_at_ms, min(end_at_ms, max_end_at_ms))`, a reachable node,
and remaining operation capacity (`op_count < ops_limit`). -/
@[qedup.spec id := "permits_resume_admission_guards", root := "sandproof_center_core::lifecycle::resume::permits_resume_admission"]
def PermitsResumeAdmissionGuards : Prop :=
  ∀ (phase : SessionPhase) (terminating has_unloaded_source node_reachable : Bool)
    (sampled_at_ms end_at_ms max_end_at_ms now_ms : Std.U64)
    (op_count ops_limit : Std.Usize),
    ((phase ≠ SessionPhase.Unloaded ∨ terminating = true ∨ has_unloaded_source = false) →
      permits_resume_admission phase terminating has_unloaded_source sampled_at_ms end_at_ms
        max_end_at_ms now_ms node_reachable op_count ops_limit =
        ok (core.result.Result.Err DecisionError.Conflict)) ∧
    ((phase = SessionPhase.Unloaded ∧ terminating = false ∧ has_unloaded_source = true ∧
      (now_ms < sampled_at_ms ∨ now_ms ≥ end_at_ms ∨ now_ms ≥ max_end_at_ms)) →
      permits_resume_admission phase terminating has_unloaded_source sampled_at_ms end_at_ms
        max_end_at_ms now_ms node_reachable op_count ops_limit =
        ok (core.result.Result.Err DecisionError.Stale)) ∧
    ((phase = SessionPhase.Unloaded ∧ terminating = false ∧ has_unloaded_source = true ∧
      sampled_at_ms.val ≤ now_ms.val ∧ now_ms.val < end_at_ms.val ∧
      now_ms.val < max_end_at_ms.val ∧ node_reachable = false) →
      permits_resume_admission phase terminating has_unloaded_source sampled_at_ms end_at_ms
        max_end_at_ms now_ms node_reachable op_count ops_limit =
        ok (core.result.Result.Err DecisionError.Unavailable)) ∧
    ((phase = SessionPhase.Unloaded ∧ terminating = false ∧ has_unloaded_source = true ∧
      sampled_at_ms.val ≤ now_ms.val ∧ now_ms.val < end_at_ms.val ∧
      now_ms.val < max_end_at_ms.val ∧ node_reachable = true ∧
      op_count.val ≥ ops_limit.val) →
      permits_resume_admission phase terminating has_unloaded_source sampled_at_ms end_at_ms
        max_end_at_ms now_ms node_reachable op_count ops_limit =
        ok (core.result.Result.Err DecisionError.Capacity)) ∧
    (permits_resume_admission phase terminating has_unloaded_source sampled_at_ms end_at_ms
        max_end_at_ms now_ms node_reachable op_count ops_limit =
        ok (core.result.Result.Ok ()) ↔
      (phase = SessionPhase.Unloaded ∧
       terminating = false ∧
       has_unloaded_source = true ∧
       sampled_at_ms.val ≤ now_ms.val ∧
       now_ms.val < end_at_ms.val ∧
       now_ms.val < max_end_at_ms.val ∧
       node_reachable = true ∧
       op_count.val < ops_limit.val))

/-- Once `resume_state_lost` is true, any subsequent `Observed` resume readiness is rejected with
`Conflict` (prevents reviving or rolling back a `StateLost` session). -/
@[qedup.spec id := "decide_resume_observation_state_lost_irreversible", root := "sandproof_center_core::lifecycle::resume::decide_resume_observation"]
def DecideResumeObservationStateLostIrreversible : Prop :=
  ∀ (lost_origin_ok facts_match has_saved_running saved_lifetime_matches : Bool),
    decide_resume_observation false true true false lost_origin_ok true facts_match
      has_saved_running saved_lifetime_matches =
      ok (core.result.Result.Err DecisionError.Conflict)

/-- Exhaustive classification of `decide_resume_observation` across stale/terminating, `StateLost`,
fact/saved-lifetime conflicts, `KeepExisting`, and `RecordRunning`. -/
@[qedup.spec id := "decide_resume_observation_lost_vs_observed", root := "sandproof_center_core::lifecycle::resume::decide_resume_observation"]
def DecideResumeObservationLostVsObserved : Prop :=
  ∀ (terminating current_matches origin_matches is_state_lost lost_origin_ok
    current_resume_state_lost facts_match has_saved_running saved_lifetime_matches : Bool),
    ((terminating = true ∨ current_matches = false ∨ origin_matches = false) →
      decide_resume_observation terminating current_matches origin_matches is_state_lost
        lost_origin_ok current_resume_state_lost facts_match has_saved_running
        saved_lifetime_matches =
        ok (core.result.Result.Err DecisionError.Stale)) ∧
    (terminating = false → current_matches = true → origin_matches = true →
      (is_state_lost = true → lost_origin_ok = true →
        decide_resume_observation terminating current_matches origin_matches is_state_lost
          lost_origin_ok current_resume_state_lost facts_match has_saved_running
          saved_lifetime_matches =
          ok (core.result.Result.Ok ResumeObservationDecision.MarkStateLost)) ∧
      (is_state_lost = true → lost_origin_ok = false →
        decide_resume_observation terminating current_matches origin_matches is_state_lost
          lost_origin_ok current_resume_state_lost facts_match has_saved_running
          saved_lifetime_matches =
          ok (core.result.Result.Err DecisionError.Unavailable)) ∧
      (is_state_lost = false → (current_resume_state_lost = true ∨ facts_match = false) →
        decide_resume_observation terminating current_matches origin_matches is_state_lost
          lost_origin_ok current_resume_state_lost facts_match has_saved_running
          saved_lifetime_matches =
          ok (core.result.Result.Err DecisionError.Conflict)) ∧
      (is_state_lost = false → current_resume_state_lost = false → facts_match = true →
        has_saved_running = true → saved_lifetime_matches = false →
        decide_resume_observation terminating current_matches origin_matches is_state_lost
          lost_origin_ok current_resume_state_lost facts_match has_saved_running
          saved_lifetime_matches =
          ok (core.result.Result.Err DecisionError.Conflict)) ∧
      (is_state_lost = false → current_resume_state_lost = false → facts_match = true →
        has_saved_running = true → saved_lifetime_matches = true →
        decide_resume_observation terminating current_matches origin_matches is_state_lost
          lost_origin_ok current_resume_state_lost facts_match has_saved_running
          saved_lifetime_matches =
          ok (core.result.Result.Ok ResumeObservationDecision.KeepExisting)) ∧
      (is_state_lost = false → current_resume_state_lost = false → facts_match = true →
        has_saved_running = false →
        decide_resume_observation terminating current_matches origin_matches is_state_lost
          lost_origin_ok current_resume_state_lost facts_match has_saved_running
          saved_lifetime_matches =
          ok (core.result.Result.Ok ResumeObservationDecision.RecordRunning)))

/-- Exhaustive terminal observation guards: stale requests fail with `Stale`, `Pending` is `NoOp`,
already-`Cleaned` sessions start retention iff retention has not started, acceptance times are
healthy, and no clock rollback occurred (`recorded_at_ms ≤ now_ms`), and uncleaned completions
record the terminal result (`RecordTerminal`). -/
@[qedup.spec id := "decide_terminal_observation_guards", root := "sandproof_center_core::lifecycle::ready::decide_terminal_observation"]
def DecideTerminalObservationGuards : Prop :=
  ∀ (matches_request is_pending is_cleaned retention_started acceptance_times_ok : Bool)
    (recorded_at_ms now_ms : Std.U64),
    (matches_request = false →
      decide_terminal_observation matches_request is_pending is_cleaned retention_started
        acceptance_times_ok recorded_at_ms now_ms =
        ok (core.result.Result.Err DecisionError.Stale)) ∧
    (matches_request = true → is_pending = true →
      decide_terminal_observation matches_request is_pending is_cleaned retention_started
        acceptance_times_ok recorded_at_ms now_ms =
        ok (core.result.Result.Ok TerminalObservationDecision.NoOp)) ∧
    (matches_request = true → is_pending = false → is_cleaned = true →
      (retention_started = true ∨ acceptance_times_ok = false ∨
        now_ms.val < recorded_at_ms.val) →
      decide_terminal_observation matches_request is_pending is_cleaned retention_started
        acceptance_times_ok recorded_at_ms now_ms =
        ok (core.result.Result.Ok TerminalObservationDecision.NoOp)) ∧
    (matches_request = true → is_pending = false → is_cleaned = true →
      retention_started = false → acceptance_times_ok = true →
      recorded_at_ms.val ≤ now_ms.val →
      decide_terminal_observation matches_request is_pending is_cleaned retention_started
        acceptance_times_ok recorded_at_ms now_ms =
        ok (core.result.Result.Ok TerminalObservationDecision.StartRetention)) ∧
    (matches_request = true → is_pending = false → is_cleaned = false →
      decide_terminal_observation matches_request is_pending is_cleaned retention_started
        acceptance_times_ok recorded_at_ms now_ms =
        ok (core.result.Result.Ok TerminalObservationDecision.RecordTerminal))

end Proofs.Units.CenterCore.Transitions
