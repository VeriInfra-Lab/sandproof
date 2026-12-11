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

/-- Once an unload observation is saved, an identical replay is a `NoOp` and any conflicting
observation is rejected with `Conflict`. -/
@[qedup.spec id := "decide_unload_observation_saved_idempotent_or_conflict", root := "sandproof_center_core::lifecycle::unloaded::decide_unload_observation"]
def DecideUnloadObservationSavedIdempotentOrConflict : Prop :=
  ∀ (saved_matches valid_lifetime : Bool) (accepted_ms prior_end_at_ms now_ms : Std.U64),
    (saved_matches = true →
      decide_unload_observation true false false true saved_matches valid_lifetime
        accepted_ms prior_end_at_ms now_ms =
        ok (core.result.Result.Ok UnloadObservationDecision.NoOp)) ∧
    (saved_matches = false →
      decide_unload_observation true false false true saved_matches valid_lifetime
        accepted_ms prior_end_at_ms now_ms =
        ok (core.result.Result.Err DecisionError.Conflict))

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

/-- Resume admission requires `SessionPhase.Unloaded`, non-terminating, an unloaded source, and a
non-expired clock within `[sampled_at_ms, min(end_at_ms, max_end_at_ms))`. -/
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
        ok (core.result.Result.Err DecisionError.Stale))

/-- Once `resume_state_lost` is true, any subsequent `Observed` resume readiness is rejected with
`Conflict` (prevents reviving or rolling back a `StateLost` session). -/
@[qedup.spec id := "decide_resume_observation_state_lost_irreversible", root := "sandproof_center_core::lifecycle::resume::decide_resume_observation"]
def DecideResumeObservationStateLostIrreversible : Prop :=
  ∀ (lost_origin_ok facts_match has_saved_running saved_lifetime_matches : Bool),
    decide_resume_observation false true true false lost_origin_ok true facts_match
      has_saved_running saved_lifetime_matches =
      ok (core.result.Result.Err DecisionError.Conflict)

/-- `decide_resume_observation` cleanly separates `StateLost` (requiring valid lost origin) from
`Observed` (requiring matching facts and immutable saved lifetime). -/
@[qedup.spec id := "decide_resume_observation_lost_vs_observed", root := "sandproof_center_core::lifecycle::resume::decide_resume_observation"]
def DecideResumeObservationLostVsObserved : Prop :=
  ∀ (facts_match has_saved_running saved_lifetime_matches : Bool),
    decide_resume_observation false true true true true false facts_match
      has_saved_running saved_lifetime_matches =
      ok (core.result.Result.Ok ResumeObservationDecision.MarkStateLost) ∧
    decide_resume_observation false true true true false false facts_match
      has_saved_running saved_lifetime_matches =
      ok (core.result.Result.Err DecisionError.Unavailable) ∧
    decide_resume_observation false true true false false false true false false =
      ok (core.result.Result.Ok ResumeObservationDecision.RecordRunning)

/-- Terminal observation guards: stale requests fail with `Stale`, `Pending` is always a `NoOp`,
and already-`Cleaned` sessions with retention started never overwrite their retention window. -/
@[qedup.spec id := "decide_terminal_observation_guards", root := "sandproof_center_core::lifecycle::ready::decide_terminal_observation"]
def DecideTerminalObservationGuards : Prop :=
  ∀ (is_pending is_cleaned retention_started acceptance_times_ok : Bool)
    (recorded_at_ms now_ms : Std.U64),
    decide_terminal_observation false is_pending is_cleaned retention_started
      acceptance_times_ok recorded_at_ms now_ms =
      ok (core.result.Result.Err DecisionError.Stale) ∧
    decide_terminal_observation true true is_cleaned retention_started
      acceptance_times_ok recorded_at_ms now_ms =
      ok (core.result.Result.Ok TerminalObservationDecision.NoOp) ∧
    decide_terminal_observation true false true true acceptance_times_ok recorded_at_ms now_ms =
      ok (core.result.Result.Ok TerminalObservationDecision.NoOp)

end Proofs.Units.CenterCore.Transitions
