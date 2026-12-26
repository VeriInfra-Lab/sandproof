import Qedup
import Aeneas
import Extracted.SandproofCenterCore.Types
import Extracted.SandproofCenterCore.Funs

namespace Proofs.Units.CenterCore.LifecycleState

open Aeneas Aeneas.Std Result
open Extracted.SandproofCenterCore
open Extracted.SandproofCenterCore.model
open Extracted.SandproofCenterCore.lifecycle
open Extracted.SandproofCenterCore.lifecycle.validation
open Extracted.SandproofCenterCore.lifecycle.renewal
open Extracted.SandproofCenterCore.lifecycle.resume
open Extracted.SandproofCenterCore.lifecycle.unloaded

/-- Exact iff characterization of `valid_predecessor_effective_end`: both uncompacted histories
(`expected_version = previous_accepted_version` requiring `previous_end = prior_end_at_ms`) and
SDK-renewal-compacted histories (`expected_version ≠ previous_accepted_version`) pass iff
`prior_started_at_ms < previous_end ≤ prior_max_end_at_ms`. -/
@[qedup.spec id := "valid_predecessor_effective_end_exact", root := "sandproof_center_core::lifecycle::validation::valid_predecessor_effective_end"]
def ValidPredecessorEffectiveEndExact : Prop :=
  ∀ (previous_end prior_started_at_ms prior_end_at_ms prior_max_end_at_ms
    expected_version previous_accepted_version : Std.U64),
    valid_predecessor_effective_end previous_end prior_started_at_ms prior_end_at_ms
      prior_max_end_at_ms expected_version previous_accepted_version = ok true ↔
      (prior_started_at_ms.val < previous_end.val ∧
       previous_end.val ≤ prior_max_end_at_ms.val ∧
       (expected_version ≠ previous_accepted_version ∨ previous_end = prior_end_at_ms))

/-- Exact iff characterization of `valid_unload_observation_lifetime` across `Pending`,
`Unloaded`, and `OriginalContinued` against the predecessor's effective end time `previous_end`. -/
@[qedup.spec id := "valid_unload_observation_lifetime_exact", root := "sandproof_center_core::lifecycle::validation::valid_unload_observation_lifetime"]
def ValidUnloadObservationLifetimeExact : Prop :=
  ∀ (prior : sandproof_protocol.lifecycle.observation.CurrentReadyFacts)
    (previous_end : Std.U64),
    valid_unload_observation_lifetime
      sandproof_protocol.lifecycle.unload.UnloadOutcome.Pending
      prior previous_end = ok false ∧
    (∀ (facts : sandproof_protocol.lifecycle.unload.UnloadedFacts),
      valid_unload_observation_lifetime
        (sandproof_protocol.lifecycle.unload.UnloadOutcome.Unloaded facts)
        prior previous_end = ok true ↔
        (facts.started_at_ms = prior.started_at_ms ∧
         facts.end_at_ms = previous_end ∧
         facts.max_end_at_ms = prior.max_end_at_ms ∧
         facts.startup_deadline_ms = prior.startup_deadline_ms)) ∧
    (∀ (facts : sandproof_protocol.lifecycle.observation.CurrentReadyFacts),
      valid_unload_observation_lifetime
        (sandproof_protocol.lifecycle.unload.UnloadOutcome.OriginalContinued facts)
        prior previous_end = ok true ↔
        (facts.started_at_ms = prior.started_at_ms ∧
         facts.end_at_ms = previous_end ∧
         facts.max_end_at_ms = prior.max_end_at_ms ∧
         facts.startup_deadline_ms = prior.startup_deadline_ms ∧
         prior.started_at_ms.val ≤ facts.observed_at_ms.val ∧
         facts.observed_at_ms.val < previous_end.val))

/-- Exact iff characterization of `valid_renew_followup_core` together with `extend_only`
monotonicity: when `extend_only = true` and `running = some facts`, passing validation guarantees
`previous_end.val ≤ facts.end_at_ms.val ≤ prior.max_end_at_ms.val`. -/
@[qedup.spec id := "valid_renew_followup_core_exact", root := "sandproof_center_core::lifecycle::validation::valid_renew_followup_core"]
def ValidRenewFollowupCoreExact : Prop :=
  ∀ (expected_matches session_matches extend_only actual_extend incarnation_matches : Bool)
    (timeout_secs accepted_at_ms : Std.U64)
    (end_at_ms : Std.I64)
    (previous_end expected_version previous_accepted_version : Std.U64)
    (prior : sandproof_protocol.lifecycle.observation.CurrentReadyFacts)
    (terminal_is_none : Bool)
    (running : Option sandproof_protocol.lifecycle.observation.CurrentReadyFacts)
    (renewed_facts_ok : Bool),
    (valid_renew_followup_core expected_matches session_matches extend_only actual_extend
      incarnation_matches timeout_secs accepted_at_ms end_at_ms previous_end expected_version
      previous_accepted_version prior terminal_is_none running renewed_facts_ok = ok true ↔
      (expected_matches = true ∧
       session_matches = true ∧
       extend_only = actual_extend ∧
       incarnation_matches = true ∧
       0 < timeout_secs.val ∧
       0 ≤ end_at_ms.val ∧
       min (accepted_at_ms.val + timeout_secs.val * 1000) prior.max_end_at_ms.val =
         Int.toNat end_at_ms.val ∧
       accepted_at_ms.val < previous_end.val ∧
       prior.started_at_ms.val < previous_end.val ∧
       previous_end.val ≤ prior.max_end_at_ms.val ∧
       (expected_version ≠ previous_accepted_version ∨ previous_end = prior.end_at_ms) ∧
       accepted_at_ms.val < prior.max_end_at_ms.val ∧
       terminal_is_none = true ∧
       (∀ facts, running = some facts →
         renewed_facts_ok = true ∧
         facts.started_at_ms = prior.started_at_ms ∧
         facts.max_end_at_ms = prior.max_end_at_ms ∧
         facts.startup_deadline_ms = prior.startup_deadline_ms ∧
         facts.end_at_ms.val =
           (if extend_only then max previous_end.val (Int.toNat end_at_ms.val)
            else Int.toNat end_at_ms.val)))) ∧
    (∀ facts,
      extend_only = true →
      running = some facts →
      valid_renew_followup_core expected_matches session_matches extend_only actual_extend
        incarnation_matches timeout_secs accepted_at_ms end_at_ms previous_end expected_version
        previous_accepted_version prior terminal_is_none running renewed_facts_ok = ok true →
      previous_end.val ≤ facts.end_at_ms.val ∧ facts.end_at_ms.val ≤ prior.max_end_at_ms.val)

/-- Exact iff characterization of `valid_create_record_core`: initial create records require
position 0, accepted version 1, no predecessor end time, `ExpectedSession.Absent`, target
incarnation 1, valid create binding, bounded options, positive startup timeout summing exactly
to `startup_deadline_ms`, no terminal observation, and matching running facts. -/
@[qedup.spec id := "valid_create_record_core_exact", root := "sandproof_center_core::lifecycle::validation::valid_create_record_core"]
def ValidCreateRecordCoreExact : Prop :=
  ∀ (position : Std.Usize) (accepted_version : Std.U64) (has_previous_effective_end : Bool)
    (expected : sandproof_protocol.lifecycle.identity.ExpectedSession)
    (target_incarnation : Std.U64) (create_valid : Bool)
    (options_len : Std.Usize) (max_options_bytes : Std.U32)
    (parameters_match : Bool) (startup_timeout_ms accepted_at_ms startup_deadline_ms : Std.U64)
    (has_terminal running_matches : Bool),
    valid_create_record_core position accepted_version has_previous_effective_end expected
      target_incarnation create_valid options_len max_options_bytes parameters_match
      startup_timeout_ms accepted_at_ms startup_deadline_ms has_terminal running_matches =
      ok true ↔
      (position.val = 0 ∧
       accepted_version.val = 1 ∧
       has_previous_effective_end = false ∧
       expected = sandproof_protocol.lifecycle.identity.ExpectedSession.Absent ∧
       target_incarnation.val = 1 ∧
       create_valid = true ∧
       options_len.val ≤ max_options_bytes.val ∧
       parameters_match = true ∧
       0 < startup_timeout_ms.val ∧
       accepted_at_ms.val + startup_timeout_ms.val = startup_deadline_ms.val ∧
       startup_deadline_ms.val ≤ Std.U64.max ∧
       has_terminal = false ∧
       running_matches = true)

/-- Exact iff characterization of `valid_create_refusal_session`: a refused create session is
valid iff it has no create refusal, or has exactly 2 operations ending in `Destroy` with no
running facts anywhere in its history. -/
@[qedup.spec id := "valid_create_refusal_session_exact", root := "sandproof_center_core::lifecycle::validation::valid_create_refusal_session"]
def ValidCreateRefusalSessionExact : Prop :=
  ∀ (has_create_refusal : Bool) (operations_len : Std.Usize)
    (last_is_destroy any_running : Bool),
    valid_create_refusal_session has_create_refusal operations_len last_is_destroy
      any_running = ok true ↔
      (has_create_refusal = false ∨
       (operations_len.val = 2 ∧ last_is_destroy = true ∧ any_running = false))

/-- Exact iff characterization of `valid_version_link_fields`: forbids `ExpectedSession.Absent`,
permits contiguous `expected = prior_version`, and permits a compaction hole only when
`prior_version < expected ≤ compacted_sdk_through < confirmed_version`. -/
@[qedup.spec id := "valid_version_link_fields_exact", root := "sandproof_center_core::lifecycle::renewal::valid_version_link_fields"]
def ValidVersionLinkFieldsExact : Prop :=
  ∀ (prior_version : Std.U64)
    (expected : sandproof_protocol.lifecycle.identity.ExpectedSession)
    (compacted_sdk_through confirmed_version : Option Std.U64),
    valid_version_link_fields prior_version expected compacted_sdk_through confirmed_version =
      ok true ↔
      (∃ v : Std.U64,
        expected = sandproof_protocol.lifecycle.identity.ExpectedSession.Version v ∧
        (v = prior_version ∨
         (∃ through confirmed : Std.U64,
           compacted_sdk_through = some through ∧
           confirmed_version = some confirmed ∧
           prior_version.val < v.val ∧
           v.val ≤ through.val ∧
           v.val < confirmed.val)))

/-- Exact iff characterization of `valid_renewal_checkpoint_core`: enforces confirmation order,
saved checkpoint match, and valid compaction frontier (`2 ≤ through < confirmed` with recorded
sampled acceptance max and `through` pruned from retained operations). -/
@[qedup.spec id := "valid_renewal_checkpoint_core_exact", root := "sandproof_center_core::lifecycle::renewal::valid_renewal_checkpoint_core"]
def ValidRenewalCheckpointCoreExact : Prop :=
  ∀ (order_valid : Bool) (confirmed_version : Option Std.U64) (saved_matches : Bool)
    (compacted_sdk_through : Option Std.U64)
    (has_compacted_sampled_max through_present_in_operations : Bool),
    valid_renewal_checkpoint_core order_valid confirmed_version saved_matches
      compacted_sdk_through has_compacted_sampled_max through_present_in_operations =
      ok true ↔
      (order_valid = true ∧
       ((confirmed_version = none ∧
         compacted_sdk_through = none ∧
         has_compacted_sampled_max = false) ∨
        (∃ confirmed : Std.U64,
          confirmed_version = some confirmed ∧
          saved_matches = true ∧
          ((compacted_sdk_through = none ∧ has_compacted_sampled_max = false) ∨
           (∃ through : Std.U64,
             compacted_sdk_through = some through ∧
             2 ≤ through.val ∧
             through.val < confirmed.val ∧
             has_compacted_sampled_max = true ∧
             through_present_in_operations = false)))))

/-- Exhaustive classification of `decide_confirm_renewal`: enforces echoed SDK confirmation,
exact saved match, idempotency on replay, strict version monotonicity (`Stale` on regression),
and intact prior checkpoint compaction invariants. -/
@[qedup.spec id := "decide_confirm_renewal_exact", root := "sandproof_center_core::lifecycle::renewal::decide_confirm_renewal"]
def DecideConfirmRenewalExact : Prop :=
  ∀ (confirmed_matches confirmation_matches : Bool) (result_version : Std.U64)
    (previous : Option PreviousRenewalCheck),
    (confirmed_matches = false →
      decide_confirm_renewal confirmed_matches confirmation_matches result_version previous =
        ok (core.result.Result.Err DecisionError.Invalid)) ∧
    (confirmed_matches = true → confirmation_matches = false →
      decide_confirm_renewal confirmed_matches confirmation_matches result_version previous =
        ok (core.result.Result.Err DecisionError.Conflict)) ∧
    (decide_confirm_renewal confirmed_matches confirmation_matches result_version previous =
        ok (core.result.Result.Ok RenewalConfirmationDecision.RecordInitial) ↔
      (confirmed_matches = true ∧ confirmation_matches = true ∧ previous = none)) ∧
    (decide_confirm_renewal confirmed_matches confirmation_matches result_version previous =
        ok (core.result.Result.Ok RenewalConfirmationDecision.Idempotent) ↔
      (confirmed_matches = true ∧ confirmation_matches = true ∧
       ∃ prev : PreviousRenewalCheck, previous = some prev ∧ prev.matches_result = true)) ∧
    (∀ prev : PreviousRenewalCheck,
      confirmed_matches = true → confirmation_matches = true → previous = some prev →
      prev.matches_result = false →
      (result_version.val ≤ prev.accepted_version.val →
        decide_confirm_renewal confirmed_matches confirmation_matches result_version previous =
          ok (core.result.Result.Err DecisionError.Stale)) ∧
      (prev.accepted_version.val < result_version.val → prev.old_record_found = false →
        decide_confirm_renewal confirmed_matches confirmation_matches result_version previous =
          ok (core.result.Result.Err DecisionError.Invalid)) ∧
      (prev.accepted_version.val < result_version.val → prev.old_record_found = true →
        prev.old_saved_matches_and_not_last = false →
        decide_confirm_renewal confirmed_matches confirmation_matches result_version previous =
          ok (core.result.Result.Err DecisionError.Conflict)) ∧
      (prev.accepted_version.val < result_version.val → prev.old_record_found = true →
        prev.old_saved_matches_and_not_last = true → prev.old_has_sampled_time = false →
        decide_confirm_renewal confirmed_matches confirmation_matches result_version previous =
          ok (core.result.Result.Err DecisionError.Invalid))) ∧
    (decide_confirm_renewal confirmed_matches confirmation_matches result_version previous =
        ok (core.result.Result.Ok RenewalConfirmationDecision.CompactAndAdvance) ↔
      (confirmed_matches = true ∧ confirmation_matches = true ∧
       ∃ prev : PreviousRenewalCheck,
         previous = some prev ∧
         prev.matches_result = false ∧
         prev.accepted_version.val < result_version.val ∧
         prev.old_record_found = true ∧
         prev.old_saved_matches_and_not_last = true ∧
         prev.old_has_sampled_time = true))

/-- Exact iff characterization of M7 `resume_node_reachable`: permits only `Accepting` or
`Draining` nodes with fresh heartbeat (`now_ms < healthy_until_ms`) and matching
`expected_protocol_version`, rejecting offline nodes and protocol mismatches even when draining. -/
@[qedup.spec id := "resume_node_reachable_exact", root := "sandproof_center_core::lifecycle::resume::resume_node_reachable"]
def ResumeNodeReachableExact : Prop :=
  ∀ (snapshot : Option ResumeNodeSnapshot) (now_ms : Std.U64)
    (expected_protocol_version : Std.U16),
    resume_node_reachable snapshot now_ms expected_protocol_version = ok true ↔
      (∃ node : ResumeNodeSnapshot,
        snapshot = some node ∧
        (node.mode = NodeMode.Accepting ∨ node.mode = NodeMode.Draining) ∧
        now_ms.val < node.healthy_until_ms.val ∧
        node.protocol_version = expected_protocol_version)

/-- Exact iff characterization of `resume_node_fits_free`: requires the node to exist and
have enough physical `free_execution_slots`, `cpu`, and `memory_bytes` to reacquire the sandbox
compute pool (independent of `free.instances`, which reflects unused retention lanes for new
`Create`). In particular, a full-lane paused host (`free.instances = 0`,
`required.instances ≤ free_execution_slots`) permits `Resume`, whereas a physically full host
(`free_execution_slots = 0`, `required.instances > 0`) strictly rejects `Resume`. -/
@[qedup.spec id := "resume_node_fits_free_exact", root := "sandproof_center_core::lifecycle::resume::resume_node_fits_free"]
def ResumeNodeFitsFreeExact : Prop :=
  ∀ (snapshot : Option ResumeNodeSnapshot)
    (required : sandproof_protocol.internal.lifecycle.Resources),
    (resume_node_fits_free snapshot required = ok true ↔
      (∃ node : ResumeNodeSnapshot,
        snapshot = some node ∧
        required.instances.val ≤ node.free_execution_slots.val ∧
        required.cpu.val ≤ node.free.cpu.val ∧
        required.memory_bytes.val ≤ node.free.memory_bytes.val)) ∧
    (∀ node : ResumeNodeSnapshot,
      snapshot = some node →
      node.free.instances.val = 0 →
      required.instances.val ≤ node.free_execution_slots.val →
      required.cpu.val ≤ node.free.cpu.val →
      required.memory_bytes.val ≤ node.free.memory_bytes.val →
      resume_node_fits_free snapshot required = ok true) ∧
    (∀ node : ResumeNodeSnapshot,
      snapshot = some node →
      node.free_execution_slots.val = 0 →
      0 < required.instances.val →
      resume_node_fits_free snapshot required = ok false)

/-- Exact characterization of `next_capture_step`: computes the running maximum over `Unload`
capture IDs while leaving `maximum` unchanged on all other lifecycle operations. -/
@[qedup.spec id := "next_capture_step_exact", root := "sandproof_center_core::lifecycle::resume::next_capture_step"]
def NextCaptureStepExact : Prop :=
  ∀ (maximum : Std.U64) (op : sandproof_protocol.lifecycle.request.LifecycleOperation),
    (∀ inc cap,
      op = sandproof_protocol.lifecycle.request.LifecycleOperation.Unload inc cap →
      next_capture_step maximum op = ok (if cap.val > maximum then cap.val else maximum)) ∧
    ((∀ inc cap, op ≠ sandproof_protocol.lifecycle.request.LifecycleOperation.Unload inc cap) →
      next_capture_step maximum op = ok maximum)

/-- Exact iff characterization of `next_capture_value`: succeeds with `maximum + 1` iff
`maximum < U64.max`, otherwise rejects with `DecisionError.Exhausted` without wrapping. -/
@[qedup.spec id := "next_capture_value_exact", root := "sandproof_center_core::lifecycle::resume::next_capture_value"]
def NextCaptureValueExact : Prop :=
  ∀ (maximum : Std.U64),
    (maximum.val = Std.U64.max →
      next_capture_value maximum = ok (core.result.Result.Err DecisionError.Exhausted)) ∧
    (maximum.val < Std.U64.max →
      ∃ next : Std.U64,
        next_capture_value maximum = ok (core.result.Result.Ok next) ∧
        next.val = maximum.val + 1)

/-- Exact iff characterization of `resumed_renew_facts_match_prior`: negative `end_at_ms` is
rejected with `Invalid`; non-negative `end_at_ms` preserves all prior lifetime anchors and
matches `max prior.end_at_ms end_at_ms` when `extend_only = true` or `end_at_ms` otherwise. -/
@[qedup.spec id := "resumed_renew_facts_match_prior_exact", root := "sandproof_center_core::lifecycle::resume::resumed_renew_facts_match_prior"]
def ResumedRenewFactsMatchPriorExact : Prop :=
  ∀ (base_matches : Bool)
    (prior facts : sandproof_protocol.lifecycle.observation.CurrentReadyFacts)
    (end_at_ms : Std.I64) (extend_only : Bool),
    (end_at_ms.val < 0 →
      resumed_renew_facts_match_prior base_matches prior facts end_at_ms extend_only =
        ok (core.result.Result.Err DecisionError.Invalid)) ∧
    (0 ≤ end_at_ms.val →
      (resumed_renew_facts_match_prior base_matches prior facts end_at_ms extend_only =
        ok (core.result.Result.Ok true) ↔
        (base_matches = true ∧
         facts.started_at_ms = prior.started_at_ms ∧
         facts.max_end_at_ms = prior.max_end_at_ms ∧
         facts.startup_deadline_ms = prior.startup_deadline_ms ∧
         facts.end_at_ms.val =
           (if extend_only then max prior.end_at_ms.val (Int.toNat end_at_ms.val)
            else Int.toNat end_at_ms.val))))

/-- Exact iff characterization of H12-Center `permits_unload_record_clock_domain`: `Pending` is
always rejected with `Stale`; `Unloaded` requires matching lifetime and center clock
`accepted_ms ≤ now_ms < prior_end_at_ms`; `OriginalContinued` enforces the same center clock
window while bounding `facts.observed_at_ms` strictly in the host's own domain
`[prior_started_at_ms, prior_end_at_ms)` (independent of center `accepted_ms`/`now_ms`). -/
@[qedup.spec id := "permits_unload_record_clock_domain_exact", root := "sandproof_center_core::lifecycle::unloaded::permits_unload_record_clock_domain"]
def PermitsUnloadRecordClockDomainExact : Prop :=
  ∀ (ps pe pm psd accepted_ms now_ms : Std.U64),
    permits_unload_record_clock_domain
      sandproof_protocol.lifecycle.unload.UnloadOutcome.Pending
      ps pe pm psd accepted_ms now_ms = ok (core.result.Result.Err DecisionError.Stale) ∧
    (∀ (facts : sandproof_protocol.lifecycle.unload.UnloadedFacts),
      permits_unload_record_clock_domain
        (sandproof_protocol.lifecycle.unload.UnloadOutcome.Unloaded facts)
        ps pe pm psd accepted_ms now_ms = ok (core.result.Result.Ok ()) ↔
        (facts.started_at_ms = ps ∧
         facts.end_at_ms = pe ∧
         facts.max_end_at_ms = pm ∧
         facts.startup_deadline_ms = psd ∧
         accepted_ms.val ≤ now_ms.val ∧
         now_ms.val < pe.val)) ∧
    (∀ (facts : sandproof_protocol.lifecycle.observation.CurrentReadyFacts),
      permits_unload_record_clock_domain
        (sandproof_protocol.lifecycle.unload.UnloadOutcome.OriginalContinued facts)
        ps pe pm psd accepted_ms now_ms = ok (core.result.Result.Ok ()) ↔
        (facts.started_at_ms = ps ∧
         facts.end_at_ms = pe ∧
         facts.max_end_at_ms = pm ∧
         facts.startup_deadline_ms = psd ∧
         ps.val ≤ facts.observed_at_ms.val ∧
         facts.observed_at_ms.val < pe.val ∧
         accepted_ms.val ≤ now_ms.val ∧
         now_ms.val < pe.val))

/-- Exact iff characterization of `permits_followup_operation_slot`: `Destroy` may occupy up to
`operations_per_sandbox` total slots (`op_count < operations_per_sandbox`), whereas every
non-`Destroy` followup is strictly limited to `operations_per_sandbox - 1` (saturating at 0
when `operations_per_sandbox = 0`, preventing underflow panic), reserving the final operation
slot exclusively for `Destroy`. -/
@[qedup.spec id := "permits_followup_operation_slot_exact", root := "sandproof_center_core::lifecycle::permits_followup_operation_slot"]
def PermitsFollowupOperationSlotExact : Prop :=
  ∀ (op_count : Std.Usize) (operations_per_sandbox : Std.U16) (is_destroy : Bool),
    permits_followup_operation_slot op_count operations_per_sandbox is_destroy = ok true ↔
      op_count.val <
        (if is_destroy then operations_per_sandbox.val else operations_per_sandbox.val - 1)

end Proofs.Units.CenterCore.LifecycleState