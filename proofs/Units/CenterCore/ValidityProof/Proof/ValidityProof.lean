import Qedup
import Proofs.Units.CenterCore.ValidityProof.Contract

namespace Proofs.Units.CenterCore.ValidityProof

open Aeneas Aeneas.Std Result
open Extracted.SandproofCenterCore
open Extracted.SandproofCenterCore.model
open Extracted.SandproofCenterCore.validation
open Extracted.SandproofCenterCore.decision

private lemma checked_add_u64_is_some_iff (a b : Std.U64) :
    (U64.checked_add a b).isSome = true ↔ a.val + b.val ≤ Std.U64.max := by
  have hSpec := U64.checked_add_bv_spec a b
  cases h : U64.checked_add a b with
  | none =>
    rw [h] at hSpec
    simp only [Option.isSome_none, Bool.false_eq_true, false_iff]
    omega
  | some c =>
    rw [h] at hSpec
    simp only [Option.isSome_some, true_iff]
    omega

private lemma checked_add_u64_some_val {a b c : Std.U64}
    (h : U64.checked_add a b = some c) :
    c.val = a.val + b.val ∧ a.val + b.val ≤ Std.U64.max := by
  have hSpec := U64.checked_add_bv_spec a b
  rw [h] at hSpec
  omega

private lemma from_usize_u16_val (x : Std.U16) :
    (core.convert.num.FromUsizeU16.from x).val = x.val := by
  have : core.convert.num.FromUsizeU16.from x = UScalar.cast .Usize x := rfl
  rw [this]
  scalar_tac

private lemma cast_usize_u32_val (x : Std.U32) :
    (UScalar.cast .Usize x).val = x.val := by
  scalar_tac

private lemma mul_16_1024_ok :
    ∃ i3 : Std.Usize, (16#usize * 1024#usize : Result Std.Usize) = ok i3 ∧ i3.val = 16384 := by
  have h1 : (16#usize : Std.Usize).val * (1024#usize : Std.Usize).val ≤ UScalar.max .Usize := by
    scalar_tac
  have hSpec := UScalar.mul_bv_spec (x := (16#usize : Std.Usize)) (y := (1024#usize : Std.Usize)) h1
  cases hm : (16#usize * 1024#usize : Result Std.Usize) using Result.cases with
  | ret v =>
    rw [hm] at hSpec
    simp at hSpec
    exact ⟨v, rfl, by scalar_tac⟩
  | vis i k => rw [hm] at hSpec; simp at hSpec
  | div => rw [hm] at hSpec; simp at hSpec

private lemma mul_16k_1024_ok {i3 : Std.Usize} (hi3 : i3.val = 16384) :
    ∃ i4 : Std.Usize, (i3 * 1024#usize : Result Std.Usize) = ok i4 ∧ i4.val = 16 * 1024 * 1024 := by
  have h2 : i3.val * (1024#usize : Std.Usize).val ≤ UScalar.max .Usize := by scalar_tac
  have hSpec := UScalar.mul_bv_spec (x := i3) (y := (1024#usize : Std.Usize)) h2
  cases hm : (i3 * 1024#usize : Result Std.Usize) using Result.cases with
  | ret v =>
    rw [hm] at hSpec
    simp at hSpec
    exact ⟨v, rfl, by scalar_tac⟩
  | vis i k => rw [hm] at hSpec; simp at hSpec
  | div => rw [hm] at hSpec; simp at hSpec

@[qedup.proof of := CheckCenterBoundsSound]
theorem check_center_bounds_sound_ok : CheckCenterBoundsSound := by
  intro b platform_positive nodes_len tenants_len sandboxes_len required_bytes
    operation_highwater future_live
  constructor
  · intro hOk
    unfold check_center_bounds at hOk
    simp only [lift, bind_tc_ok, core.option.Option.is_some] at hOk
    by_cases h1 : b.max_nodes < 1#u16; · simp [h1] at hOk
    rw [if_neg h1] at hOk
    by_cases h2 : b.max_nodes > 256#u16; · simp [h2] at hOk
    rw [if_neg h2] at hOk
    by_cases h3 : b.max_templates_per_node < 1#u16; · simp [h3] at hOk
    rw [if_neg h3] at hOk
    by_cases h4 : b.max_templates_per_node > 1024#u16; · simp [h4] at hOk
    rw [if_neg h4] at hOk
    by_cases h5 : b.max_sandboxes < 1#u16; · simp [h5] at hOk
    rw [if_neg h5] at hOk
    by_cases h6 : b.max_sandboxes > 4096#u16; · simp [h6] at hOk
    rw [if_neg h6] at hOk
    by_cases h7 : b.operations_per_sandbox < 3#u16; · simp [h7] at hOk
    rw [if_neg h7] at hOk
    by_cases h8 : b.operations_per_sandbox > 128#u16; · simp [h8] at hOk
    rw [if_neg h8] at hOk
    by_cases h9 : b.max_options_bytes < 1#u32; · simp [h9] at hOk
    rw [if_neg h9] at hOk
    by_cases h10 : b.max_options_bytes > 65536#u32; · simp [h10] at hOk
    rw [if_neg h10] at hOk
    by_cases h11 : b.result_retention_ms = 0#u64; · simp [h11] at hOk
    rw [if_neg h11] at hOk
    cases platform_positive; · simp at hOk
    simp only [↓reduceIte] at hOk
    by_cases h13 : nodes_len = 0#usize; · simp [h13] at hOk
    rw [if_neg h13] at hOk
    by_cases h14 : nodes_len > core.convert.num.FromUsizeU16.from b.max_nodes; · simp [h14] at hOk
    rw [if_neg h14] at hOk
    by_cases h15 : tenants_len = 0#usize; · simp [h15] at hOk
    rw [if_neg h15] at hOk
    by_cases h16 : tenants_len > core.convert.num.FromUsizeU16.from b.max_sandboxes; · simp [h16] at hOk
    rw [if_neg h16] at hOk
    by_cases h17 : sandboxes_len > core.convert.num.FromUsizeU16.from b.max_sandboxes; · simp [h17] at hOk
    rw [if_neg h17] at hOk
    rcases mul_16_1024_ok with ⟨vA, hA, hvA⟩
    rcases mul_16k_1024_ok hvA with ⟨r16m, hr16m, hr16m_val⟩
    rw [hA, bind_tc_ok, hr16m, bind_tc_ok] at hOk
    by_cases h18 : required_bytes > r16m; · simp [h18] at hOk
    rw [if_neg h18] at hOk
    simp only [ok.injEq] at hOk
    have hHw := (checked_add_u64_is_some_iff operation_highwater future_live).mp hOk
    have hCastNodes := from_usize_u16_val b.max_nodes
    have hCastSb := from_usize_u16_val b.max_sandboxes
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, rfl, ?_, ?_, ?_, ?_, ?_, ?_, hHw⟩
    all_goals scalar_tac
  · rintro ⟨h1a, h1b, h2a, h2b, h3a, h3b, h4a, h4b, h5a, h5b, hRet, hPlat, hN0, hNb, hT0, hTb,
      hSb, hReq, hHw⟩
    subst hPlat
    have hCastNodes := from_usize_u16_val b.max_nodes
    have hCastSb := from_usize_u16_val b.max_sandboxes
    rcases mul_16_1024_ok with ⟨vA, hA, hvA⟩
    rcases mul_16k_1024_ok hvA with ⟨r16m, hr16m, hr16m_val⟩
    have hSome := (checked_add_u64_is_some_iff operation_highwater future_live).mpr hHw
    have hn1 : ¬(b.max_nodes < 1#u16) := by scalar_tac
    have hn2 : ¬(b.max_nodes > 256#u16) := by scalar_tac
    have hn3 : ¬(b.max_templates_per_node < 1#u16) := by scalar_tac
    have hn4 : ¬(b.max_templates_per_node > 1024#u16) := by scalar_tac
    have hn5 : ¬(b.max_sandboxes < 1#u16) := by scalar_tac
    have hn6 : ¬(b.max_sandboxes > 4096#u16) := by scalar_tac
    have hn7 : ¬(b.operations_per_sandbox < 3#u16) := by scalar_tac
    have hn8 : ¬(b.operations_per_sandbox > 128#u16) := by scalar_tac
    have hn9 : ¬(b.max_options_bytes < 1#u32) := by scalar_tac
    have hn10 : ¬(b.max_options_bytes > 65536#u32) := by scalar_tac
    have hn11 : b.result_retention_ms ≠ 0#u64 := by
      intro h0
      have : b.result_retention_ms.val = 0 := congrArg UScalar.val h0
      omega
    have hn13 : nodes_len ≠ 0#usize := by
      intro h0
      have : nodes_len.val = 0 := congrArg UScalar.val h0
      omega
    have hn14 : ¬(nodes_len > core.convert.num.FromUsizeU16.from b.max_nodes) := by scalar_tac
    have hn15 : tenants_len ≠ 0#usize := by
      intro h0
      have : tenants_len.val = 0 := congrArg UScalar.val h0
      omega
    have hn16 : ¬(tenants_len > core.convert.num.FromUsizeU16.from b.max_sandboxes) := by scalar_tac
    have hn17 : ¬(sandboxes_len > core.convert.num.FromUsizeU16.from b.max_sandboxes) := by scalar_tac
    have hn18 : ¬(required_bytes > r16m) := by scalar_tac
    unfold check_center_bounds
    simp only [lift, bind_tc_ok, core.option.Option.is_some,
      hn1, hn2, hn3, hn4, hn5, hn6, hn7, hn8, hn9, hn10, hn11, hn13, hn14, hn15, hn16, hn17,
      hA, hr16m, hn18, hSome, ↓reduceIte]

@[qedup.proof of := CheckCenterBoundsRejectsHighwaterOverflow]
theorem check_center_bounds_rejects_highwater_overflow_ok :
    CheckCenterBoundsRejectsHighwaterOverflow := by
  intro b platform_positive nodes_len tenants_len sandboxes_len required_bytes
    operation_highwater future_live hOver
  unfold check_center_bounds
  simp only [lift, bind_tc_ok, core.option.Option.is_some]
  have hNone : (U64.checked_add operation_highwater future_live).isSome = false := by
    cases h : (U64.checked_add operation_highwater future_live).isSome
    · rfl
    · have := (checked_add_u64_is_some_iff operation_highwater future_live).mp h
      omega
  by_cases h1 : b.max_nodes < 1#u16; · simp [h1]
  rw [if_neg h1]
  by_cases h2 : b.max_nodes > 256#u16; · simp [h2]
  rw [if_neg h2]
  by_cases h3 : b.max_templates_per_node < 1#u16; · simp [h3]
  rw [if_neg h3]
  by_cases h4 : b.max_templates_per_node > 1024#u16; · simp [h4]
  rw [if_neg h4]
  by_cases h5 : b.max_sandboxes < 1#u16; · simp [h5]
  rw [if_neg h5]
  by_cases h6 : b.max_sandboxes > 4096#u16; · simp [h6]
  rw [if_neg h6]
  by_cases h7 : b.operations_per_sandbox < 3#u16; · simp [h7]
  rw [if_neg h7]
  by_cases h8 : b.operations_per_sandbox > 128#u16; · simp [h8]
  rw [if_neg h8]
  by_cases h9 : b.max_options_bytes < 1#u32; · simp [h9]
  rw [if_neg h9]
  by_cases h10 : b.max_options_bytes > 65536#u32; · simp [h10]
  rw [if_neg h10]
  by_cases h11 : b.result_retention_ms = 0#u64; · simp [h11]
  rw [if_neg h11]
  cases platform_positive; · simp
  simp only [↓reduceIte]
  by_cases h13 : nodes_len = 0#usize; · simp [h13]
  rw [if_neg h13]
  by_cases h14 : nodes_len > core.convert.num.FromUsizeU16.from b.max_nodes; · simp [h14]
  rw [if_neg h14]
  by_cases h15 : tenants_len = 0#usize; · simp [h15]
  rw [if_neg h15]
  by_cases h16 : tenants_len > core.convert.num.FromUsizeU16.from b.max_sandboxes; · simp [h16]
  rw [if_neg h16]
  by_cases h17 : sandboxes_len > core.convert.num.FromUsizeU16.from b.max_sandboxes; · simp [h17]
  rw [if_neg h17]
  rcases mul_16_1024_ok with ⟨vA, hA, hvA⟩
  rcases mul_16k_1024_ok hvA with ⟨r16m, hr16m, _⟩
  rw [hA, bind_tc_ok, hr16m, bind_tc_ok]
  by_cases h18 : required_bytes > r16m <;> simp [h18, hNone]

@[qedup.proof of := CheckAllocationInputGuards]
theorem check_allocation_input_guards_ok : CheckAllocationInputGuards := by
  intro state_valid create_valid options_len max_options_bytes startup_deadline_ms
    now_ms sandboxes_len max_sandboxes
  have hCastOpt := cast_usize_u32_val max_options_bytes
  have hCastSb := from_usize_u16_val max_sandboxes
  refine ⟨?_, ?_, ?_⟩
  · intro hBad
    unfold check_allocation_input
    simp only [lift, bind_tc_ok]
    rcases hBad with hS | hC | hOpt | hD
    · simp [hS]
    · cases state_valid <;> simp [hC]
    · cases state_valid
      · simp
      · cases create_valid
        · simp
        · have hO : options_len > UScalar.cast .Usize max_options_bytes := by scalar_tac
          simp [hO]
    · cases state_valid
      · simp
      · cases create_valid
        · simp
        · simp only [↓reduceIte]
          by_cases hO : options_len > UScalar.cast .Usize max_options_bytes
          · rw [if_pos hO]
          · rw [if_neg hO, if_pos hD]
  · intro ⟨hS, hC, hOpt, hDead, hFull⟩
    unfold check_allocation_input
    simp only [hS, hC, lift, bind_tc_ok, ↓reduceIte]
    have hNoOpt : ¬(options_len > UScalar.cast .Usize max_options_bytes) := by scalar_tac
    have hGe : sandboxes_len ≥ core.convert.num.FromUsizeU16.from max_sandboxes := by scalar_tac
    rw [if_neg hNoOpt, if_neg hDead, if_pos hGe]
  · constructor
    · intro hOk
      unfold check_allocation_input at hOk
      simp only [lift, bind_tc_ok] at hOk
      cases state_valid
      · simp at hOk
      · cases create_valid
        · simp at hOk
        · simp only [↓reduceIte] at hOk
          by_cases hO : options_len > UScalar.cast .Usize max_options_bytes
          · simp [hO] at hOk
          · rw [if_neg hO] at hOk
            by_cases hD : startup_deadline_ms ≤ now_ms
            · simp [hD] at hOk
            · rw [if_neg hD] at hOk
              by_cases hFull : sandboxes_len ≥ core.convert.num.FromUsizeU16.from max_sandboxes
              · simp [hFull] at hOk
              · exact ⟨rfl, rfl, by scalar_tac, by scalar_tac, by scalar_tac⟩
    · rintro ⟨hS, hC, hOpt, hDead, hSpace⟩
      subst hS hC
      unfold check_allocation_input
      simp only [lift, bind_tc_ok, ↓reduceIte]
      have hNoOpt : ¬(options_len > UScalar.cast .Usize max_options_bytes) := by scalar_tac
      have hNotDead : ¬(startup_deadline_ms ≤ now_ms) := by scalar_tac
      have hNotFull : ¬(sandboxes_len ≥ core.convert.num.FromUsizeU16.from max_sandboxes) := by
        scalar_tac
      simp [hNoOpt, hNotDead, hNotFull]

@[qedup.proof of := ReserveAllocationNumbersMonotoneAndSafe]
theorem reserve_allocation_numbers_monotone_and_safe_ok :
    ReserveAllocationNumbersMonotoneAndSafe := by
  intro shw ohw live
  have hOne : (1#u64 : Std.U64).val = 1 := rfl
  constructor
  · intro snum onum
    constructor
    · intro hOk
      unfold reserve_allocation_numbers at hOk
      simp only [lift, bind_tc_ok, core.option.Option.ok_or,
        core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
        core.convert.FromSame.from, core.option.Option.is_none] at hOk
      cases h1 : U64.checked_add shw 1#u64 with
      | none => simp [h1] at hOk
      | some v1 =>
        rw [h1] at hOk
        simp only [bind_tc_ok] at hOk
        cases h2 : U64.checked_add ohw 1#u64 with
        | none => simp [h2] at hOk
        | some v2 =>
          rw [h2] at hOk
          simp only [bind_tc_ok] at hOk
          cases h3 : U64.checked_add live 1#u64 with
          | none => simp [h3] at hOk
          | some v3 =>
            rw [h3] at hOk
            simp only [bind_tc_ok] at hOk
            cases h4 : U64.checked_add v2 v3 with
            | none => simp [h4] at hOk
            | some v4 =>
              rw [h4] at hOk
              simp only [Option.isNone_some, Bool.false_eq_true, ↓reduceIte, ok.injEq,
                core.result.Result.Ok.injEq, Prod.mk.injEq] at hOk
              rcases hOk with ⟨rfl, rfl⟩
              have hv1 := (checked_add_u64_some_val h1).1
              have hv2 := (checked_add_u64_some_val h2).1
              have hv3 := (checked_add_u64_some_val h3).1
              have hv4 := (checked_add_u64_some_val h4).2
              refine ⟨by omega, by omega, by omega⟩
    · rintro ⟨hs, ho, hsum⟩
      have h1_is := (checked_add_u64_is_some_iff shw 1#u64).mpr (by scalar_tac)
      have h2_is := (checked_add_u64_is_some_iff ohw 1#u64).mpr (by scalar_tac)
      have h3_is := (checked_add_u64_is_some_iff live 1#u64).mpr (by scalar_tac)
      unfold reserve_allocation_numbers
      simp only [lift, bind_tc_ok, core.option.Option.ok_or,
        core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
        core.convert.FromSame.from, core.option.Option.is_none]
      cases h1 : U64.checked_add shw 1#u64 with
      | none => simp [h1] at h1_is
      | some v1 =>
        have hv1_val := (checked_add_u64_some_val h1).1
        cases h2 : U64.checked_add ohw 1#u64 with
        | none => simp [h2] at h2_is
        | some v2 =>
          have hv2_val := (checked_add_u64_some_val h2).1
          cases h3 : U64.checked_add live 1#u64 with
          | none => simp [h3] at h3_is
          | some v3 =>
            have hv3_val := (checked_add_u64_some_val h3).1
            have h4_is := (checked_add_u64_is_some_iff v2 v3).mpr (by scalar_tac)
            cases h4 : U64.checked_add v2 v3 with
            | none => simp [h4] at h4_is
            | some v4 =>
              have hv1 : v1 = snum := UScalar.eq_of_val_eq (by scalar_tac)
              have hv2 : v2 = onum := UScalar.eq_of_val_eq (by scalar_tac)
              subst hv1; subst hv2
              simp [h1, h2, h3, h4, bind_tc_ok]
  · constructor
    · intro hErr
      unfold reserve_allocation_numbers at hErr
      simp only [lift, bind_tc_ok, core.option.Option.ok_or,
        core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
        core.convert.FromSame.from, core.option.Option.is_none] at hErr
      have hSpec1 := U64.checked_add_bv_spec shw 1#u64
      cases h1 : U64.checked_add shw 1#u64 with
      | none => rw [h1] at hSpec1; exact Or.inl (by omega)
      | some v1 =>
        rw [h1] at hSpec1 hErr
        simp only [bind_tc_ok] at hErr
        have hSpec2 := U64.checked_add_bv_spec ohw 1#u64
        cases h2 : U64.checked_add ohw 1#u64 with
        | none => rw [h2] at hSpec2; exact Or.inr (Or.inl (by omega))
        | some v2 =>
          rw [h2] at hSpec2 hErr
          simp only [bind_tc_ok] at hErr
          have hSpec3 := U64.checked_add_bv_spec live 1#u64
          cases h3 : U64.checked_add live 1#u64 with
          | none => rw [h3] at hSpec3; exact Or.inr (Or.inr (by omega))
          | some v3 =>
            rw [h3] at hSpec3 hErr
            simp only [bind_tc_ok] at hErr
            have hSpec4 := U64.checked_add_bv_spec v2 v3
            cases h4 : U64.checked_add v2 v3 with
            | none => rw [h4] at hSpec4; exact Or.inr (Or.inr (by omega))
            | some v4 => simp [h4] at hErr
    · intro hOver
      unfold reserve_allocation_numbers
      simp only [lift, bind_tc_ok, core.option.Option.ok_or,
        core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
        core.convert.FromSame.from, core.option.Option.is_none]
      have hSpec1 := U64.checked_add_bv_spec shw 1#u64
      cases h1 : U64.checked_add shw 1#u64 with
      | none => simp
      | some v1 =>
        rw [h1] at hSpec1
        simp only [bind_tc_ok]
        have hSpec2 := U64.checked_add_bv_spec ohw 1#u64
        cases h2 : U64.checked_add ohw 1#u64 with
        | none => simp
        | some v2 =>
          rw [h2] at hSpec2
          simp only [bind_tc_ok]
          have hSpec3 := U64.checked_add_bv_spec live 1#u64
          cases h3 : U64.checked_add live 1#u64 with
          | none => simp
          | some v3 =>
            rw [h3] at hSpec3
            simp only [bind_tc_ok]
            have hSpec4 := U64.checked_add_bv_spec v2 v3
            cases h4 : U64.checked_add v2 v3 with
            | none => simp
            | some v4 =>
              rw [h4] at hSpec4
              rcases hOver with hO | hO | hO <;> omega

private lemma check_node_entry_valid_is_ok
    (deployment_matches node_id_unique limit_positive : Bool)
    (retention_slots max_sandboxes : Std.U16)
    (templates_len : Std.Usize) (max_templates_per_node : Std.U16)
    (templates_unique protocol_matches accepting reserved_fits_limit : Bool) :
    ∃ b : Bool,
      check_node_entry_valid deployment_matches node_id_unique limit_positive
        retention_slots max_sandboxes templates_len max_templates_per_node
        templates_unique protocol_matches accepting reserved_fits_limit = ok b := by
  unfold check_node_entry_valid
  simp only [lift, bind_tc_ok]
  cases deployment_matches; · exact ⟨false, rfl⟩
  cases node_id_unique; · exact ⟨false, rfl⟩
  cases limit_positive; · exact ⟨false, rfl⟩
  by_cases h1 : retention_slots != 0#u16
  · rw [if_pos h1]
    by_cases h2 : retention_slots <= max_sandboxes
    · rw [if_pos h2]
      by_cases h3 : templates_len <= core.convert.num.FromUsizeU16.from max_templates_per_node
      · rw [if_pos h3]
        cases templates_unique; · exact ⟨false, rfl⟩
        cases protocol_matches
        · cases accepting
          · exact ⟨reserved_fits_limit, rfl⟩
          · exact ⟨false, rfl⟩
        · exact ⟨reserved_fits_limit, rfl⟩
      · rw [if_neg h3]; exact ⟨false, rfl⟩
    · rw [if_neg h2]; exact ⟨false, rfl⟩
  · rw [if_neg h1]; exact ⟨false, rfl⟩

@[qedup.proof of := CheckNodeEntryValidIff]
theorem check_node_entry_valid_iff_ok : CheckNodeEntryValidIff := by
  intro deployment_matches node_id_unique limit_positive retention_slots max_sandboxes
    templates_len max_templates_per_node templates_unique protocol_matches accepting
    reserved_fits_limit
  unfold check_node_entry_valid
  simp only [lift, bind_tc_ok]
  have hCast := from_usize_u16_val max_templates_per_node
  cases deployment_matches; · simp
  cases node_id_unique; · simp
  cases limit_positive; · simp
  simp only [↓reduceIte]
  by_cases hRet0 : retention_slots != 0#u16
  · rw [if_pos hRet0]
    by_cases hRetMax : retention_slots <= max_sandboxes
    · rw [if_pos hRetMax]
      by_cases hTplLen : templates_len <= core.convert.num.FromUsizeU16.from max_templates_per_node
      · rw [if_pos hTplLen]
        cases templates_unique
        · simp
        cases protocol_matches <;> cases accepting <;> cases reserved_fits_limit <;>
          simp <;> scalar_tac
      · rw [if_neg hTplLen]
        simp only [ok.injEq, Bool.false_eq_true, false_iff, not_and]
        intro _ _ _ _ _ hLe
        scalar_tac
    · rw [if_neg hRetMax]
      simp only [ok.injEq, Bool.false_eq_true, false_iff, not_and]
      intro _ _ _ _ hLe
      scalar_tac
  · rw [if_neg hRet0]
    simp only [ok.injEq, Bool.false_eq_true, false_iff, not_and]
    intro _ _ _ hPos
    scalar_tac

@[qedup.proof of := CheckNodeEntryValidFailClosed]
theorem check_node_entry_valid_fail_closed_ok : CheckNodeEntryValidFailClosed := by
  intro deployment_matches node_id_unique limit_positive retention_slots max_sandboxes
    templates_len max_templates_per_node templates_unique protocol_matches accepting
    reserved_fits_limit hBad
  rcases check_node_entry_valid_is_ok deployment_matches node_id_unique limit_positive
    retention_slots max_sandboxes templates_len max_templates_per_node
    templates_unique protocol_matches accepting reserved_fits_limit with ⟨b, hb⟩
  rw [hb]
  cases b
  · rfl
  · exfalso
    have hOk := (check_node_entry_valid_iff_ok deployment_matches node_id_unique limit_positive
      retention_slots max_sandboxes templates_len max_templates_per_node
      templates_unique protocol_matches accepting reserved_fits_limit).mp hb
    rcases hOk with ⟨h1, h2, h3, h4, h5, h6, h7, h8, h9⟩
    rcases hBad with h | h | h | h | h | h | h | ⟨hp, ha⟩ | h
    · exact absurd h1 (by simp [h])
    · exact absurd h2 (by simp [h])
    · exact absurd h3 (by simp [h])
    · omega
    · omega
    · omega
    · exact absurd h7 (by simp [h])
    · rcases h8 with h8a | h8b <;> simp_all
    · exact absurd h9 (by simp [h])

@[qedup.proof of := CheckTenantEntryValidIff]
theorem check_tenant_entry_valid_iff_ok : CheckTenantEntryValidIff := by
  intro limit_positive tenant_unique reserved_fits_limit
  unfold check_tenant_entry_valid
  cases limit_positive <;> cases tenant_unique <;> cases reserved_fits_limit <;> simp

@[qedup.proof of := CheckStateValidityGatesIff]
theorem check_state_validity_gates_iff_ok : CheckStateValidityGatesIff := by
  intro bounds_ok lanes_ok nodes_ok tenants_ok platform_fits lifecycle_ok
  unfold check_state_validity_gates
  cases bounds_ok; · simp
  cases lanes_ok; · simp
  cases nodes_ok; · simp
  cases tenants_ok; · simp
  cases platform_fits <;> cases lifecycle_ok <;> simp

@[qedup.proof of := CheckStateValidityGatesFailClosed]
theorem check_state_validity_gates_fail_closed_ok : CheckStateValidityGatesFailClosed := by
  intro bounds_ok lanes_ok nodes_ok tenants_ok platform_fits lifecycle_ok hBad
  unfold check_state_validity_gates
  rcases hBad with h | h | h | h | h | h
  · simp [h]
  · cases bounds_ok <;> simp [h]
  · cases bounds_ok <;> cases lanes_ok <;> simp [h]
  · cases bounds_ok <;> cases lanes_ok <;> cases nodes_ok <;> simp [h]
  · cases bounds_ok <;> cases lanes_ok <;> cases nodes_ok <;> cases tenants_ok <;> simp [h]
  · cases bounds_ok <;> cases lanes_ok <;> cases nodes_ok <;>
      cases tenants_ok <;> cases platform_fits <;> simp [h]

@[qedup.proof of := CheckAllocationQuotasEnforced]
theorem check_allocation_quotas_enforced_ok : CheckAllocationQuotasEnforced := by
  intro platform_fits tenant_fits
  unfold check_allocation_quotas
  cases platform_fits <;> cases tenant_fits <;> simp

@[qedup.proof of := CheckNodeCandidateReadyIff]
theorem check_node_candidate_ready_iff_ok : CheckNodeCandidateReadyIff := by
  intro required_matches role_matches accepting healthy_until_ms now_ms
    protocol_matches has_template
  unfold check_node_candidate_ready
  cases required_matches; · simp
  cases role_matches; · simp
  cases accepting; · simp
  simp only [↓reduceIte]
  by_cases hH : healthy_until_ms > now_ms
  · rw [if_pos hH]
    (cases protocol_matches <;> cases has_template <;> simp); scalar_tac
  · rw [if_neg hH]
    simp only [ok.injEq, Bool.false_eq_true, false_iff, not_and]
    intro _ _ _ hLt
    scalar_tac

@[qedup.proof of := CheckNodeCandidateReadyRejectsStaleOrUnready]
theorem check_node_candidate_ready_rejects_stale_or_unready_ok :
    CheckNodeCandidateReadyRejectsStaleOrUnready := by
  intro required_matches role_matches accepting healthy_until_ms now_ms
    protocol_matches has_template hBad
  unfold check_node_candidate_ready
  rcases hBad with h | h | h | h | h | h
  · simp [h]
  · cases required_matches <;> simp [h]
  · cases required_matches <;> cases role_matches <;> simp [h]
  · have hNot : ¬(healthy_until_ms > now_ms) := by scalar_tac
    cases required_matches <;> cases role_matches <;> cases accepting <;> simp [hNot]
  · cases required_matches <;> cases role_matches <;> cases accepting <;>
      by_cases hH : healthy_until_ms > now_ms <;> simp [h, hH]
  · cases required_matches <;> cases role_matches <;> cases accepting <;>
      by_cases hH : healthy_until_ms > now_ms <;> cases protocol_matches <;> simp [h, hH]

@[qedup.proof of := CheckNodeCandidateEligibleIff]
theorem check_node_candidate_eligible_iff_ok : CheckNodeCandidateEligibleIff := by
  intro registered_ready has_lane fits_free reserved_fits_limit
  unfold check_node_candidate_eligible
  cases registered_ready; · simp
  cases has_lane; · simp
  cases fits_free <;> cases reserved_fits_limit <;> simp

@[qedup.proof of := DecideSelectNodeEmptyErrorClassification]
theorem decide_select_node_empty_error_classification_ok :
    DecideSelectNodeEmptyErrorClassification := by
  intro any_available
  unfold decide_select_node_empty_error
  cases any_available <;> simp

end Proofs.Units.CenterCore.ValidityProof
