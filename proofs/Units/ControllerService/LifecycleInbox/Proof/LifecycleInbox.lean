import Qedup
import Aeneas
import Proofs.Units.ControllerService.LifecycleInbox.Contract

namespace Proofs.Units.ControllerService.LifecycleInbox

open scoped Classical
open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.sandbox_controller_core.ids
open Extracted.SandproofControllerService.sandbox_controller_core.maintenance.retirement
open Extracted.SandproofControllerService.sandproof_protocol.lifecycle.request
open Extracted.SandproofControllerService.controller.internal_inbox.model
open Extracted.SandproofControllerService.controller.admission
open Extracted.SandproofControllerService.capture.work
open Extracted.SandproofControllerService.controller.lifecycle_inbox.model
open Extracted.SandproofControllerService.controller.lifecycle_inbox.codec
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.codec
open Extracted.SandproofControllerService.controller.lifecycle_inbox.native_retirement
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.full
open Extracted.SandproofControllerService.controller.lifecycle_inbox.readiness.snapshot
open Extracted.SandproofControllerService.controller.lifecycle_inbox.access
open Extracted.SandproofControllerService.controller.lifecycle_inbox.audit
open Extracted.SandproofControllerService.controller.lifecycle_inbox.pending
open Extracted.SandproofControllerService.application.coordinator.internal_health

/-! ## Shared Arithmetic, Cast & Equality Helpers -/

private lemma u64_mul_ok {x y : Std.U64} (h : x.val * y.val ≤ Std.U64.max) :
    ∃ z : Std.U64, x * y = ok z ∧ z.val = x.val * y.val := by
  have hs := U64.mul_spec h
  cases hm : (x * y : Result Std.U64) using Result.cases with
  | ret z => rw [hm] at hs; simp only [WP.spec_ok] at hs; exact ⟨z, rfl, hs⟩
  | vis _ _ => rw [hm] at hs; simp at hs
  | div => rw [hm] at hs; simp at hs

private lemma u64_add_ok {x y : Std.U64} (h : x.val + y.val ≤ Std.U64.max) :
    ∃ z : Std.U64, x + y = ok z ∧ z.val = x.val + y.val := by
  have hs := U64.add_spec h
  cases ha : (x + y : Result Std.U64) using Result.cases with
  | ret z => rw [ha] at hs; simp only [WP.spec_ok] at hs; exact ⟨z, rfl, hs⟩
  | vis _ _ => rw [ha] at hs; simp at hs
  | div => rw [ha] at hs; simp at hs

private lemma hcast_i64_to_u64_val (x : Std.I64) (hx : 0 ≤ x.val) :
    ((IScalar.hcast .U64 x).val : Int) = x.val := by
  have h := IScalar.hcast_inBounds_spec .U64 x ⟨hx, by scalar_tac⟩
  simp only [lift, WP.spec_ok] at h
  exact h

private lemma hcast_u64_to_i64_val (x : Std.U64) (hx : x.val ≤ 9223372036854775807) :
    (UScalar.hcast .I64 x).val = (x.val : Int) := by
  have h := UScalar.hcast_inBounds_spec .I64 x (by scalar_tac)
  simp only [lift, WP.spec_ok] at h
  exact h

private lemma option_opid_eq_spec (a b : Option OperationId) :
    core.option.Option.Insts.CoreCmpPartialEqOption.eq
      sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId a b =
      ok (decide (a = b)) := by
  cases a <;> cases b <;>
    simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq,
      sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq]

private lemma option_inc_ne_spec
    (a b : Option sandproof_protocol.lifecycle.identity.IncarnationId) :
    core.cmp.PartialEq.ne.trait_default
      (core.option.Option.Insts.CoreCmpPartialEqOption
        sandproof_protocol.lifecycle.identity.IncarnationId.Insts.CoreCmpPartialEqIncarnationId)
      a b = ok (decide (a ≠ b)) := by
  cases a <;> cases b <;>
    simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      core.option.Option.Insts.CoreCmpPartialEqOption.eq,
      sandproof_protocol.lifecycle.identity.IncarnationId.Insts.CoreCmpPartialEqIncarnationId.eq,
      bind_tc_ok]

private lemma option_opres_ne_spec (a b : Option OperationResult) :
    core.cmp.PartialEq.ne.trait_default
      (core.option.Option.Insts.CoreCmpPartialEqOption
        sandbox_controller_core.model.OperationResult.Insts.CoreCmpPartialEqOperationResult)
      a b = ok (decide (a ≠ b)) := by
  cases a <;> cases b <;>
    simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      core.option.Option.Insts.CoreCmpPartialEqOption.eq,
      sandbox_controller_core.model.OperationResult.Insts.CoreCmpPartialEqOperationResult.eq,
      bind_tc_ok]

private lemma option_local_binding_eq_spec (a b : Option InternalLocalBinding) :
    core.option.Option.Insts.CoreCmpPartialEqOption.eq
      InternalLocalBinding.Insts.CoreCmpPartialEqInternalLocalBinding a b = ok (decide (a = b)) := by
  cases a with
  | none => cases b <;> simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq]
  | some a1 =>
    cases b with
    | none => simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq]
    | some b1 =>
      simp only [core.option.Option.Insts.CoreCmpPartialEqOption.eq,
        InternalLocalBinding.Insts.CoreCmpPartialEqInternalLocalBinding.eq,
        sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq,
        sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq,
        sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
        bind_tc_ok]
      by_cases h1 : a1.sandbox = b1.sandbox <;>
        by_cases h2 : a1.owner = b1.owner <;>
        by_cases h3 : a1.operation = b1.operation
      all_goals cases a1; cases b1; simp_all

private lemma config_required_bytes_bounded
    (max_sessions max_ops : Std.U16)
    (max_opts max_prof max_man : Std.U32)
    (hSess : max_sessions.val ≤ 4096)
    (hOps : max_ops.val ≤ 128)
    (hOpts : max_opts.val ≤ 65536)
    (hProf : max_prof.val ≤ 65536)
    (hMan : max_man.val ≤ 262144) :
    ∃ r : Std.U64,
      config_required_bytes max_sessions max_ops max_opts max_prof max_man = ok r ∧
      r.val = max_sessions.val *
        (4 * max_opts.val + max_ops.val * 8192 + 2 * max_man.val + max_prof.val + 32768) +
        8192 := by
  unfold config_required_bytes
  have hFromSess : (core.convert.num.FromU64U16.from max_sessions).val = max_sessions.val :=
    core.convert.num.FromU64U16.from_val_eq max_sessions
  have hFromOps : (core.convert.num.FromU64U16.from max_ops).val = max_ops.val :=
    core.convert.num.FromU64U16.from_val_eq max_ops
  have hFromOpts : (core.convert.num.FromU64U32.from max_opts).val = max_opts.val :=
    core.convert.num.FromU64U32.from_val_eq max_opts
  have hFromProf : (core.convert.num.FromU64U32.from max_prof).val = max_prof.val :=
    core.convert.num.FromU64U32.from_val_eq max_prof
  have hFromMan : (core.convert.num.FromU64U32.from max_man).val = max_man.val :=
    core.convert.num.FromU64U32.from_val_eq max_man
  have h2 : (2#u64 : Std.U64).val = 2 := rfl
  have h4 : (4#u64 : Std.U64).val = 4 := rfl
  have h8k : (8192#u64 : Std.U64).val = 8192 := rfl
  obtain ⟨i2, hm2, hv2⟩ := u64_mul_ok (x := 4#u64)
    (y := core.convert.num.FromU64U32.from max_opts) (by scalar_tac)
  obtain ⟨i4, hm4, hv4⟩ := u64_mul_ok
    (x := core.convert.num.FromU64U16.from max_ops) (y := 8192#u64) (by scalar_tac)
  obtain ⟨i5, ha5, hv5⟩ := u64_add_ok (x := i2) (y := i4) (by scalar_tac)
  obtain ⟨i7, hm7, hv7⟩ := u64_mul_ok (x := 2#u64)
    (y := core.convert.num.FromU64U32.from max_man) (by scalar_tac)
  obtain ⟨i8, ha8, hv8⟩ := u64_add_ok (x := i5) (y := i7) (by scalar_tac)
  obtain ⟨i10, ha10, hv10⟩ := u64_add_ok (x := i8)
    (y := core.convert.num.FromU64U32.from max_prof) (by scalar_tac)
  obtain ⟨i11, hm11, hv11⟩ := u64_mul_ok (x := 4#u64) (y := 8192#u64) (by scalar_tac)
  obtain ⟨i12, ha12, hv12⟩ := u64_add_ok (x := i10) (y := i11) (by scalar_tac)
  have hi12eq : i12.val = 4 * max_opts.val + max_ops.val * 8192 + 2 * max_man.val + max_prof.val + 32768 := by
    rw [hv12, hv10, hv8, hv5, hv2, hv4, hv7, hv11, h4, h8k, h2, hFromOpts, hFromOps, hFromMan, hFromProf]
  have hi12le : i12.val ≤ 2000000 := by omega
  have hMulLe : (core.convert.num.FromU64U16.from max_sessions).val * i12.val ≤ 4096 * 2000000 :=
    Nat.mul_le_mul (by omega) hi12le
  have hMax64 : (4096 * 2000000 : Nat) ≤ Std.U64.max := by scalar_tac
  obtain ⟨i13, hm13, hv13⟩ := u64_mul_ok
    (x := core.convert.num.FromU64U16.from max_sessions) (y := i12) (le_trans hMulLe hMax64)
  have hi13le : i13.val ≤ 4096 * 2000000 := by rw [hv13]; exact hMulLe
  obtain ⟨r, ha14, hv14⟩ := u64_add_ok (x := i13) (y := 8192#u64) (by scalar_tac)
  refine ⟨r, ?_, ?_⟩
  · simp [lift, hm2, hm4, ha5, hm7, ha8, ha10, hm11, ha12, hm13, ha14, bind_tc_ok]
  · rw [hv14, h8k, hv13, hFromSess, hi12eq]

/-! ## Area 1: `model.rs` -/

@[qedup.proof of := ConfigBoundsValidIff]
theorem config_bounds_valid_iff_ok : ConfigBoundsValidIff := by
  intro dep host max_sessions max_ops max_opts max_prof max_man
  unfold config_bounds_valid
  cases dep
  · simp
  cases host
  · simp
  by_cases hSessLo : 1#u16 ≤ max_sessions
  swap; · simp [hSessLo]; scalar_tac
  by_cases hSessHi : max_sessions ≤ 4096#u16
  swap; · simp [hSessLo, hSessHi]; scalar_tac
  by_cases hOpsLo : 8#u16 ≤ max_ops
  swap; · simp [hSessLo, hSessHi, hOpsLo]; scalar_tac
  by_cases hOpsHi : max_ops ≤ 128#u16
  swap; · simp [hSessLo, hSessHi, hOpsLo, hOpsHi]; scalar_tac
  by_cases hOptsLo : 1#u32 ≤ max_opts
  swap; · simp [hSessLo, hSessHi, hOpsLo, hOpsHi, hOptsLo]; scalar_tac
  by_cases hOptsHi : max_opts ≤ 65536#u32
  swap; · simp [hSessLo, hSessHi, hOpsLo, hOpsHi, hOptsLo, hOptsHi]; scalar_tac
  by_cases hProfLo : 1#u32 ≤ max_prof
  swap; · simp [hSessLo, hSessHi, hOpsLo, hOpsHi, hOptsLo, hOptsHi, hProfLo]; scalar_tac
  by_cases hProfHi : max_prof ≤ 65536#u32
  swap; · simp [hSessLo, hSessHi, hOpsLo, hOpsHi, hOptsLo, hOptsHi, hProfLo, hProfHi]; scalar_tac
  by_cases hManLo : 1#u32 ≤ max_man
  swap; · simp [hSessLo, hSessHi, hOpsLo, hOpsHi, hOptsLo, hOptsHi, hProfLo, hProfHi, hManLo]; scalar_tac
  by_cases hManHi : max_man ≤ 262144#u32
  swap; · simp [hSessLo, hSessHi, hOpsLo, hOpsHi, hOptsLo, hOptsHi, hProfLo, hProfHi, hManLo, hManHi]; scalar_tac
  have hSessLo' : 1 ≤ max_sessions.val := hSessLo
  have hSessHi' : max_sessions.val ≤ 4096 := hSessHi
  have hOpsLo' : 8 ≤ max_ops.val := hOpsLo
  have hOpsHi' : max_ops.val ≤ 128 := hOpsHi
  have hOptsLo' : 1 ≤ max_opts.val := hOptsLo
  have hOptsHi' : max_opts.val ≤ 65536 := hOptsHi
  have hProfLo' : 1 ≤ max_prof.val := hProfLo
  have hProfHi' : max_prof.val ≤ 65536 := hProfHi
  have hManLo' : 1 ≤ max_man.val := hManLo
  have hManHi' : max_man.val ≤ 262144 := hManHi
  obtain ⟨r, hr, hrv⟩ := config_required_bytes_bounded
    max_sessions max_ops max_opts max_prof max_man
    hSessHi' hOpsHi' hOptsHi' hProfHi' hManHi'
  obtain ⟨m1, hm1, hmv1⟩ := u64_mul_ok (x := 16#u64) (y := 1024#u64) (by scalar_tac)
  obtain ⟨m2, hm2, hmv2⟩ := u64_mul_ok (x := m1) (y := 1024#u64) (by scalar_tac)
  have hm16 : m2.val = 16777216 := by
    have h16 : (16#u64 : Std.U64).val = 16 := rfl
    have h1k : (1024#u64 : Std.U64).val = 1024 := rfl
    rw [hmv2, hmv1, h16, h1k]
  simp only [hSessLo, hSessHi, hOpsLo, hOpsHi, hOptsLo, hOptsHi,
    hProfLo, hProfHi, hManLo, hManHi, ↓reduceIte, hr, hm1, hm2, bind_tc_ok,
    ok.injEq, decide_eq_true_eq, true_and]
  constructor
  · intro h
    refine ⟨hSessLo', hSessHi', hOpsLo', hOpsHi', hOptsLo', hOptsHi',
      hProfLo', hProfHi', hManLo', hManHi', ?_⟩
    have : r.val ≤ m2.val := h
    omega
  · intro ⟨_, _, _, _, _, _, _, _, _, _, hBudget⟩
    change r.val ≤ m2.val
    omega

@[qedup.proof of := RetentionSlotDecisionClassified]
theorem retention_slot_decision_classified_ok : RetentionSlotDecisionClassified := by
  intro recently_retired slot max_sessions lane_window_matches active_sessions slot_used
  have hFrom : (core.convert.num.FromUsizeU16.from max_sessions).val = max_sessions.val :=
    core.convert.num.FromUsizeU16.from_val_eq max_sessions
  unfold retention_slot_decision
  cases recently_retired with
  | true => simp
  | false =>
    by_cases h0 : slot = 0#u16
    · simp [h0]
    by_cases hgt : slot > max_sessions
    · have hgtv : slot.val > max_sessions.val := hgt
      simp [h0, hgt, hgtv]
    cases lane_window_matches with
    | false => simp [h0, hgt]
    | true =>
      simp only [h0, hgt, ↓reduceIte, lift, bind_tc_ok]
      by_cases hcap : active_sessions ≥ core.convert.num.FromUsizeU16.from max_sessions
      · simp only [hcap, ↓reduceIte, ok.injEq, reduceCtorEq]
        refine ⟨?_, ?_, ?_⟩
        · constructor <;> intro h <;> [exact absurd h (by decide); scalar_tac]
        · constructor <;> intro _ <;> [scalar_tac; trivial]
        · constructor <;> intro h <;> [exact absurd h (by decide); scalar_tac]
      cases slot_used with
      | false =>
        simp only [hcap, ↓reduceIte, ok.injEq, reduceCtorEq]
        refine ⟨?_, ?_, ?_⟩
        · constructor <;> intro h <;> [exact absurd h (by decide); scalar_tac]
        · constructor <;> intro h <;> [exact absurd h (by decide); scalar_tac]
        · constructor <;> intro _ <;> [scalar_tac; trivial]
      | true =>
        simp only [hcap, ↓reduceIte, ok.injEq, reduceCtorEq]
        refine ⟨?_, ?_, ?_⟩
        · constructor <;> intro h <;> [exact absurd h (by decide); scalar_tac]
        · constructor <;> intro _ <;> [scalar_tac; trivial]
        · constructor <;> intro h <;> [exact absurd h (by decide); scalar_tac]

@[qedup.proof of := SessionsConflictIff]
theorem sessions_conflict_iff_ok : SessionsConflictIff := by
  intro same_session_id old_slot new_slot old_local new_local
  unfold sessions_conflict
  cases same_session_id with
  | true => simp
  | false =>
    by_cases hslot : old_slot = new_slot
    · simp [hslot]
    cases old_local <;> cases new_local <;>
      simp [core.option.Option.is_some_and,
        sessions_conflict.closure.Insts.CoreOpsFunctionFnOnceTupleInternalLocalBindingBool.call_once,
        sessions_conflict.closure.closure.Insts.CoreOpsFunctionFnOnceTupleInternalLocalBindingBool.call_once,
        sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq,
        hslot]

/-! ## Area 2: `source_work/codec.rs` & `codec.rs` -/

@[qedup.proof of := SqlI64Iff]
theorem sql_i64_iff_ok : SqlI64Iff := by
  intro value
  have hi : IScalar.hcast .U64 core.num.I64.MAX = 9223372036854775807#u64 := by decide
  unfold sql_i64
  rw [hi]
  simp only [lift, bind_tc_ok]
  by_cases hle : value ≤ 9223372036854775807#u64
  · have hcast := hcast_u64_to_i64_val value hle
    simp only [hle, ↓reduceIte, ok.injEq, Option.some.injEq]
    constructor
    · intro _; scalar_tac
    · intro _; exact ⟨UScalar.hcast .I64 value, rfl, hcast⟩
  · simp only [hle, ↓reduceIte, ok.injEq, reduceCtorEq, false_and, exists_false, false_iff]
    scalar_tac

@[qedup.proof of := SourceWorkRowsValidIff]
theorem source_work_rows_valid_iff_ok : SourceWorkRowsValidIff := by
  intro expected_rows_sql reserve reserve_sql max_sql_value_bytes
    row_count min_id max_id min_reserve max_reserve max_len
  have hlim : VALUE_LIMIT = ok 16777216#u64 := by
    unfold VALUE_LIMIT
    obtain ⟨r, hr, _⟩ := u64_mul_ok (x := 16#u64) (y := 1024#u64) (by scalar_tac)
    obtain ⟨r2, hr2, _⟩ := u64_mul_ok (x := r) (y := 1024#u64) (by scalar_tac)
    have hr2eq : r2 = 16777216#u64 := by apply UScalar.eq_of_val_eq; scalar_tac
    subst hr2eq
    simp [hr, hr2, bind_tc_ok]
  unfold source_work_rows_valid
  rw [hlim, bind_tc_ok]
  by_cases h1 : reserve ≤ max_sql_value_bytes
  swap; · simp [h1]; scalar_tac
  by_cases h2 : reserve ≤ 16777216#u64
  swap; · simp [h1, h2]; scalar_tac
  by_cases h3 : row_count = expected_rows_sql
  swap; · simp [h1, h2, h3]
  by_cases h4 : min_id = 1#i64
  swap; · simp [h1, h2, h3, h4]; intro _; scalar_tac
  by_cases h5 : max_id = expected_rows_sql
  swap; · simp [h1, h2, h3, h4, h5]
  by_cases h6 : min_reserve = reserve_sql
  swap; · simp [h1, h2, h3, h4, h5, h6]
  by_cases h7 : max_reserve = reserve_sql
  swap; · simp [h1, h2, h3, h4, h5, h6, h7]
  by_cases h8 : max_len ≥ 0#i64
  swap; · simp [h1, h2, h3, h4, h5, h6, h7, h8]; scalar_tac
  have hcast := hcast_i64_to_u64_val max_len (by scalar_tac)
  simp only [h1, h2, h3, h4, h5, h6, h7, h8, ↓reduceIte, lift, bind_tc_ok,
    ok.injEq, decide_eq_true_eq]
  have h2' : reserve.val ≤ 16777216 := h2
  have h4' : min_id.val = 1 := by scalar_tac
  have h8' : 0 ≤ max_len.val := h8
  constructor
  · intro h
    have hle : (IScalar.hcast .U64 max_len).val ≤ reserve.val := h
    exact ⟨h1, h2', trivial, by scalar_tac, trivial, trivial, trivial, h8', by omega⟩
  · intro ⟨_, _, _, _, _, _, _, _, hle⟩
    change (IScalar.hcast .U64 max_len).val ≤ reserve.val
    omega

@[qedup.proof of := InboxRowBoundsValidIff]
theorem inbox_row_bounds_valid_iff_ok : InboxRowBoundsValidIff := by
  intro length reserve max_sql_value_bytes
  unfold inbox_row_bounds_valid
  by_cases hl : length < 0#i64
  · simp [hl]; scalar_tac
  by_cases hr : reserve < 0#i64
  · simp [hl, hr]; scalar_tac
  have hcl := hcast_i64_to_u64_val length (by scalar_tac)
  have hcr := hcast_i64_to_u64_val reserve (by scalar_tac)
  simp only [hl, hr, ↓reduceIte, lift, bind_tc_ok]
  by_cases hle : IScalar.hcast .U64 reserve ≥ IScalar.hcast .U64 length
  swap; · simp [hle]; scalar_tac
  by_cases hcap : IScalar.hcast .U64 reserve ≤ max_sql_value_bytes
  swap; · simp [hle, hcap]; scalar_tac
  obtain ⟨m1, hm1, hmv1⟩ := u64_mul_ok (x := 16#u64) (y := 1024#u64) (by scalar_tac)
  obtain ⟨m2, hm2, hmv2⟩ := u64_mul_ok (x := m1) (y := 1024#u64) (by scalar_tac)
  have hm16 : m2.val = 16777216 := by
    have h16 : (16#u64 : Std.U64).val = 16 := rfl
    have h1k : (1024#u64 : Std.U64).val = 1024 := rfl
    rw [hmv2, hmv1, h16, h1k]
  simp only [hle, hcap, hm1, hm2, ↓reduceIte, bind_tc_ok, ok.injEq, decide_eq_true_eq]
  have hl0 : 0 ≤ length.val := by scalar_tac
  have hr0 : 0 ≤ reserve.val := by scalar_tac
  have hle' : length.val ≤ reserve.val := by scalar_tac
  have hcap' : reserve.val ≤ (max_sql_value_bytes.val : Int) := by scalar_tac
  constructor
  · intro h
    have h16 : (IScalar.hcast .U64 reserve).val ≤ m2.val := h
    exact ⟨hl0, hr0, hle', hcap', by omega⟩
  · intro ⟨_, _, _, _, h16⟩
    change (IScalar.hcast .U64 reserve).val ≤ m2.val
    omega

@[qedup.proof of := ComputeChargedBytesClassified]
theorem compute_charged_bytes_classified_ok : ComputeChargedBytesClassified := by
  intro current length future_sql max_sql_value_bytes
  unfold compute_charged_bytes
  by_cases hf : future_sql < 0#i64
  · simp only [hf, ↓reduceIte, ok.injEq, core.result.Result.Err.injEq, reduceCtorEq]
    refine ⟨?_, ?_, ?_⟩
    · constructor <;> intro <;> [scalar_tac; trivial]
    · constructor <;> intro h <;> [exact False.elim h; scalar_tac]
    · intro next; constructor <;> intro h <;> [exact False.elim h; scalar_tac]
  have hcf := hcast_i64_to_u64_val future_sql (by scalar_tac)
  simp only [hf, ↓reduceIte, lift, bind_tc_ok]
  by_cases hlt : IScalar.hcast .U64 future_sql < length
  · simp only [hlt, ↓reduceIte, ok.injEq, core.result.Result.Err.injEq, reduceCtorEq]
    refine ⟨?_, ?_, ?_⟩
    · constructor <;> intro <;> [scalar_tac; trivial]
    · constructor <;> intro h <;> [exact False.elim h; scalar_tac]
    · intro next; constructor <;> intro h <;> [exact False.elim h; scalar_tac]
  by_cases hgt : IScalar.hcast .U64 future_sql > max_sql_value_bytes
  · simp only [hlt, hgt, ↓reduceIte, ok.injEq, core.result.Result.Err.injEq, reduceCtorEq]
    refine ⟨?_, ?_, ?_⟩
    · constructor <;> intro <;> [scalar_tac; trivial]
    · constructor <;> intro h <;> [exact False.elim h; scalar_tac]
    · intro next; constructor <;> intro h <;> [exact False.elim h; scalar_tac]
  simp only [hlt, hgt, ↓reduceIte]
  have hsub := U64.checked_sub_bv_spec current length
  cases hs : U64.checked_sub current length with
  | none =>
    rw [hs] at hsub
    simp only [core.option.Option.and_then, core.option.Option.ok_or, bind_tc_ok,
      ok.injEq, core.result.Result.Err.injEq, reduceCtorEq]
    refine ⟨?_, ?_, ?_⟩
    · constructor <;> intro h <;> [exact False.elim h; scalar_tac]
    · constructor <;> intro _ <;> [scalar_tac; trivial]
    · intro next; constructor <;> intro h <;> [exact False.elim h; scalar_tac]
  | some rem =>
    rw [hs] at hsub
    have hadd := U64.checked_add_bv_spec rem (IScalar.hcast .U64 future_sql)
    cases ha : U64.checked_add rem (IScalar.hcast .U64 future_sql) with
    | none =>
      rw [ha] at hadd
      simp only [core.option.Option.and_then,
        compute_charged_bytes.closure.Insts.CoreOpsFunctionFnOnceTupleU64OptionU64.call_once,
        ha, core.option.Option.ok_or, bind_tc_ok, ok.injEq, core.result.Result.Err.injEq, reduceCtorEq]
      refine ⟨?_, ?_, ?_⟩
      · constructor <;> intro h <;> [exact False.elim h; scalar_tac]
      · constructor <;> intro _ <;> [scalar_tac; trivial]
      · intro next; constructor <;> intro h <;> [exact False.elim h; scalar_tac]
    | some res =>
      rw [ha] at hadd
      simp only [core.option.Option.and_then,
        compute_charged_bytes.closure.Insts.CoreOpsFunctionFnOnceTupleU64OptionU64.call_once,
        ha, core.option.Option.ok_or, bind_tc_ok, ok.injEq,
        core.result.Result.Ok.injEq, reduceCtorEq]
      refine ⟨?_, ?_, ?_⟩
      · constructor <;> intro h <;> [exact False.elim h; scalar_tac]
      · constructor <;> intro h <;> [exact False.elim h; scalar_tac]
      · intro next
        constructor
        · intro hEq; subst hEq; refine ⟨?_, ?_, ?_⟩ <;> scalar_tac
        · intro ⟨_, _, hval⟩; apply UScalar.eq_of_val_eq; scalar_tac

/-! ## Area 3: `native_retirement.rs` -/

@[qedup.proof of := PermitsNativeRetirementReadyIff]
theorem permits_native_retirement_ready_iff_ok : PermitsNativeRetirementReadyIff := by
  intro session_terminal has_saved_receipt last_operation last_local_operation
    local_owner row world_cleanup_ok
  unfold permits_native_retirement_ready
  cases session_terminal
  · simp
  cases has_saved_receipt
  swap; · simp
  cases last_operation
  case Destroy =>
    cases row.terminal
    · simp [is_destroy_operation]
    by_cases hph : row.phase = Phase.Destroyed
    swap; · simp [is_destroy_operation, sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq, hph]
    by_cases how : row.owner = local_owner
    swap; · simp [is_destroy_operation, sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq, sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq, hph, how]
    cases hop : row.current_operation
    · simp [is_destroy_operation, sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
        sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq,
        core.option.Option.is_some_and, hph, how]
    case some op =>
      cases world_cleanup_ok <;>
        simp [is_destroy_operation, sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
          sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq,
          core.option.Option.is_some_and,
          permits_native_retirement_ready.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
          option_opid_eq_spec, bind_tc_ok, hph, how]
  all_goals simp [is_destroy_operation]

@[qedup.proof of := NativeRetirementReceiptValidIff]
theorem native_retirement_receipt_valid_iff_ok : NativeRetirementReceiptValidIff := by
  intro session_terminal session_local saved_local last_operation
    last_accepted_version session_current_version last_local_operation
    saved_request_binding expected_request_binding request encoded_len
  unfold native_retirement_receipt_valid
  cases session_terminal
  · simp
  rw [option_local_binding_eq_spec, bind_tc_ok]
  by_cases hloc : session_local = some saved_local
  swap; · simp [hloc]
  cases last_operation
  case Destroy =>
    simp only [hloc, ↓reduceIte, is_destroy_operation, bind_tc_ok, decide_true]
    by_cases hver : last_accepted_version = session_current_version
    swap; · simp [hver]
    simp only [hver, ↓reduceIte]
    rw [option_opid_eq_spec, bind_tc_ok]
    by_cases hop : last_local_operation = some request.operation
    swap; · simp [hop]
    by_cases hbd : saved_request_binding = expected_request_binding
    swap; · simp [sandproof_protocol.lifecycle.digest.ContentDigest.Insts.CoreCmpPartialEqContentDigest.eq, hop, hbd]
    by_cases hsb : request.sandbox = saved_local.sandbox
    swap; · simp [sandproof_protocol.lifecycle.digest.ContentDigest.Insts.CoreCmpPartialEqContentDigest.eq, sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq, hop, hbd, hsb]
    by_cases how : request.owner = saved_local.owner
    swap; · simp [sandproof_protocol.lifecycle.digest.ContentDigest.Insts.CoreCmpPartialEqContentDigest.eq, sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq, sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq, hop, hbd, hsb, how]
    by_cases hqsb : request.quiescence.sandbox = request.sandbox
    swap
    · have hqsb' : ¬request.quiescence.sandbox = saved_local.sandbox := by rw [← hsb]; exact hqsb
      simp [sandproof_protocol.lifecycle.digest.ContentDigest.Insts.CoreCmpPartialEqContentDigest.eq, sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq, sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq, bind_tc_ok, hop, hbd, hsb, how, hqsb']
    by_cases hqow : request.quiescence.owner = request.owner
    swap
    · have hqow' : ¬request.quiescence.owner = saved_local.owner := by rw [← how]; exact hqow
      simp [sandproof_protocol.lifecycle.digest.ContentDigest.Insts.CoreCmpPartialEqContentDigest.eq, sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq, sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq, bind_tc_ok, hop, hbd, hsb, how, hqsb, hqow']
    by_cases hqep : request.quiescence.epoch = request.epoch
    swap; · simp [sandproof_protocol.lifecycle.digest.ContentDigest.Insts.CoreCmpPartialEqContentDigest.eq, sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq, sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq, bind_tc_ok, hop, hbd, hsb, how, hqsb, hqow, hqep]
    by_cases hqop : request.quiescence.operation = request.operation
    swap; · simp [sandproof_protocol.lifecycle.digest.ContentDigest.Insts.CoreCmpPartialEqContentDigest.eq, sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq, sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq, sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq, hop, hbd, hsb, how, hqsb, hqow, hqep, hqop]
    simp only [sandproof_protocol.lifecycle.digest.ContentDigest.Insts.CoreCmpPartialEqContentDigest.eq,
      sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq,
      sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq,
      sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
      hop, hbd, hsb, how, hqsb, hqow, hqep, hqop, ↓reduceIte, decide_true, bind_tc_ok]
    cases hqw : request.quiescence.worker_drained
    · simp
    cases hqd : request.quiescence.data_connections_drained
    · simp
    cases hqh : request.quiescence.host_resources_reclaimed
    · simp
    cases hqe : request.quiescence.external_pins_released
    · simp
    simp only [↓reduceIte, bind_tc_ok, ok.injEq, decide_eq_true_eq, true_and]
    constructor <;> intro h <;> scalar_tac
  all_goals simp [hloc, is_destroy_operation]

/-! ## Area 4: `source_work/full.rs` & `readiness/snapshot.rs` -/

private lemma full_capture_add_const_none (d : Std.U64)
    (h4 : U64.checked_add d 589824#u64 = none) :
    full_capture_reservation.closure_2.Insts.CoreOpsFunctionFnOnceTupleU64OptionU64.call_once () d =
      ok none := by
  unfold full_capture_reservation.closure_2.Insts.CoreOpsFunctionFnOnceTupleU64OptionU64.call_once
  obtain ⟨i, hi, _⟩ := u64_mul_ok (x := 2#u64) (y := 262144#u64) (by scalar_tac)
  obtain ⟨i1, hi1, _⟩ := u64_add_ok (x := i) (y := 65536#u64) (by scalar_tac)
  have hi1eq : i1 = 589824#u64 := by apply UScalar.eq_of_val_eq; scalar_tac
  subst hi1eq
  simp [hi, hi1, h4, bind_tc_ok]

private lemma full_capture_add_const_some (d res : Std.U64)
    (h4 : U64.checked_add d 589824#u64 = some res) :
    full_capture_reservation.closure_2.Insts.CoreOpsFunctionFnOnceTupleU64OptionU64.call_once () d =
      ok (some res) := by
  unfold full_capture_reservation.closure_2.Insts.CoreOpsFunctionFnOnceTupleU64OptionU64.call_once
  obtain ⟨i, hi, _⟩ := u64_mul_ok (x := 2#u64) (y := 262144#u64) (by scalar_tac)
  obtain ⟨i1, hi1, _⟩ := u64_add_ok (x := i) (y := 65536#u64) (by scalar_tac)
  have hi1eq : i1 = 589824#u64 := by apply UScalar.eq_of_val_eq; scalar_tac
  subst hi1eq
  simp [hi, hi1, h4, bind_tc_ok]

set_option linter.constructorNameAsVariable false in
@[qedup.proof of := FullCaptureReservationIff]
theorem full_capture_reservation_iff_ok : FullCaptureReservationIff := by
  intro full
  unfold full_capture_reservation
  have ha1 := U64.checked_add_bv_spec full.state_bytes full.memory_bytes
  cases h1 : U64.checked_add full.state_bytes full.memory_bytes with
  | none =>
    rw [h1] at ha1
    simp only [lift, core.option.Option.and_then, bind_tc_ok, ok.injEq, reduceCtorEq,
      false_and, exists_false, false_iff, not_lt]
    scalar_tac
  | some s1 =>
    rw [h1] at ha1
    have ha2 := U64.checked_add_bv_spec s1 full.disk_bytes
    cases h2 : U64.checked_add s1 full.disk_bytes with
    | none =>
      rw [h2] at ha2
      simp only [lift, core.option.Option.and_then,
        full_capture_reservation.closure.Insts.CoreOpsFunctionFnOnceTupleU64OptionU64.call_once,
        h2, bind_tc_ok, ok.injEq, reduceCtorEq, false_and, exists_false, false_iff, not_lt]
      scalar_tac
    | some s2 =>
      rw [h2] at ha2
      have hm := U64.checked_mul_bv_spec s2 2#u64
      cases h3 : U64.checked_mul s2 2#u64 with
      | none =>
        rw [h3] at hm
        simp only [lift, core.option.Option.and_then,
          full_capture_reservation.closure.Insts.CoreOpsFunctionFnOnceTupleU64OptionU64.call_once,
          full_capture_reservation.closure_1.Insts.CoreOpsFunctionFnOnceTupleU64OptionU64.call_once,
          h2, h3, bind_tc_ok, ok.injEq, reduceCtorEq, false_and, exists_false, false_iff, not_lt]
        scalar_tac
      | some d =>
        rw [h3] at hm
        have ha3 := U64.checked_add_bv_spec d 589824#u64
        cases h4 : U64.checked_add d 589824#u64 with
        | none =>
          rw [h4] at ha3
          simp only [lift, core.option.Option.and_then,
            full_capture_reservation.closure.Insts.CoreOpsFunctionFnOnceTupleU64OptionU64.call_once,
            full_capture_reservation.closure_1.Insts.CoreOpsFunctionFnOnceTupleU64OptionU64.call_once,
            full_capture_add_const_none d h4,
            h2, h3, bind_tc_ok, ok.injEq, reduceCtorEq, false_and, exists_false, false_iff, not_lt]
          scalar_tac
        | some out =>
          rw [h4] at ha3
          simp only [lift, core.option.Option.and_then,
            full_capture_reservation.closure.Insts.CoreOpsFunctionFnOnceTupleU64OptionU64.call_once,
            full_capture_reservation.closure_1.Insts.CoreOpsFunctionFnOnceTupleU64OptionU64.call_once,
            full_capture_add_const_some d out h4,
            h2, h3, bind_tc_ok, ok.injEq, Option.some.injEq]
          constructor
          · intro ⟨t, ht, htv⟩; subst ht; scalar_tac
          · intro hlt; exact ⟨out, rfl, by scalar_tac⟩

@[qedup.proof of := UnloadCleanupMatchesCaptureIff]
theorem unload_cleanup_matches_capture_iff_ok : UnloadCleanupMatchesCaptureIff := by
  intro command logical_origin sandbox row capture_operation
  unfold unload_cleanup_matches_capture
  cases command
  case CleanupVm s e v =>
    cases logical_origin
    · simp
    case some org =>
      cases org
      · simp
      case Maintenance osb =>
        by_cases hsb : osb = sandbox
        swap; · simp [sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq, hsb]
        cases row
        · simp [sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq, core.option.Option.is_some_and, hsb]
        case some r =>
          cases ht : r.terminal
          swap; · simp [sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq, core.option.Option.is_some_and, unload_cleanup_matches_capture.closure.Insts.CoreOpsFunctionFnOnceTupleSharedSandboxRecordBool.call_once, ht, hsb]
          by_cases hph : r.phase = Phase.Paused
          swap; · simp [sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq, core.option.Option.is_some_and, unload_cleanup_matches_capture.closure.Insts.CoreOpsFunctionFnOnceTupleSharedSandboxRecordBool.call_once, sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq, ht, hsb, hph]
          cases hop : r.current_operation <;>
            simp [sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq,
              core.option.Option.is_some_and,
              unload_cleanup_matches_capture.closure.Insts.CoreOpsFunctionFnOnceTupleSharedSandboxRecordBool.call_once,
              unload_cleanup_matches_capture.closure.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
              sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
              option_opid_eq_spec, bind_tc_ok, ht, hsb, hph, hop]
  case CleanupSlot s e sl =>
    cases logical_origin
    · simp
    case some org =>
      cases org
      · simp
      case Maintenance osb =>
        by_cases hsb : osb = sandbox
        swap; · simp [sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq, hsb]
        cases row
        · simp [sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq, core.option.Option.is_some_and, hsb]
        case some r =>
          cases ht : r.terminal
          swap; · simp [sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq, core.option.Option.is_some_and, unload_cleanup_matches_capture.closure.Insts.CoreOpsFunctionFnOnceTupleSharedSandboxRecordBool.call_once, ht, hsb]
          by_cases hph : r.phase = Phase.Paused
          swap; · simp [sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq, core.option.Option.is_some_and, unload_cleanup_matches_capture.closure.Insts.CoreOpsFunctionFnOnceTupleSharedSandboxRecordBool.call_once, sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq, ht, hsb, hph]
          cases hop : r.current_operation <;>
            simp [sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq,
              core.option.Option.is_some_and,
              unload_cleanup_matches_capture.closure.Insts.CoreOpsFunctionFnOnceTupleSharedSandboxRecordBool.call_once,
              unload_cleanup_matches_capture.closure.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
              sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
              option_opid_eq_spec, bind_tc_ok, ht, hsb, hph, hop]
  all_goals simp

private lemma phase_ne_running_eq_false (p : Phase) (h : p = Phase.Running) :
    core.cmp.PartialEq.ne.trait_default
      sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase p Phase.Running = ok false := by
  simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
    sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq, h]

@[qedup.proof of := NativePostContinuationReadinessClassified]
theorem native_post_continuation_readiness_classified_ok :
    NativePostContinuationReadinessClassified := by
  intro native_terminal native_phase completed_original continued_present
    historical_result native_generation lifetime now_ms
  unfold native_post_continuation_readiness
  cases native_terminal
  swap; · simp
  by_cases hph : native_phase = Phase.Running
  swap; · simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default, sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq, hph]
  simp only [Bool.false_eq_true, ↓reduceIte, phase_ne_running_eq_false native_phase hph, bind_tc_ok]
  have solve_inner :
      ∀ (hExec : ¬(completed_original = false ∧ continued_present = false)),
      ((do
        let b1 ← core.cmp.PartialEq.ne.trait_default
          (core.option.Option.Insts.CoreCmpPartialEqOption
            sandbox_controller_core.model.OperationResult.Insts.CoreCmpPartialEqOperationResult)
          historical_result (some (OperationResult.Running native_generation))
        if b1 = true then ok NativePostReadiness.StartupIncomplete
        else match lifetime with
          | none => ok NativePostReadiness.CorruptMissingLifetime
          | some lifetime1 =>
            if lifetime1.deadline_ms ≤ now_ms then ok NativePostReadiness.Expired
            else match lifetime1.started_at_ms with
              | none => ok NativePostReadiness.OriginalEvidenceMissing
              | some started =>
                if started > now_ms then ok NativePostReadiness.OriginalEvidenceMissing
                else if started > lifetime1.startup_deadline_ms then ok NativePostReadiness.OriginalEvidenceMissing
                else ok NativePostReadiness.Ready) = ok NativePostReadiness.NotRunning ↔
          False ∨ native_phase ≠ Phase.Running) ∧
      ((do
        let b1 ← core.cmp.PartialEq.ne.trait_default
          (core.option.Option.Insts.CoreCmpPartialEqOption
            sandbox_controller_core.model.OperationResult.Insts.CoreCmpPartialEqOperationResult)
          historical_result (some (OperationResult.Running native_generation))
        if b1 = true then ok NativePostReadiness.StartupIncomplete
        else match lifetime with
          | none => ok NativePostReadiness.CorruptMissingLifetime
          | some lifetime1 =>
            if lifetime1.deadline_ms ≤ now_ms then ok NativePostReadiness.Expired
            else match lifetime1.started_at_ms with
              | none => ok NativePostReadiness.OriginalEvidenceMissing
              | some started =>
                if started > now_ms then ok NativePostReadiness.OriginalEvidenceMissing
                else if started > lifetime1.startup_deadline_ms then ok NativePostReadiness.OriginalEvidenceMissing
                else ok NativePostReadiness.Ready) = ok NativePostReadiness.StartupIncomplete ↔
          ¬(False ∨ native_phase ≠ Phase.Running) ∧
          ((completed_original = false ∧ continued_present = false) ∨
            historical_result ≠ some (OperationResult.Running native_generation))) ∧
      ((do
        let b1 ← core.cmp.PartialEq.ne.trait_default
          (core.option.Option.Insts.CoreCmpPartialEqOption
            sandbox_controller_core.model.OperationResult.Insts.CoreCmpPartialEqOperationResult)
          historical_result (some (OperationResult.Running native_generation))
        if b1 = true then ok NativePostReadiness.StartupIncomplete
        else match lifetime with
          | none => ok NativePostReadiness.CorruptMissingLifetime
          | some lifetime1 =>
            if lifetime1.deadline_ms ≤ now_ms then ok NativePostReadiness.Expired
            else match lifetime1.started_at_ms with
              | none => ok NativePostReadiness.OriginalEvidenceMissing
              | some started =>
                if started > now_ms then ok NativePostReadiness.OriginalEvidenceMissing
                else if started > lifetime1.startup_deadline_ms then ok NativePostReadiness.OriginalEvidenceMissing
                else ok NativePostReadiness.Ready) = ok NativePostReadiness.CorruptMissingLifetime ↔
          ¬(False ∨ native_phase ≠ Phase.Running) ∧
          ¬((completed_original = false ∧ continued_present = false) ∨
            historical_result ≠ some (OperationResult.Running native_generation)) ∧
          lifetime = none) ∧
      ((do
        let b1 ← core.cmp.PartialEq.ne.trait_default
          (core.option.Option.Insts.CoreCmpPartialEqOption
            sandbox_controller_core.model.OperationResult.Insts.CoreCmpPartialEqOperationResult)
          historical_result (some (OperationResult.Running native_generation))
        if b1 = true then ok NativePostReadiness.StartupIncomplete
        else match lifetime with
          | none => ok NativePostReadiness.CorruptMissingLifetime
          | some lifetime1 =>
            if lifetime1.deadline_ms ≤ now_ms then ok NativePostReadiness.Expired
            else match lifetime1.started_at_ms with
              | none => ok NativePostReadiness.OriginalEvidenceMissing
              | some started =>
                if started > now_ms then ok NativePostReadiness.OriginalEvidenceMissing
                else if started > lifetime1.startup_deadline_ms then ok NativePostReadiness.OriginalEvidenceMissing
                else ok NativePostReadiness.Ready) = ok NativePostReadiness.Expired ↔
          ¬(False ∨ native_phase ≠ Phase.Running) ∧
          ¬((completed_original = false ∧ continued_present = false) ∨
            historical_result ≠ some (OperationResult.Running native_generation)) ∧
          ¬lifetime = none ∧ ∃ lt, lifetime = some lt ∧ lt.deadline_ms.val ≤ now_ms.val) ∧
      ((do
        let b1 ← core.cmp.PartialEq.ne.trait_default
          (core.option.Option.Insts.CoreCmpPartialEqOption
            sandbox_controller_core.model.OperationResult.Insts.CoreCmpPartialEqOperationResult)
          historical_result (some (OperationResult.Running native_generation))
        if b1 = true then ok NativePostReadiness.StartupIncomplete
        else match lifetime with
          | none => ok NativePostReadiness.CorruptMissingLifetime
          | some lifetime1 =>
            if lifetime1.deadline_ms ≤ now_ms then ok NativePostReadiness.Expired
            else match lifetime1.started_at_ms with
              | none => ok NativePostReadiness.OriginalEvidenceMissing
              | some started =>
                if started > now_ms then ok NativePostReadiness.OriginalEvidenceMissing
                else if started > lifetime1.startup_deadline_ms then ok NativePostReadiness.OriginalEvidenceMissing
                else ok NativePostReadiness.Ready) = ok NativePostReadiness.OriginalEvidenceMissing ↔
          ¬(False ∨ native_phase ≠ Phase.Running) ∧
          ¬((completed_original = false ∧ continued_present = false) ∨
            historical_result ≠ some (OperationResult.Running native_generation)) ∧
          ¬lifetime = none ∧ ¬(∃ lt, lifetime = some lt ∧ lt.deadline_ms.val ≤ now_ms.val) ∧
          ∃ lt, lifetime = some lt ∧ (lt.started_at_ms = none ∨
            ∃ st, lt.started_at_ms = some st ∧ (st.val > now_ms.val ∨ st.val > lt.startup_deadline_ms.val))) ∧
      ((do
        let b1 ← core.cmp.PartialEq.ne.trait_default
          (core.option.Option.Insts.CoreCmpPartialEqOption
            sandbox_controller_core.model.OperationResult.Insts.CoreCmpPartialEqOperationResult)
          historical_result (some (OperationResult.Running native_generation))
        if b1 = true then ok NativePostReadiness.StartupIncomplete
        else match lifetime with
          | none => ok NativePostReadiness.CorruptMissingLifetime
          | some lifetime1 =>
            if lifetime1.deadline_ms ≤ now_ms then ok NativePostReadiness.Expired
            else match lifetime1.started_at_ms with
              | none => ok NativePostReadiness.OriginalEvidenceMissing
              | some started =>
                if started > now_ms then ok NativePostReadiness.OriginalEvidenceMissing
                else if started > lifetime1.startup_deadline_ms then ok NativePostReadiness.OriginalEvidenceMissing
                else ok NativePostReadiness.Ready) = ok NativePostReadiness.Ready ↔
          ¬(False ∨ native_phase ≠ Phase.Running) ∧
          ¬((completed_original = false ∧ continued_present = false) ∨
            historical_result ≠ some (OperationResult.Running native_generation)) ∧
          ¬lifetime = none ∧ ¬(∃ lt, lifetime = some lt ∧ lt.deadline_ms.val ≤ now_ms.val) ∧
          ¬(∃ lt, lifetime = some lt ∧ (lt.started_at_ms = none ∨
            ∃ st, lt.started_at_ms = some st ∧ (st.val > now_ms.val ∨ st.val > lt.startup_deadline_ms.val)))) := by
    intro hExec
    have hExec' : (completed_original = false → continued_present = true) ↔ True :=
      iff_true_intro (by cases completed_original <;> cases continued_present <;> simp_all)
    rw [option_opres_ne_spec, bind_tc_ok]
    by_cases hres : historical_result = some (OperationResult.Running native_generation)
    swap; · simp [hph, hres]
    simp only [hres, ne_eq, not_true_eq_false, decide_false, Bool.false_eq_true, ↓reduceIte]
    cases lifetime with
    | none => simp [hph, hExec']
    | some lt =>
      by_cases hdl : lt.deadline_ms ≤ now_ms
      · simp [hph, hExec', hdl]
        refine ⟨hdl, ?_, ?_⟩ <;> intro h <;> scalar_tac
      · cases hst : lt.started_at_ms with
        | none =>
          simp [hph, hExec', hdl, hst]
          scalar_tac
        | some st =>
          by_cases hs1 : st > now_ms
          · simp [hph, hExec', hdl, hst, hs1]
            refine ⟨by scalar_tac, Or.inl hs1, ?_⟩
            intro _ hle; exact absurd hs1 (by scalar_tac)
          · by_cases hs2 : st > lt.startup_deadline_ms
            · simp [hph, hExec', hdl, hst, hs1, hs2]
              refine ⟨by scalar_tac, Or.inr hs2, ?_⟩
              intro _ _; exact hs2
            · simp [hph, hExec', hdl, hst, hs1, hs2]
              refine ⟨by scalar_tac, ?_, ?_⟩
              · intro _; exact ⟨by scalar_tac, by scalar_tac⟩
              · exact ⟨by scalar_tac, by scalar_tac, by scalar_tac⟩
  cases completed_original
  · cases continued_present
    · simp [hph]
    · exact solve_inner (by simp)
  · exact solve_inner (by simp)

/-! ## Area 5: `access.rs` -/

private lemma local_access_some_record (r : SandboxRecord) (local_owner : TenantId) :
    (do
      let b1 ← core.cmp.PartialEq.ne.trait_default
        sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId r.owner local_owner
      if b1 then ok LocalAccessDecision.RejectConflict
      else if r.terminal then ok LocalAccessDecision.RejectConflict
      else do
        let b2 ← core.cmp.PartialEq.ne.trait_default
          sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase r.phase Phase.Running
        if b2 then ok LocalAccessDecision.RejectConflict
        else ok LocalAccessDecision.Allow) =
      ok (if r.owner = local_owner ∧ r.terminal = false ∧ r.phase = Phase.Running then
            LocalAccessDecision.Allow
          else LocalAccessDecision.RejectConflict) := by
  by_cases hown : r.owner = local_owner
  swap
  · simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq, bind_tc_ok, hown]
  cases ht : r.terminal with
  | true =>
    simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq, bind_tc_ok, hown]
  | false =>
    by_cases hph : r.phase = Phase.Running <;>
      simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
        sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq,
        sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
        bind_tc_ok, hown, hph]

@[qedup.proof of := DecideLifecycleLocalAccessClassified]
theorem decide_lifecycle_local_access_classified_ok :
    DecideLifecycleLocalAccessClassified := by
  intro session_terminal session_current_version identity_accepted_version
    session_incarnation identity_incarnation operation entry_local_operation
    local_operation applied_deadline unload_resolved record local_owner
  unfold decide_lifecycle_local_access
  cases session_terminal
  swap; · simp
  by_cases hv : session_current_version = identity_accepted_version
  swap; · simp [hv]
  rw [option_inc_ne_spec, bind_tc_ok]
  by_cases hinc : session_incarnation = some identity_incarnation
  swap; · simp [hv, hinc]
  simp only [hv, hinc, ne_eq, not_true_eq_false, decide_false, bne_self_eq_false,
    Bool.false_eq_true, ↓reduceIte]
  cases operation with
  | Destroy =>
    simp
  | Unload _ _ =>
    cases unload_resolved
    · simp
    · simp only [↓reduceIte, bind_tc_ok]
      cases record with
      | none => simp
      | some r =>
        dsimp only
        rw [local_access_some_record r local_owner]
        by_cases h : r.owner = local_owner ∧ r.terminal = false ∧ r.phase = Phase.Running <;>
          simp [h]
  | Renew _ _ _ =>
    cases applied_deadline
    · simp [core.option.Option.is_some]
    · simp only [core.option.Option.is_some, bind_tc_ok]
      cases record with
      | none => simp
      | some r =>
        dsimp only
        rw [local_access_some_record r local_owner]
        by_cases h : r.owner = local_owner ∧ r.terminal = false ∧ r.phase = Phase.Running <;>
          simp [h]
  | Create _ _ =>
    rw [option_opid_eq_spec, bind_tc_ok]
    by_cases hop : entry_local_operation = some local_operation
    swap; · simp [hop]
    · simp only [hop, decide_true, ↓reduceIte]
      cases record with
      | none => simp
      | some r =>
        dsimp only
        rw [local_access_some_record r local_owner]
        by_cases h : r.owner = local_owner ∧ r.terminal = false ∧ r.phase = Phase.Running <;>
          simp [h]
  | Resume _ _ _ _ =>
    rw [option_opid_eq_spec, bind_tc_ok]
    by_cases hop : entry_local_operation = some local_operation
    swap; · simp [hop]
    · simp only [hop, decide_true, ↓reduceIte]
      cases record with
      | none => simp
      | some r =>
        dsimp only
        rw [local_access_some_record r local_owner]
        by_cases h : r.owner = local_owner ∧ r.terminal = false ∧ r.phase = Phase.Running <;>
          simp [h]

@[qedup.proof of := DecideCheckpointRouteClassified]
theorem decide_checkpoint_route_classified_ok : DecideCheckpointRouteClassified := by
  intro session_terminal destroy_cleaned_ok session_incarnation original_incarnation node_matches
  unfold decide_checkpoint_route
  cases session_terminal
  · rw [option_inc_ne_spec, bind_tc_ok]
    by_cases hinc : session_incarnation = some original_incarnation
    swap; · simp [hinc]
    cases node_matches <;> simp [hinc]
  · cases destroy_cleaned_ok <;> simp

/-! ## Area 6: `audit.rs` & `pending.rs` (Split Capacity & Idle Unload Skip) -/

@[qedup.proof of := DecideLifecycleCapacitySlotsExact]
theorem decide_lifecycle_capacity_slots_exact_ok : DecideLifecycleCapacitySlotsExact := by
  intro physical unused_lanes pending_unmapped_exec
  unfold decide_lifecycle_capacity_slots
  simp only [lift, bind_tc_ok]
  set exec := core.num.U64.saturating_sub physical pending_unmapped_exec
  have hExec : exec.val = physical.val - pending_unmapped_exec.val := by
    simp only [exec, core.num.U64.saturating_sub, UScalar.saturating_sub, UScalar.val]
    have hPhys := physical.hmax
    simp only [Nat.max_eq_right (Nat.zero_le _), BitVec.toNat_ofNat]
    exact Nat.mod_eq_of_lt (by omega)
  by_cases hlt : exec < unused_lanes
  · have hlt_val : exec.val < unused_lanes.val := by scalar_tac
    refine ⟨{ create_slots := exec, execution_slots := exec }, ?_, ?_, ?_, ?_, ?_⟩
    · simp [hlt]
    · exact hExec
    · dsimp only; omega
    · dsimp only; omega
    · dsimp only; omega
  · have hge_val : unused_lanes.val ≤ exec.val := by scalar_tac
    refine ⟨{ create_slots := unused_lanes, execution_slots := exec }, ?_, ?_, ?_, ?_, ?_⟩
    · simp [hlt]
    · exact hExec
    · dsimp only; omega
    · dsimp only; omega
    · dsimp only; omega

@[qedup.proof of := UnloadCompletedLocallyIff]
theorem unload_completed_locally_iff_ok : UnloadCompletedLocallyIff := by
  intro terminal phase has_current_vm has_net_slot has_durable_snapshot
    all_vms_reclaimed all_slots_reclaimed workflow_complete has_non_free_host_slot
  unfold unload_completed_locally
  cases terminal
  swap; · simp
  cases phase
  case Paused =>
    cases has_current_vm <;> cases has_net_slot <;> cases has_durable_snapshot <;>
      cases all_vms_reclaimed <;> cases all_slots_reclaimed <;> cases workflow_complete <;>
      cases has_non_free_host_slot <;> simp
  all_goals simp

@[qedup.proof of := AvailableResourceExact]
theorem available_resource_exact_ok : AvailableResourceExact := by
  intro limit used avail
  have hEx : ∃ r : Std.U64,
      available_resource limit used avail = ok r ∧
      r.val = min (limit.val - used.val) avail.val := by
    unfold available_resource
    simp only [lift, bind_tc_ok]
    set rem := core.num.U64.saturating_sub limit used
    have hRem : rem.val = limit.val - used.val := by
      simp only [rem, core.num.U64.saturating_sub, UScalar.saturating_sub, UScalar.val]
      have hLim := limit.hmax
      simp only [Nat.max_eq_right (Nat.zero_le _), BitVec.toNat_ofNat]
      exact Nat.mod_eq_of_lt (by omega)
    by_cases hlt : rem < avail
    · have hlt_val : rem.val < avail.val := by scalar_tac
      refine ⟨rem, ?_, ?_⟩
      · simp [hlt]
      · omega
    · have hge_val : avail.val ≤ rem.val := by scalar_tac
      refine ⟨avail, ?_, ?_⟩
      · simp [hlt]
      · omega
  refine ⟨hEx, ?_⟩
  intro r
  rcases hEx with ⟨res, hRes, hVal⟩
  rw [hRes]
  constructor
  · intro hEq
    simp only [ok.injEq] at hEq
    subst hEq
    exact hVal
  · intro hRVal
    have hScalar : res = r := UScalar.eq_of_val_eq (by omega)
    subst hScalar
    rfl

end Proofs.Units.ControllerService.LifecycleInbox
