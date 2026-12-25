import Qedup
import Proofs.Units.CenterCore.LifecycleState.Contract

namespace Proofs.Units.CenterCore.LifecycleState

open Aeneas Aeneas.Std Result
open Extracted.SandproofCenterCore
open Extracted.SandproofCenterCore.model
open Extracted.SandproofCenterCore.lifecycle
open Extracted.SandproofCenterCore.lifecycle.validation
open Extracted.SandproofCenterCore.lifecycle.renewal
open Extracted.SandproofCenterCore.lifecycle.resume
open Extracted.SandproofCenterCore.lifecycle.unloaded

private lemma u64_le_cmax (x : Std.U64) : x.val ≤ UScalar.cMax .U64 := by
  have hx := x.hBounds
  simp only [UScalarTy.numBits] at hx
  simp only [UScalar.cMax, UScalar.rMax, U64.rMax]
  omega

private lemma from_u64_to_u128_val (x : Std.U64) :
    (core.convert.num.FromU128U64.from x).val = x.val := by
  have hx := x.hBounds
  simp only [UScalarTy.numBits] at hx
  simp only [core.convert.num.FromU128U64.from, UScalar.val]
  rw [BitVec.toNat_setWidth, UScalar.bv_toNat]
  simp only [UScalarTy.numBits]
  exact Nat.mod_eq_of_lt (by omega)

private lemma u64_of_nat_val (n : ℕ) (h : n ≤ UScalar.cMax .U64) :
    (Std.U64.ofNat n h).val = n := by
  simp only [Std.U64.ofNat, UScalar.ofNat, UScalar.ofNatCore, UScalar.val]
  rfl

private lemma u128_tryMk_of_le (n : ℕ) (h : n ≤ UScalar.cMax .U128) :
    ∃ z : Std.U128, UScalar.tryMk .U128 n = ok z ∧ z.val = n := by
  have hlt : n < 2 ^ 128 := by
    simp only [UScalar.cMax, UScalar.rMax, U128.rMax] at h
    omega
  have hlt' : n < 340282366920938463463374607431768211456 := hlt
  refine ⟨UScalar.ofNatCore n (by simpa [UScalar.max, UScalar.rMax, U128.rMax] using hlt), ?_, ?_⟩
  · simp [UScalar.tryMk, UScalar.tryMkOpt, hlt', ofOption]
  · simp only [UScalar.val, UScalar.ofNatCore]
    rfl

private lemma normalized_renewal_end_val (now_ms seconds maximum_ms : Std.U64) :
    ∃ res : Std.U64,
      normalized_renewal_end now_ms seconds maximum_ms = ok res ∧
      res.val = min (now_ms.val + seconds.val * 1000) maximum_ms.val := by
  unfold normalized_renewal_end
  simp only [lift, bind_tc_ok]
  set i := core.convert.num.FromU128U64.from now_ms
  set i1 := core.convert.num.FromU128U64.from seconds
  set i3 := core.convert.num.FromU128U64.from maximum_ms
  have hi_val : i.val = now_ms.val := from_u64_to_u128_val now_ms
  have hi1_val : i1.val = seconds.val := from_u64_to_u128_val seconds
  have hi3_val : i3.val = maximum_ms.val := from_u64_to_u128_val maximum_ms
  have hnow := u64_le_cmax now_ms
  have hsec := u64_le_cmax seconds
  have hmax := u64_le_cmax maximum_ms
  have h1000 : (1000#u128).val = 1000 := rfl
  have hmul_bound : i1.val * (1000#u128).val ≤ UScalar.cMax .U128 := by
    simp only [UScalar.cMax, UScalar.rMax, U128.rMax, U64.rMax] at hsec ⊢
    rw [hi1_val, h1000]
    omega
  have hmul : ∃ i2 : Std.U128, i1 * 1000#u128 = ok i2 ∧ i2.val = i1.val * (1000#u128).val := by
    change ∃ i2 : Std.U128, UScalar.mul i1 1000#u128 = ok i2 ∧ i2.val = i1.val * (1000#u128).val
    simp only [UScalar.mul]
    exact u128_tryMk_of_le (i1.val * (1000#u128).val) hmul_bound
  rcases hmul with ⟨i2, hi2_eq, hi2_val⟩
  have hadd_bound : i.val + i2.val ≤ UScalar.cMax .U128 := by
    simp only [UScalar.cMax, UScalar.rMax, U128.rMax, U64.rMax] at hnow hsec ⊢
    rw [hi_val, hi2_val, hi1_val, h1000]
    omega
  have hadd : ∃ req : Std.U128, i + i2 = ok req ∧ req.val = i.val + i2.val := by
    change ∃ req : Std.U128, UScalar.add i i2 = ok req ∧ req.val = i.val + i2.val
    simp only [UScalar.add]
    exact u128_tryMk_of_le (i.val + i2.val) hadd_bound
  rcases hadd with ⟨req, hreq_eq, hreq_val⟩
  have hreq_eq_nat : req.val = now_ms.val + seconds.val * 1000 := by
    rw [hreq_val, hi_val, hi2_val, hi1_val, h1000]
  rw [hi2_eq, bind_tc_ok, hreq_eq, bind_tc_ok]
  simp only [
    core.cmp.Ord.min.trait_default,
    core.cmp.Ord.min.default,
    core.cmp.Ord.min_body,
    liftFun2,
    core.cmp.impls.PartialOrdU128.lt,
    bind_tc_ok]
  split_ifs with hlt
  · have hlt_val : maximum_ms.val < now_ms.val + seconds.val * 1000 := by
      simp only [decide_eq_true_eq] at hlt
      omega
    have hle : i3.val ≤ UScalar.cMax .U64 := by
      rw [hi3_val]
      exact hmax
    simp only [U64.Insts.CoreConvertTryFromU128TryFromIntError.try_from, hle, ↓reduceDIte,
      bind_tc_ok]
    refine ⟨Std.U64.ofNat i3.val hle, rfl, ?_⟩
    rw [u64_of_nat_val i3.val hle, hi3_val]
    omega
  · have hreq_le : now_ms.val + seconds.val * 1000 ≤ maximum_ms.val := by
      simp only [decide_eq_true_eq] at hlt
      omega
    have hle : req.val ≤ UScalar.cMax .U64 := by
      omega
    simp only [U64.Insts.CoreConvertTryFromU128TryFromIntError.try_from, hle, ↓reduceDIte,
      bind_tc_ok]
    refine ⟨Std.U64.ofNat req.val hle, rfl, ?_⟩
    rw [u64_of_nat_val req.val hle, hreq_eq_nat]
    omega

private lemma hcast_i64_to_u64_val (x : Std.I64) (hx : 0 ≤ x.val) :
    (IScalar.hcast .U64 x).val = Int.toNat x.val := by
  have h := IScalar.hcast_inBounds_spec .U64 x ⟨hx, by scalar_tac⟩
  simp only [lift, WP.spec_ok] at h
  omega

private lemma cast_usize_u32_val (x : Std.U32) :
    (UScalar.cast .Usize x).val = x.val := by
  scalar_tac

@[qedup.proof of := ValidPredecessorEffectiveEndExact]
theorem valid_predecessor_effective_end_exact_ok :
    ValidPredecessorEffectiveEndExact := by
  intro previous_end prior_started_at_ms prior_end_at_ms prior_max_end_at_ms
    expected_version previous_accepted_version
  unfold valid_predecessor_effective_end
  constructor
  · intro hOk
    by_cases h1 : previous_end > prior_started_at_ms
    · rw [if_pos h1] at hOk
      by_cases h2 : previous_end <= prior_max_end_at_ms
      · rw [if_pos h2] at hOk
        by_cases h3 : expected_version != previous_accepted_version
        · have hNe : expected_version ≠ previous_accepted_version := by
            simp only [bne_iff_ne] at h3
            exact h3
          exact ⟨by scalar_tac, by scalar_tac, Or.inl hNe⟩
        · rw [if_neg h3] at hOk
          simp only [ok.injEq, decide_eq_true_eq] at hOk
          exact ⟨by scalar_tac, by scalar_tac, Or.inr hOk⟩
      · rw [if_neg h2] at hOk; simp at hOk
    · rw [if_neg h1] at hOk; simp at hOk
  · rintro ⟨h1, h2, h3⟩
    have h1' : previous_end > prior_started_at_ms := by scalar_tac
    have h2' : previous_end <= prior_max_end_at_ms := by scalar_tac
    rw [if_pos h1', if_pos h2']
    rcases h3 with hNe | hEq
    · have hBne : expected_version != previous_accepted_version := by
        simp only [bne_iff_ne]
        exact hNe
      rw [if_pos hBne]
    · subst hEq
      simp

@[qedup.proof of := ValidUnloadObservationLifetimeExact]
theorem valid_unload_observation_lifetime_exact_ok :
    ValidUnloadObservationLifetimeExact := by
  intro prior previous_end
  refine ⟨?_, ?_, ?_⟩
  · rfl
  · intro facts
    simp only [valid_unload_observation_lifetime]
    constructor
    · intro hOk
      by_cases h1 : facts.started_at_ms = prior.started_at_ms
      · rw [if_pos h1] at hOk
        by_cases h2 : facts.end_at_ms = previous_end
        · rw [if_pos h2] at hOk
          by_cases h3 : facts.max_end_at_ms = prior.max_end_at_ms
          · rw [if_pos h3] at hOk
            simp only [ok.injEq, decide_eq_true_eq] at hOk
            exact ⟨h1, h2, h3, hOk⟩
          · rw [if_neg h3] at hOk; simp at hOk
        · rw [if_neg h2] at hOk; simp at hOk
      · rw [if_neg h1] at hOk; simp at hOk
    · rintro ⟨h1, h2, h3, h4⟩
      simp [h1, h2, h3, h4]
  · intro facts
    simp only [valid_unload_observation_lifetime]
    constructor
    · intro hOk
      by_cases h1 : facts.started_at_ms = prior.started_at_ms
      · rw [if_pos h1] at hOk
        by_cases h2 : facts.end_at_ms = previous_end
        · rw [if_pos h2] at hOk
          by_cases h3 : facts.max_end_at_ms = prior.max_end_at_ms
          · rw [if_pos h3] at hOk
            by_cases h4 : facts.startup_deadline_ms = prior.startup_deadline_ms
            · rw [if_pos h4] at hOk
              by_cases h5 : facts.observed_at_ms >= prior.started_at_ms
              · rw [if_pos h5] at hOk
                simp only [ok.injEq, decide_eq_true_eq] at hOk
                exact ⟨h1, h2, h3, h4, by scalar_tac, by scalar_tac⟩
              · rw [if_neg h5] at hOk; simp at hOk
            · rw [if_neg h4] at hOk; simp at hOk
          · rw [if_neg h3] at hOk; simp at hOk
        · rw [if_neg h2] at hOk; simp at hOk
      · rw [if_neg h1] at hOk; simp at hOk
    · rintro ⟨h1, h2, h3, h4, h5, h6⟩
      have h5' : facts.observed_at_ms >= prior.started_at_ms := by scalar_tac
      have h6' : facts.observed_at_ms < previous_end := by scalar_tac
      simp [h1, h2, h3, h4, h5', h6']

@[qedup.proof of := ValidRenewFollowupCoreExact]
theorem valid_renew_followup_core_exact_ok :
    ValidRenewFollowupCoreExact := by
  intro expected_matches session_matches extend_only actual_extend incarnation_matches
    timeout_secs accepted_at_ms end_at_ms previous_end expected_version
    previous_accepted_version prior terminal_is_none running renewed_facts_ok
  have hIff :
      valid_renew_followup_core expected_matches session_matches extend_only actual_extend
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
            else Int.toNat end_at_ms.val))) := by
    rcases normalized_renewal_end_val accepted_at_ms timeout_secs prior.max_end_at_ms with
      ⟨normEnd, hNormEq, hNormVal⟩
    constructor
    · intro hOk
      unfold valid_renew_followup_core at hOk
      by_cases hNeg : end_at_ms < 0#i64
      · rw [if_pos hNeg] at hOk; simp at hOk
      · rw [if_neg hNeg] at hOk
        have hGe0 : 0 ≤ end_at_ms.val := by scalar_tac
        have hCast := hcast_i64_to_u64_val end_at_ms hGe0
        simp only [lift, bind_tc_ok] at hOk
        set endU := IScalar.hcast .U64 end_at_ms
        have hSplit : ∀ (k : Std.U64 → Result Bool),
            (do let target ← (if extend_only then
                if previous_end >= endU then ok previous_end else ok endU
              else ok endU); k target) = ok true →
            ∃ target : Std.U64,
              target.val = (if extend_only then max previous_end.val (Int.toNat end_at_ms.val)
                else Int.toNat end_at_ms.val) ∧
              k target = ok true := by
          intro k hk
          cases extend_only
          · simp only [Bool.false_eq_true, ↓reduceIte, bind_tc_ok] at hk
            exact ⟨endU, by simp [hCast], hk⟩
          · simp only [↓reduceIte] at hk
            by_cases hCmp : previous_end >= endU
            · rw [if_pos hCmp] at hk
              simp only [bind_tc_ok] at hk
              refine ⟨previous_end, ?_, hk⟩
              simp only [↓reduceIte]
              have : previous_end.val ≥ endU.val := by scalar_tac
              omega
            · rw [if_neg hCmp] at hk
              simp only [bind_tc_ok] at hk
              refine ⟨endU, ?_, hk⟩
              simp only [↓reduceIte]
              have : previous_end.val < endU.val := by scalar_tac
              omega
        rcases hSplit _ hOk with ⟨target, hTargetVal, hOk⟩
        cases expected_matches
        · simp at hOk
        · simp only [↓reduceIte] at hOk
          cases session_matches
          · simp at hOk
          · simp only [↓reduceIte] at hOk
            by_cases hExtEq : extend_only = actual_extend
            · rw [if_pos hExtEq] at hOk
              cases incarnation_matches
              · simp at hOk
              · simp only [↓reduceIte] at hOk
                by_cases hTo : timeout_secs > 0#u64
                · rw [if_pos hTo, hNormEq, bind_tc_ok] at hOk
                  by_cases hEndEq : normEnd = endU
                  · rw [if_pos hEndEq] at hOk
                    by_cases hPrevAcc : previous_end > accepted_at_ms
                    · rw [if_pos hPrevAcc] at hOk
                      cases hPred : valid_predecessor_effective_end previous_end
                        prior.started_at_ms prior.end_at_ms prior.max_end_at_ms
                        expected_version previous_accepted_version with
                      | div => rw [hPred] at hOk; simp at hOk
                      | vis _ _ => rw [hPred] at hOk; simp at hOk
                      | ret b =>
                        rw [hPred] at hOk
                        cases b
                        · simp at hOk
                        · simp only [bind_tc_ok, ↓reduceIte] at hOk
                          have hPredSpec := (valid_predecessor_effective_end_exact_ok
                            previous_end prior.started_at_ms prior.end_at_ms
                            prior.max_end_at_ms expected_version previous_accepted_version).mp
                            hPred
                          by_cases hMaxAcc : prior.max_end_at_ms > accepted_at_ms
                          · rw [if_pos hMaxAcc] at hOk
                            cases terminal_is_none
                            · simp at hOk
                            · simp only [↓reduceIte] at hOk
                              have hMinEq : min (accepted_at_ms.val + timeout_secs.val * 1000)
                                  prior.max_end_at_ms.val = Int.toNat end_at_ms.val := by
                                rw [← hNormVal, ← hCast, hEndEq]
                              refine ⟨rfl, rfl, hExtEq, rfl, by scalar_tac, hGe0, hMinEq,
                                by scalar_tac, hPredSpec.1, hPredSpec.2.1, hPredSpec.2.2,
                                by scalar_tac, rfl, ?_⟩
                              intro facts hRun
                              rw [hRun] at hOk
                              cases renewed_facts_ok
                              · simp at hOk
                              · simp only [↓reduceIte] at hOk
                                by_cases hS : facts.started_at_ms = prior.started_at_ms
                                · rw [if_pos hS] at hOk
                                  by_cases hM : facts.max_end_at_ms = prior.max_end_at_ms
                                  · rw [if_pos hM] at hOk
                                    by_cases hD : facts.startup_deadline_ms =
                                        prior.startup_deadline_ms
                                    · rw [if_pos hD] at hOk
                                      simp only [ok.injEq, decide_eq_true_eq] at hOk
                                      refine ⟨rfl, hS, hM, hD, ?_⟩
                                      rw [hOk, hTargetVal]
                                    · rw [if_neg hD] at hOk; simp at hOk
                                  · rw [if_neg hM] at hOk; simp at hOk
                                · rw [if_neg hS] at hOk; simp at hOk
                          · rw [if_neg hMaxAcc] at hOk; simp at hOk
                    · rw [if_neg hPrevAcc] at hOk; simp at hOk
                  · rw [if_neg hEndEq] at hOk; simp at hOk
                · rw [if_neg hTo] at hOk; simp at hOk
            · rw [if_neg hExtEq] at hOk; simp at hOk
    · rintro ⟨rfl, rfl, hExtEq, rfl, hTo, hGe0, hMinEq, hPrevAcc, hPred1, hPred2, hPred3,
        hMaxAcc, rfl, hRun⟩
      subst hExtEq
      unfold valid_renew_followup_core
      have hNotNeg : ¬(end_at_ms < 0#i64) := by scalar_tac
      have hCast := hcast_i64_to_u64_val end_at_ms hGe0
      have hTo' : timeout_secs > 0#u64 := by scalar_tac
      have hEndEq : normEnd = IScalar.hcast .U64 end_at_ms := by
        apply UScalar.eq_of_val_eq
        omega
      have hPrevAcc' : previous_end > accepted_at_ms := by scalar_tac
      have hMaxAcc' : prior.max_end_at_ms > accepted_at_ms := by scalar_tac
      have hPred : valid_predecessor_effective_end previous_end prior.started_at_ms
          prior.end_at_ms prior.max_end_at_ms expected_version previous_accepted_version =
          ok true :=
        (valid_predecessor_effective_end_exact_ok previous_end prior.started_at_ms
          prior.end_at_ms prior.max_end_at_ms expected_version previous_accepted_version).mpr
          ⟨hPred1, hPred2, hPred3⟩
      rw [if_neg hNotNeg]
      simp only [lift, bind_tc_ok]
      cases running with
      | none =>
        cases extend_only
        · simp [hTo', hNormEq, hEndEq, hPrevAcc', hPred, hMaxAcc']
        · by_cases hCmp : previous_end >= IScalar.hcast .U64 end_at_ms
          · simp [hCmp, hTo', hNormEq, hEndEq, hPrevAcc', hPred, hMaxAcc']
          · simp [hCmp, hTo', hNormEq, hEndEq, hPrevAcc', hPred, hMaxAcc']
      | some facts =>
        rcases hRun facts rfl with ⟨hRf, hS, hM, hD, hEnd⟩
        subst hRf
        cases extend_only
        · simp only [Bool.false_eq_true, ↓reduceIte] at hEnd ⊢
          have hFactEnd : facts.end_at_ms = IScalar.hcast .U64 end_at_ms := by
            apply UScalar.eq_of_val_eq
            omega
          simp [hTo', hNormEq, hEndEq, hPrevAcc', hPred, hMaxAcc', hS, hM, hD, hFactEnd]
        · simp only [↓reduceIte] at hEnd ⊢
          rw [← hCast] at hEnd
          by_cases hCmp : previous_end >= IScalar.hcast .U64 end_at_ms
          · have hCmpVal : previous_end.val ≥ (IScalar.hcast .U64 end_at_ms).val := by scalar_tac
            have hFactEnd : facts.end_at_ms = previous_end := by
              apply UScalar.eq_of_val_eq
              omega
            simp [hCmp, hTo', hNormEq, hEndEq, hPrevAcc', hPred, hMaxAcc', hS, hM, hD, hFactEnd]
          · have hCmpVal : previous_end.val < (IScalar.hcast .U64 end_at_ms).val := by scalar_tac
            have hFactEnd : facts.end_at_ms = IScalar.hcast .U64 end_at_ms := by
              apply UScalar.eq_of_val_eq
              omega
            simp [hCmp, hTo', hNormEq, hEndEq, hPrevAcc', hPred, hMaxAcc', hS, hM, hD, hFactEnd]
  refine ⟨hIff, ?_⟩
  intro facts hExt hRun hOk
  rcases (hIff.mp hOk) with
    ⟨_, _, _, _, _, _, _, _, _, hPrevLe, _, _, _, hFacts⟩
  rcases hFacts facts hRun with ⟨_, _, _, _, hEnd⟩
  rw [hExt] at hEnd
  simp only [↓reduceIte] at hEnd
  omega

@[qedup.proof of := ValidCreateRecordCoreExact]
theorem valid_create_record_core_exact_ok :
    ValidCreateRecordCoreExact := by
  intro position accepted_version has_previous_effective_end expected target_incarnation
    create_valid options_len max_options_bytes parameters_match startup_timeout_ms
    accepted_at_ms startup_deadline_ms has_terminal running_matches
  unfold valid_create_record_core
  have hCast := cast_usize_u32_val max_options_bytes
  have hAddSpec := U64.checked_add_bv_spec accepted_at_ms startup_timeout_ms
  constructor
  · intro hOk
    by_cases hPos : position = 0#usize
    · rw [if_pos hPos] at hOk
      by_cases hVer : accepted_version = 1#u64
      · rw [if_pos hVer] at hOk
        cases has_previous_effective_end <;> simp at hOk
        cases expected with
        | Version _ => simp at hOk
        | Absent =>
          by_cases hInc : target_incarnation = 1#u64
          · rw [if_pos hInc] at hOk
            cases create_valid <;> simp at hOk
            simp only [lift, bind_tc_ok] at hOk
            by_cases hOpt : options_len.val ≤ max_options_bytes.val
            · simp only [hCast, hOpt, ↓reduceIte] at hOk
              cases parameters_match <;> simp at hOk
              by_cases hTo : 0 < startup_timeout_ms.val
              · simp only [hTo, ↓reduceIte] at hOk
                cases hAdd : U64.checked_add accepted_at_ms startup_timeout_ms with
                | none =>
                  rw [hAdd] at hOk
                  simp at hOk
                | some deadline =>
                  rw [hAdd] at hOk hAddSpec
                  simp only [bind_tc_ok, decide_eq_true_eq] at hOk
                  by_cases hEq : deadline = startup_deadline_ms
                  · rw [if_pos hEq] at hOk
                    subst hEq
                    cases has_terminal <;> simp at hOk
                    exact ⟨by scalar_tac, by scalar_tac, rfl, rfl, by scalar_tac, rfl,
                      by scalar_tac, rfl, by scalar_tac, by omega, by scalar_tac, rfl, hOk⟩
                  · rw [if_neg hEq] at hOk; simp at hOk
              · simp [hTo] at hOk
            · simp [hCast, hOpt] at hOk
          · rw [if_neg hInc] at hOk; simp at hOk
      · rw [if_neg hVer] at hOk; simp at hOk
    · rw [if_neg hPos] at hOk; simp at hOk
  · rintro ⟨hPos, hVer, rfl, rfl, hInc, rfl, hOpt, rfl, hTo, hSum, hMax, rfl, rfl⟩
    have hPos' : position = 0#usize := by scalar_tac
    have hVer' : accepted_version = 1#u64 := by scalar_tac
    have hInc' : target_incarnation = 1#u64 := by scalar_tac
    have hTo' : startup_timeout_ms > 0#u64 := by scalar_tac
    cases hAdd : U64.checked_add accepted_at_ms startup_timeout_ms with
    | none =>
      rw [hAdd] at hAddSpec
      omega
    | some deadline =>
      rw [hAdd] at hAddSpec
      have hEq : deadline = startup_deadline_ms := by
        apply UScalar.eq_of_val_eq
        omega
      simp [lift, hPos', hVer', hInc', hTo', hEq]
      scalar_tac

@[qedup.proof of := ValidCreateRefusalSessionExact]
theorem valid_create_refusal_session_exact_ok :
    ValidCreateRefusalSessionExact := by
  intro has_create_refusal operations_len last_is_destroy any_running
  unfold valid_create_refusal_session
  cases has_create_refusal
  · simp
  · by_cases hLen : operations_len = 2#usize
    · cases last_is_destroy <;> cases any_running <;> simp [hLen]
    · have hNe : operations_len.val ≠ 2 := by scalar_tac
      simp [hLen, hNe]

@[qedup.proof of := ValidVersionLinkFieldsExact]
theorem valid_version_link_fields_exact_ok :
    ValidVersionLinkFieldsExact := by
  intro prior_version expected compacted_sdk_through confirmed_version
  unfold valid_version_link_fields
  cases expected with
  | Absent =>
    simp
  | Version v =>
    simp only
    constructor
    · intro hOk
      refine ⟨v, rfl, ?_⟩
      by_cases hEq : v = prior_version
      · exact Or.inl hEq
      · rw [if_neg hEq] at hOk
        cases compacted_sdk_through with
        | none => simp at hOk
        | some through =>
          cases confirmed_version with
          | none => simp at hOk
          | some confirmed =>
            simp only at hOk
            by_cases h1 : prior_version < v
            · rw [if_pos h1] at hOk
              by_cases h2 : v <= through
              · rw [if_pos h2] at hOk
                simp only [ok.injEq, decide_eq_true_eq] at hOk
                exact Or.inr ⟨through, confirmed, rfl, rfl, by scalar_tac, by scalar_tac,
                  by scalar_tac⟩
              · rw [if_neg h2] at hOk; simp at hOk
            · rw [if_neg h1] at hOk; simp at hOk
    · rintro ⟨w, hW, hCase⟩
      cases hW
      rcases hCase with rfl | ⟨through, confirmed, hC1, hC2, h1, h2, h3⟩
      · simp
      · subst hC1 hC2
        have hNe : v ≠ prior_version := by
          intro hEq
          subst hEq
          omega
        have h1' : prior_version < v := by scalar_tac
        have h2' : v <= through := by scalar_tac
        have h3' : v < confirmed := by scalar_tac
        simp [hNe, h1', h2', h3']

@[qedup.proof of := ValidRenewalCheckpointCoreExact]
theorem valid_renewal_checkpoint_core_exact_ok :
    ValidRenewalCheckpointCoreExact := by
  intro order_valid confirmed_version saved_matches compacted_sdk_through
    has_compacted_sampled_max through_present_in_operations
  unfold valid_renewal_checkpoint_core
  cases order_valid
  · simp
  · simp only [↓reduceIte]
    cases confirmed_version with
    | none =>
      cases compacted_sdk_through <;> cases has_compacted_sampled_max <;>
        simp [core.option.Option.is_none]
    | some confirmed =>
      cases saved_matches
      · simp
      · simp only [↓reduceIte]
        cases compacted_sdk_through with
        | none =>
          cases has_compacted_sampled_max <;> simp
        | some through =>
          simp only
          constructor
          · intro hOk
            by_cases h1 : through >= 2#u64
            · rw [if_pos h1] at hOk
              by_cases h2 : through < confirmed
              · rw [if_pos h2] at hOk
                cases has_compacted_sampled_max
                · simp at hOk
                · simp only [↓reduceIte, ok.injEq, decide_eq_true_eq, Bool.not_eq_true] at hOk
                  exact ⟨trivial, Or.inr ⟨confirmed, rfl, trivial, Or.inr ⟨through, rfl,
                    by scalar_tac, by scalar_tac, rfl, hOk⟩⟩⟩
              · rw [if_neg h2] at hOk; simp at hOk
            · rw [if_neg h1] at hOk; simp at hOk
          · rintro ⟨_, hCase⟩
            rcases hCase with ⟨hNone, _⟩ | ⟨c, hC, _, hSub⟩
            · cases hNone
            · cases hC
              rcases hSub with ⟨hNone, _⟩ | ⟨t, hT, h1, h2, rfl, rfl⟩
              · cases hNone
              · cases hT
                have h1' : through >= 2#u64 := by scalar_tac
                have h2' : through < confirmed := by scalar_tac
                simp [h1', h2']

@[qedup.proof of := DecideConfirmRenewalExact]
theorem decide_confirm_renewal_exact_ok :
    DecideConfirmRenewalExact := by
  intro confirmed_matches confirmation_matches result_version previous
  unfold decide_confirm_renewal
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro h; subst h; simp
  · intro h1 h2; subst h1 h2; simp
  · constructor
    · intro hOk
      cases confirmed_matches
      · simp at hOk
      · cases confirmation_matches
        · simp at hOk
        · cases previous with
          | none => exact ⟨rfl, rfl, rfl⟩
          | some prev =>
            simp only [↓reduceIte] at hOk
            cases hMr : prev.matches_result
            · simp only [hMr, Bool.false_eq_true, ↓reduceIte] at hOk
              by_cases h1 : prev.accepted_version >= result_version
              · rw [if_pos h1] at hOk; simp at hOk
              · rw [if_neg h1] at hOk
                cases hF : prev.old_record_found <;> simp [hF] at hOk
                cases hS : prev.old_saved_matches_and_not_last <;> simp [hS] at hOk
                cases hT : prev.old_has_sampled_time <;> simp [hT] at hOk
            · simp [hMr] at hOk
    · rintro ⟨rfl, rfl, rfl⟩
      simp
  · constructor
    · intro hOk
      cases confirmed_matches
      · simp at hOk
      · cases confirmation_matches
        · simp at hOk
        · cases previous with
          | none => simp at hOk
          | some prev =>
            simp only [↓reduceIte] at hOk
            cases hMr : prev.matches_result
            · simp only [hMr, Bool.false_eq_true, ↓reduceIte] at hOk
              by_cases h1 : prev.accepted_version >= result_version
              · rw [if_pos h1] at hOk; simp at hOk
              · rw [if_neg h1] at hOk
                cases hF : prev.old_record_found <;> simp [hF] at hOk
                cases hS : prev.old_saved_matches_and_not_last <;> simp [hS] at hOk
                cases hT : prev.old_has_sampled_time <;> simp [hT] at hOk
            · exact ⟨rfl, rfl, prev, rfl, hMr⟩
    · rintro ⟨rfl, rfl, prev, rfl, hMr⟩
      simp [hMr]
  · intro prev hCm hCf hPrev hMr
    subst hCm hCf hPrev
    refine ⟨?_, ?_, ?_, ?_⟩
    · intro hLe
      have hGe : prev.accepted_version >= result_version := by scalar_tac
      simp [hMr, hGe]
    · intro hLt hF
      have hNotGe : ¬(prev.accepted_version >= result_version) := by scalar_tac
      simp [hMr, hNotGe, hF]
    · intro hLt hF hS
      have hNotGe : ¬(prev.accepted_version >= result_version) := by scalar_tac
      simp [hMr, hNotGe, hF, hS]
    · intro hLt hF hS hT
      have hNotGe : ¬(prev.accepted_version >= result_version) := by scalar_tac
      simp [hMr, hNotGe, hF, hS, hT]
  · constructor
    · intro hOk
      cases confirmed_matches
      · simp at hOk
      · cases confirmation_matches
        · simp at hOk
        · cases previous with
          | none => simp at hOk
          | some prev =>
            simp only [↓reduceIte] at hOk
            cases hMr : prev.matches_result
            · simp only [hMr, Bool.false_eq_true, ↓reduceIte] at hOk
              by_cases h1 : prev.accepted_version >= result_version
              · rw [if_pos h1] at hOk; simp at hOk
              · rw [if_neg h1] at hOk
                cases hF : prev.old_record_found
                · simp [hF] at hOk
                · simp only [hF, ↓reduceIte] at hOk
                  cases hS : prev.old_saved_matches_and_not_last
                  · simp [hS] at hOk
                  · simp only [hS, ↓reduceIte] at hOk
                    cases hT : prev.old_has_sampled_time
                    · simp [hT] at hOk
                    · exact ⟨rfl, rfl, prev, rfl, hMr, by scalar_tac, hF, hS, hT⟩
            · simp [hMr] at hOk
    · rintro ⟨rfl, rfl, prev, rfl, hMr, hLt, hF, hS, hT⟩
      have hNotGe : ¬(prev.accepted_version >= result_version) := by scalar_tac
      simp [hMr, hNotGe, hF, hS, hT]

@[qedup.proof of := ResumeNodeReachableExact]
theorem resume_node_reachable_exact_ok :
    ResumeNodeReachableExact := by
  intro snapshot now_ms expected_protocol_version
  unfold resume_node_reachable
  cases snapshot with
  | none =>
    simp
  | some node =>
    cases hMode : node.mode <;> simp only [hMode, bind_tc_ok, ↓reduceIte]
    · constructor
      · intro hOk
        by_cases hH : node.healthy_until_ms > now_ms
        · rw [if_pos hH] at hOk
          simp only [ok.injEq, decide_eq_true_eq] at hOk
          exact ⟨node, rfl, Or.inl hMode, by scalar_tac, hOk⟩
        · rw [if_neg hH] at hOk; simp at hOk
      · rintro ⟨n, hEq, _, hLt, hProto⟩
        cases hEq
        have hH : node.healthy_until_ms > now_ms := by scalar_tac
        simp [hH, hProto]
    · constructor
      · intro hOk
        by_cases hH : node.healthy_until_ms > now_ms
        · rw [if_pos hH] at hOk
          simp only [ok.injEq, decide_eq_true_eq] at hOk
          exact ⟨node, rfl, Or.inr hMode, by scalar_tac, hOk⟩
        · rw [if_neg hH] at hOk; simp at hOk
      · rintro ⟨n, hEq, _, hLt, hProto⟩
        cases hEq
        have hH : node.healthy_until_ms > now_ms := by scalar_tac
        simp [hH, hProto]
    · simp [hMode]
    · simp [hMode]

@[qedup.proof of := ResumeNodeFitsFreeExact]
theorem resume_node_fits_free_exact_ok :
    ResumeNodeFitsFreeExact := by
  intro snapshot required
  have hIff :
      resume_node_fits_free snapshot required = ok true ↔
        (∃ node : ResumeNodeSnapshot,
          snapshot = some node ∧
          required.instances.val ≤ node.free_execution_slots.val ∧
          required.cpu.val ≤ node.free.cpu.val ∧
          required.memory_bytes.val ≤ node.free.memory_bytes.val) := by
    unfold resume_node_fits_free
    cases snapshot with
    | none =>
      simp
    | some node =>
      have hDisk : 0#u64 <= node.free.disk_bytes := by scalar_tac
      dsimp only
      constructor
      · intro hOk
        by_cases h1 : required.instances <= node.free_execution_slots
        · rw [if_pos h1] at hOk
          by_cases h2 : required.cpu <= node.free.cpu
          · rw [if_pos h2] at hOk
            by_cases h3 : required.memory_bytes <= node.free.memory_bytes
            · exact ⟨node, rfl, by scalar_tac, by scalar_tac, by scalar_tac⟩
            · rw [if_neg h3] at hOk; simp at hOk
          · rw [if_neg h2] at hOk; simp at hOk
        · rw [if_neg h1] at hOk; simp at hOk
      · rintro ⟨n, hEq, h1, h2, h3⟩
        cases hEq
        have h1' : required.instances <= node.free_execution_slots := by scalar_tac
        have h2' : required.cpu <= node.free.cpu := by scalar_tac
        have h3' : required.memory_bytes <= node.free.memory_bytes := by scalar_tac
        simp [h1', h2', h3', hDisk]
  refine ⟨hIff, ?_, ?_⟩
  · intro node hSnap _ hExec hCpu hMem
    exact hIff.mpr ⟨node, hSnap, hExec, hCpu, hMem⟩
  · intro node hSnap hZero hPos
    subst hSnap
    unfold resume_node_fits_free
    have hNotLe : ¬(required.instances <= node.free_execution_slots) := by scalar_tac
    simp [hNotLe]

@[qedup.proof of := NextCaptureStepExact]
theorem next_capture_step_exact_ok :
    NextCaptureStepExact := by
  intro maximum op
  refine ⟨?_, ?_⟩
  · intro inc cap hOp
    subst hOp
    unfold next_capture_step
    simp only [sandproof_protocol.lifecycle.identity.CaptureId.get, bind_tc_ok]
    by_cases hGt : cap.val > maximum
    · simp [hGt]
    · simp [hGt]
  · intro hNotUnload
    unfold next_capture_step
    cases op with
    | Create _ _ => rfl
    | Unload inc cap => exact absurd rfl (hNotUnload inc cap)
    | Resume _ _ _ _ => rfl
    | Renew _ _ _ => rfl
    | Destroy => rfl

@[qedup.proof of := NextCaptureValueExact]
theorem next_capture_value_exact_ok :
    NextCaptureValueExact := by
  intro maximum
  have hSpec := U64.checked_add_bv_spec maximum 1#u64
  have h1 : (1#u64 : Std.U64).val = 1 := rfl
  refine ⟨?_, ?_⟩
  · intro hMax
    unfold next_capture_value
    cases hAdd : U64.checked_add maximum 1#u64 with
    | none => simp [lift, core.option.Option.ok_or]
    | some next =>
      rw [hAdd] at hSpec
      omega
  · intro hLt
    unfold next_capture_value
    cases hAdd : U64.checked_add maximum 1#u64 with
    | none =>
      rw [hAdd] at hSpec
      omega
    | some next =>
      rw [hAdd] at hSpec
      exact ⟨next, by simp [lift, core.option.Option.ok_or], by omega⟩

@[qedup.proof of := ResumedRenewFactsMatchPriorExact]
theorem resumed_renew_facts_match_prior_exact_ok :
    ResumedRenewFactsMatchPriorExact := by
  intro base_matches prior facts end_at_ms extend_only
  refine ⟨?_, ?_⟩
  · intro hNeg
    have hNeg' : end_at_ms < 0#i64 := by scalar_tac
    simp [resumed_renew_facts_match_prior, hNeg']
  · intro hGe0
    have hNotNeg : ¬(end_at_ms < 0#i64) := by scalar_tac
    have hCast := hcast_i64_to_u64_val end_at_ms hGe0
    unfold resumed_renew_facts_match_prior
    rw [if_neg hNotNeg]
    simp only [lift, bind_tc_ok]
    set targetEnd := IScalar.hcast .U64 end_at_ms
    constructor
    · intro hOk
      cases extend_only <;> simp only [Bool.false_eq_true, ↓reduceIte, bind_tc_ok] at hOk
      · cases base_matches <;> simp at hOk
        by_cases hS : facts.started_at_ms = prior.started_at_ms
        · rw [if_pos hS] at hOk
          by_cases hM : facts.max_end_at_ms = prior.max_end_at_ms
          · rw [if_pos hM] at hOk
            by_cases hD : facts.startup_deadline_ms = prior.startup_deadline_ms
            · rw [if_pos hD] at hOk
              simp only [ok.injEq, core.result.Result.Ok.injEq, decide_eq_true_eq] at hOk
              refine ⟨rfl, hS, hM, hD, ?_⟩
              simp [hOk, hCast]
            · rw [if_neg hD] at hOk; simp at hOk
          · rw [if_neg hM] at hOk; simp at hOk
        · rw [if_neg hS] at hOk; simp at hOk
      · by_cases hCmp : prior.end_at_ms >= targetEnd
        · rw [if_pos hCmp] at hOk
          simp only [bind_tc_ok] at hOk
          cases base_matches <;> simp at hOk
          by_cases hS : facts.started_at_ms = prior.started_at_ms
          · rw [if_pos hS] at hOk
            by_cases hM : facts.max_end_at_ms = prior.max_end_at_ms
            · rw [if_pos hM] at hOk
              by_cases hD : facts.startup_deadline_ms = prior.startup_deadline_ms
              · rw [if_pos hD] at hOk
                simp only [ok.injEq, core.result.Result.Ok.injEq, decide_eq_true_eq] at hOk
                refine ⟨rfl, hS, hM, hD, ?_⟩
                simp only [↓reduceIte]
                have hCmpVal : prior.end_at_ms.val ≥ targetEnd.val := by scalar_tac
                rw [hOk]
                omega
              · rw [if_neg hD] at hOk; simp at hOk
            · rw [if_neg hM] at hOk; simp at hOk
          · rw [if_neg hS] at hOk; simp at hOk
        · rw [if_neg hCmp] at hOk
          simp only [bind_tc_ok] at hOk
          cases base_matches <;> simp at hOk
          by_cases hS : facts.started_at_ms = prior.started_at_ms
          · rw [if_pos hS] at hOk
            by_cases hM : facts.max_end_at_ms = prior.max_end_at_ms
            · rw [if_pos hM] at hOk
              by_cases hD : facts.startup_deadline_ms = prior.startup_deadline_ms
              · rw [if_pos hD] at hOk
                simp only [ok.injEq, core.result.Result.Ok.injEq, decide_eq_true_eq] at hOk
                refine ⟨rfl, hS, hM, hD, ?_⟩
                simp only [↓reduceIte]
                have hCmpVal : prior.end_at_ms.val < targetEnd.val := by scalar_tac
                rw [hOk, hCast]
                omega
              · rw [if_neg hD] at hOk; simp at hOk
            · rw [if_neg hM] at hOk; simp at hOk
          · rw [if_neg hS] at hOk; simp at hOk
    · rintro ⟨rfl, hS, hM, hD, hEnd⟩
      cases extend_only
      · simp only [Bool.false_eq_true, ↓reduceIte] at hEnd ⊢
        have hFactEnd : facts.end_at_ms = targetEnd := by
          apply UScalar.eq_of_val_eq
          omega
        simp [hS, hM, hD, hFactEnd]
      · simp only [↓reduceIte] at hEnd ⊢
        rw [← hCast] at hEnd
        by_cases hCmp : prior.end_at_ms >= targetEnd
        · have hCmpVal : prior.end_at_ms.val ≥ targetEnd.val := by scalar_tac
          have hFactEnd : facts.end_at_ms = prior.end_at_ms := by
            apply UScalar.eq_of_val_eq
            omega
          simp [hCmp, hS, hM, hD, hFactEnd]
        · have hCmpVal : prior.end_at_ms.val < targetEnd.val := by scalar_tac
          have hFactEnd : facts.end_at_ms = targetEnd := by
            apply UScalar.eq_of_val_eq
            omega
          simp [hCmp, hS, hM, hD, hFactEnd]

@[qedup.proof of := PermitsUnloadRecordClockDomainExact]
theorem permits_unload_record_clock_domain_exact_ok :
    PermitsUnloadRecordClockDomainExact := by
  intro ps pe pm psd accepted_ms now_ms
  refine ⟨?_, ?_, ?_⟩
  · simp [permits_unload_record_clock_domain, unload_outcome_lifetime_valid]
  · intro facts
    unfold permits_unload_record_clock_domain unload_outcome_lifetime_valid
    simp only
    constructor
    · intro hOk
      by_cases h1 : facts.started_at_ms = ps
      · simp only [h1, ↓reduceIte] at hOk
        by_cases h2 : facts.end_at_ms = pe
        · simp only [h2, ↓reduceIte] at hOk
          by_cases h3 : facts.max_end_at_ms = pm
          · simp only [h3, ↓reduceIte] at hOk
            by_cases h4 : facts.startup_deadline_ms = psd
            · simp only [h4, decide_true, bind_tc_ok, ↓reduceIte] at hOk
              by_cases hAcc : now_ms < accepted_ms
              · simp [hAcc] at hOk
              · simp only [hAcc, ↓reduceIte] at hOk
                by_cases hEnd : now_ms >= pe
                · simp [hEnd] at hOk
                · exact ⟨h1, h2, h3, h4, by scalar_tac, by scalar_tac⟩
            · simp [h4, bind_tc_ok] at hOk
          · simp [h3, bind_tc_ok] at hOk
        · simp [h2, bind_tc_ok] at hOk
      · simp [h1, bind_tc_ok] at hOk
    · rintro ⟨h1, h2, h3, h4, hAcc, hEnd⟩
      have hNotAcc : ¬(now_ms < accepted_ms) := by scalar_tac
      have hNotEnd : ¬(now_ms >= pe) := by scalar_tac
      simp [h1, h2, h3, h4, hNotAcc, hNotEnd, bind_tc_ok]
  · intro facts
    unfold permits_unload_record_clock_domain unload_outcome_lifetime_valid
    simp only
    constructor
    · intro hOk
      by_cases h1 : facts.started_at_ms = ps
      · simp only [h1, ↓reduceIte] at hOk
        by_cases h2 : facts.end_at_ms = pe
        · simp only [h2, ↓reduceIte] at hOk
          by_cases h3 : facts.max_end_at_ms = pm
          · simp only [h3, ↓reduceIte] at hOk
            by_cases h4 : facts.startup_deadline_ms = psd
            · simp only [h4, ↓reduceIte] at hOk
              by_cases h5 : facts.observed_at_ms >= ps
              · simp only [h5, ↓reduceIte] at hOk
                by_cases h6 : facts.observed_at_ms < pe
                · simp only [h6, decide_true, bind_tc_ok, ↓reduceIte] at hOk
                  by_cases hAcc : now_ms < accepted_ms
                  · simp [hAcc] at hOk
                  · simp only [hAcc, ↓reduceIte] at hOk
                    by_cases hEnd : now_ms >= pe
                    · simp [hEnd] at hOk
                    · exact ⟨h1, h2, h3, h4, by scalar_tac, by scalar_tac,
                        by scalar_tac, by scalar_tac⟩
                · simp [h6, bind_tc_ok] at hOk
              · simp [h5, bind_tc_ok] at hOk
            · simp [h4, bind_tc_ok] at hOk
          · simp [h3, bind_tc_ok] at hOk
        · simp [h2, bind_tc_ok] at hOk
      · simp [h1, bind_tc_ok] at hOk
    · rintro ⟨h1, h2, h3, h4, h5, h6, hAcc, hEnd⟩
      have h5' : facts.observed_at_ms >= ps := by scalar_tac
      have h6' : facts.observed_at_ms < pe := by scalar_tac
      have hNotAcc : ¬(now_ms < accepted_ms) := by scalar_tac
      have hNotEnd : ¬(now_ms >= pe) := by scalar_tac
      simp [h1, h2, h3, h4, h5', h6', hNotAcc, hNotEnd, bind_tc_ok]

@[qedup.proof of := PermitsFollowupOperationSlotExact]
theorem permits_followup_operation_slot_exact_ok :
    PermitsFollowupOperationSlotExact := by
  intro op_count operations_per_sandbox is_destroy
  unfold permits_followup_operation_slot
  simp only [lift, bind_tc_ok]
  have hcap : (core.convert.num.FromUsizeU16.from operations_per_sandbox).val =
      operations_per_sandbox.val := by
    scalar_tac
  cases is_destroy
  · simp only [Bool.false_eq_true, ↓reduceIte, bind_tc_ok]
    set cap := core.convert.num.FromUsizeU16.from operations_per_sandbox
    set lim := core.num.Usize.saturating_sub cap 1#usize
    have hlim : lim.val = operations_per_sandbox.val - 1 := by
      simp only [lim, core.num.Usize.saturating_sub, UScalar.saturating_sub, UScalar.val]
      have hcap' : cap.bv.toNat = operations_per_sandbox.bv.toNat := hcap
      have h1' : (1#usize : Std.Usize).bv.toNat = 1 := rfl
      have hbd : operations_per_sandbox.bv.toNat < 2 ^ UScalarTy.Usize.numBits := by
        have := cap.hBounds
        change cap.bv.toNat < 2 ^ UScalarTy.Usize.numBits at this
        rw [hcap'] at this
        exact this
      simp only [Nat.max_eq_right (Nat.zero_le _), BitVec.toNat_ofNat]
      rw [hcap', h1']
      exact Nat.mod_eq_of_lt (by omega)
    constructor
    · intro h
      simp only [ok.injEq, decide_eq_true_eq] at h
      have : op_count.val < lim.val := by scalar_tac
      omega
    · intro h
      have : op_count < lim := by scalar_tac
      simp [this]
  · simp only [↓reduceIte, bind_tc_ok, ok.injEq, decide_eq_true_eq]
    constructor
    · intro h
      have : op_count.val < (core.convert.num.FromUsizeU16.from operations_per_sandbox).val := by
        scalar_tac
      omega
    · intro h
      scalar_tac

end Proofs.Units.CenterCore.LifecycleState