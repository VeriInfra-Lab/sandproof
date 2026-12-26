import Qedup
import Aeneas
import Proofs.Units.Protocol.Lifecycle.Contract

namespace Proofs.Units.Protocol.Lifecycle

open Aeneas Aeneas.Std Result
open Extracted.SandproofProtocol

/-! ## Shared Small Lemmas -/

private lemma u64_checked_add_some_val {a b c : Std.U64}
    (h : U64.checked_add a b = some c) :
    a.val + b.val ≤ Std.U64.max ∧ c.val = a.val + b.val := by
  have hSpec := U64.checked_add_bv_spec a b
  rw [h] at hSpec
  omega

private lemma u64_checked_add_some_iff (a b c : Std.U64) :
    U64.checked_add a b = some c ↔ (a.val + b.val ≤ Std.U64.max ∧ c.val = a.val + b.val) := by
  have hSpec := U64.checked_add_bv_spec a b
  cases h : U64.checked_add a b with
  | none =>
    rw [h] at hSpec
    simp only [reduceCtorEq, false_iff]
    intro ⟨hLe, _⟩; omega
  | some s =>
    rw [h] at hSpec
    simp only [Option.some.injEq]
    constructor
    · intro hEq; subst hEq; omega
    · intro ⟨_, hVal⟩; apply UScalar.eq_of_val_eq; omega

private lemma u64_checked_add_none_iff (a b : Std.U64) :
    U64.checked_add a b = none ↔ a.val + b.val > Std.U64.max := by
  have hSpec := U64.checked_add_bv_spec a b
  cases h : U64.checked_add a b with
  | none =>
    rw [h] at hSpec
    simp only [true_iff]; omega
  | some s =>
    rw [h] at hSpec
    simp only [reduceCtorEq, false_iff]; omega

private lemma expected_accepted_version_is_ok (e : lifecycle.identity.ExpectedSession) :
    ∃ o, lifecycle.authority.expected_accepted_version e = ok o := by
  cases e with
  | Absent => exact ⟨some 1#u64, rfl⟩
  | Version v => exact ⟨U64.checked_add v 1#u64, rfl⟩

private lemma option_u64_eq_spec (a b : Option Std.U64) :
    core.option.Option.Insts.CoreCmpPartialEqOption.eq core.cmp.PartialEqU64 a b =
      ok (decide (a = b)) := by
  cases a <;> cases b <;>
    simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq, core.cmp.impls.PartialEqU64.eq]

private lemma option_u64_ne_spec (a b : Option Std.U64) :
    core.cmp.PartialEq.ne.trait_default
      (core.option.Option.Insts.CoreCmpPartialEqOption core.cmp.PartialEqU64) a b =
      ok (decide (a ≠ b)) := by
  simp only [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default]
  rw [option_u64_eq_spec, bind_tc_ok]
  by_cases h : a = b <;> simp [h]

private lemma pos_counter_eq_spec (a b : internal.PositiveCounter) :
    internal.PositiveCounter.Insts.CoreCmpPartialEqPositiveCounter.eq a b =
      ok (decide (a = b)) := rfl

private lemma inc_eq_spec (a b : lifecycle.identity.IncarnationId) :
    lifecycle.identity.IncarnationId.Insts.CoreCmpPartialEqIncarnationId.eq a b =
      ok (decide (a = b)) := rfl

private lemma inc_ne_spec (a b : lifecycle.identity.IncarnationId) :
    core.cmp.PartialEq.ne.trait_default
      lifecycle.identity.IncarnationId.Insts.CoreCmpPartialEqIncarnationId a b =
      ok (decide (a ≠ b)) := by
  simp only [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default, inc_eq_spec, bind_tc_ok]
  by_cases h : a = b <;> simp [h]

private lemma cap_eq_spec (a b : lifecycle.identity.CaptureId) :
    lifecycle.identity.CaptureId.Insts.CoreCmpPartialEqCaptureId.eq a b =
      ok (decide (a = b)) := rfl

private lemma retwin_eq_spec (a b : lifecycle.identity.RetentionWindowId) :
    lifecycle.identity.RetentionWindowId.Insts.CoreCmpPartialEqRetentionWindowId.eq a b =
      ok (decide (a = b)) := rfl

private lemma retention_valid_for_iff (r : lifecycle.identity.RetentionBinding) (m : Std.U16) :
    lifecycle.identity.RetentionBinding.valid_for r m = ok true ↔
      (0 < r.slot.val ∧ r.slot.val ≤ m.val) := by
  unfold lifecycle.identity.RetentionBinding.valid_for lifecycle.identity.retention_binding_valid_for
  by_cases h1 : r.slot > 0#u16
  · by_cases h2 : r.slot ≤ m
    · simp only [h1, h2, ↓reduceIte, decide_true, true_iff]
      exact ⟨by scalar_tac, by scalar_tac⟩
    · simp only [h1, h2, ↓reduceIte, decide_false, ok.injEq, Bool.false_eq_true, false_iff]
      intro ⟨_, hle⟩
      exact h2 (by scalar_tac)
  · simp only [h1, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff]
    intro ⟨hgt, _⟩
    exact h1 (by scalar_tac)

private lemma retention_valid_for_bool (r : lifecycle.identity.RetentionBinding) (m : Std.U16) :
    lifecycle.identity.RetentionBinding.valid_for r m =
      ok (decide (0 < r.slot.val ∧ r.slot.val ≤ m.val)) := by
  unfold lifecycle.identity.RetentionBinding.valid_for lifecycle.identity.retention_binding_valid_for
  by_cases h1 : r.slot > 0#u16
  · by_cases h2 : r.slot ≤ m
    · have ha : 0 < r.slot.val := by scalar_tac
      have hb : r.slot.val ≤ m.val := by scalar_tac
      simp [h1, h2, ha, hb]
    · have hb : ¬(r.slot.val ≤ m.val) := by intro hle; exact h2 (by scalar_tac)
      simp [h1, h2, hb]
  · have ha : ¬(0 < r.slot.val) := by intro hgt; exact h1 (by scalar_tac)
    simp [h1, ha]

private lemma retention_valid_for_4096_bool (r : lifecycle.identity.RetentionBinding) :
    lifecycle.identity.RetentionBinding.valid_for r 4096#u16 =
      ok (decide (0 < r.slot.val ∧ r.slot.val ≤ 4096)) := by
  rw [retention_valid_for_bool]; rfl

private lemma current_facts_iff (facts : lifecycle.observation.CurrentReadyFacts) :
    lifecycle.resume.current_facts facts = ok true ↔
      (facts.started_at_ms.val ≤ facts.startup_deadline_ms.val ∧
       facts.started_at_ms.val ≤ facts.observed_at_ms.val ∧
       facts.observed_at_ms.val < facts.end_at_ms.val ∧
       facts.end_at_ms.val ≤ facts.max_end_at_ms.val) := by
  unfold lifecycle.resume.current_facts
  by_cases h1 : facts.started_at_ms ≤ facts.startup_deadline_ms
  · by_cases h2 : facts.started_at_ms ≤ facts.observed_at_ms
    · by_cases h3 : facts.observed_at_ms < facts.end_at_ms
      · by_cases h4 : facts.end_at_ms ≤ facts.max_end_at_ms
        · simp only [h1, h2, h3, h4, ↓reduceIte, decide_true, true_iff]
          exact ⟨by scalar_tac, by scalar_tac, by scalar_tac, by scalar_tac⟩
        · simp only [h1, h2, h3, h4, ↓reduceIte, decide_false, ok.injEq, Bool.false_eq_true, false_iff]
          intro ⟨_, _, _, hle⟩; exact h4 (by scalar_tac)
      · simp only [h1, h2, h3, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff]
        intro ⟨_, _, hlt, _⟩; exact h3 (by scalar_tac)
    · simp only [h1, h2, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff]
      intro ⟨_, hle, _, _⟩; exact h2 (by scalar_tac)
  · simp only [h1, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff]
    intro ⟨hle, _, _, _⟩; exact h1 (by scalar_tac)

private lemma current_facts_bool (facts : lifecycle.observation.CurrentReadyFacts) :
    ∃ b : Bool, lifecycle.resume.current_facts facts = ok b := by
  unfold lifecycle.resume.current_facts
  by_cases h1 : facts.started_at_ms ≤ facts.startup_deadline_ms
  · by_cases h2 : facts.started_at_ms ≤ facts.observed_at_ms
    · by_cases h3 : facts.observed_at_ms < facts.end_at_ms
      · exact ⟨decide (facts.end_at_ms ≤ facts.max_end_at_ms), by simp [h1, h2, h3]⟩
      · exact ⟨false, by simp [h1, h2, h3]⟩
    · exact ⟨false, by simp [h1, h2]⟩
  · exact ⟨false, by simp [h1]⟩

private lemma continued_facts_iff (facts : lifecycle.observation.CurrentReadyFacts) :
    lifecycle.observation.continued_facts facts = ok true ↔
      (facts.started_at_ms.val ≤ facts.startup_deadline_ms.val ∧
       facts.started_at_ms.val ≤ facts.observed_at_ms.val ∧
       facts.observed_at_ms.val < facts.end_at_ms.val ∧
       facts.end_at_ms.val ≤ facts.max_end_at_ms.val) := by
  unfold lifecycle.observation.continued_facts
  by_cases h1 : facts.started_at_ms ≤ facts.startup_deadline_ms
  · by_cases h2 : facts.started_at_ms ≤ facts.observed_at_ms
    · by_cases h3 : facts.observed_at_ms < facts.end_at_ms
      · by_cases h4 : facts.end_at_ms ≤ facts.max_end_at_ms
        · simp only [h1, h2, h3, h4, ↓reduceIte, decide_true, true_iff]
          exact ⟨by scalar_tac, by scalar_tac, by scalar_tac, by scalar_tac⟩
        · simp only [h1, h2, h3, h4, ↓reduceIte, decide_false, ok.injEq, Bool.false_eq_true, false_iff]
          intro ⟨_, _, _, hle⟩; exact h4 (by scalar_tac)
      · simp only [h1, h2, h3, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff]
        intro ⟨_, _, hlt, _⟩; exact h3 (by scalar_tac)
    · simp only [h1, h2, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff]
      intro ⟨_, hle, _, _⟩; exact h2 (by scalar_tac)
  · simp only [h1, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff]
    intro ⟨hle, _, _, _⟩; exact h1 (by scalar_tac)

private lemma continued_facts_bool (facts : lifecycle.observation.CurrentReadyFacts) :
    ∃ b : Bool, lifecycle.observation.continued_facts facts = ok b := by
  unfold lifecycle.observation.continued_facts
  by_cases h1 : facts.started_at_ms ≤ facts.startup_deadline_ms
  · by_cases h2 : facts.started_at_ms ≤ facts.observed_at_ms
    · by_cases h3 : facts.observed_at_ms < facts.end_at_ms
      · exact ⟨decide (facts.end_at_ms ≤ facts.max_end_at_ms), by simp [h1, h2, h3]⟩
      · exact ⟨false, by simp [h1, h2, h3]⟩
    · exact ⟨false, by simp [h1, h2]⟩
  · exact ⟨false, by simp [h1]⟩

private lemma hcast_i64_to_u64_val (x : Std.I64) (hx : 0 ≤ x.val) :
    (IScalar.hcast .U64 x).val = Int.toNat x.val := by
  have h := IScalar.hcast_inBounds_spec .U64 x ⟨hx, by scalar_tac⟩
  simp only [lift, WP.spec_ok] at h
  omega

private lemma continued_request_fields_bool
    (ot cu : Option lifecycle.identity.IncarnationId)
    (ov : Std.U64) (oe : lifecycle.identity.ExpectedSession)
    (cv : Std.U64) (ce : lifecycle.identity.ExpectedSession) (kd : Bool) :
    ∃ b : Bool, lifecycle.observation.continued_request_fields ot cu ov oe cv ce kd = ok b := by
  unfold lifecycle.observation.continued_request_fields
  cases ot with
  | none => exact ⟨false, rfl⟩
  | some t =>
    cases cu with
    | none => exact ⟨false, rfl⟩
    | some s =>
      simp only [inc_eq_spec, bind_tc_ok]
      by_cases hEq : t = s
      · simp only [hEq, decide_true, ↓reduceIte]
        by_cases hGt : cv > ov
        · simp only [hGt, ↓reduceIte]
          cases kd
          · exact ⟨false, rfl⟩
          · simp only [↓reduceIte]
            rcases expected_accepted_version_is_ok ce with ⟨oc, hoc⟩
            rcases expected_accepted_version_is_ok oe with ⟨oo, hoo⟩
            rw [hoc, bind_tc_ok, option_u64_eq_spec, bind_tc_ok]
            by_cases hce : oc = some cv
            · simp only [hce, decide_true, ↓reduceIte]
              rw [hoo, bind_tc_ok, option_u64_eq_spec]
              exact ⟨decide (oo = some ov), rfl⟩
            · simp only [hce, decide_false, Bool.false_eq_true, ↓reduceIte]
              exact ⟨false, rfl⟩
        · simp only [hGt, ↓reduceIte]; exact ⟨false, rfl⟩
      · simp only [hEq, decide_false, Bool.false_eq_true, ↓reduceIte]; exact ⟨false, rfl⟩

private lemma continued_request_fields_true
    {ot cu : Option lifecycle.identity.IncarnationId}
    {ov cv : Std.U64} {oe ce : lifecycle.identity.ExpectedSession} {kd : Bool}
    (h : lifecycle.observation.continued_request_fields ot cu ov oe cv ce kd = ok true) :
    ∃ t : lifecycle.identity.IncarnationId,
      ot = some t ∧ cu = some t ∧
      ov.val < cv.val ∧ kd = true ∧
      lifecycle.authority.expected_accepted_version ce = ok (some cv) ∧
      lifecycle.authority.expected_accepted_version oe = ok (some ov) := by
  unfold lifecycle.observation.continued_request_fields at h
  cases ot with
  | none => simp at h
  | some t =>
    cases cu with
    | none => simp at h
    | some s =>
      simp only [inc_eq_spec, bind_tc_ok] at h
      by_cases hEq : t = s
      · subst hEq
        simp only [decide_true, ↓reduceIte] at h
        by_cases hGt : cv > ov
        · simp only [hGt, ↓reduceIte] at h
          cases kd
          · simp at h
          · simp only [↓reduceIte] at h
            rcases expected_accepted_version_is_ok ce with ⟨oc, hoc⟩
            rcases expected_accepted_version_is_ok oe with ⟨oo, hoo⟩
            rw [hoc, bind_tc_ok, option_u64_eq_spec, bind_tc_ok] at h
            by_cases hce : oc = some cv
            · simp only [hce, decide_true, ↓reduceIte] at h
              rw [hoo, bind_tc_ok, option_u64_eq_spec] at h
              simp only [ok.injEq, decide_eq_true_eq] at h
              subst hce h
              exact ⟨t, rfl, rfl, by scalar_tac, rfl, hoc, hoo⟩
            · simp [hce] at h
        · simp [hGt] at h
      · simp [hEq] at h

private lemma continued_request_fields_of_eq
    {t : lifecycle.identity.IncarnationId}
    {ov cv : Std.U64} {oe ce : lifecycle.identity.ExpectedSession}
    (hGt : cv > ov)
    (hoe : lifecycle.authority.expected_accepted_version oe = ok (some ov))
    (hce : lifecycle.authority.expected_accepted_version ce = ok (some cv)) :
    lifecycle.observation.continued_request_fields (some t) (some t) ov oe cv ce true = ok true := by
  unfold lifecycle.observation.continued_request_fields
  simp [inc_eq_spec, hGt, hoe, hce, option_u64_eq_spec, bind_tc_ok]

private lemma validate_lifecycle_request_fields_is_ok
    (req : lifecycle.request.RequestValidationFields) :
    ∃ r, lifecycle.request.validate_lifecycle_request_fields req = ok r := by
  unfold lifecycle.request.validate_lifecycle_request_fields
  by_cases hv : (req.protocol_version != lifecycle.PROTOCOL_VERSION) = true
  · rw [if_pos hv]; exact ⟨_, rfl⟩
  · rw [if_neg hv]
    cases hn : req.node_matches
    · exact ⟨_, rfl⟩
    · cases hd : req.key_deployment_matches_node
      · exact ⟨_, rfl⟩
      · cases ho : req.op_kind <;> cases he : req.expected
        · cases req.create_valid <;> exact ⟨_, rfl⟩
        · exact ⟨_, rfl⟩
        · exact ⟨_, rfl⟩
        · rename_i v
          by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
        · exact ⟨_, rfl⟩
        · rename_i v
          by_cases hv1 : v ≥ 1#u64
          · simp only [hv1, ↓reduceIte]
            by_cases hle : req.target_incarnation ≤ req.source_incarnation
            · rw [if_pos hle]; exact ⟨_, rfl⟩
            · rw [if_neg hle]; exact ⟨_, rfl⟩
          · simp [hv1]
        · exact ⟨_, rfl⟩
        · rename_i v
          by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
        · exact ⟨_, rfl⟩
        · rename_i v
          by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]

/-! ## Theorem 1: `IncarnationId::checked_next` -/

@[qedup.proof of := IncarnationIdCheckedNextSpec]
theorem incarnation_id_checked_next_spec_ok : IncarnationIdCheckedNextSpec := by
  constructor
  · intro id hMax
    unfold lifecycle.identity.checked_next_incarnation
      lifecycle.identity.IncarnationId.checked_next
      lifecycle.identity.checked_next_counter
      internal.PositiveCounter.get
    have hNone : U64.checked_add id 1#u64 = none :=
      (u64_checked_add_none_iff id 1#u64).mpr (by scalar_tac)
    simp [lift, hNone, bind_tc_ok]
  · intro id hLt
    unfold lifecycle.identity.checked_next_incarnation
      lifecycle.identity.IncarnationId.checked_next
      lifecycle.identity.checked_next_counter
      internal.PositiveCounter.get
      internal.PositiveCounter.Insts.CoreConvertTryFromU64InternalError.try_from
    cases hAdd : U64.checked_add id 1#u64 with
    | none =>
      have hGt := (u64_checked_add_none_iff id 1#u64).mp hAdd
      scalar_tac
    | some nxt =>
      have hVal := (u64_checked_add_some_val hAdd).2
      have hNz : nxt ≠ 0#u64 := by
        intro h0
        have hv : nxt.val = 0 := congrArg UScalar.val h0
        scalar_tac
      refine ⟨nxt, ?_, ?_, ?_, ?_⟩
      · simp [lift, hAdd, hNz, bind_tc_ok]
      · scalar_tac
      · scalar_tac
      · scalar_tac

/-! ## Theorem 2: `RetentionBinding::valid_for` -/

@[qedup.proof of := RetentionBindingValidForIff]
theorem retention_binding_valid_for_iff_ok : RetentionBindingValidForIff := by
  intro binding max_slots
  exact retention_valid_for_iff binding max_slots

/-! ## Theorem 3: `expected_accepted_version` -/

@[qedup.proof of := ExpectedAcceptedVersionSpec]
theorem expected_accepted_version_spec_ok : ExpectedAcceptedVersionSpec := by
  refine ⟨rfl, ?_, ?_⟩
  · intro v hMax
    unfold lifecycle.authority.expected_accepted_version
    have hNone : U64.checked_add v 1#u64 = none :=
      (u64_checked_add_none_iff v 1#u64).mpr (by scalar_tac)
    simp [hNone]
  · intro v hLt
    unfold lifecycle.authority.expected_accepted_version
    cases hAdd : U64.checked_add v 1#u64 with
    | none =>
      have hGt := (u64_checked_add_none_iff v 1#u64).mp hAdd
      scalar_tac
    | some nxt =>
      have hVal := (u64_checked_add_some_val hAdd).2
      refine ⟨nxt, by simp [hAdd], ?_, ?_⟩
      · scalar_tac
      · scalar_tac

/-! ## Theorem 4: `validate_lifecycle_request_fields` -/

@[qedup.proof of := ValidateLifecycleRequestGuards]
theorem validate_lifecycle_request_guards_ok : ValidateLifecycleRequestGuards := by
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro fields
    unfold lifecycle.request.validate_lifecycle_request_fields
    by_cases hv : fields.protocol_version = lifecycle.PROTOCOL_VERSION
    · simp only [hv, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, ne_eq, not_true_eq_false,
        iff_false]
      cases fields.node_matches
      · simp
      · cases fields.key_deployment_matches_node
        · simp
        · cases fields.op_kind <;> cases fields.expected
          · cases fields.create_valid <;> simp
          · simp
          · simp
          · rename_i v; by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
          · simp
          · rename_i v
            by_cases hv1 : v ≥ 1#u64
            · simp only [hv1, ↓reduceIte]
              by_cases hle : fields.target_incarnation ≤ fields.source_incarnation <;> simp [hle]
            · simp [hv1]
          · simp
          · rename_i v; by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
          · simp
          · rename_i v; by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
    · have hNe : (fields.protocol_version != lifecycle.PROTOCOL_VERSION) = true := by
        simp [bne_iff_ne, hv]
      simp [hNe, hv]
  · intro fields
    unfold lifecycle.request.validate_lifecycle_request_fields
    by_cases hv : fields.protocol_version = lifecycle.PROTOCOL_VERSION
    · simp only [hv, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, true_and]
      cases fields.node_matches
      · simp
      · cases fields.key_deployment_matches_node
        · simp
        · simp only [↓reduceIte, ok.injEq, reduceCtorEq, and_false, iff_false]
          cases fields.op_kind <;> cases fields.expected
          · cases fields.create_valid <;> simp
          · simp
          · simp
          · rename_i v; by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
          · simp
          · rename_i v
            by_cases hv1 : v ≥ 1#u64
            · simp only [hv1, ↓reduceIte]
              by_cases hle : fields.target_incarnation ≤ fields.source_incarnation <;> simp [hle]
            · simp [hv1]
          · simp
          · rename_i v; by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
          · simp
          · rename_i v; by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
    · have hNe : (fields.protocol_version != lifecycle.PROTOCOL_VERSION) = true := by
        simp [bne_iff_ne, hv]
      simp [hNe, hv]
  · intro fields
    unfold lifecycle.request.validate_lifecycle_request_fields
    by_cases hv : fields.protocol_version = lifecycle.PROTOCOL_VERSION
    · simp only [hv, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, true_and]
      cases fields.node_matches
      · simp
      · cases fields.key_deployment_matches_node
        · simp
        · simp only [↓reduceIte, and_false, iff_false]
          cases fields.op_kind <;> cases fields.expected
          · cases fields.create_valid <;> simp
          · simp
          · simp
          · rename_i v; by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
          · simp
          · rename_i v
            by_cases hv1 : v ≥ 1#u64
            · simp only [hv1, ↓reduceIte]
              by_cases hle : fields.target_incarnation ≤ fields.source_incarnation <;> simp [hle]
            · simp [hv1]
          · simp
          · rename_i v; by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
          · simp
          · rename_i v; by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
    · have hNe : (fields.protocol_version != lifecycle.PROTOCOL_VERSION) = true := by
        simp [bne_iff_ne, hv]
      simp [hNe, hv]
  · intro fields
    unfold lifecycle.request.validate_lifecycle_request_fields
    by_cases hv : fields.protocol_version = lifecycle.PROTOCOL_VERSION
    · simp only [hv, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, true_and]
      cases fields.node_matches
      · simp
      · cases fields.key_deployment_matches_node
        · simp
        · simp only [↓reduceIte, true_and]
          cases fields.op_kind <;> cases fields.expected
          · cases fields.create_valid <;> simp
          · simp
          · simp
          · rename_i v
            by_cases hv1 : v ≥ 1#u64
            · simp only [hv1, ↓reduceIte]
              constructor
              · intro h; cases h
              · intro hNot; exact False.elim (hNot (Or.inr ⟨fun h => nomatch h, ⟨v, rfl, by scalar_tac⟩⟩))
            · simp only [hv1, ↓reduceIte]
              constructor
              · intro _
                rintro (⟨h, _⟩ | ⟨_, ⟨v', heq, hv1'⟩⟩)
                · cases h
                · cases heq; exact hv1 (by scalar_tac)
              · intro _; rfl
          · simp
          · rename_i v
            by_cases hv1 : v ≥ 1#u64
            · simp only [hv1, ↓reduceIte]
              by_cases hle : fields.target_incarnation ≤ fields.source_incarnation
              · simp only [hle, ↓reduceIte]
                constructor
                · intro h; cases h
                · intro hNot; exact False.elim (hNot (Or.inr ⟨fun h => nomatch h, ⟨v, rfl, by scalar_tac⟩⟩))
              · simp only [hle, ↓reduceIte]
                constructor
                · intro h; cases h
                · intro hNot; exact False.elim (hNot (Or.inr ⟨fun h => nomatch h, ⟨v, rfl, by scalar_tac⟩⟩))
            · simp only [hv1, ↓reduceIte]
              constructor
              · intro _
                rintro (⟨h, _⟩ | ⟨_, ⟨v', heq, hv1'⟩⟩)
                · cases h
                · cases heq; exact hv1 (by scalar_tac)
              · intro _; rfl
          · simp
          · rename_i v
            by_cases hv1 : v ≥ 1#u64
            · simp only [hv1, ↓reduceIte]
              constructor
              · intro h; cases h
              · intro hNot; exact False.elim (hNot (Or.inr ⟨fun h => nomatch h, ⟨v, rfl, by scalar_tac⟩⟩))
            · simp only [hv1, ↓reduceIte]
              constructor
              · intro _
                rintro (⟨h, _⟩ | ⟨_, ⟨v', heq, hv1'⟩⟩)
                · cases h
                · cases heq; exact hv1 (by scalar_tac)
              · intro _; rfl
          · simp
          · rename_i v
            by_cases hv1 : v ≥ 1#u64
            · simp only [hv1, ↓reduceIte]
              constructor
              · intro h; cases h
              · intro hNot; exact False.elim (hNot (Or.inr ⟨fun h => nomatch h, ⟨v, rfl, by scalar_tac⟩⟩))
            · simp only [hv1, ↓reduceIte]
              constructor
              · intro _
                rintro (⟨h, _⟩ | ⟨_, ⟨v', heq, hv1'⟩⟩)
                · cases h
                · cases heq; exact hv1 (by scalar_tac)
              · intro _; rfl
    · have hNe : (fields.protocol_version != lifecycle.PROTOCOL_VERSION) = true := by
        simp [bne_iff_ne, hv]
      simp [hNe, hv]
  · intro fields
    unfold lifecycle.request.validate_lifecycle_request_fields
    by_cases hv : fields.protocol_version = lifecycle.PROTOCOL_VERSION
    · simp only [hv, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, true_and]
      cases fields.node_matches
      · simp
      · cases fields.key_deployment_matches_node
        · simp
        · simp only [↓reduceIte, true_and]
          cases fields.op_kind <;> cases fields.expected
          · cases fields.create_valid <;> simp
          · simp
          · simp
          · rename_i v; by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
          · simp
          · rename_i v
            by_cases hv1 : v ≥ 1#u64
            · simp only [hv1, ↓reduceIte]
              by_cases hle : fields.target_incarnation ≤ fields.source_incarnation <;> simp [hle]
            · simp [hv1]
          · simp
          · rename_i v; by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
          · simp
          · rename_i v; by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
    · have hNe : (fields.protocol_version != lifecycle.PROTOCOL_VERSION) = true := by
        simp [bne_iff_ne, hv]
      simp [hNe, hv]
  · intro fields
    unfold lifecycle.request.validate_lifecycle_request_fields
    by_cases hv : fields.protocol_version = lifecycle.PROTOCOL_VERSION
    · simp only [hv, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, true_and]
      cases fields.node_matches
      · simp
      · cases fields.key_deployment_matches_node
        · simp
        · simp only [↓reduceIte, true_and]
          cases fields.op_kind <;> cases fields.expected
          · cases fields.create_valid <;> simp
          · simp
          · simp
          · rename_i v; by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
          · simp
          · rename_i v
            by_cases hv1 : v ≥ 1#u64
            · simp only [hv1, ↓reduceIte]
              by_cases hle : fields.target_incarnation ≤ fields.source_incarnation
              · have hle' : fields.target_incarnation.val ≤ fields.source_incarnation.val := by
                  scalar_tac
                simp only [hle, ↓reduceIte]
                constructor
                · intro _; exact ⟨rfl, ⟨v, rfl, by scalar_tac⟩, hle'⟩
                · intro _; rfl
              · simp only [hle, ↓reduceIte]
                constructor
                · intro h; cases h
                · rintro ⟨_, _, hbad⟩; exact hle (by scalar_tac)
            · simp only [hv1, ↓reduceIte]
              constructor
              · intro h; cases h
              · rintro ⟨_, ⟨v', heq, hv1'⟩, _⟩
                cases heq
                exact hv1 (by scalar_tac)
          · simp
          · rename_i v; by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
          · simp
          · rename_i v; by_cases hv1 : v ≥ 1#u64 <;> simp [hv1]
    · have hNe : (fields.protocol_version != lifecycle.PROTOCOL_VERSION) = true := by
        simp [bne_iff_ne, hv]
      simp [hNe, hv]
  · intro fields
    unfold lifecycle.request.validate_lifecycle_request_fields
    by_cases hv : fields.protocol_version = lifecycle.PROTOCOL_VERSION
    · simp only [hv, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, true_and]
      cases hn : fields.node_matches
      · simp
      · simp only [↓reduceIte, true_and]
        cases hd : fields.key_deployment_matches_node
        · simp
        · simp only [↓reduceIte, true_and]
          cases ho : fields.op_kind <;> cases he : fields.expected
          · cases hcv : fields.create_valid <;> simp
          · simp
          · simp
          · rename_i v
            by_cases hv1 : v ≥ 1#u64
            · simp only [hv1, ↓reduceIte, true_iff]
              right
              exact ⟨(fun h => nomatch h), ⟨v, rfl, by scalar_tac⟩, (fun h => nomatch h)⟩
            · simp only [hv1, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff]
              rintro (⟨h, _⟩ | ⟨_, ⟨v', heq, hv1'⟩, _⟩)
              · cases h
              · cases heq; exact hv1 (by scalar_tac)
          · simp
          · rename_i v
            by_cases hv1 : v ≥ 1#u64
            · simp only [hv1, ↓reduceIte]
              by_cases hle : fields.target_incarnation ≤ fields.source_incarnation
              · simp only [hle, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff]
                rintro (⟨h, _⟩ | ⟨_, _, hlt⟩)
                · cases h
                · have := hlt trivial; scalar_tac
              · simp only [hle, ↓reduceIte, true_iff]
                right
                exact ⟨(fun h => nomatch h), ⟨v, rfl, by scalar_tac⟩, fun _ => by scalar_tac⟩
            · simp only [hv1, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff]
              rintro (⟨h, _⟩ | ⟨_, ⟨v', heq, hv1'⟩, _⟩)
              · cases h
              · cases heq; exact hv1 (by scalar_tac)
          · simp
          · rename_i v
            by_cases hv1 : v ≥ 1#u64
            · simp only [hv1, ↓reduceIte, true_iff]
              right
              exact ⟨(fun h => nomatch h), ⟨v, rfl, by scalar_tac⟩, (fun h => nomatch h)⟩
            · simp only [hv1, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff]
              rintro (⟨h, _⟩ | ⟨_, ⟨v', heq, hv1'⟩, _⟩)
              · cases h
              · cases heq; exact hv1 (by scalar_tac)
          · simp
          · rename_i v
            by_cases hv1 : v ≥ 1#u64
            · simp only [hv1, ↓reduceIte, true_iff]
              right
              exact ⟨(fun h => nomatch h), ⟨v, rfl, by scalar_tac⟩, (fun h => nomatch h)⟩
            · simp only [hv1, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff]
              rintro (⟨h, _⟩ | ⟨_, ⟨v', heq, hv1'⟩, _⟩)
              · cases h
              · cases heq; exact hv1 (by scalar_tac)
    · have hNe : (fields.protocol_version != lifecycle.PROTOCOL_VERSION) = true := by
        simp [bne_iff_ne, hv]
      simp [hNe, hv]

/-! ## Theorem 5: `validate_accepted_intent_fields` -/

@[qedup.proof of := ValidateAcceptedIntentGuards]
theorem validate_accepted_intent_guards_ok : ValidateAcceptedIntentGuards := by
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro cm cd req ret ver
    unfold lifecycle.authority.validate_accepted_intent_fields
    cases cm
    · simp
    · cases cd
      · simp
      · rcases validate_lifecycle_request_fields_is_ok req with ⟨r, hr⟩
        rw [hr, bind_tc_ok]
        cases r with
        | Err _ => simp
        | Ok _ =>
          simp only [retention_valid_for_4096_bool, bind_tc_ok]
          by_cases hRet : 0 < ret.slot.val ∧ ret.slot.val ≤ 4096
          · rcases expected_accepted_version_is_ok req.expected with ⟨o, ho⟩
            rw [if_pos hRet, ho, bind_tc_ok, option_u64_ne_spec, bind_tc_ok]
            by_cases hEq : o = some ver <;> simp [hEq]
          · simp [hRet]
  · intro cm cd req ret ver
    unfold lifecycle.authority.validate_accepted_intent_fields
    cases cm
    · simp
    · cases cd
      · simp
      · rcases validate_lifecycle_request_fields_is_ok req with ⟨r, hr⟩
        rw [hr, bind_tc_ok]
        cases r with
        | Err _ => simp
        | Ok _ =>
          simp only [retention_valid_for_4096_bool, bind_tc_ok]
          by_cases hRet : 0 < ret.slot.val ∧ ret.slot.val ≤ 4096
          · rcases expected_accepted_version_is_ok req.expected with ⟨o, ho⟩
            rw [if_pos hRet, ho, bind_tc_ok, option_u64_ne_spec, bind_tc_ok]
            by_cases hEq : o = some ver <;> simp [hEq]
          · simp [hRet]
  · intro cm cd req ret ver e
    unfold lifecycle.authority.validate_accepted_intent_fields
    cases cm
    · simp
    · cases cd
      · simp
      · rcases validate_lifecycle_request_fields_is_ok req with ⟨r, hr⟩
        rw [hr, bind_tc_ok]
        cases r with
        | Err e' => simp [ok.injEq, core.result.Result.Err.injEq,
            lifecycle.authority.AcceptedIntentError.Request.injEq]
        | Ok _ =>
          simp only [retention_valid_for_4096_bool, bind_tc_ok]
          by_cases hRet : 0 < ret.slot.val ∧ ret.slot.val ≤ 4096
          · rcases expected_accepted_version_is_ok req.expected with ⟨o, ho⟩
            rw [if_pos hRet, ho, bind_tc_ok, option_u64_ne_spec, bind_tc_ok]
            by_cases hEq : o = some ver <;> simp [hEq]
          · simp [hRet]
  · intro cm cd req ret ver
    unfold lifecycle.authority.validate_accepted_intent_fields
    cases cm
    · simp
    · cases cd
      · simp
      · rcases validate_lifecycle_request_fields_is_ok req with ⟨r, hr⟩
        rw [hr, bind_tc_ok]
        cases r with
        | Err _ => simp
        | Ok _ =>
          simp only [retention_valid_for_4096_bool, bind_tc_ok]
          by_cases hRet : 0 < ret.slot.val ∧ ret.slot.val ≤ 4096
          · rcases expected_accepted_version_is_ok req.expected with ⟨o, ho⟩
            rw [if_pos hRet, ho, bind_tc_ok, option_u64_ne_spec, bind_tc_ok]
            by_cases hEq : o = some ver
            · simp only [hEq, ne_eq, not_true_eq_false, decide_false, Bool.false_eq_true,
                ↓reduceIte, ok.injEq, reduceCtorEq, false_iff, not_and, not_or]
              intro _ _; omega
            · simp only [ne_eq, hEq, not_false_eq_true, decide_true, ↓reduceIte, ok.injEq,
                core.result.Result.Err.injEq, reduceCtorEq, false_iff, not_and, not_or]
              intro _ _; omega
          · have hBad : ret.slot.val = 0 ∨ 4096 < ret.slot.val := by omega
            simp [hRet, hBad]
  · intro cm cd req ret ver
    unfold lifecycle.authority.validate_accepted_intent_fields
    cases cm
    · simp
    · cases cd
      · simp
      · rcases validate_lifecycle_request_fields_is_ok req with ⟨r, hr⟩
        rw [hr, bind_tc_ok]
        cases r with
        | Err _ => simp
        | Ok _ =>
          simp only [retention_valid_for_4096_bool, bind_tc_ok]
          by_cases hRet : 0 < ret.slot.val ∧ ret.slot.val ≤ 4096
          · rcases expected_accepted_version_is_ok req.expected with ⟨o, ho⟩
            rw [if_pos hRet, ho, bind_tc_ok, option_u64_ne_spec, bind_tc_ok]
            by_cases hEq : o = some ver
            · simp [hEq, hRet]
            · simp [ne_eq, hEq, hRet]
          · simp only [hRet, decide_false, Bool.false_eq_true, ↓reduceIte, ok.injEq,
              core.result.Result.Err.injEq, reduceCtorEq, false_iff, not_and]
            intro _ h1 h2 _
            exact hRet ⟨h1, h2⟩
  · intro cm cd req ret ver
    unfold lifecycle.authority.validate_accepted_intent_fields
    cases cm
    · simp
    · cases cd
      · simp
      · rcases validate_lifecycle_request_fields_is_ok req with ⟨r, hr⟩
        rw [hr, bind_tc_ok]
        cases r with
        | Err _ => simp
        | Ok _ =>
          simp only [retention_valid_for_4096_bool, bind_tc_ok]
          by_cases hRet : 0 < ret.slot.val ∧ ret.slot.val ≤ 4096
          · rcases expected_accepted_version_is_ok req.expected with ⟨o, ho⟩
            rw [if_pos hRet, ho, bind_tc_ok, option_u64_ne_spec, bind_tc_ok]
            by_cases hEq : o = some ver
            · simp [hEq, hRet]
            · simp [ne_eq, hEq, hRet]
          · simp only [hRet, decide_false, Bool.false_eq_true, ↓reduceIte, ok.injEq,
              reduceCtorEq, false_iff, not_and]
            intro _ _ h1 h2 _
            exact hRet ⟨h1, h2⟩

/-! ## Theorem 6: `is_terminal_result_fields` -/

@[qedup.proof of := IsTerminalResultRequiresCleanedDestroy]
theorem is_terminal_result_requires_cleaned_destroy_ok :
    IsTerminalResultRequiresCleanedDestroy := by
  intro status is_destroy accepted_version center_dep_ok retention request_valid expected
  unfold lifecycle.confirmation.is_terminal_result_fields
    lifecycle.terminal.terminal_matches_request_fields
  cases status with
  | Pending => simp
  | Cleaned =>
    simp only [bind_tc_ok, ↓reduceIte, true_and]
    cases is_destroy
    · simp
    · simp only [↓reduceIte, true_and]
      by_cases hGe2 : accepted_version ≥ 2#u64
      · have hGe2Val : 2 ≤ accepted_version.val := by scalar_tac
        simp only [hGe2, hGe2Val, ↓reduceIte, true_and]
        cases expected with
        | Absent => simp
        | Version v =>
          by_cases hv1 : v ≥ 1#u64
          · have hv1Val : 1 ≤ v.val := by scalar_tac
            simp only [hv1, ↓reduceIte, bind_tc_ok]
            rcases expected_accepted_version_is_ok (lifecycle.identity.ExpectedSession.Version v) with ⟨o, ho⟩
            rw [ho, bind_tc_ok, option_u64_eq_spec, bind_tc_ok]
            by_cases hExp : o = some accepted_version
            · simp only [hExp, decide_true, ↓reduceIte]
              cases center_dep_ok
              · simp
              · simp only [↓reduceIte, retention_valid_for_4096_bool, bind_tc_ok]
                by_cases hRet : 0 < retention.slot.val ∧ retention.slot.val ≤ 4096
                · simp only [hRet]
                  cases request_valid
                  · simp
                  · simp [hv1Val]
                · simp only [hRet, decide_false, Bool.false_eq_true, ↓reduceIte, ok.injEq, false_iff]
                  intro ⟨_, _, _, h1, h2, _⟩; exact hRet ⟨h1, h2⟩
            · simp [hExp]
          · simp only [hv1, ↓reduceIte, bind_tc_ok, if_false, ok.injEq, Bool.false_eq_true, false_iff]
            rintro ⟨⟨v', heq, hv1'⟩, _⟩
            cases heq; exact hv1 (by scalar_tac)
      · have hNotGe2 : ¬(2 ≤ accepted_version.val) := by intro h; exact hGe2 (by scalar_tac)
        simp [hGe2, hNotGe2]

/-! ## Theorem 7: `closed_window_matches_fields` -/

@[qedup.proof of := ClosedWindowMatchesIff]
theorem closed_window_matches_iff_ok : ClosedWindowMatchesIff := by
  intro terminal_matches status is_destroy accepted_version center_dep_ok retention
    request_valid expected retired_through
  unfold lifecycle.confirmation.closed_window_matches_fields
  have hTermBool : ∃ b : Bool,
      lifecycle.confirmation.is_terminal_result_fields
        status is_destroy accepted_version center_dep_ok retention request_valid expected = ok b := by
    unfold lifecycle.confirmation.is_terminal_result_fields
      lifecycle.terminal.terminal_matches_request_fields
    cases status
    · exact ⟨false, by simp⟩
    · cases is_destroy
      · exact ⟨false, by simp⟩
      · by_cases hGe2 : accepted_version ≥ 2#u64
        · cases expected with
          | Absent => exact ⟨false, by simp [hGe2]⟩
          | Version v =>
            by_cases hv1 : v ≥ 1#u64
            · rcases expected_accepted_version_is_ok (lifecycle.identity.ExpectedSession.Version v) with ⟨o, ho⟩
              simp only [hGe2, hv1, ↓reduceIte, bind_tc_ok, ho, option_u64_eq_spec]
              by_cases hExp : o = some accepted_version
              · cases center_dep_ok
                · exact ⟨false, by simp [hExp]⟩
                · simp only [hExp, decide_true, ↓reduceIte, retention_valid_for_4096_bool, bind_tc_ok]
                  by_cases hRet : 0 < retention.slot.val ∧ retention.slot.val ≤ 4096
                  · exact ⟨request_valid, by simp [hRet]⟩
                  · exact ⟨false, by simp [hRet]⟩
              · exact ⟨false, by simp [hExp]⟩
            · exact ⟨false, by simp [hGe2, hv1]⟩
        · exact ⟨false, by simp [hGe2]⟩
  rcases hTermBool with ⟨b, hb⟩
  have hIff := is_terminal_result_requires_cleaned_destroy_ok
    status is_destroy accepted_version center_dep_ok retention request_valid expected
  rw [hb] at hIff ⊢
  simp only [bind_tc_ok]
  cases b
  · simp only [Bool.false_eq_true, ↓reduceIte, ok.injEq, false_iff] at hIff ⊢
    intro ⟨_, hs, hd, hv, hexp_v, hexp, hcd, hr1, hr2, hrv, _⟩
    exact hIff ⟨hs, hd, hv, hexp_v, hexp, hcd, hr1, hr2, hrv⟩
  · rcases hIff.mp rfl with ⟨hs, hd, hv, hexp_v, hexp, hcd, hr1, hr2, hrv⟩
    cases terminal_matches
    · simp
    · simp only [↓reduceIte, retwin_eq_spec, ok.injEq, decide_eq_true_eq,
        hs, hd, hv, hexp_v, hexp, hcd, hr1, hr2, hrv, true_and]

/-! ## Theorem 8: `unload_matches_request_fields` -/

@[qedup.proof of := UnloadMatchesRequestSpec]
theorem unload_matches_request_spec_ok : UnloadMatchesRequestSpec := by
  intro exp outcome
  unfold lifecycle.unload.unload_matches_request_fields
  cases hr : exp.request_matches
  · simp
  · simp only [↓reduceIte, true_and]
    cases hu : exp.is_unload
    · simp
    · simp only [↓reduceIte, true_and]
      by_cases hGe2 : exp.accepted_version ≥ 2#u64
      · have hGe2Val : 2 ≤ exp.accepted_version.val := by scalar_tac
        simp only [hGe2, hGe2Val, ↓reduceIte, true_and]
        cases he : exp.expected with
        | Absent => simp
        | Version v =>
          by_cases hv1 : v ≥ 1#u64
          · have hv1Val : 1 ≤ v.val := by scalar_tac
            simp only [hv1, ↓reduceIte, bind_tc_ok]
            conv_lhs => simp [-gt_iff_lt, -UScalar.lt_equiv, -UScalar.ofNatCore_val_eq, -UScalar.le_equiv]
            rcases expected_accepted_version_is_ok (lifecycle.identity.ExpectedSession.Version v) with ⟨o, ho⟩
            rw [ho, bind_tc_ok, option_u64_eq_spec, bind_tc_ok]
            by_cases hVer : o = some exp.accepted_version
            · simp only [hVer, decide_true, ↓reduceIte]
              cases hCd : exp.center_deployment_matches_node
              · simp
              · simp only [↓reduceIte, retention_valid_for_4096_bool, bind_tc_ok]
                by_cases hRet : 0 < exp.retention.slot.val ∧ exp.retention.slot.val ≤ 4096
                · simp only [hRet, decide_true, ↓reduceIte]
                  cases hRv : exp.request_valid
                  · simp
                  · simp only [↓reduceIte, hVer, hRet.1, hRet.2, hv1Val, true_and]
                    have hExpEx : ∃ v', lifecycle.identity.ExpectedSession.Version v = lifecycle.identity.ExpectedSession.Version v' ∧ 1 ≤ v'.val := ⟨v, rfl, hv1Val⟩
                    simp only [hExpEx, true_and]
                    cases outcome with
                    | Pending => simp
                    | Unloaded facts =>
                      simp only [lifecycle.unload.UnloadOutcome.Unloaded.injEq, reduceCtorEq, false_and,
                        exists_false, false_or, or_false, exists_eq_left']
                      by_cases hMb : facts.material_bytes > 0#u64
                      · have hMbVal : 0 < facts.material_bytes.val := by scalar_tac
                        simp only [hMb, hMbVal, ↓reduceIte, true_and, inc_eq_spec, bind_tc_ok]
                        by_cases hInc : facts.source_incarnation = exp.source_incarnation
                        · simp only [hInc, decide_true, ↓reduceIte, true_and, cap_eq_spec, bind_tc_ok]
                          by_cases hCap : facts.capture = exp.capture
                          · simp only [hCap, decide_true, ↓reduceIte, true_and]
                            by_cases h1 : facts.started_at_ms ≤ facts.startup_deadline_ms
                            · by_cases h2 : facts.started_at_ms < facts.end_at_ms
                              · by_cases h3 : facts.end_at_ms ≤ facts.max_end_at_ms
                                · simp only [h1, h2, h3, ↓reduceIte, decide_true, true_iff]
                                  exact ⟨by scalar_tac, by scalar_tac, by scalar_tac⟩
                                · simp only [h1, h2, h3, ↓reduceIte, decide_false, ok.injEq, Bool.false_eq_true, false_iff]
                                  intro ⟨_, _, hle⟩; exact h3 (by scalar_tac)
                              · simp only [h1, h2, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff]
                                intro ⟨_, hlt, _⟩; exact h2 (by scalar_tac)
                            · simp only [h1, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff]
                              intro ⟨hle, _, _⟩; exact h1 (by scalar_tac)
                          · simp [hCap]
                        · simp [hInc]
                      · have hNotMb : ¬(0 < facts.material_bytes.val) := by intro h; exact hMb (by scalar_tac)
                        simp [hMb, hNotMb]
                    | OriginalContinued facts =>
                      simp only [lifecycle.unload.UnloadOutcome.OriginalContinued.injEq, reduceCtorEq,
                        false_and, exists_false, false_or, or_false, exists_eq_left']
                      by_cases h1 : facts.started_at_ms ≤ facts.startup_deadline_ms
                      · by_cases h2 : facts.started_at_ms ≤ facts.observed_at_ms
                        · by_cases h3 : facts.observed_at_ms < facts.end_at_ms
                          · by_cases h4 : facts.end_at_ms ≤ facts.max_end_at_ms
                            · simp only [h1, h2, h3, h4, ↓reduceIte, decide_true, true_iff]
                              exact ⟨by scalar_tac, by scalar_tac, by scalar_tac, by scalar_tac⟩
                            · simp only [h1, h2, h3, h4, decide_true, ↓reduceIte, decide_false, ok.injEq, Bool.false_eq_true, false_iff]
                              intro ⟨_, _, _, hle⟩; exact h4 (by scalar_tac)
                          · simp only [h1, h2, h3, decide_true, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff]
                            intro ⟨_, _, hlt, _⟩; exact h3 (by scalar_tac)
                        · simp only [h1, h2, decide_true, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff]
                          intro ⟨_, hle, _, _⟩; exact h2 (by scalar_tac)
                      · simp only [h1, decide_true, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff]
                        intro ⟨hle, _, _, _⟩; exact h1 (by scalar_tac)
                · simp only [hRet, decide_false, Bool.false_eq_true, ↓reduceIte, ok.injEq, false_iff]
                  intro ⟨_, _, _, h1, h2, _⟩; exact hRet ⟨h1, h2⟩
            · simp [hVer]
          · simp only [hv1, ↓reduceIte, bind_tc_ok]
            conv_lhs => simp [-gt_iff_lt, -UScalar.lt_equiv, -UScalar.ofNatCore_val_eq, -UScalar.le_equiv]
            simp only [false_iff]
            rintro ⟨⟨v', heq, hv1'⟩, _⟩
            cases heq; exact hv1 (by scalar_tac)
      · have hNotGe2 : ¬(2 ≤ exp.accepted_version.val) := by intro h; exact hGe2 (by scalar_tac)
        simp [hGe2, hNotGe2]

/-! ## Theorem 9: `facts_match_resumed` -/

@[qedup.proof of := FactsMatchResumedLineageIff]
theorem facts_match_resumed_lineage_iff_ok : FactsMatchResumedLineageIff := by
  intro facts is_resume src_inc cap digest_ok source
  unfold lifecycle.resume.facts_match_resumed lifecycle.resume.facts_match_resume_source
  cases is_resume
  · simp
  · simp only [↓reduceIte, true_and, inc_eq_spec, bind_tc_ok]
    by_cases hInc : source.source_incarnation = src_inc
    · simp only [hInc, decide_true, ↓reduceIte, true_and, cap_eq_spec, bind_tc_ok]
      by_cases hCap : source.capture = cap
      · simp only [hCap, decide_true, ↓reduceIte, true_and]
        cases digest_ok
        · simp
        · simp only [↓reduceIte, true_and]
          by_cases hSt : facts.started_at_ms = source.started_at_ms
          · simp only [hSt, ↓reduceIte, true_and]
            by_cases hMax : facts.max_end_at_ms = source.max_end_at_ms
            · simp only [hMax, ↓reduceIte, true_and]
              by_cases hDead : facts.startup_deadline_ms = source.startup_deadline_ms
              · simp only [hDead, decide_true, ↓reduceIte, true_and]
                by_cases hEnd : facts.end_at_ms = source.end_at_ms
                · simp only [hEnd, bind_tc_ok, ↓reduceIte, true_and]
                  have hCf := current_facts_iff facts
                  rw [hSt, hMax, hDead, hEnd] at hCf
                  exact hCf
                · simp [hEnd]
              · simp [hDead]
            · simp [hMax]
          · simp [hSt]
      · simp [hCap]
    · simp [hInc]

/-! ## Theorem 10: `facts_match_resumed_renewal` -/

@[qedup.proof of := FactsMatchResumedRenewalGuards]
theorem facts_match_resumed_renewal_guards_ok : FactsMatchResumedRenewalGuards := by
  intro facts fields source
  unfold lifecycle.resume.facts_match_resumed_renewal lifecycle.resume.facts_match_resume_source
  cases ho : fields.original_kind <;> try (simp; done)
  simp only [bind_tc_ok, ↓reduceIte, true_and]
  cases hc : fields.current_kind <;> try (simp; done)
  simp only [bind_tc_ok, ↓reduceIte, true_and]
  by_cases hNeg : fields.renew_end_at_ms < 0#i64
  · have hNotGe : ¬(0 ≤ fields.renew_end_at_ms.val) := by scalar_tac
    simp [hNeg, hNotGe]
  · have hGe : 0 ≤ fields.renew_end_at_ms.val := by scalar_tac
    simp only [hNeg, hGe, ↓reduceIte, true_and, lift, bind_tc_ok, inc_eq_spec]
    by_cases hInc : source.source_incarnation = fields.expected_source_incarnation
    · simp only [hInc, decide_true, ↓reduceIte, true_and, cap_eq_spec, bind_tc_ok]
      by_cases hCap : source.capture = fields.expected_capture
      · simp only [hCap, decide_true, ↓reduceIte, true_and]
        cases hDig : fields.digest_matches
        · simp
        · simp only [↓reduceIte, true_and]
          by_cases hSt : facts.started_at_ms = source.started_at_ms
          · simp only [hSt, ↓reduceIte, true_and]
            by_cases hMax : facts.max_end_at_ms = source.max_end_at_ms
            · simp only [hMax, ↓reduceIte, true_and]
              by_cases hDead : facts.startup_deadline_ms = source.startup_deadline_ms
              · simp only [hDead, decide_true, ↓reduceIte, true_and, inc_eq_spec, bind_tc_ok]
                by_cases hRenInc : fields.renew_incarnation = fields.expected_target_incarnation
                · simp only [hRenInc, decide_true, ↓reduceIte, true_and]
                  rcases current_facts_bool facts with ⟨cf, hcf⟩
                  have hCfIff := current_facts_iff facts
                  rw [hSt, hMax, hDead] at hCfIff
                  rw [hcf] at hCfIff ⊢
                  simp only [bind_tc_ok]
                  cases cf
                  · simp only [Bool.false_eq_true, ↓reduceIte, ok.injEq, false_iff] at hCfIff ⊢
                    intro ⟨h1, h2, h3, h4, _⟩; exact hCfIff ⟨h1, h2, h3, h4⟩
                  · rcases hCfIff.mp rfl with ⟨h1, h2, h3, h4⟩
                    simp only [↓reduceIte, h1, h2, h3, h4, true_and]
                    have hCast := hcast_i64_to_u64_val fields.renew_end_at_ms hGe
                    cases fields.renew_extend_only
                    · simp only [Bool.false_eq_true, ↓reduceIte, ok.injEq, decide_eq_true_eq]
                      constructor
                      · intro hEq
                        have hv := congrArg UScalar.val hEq
                        omega
                      · intro hVal; apply UScalar.eq_of_val_eq; omega
                    · simp only [↓reduceIte, ok.injEq, decide_eq_true_eq]
                      constructor
                      · intro hG
                        have hv : (IScalar.hcast .U64 fields.renew_end_at_ms).val ≤ facts.end_at_ms.val := by scalar_tac
                        omega
                      · intro hLe; rw [← hCast] at hLe; scalar_tac
                · simp [hRenInc]
              · simp [hDead]
            · simp [hMax]
          · simp [hSt]
      · simp [hCap]
    · simp [hInc]

/-! ## Theorem 11: `resume_observation_matches_fields` -/

@[qedup.proof of := ResumeObservationGuards]
theorem resume_observation_guards_ok : ResumeObservationGuards := by
  intro fields readiness
  constructor
  · intro hOk
    unfold lifecycle.resume.resume_observation_matches_fields at hOk
    cases hReq : fields.request_matches
    · simp [hReq] at hOk
    · simp only [hReq, ↓reduceIte] at hOk
      cases hTgt : fields.original_target_incarnation with
      | none => simp [hTgt] at hOk
      | some target_inc =>
        simp only [hTgt] at hOk
        cases hOrv : fields.original_request_valid; · simp [hOrv] at hOk
        cases hDep : fields.original_deployment_matches; · simp [hOrv, hDep] at hOk
        simp only [hOrv, hDep, ↓reduceIte] at hOk
        by_cases hOav0 : fields.original_accepted_version = 0#u64
        · simp [hOav0] at hOk
        · simp only [hOav0, ↓reduceIte] at hOk
          rcases expected_accepted_version_is_ok fields.original_expected with ⟨oo, hoo⟩
          rw [hoo, bind_tc_ok, option_u64_ne_spec, bind_tc_ok] at hOk
          by_cases hOexp : oo = some fields.original_accepted_version
          · simp only [hOexp, ne_eq, not_true_eq_false, decide_false, Bool.false_eq_true,
              ↓reduceIte, retention_valid_for_4096_bool, bind_tc_ok] at hOk
            by_cases hRet : 0 < fields.original_retention.slot.val ∧ fields.original_retention.slot.val ≤ 4096
            · simp only [hRet, decide_true, ↓reduceIte] at hOk
              cases hCem : fields.current_envelope_matches; · simp [hCem] at hOk
              cases hCrv : fields.current_request_valid; · simp [hCem, hCrv] at hOk
              simp only [hCem, hCrv, ↓reduceIte] at hOk
              rcases expected_accepted_version_is_ok fields.current_expected with ⟨oc, hoc⟩
              rw [hoc, bind_tc_ok, option_u64_ne_spec, bind_tc_ok] at hOk
              by_cases hCexp : oc = some fields.current_accepted_version
              · simp only [hCexp, ne_eq, not_true_eq_false, decide_false, Bool.false_eq_true, ↓reduceIte] at hOk
                subst hOexp hCexp
                have hOavPos : 0 < fields.original_accepted_version.val := by
                  have hne : fields.original_accepted_version.val ≠ 0 := by
                    intro hz; exact hOav0 (UScalar.eq_of_val_eq hz)
                  omega
                refine ⟨rfl, target_inc, rfl, rfl, rfl, hOavPos, hoo, hRet.1, hRet.2, rfl, rfl, hoc, ?_, ?_⟩
                · intro hMatch
                  simp only [hMatch, ↓reduceIte] at hOk
                  cases readiness with
                  | NotCurrent => simp at hOk
                  | Observed facts =>
                    refine ⟨(fun h => nomatch h), fun f hf => ?_⟩
                    cases hf; exact (current_facts_iff facts).mp hOk
                  | NotRunning | Expired | Pending | StateLost =>
                    exact ⟨(fun h => nomatch h), (fun _ hf => nomatch hf)⟩
                · intro hDiff
                  simp only [hDiff, Bool.false_eq_true, ↓reduceIte] at hOk
                  cases hOp : fields.current_op_kind <;> simp only [hOp, bind_tc_ok, ↓reduceIte] at hOk
                  · -- Create
                    by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                    · cases hKd : fields.current_key_differs
                      · simp [hGt, hKd] at hOk
                      · simp only [hGt, hKd, ↓reduceIte] at hOk
                        cases readiness <;> simp at hOk
                        exact ⟨by scalar_tac, rfl, (fun h => nomatch h), (fun h => nomatch h), fun _ _ => rfl⟩
                    · simp [hGt] at hOk
                  · -- Unload
                    cases readiness with
                    | NotCurrent =>
                      simp only [bind_tc_ok, Bool.false_eq_true, ↓reduceIte] at hOk
                      by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                      · cases hKd : fields.current_key_differs
                        · simp [hGt, hKd] at hOk
                        · exact ⟨by scalar_tac, rfl, (fun _ hNc => False.elim (hNc rfl)),
                            (fun h => nomatch h), (fun hU _ => False.elim (hU rfl))⟩
                      · simp [hGt] at hOk
                    | Observed facts =>
                      simp only [bind_tc_ok, ↓reduceIte] at hOk
                      rcases continued_request_fields_bool
                        (some target_inc) fields.current_unload_source_incarnation
                        fields.original_accepted_version fields.original_expected
                        fields.current_accepted_version fields.current_expected
                        fields.current_key_differs with ⟨b, hCr⟩
                      rw [hCr, bind_tc_ok] at hOk
                      cases b
                      · simp at hOk
                      · rcases continued_request_fields_true hCr with ⟨t, ht, hSrc, hGt, hKd, _, _⟩
                        cases ht
                        simp only [↓reduceIte] at hOk
                        have hCf := (current_facts_iff facts).mp hOk
                        exact ⟨hGt, hKd, (fun _ _ => ⟨hSrc, fun f hf => by cases hf; exact hCf⟩),
                          (fun h => nomatch h), (fun hU _ => False.elim (hU rfl))⟩
                    | NotRunning | Expired | Pending | StateLost =>
                      simp only [bind_tc_ok, ↓reduceIte] at hOk
                      rcases continued_request_fields_bool
                        (some target_inc) fields.current_unload_source_incarnation
                        fields.original_accepted_version fields.original_expected
                        fields.current_accepted_version fields.current_expected
                        fields.current_key_differs with ⟨b, hCr⟩
                      rw [hCr, bind_tc_ok] at hOk
                      cases b
                      · simp at hOk
                      · rcases continued_request_fields_true hCr with ⟨t, ht, hSrc, hGt, hKd, _, _⟩
                        cases ht
                        exact ⟨hGt, hKd, (fun _ _ => ⟨hSrc, fun _ hf => nomatch hf⟩),
                          (fun h => nomatch h), (fun hU _ => False.elim (hU rfl))⟩
                  · -- Resume
                    by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                    · cases hKd : fields.current_key_differs
                      · simp [hGt, hKd] at hOk
                      · simp only [hGt, hKd, ↓reduceIte] at hOk
                        cases readiness <;> simp at hOk
                        exact ⟨by scalar_tac, rfl, (fun h => nomatch h), (fun h => nomatch h), fun _ _ => rfl⟩
                    · simp [hGt] at hOk
                  · -- Renew
                    cases hRen : fields.current_renew_incarnation with
                    | none => simp [hRen] at hOk
                    | some inc =>
                      simp only [hRen] at hOk
                      by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                      · cases hKd : fields.current_key_differs
                        · simp [hGt, hKd] at hOk
                        · simp only [hGt, hKd, ↓reduceIte, inc_eq_spec, bind_tc_ok] at hOk
                          by_cases hInc : inc = target_inc
                          · subst hInc
                            simp only [decide_true, ↓reduceIte] at hOk
                            refine ⟨by scalar_tac, rfl, (fun h => nomatch h), ?_, (fun _ hR => False.elim (hR rfl))⟩
                            intro _
                            cases readiness with
                            | NotCurrent => simp at hOk
                            | NotRunning | Expired | Pending | StateLost =>
                              exact ⟨(fun h => nomatch h), rfl, (fun _ hf => nomatch hf)⟩
                            | Observed facts =>
                              refine ⟨(fun h => nomatch h), rfl, fun f hf => ?_⟩
                              cases hf
                              by_cases hNeg : fields.current_renew_end_at_ms < 0#i64
                              · simp [hNeg] at hOk
                              · have hGe : 0 ≤ fields.current_renew_end_at_ms.val := by scalar_tac
                                simp only [hNeg, ↓reduceIte, lift, bind_tc_ok] at hOk
                                rcases current_facts_bool facts with ⟨cf, hcf⟩
                                have hCfIff := current_facts_iff facts
                                rw [hcf] at hCfIff hOk
                                simp only [bind_tc_ok] at hOk
                                cases cf
                                · simp at hOk
                                · rcases hCfIff.mp rfl with ⟨hDead, hStartObs, hObs, hMax⟩
                                  simp only [↓reduceIte] at hOk
                                  have hCast := hcast_i64_to_u64_val fields.current_renew_end_at_ms hGe
                                  refine ⟨hGe, hDead, hStartObs, hObs, hMax, ?_⟩
                                  cases hExt : fields.current_renew_extend_only
                                  · simp [hExt, bind_tc_ok] at hOk ⊢
                                    have hv := congrArg UScalar.val hOk
                                    omega
                                  · simp [hExt, bind_tc_ok] at hOk ⊢
                                    have : (IScalar.hcast .U64 fields.current_renew_end_at_ms).val ≤ facts.end_at_ms.val := by scalar_tac
                                    omega
                          · simp [hInc] at hOk
                      · simp [hGt] at hOk
                  · -- Destroy
                    by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                    · cases hKd : fields.current_key_differs
                      · simp [hGt, hKd] at hOk
                      · simp only [hGt, hKd, ↓reduceIte] at hOk
                        cases readiness <;> simp at hOk
                        exact ⟨by scalar_tac, rfl, (fun h => nomatch h), (fun h => nomatch h), fun _ _ => rfl⟩
                    · simp [hGt] at hOk
              · simp [ne_eq, hCexp] at hOk
            · simp [hRet] at hOk
          · simp [ne_eq, hOexp] at hOk
  · rintro ⟨hReq, target_inc, hTgt, hOrv, hDep, hOavPos, hOo, hRet1, hRet2,
      hCem, hCrv, hOc, hSame, hDiff⟩
    have hOavNe0 : fields.original_accepted_version ≠ 0#u64 := by
      intro h0
      have : fields.original_accepted_version.val = 0 := congrArg UScalar.val h0
      omega
    have hRetBool : 0 < fields.original_retention.slot.val ∧ fields.original_retention.slot.val ≤ 4096 :=
      ⟨hRet1, hRet2⟩
    unfold lifecycle.resume.resume_observation_matches_fields
    simp only [hReq, hTgt, hOrv, hDep, hOavNe0, hOo, hCem, hCrv, hOc,
      option_u64_ne_spec, retention_valid_for_4096_bool, hRetBool, decide_true,
      ne_eq, not_true_eq_false, decide_false, Bool.false_eq_true, ↓reduceIte, bind_tc_ok]
    cases hMatch : fields.current_matches_original
    · rcases hDiff rfl with ⟨hGtVal, hKd, hUnl, hRen, hOther⟩
      have hGt : fields.current_accepted_version > fields.original_accepted_version := by scalar_tac
      cases hOp : fields.current_op_kind
      · have hNc := hOther (by intro h; cases h) (by intro h; cases h)
        subst hNc
        simp [hGt, hKd]
      · cases readiness with
        | NotCurrent => simp [hGt, hKd]
        | Observed facts =>
          rcases hUnl rfl (by intro h; cases h) with ⟨hSrc, hObs⟩
          have hCr := continued_request_fields_of_eq (t := target_inc) hGt hOo hOc
          have hCf := (current_facts_iff facts).mpr (hObs facts rfl)
          simp [hSrc, hKd, hCr, hCf, bind_tc_ok]
        | NotRunning | Expired | Pending | StateLost =>
          rcases hUnl rfl (by intro h; cases h) with ⟨hSrc, _⟩
          have hCr := continued_request_fields_of_eq (t := target_inc) hGt hOo hOc
          simp [hSrc, hKd, hCr, bind_tc_ok]
      · have hNc := hOther (by intro h; cases h) (by intro h; cases h)
        subst hNc
        simp [hGt, hKd]
      · rcases hRen rfl with ⟨hNotNc, hInc, hObs⟩
        simp only [hInc, hGt, hKd, inc_eq_spec, decide_true, ↓reduceIte, bind_tc_ok]
        cases readiness with
        | NotCurrent => exact False.elim (hNotNc rfl)
        | NotRunning | Expired | Pending | StateLost => simp
        | Observed facts =>
          rcases hObs facts rfl with ⟨hGe, h1, h2, h3, h4, hEnd⟩
          have hNotNeg : ¬(fields.current_renew_end_at_ms < 0#i64) := by scalar_tac
          have hCf := (current_facts_iff facts).mpr ⟨h1, h2, h3, h4⟩
          have hCast := hcast_i64_to_u64_val fields.current_renew_end_at_ms hGe
          cases hExt : fields.current_renew_extend_only
          · simp only [hExt] at hEnd
            have hEqEnd : facts.end_at_ms = IScalar.hcast .U64 fields.current_renew_end_at_ms :=
              UScalar.eq_of_val_eq (by omega)
            simp [hNotNeg, hCf, hExt, hEqEnd, lift, bind_tc_ok]
          · simp only [hExt] at hEnd
            have hLeEnd : facts.end_at_ms ≥ IScalar.hcast .U64 fields.current_renew_end_at_ms := by
              scalar_tac
            simp [hNotNeg, hCf, hExt, hLeEnd, lift, bind_tc_ok]
      · have hNc := hOther (by intro h; cases h) (by intro h; cases h)
        subst hNc
        simp [hGt, hKd]
    · rcases hSame rfl with ⟨hNotNc, hObs⟩
      cases readiness with
      | NotCurrent => exact False.elim (hNotNc rfl)
      | Observed facts =>
        simp only [↓reduceIte]
        exact (current_facts_iff facts).mpr (hObs facts rfl)
      | NotRunning | Expired | Pending | StateLost => simp

/-! ## Theorem 12: `is_sdk_renewal_fields` -/

@[qedup.proof of := IsSdkRenewalGuards]
theorem is_sdk_renewal_guards_ok : IsSdkRenewalGuards := by
  intro key_window accepted_version expected center_dep_ok retention request_valid
    op_kind end_at_ms extend_only effective_end_at_ms
  unfold lifecycle.renewal.is_sdk_renewal_fields
    lifecycle.identity.RequestWindowId.get
    internal.PositiveCounter.get
  simp only [bind_tc_ok]
  by_cases hWin : key_window = 2#u64
  · have h2Val : (2#u64 : Std.U64).val = 2 := rfl
    simp only [hWin, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, h2Val, true_and]
    by_cases hLt2 : accepted_version < 2#u64
    · have hNotGe2 : ¬(2 ≤ accepted_version.val) := by scalar_tac
      simp [hLt2, hNotGe2]
    · have hGe2 : 2 ≤ accepted_version.val := by scalar_tac
      simp only [hLt2, hGe2, ↓reduceIte, true_and]
      rcases expected_accepted_version_is_ok expected with ⟨o, ho⟩
      rw [ho, bind_tc_ok, option_u64_ne_spec, bind_tc_ok]
      by_cases hExp : o = some accepted_version
      · simp only [hExp, ne_eq, not_true_eq_false, decide_false, Bool.false_eq_true, ↓reduceIte, true_and]
        cases center_dep_ok
        · simp
        · simp only [↓reduceIte, true_and, retention_valid_for_4096_bool, bind_tc_ok]
          by_cases hRet : 0 < retention.slot.val ∧ retention.slot.val ≤ 4096
          · simp only [hRet, decide_true, ↓reduceIte, true_and]
            cases request_valid
            · simp
            · simp only [↓reduceIte, true_and]
              cases op_kind <;> try (simp; done)
              simp only [bind_tc_ok, ↓reduceIte, true_and]
              by_cases hE1 : end_at_ms ≥ 0#i64
              · have hE1Val : 0 ≤ end_at_ms.val := by scalar_tac
                simp only [hE1, hE1Val, ↓reduceIte, true_and]
                by_cases hE2 : effective_end_at_ms ≥ 0#i64
                · have hE2Val : 0 ≤ effective_end_at_ms.val := by scalar_tac
                  simp only [hE2, hE2Val, ↓reduceIte, true_and]
                  cases extend_only
                  · simp [ok.injEq, decide_eq_true_eq]
                  · simp only [↓reduceIte, ok.injEq, decide_eq_true_eq]
                    constructor
                    · intro hG; scalar_tac
                    · intro hL; scalar_tac
                · have hNotE2 : ¬(0 ≤ effective_end_at_ms.val) := by intro h; exact hE2 (by scalar_tac)
                  simp [hE2, hNotE2]
              · have hNotE1 : ¬(0 ≤ end_at_ms.val) := by intro h; exact hE1 (by scalar_tac)
                simp [hE1, hNotE1]
          · simp only [hRet, decide_false, Bool.false_eq_true, ↓reduceIte, ok.injEq, false_iff]
            intro ⟨h1, h2, _⟩; exact hRet ⟨h1, h2⟩
      · simp [ne_eq, hExp]
  · have hNe : (key_window != 2#u64) = true := by simp [bne_iff_ne, hWin]
    have hValNe : key_window.val ≠ 2 := by
      intro hv; exact hWin (UScalar.eq_of_val_eq hv)
    simp [hNe, hValNe]

/-! ## Theorem 13: `create_observation_matches_fields` -/

@[qedup.proof of := CreateObservationGuards]
theorem create_observation_guards_ok : CreateObservationGuards := by
  intro fields readiness
  refine ⟨?_, ?_, ?_⟩
  · -- Refused with historical_create_succeeded = true -> ok false
    intro reason hRead hHist
    subst hRead
    unfold lifecycle.observation.create_observation_matches_fields
      lifecycle.observation.create_refusal_matches_fields
    cases fields.original_target_incarnation with
    | none => simp
    | some _ =>
      cases fields.request_matches <;> try (simp; done)
      cases fields.original_request_valid <;> try (simp; done)
      cases fields.original_deployment_matches <;> try (simp; done)
      by_cases hOav0 : fields.original_accepted_version = 0#u64
      · simp [hOav0]
      · simp only [hOav0, ↓reduceIte]
        rcases expected_accepted_version_is_ok fields.original_expected with ⟨oo, hoo⟩
        rw [hoo, bind_tc_ok, option_u64_ne_spec, bind_tc_ok]
        by_cases hOo : oo = some fields.original_accepted_version
        · simp only [hOo, ne_eq, not_true_eq_false, decide_false, Bool.false_eq_true, ↓reduceIte,
            retention_valid_for_4096_bool, bind_tc_ok]
          by_cases hRet : 0 < fields.original_retention.slot.val ∧ fields.original_retention.slot.val ≤ 4096
          · simp only [hRet, decide_true, ↓reduceIte]
            cases fields.current_envelope_matches <;> try (simp; done)
            cases fields.current_request_valid <;> try (simp; done)
            by_cases h1 : fields.current_accepted_version < fields.original_accepted_version
            · simp [h1]
            · simp only [h1, ↓reduceIte]
              rcases expected_accepted_version_is_ok fields.current_expected with ⟨oc, hoc⟩
              rw [hoc, bind_tc_ok, option_u64_ne_spec, bind_tc_ok]
              by_cases hOc : oc = some fields.current_accepted_version
              · simp [hOc, hHist]
              · simp [ne_eq, hOc]
          · simp [hRet]
        · simp [ne_eq, hOo]
  · -- Observed with historical_create_succeeded = false -> ok false
    intro facts hRead hHist
    subst hRead
    unfold lifecycle.observation.create_observation_matches_fields
    cases hTgt : fields.original_target_incarnation with
    | none => simp
    | some target_inc =>
      cases hReq : fields.request_matches <;> try (simp; done)
      cases hOrv : fields.original_request_valid <;> try (simp; done)
      cases hDep : fields.original_deployment_matches <;> try (simp; done)
      by_cases hOav0 : fields.original_accepted_version = 0#u64
      · simp [hOav0]
      · simp only [hOav0, ↓reduceIte]
        rcases expected_accepted_version_is_ok fields.original_expected with ⟨oo, hoo⟩
        rw [hoo, bind_tc_ok, option_u64_ne_spec, bind_tc_ok]
        by_cases hOo : oo = some fields.original_accepted_version
        · simp only [hOo, ne_eq, not_true_eq_false, decide_false, Bool.false_eq_true, ↓reduceIte,
            retention_valid_for_4096_bool, bind_tc_ok]
          by_cases hRet : 0 < fields.original_retention.slot.val ∧ fields.original_retention.slot.val ≤ 4096
          · simp only [hRet, decide_true, ↓reduceIte]
            cases hCem : fields.current_envelope_matches <;> try (simp; done)
            cases hCrv : fields.current_request_valid <;> try (simp; done)
            by_cases h1 : fields.current_accepted_version < fields.original_accepted_version
            · simp [h1]
            · simp only [h1, ↓reduceIte]
              rcases expected_accepted_version_is_ok fields.current_expected with ⟨oc, hoc⟩
              rw [hoc, bind_tc_ok, option_u64_ne_spec, bind_tc_ok]
              by_cases hOc : oc = some fields.current_accepted_version
              · simp only [hOc, ne_eq, not_true_eq_false, decide_false, Bool.false_eq_true, ↓reduceIte, bind_tc_ok]
                cases hMatch : fields.current_matches_original
                · cases hOp : fields.current_op_kind <;> simp only [bind_tc_ok, ↓reduceIte]
                  · by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                    · cases fields.current_key_differs <;> simp [hGt]
                    · simp [hGt]
                  · rcases continued_request_fields_bool
                      (some target_inc) fields.current_unload_source_incarnation
                      fields.original_accepted_version fields.original_expected
                      fields.current_accepted_version fields.current_expected
                      fields.current_key_differs with ⟨b, hCr⟩
                    rw [hCr, bind_tc_ok]
                    cases b <;> simp [hHist]
                  · by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                    · cases fields.current_key_differs <;> simp [hGt]
                    · simp [hGt]
                  · cases fields.current_renew_incarnation with
                    | none => simp
                    | some ren_inc =>
                      by_cases hLe : fields.current_accepted_version ≤ fields.original_accepted_version
                      · simp [hLe]
                      · cases fields.current_key_differs
                        · simp [hLe]
                        · simp only [hLe, ↓reduceIte, inc_ne_spec, bind_tc_ok]
                          by_cases hNe : ren_inc ≠ target_inc <;> simp [hNe, hHist]
                  · by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                    · cases fields.current_key_differs <;> simp [hGt]
                    · simp [hGt]
                · simp [hHist]
              · simp [ne_eq, hOc]
          · simp [hRet]
        · simp [ne_eq, hOo]
  · constructor
    · -- Soundness when create_observation_matches_fields = ok true
      intro hOk
      unfold lifecycle.observation.create_observation_matches_fields at hOk
    cases hTgt : fields.original_target_incarnation with
    | none => simp [hTgt] at hOk
    | some target_inc =>
      simp only [hTgt] at hOk
      cases hReq : fields.request_matches; · simp [hReq] at hOk
      cases hOrv : fields.original_request_valid; · simp [hReq, hOrv] at hOk
      cases hDep : fields.original_deployment_matches; · simp [hReq, hOrv, hDep] at hOk
      simp only [hReq, hOrv, hDep, ↓reduceIte] at hOk
      by_cases hOav0 : fields.original_accepted_version = 0#u64
      · simp [hOav0] at hOk
      · simp only [hOav0, ↓reduceIte] at hOk
        rcases expected_accepted_version_is_ok fields.original_expected with ⟨oo, hoo⟩
        rw [hoo, bind_tc_ok, option_u64_ne_spec, bind_tc_ok] at hOk
        by_cases hOo : oo = some fields.original_accepted_version
        · simp only [hOo, ne_eq, not_true_eq_false, decide_false, Bool.false_eq_true, ↓reduceIte,
            retention_valid_for_4096_bool, bind_tc_ok] at hOk
          by_cases hRet : 0 < fields.original_retention.slot.val ∧ fields.original_retention.slot.val ≤ 4096
          · simp only [hRet, decide_true, ↓reduceIte] at hOk
            cases hCem : fields.current_envelope_matches; · simp [hCem] at hOk
            cases hCrv : fields.current_request_valid; · simp [hCem, hCrv] at hOk
            simp only [hCem, hCrv, ↓reduceIte] at hOk
            by_cases hLt : fields.current_accepted_version < fields.original_accepted_version
            · simp [hLt] at hOk
            · simp only [hLt, ↓reduceIte] at hOk
              rcases expected_accepted_version_is_ok fields.current_expected with ⟨oc, hoc⟩
              rw [hoc, bind_tc_ok, option_u64_ne_spec, bind_tc_ok] at hOk
              by_cases hOc : oc = some fields.current_accepted_version
              · simp only [hOc, ne_eq, not_true_eq_false, decide_false, Bool.false_eq_true, ↓reduceIte] at hOk
                subst hOo hOc
                have hVerLe : fields.original_accepted_version.val ≤ fields.current_accepted_version.val := by scalar_tac
                have hOavPos : 0 < fields.original_accepted_version.val := by
                  have hne : fields.original_accepted_version.val ≠ 0 := fun hz => hOav0 (UScalar.eq_of_val_eq hz)
                  omega
                refine ⟨rfl, rfl, rfl, hOavPos, hoo, hRet.1, hRet.2, rfl, rfl, hVerLe, hoc, target_inc, rfl, ?_, ?_, ?_⟩
                · -- Refused branch
                  intro reason hRead
                  subst hRead
                  simp only [bind_tc_ok, ↓reduceIte] at hOk
                  unfold lifecycle.observation.create_refusal_matches_fields at hOk
                  cases hHist : fields.historical_create_succeeded
                  · simp only [hHist, Bool.false_eq_true, ↓reduceIte] at hOk
                    by_cases hV1 : fields.original_accepted_version = 1#u64
                    · have hV1Val : fields.original_accepted_version.val = 1 := by rw [hV1]; rfl
                      simp only [hV1, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte] at hOk
                      rw [hV1] at hoo
                      rw [hoo, bind_tc_ok, option_u64_ne_spec, bind_tc_ok] at hOk
                      simp only [ne_eq, not_true_eq_false, decide_false, Bool.false_eq_true, ↓reduceIte] at hOk
                      cases hOe : fields.original_expected with
                      | Version _ => simp [hOe] at hOk
                      | Absent =>
                        simp only [hOe, bind_tc_ok, ↓reduceIte] at hOk
                        refine ⟨rfl, hV1Val, rfl, rfl, ?_⟩
                        cases hMatch : fields.current_matches_original
                        · right
                          simp only [hMatch, Bool.false_eq_true, ↓reduceIte] at hOk
                          cases hOp : fields.current_op_kind <;> try (simp [hOp] at hOk; done)
                          simp only [hOp, bind_tc_ok, ↓reduceIte] at hOk
                          by_cases hGt : fields.current_accepted_version > 1#u64
                          · simp only [hGt, ↓reduceIte] at hOk
                            rw [hoc, bind_tc_ok, option_u64_eq_spec, bind_tc_ok] at hOk
                            simp only [hOrv, and_self, decide_true, ↓reduceIte, ok.injEq] at hOk
                            exact ⟨rfl, by rw [hV1Val]; scalar_tac, hoc, hOk⟩
                          · simp [hGt] at hOk
                        · exact Or.inl rfl
                    · have hNe : (fields.original_accepted_version != 1#u64) = true := by simp [bne_iff_ne, hV1]
                      simp [hNe] at hOk
                  · simp [hHist] at hOk
                · -- Matching, non-Refused branch
                  intro hMatch hNotRef
                  cases readiness with
                  | Refused r => exact False.elim (hNotRef r rfl)
                  | NotCurrent => simp [hMatch] at hOk
                  | NotRunning | Expired | Pending =>
                    exact ⟨(fun h => nomatch h), (fun _ hf => nomatch hf)⟩
                  | Observed facts =>
                    refine ⟨(fun h => nomatch h), fun f hf => ?_⟩
                    cases hf
                    simp only [bind_tc_ok, Bool.false_eq_true, ↓reduceIte, hMatch] at hOk
                    cases hHist : fields.historical_create_succeeded
                    · simp [hHist] at hOk
                    · simp only [hHist, ↓reduceIte] at hOk
                      unfold lifecycle.observation.facts_match_create at hOk
                      simp only [↓reduceIte] at hOk
                      by_cases hD : facts.startup_deadline_ms = fields.original_startup_deadline_ms
                      · simp only [hD, ↓reduceIte] at hOk
                        by_cases hS1 : facts.started_at_ms ≤ fields.original_startup_deadline_ms
                        · simp only [hS1, ↓reduceIte, lift, bind_tc_ok, option_u64_eq_spec] at hOk
                          cases hAdd1 : U64.checked_add facts.started_at_ms fields.original_timeout_ms with
                          | none => simp [hAdd1] at hOk
                          | some end1 =>
                            simp only [hAdd1] at hOk
                            by_cases hEnd1 : end1 = facts.end_at_ms
                            · simp only [hEnd1, decide_true, ↓reduceIte] at hOk
                              cases hAdd2 : U64.checked_add facts.started_at_ms fields.original_max_lifetime_ms with
                              | none => simp [hAdd2] at hOk
                              | some max1 =>
                                simp only [hAdd2] at hOk
                                by_cases hMax1 : max1 = facts.max_end_at_ms
                                · simp only [hMax1, decide_true, ↓reduceIte] at hOk
                                  by_cases hS2 : facts.started_at_ms ≤ facts.observed_at_ms
                                  · by_cases hObs : facts.observed_at_ms < facts.end_at_ms
                                    · by_cases hMax : facts.end_at_ms ≤ facts.max_end_at_ms
                                      · rcases (u64_checked_add_some_iff facts.started_at_ms fields.original_timeout_ms end1).mp hAdd1 with ⟨hLe1, hEq1⟩
                                        rcases (u64_checked_add_some_iff facts.started_at_ms fields.original_max_lifetime_ms max1).mp hAdd2 with ⟨hLe2, hEq2⟩
                                        have hEndVal : facts.end_at_ms.val = facts.started_at_ms.val + fields.original_timeout_ms.val := by
                                          rw [← hEnd1]; exact hEq1
                                        have hMaxVal : facts.max_end_at_ms.val = facts.started_at_ms.val + fields.original_max_lifetime_ms.val := by
                                          rw [← hMax1]; exact hEq2
                                        exact ⟨rfl, hD, by rw [hD]; scalar_tac, hLe1, hEndVal, hLe2, hMaxVal,
                                          by scalar_tac, by scalar_tac, by scalar_tac⟩
                                      · simp [hS2, hObs, hMax] at hOk
                                    · simp [hS2, hObs] at hOk
                                  · simp [hS2] at hOk
                                · simp [hMax1] at hOk
                            · simp [hEnd1] at hOk
                        · simp [hS1] at hOk
                      · simp [hD] at hOk
                · -- Non-matching, non-Refused branch
                  intro hDiff hNotRef
                  cases readiness with
                  | Refused r => exact False.elim (hNotRef r rfl)
                  | NotCurrent =>
                    simp only [bind_tc_ok, Bool.false_eq_true, ↓reduceIte, hDiff] at hOk
                    cases hOp : fields.current_op_kind <;> simp only [hOp, bind_tc_ok, ↓reduceIte] at hOk
                    · by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                      · cases hKd : fields.current_key_differs
                        · simp [hGt, hKd] at hOk
                        · exact ⟨by scalar_tac, rfl, (fun h => nomatch h), (fun h => nomatch h), fun _ _ => rfl⟩
                      · simp [hGt] at hOk
                    · by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                      · cases hKd : fields.current_key_differs
                        · simp [hGt, hKd] at hOk
                        · exact ⟨by scalar_tac, rfl, (fun _ hNc => False.elim (hNc rfl)),
                            (fun h => nomatch h), (fun hU _ => False.elim (hU rfl))⟩
                      · simp [hGt] at hOk
                    · by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                      · cases hKd : fields.current_key_differs
                        · simp [hGt, hKd] at hOk
                        · exact ⟨by scalar_tac, rfl, (fun h => nomatch h), (fun h => nomatch h), fun _ _ => rfl⟩
                      · simp [hGt] at hOk
                    · cases hRen : fields.current_renew_incarnation with
                      | none => simp [hRen] at hOk
                      | some ren_inc =>
                        by_cases hLe : fields.current_accepted_version ≤ fields.original_accepted_version
                        · simp [hRen, hLe] at hOk
                        · cases hKd : fields.current_key_differs
                          · simp [hRen, hLe, hKd] at hOk
                          · simp [hRen, hLe, hKd, inc_ne_spec, bind_tc_ok] at hOk
                    · by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                      · cases hKd : fields.current_key_differs
                        · simp [hGt, hKd] at hOk
                        · exact ⟨by scalar_tac, rfl, (fun h => nomatch h), (fun h => nomatch h), fun _ _ => rfl⟩
                      · simp [hGt] at hOk
                  | NotRunning | Expired | Pending =>
                    simp only [bind_tc_ok, Bool.false_eq_true, ↓reduceIte, hDiff] at hOk
                    cases hOp : fields.current_op_kind <;> simp only [hOp, bind_tc_ok, ↓reduceIte] at hOk
                    · by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                      · cases hKd : fields.current_key_differs <;> simp [hGt, hKd] at hOk
                      · simp [hGt] at hOk
                    · rcases continued_request_fields_bool
                        (some target_inc) fields.current_unload_source_incarnation
                        fields.original_accepted_version fields.original_expected
                        fields.current_accepted_version fields.current_expected
                        fields.current_key_differs with ⟨b, hCr⟩
                      rw [hCr, bind_tc_ok] at hOk
                      cases b
                      · simp at hOk
                      · rcases continued_request_fields_true hCr with ⟨t, ht, hSrc, hGt, hKd, _, _⟩
                        cases ht
                        exact ⟨hGt, hKd, (fun _ _ => ⟨hSrc, fun _ hf => nomatch hf⟩),
                          (fun h => nomatch h), (fun hU _ => False.elim (hU rfl))⟩
                    · by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                      · cases hKd : fields.current_key_differs <;> simp [hGt, hKd] at hOk
                      · simp [hGt] at hOk
                    · cases hRen : fields.current_renew_incarnation with
                      | none => simp [hRen] at hOk
                      | some ren_inc =>
                        by_cases hLe : fields.current_accepted_version ≤ fields.original_accepted_version
                        · simp [hRen, hLe] at hOk
                        · cases hKd : fields.current_key_differs
                          · simp [hRen, hLe, hKd] at hOk
                          · simp only [hRen, hLe, hKd, ↓reduceIte, inc_ne_spec, bind_tc_ok] at hOk
                            by_cases hNe : ren_inc ≠ target_inc
                            · simp [hNe] at hOk
                            · have hEq : ren_inc = target_inc := Classical.not_not.mp hNe
                              subst hEq
                              exact ⟨by scalar_tac, rfl, (fun h => nomatch h),
                                (fun _ => ⟨rfl, rfl, (fun h => nomatch h), (fun _ hf => nomatch hf)⟩),
                                (fun _ hR => False.elim (hR rfl))⟩
                    · by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                      · cases hKd : fields.current_key_differs <;> simp [hGt, hKd] at hOk
                      · simp [hGt] at hOk
                  | Observed facts =>
                    simp only [bind_tc_ok, Bool.false_eq_true, ↓reduceIte, hDiff] at hOk
                    cases hOp : fields.current_op_kind <;> simp only [hOp, bind_tc_ok, ↓reduceIte] at hOk
                    · by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                      · cases hKd : fields.current_key_differs <;> simp [hGt, hKd] at hOk
                      · simp [hGt] at hOk
                    · rcases continued_request_fields_bool
                        (some target_inc) fields.current_unload_source_incarnation
                        fields.original_accepted_version fields.original_expected
                        fields.current_accepted_version fields.current_expected
                        fields.current_key_differs with ⟨b, hCr⟩
                      rw [hCr, bind_tc_ok] at hOk
                      cases b
                      · simp at hOk
                      · rcases continued_request_fields_true hCr with ⟨t, ht, hSrc, hGt, hKd, _, _⟩
                        cases ht
                        cases hHist : fields.historical_create_succeeded
                        · simp [hHist] at hOk
                        · simp only [hHist, ↓reduceIte] at hOk
                          rcases continued_facts_bool facts with ⟨cf, hCf⟩
                          have hCfIff := continued_facts_iff facts
                          rw [hCf, bind_tc_ok] at hOk
                          cases cf
                          · simp at hOk
                          · simp only [↓reduceIte] at hOk
                            by_cases hD : facts.startup_deadline_ms = fields.original_startup_deadline_ms
                            · simp only [hD, ↓reduceIte, lift, bind_tc_ok, option_u64_eq_spec] at hOk
                              cases hAdd : U64.checked_add facts.started_at_ms fields.original_max_lifetime_ms with
                              | none => simp [hAdd] at hOk
                              | some max1 =>
                                simp only [hAdd, lift, bind_tc_ok, option_u64_eq_spec, ok.injEq,
                                  decide_eq_true_eq, Option.some.injEq] at hOk
                                rcases (u64_checked_add_some_iff facts.started_at_ms fields.original_max_lifetime_ms max1).mp hAdd with ⟨hLeMax, hEqMax⟩
                                rcases hCfIff.mp hCf with ⟨h1, h2, h3, h4⟩
                                have hMaxVal : facts.max_end_at_ms.val = facts.started_at_ms.val + fields.original_max_lifetime_ms.val := by
                                  simp at hOk; rw [← hOk]; exact hEqMax
                                refine ⟨hGt, hKd, ?_, (fun h => nomatch h), (fun hU _ => False.elim (hU rfl))⟩
                                intro _ _
                                refine ⟨hSrc, fun f hf => ?_⟩
                                cases hf
                                exact ⟨rfl, hD, h1, hLeMax, hMaxVal, h2, h3, h4⟩
                            · simp [hD] at hOk
                    · by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                      · cases hKd : fields.current_key_differs <;> simp [hGt, hKd] at hOk
                      · simp [hGt] at hOk
                    · cases hRen : fields.current_renew_incarnation with
                      | none => simp [hRen] at hOk
                      | some ren_inc =>
                        by_cases hLe : fields.current_accepted_version ≤ fields.original_accepted_version
                        · simp [hRen, hLe] at hOk
                        · cases hKd : fields.current_key_differs
                          · simp [hRen, hLe, hKd] at hOk
                          · simp only [hRen, hLe, hKd, ↓reduceIte, inc_ne_spec, bind_tc_ok] at hOk
                            by_cases hNe : ren_inc ≠ target_inc
                            · simp [hNe] at hOk
                            · have hEq : ren_inc = target_inc := Classical.not_not.mp hNe
                              subst hEq
                              refine ⟨by scalar_tac, rfl, (fun h => nomatch h), ?_, (fun _ hR => False.elim (hR rfl))⟩
                              intro _
                              refine ⟨rfl, rfl, (fun h => nomatch h), fun f hf => ?_⟩
                              cases hf
                              cases hHist : fields.historical_create_succeeded
                              · simp [hHist] at hOk
                              · simp only [hHist, ↓reduceIte] at hOk
                                unfold lifecycle.observation.facts_match_renewed at hOk
                                by_cases hNeg : fields.current_renew_end_at_ms < 0#i64
                                · simp [hNeg] at hOk
                                · have hGe : 0 ≤ fields.current_renew_end_at_ms.val := by scalar_tac
                                  simp only [hNeg, ↓reduceIte, lift, bind_tc_ok, inc_eq_spec, decide_true] at hOk
                                  by_cases hD : facts.startup_deadline_ms = fields.original_startup_deadline_ms
                                  · simp only [hD, ↓reduceIte] at hOk
                                    by_cases hS1 : facts.started_at_ms ≤ fields.original_startup_deadline_ms
                                    · simp only [hS1, ↓reduceIte, option_u64_eq_spec, bind_tc_ok] at hOk
                                      cases hAdd : U64.checked_add facts.started_at_ms fields.original_max_lifetime_ms with
                                      | none => simp [hAdd] at hOk
                                      | some max1 =>
                                        simp only [hAdd] at hOk
                                        by_cases hMaxEq : max1 = facts.max_end_at_ms
                                        · simp only [hMaxEq, decide_true, ↓reduceIte] at hOk
                                          by_cases hS2 : facts.started_at_ms ≤ facts.observed_at_ms
                                          · by_cases hObs : facts.observed_at_ms < facts.end_at_ms
                                            · by_cases hMax : facts.end_at_ms ≤ facts.max_end_at_ms
                                              · simp only [hS2, hObs, hMax, ↓reduceIte] at hOk
                                                rcases (u64_checked_add_some_iff facts.started_at_ms fields.original_max_lifetime_ms max1).mp hAdd with ⟨hLeMax, hEqMax⟩
                                                have hMaxVal : facts.max_end_at_ms.val = facts.started_at_ms.val + fields.original_max_lifetime_ms.val := by
                                                  rw [← hMaxEq]; exact hEqMax
                                                have hCast := hcast_i64_to_u64_val fields.current_renew_end_at_ms hGe
                                                refine ⟨rfl, hGe, hD, by rw [hD]; scalar_tac, hLeMax, hMaxVal,
                                                  by scalar_tac, by scalar_tac, by scalar_tac, ?_⟩
                                                cases hExt : fields.current_renew_extend_only
                                                · simp [hExt, bind_tc_ok] at hOk ⊢
                                                  have hv := congrArg UScalar.val hOk
                                                  omega
                                                · simp [hExt, bind_tc_ok] at hOk ⊢
                                                  have : (IScalar.hcast .U64 fields.current_renew_end_at_ms).val ≤ facts.end_at_ms.val := by scalar_tac
                                                  omega
                                              · simp [hS2, hObs, hMax] at hOk
                                            · simp [hS2, hObs] at hOk
                                          · simp [hS2] at hOk
                                        · simp [hMaxEq] at hOk
                                    · simp [hS1] at hOk
                                  · simp [hD] at hOk
                    · by_cases hGt : fields.current_accepted_version > fields.original_accepted_version
                      · cases hKd : fields.current_key_differs <;> simp [hGt, hKd] at hOk
                      · simp [hGt] at hOk
              · simp [ne_eq, hOc] at hOk
          · simp [hRet] at hOk
        · simp [ne_eq, hOo] at hOk
    · -- Completeness (←)
      rintro ⟨hReq, hOrv, hDep, hOavPos, hOo, hRet1, hRet2, hCem, hCrv, hVerLe, hOc,
        target_inc, hTgt, hRef, hSame, hDiff⟩
      have hOavNe0 : fields.original_accepted_version ≠ 0#u64 := by
        intro h0
        have : fields.original_accepted_version.val = 0 := congrArg UScalar.val h0
        omega
      have hRetBool : 0 < fields.original_retention.slot.val ∧ fields.original_retention.slot.val ≤ 4096 :=
        ⟨hRet1, hRet2⟩
      have hNotLt : ¬(fields.current_accepted_version < fields.original_accepted_version) := by
        scalar_tac
      unfold lifecycle.observation.create_observation_matches_fields
      simp only [hTgt, hReq, hOrv, hDep, hOavNe0, hOo, hCem, hCrv, hNotLt, hOc,
        option_u64_ne_spec, retention_valid_for_4096_bool, hRetBool, decide_true,
        ne_eq, not_true_eq_false, decide_false, Bool.false_eq_true, ↓reduceIte, bind_tc_ok]
      cases readiness with
      | Refused reason =>
        rcases hRef reason rfl with ⟨hHist, hV1, hOe, _, hCur⟩
        have hV1' : fields.original_accepted_version = 1#u64 := UScalar.eq_of_val_eq hV1
        rw [hOe] at hOo
        unfold lifecycle.observation.create_refusal_matches_fields
        simp only [hHist, Bool.false_eq_true, ↓reduceIte, hV1', bne_self_eq_false, hOe, hOo,
          option_u64_ne_spec, ne_eq, not_true_eq_false, decide_false, bind_tc_ok]
        rcases hCur with hM | ⟨hDestroy, hVerGt, hCexp, hKd⟩
        · simp [hM]
        · have hGt : fields.current_accepted_version > 1#u64 := by scalar_tac
          cases fields.current_matches_original
          · simp [hDestroy, hGt, hCexp, hKd, option_u64_ne_spec, option_u64_eq_spec, bind_tc_ok]
          · simp
      | NotCurrent | NotRunning | Expired | Pending | Observed _ =>
        have hNotRef : ∀ r, readiness ≠ lifecycle.observation.CurrentCreateReadiness.Refused r := by
          intro r hr; cases hr
        cases hMatch : fields.current_matches_original
        · rcases hDiff rfl hNotRef with ⟨hGtVal, hKd, hUnl, hRen, hOther⟩
          have hGt : fields.current_accepted_version > fields.original_accepted_version := by scalar_tac
          have hNotLe : ¬(fields.current_accepted_version ≤ fields.original_accepted_version) := by
            scalar_tac
          cases hOp : fields.current_op_kind
          · have hNc := hOther (by intro h; cases h) (by intro h; cases h)
            cases readiness <;> simp at hNc
            simp [hGt, hKd]
          · cases readiness with
            | NotCurrent => simp [hGt, hKd]
            | NotRunning | Expired | Pending =>
              rcases hUnl rfl (by intro h; cases h) with ⟨hSrc, _⟩
              have hCr := continued_request_fields_of_eq (t := target_inc) hGt hOo hOc
              simp [hSrc, hKd, hCr, bind_tc_ok]
            | Observed facts =>
              rcases hUnl rfl (by intro h; cases h) with ⟨hSrc, hObs⟩
              rcases hObs facts rfl with ⟨hHist, hD, hS1, hLeMax, hMaxVal, hS2, hObsLt, hMaxLe⟩
              have hCr := continued_request_fields_of_eq (t := target_inc) hGt hOo hOc
              have hCf := (continued_facts_iff facts).mpr ⟨hS1, hS2, hObsLt, hMaxLe⟩
              cases hAdd : U64.checked_add facts.started_at_ms fields.original_max_lifetime_ms with
              | none =>
                have hOv := (u64_checked_add_none_iff facts.started_at_ms fields.original_max_lifetime_ms).mp hAdd
                omega
              | some max1 =>
                have hMax1Val := (u64_checked_add_some_val hAdd).2
                have hMax1Eq : max1 = facts.max_end_at_ms := UScalar.eq_of_val_eq (by omega)
                simp [hSrc, hKd, hCr, hHist, hCf, hD, hAdd, hMax1Eq, option_u64_eq_spec,
                  lift, bind_tc_ok]
            | Refused r => exact False.elim (hNotRef r rfl)
          · have hNc := hOther (by intro h; cases h) (by intro h; cases h)
            cases readiness <;> simp at hNc
            simp [hGt, hKd]
          · rcases hRen rfl with ⟨hInc, _, hNotNc, hObs⟩
            simp only [hInc, hNotLe, hKd, inc_ne_spec, ne_eq, not_true_eq_false, decide_false,
              Bool.false_eq_true, ↓reduceIte, bind_tc_ok]
            cases readiness with
            | NotCurrent => exact False.elim (hNotNc rfl)
            | NotRunning | Expired | Pending => simp
            | Refused r => exact False.elim (hNotRef r rfl)
            | Observed facts =>
              rcases hObs facts rfl with ⟨hHist, hGe, hD, hS1, hLeMax, hMaxVal, hS2, hObsLt, hMaxLe, hEnd⟩
              unfold lifecycle.observation.facts_match_renewed
              have hNotNeg : ¬(fields.current_renew_end_at_ms < 0#i64) := by scalar_tac
              have hCast := hcast_i64_to_u64_val fields.current_renew_end_at_ms hGe
              have hS1' : facts.started_at_ms ≤ fields.original_startup_deadline_ms := by
                rw [← hD]; scalar_tac
              have hS2' : facts.started_at_ms ≤ facts.observed_at_ms := by scalar_tac
              have hObs' : facts.observed_at_ms < facts.end_at_ms := by scalar_tac
              have hMax' : facts.end_at_ms ≤ facts.max_end_at_ms := by scalar_tac
              cases hAdd : U64.checked_add facts.started_at_ms fields.original_max_lifetime_ms with
              | none =>
                have hOv := (u64_checked_add_none_iff facts.started_at_ms fields.original_max_lifetime_ms).mp hAdd
                omega
              | some max1 =>
                have hMax1Val := (u64_checked_add_some_val hAdd).2
                have hMax1Eq : max1 = facts.max_end_at_ms := UScalar.eq_of_val_eq (by omega)
                cases hExt : fields.current_renew_extend_only
                · simp only [hExt] at hEnd
                  have hEqEnd : facts.end_at_ms = IScalar.hcast .U64 fields.current_renew_end_at_ms :=
                    UScalar.eq_of_val_eq (by omega)
                  simp [hHist, hNotNeg, hD, hS1', hAdd, hMax1Eq, hS2', hObs', hMax', hExt,
                    hEqEnd, inc_eq_spec, option_u64_eq_spec, lift, bind_tc_ok]
                · simp only [hExt] at hEnd
                  have hLeEnd : facts.end_at_ms ≥ IScalar.hcast .U64 fields.current_renew_end_at_ms := by
                    scalar_tac
                  simp [hHist, hNotNeg, hD, hS1', hAdd, hMax1Eq, hS2', hObs', hMax', hExt,
                    hLeEnd, inc_eq_spec, option_u64_eq_spec, lift, bind_tc_ok]
          · have hNc := hOther (by intro h; cases h) (by intro h; cases h)
            cases readiness <;> simp at hNc
            simp [hGt, hKd]
        · rcases hSame rfl hNotRef with ⟨hNotNc, hObs⟩
          cases readiness with
          | NotCurrent => exact False.elim (hNotNc rfl)
          | NotRunning | Expired | Pending => simp
          | Refused r => exact False.elim (hNotRef r rfl)
          | Observed facts =>
            rcases hObs facts rfl with ⟨hHist, hD, hS1, hLe1, hEndVal, hLe2, hMaxVal, hS2, hObsLt, hMaxLe⟩
            unfold lifecycle.observation.facts_match_create
            have hS1' : facts.started_at_ms ≤ fields.original_startup_deadline_ms := by
              rw [← hD]; scalar_tac
            have hS2' : facts.started_at_ms ≤ facts.observed_at_ms := by scalar_tac
            have hObs' : facts.observed_at_ms < facts.end_at_ms := by scalar_tac
            have hMax' : facts.end_at_ms ≤ facts.max_end_at_ms := by scalar_tac
            cases hAdd1 : U64.checked_add facts.started_at_ms fields.original_timeout_ms with
            | none =>
              have hOv := (u64_checked_add_none_iff facts.started_at_ms fields.original_timeout_ms).mp hAdd1
              omega
            | some end1 =>
              have hEnd1Val := (u64_checked_add_some_val hAdd1).2
              have hEnd1Eq : end1 = facts.end_at_ms := UScalar.eq_of_val_eq (by omega)
              cases hAdd2 : U64.checked_add facts.started_at_ms fields.original_max_lifetime_ms with
              | none =>
                have hOv := (u64_checked_add_none_iff facts.started_at_ms fields.original_max_lifetime_ms).mp hAdd2
                omega
              | some max1 =>
                have hMax1Val := (u64_checked_add_some_val hAdd2).2
                have hMax1Eq : max1 = facts.max_end_at_ms := UScalar.eq_of_val_eq (by omega)
                simp [hHist, hD, hS1', hAdd1, hEnd1Eq, hAdd2, hMax1Eq, hS2', hObs', hMax',
                  option_u64_eq_spec, lift, bind_tc_ok]

/-! ## Theorem 14: `check_snapshot_file_entry` -/

private lemma check_tail_cases (path_matches : Bool) (length running_total : Std.U64) :
    (∀ (next_total : Std.U64),
      (if path_matches then
         if length = 0#u64 then
           ok (core.result.Result.Err lifecycle.manifest.ManifestError.InvalidLength)
         else do
           let o ← lift (U64.checked_add running_total length)
           core.option.Option.ok_or o lifecycle.manifest.ManifestError.LengthOverflow
       else
         ok (core.result.Result.Err lifecycle.manifest.ManifestError.InvalidPath)) =
        ok (core.result.Result.Ok next_total) ↔
      (path_matches = true ∧
       0 < length.val ∧
       running_total.val + length.val ≤ Std.U64.max ∧
       next_total.val = running_total.val + length.val)) ∧
    ((if path_matches then
        if length = 0#u64 then
          ok (core.result.Result.Err lifecycle.manifest.ManifestError.InvalidLength)
        else do
          let o ← lift (U64.checked_add running_total length)
          core.option.Option.ok_or o lifecycle.manifest.ManifestError.LengthOverflow
      else
        ok (core.result.Result.Err lifecycle.manifest.ManifestError.InvalidPath)) ≠
      ok (core.result.Result.Err lifecycle.manifest.ManifestError.FileSetMismatch)) ∧
    ((if path_matches then
        if length = 0#u64 then
          ok (core.result.Result.Err lifecycle.manifest.ManifestError.InvalidLength)
        else do
          let o ← lift (U64.checked_add running_total length)
          core.option.Option.ok_or o lifecycle.manifest.ManifestError.LengthOverflow
      else
        ok (core.result.Result.Err lifecycle.manifest.ManifestError.InvalidPath)) =
      ok (core.result.Result.Err lifecycle.manifest.ManifestError.InvalidPath) ↔
      path_matches = false) ∧
    ((if path_matches then
        if length = 0#u64 then
          ok (core.result.Result.Err lifecycle.manifest.ManifestError.InvalidLength)
        else do
          let o ← lift (U64.checked_add running_total length)
          core.option.Option.ok_or o lifecycle.manifest.ManifestError.LengthOverflow
      else
        ok (core.result.Result.Err lifecycle.manifest.ManifestError.InvalidPath)) =
      ok (core.result.Result.Err lifecycle.manifest.ManifestError.InvalidLength) ↔
      (path_matches = true ∧ length.val = 0)) ∧
    ((if path_matches then
        if length = 0#u64 then
          ok (core.result.Result.Err lifecycle.manifest.ManifestError.InvalidLength)
        else do
          let o ← lift (U64.checked_add running_total length)
          core.option.Option.ok_or o lifecycle.manifest.ManifestError.LengthOverflow
      else
        ok (core.result.Result.Err lifecycle.manifest.ManifestError.InvalidPath)) =
      ok (core.result.Result.Err lifecycle.manifest.ManifestError.LengthOverflow) ↔
      (path_matches = true ∧ 0 < length.val ∧ running_total.val + length.val > Std.U64.max)) := by
  cases path_matches
  · simp
  · simp only [↓reduceIte, true_and, Bool.true_eq_false, iff_false]
    by_cases h0 : length = 0#u64
    · have hz : length.val = 0 := by rw [h0]; rfl
      simp [h0, hz]
    · have hPos : 0 < length.val := by
        have hne : length.val ≠ 0 := fun hz => h0 (UScalar.eq_of_val_eq hz)
        omega
      have hNot0 : length.val ≠ 0 := by omega
      simp only [h0, hPos, hNot0, ↓reduceIte, true_and, lift, bind_tc_ok, core.option.Option.ok_or,
        iff_false]
      cases hAdd : U64.checked_add running_total length with
      | none =>
        have hGt := (u64_checked_add_none_iff running_total length).mp hAdd
        refine ⟨?_, ?_, ?_, ?_, ?_⟩
        · intro next_total; simp [hGt]
        · simp
        · simp
        · simp
        · simp [hGt]
      | some s =>
        rcases (u64_checked_add_some_iff running_total length s).mp hAdd with ⟨hLe, hVal⟩
        have hNotGt : ¬(running_total.val + length.val > Std.U64.max) := by omega
        refine ⟨?_, ?_, ?_, ?_, ?_⟩
        · intro next_total
          simp only [ok.injEq, core.result.Result.Ok.injEq]
          constructor
          · intro hEq; subst hEq; exact ⟨hLe, hVal⟩
          · intro ⟨_, hNt⟩; apply UScalar.eq_of_val_eq; omega
        · simp
        · simp
        · simp
        · simp [hNotGt]

@[qedup.proof of := ManifestFileAndDriveBoundsSpec]
theorem manifest_file_and_drive_bounds_spec_ok : ManifestFileAndDriveBoundsSpec := by
  intro shape index expected_drive_matches path_matches length running_total
  have hTail := check_tail_cases path_matches length running_total
  unfold lifecycle.manifest.check_snapshot_file_entry
  cases shape with
  | State =>
    by_cases h0 : index = 0#usize
    · have h0v : index.val = 0 := by rw [h0]; rfl
      simp only [h0, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, h0v, ne_eq,
        not_true_eq_false, true_and, false_and, reduceCtorEq, false_or, true_or]
      exact ⟨hTail.1, ⟨fun h => False.elim (hTail.2.1 h), by simp⟩,
        hTail.2.2.1, hTail.2.2.2.1, hTail.2.2.2.2⟩
    · have hNe : (index != 0#usize) = true := by simp [bne_iff_ne, h0]
      have h0v : index.val ≠ 0 := fun hv => h0 (UScalar.eq_of_val_eq hv)
      simp [hNe, h0v]
  | Memory =>
    by_cases h1 : index = 1#usize
    · have h1v : index.val = 1 := by rw [h1]; rfl
      simp only [h1, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, h1v, ne_eq,
        not_true_eq_false, true_and, false_and, reduceCtorEq, false_or, true_or]
      exact ⟨hTail.1, ⟨fun h => False.elim (hTail.2.1 h), by simp⟩,
        hTail.2.2.1, hTail.2.2.2.1, hTail.2.2.2.2⟩
    · have hNe : (index != 1#usize) = true := by simp [bne_iff_ne, h1]
      have h1v : index.val ≠ 1 := fun hv => h1 (UScalar.eq_of_val_eq hv)
      simp [hNe, h1v]
  | Disk =>
    by_cases hLt2 : index < 2#usize
    · have hNotGe2 : ¬(2 ≤ index.val) := by scalar_tac
      have hLt2v : index.val < 2 := by scalar_tac
      simp [hLt2, hNotGe2, hLt2v]
    · simp only [hLt2, ↓reduceIte]
      have hGe2 : 2 ≤ index.val := by scalar_tac
      have hGe2' : (2#usize : Std.Usize).val ≤ index.val := by scalar_tac
      have hSubSpec := UScalar.sub_bv_spec (x := index) (y := (2#usize : Std.Usize)) hGe2'
      cases hSub : (index - 2#usize : Result Std.Usize) using Result.cases with
      | vis i k => rw [hSub] at hSubSpec; simp at hSubSpec
      | div => rw [hSub] at hSubSpec; simp at hSubSpec
      | ret d =>
        rw [hSub] at hSubSpec
        simp at hSubSpec
        have hdVal : d.val = index.val - 2 := by scalar_tac
        rw [bind_tc_ok]
        by_cases hGe16 : d ≥ lifecycle.manifest.MAX_WRITABLE_DRIVES
        · have hGe18 : 18 ≤ index.val := by
            have : d.val ≥ 16 := by simp [lifecycle.manifest.MAX_WRITABLE_DRIVES] at hGe16; scalar_tac
            omega
          have hNotLt18 : ¬(index.val < 18) := by omega
          simp [hGe16, hGe18, hNotLt18]
        · have hLt18 : index.val < 18 := by
            have : d.val < 16 := by simp [lifecycle.manifest.MAX_WRITABLE_DRIVES] at hGe16; scalar_tac
            omega
          have hNotGe18 : ¬(18 ≤ index.val) := by omega
          have hNotLt2 : ¬(index.val < 2) := by omega
          simp only [hGe16, ↓reduceIte]
          cases expected_drive_matches
          · simp [hNotLt2, hNotGe18]
          · simp only [↓reduceIte, reduceCtorEq, false_and, false_or, hGe2, hLt18,
              hNotLt2, hNotGe18, true_and, and_true, Bool.true_eq_false, or_self]
            exact ⟨hTail.1, ⟨fun h => False.elim (hTail.2.1 h), by simp⟩,
              hTail.2.2.1, hTail.2.2.2.1, hTail.2.2.2.2⟩

/-! ## Theorem 15: `validate_public_promote_request` -/

@[qedup.proof of := ValidatePublicPromoteRequestExhaustive]
theorem validate_public_promote_request_exhaustive_ok :
    ValidatePublicPromoteRequestExhaustive := by
  intro winner_branch_id winner_snapshot_id expected_accepted_version
    diff_bytes max_diff_bytes expected_version_matches
  unfold lifecycle.promote.validate_public_promote_request
  by_cases hw1 : winner_branch_id = 0#u64
  · have hv1 : winner_branch_id.val = 0 := by rw [hw1]; rfl
    simp [hw1, hv1]
  · have hv1 : winner_branch_id.val ≠ 0 := fun h => hw1 (UScalar.eq_of_val_eq h)
    by_cases hw2 : winner_snapshot_id = 0#u64
    · have hv2 : winner_snapshot_id.val = 0 := by rw [hw2]; rfl
      simp [hw1, hw2, hv1, hv2]
    · have hv2 : winner_snapshot_id.val ≠ 0 := fun h => hw2 (UScalar.eq_of_val_eq h)
      by_cases hv : expected_accepted_version = 0#u64
      · have hvv : expected_accepted_version.val = 0 := by rw [hv]; rfl
        simp [hw1, hw2, hv, hv1, hv2, hvv]
      · have hvv : expected_accepted_version.val ≠ 0 := fun h => hv (UScalar.eq_of_val_eq h)
        by_cases hd : diff_bytes > max_diff_bytes
        · have hdv : diff_bytes.val > max_diff_bytes.val := by scalar_tac
          have hnd : ¬(diff_bytes.val ≤ max_diff_bytes.val) := by omega
          simp [hw1, hw2, hv, hd, hv1, hv2, hvv, hdv, hnd]
        · have hdv : diff_bytes.val ≤ max_diff_bytes.val := by scalar_tac
          have hnd : ¬(diff_bytes.val > max_diff_bytes.val) := by omega
          cases expected_version_matches <;>
            simp [hw1, hw2, hv, hd, hv1, hv2, hvv, hdv, hnd]

/-! ## Theorem 16: `decide_promote_diff_entry` (exhaustive) -/

@[qedup.proof of := PromoteDiffEntryExhaustive]
theorem promote_diff_entry_exhaustive_ok : PromoteDiffEntryExhaustive := by
  intro is_absolute has_parent_dir is_symlink is_hardlink is_special_device
    entry_bytes cumulative_bytes max_total_bytes entry_count max_entries
  unfold lifecycle.promote_diff.decide_promote_diff_entry
  cases is_absolute <;> try (simp; done)
  cases has_parent_dir <;> try (simp; done)
  cases is_symlink <;> try (simp; done)
  cases is_hardlink <;> try (simp; done)
  cases is_special_device <;> try (simp; done)
  simp only [Bool.false_eq_true, ↓reduceIte, or_self, false_and, true_and, lift, bind_tc_ok,
    ok.injEq, reduceCtorEq, false_iff, true_iff]
  cases hBytes : U64.checked_add cumulative_bytes entry_bytes with
  | none =>
    have hOv := (u64_checked_add_none_iff cumulative_bytes entry_bytes).mp hBytes
    refine ⟨?_, ?_, ?_, ?_, ?_⟩ <;> simp [hOv] <;> omega
  | some next_bytes =>
    rcases (u64_checked_add_some_iff cumulative_bytes entry_bytes next_bytes).mp hBytes with
      ⟨hBLe, hBVal⟩
    have hNotBOv : ¬(cumulative_bytes.val + entry_bytes.val > Std.U64.max) := by omega
    cases hCnt : U64.checked_add entry_count 1#u64 with
    | none =>
      have hCOv := (u64_checked_add_none_iff entry_count 1#u64).mp hCnt
      have hCOv' : entry_count.val + 1 > Std.U64.max := by scalar_tac
      refine ⟨?_, ?_, ?_, ?_, ?_⟩ <;> simp [hCOv'] <;> omega
    | some next_entries =>
      rcases (u64_checked_add_some_iff entry_count 1#u64 next_entries).mp hCnt with
        ⟨hCLe, hCVal⟩
      have hCLe' : entry_count.val + 1 ≤ Std.U64.max := by scalar_tac
      have hCVal' : next_entries.val = entry_count.val + 1 := by scalar_tac
      have hNotCOv : ¬(entry_count.val + 1 > Std.U64.max) := by omega
      by_cases hCapB : next_bytes > max_total_bytes
      · have hCapBV : cumulative_bytes.val + entry_bytes.val > max_total_bytes.val := by
          scalar_tac
        have hNotCapB : ¬(cumulative_bytes.val + entry_bytes.val ≤ max_total_bytes.val) := by omega
        simp [hCapB, hCapBV, hNotCapB]
      · have hCapBV : cumulative_bytes.val + entry_bytes.val ≤ max_total_bytes.val := by
          scalar_tac
        have hNotCapB : ¬(cumulative_bytes.val + entry_bytes.val > max_total_bytes.val) := by omega
        by_cases hCapC : next_entries > max_entries
        · have hCapCV : entry_count.val + 1 > max_entries.val := by scalar_tac
          have hNotCapC : ¬(entry_count.val + 1 ≤ max_entries.val) := by omega
          simp [hCapB, hCapC, hCapCV, hNotCapC]
        · have hCapCV : entry_count.val + 1 ≤ max_entries.val := by scalar_tac
          have hNotCapC : ¬(entry_count.val + 1 > max_entries.val) := by omega
          simp [hCapB, hCapC, hBLe, hCLe', hCapBV, hCapCV, hNotBOv, hNotCOv, hNotCapB, hNotCapC]

/-! ## Theorem 17: `decide_promote_diff_entry` (forbids symlink/escape) -/

@[qedup.proof of := PromoteDiffForbidsSymlinkEscape]
theorem promote_diff_forbids_symlink_escape_ok : PromoteDiffForbidsSymlinkEscape := by
  intro is_absolute has_parent_dir is_symlink is_hardlink is_special_device
    entry_bytes cumulative_bytes max_total_bytes entry_count max_entries hFlag hApply
  have hEx := (promote_diff_entry_exhaustive_ok
    is_absolute has_parent_dir is_symlink is_hardlink is_special_device
    entry_bytes cumulative_bytes max_total_bytes entry_count max_entries).2.2.2.2
  rcases hEx.mp hApply with ⟨hAbs, hPar, hSym, hHard, hSpec, _⟩
  rcases hFlag with h | h | h | h | h <;> simp_all

/-! ## Theorem 18: `decide_promote_diff_entry` (quota monotonicity) -/

@[qedup.proof of := PromoteDiffQuotaMonotone]
theorem promote_diff_quota_monotone_ok : PromoteDiffQuotaMonotone := by
  intro is_absolute has_parent_dir is_symlink is_hardlink is_special_device
    entry_bytes cumulative_bytes max_total_bytes entry_count max_entries hApply
  have hEx := (promote_diff_entry_exhaustive_ok
    is_absolute has_parent_dir is_symlink is_hardlink is_special_device
    entry_bytes cumulative_bytes max_total_bytes entry_count max_entries).2.2.2.2
  rcases hEx.mp hApply with ⟨_, _, _, _, _, hBOv, hCOv, hBCap, hCCap⟩
  exact ⟨hBOv, hBCap, hCOv, hCCap, Nat.le_add_right _ _, Nat.lt_succ_self _⟩

end Proofs.Units.Protocol.Lifecycle
