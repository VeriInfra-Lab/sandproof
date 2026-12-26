import Qedup
import Proofs.Units.CenterCore.Leaf.Contract

namespace Proofs.Units.CenterCore.Leaf

open Aeneas Aeneas.Std Result
open Extracted.SandproofCenterCore
open Extracted.SandproofCenterCore.model
open Extracted.SandproofCenterCore.lifecycle
open Extracted.SandproofCenterCore.lifecycle.resume

@[qedup.proof of := ReplayOperationIdempotent]
theorem replay_operation_idempotent_ok :
    ReplayOperationIdempotent := by
  intro record submission hSub
  unfold replay_operation
  rw [hSub]
  simp only [
    core.cmp.PartialEq.ne.trait_default,
    core.cmp.PartialEq.ne.default]
  cases submission <;>
    simp [
      LifecycleSubmission.Insts.CoreCmpPartialEqLifecycleSubmission.eq,
      _root_.sandproof_protocol.lifecycle.identity.OperationKey.Insts.CoreCmpPartialEqOperationKey.eq,
      _root_.sandproof_protocol.lifecycle.public.CreateParameters.Insts.CoreCmpPartialEqCreateParameters.eq,
      _root_.sandproof_protocol.lifecycle.identity.SessionId.Insts.CoreCmpPartialEqSessionId.eq,
      _root_.sandproof_protocol.lifecycle.authority.AcceptedLifecycleIntent.Insts.CoreCloneClone.clone,
      core.cmp.impls.PartialEqU64.eq,
      core.cmp.impls.PartialEqBool.eq,
      lift, bind_tc_ok]

@[qedup.proof of := ReplayOperationRejectsConflict]
theorem replay_operation_rejects_conflict_ok :
    ReplayOperationRejectsConflict := by
  intro record submission hNeq
  unfold replay_operation
  simp only [
    core.cmp.PartialEq.ne.trait_default,
    core.cmp.PartialEq.ne.default]
  rcases hRec : record.submission with
    ⟨a0, a1⟩ | ⟨a0, a1, a2⟩ | ⟨a0, a1, a2⟩ | ⟨a0, a1, a2, a3, a4⟩ | ⟨a0, a1, a2⟩ <;>
    cases submission <;>
    simp [
      LifecycleSubmission.Insts.CoreCmpPartialEqLifecycleSubmission.eq,
      LifecycleSubmission.read_discriminant,
      _root_.sandproof_protocol.lifecycle.identity.OperationKey.Insts.CoreCmpPartialEqOperationKey.eq,
      _root_.sandproof_protocol.lifecycle.public.CreateParameters.Insts.CoreCmpPartialEqCreateParameters.eq,
      _root_.sandproof_protocol.lifecycle.identity.SessionId.Insts.CoreCmpPartialEqSessionId.eq,
      core.cmp.impls.PartialEqU64.eq,
      core.cmp.impls.PartialEqBool.eq,
      lift, bind_tc_ok]
  · rename_i b0 b1
    by_cases h0 : a0 = b0
    · have h1 : a1 ≠ b1 := fun heq => hNeq (by rw [hRec, h0, heq])
      simp [h0, h1]
    · simp [h0]
  · rename_i b0 b1 b2
    by_cases h2 : a2 = b2
    · by_cases h0 : a0 = b0
      · have h1 : a1 ≠ b1 := fun heq => hNeq (by rw [hRec, h0, heq, h2])
        simp [h0, h1, h2]
      · simp [h0, h2]
    · simp [h2]
  · rename_i b0 b1 b2
    by_cases h2 : a2 = b2
    · by_cases h0 : a0 = b0
      · have h1 : a1 ≠ b1 := fun heq => hNeq (by rw [hRec, h0, heq, h2])
        simp [h0, h1, h2]
      · simp [h0, h2]
    · simp [h2]
  · rename_i b0 b1 b2 b3 b4
    by_cases h2 : a2 = b2
    · by_cases h3 : a3 = b3
      · by_cases h4 : a4 = b4
        · by_cases h0 : a0 = b0
          · have h1 : a1 ≠ b1 := fun heq => hNeq (by rw [hRec, h0, heq, h2, h3, h4])
            simp [h0, h1, h2, h3, h4]
          · simp [h0, h2, h3, h4]
        · simp [h2, h3, h4]
      · simp [h2, h3]
    · simp [h2]
  · rename_i b0 b1 b2
    by_cases h2 : a2 = b2
    · by_cases h0 : a0 = b0
      · have h1 : a1 ≠ b1 := fun heq => hNeq (by rw [hRec, h0, heq, h2])
        simp [h0, h1, h2]
      · simp [h0, h2]
    · simp [h2]

@[qedup.proof of := RunningIncarnationCharacterization]
theorem running_incarnation_characterization_ok :
    RunningIncarnationCharacterization := by
  refine ⟨?_, ?_, ?_, ?_, ?_⟩ <;> intros <;> rfl

@[qedup.proof of := SandboxPhaseStateLostDominates]
theorem sandbox_phase_state_lost_dominates_ok :
    SandboxPhaseStateLostDominates := by
  intro op released hLost
  simp [sandbox_phase_of, hLost]

@[qedup.proof of := SandboxPhaseUnloadVariants]
theorem sandbox_phase_unload_variants_ok :
    SandboxPhaseUnloadVariants := by
  intro op src cap released hLost hOp hRun
  refine ⟨?_, ?_, ?_⟩
  · intro req facts hUnl
    simp [sandbox_phase_of, LifecycleOperationRecord.impl.running,
      core.option.Option.as_ref,
      sandproof_protocol.lifecycle.unload.UnloadOutcome.continued,
      core.option.Option.is_some,
      hLost, hOp, hRun, hUnl, bind_tc_ok]
  · intro req facts hUnl
    simp [sandbox_phase_of, LifecycleOperationRecord.impl.running,
      core.option.Option.as_ref,
      sandproof_protocol.lifecycle.unload.UnloadOutcome.continued,
      core.option.Option.is_some,
      hLost, hOp, hRun, hUnl, bind_tc_ok]
  · intro hUnl
    simp [sandbox_phase_of, LifecycleOperationRecord.impl.running,
      core.option.Option.as_ref,
      core.option.Option.is_some,
      hLost, hOp, hRun, hUnl, bind_tc_ok]

@[qedup.proof of := SandboxPhaseOfExhaustive]
theorem sandbox_phase_of_exhaustive_ok :
    SandboxPhaseOfExhaustive := by
  refine ⟨?_, ?_, ?_⟩
  · intro released
    simp [sandbox_phase_of]
  · intro op released hLost
    exact sandbox_phase_state_lost_dominates_ok op released hLost
  · intro op released hNotLost
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
    · intro cb inc facts hOp hRun
      simp [sandbox_phase_of, core.option.Option.is_some, hNotLost, hOp, hRun]
    · intro cb inc hOp hNoRun
      simp [sandbox_phase_of, core.option.Option.is_some, hNotLost, hOp, hNoRun]
    · intro inc delta flag facts hOp hRun
      simp [sandbox_phase_of, core.option.Option.is_some, hNotLost, hOp, hRun]
    · intro inc delta flag hOp hNoRun
      simp [sandbox_phase_of, core.option.Option.is_some, hNotLost, hOp, hNoRun]
    · intro src cap target digest facts hOp hRun
      simp [sandbox_phase_of, core.option.Option.is_some, hNotLost, hOp, hRun]
    · intro src cap target digest hOp hNoRun
      simp [sandbox_phase_of, core.option.Option.is_some, hNotLost, hOp, hNoRun]
    · intro hOp hRel
      simp [sandbox_phase_of, hNotLost, hOp, hRel]
    · intro hOp hNotRel
      simp [sandbox_phase_of, hNotLost, hOp, hNotRel]
    · intro src cap hOp
      refine ⟨?_, ?_⟩
      · intro facts hRun
        simp [sandbox_phase_of, LifecycleOperationRecord.impl.running,
          core.option.Option.as_ref, core.option.Option.is_some,
          hNotLost, hOp, hRun, bind_tc_ok]
      · intro hNoRun
        have hBase := sandbox_phase_unload_variants_ok op src cap released hNotLost hOp hNoRun
        refine ⟨hBase.2.1, hBase.1, ?_, hBase.2.2⟩
        intro req hPend
        simp [sandbox_phase_of, LifecycleOperationRecord.impl.running,
          core.option.Option.as_ref,
          sandproof_protocol.lifecycle.unload.UnloadOutcome.continued,
          core.option.Option.is_some,
          hNotLost, hOp, hNoRun, hPend, bind_tc_ok]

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

@[qedup.proof of := NormalizedRenewalEndClamped]
theorem normalized_renewal_end_clamped_ok :
    NormalizedRenewalEndClamped := by
  intro now_ms seconds maximum_ms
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

end Proofs.Units.CenterCore.Leaf
