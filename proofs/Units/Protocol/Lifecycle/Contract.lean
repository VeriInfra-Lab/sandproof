import Qedup
import Aeneas
import Extracted.SandproofProtocol.Types
import Extracted.SandproofProtocol.Funs

namespace Proofs.Units.Protocol.Lifecycle

open Aeneas Aeneas.Std Result
open Extracted.SandproofProtocol

/-- `IncarnationId::checked_next` strictly increments by 1 (never returning 0) and fails closed
with `InternalError.InvalidCounter` at `U64.max` (never wraps around). -/
@[qedup.spec id := "incarnation_id_checked_next_spec", root := "sandproof_protocol::lifecycle::identity::checked_next_incarnation"]
def IncarnationIdCheckedNextSpec : Prop :=
  (∀ (id : lifecycle.identity.IncarnationId),
    id.val = Std.U64.max →
    lifecycle.identity.checked_next_incarnation id =
      ok (core.result.Result.Err internal.InternalError.InvalidCounter)) ∧
  (∀ (id : lifecycle.identity.IncarnationId),
    id.val < Std.U64.max →
    ∃ next : lifecycle.identity.IncarnationId,
      lifecycle.identity.checked_next_incarnation id = ok (core.result.Result.Ok next) ∧
      next.val = id.val + 1 ∧
      next.val > id.val ∧
      next.val ≠ 0)

/-- `RetentionBinding::valid_for` accepts a binding iff `0 < slot ≤ max_slots`. -/
@[qedup.spec id := "retention_binding_valid_for_iff", root := "sandproof_protocol::lifecycle::identity::retention_binding_valid_for"]
def RetentionBindingValidForIff : Prop :=
  ∀ (binding : lifecycle.identity.RetentionBinding) (max_slots : Std.U16),
    lifecycle.identity.retention_binding_valid_for binding max_slots = ok true ↔
      (0 < binding.slot.val ∧ binding.slot.val ≤ max_slots.val)

/-- `expected_accepted_version` maps `Absent` to `Some 1`, strictly increments `Version v` to
`Some (v + 1)` with `v + 1 > 0`, and fails closed (`None`) at `U64.max` (no wraparound). -/
@[qedup.spec id := "expected_accepted_version_spec", root := "sandproof_protocol::lifecycle::authority::expected_accepted_version"]
def ExpectedAcceptedVersionSpec : Prop :=
  (lifecycle.authority.expected_accepted_version lifecycle.identity.ExpectedSession.Absent =
    ok (some 1#u64)) ∧
  (∀ (v : Std.U64),
    v.val = Std.U64.max →
    lifecycle.authority.expected_accepted_version (lifecycle.identity.ExpectedSession.Version v) =
      ok none) ∧
  (∀ (v : Std.U64),
    v.val < Std.U64.max →
    ∃ next : Std.U64,
      lifecycle.authority.expected_accepted_version (lifecycle.identity.ExpectedSession.Version v) =
        ok (some next) ∧
      next.val = v.val + 1 ∧
      0 < next.val)

/-- `validate_lifecycle_request_fields` enforces protocol version (`PROTOCOL_VERSION`), node,
deployment, expectation, and operation-shape invariants in exact error precedence order across
all 6 `ValidationError` arms and `Ok ()`. -/
@[qedup.spec id := "validate_lifecycle_request_guards", root := "sandproof_protocol::lifecycle::request::validate_lifecycle_request_fields"]
def ValidateLifecycleRequestGuards : Prop :=
  (∀ (fields : lifecycle.request.RequestValidationFields),
    lifecycle.request.validate_lifecycle_request_fields fields =
      ok (core.result.Result.Err lifecycle.request.ValidationError.UnsupportedVersion) ↔
    fields.protocol_version ≠ lifecycle.PROTOCOL_VERSION) ∧
  (∀ (fields : lifecycle.request.RequestValidationFields),
    lifecycle.request.validate_lifecycle_request_fields fields =
      ok (core.result.Result.Err lifecycle.request.ValidationError.ForeignNode) ↔
    (fields.protocol_version = lifecycle.PROTOCOL_VERSION ∧
     fields.node_matches = false)) ∧
  (∀ (fields : lifecycle.request.RequestValidationFields),
    lifecycle.request.validate_lifecycle_request_fields fields =
      ok (core.result.Result.Err lifecycle.request.ValidationError.ForeignDeployment) ↔
    (fields.protocol_version = lifecycle.PROTOCOL_VERSION ∧
     fields.node_matches = true ∧
     fields.key_deployment_matches_node = false)) ∧
  (∀ (fields : lifecycle.request.RequestValidationFields),
    lifecycle.request.validate_lifecycle_request_fields fields =
      ok (core.result.Result.Err lifecycle.request.ValidationError.InvalidExpectation) ↔
    (fields.protocol_version = lifecycle.PROTOCOL_VERSION ∧
     fields.node_matches = true ∧
     fields.key_deployment_matches_node = true ∧
     ¬((fields.op_kind = lifecycle.request.LifecycleOperationKind.Create ∧
        fields.expected = lifecycle.identity.ExpectedSession.Absent) ∨
       (fields.op_kind ≠ lifecycle.request.LifecycleOperationKind.Create ∧
        ∃ v : Std.U64,
          fields.expected = lifecycle.identity.ExpectedSession.Version v ∧ 1 ≤ v.val)))) ∧
  (∀ (fields : lifecycle.request.RequestValidationFields),
    lifecycle.request.validate_lifecycle_request_fields fields =
      ok (core.result.Result.Err lifecycle.request.ValidationError.InvalidCreate) ↔
    (fields.protocol_version = lifecycle.PROTOCOL_VERSION ∧
     fields.node_matches = true ∧
     fields.key_deployment_matches_node = true ∧
     fields.op_kind = lifecycle.request.LifecycleOperationKind.Create ∧
     fields.expected = lifecycle.identity.ExpectedSession.Absent ∧
     fields.create_valid = false)) ∧
  (∀ (fields : lifecycle.request.RequestValidationFields),
    lifecycle.request.validate_lifecycle_request_fields fields =
      ok (core.result.Result.Err lifecycle.request.ValidationError.InvalidIncarnation) ↔
    (fields.protocol_version = lifecycle.PROTOCOL_VERSION ∧
     fields.node_matches = true ∧
     fields.key_deployment_matches_node = true ∧
     fields.op_kind = lifecycle.request.LifecycleOperationKind.Resume ∧
     (∃ v : Std.U64,
       fields.expected = lifecycle.identity.ExpectedSession.Version v ∧ 1 ≤ v.val) ∧
     fields.target_incarnation.val ≤ fields.source_incarnation.val)) ∧
  (∀ (fields : lifecycle.request.RequestValidationFields),
    lifecycle.request.validate_lifecycle_request_fields fields = ok (core.result.Result.Ok ()) ↔
      (fields.protocol_version = lifecycle.PROTOCOL_VERSION ∧
       fields.node_matches = true ∧
       fields.key_deployment_matches_node = true ∧
       ((fields.op_kind = lifecycle.request.LifecycleOperationKind.Create ∧
         fields.expected = lifecycle.identity.ExpectedSession.Absent ∧
         fields.create_valid = true) ∨
        (fields.op_kind ≠ lifecycle.request.LifecycleOperationKind.Create ∧
         (∃ v : Std.U64,
           fields.expected = lifecycle.identity.ExpectedSession.Version v ∧ 1 ≤ v.val) ∧
         (fields.op_kind = lifecycle.request.LifecycleOperationKind.Resume →
           fields.source_incarnation.val < fields.target_incarnation.val)))))

/-- `validate_accepted_intent_fields` enforces center, deployment, request validation, retention
slot (`1..=4096`), and non-wrapping `accepted_version` progression in exact error order across all
5 `AcceptedIntentError` arms and `Ok ()`. -/
@[qedup.spec id := "validate_accepted_intent_guards", root := "sandproof_protocol::lifecycle::authority::validate_accepted_intent_fields"]
def ValidateAcceptedIntentGuards : Prop :=
  (∀ (center_matches center_dep_ok : Bool) (req : lifecycle.request.RequestValidationFields)
    (ret : lifecycle.identity.RetentionBinding) (ver : Std.U64),
    lifecycle.authority.validate_accepted_intent_fields
      center_matches center_dep_ok req ret ver =
      ok (core.result.Result.Err lifecycle.authority.AcceptedIntentError.ForeignCenter) ↔
    center_matches = false) ∧
  (∀ (center_matches center_dep_ok : Bool) (req : lifecycle.request.RequestValidationFields)
    (ret : lifecycle.identity.RetentionBinding) (ver : Std.U64),
    lifecycle.authority.validate_accepted_intent_fields
      center_matches center_dep_ok req ret ver =
      ok (core.result.Result.Err lifecycle.authority.AcceptedIntentError.ForeignDeployment) ↔
    (center_matches = true ∧ center_dep_ok = false)) ∧
  (∀ (center_matches center_dep_ok : Bool) (req : lifecycle.request.RequestValidationFields)
    (ret : lifecycle.identity.RetentionBinding) (ver : Std.U64)
    (e : lifecycle.request.ValidationError),
    lifecycle.authority.validate_accepted_intent_fields
      center_matches center_dep_ok req ret ver =
      ok (core.result.Result.Err (lifecycle.authority.AcceptedIntentError.Request e)) ↔
    (center_matches = true ∧
     center_dep_ok = true ∧
     lifecycle.request.validate_lifecycle_request_fields req = ok (core.result.Result.Err e))) ∧
  (∀ (center_matches center_dep_ok : Bool) (req : lifecycle.request.RequestValidationFields)
    (ret : lifecycle.identity.RetentionBinding) (ver : Std.U64),
    lifecycle.authority.validate_accepted_intent_fields
      center_matches center_dep_ok req ret ver =
      ok (core.result.Result.Err lifecycle.authority.AcceptedIntentError.InvalidRetention) ↔
    (center_matches = true ∧
     center_dep_ok = true ∧
     lifecycle.request.validate_lifecycle_request_fields req = ok (core.result.Result.Ok ()) ∧
     (ret.slot.val = 0 ∨ 4096 < ret.slot.val))) ∧
  (∀ (center_matches center_dep_ok : Bool) (req : lifecycle.request.RequestValidationFields)
    (ret : lifecycle.identity.RetentionBinding) (ver : Std.U64),
    lifecycle.authority.validate_accepted_intent_fields
      center_matches center_dep_ok req ret ver =
      ok (core.result.Result.Err lifecycle.authority.AcceptedIntentError.InvalidAcceptedVersion) ↔
    (center_matches = true ∧
     center_dep_ok = true ∧
     lifecycle.request.validate_lifecycle_request_fields req = ok (core.result.Result.Ok ()) ∧
     0 < ret.slot.val ∧
     ret.slot.val ≤ 4096 ∧
     lifecycle.authority.expected_accepted_version req.expected ≠ ok (some ver))) ∧
  (∀ (center_matches center_dep_ok : Bool) (req : lifecycle.request.RequestValidationFields)
    (ret : lifecycle.identity.RetentionBinding) (ver : Std.U64),
    lifecycle.authority.validate_accepted_intent_fields
      center_matches center_dep_ok req ret ver = ok (core.result.Result.Ok ()) ↔
      (center_matches = true ∧
       center_dep_ok = true ∧
       lifecycle.request.validate_lifecycle_request_fields req = ok (core.result.Result.Ok ()) ∧
       0 < ret.slot.val ∧
       ret.slot.val ≤ 4096 ∧
       lifecycle.authority.expected_accepted_version req.expected = ok (some ver)))

/-- `is_terminal_result_fields` accepts a result iff `status = Cleaned`, the operation is
`Destroy`, `accepted_version ≥ 2`, `expected = Version v` with `v ≥ 1`, `center_dep_ok = true`,
retention slot is in `1..=4096`, `request_valid = true`, and `accepted_version` matches
`expected_accepted_version`; non-terminal `Pending` observations never confirm terminal close. -/
@[qedup.spec id := "is_terminal_result_requires_cleaned_destroy", root := "sandproof_protocol::lifecycle::confirmation::is_terminal_result_fields"]
def IsTerminalResultRequiresCleanedDestroy : Prop :=
  ∀ (status : lifecycle.terminal.TerminalStatus) (is_destroy : Bool)
    (accepted_version : Std.U64) (center_dep_ok : Bool)
    (retention : lifecycle.identity.RetentionBinding) (request_valid : Bool)
    (expected : lifecycle.identity.ExpectedSession),
    lifecycle.confirmation.is_terminal_result_fields
      status is_destroy accepted_version center_dep_ok retention request_valid expected = ok true ↔
      (status = lifecycle.terminal.TerminalStatus.Cleaned ∧
       is_destroy = true ∧
       2 ≤ accepted_version.val ∧
       (∃ v : Std.U64, expected = lifecycle.identity.ExpectedSession.Version v ∧ 1 ≤ v.val) ∧
       lifecycle.authority.expected_accepted_version expected = ok (some accepted_version) ∧
       center_dep_ok = true ∧
       0 < retention.slot.val ∧
       retention.slot.val ≤ 4096 ∧
       request_valid = true)

/-- `closed_window_matches_fields` acknowledges a window close iff the observation is a valid
`Cleaned` `Destroy` terminal result matching `terminal`, AND `retired_through = retention.window`. -/
@[qedup.spec id := "closed_window_matches_iff", root := "sandproof_protocol::lifecycle::confirmation::closed_window_matches_fields"]
def ClosedWindowMatchesIff : Prop :=
  ∀ (terminal_matches : Bool) (status : lifecycle.terminal.TerminalStatus)
    (is_destroy : Bool) (accepted_version : Std.U64) (center_dep_ok : Bool)
    (retention : lifecycle.identity.RetentionBinding) (request_valid : Bool)
    (expected : lifecycle.identity.ExpectedSession)
    (retired_through : lifecycle.identity.RetentionWindowId),
    lifecycle.confirmation.closed_window_matches_fields
      terminal_matches status is_destroy accepted_version center_dep_ok retention
      request_valid expected retired_through = ok true ↔
      (terminal_matches = true ∧
       status = lifecycle.terminal.TerminalStatus.Cleaned ∧
       is_destroy = true ∧
       2 ≤ accepted_version.val ∧
       (∃ v : Std.U64, expected = lifecycle.identity.ExpectedSession.Version v ∧ 1 ≤ v.val) ∧
       lifecycle.authority.expected_accepted_version expected = ok (some accepted_version) ∧
       center_dep_ok = true ∧
       0 < retention.slot.val ∧
       retention.slot.val ≤ 4096 ∧
       request_valid = true ∧
       retired_through = retention.window)

/-- Exact characterization of `unload_matches_request_fields`: rejects non-`Unload`, version `< 2`,
non-`Version(v ≥ 1)` expectations, mismatched center deployment, invalid request/retention,
zero material bytes, mismatched `source_incarnation`/`capture`, or invalid lifetime ordering. -/
@[qedup.spec id := "unload_matches_request_spec", root := "sandproof_protocol::lifecycle::unload::unload_matches_request_fields"]
def UnloadMatchesRequestSpec : Prop :=
  ∀ (exp : lifecycle.unload.UnloadExpectation) (outcome : lifecycle.unload.UnloadOutcome),
    lifecycle.unload.unload_matches_request_fields exp outcome = ok true ↔
      (exp.request_matches = true ∧
       exp.is_unload = true ∧
       2 ≤ exp.accepted_version.val ∧
       (∃ v : Std.U64, exp.expected = lifecycle.identity.ExpectedSession.Version v ∧ 1 ≤ v.val) ∧
       lifecycle.authority.expected_accepted_version exp.expected = ok (some exp.accepted_version) ∧
       exp.center_deployment_matches_node = true ∧
       0 < exp.retention.slot.val ∧
       exp.retention.slot.val ≤ 4096 ∧
       exp.request_valid = true ∧
       (outcome = lifecycle.unload.UnloadOutcome.Pending ∨
        (∃ facts, outcome = lifecycle.unload.UnloadOutcome.Unloaded facts ∧
          0 < facts.material_bytes.val ∧
          facts.source_incarnation = exp.source_incarnation ∧
          facts.capture = exp.capture ∧
          facts.started_at_ms.val ≤ facts.startup_deadline_ms.val ∧
          facts.started_at_ms.val < facts.end_at_ms.val ∧
          facts.end_at_ms.val ≤ facts.max_end_at_ms.val) ∨
        (∃ facts, outcome = lifecycle.unload.UnloadOutcome.OriginalContinued facts ∧
          facts.started_at_ms.val ≤ facts.startup_deadline_ms.val ∧
          facts.started_at_ms.val ≤ facts.observed_at_ms.val ∧
          facts.observed_at_ms.val < facts.end_at_ms.val ∧
          facts.end_at_ms.val ≤ facts.max_end_at_ms.val)))

/-- Exact characterization of `facts_match_resumed`: preserves complete source lineage
(`source_incarnation`, `capture`, `manifest_digest`) and complete original lifetime boundaries. -/
@[qedup.spec id := "facts_match_resumed_lineage_iff", root := "sandproof_protocol::lifecycle::resume::facts_match_resumed"]
def FactsMatchResumedLineageIff : Prop :=
  ∀ (facts : lifecycle.observation.CurrentReadyFacts) (is_resume : Bool)
    (src_inc : lifecycle.identity.IncarnationId) (cap : lifecycle.identity.CaptureId)
    (digest_ok : Bool) (source : lifecycle.unload.UnloadedFacts),
    lifecycle.resume.facts_match_resumed facts is_resume src_inc cap digest_ok source = ok true ↔
      (is_resume = true ∧
       source.source_incarnation = src_inc ∧
       source.capture = cap ∧
       digest_ok = true ∧
       facts.started_at_ms = source.started_at_ms ∧
       facts.end_at_ms = source.end_at_ms ∧
       facts.max_end_at_ms = source.max_end_at_ms ∧
       facts.startup_deadline_ms = source.startup_deadline_ms ∧
       facts.started_at_ms.val ≤ facts.startup_deadline_ms.val ∧
       facts.started_at_ms.val ≤ facts.observed_at_ms.val ∧
       facts.observed_at_ms.val < facts.end_at_ms.val ∧
       facts.end_at_ms.val ≤ facts.max_end_at_ms.val)

/-- Exact characterization of `facts_match_resumed_renewal`: preserves original `Resume` source
lineage, enforces `Renew` targeting `target_incarnation`, rejects negative deadlines, and checks
`end_at_ms ≤ max_end_at_ms` and exact/`extend_only` deadline branches. -/
@[qedup.spec id := "facts_match_resumed_renewal_guards", root := "sandproof_protocol::lifecycle::resume::facts_match_resumed_renewal"]
def FactsMatchResumedRenewalGuards : Prop :=
  ∀ (facts : lifecycle.observation.CurrentReadyFacts)
    (fields : lifecycle.resume.ResumedRenewalFields)
    (source : lifecycle.unload.UnloadedFacts),
    lifecycle.resume.facts_match_resumed_renewal facts fields source = ok true ↔
      (fields.original_kind = lifecycle.request.LifecycleOperationKind.Resume ∧
       fields.current_kind = lifecycle.request.LifecycleOperationKind.Renew ∧
       0 ≤ fields.renew_end_at_ms.val ∧
       source.source_incarnation = fields.expected_source_incarnation ∧
       source.capture = fields.expected_capture ∧
       fields.digest_matches = true ∧
       facts.started_at_ms = source.started_at_ms ∧
       facts.max_end_at_ms = source.max_end_at_ms ∧
       facts.startup_deadline_ms = source.startup_deadline_ms ∧
       fields.renew_incarnation = fields.expected_target_incarnation ∧
       facts.started_at_ms.val ≤ facts.startup_deadline_ms.val ∧
       facts.started_at_ms.val ≤ facts.observed_at_ms.val ∧
       facts.observed_at_ms.val < facts.end_at_ms.val ∧
       facts.end_at_ms.val ≤ facts.max_end_at_ms.val ∧
       (if fields.renew_extend_only then
          Int.toNat fields.renew_end_at_ms.val ≤ facts.end_at_ms.val
        else
          facts.end_at_ms.val = Int.toNat fields.renew_end_at_ms.val))

/-- Exact bidirectional characterization of `resume_observation_matches_fields`: enforces
envelope/version validity, rejects `NotCurrent` for current `Resume` or `Renew`, requires strictly
increasing versions and differing keys for later operations, binds continued `Unload` and `Renew`
to `target_incarnation` with bounded lifetimes, and requires `NotCurrent` for any other differing
operation. -/
@[qedup.spec id := "resume_observation_guards", root := "sandproof_protocol::lifecycle::resume::resume_observation_matches_fields"]
def ResumeObservationGuards : Prop :=
  ∀ (fields : lifecycle.resume.ResumeObservationFields)
    (readiness : lifecycle.resume.CurrentResumeReadiness),
    (lifecycle.resume.resume_observation_matches_fields fields readiness = ok true ↔
      (fields.request_matches = true ∧
      (∃ target_inc,
        fields.original_target_incarnation = some target_inc ∧
        fields.original_request_valid = true ∧
        fields.original_deployment_matches = true ∧
        0 < fields.original_accepted_version.val ∧
        lifecycle.authority.expected_accepted_version fields.original_expected =
          ok (some fields.original_accepted_version) ∧
        0 < fields.original_retention.slot.val ∧
        fields.original_retention.slot.val ≤ 4096 ∧
        fields.current_envelope_matches = true ∧
        fields.current_request_valid = true ∧
        lifecycle.authority.expected_accepted_version fields.current_expected =
          ok (some fields.current_accepted_version) ∧
        (fields.current_matches_original = true →
          readiness ≠ lifecycle.resume.CurrentResumeReadiness.NotCurrent ∧
          (∀ facts, readiness = lifecycle.resume.CurrentResumeReadiness.Observed facts →
            facts.started_at_ms.val ≤ facts.startup_deadline_ms.val ∧
            facts.started_at_ms.val ≤ facts.observed_at_ms.val ∧
            facts.observed_at_ms.val < facts.end_at_ms.val ∧
            facts.end_at_ms.val ≤ facts.max_end_at_ms.val)) ∧
        (fields.current_matches_original = false →
          fields.original_accepted_version.val < fields.current_accepted_version.val ∧
          fields.current_key_differs = true ∧
          (fields.current_op_kind = lifecycle.request.LifecycleOperationKind.Unload →
            readiness ≠ lifecycle.resume.CurrentResumeReadiness.NotCurrent →
            fields.current_unload_source_incarnation = some target_inc ∧
            (∀ facts, readiness = lifecycle.resume.CurrentResumeReadiness.Observed facts →
              facts.started_at_ms.val ≤ facts.startup_deadline_ms.val ∧
              facts.started_at_ms.val ≤ facts.observed_at_ms.val ∧
              facts.observed_at_ms.val < facts.end_at_ms.val ∧
              facts.end_at_ms.val ≤ facts.max_end_at_ms.val)) ∧
          (fields.current_op_kind = lifecycle.request.LifecycleOperationKind.Renew →
            readiness ≠ lifecycle.resume.CurrentResumeReadiness.NotCurrent ∧
            fields.current_renew_incarnation = some target_inc ∧
            (∀ facts, readiness = lifecycle.resume.CurrentResumeReadiness.Observed facts →
              0 ≤ fields.current_renew_end_at_ms.val ∧
              facts.started_at_ms.val ≤ facts.startup_deadline_ms.val ∧
              facts.started_at_ms.val ≤ facts.observed_at_ms.val ∧
              facts.observed_at_ms.val < facts.end_at_ms.val ∧
              facts.end_at_ms.val ≤ facts.max_end_at_ms.val ∧
              (if fields.current_renew_extend_only then
                 Int.toNat fields.current_renew_end_at_ms.val ≤ facts.end_at_ms.val
               else
                 facts.end_at_ms.val = Int.toNat fields.current_renew_end_at_ms.val))) ∧
          (fields.current_op_kind ≠ lifecycle.request.LifecycleOperationKind.Unload →
            fields.current_op_kind ≠ lifecycle.request.LifecycleOperationKind.Renew →
            readiness = lifecycle.resume.CurrentResumeReadiness.NotCurrent)))))

/-- Exact characterization of `is_sdk_renewal_fields`: rejects non-SDK request windows (`≠ 2`),
version `< 2`, non-`Renew` operations, negative timestamps, and any lifetime regression
(`effective_end_at_ms < end_at_ms` under `extend_only`, or `effective_end_at_ms ≠ end_at_ms`
otherwise). -/
@[qedup.spec id := "is_sdk_renewal_guards", root := "sandproof_protocol::lifecycle::renewal::is_sdk_renewal_fields"]
def IsSdkRenewalGuards : Prop :=
  ∀ (key_window : lifecycle.identity.RequestWindowId) (accepted_version : Std.U64)
    (expected : lifecycle.identity.ExpectedSession) (center_dep_ok : Bool)
    (retention : lifecycle.identity.RetentionBinding) (request_valid : Bool)
    (op_kind : lifecycle.request.LifecycleOperationKind) (end_at_ms : Std.I64)
    (extend_only : Bool) (effective_end_at_ms : Std.I64),
    lifecycle.renewal.is_sdk_renewal_fields
      key_window accepted_version expected center_dep_ok retention request_valid
      op_kind end_at_ms extend_only effective_end_at_ms = ok true ↔
      (key_window.val = 2 ∧
       2 ≤ accepted_version.val ∧
       lifecycle.authority.expected_accepted_version expected = ok (some accepted_version) ∧
       center_dep_ok = true ∧
       0 < retention.slot.val ∧
       retention.slot.val ≤ 4096 ∧
       request_valid = true ∧
       op_kind = lifecycle.request.LifecycleOperationKind.Renew ∧
       0 ≤ end_at_ms.val ∧
       0 ≤ effective_end_at_ms.val ∧
       (if extend_only then
          end_at_ms.val ≤ effective_end_at_ms.val
        else
          effective_end_at_ms = end_at_ms))

/-- `create_observation_matches_fields` enforces full original and current envelope/version/retention
validity, prevents historical success contamination on `Refused`, requires
`historical_create_succeeded = true` on `Observed` readiness, enforces `Destroy`-only superseding
of `Refused`, binds `current_matches_original = true` to `facts_match_create`, binds continued
`Unload` and `Renew` to `target_incarnation` with bounded lifetimes and differing keys, and
enforces `NotCurrent` with differing keys for other differing requests. -/
@[qedup.spec id := "create_observation_guards", root := "sandproof_protocol::lifecycle::observation::create_observation_matches_fields"]
def CreateObservationGuards : Prop :=
  ∀ (fields : lifecycle.observation.CreateObservationFields)
    (readiness : lifecycle.observation.CurrentCreateReadiness),
    (∀ reason,
      readiness = lifecycle.observation.CurrentCreateReadiness.Refused reason →
      fields.historical_create_succeeded = true →
      lifecycle.observation.create_observation_matches_fields fields readiness = ok false) ∧
    (∀ facts,
      readiness = lifecycle.observation.CurrentCreateReadiness.Observed facts →
      fields.historical_create_succeeded = false →
      lifecycle.observation.create_observation_matches_fields fields readiness = ok false) ∧
    (lifecycle.observation.create_observation_matches_fields fields readiness = ok true ↔
      (fields.request_matches = true ∧
      fields.original_request_valid = true ∧
      fields.original_deployment_matches = true ∧
      0 < fields.original_accepted_version.val ∧
      lifecycle.authority.expected_accepted_version fields.original_expected =
        ok (some fields.original_accepted_version) ∧
      0 < fields.original_retention.slot.val ∧
      fields.original_retention.slot.val ≤ 4096 ∧
      fields.current_envelope_matches = true ∧
      fields.current_request_valid = true ∧
      fields.original_accepted_version.val ≤ fields.current_accepted_version.val ∧
      lifecycle.authority.expected_accepted_version fields.current_expected =
        ok (some fields.current_accepted_version) ∧
      (∃ target_inc,
        fields.original_target_incarnation = some target_inc ∧
        (∀ reason,
          readiness = lifecycle.observation.CurrentCreateReadiness.Refused reason →
          fields.historical_create_succeeded = false ∧
          fields.original_accepted_version.val = 1 ∧
          fields.original_expected = lifecycle.identity.ExpectedSession.Absent ∧
          fields.original_request_valid = true ∧
          (fields.current_matches_original = true ∨
           (fields.current_op_kind = lifecycle.request.LifecycleOperationKind.Destroy ∧
            fields.original_accepted_version.val < fields.current_accepted_version.val ∧
            lifecycle.authority.expected_accepted_version fields.current_expected =
              ok (some fields.current_accepted_version) ∧
            fields.current_key_differs = true))) ∧
        (fields.current_matches_original = true →
          (∀ r, readiness ≠ lifecycle.observation.CurrentCreateReadiness.Refused r) →
          readiness ≠ lifecycle.observation.CurrentCreateReadiness.NotCurrent ∧
          (∀ facts, readiness = lifecycle.observation.CurrentCreateReadiness.Observed facts →
            fields.historical_create_succeeded = true ∧
            facts.startup_deadline_ms = fields.original_startup_deadline_ms ∧
            facts.started_at_ms.val ≤ facts.startup_deadline_ms.val ∧
            facts.started_at_ms.val + fields.original_timeout_ms.val ≤ Std.U64.max ∧
            facts.end_at_ms.val = facts.started_at_ms.val + fields.original_timeout_ms.val ∧
            facts.started_at_ms.val + fields.original_max_lifetime_ms.val ≤ Std.U64.max ∧
            facts.max_end_at_ms.val = facts.started_at_ms.val + fields.original_max_lifetime_ms.val ∧
            facts.started_at_ms.val ≤ facts.observed_at_ms.val ∧
            facts.observed_at_ms.val < facts.end_at_ms.val ∧
            facts.end_at_ms.val ≤ facts.max_end_at_ms.val)) ∧
        (fields.current_matches_original = false →
          (∀ r, readiness ≠ lifecycle.observation.CurrentCreateReadiness.Refused r) →
          fields.original_accepted_version.val < fields.current_accepted_version.val ∧
          fields.current_key_differs = true ∧
          (fields.current_op_kind = lifecycle.request.LifecycleOperationKind.Unload →
            readiness ≠ lifecycle.observation.CurrentCreateReadiness.NotCurrent →
            fields.current_unload_source_incarnation = some target_inc ∧
            (∀ facts, readiness = lifecycle.observation.CurrentCreateReadiness.Observed facts →
              fields.historical_create_succeeded = true ∧
              facts.startup_deadline_ms = fields.original_startup_deadline_ms ∧
              facts.started_at_ms.val ≤ facts.startup_deadline_ms.val ∧
              facts.started_at_ms.val + fields.original_max_lifetime_ms.val ≤ Std.U64.max ∧
              facts.max_end_at_ms.val = facts.started_at_ms.val + fields.original_max_lifetime_ms.val ∧
              facts.started_at_ms.val ≤ facts.observed_at_ms.val ∧
              facts.observed_at_ms.val < facts.end_at_ms.val ∧
              facts.end_at_ms.val ≤ facts.max_end_at_ms.val)) ∧
          (fields.current_op_kind = lifecycle.request.LifecycleOperationKind.Renew →
            fields.current_renew_incarnation = some target_inc ∧
            fields.current_key_differs = true ∧
            readiness ≠ lifecycle.observation.CurrentCreateReadiness.NotCurrent ∧
            (∀ facts, readiness = lifecycle.observation.CurrentCreateReadiness.Observed facts →
              fields.historical_create_succeeded = true ∧
              0 ≤ fields.current_renew_end_at_ms.val ∧
              facts.startup_deadline_ms = fields.original_startup_deadline_ms ∧
              facts.started_at_ms.val ≤ facts.startup_deadline_ms.val ∧
              facts.started_at_ms.val + fields.original_max_lifetime_ms.val ≤ Std.U64.max ∧
              facts.max_end_at_ms.val = facts.started_at_ms.val + fields.original_max_lifetime_ms.val ∧
              facts.started_at_ms.val ≤ facts.observed_at_ms.val ∧
              facts.observed_at_ms.val < facts.end_at_ms.val ∧
              facts.end_at_ms.val ≤ facts.max_end_at_ms.val ∧
              (if fields.current_renew_extend_only then
                 Int.toNat fields.current_renew_end_at_ms.val ≤ facts.end_at_ms.val
               else
                 facts.end_at_ms.val = Int.toNat fields.current_renew_end_at_ms.val))) ∧
          (fields.current_op_kind ≠ lifecycle.request.LifecycleOperationKind.Unload →
            fields.current_op_kind ≠ lifecycle.request.LifecycleOperationKind.Renew →
            readiness = lifecycle.observation.CurrentCreateReadiness.NotCurrent)))))

/-- Exact exhaustive characterization of `check_snapshot_file_entry`: enforces `(State ↔ 0)`,
`(Memory ↔ 1)`, `(Disk ↔ 2 ≤ index < 18 ∧ expected_drive_matches)`, non-empty path match,
strictly positive file length (`> 0`), overflow-checked accumulation of `running_total + length`,
and exact `ManifestError` precedence across all 4 error arms. -/
@[qedup.spec id := "manifest_file_and_drive_bounds_spec", root := "sandproof_protocol::lifecycle::manifest::check_snapshot_file_entry"]
def ManifestFileAndDriveBoundsSpec : Prop :=
  ∀ (shape : lifecycle.manifest.SnapshotFileShape) (index : Std.Usize)
    (expected_drive_matches path_matches : Bool) (length running_total : Std.U64),
    (∀ (next_total : Std.U64),
      lifecycle.manifest.check_snapshot_file_entry
        shape index expected_drive_matches path_matches length running_total =
        ok (core.result.Result.Ok next_total) ↔
        (((shape = lifecycle.manifest.SnapshotFileShape.State ∧ index.val = 0) ∨
          (shape = lifecycle.manifest.SnapshotFileShape.Memory ∧ index.val = 1) ∨
          (shape = lifecycle.manifest.SnapshotFileShape.Disk ∧
           2 ≤ index.val ∧ index.val < 18 ∧ expected_drive_matches = true)) ∧
         path_matches = true ∧
         0 < length.val ∧
         running_total.val + length.val ≤ Std.U64.max ∧
         next_total.val = running_total.val + length.val)) ∧
    (lifecycle.manifest.check_snapshot_file_entry
      shape index expected_drive_matches path_matches length running_total =
      ok (core.result.Result.Err lifecycle.manifest.ManifestError.FileSetMismatch) ↔
      ((shape = lifecycle.manifest.SnapshotFileShape.State ∧ index.val ≠ 0) ∨
       (shape = lifecycle.manifest.SnapshotFileShape.Memory ∧ index.val ≠ 1) ∨
       (shape = lifecycle.manifest.SnapshotFileShape.Disk ∧
        (index.val < 2 ∨ 18 ≤ index.val ∨ expected_drive_matches = false)))) ∧
    (lifecycle.manifest.check_snapshot_file_entry
      shape index expected_drive_matches path_matches length running_total =
      ok (core.result.Result.Err lifecycle.manifest.ManifestError.InvalidPath) ↔
      (((shape = lifecycle.manifest.SnapshotFileShape.State ∧ index.val = 0) ∨
        (shape = lifecycle.manifest.SnapshotFileShape.Memory ∧ index.val = 1) ∨
        (shape = lifecycle.manifest.SnapshotFileShape.Disk ∧
         2 ≤ index.val ∧ index.val < 18 ∧ expected_drive_matches = true)) ∧
       path_matches = false)) ∧
    (lifecycle.manifest.check_snapshot_file_entry
      shape index expected_drive_matches path_matches length running_total =
      ok (core.result.Result.Err lifecycle.manifest.ManifestError.InvalidLength) ↔
      (((shape = lifecycle.manifest.SnapshotFileShape.State ∧ index.val = 0) ∨
        (shape = lifecycle.manifest.SnapshotFileShape.Memory ∧ index.val = 1) ∨
        (shape = lifecycle.manifest.SnapshotFileShape.Disk ∧
         2 ≤ index.val ∧ index.val < 18 ∧ expected_drive_matches = true)) ∧
       path_matches = true ∧
       length.val = 0)) ∧
    (lifecycle.manifest.check_snapshot_file_entry
      shape index expected_drive_matches path_matches length running_total =
      ok (core.result.Result.Err lifecycle.manifest.ManifestError.LengthOverflow) ↔
      (((shape = lifecycle.manifest.SnapshotFileShape.State ∧ index.val = 0) ∨
        (shape = lifecycle.manifest.SnapshotFileShape.Memory ∧ index.val = 1) ∨
        (shape = lifecycle.manifest.SnapshotFileShape.Disk ∧
         2 ≤ index.val ∧ index.val < 18 ∧ expected_drive_matches = true)) ∧
       path_matches = true ∧
       0 < length.val ∧
       running_total.val + length.val > Std.U64.max))

/-- Exact bidirectional characterization of all 5 `PromoteRequestAdmission` arms returned by
`validate_public_promote_request`, preserving exact rejection precedence. -/
@[qedup.spec id := "validate_public_promote_request_exhaustive", root := "sandproof_protocol::lifecycle::promote::validate_public_promote_request"]
def ValidatePublicPromoteRequestExhaustive : Prop :=
  ∀ (winner_branch_id winner_snapshot_id expected_accepted_version
     diff_bytes max_diff_bytes : Std.U64)
    (expected_version_matches : Bool),
    (lifecycle.promote.validate_public_promote_request
       winner_branch_id winner_snapshot_id expected_accepted_version
       diff_bytes max_diff_bytes expected_version_matches =
         ok lifecycle.promote.PromoteRequestAdmission.RejectInvalidWinner ↔
     (winner_branch_id.val = 0 ∨ winner_snapshot_id.val = 0)) ∧
    (lifecycle.promote.validate_public_promote_request
       winner_branch_id winner_snapshot_id expected_accepted_version
       diff_bytes max_diff_bytes expected_version_matches =
         ok lifecycle.promote.PromoteRequestAdmission.RejectInvalidVersion ↔
     (winner_branch_id.val ≠ 0 ∧ winner_snapshot_id.val ≠ 0 ∧
      expected_accepted_version.val = 0)) ∧
    (lifecycle.promote.validate_public_promote_request
       winner_branch_id winner_snapshot_id expected_accepted_version
       diff_bytes max_diff_bytes expected_version_matches =
         ok lifecycle.promote.PromoteRequestAdmission.RejectDiffTooLarge ↔
     (winner_branch_id.val ≠ 0 ∧ winner_snapshot_id.val ≠ 0 ∧
      expected_accepted_version.val ≠ 0 ∧
      diff_bytes.val > max_diff_bytes.val)) ∧
    (lifecycle.promote.validate_public_promote_request
       winner_branch_id winner_snapshot_id expected_accepted_version
       diff_bytes max_diff_bytes expected_version_matches =
         ok lifecycle.promote.PromoteRequestAdmission.RejectVersionMismatch ↔
     (winner_branch_id.val ≠ 0 ∧ winner_snapshot_id.val ≠ 0 ∧
      expected_accepted_version.val ≠ 0 ∧
      diff_bytes.val ≤ max_diff_bytes.val ∧
      expected_version_matches = false)) ∧
    (lifecycle.promote.validate_public_promote_request
       winner_branch_id winner_snapshot_id expected_accepted_version
       diff_bytes max_diff_bytes expected_version_matches =
         ok lifecycle.promote.PromoteRequestAdmission.Admit ↔
     (winner_branch_id.val ≠ 0 ∧ winner_snapshot_id.val ≠ 0 ∧
      expected_accepted_version.val ≠ 0 ∧
      diff_bytes.val ≤ max_diff_bytes.val ∧
      expected_version_matches = true))

/-- Exact bidirectional characterization of all 5 `PromoteDiffEntryDecision` arms returned by
`decide_promote_diff_entry`, including `Std.U64.max` overflow checks and quota caps. -/
@[qedup.spec id := "promote_diff_entry_exhaustive", root := "sandproof_protocol::lifecycle::promote_diff::decide_promote_diff_entry"]
def PromoteDiffEntryExhaustive : Prop :=
  ∀ (is_absolute has_parent_dir is_symlink is_hardlink is_special_device : Bool)
    (entry_bytes cumulative_bytes max_total_bytes entry_count max_entries : Std.U64),
    (lifecycle.promote_diff.decide_promote_diff_entry
       is_absolute has_parent_dir is_symlink is_hardlink is_special_device
       entry_bytes cumulative_bytes max_total_bytes entry_count max_entries =
         ok lifecycle.promote_diff.PromoteDiffEntryDecision.RejectPathEscape ↔
     (is_absolute = true ∨ has_parent_dir = true)) ∧
    (lifecycle.promote_diff.decide_promote_diff_entry
       is_absolute has_parent_dir is_symlink is_hardlink is_special_device
       entry_bytes cumulative_bytes max_total_bytes entry_count max_entries =
         ok lifecycle.promote_diff.PromoteDiffEntryDecision.RejectSymlinkOrHardlink ↔
     (is_absolute = false ∧ has_parent_dir = false ∧
      (is_symlink = true ∨ is_hardlink = true))) ∧
    (lifecycle.promote_diff.decide_promote_diff_entry
       is_absolute has_parent_dir is_symlink is_hardlink is_special_device
       entry_bytes cumulative_bytes max_total_bytes entry_count max_entries =
         ok lifecycle.promote_diff.PromoteDiffEntryDecision.RejectSpecialFile ↔
     (is_absolute = false ∧ has_parent_dir = false ∧
      is_symlink = false ∧ is_hardlink = false ∧
      is_special_device = true)) ∧
    (lifecycle.promote_diff.decide_promote_diff_entry
       is_absolute has_parent_dir is_symlink is_hardlink is_special_device
       entry_bytes cumulative_bytes max_total_bytes entry_count max_entries =
         ok lifecycle.promote_diff.PromoteDiffEntryDecision.RejectQuotaExceeded ↔
     (is_absolute = false ∧ has_parent_dir = false ∧
      is_symlink = false ∧ is_hardlink = false ∧
      is_special_device = false ∧
      (cumulative_bytes.val + entry_bytes.val > Std.U64.max ∨
       entry_count.val + 1 > Std.U64.max ∨
       cumulative_bytes.val + entry_bytes.val > max_total_bytes.val ∨
       entry_count.val + 1 > max_entries.val))) ∧
    (lifecycle.promote_diff.decide_promote_diff_entry
       is_absolute has_parent_dir is_symlink is_hardlink is_special_device
       entry_bytes cumulative_bytes max_total_bytes entry_count max_entries =
         ok lifecycle.promote_diff.PromoteDiffEntryDecision.ApplyRegularOrDir ↔
     (is_absolute = false ∧ has_parent_dir = false ∧
      is_symlink = false ∧ is_hardlink = false ∧
      is_special_device = false ∧
      cumulative_bytes.val + entry_bytes.val ≤ Std.U64.max ∧
      entry_count.val + 1 ≤ Std.U64.max ∧
      cumulative_bytes.val + entry_bytes.val ≤ max_total_bytes.val ∧
      entry_count.val + 1 ≤ max_entries.val))

/-- Any path escape, symlink, hardlink, or special-device flag prevents `decide_promote_diff_entry`
from returning `ApplyRegularOrDir`. -/
@[qedup.spec id := "promote_diff_forbids_symlink_escape", root := "sandproof_protocol::lifecycle::promote_diff::decide_promote_diff_entry"]
def PromoteDiffForbidsSymlinkEscape : Prop :=
  ∀ (is_absolute has_parent_dir is_symlink is_hardlink is_special_device : Bool)
    (entry_bytes cumulative_bytes max_total_bytes entry_count max_entries : Std.U64),
    (is_absolute = true ∨ has_parent_dir = true ∨ is_symlink = true ∨
     is_hardlink = true ∨ is_special_device = true) →
    lifecycle.promote_diff.decide_promote_diff_entry
      is_absolute has_parent_dir is_symlink is_hardlink is_special_device
      entry_bytes cumulative_bytes max_total_bytes entry_count max_entries ≠
        ok lifecycle.promote_diff.PromoteDiffEntryDecision.ApplyRegularOrDir

/-- Admitting a promote diff entry implies non-overflowing, cap-bounded, monotone byte and
strictly increasing entry-count progression. -/
@[qedup.spec id := "promote_diff_quota_monotone", root := "sandproof_protocol::lifecycle::promote_diff::decide_promote_diff_entry"]
def PromoteDiffQuotaMonotone : Prop :=
  ∀ (is_absolute has_parent_dir is_symlink is_hardlink is_special_device : Bool)
    (entry_bytes cumulative_bytes max_total_bytes entry_count max_entries : Std.U64),
    lifecycle.promote_diff.decide_promote_diff_entry
      is_absolute has_parent_dir is_symlink is_hardlink is_special_device
      entry_bytes cumulative_bytes max_total_bytes entry_count max_entries =
        ok lifecycle.promote_diff.PromoteDiffEntryDecision.ApplyRegularOrDir →
    (cumulative_bytes.val + entry_bytes.val ≤ Std.U64.max ∧
     cumulative_bytes.val + entry_bytes.val ≤ max_total_bytes.val ∧
     entry_count.val + 1 ≤ Std.U64.max ∧
     entry_count.val + 1 ≤ max_entries.val ∧
     cumulative_bytes.val ≤ cumulative_bytes.val + entry_bytes.val ∧
     entry_count.val < entry_count.val + 1)

end Proofs.Units.Protocol.Lifecycle
