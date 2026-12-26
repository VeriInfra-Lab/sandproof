import Qedup
import Proofs.Units.ControllerCore.Promote.Contract

namespace Proofs.Units.ControllerCore.Promote

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.promote

private theorem u64_ne_zero_iff_gt_zero (x : Std.U64) :
    x ≠ 0#u64 ↔ x > 0#u64 := by
  constructor
  · intro hNe
    have hVal : x.val ≠ 0 := by
      intro hZero
      apply hNe
      apply Std.UScalar.eq_of_val_eq
      simpa using hZero
    change 0 < x.val
    omega
  · intro hGt hEq
    subst hEq
    have hLt : (0#u64).val < (0#u64).val := hGt
    omega

private theorem u64_eq_zero_iff_not_gt_zero (x : Std.U64) :
    x = 0#u64 ↔ ¬ (x > 0#u64) := by
  have h := u64_ne_zero_iff_gt_zero x
  constructor
  · intro hEq hGt
    exact (h.mpr hGt) hEq
  · intro hNotGt
    by_cases hZero : x = 0#u64
    · exact hZero
    · exact absurd (h.mp hZero) hNotGt

@[qedup.proof of := BeginPromotePinWinnerSpec]
theorem begin_promote_pin_winner_spec_ok : BeginPromotePinWinnerSpec := by
  refine ⟨?_, ?_, ?_, ?_, ?_⟩
  · intro rec branch_id snapshot_id hZero
    unfold begin_promote_pin_winner
    rcases hZero with hB | hS
    · simp [hB]
    · by_cases hB : branch_id = 0#u64 <;> simp [hB, hS]
  · intro rec branch_id snapshot_id hB hS hIdle
    unfold begin_promote_pin_winner promote_record_idle
    simp [hB, hS, hIdle, bind_tc_ok]
  · intro rec branch_id snapshot_id hB hS hPinned hEqB hEqS hPin hNotDur
    unfold begin_promote_pin_winner
    simp [hB, hS, hPinned, hEqB, hEqS, hPin, hNotDur]
  · intro rec branch_id snapshot_id hB hS hPinned hConflict
    unfold begin_promote_pin_winner
    simp only [hB, ↓reduceIte, hS, hPinned]
    by_cases hEqB : rec.winner_branch_id = branch_id
    · by_cases hEqS : rec.winner_snapshot_id = snapshot_id
      · by_cases hPin : rec.winner_pinned_mode2 = true
        · by_cases hDur : rec.mode1_durable = true
          · simp [hEqB, hEqS, hPin, hDur]
          · have hDurFalse : rec.mode1_durable = false := Bool.eq_false_iff.mpr hDur
            exact absurd ⟨hEqB, hEqS, hPin, hDurFalse⟩ hConflict
        · have hPinFalse : rec.winner_pinned_mode2 = false := Bool.eq_false_iff.mpr hPin
          simp [hEqB, hEqS, hPinFalse]
      · simp [hEqB, hEqS]
    · simp [hEqB]
  · intro rec branch_id snapshot_id hB hS hNotIdle hNotPinned
    unfold begin_promote_pin_winner
    cases hs : rec.state <;> simp [hB, hS]
    · exact absurd hs hNotIdle
    · exact absurd hs hNotPinned

@[qedup.proof of := BeginPromoteMode1ApplySpec]
theorem begin_promote_mode1_apply_spec_ok : BeginPromoteMode1ApplySpec := by
  constructor
  · intro rec hState hPin hB hS
    have hBgt : rec.winner_branch_id > 0#u64 := hB
    have hSgt : rec.winner_snapshot_id > 0#u64 := hS
    unfold begin_promote_mode1_apply
    rcases hState with hPinned | hApplying
    · simp [hPinned, hPin, hBgt, hSgt]
    · simp [hApplying, hPin, hBgt, hSgt]
      cases rec
      simp_all
  · intro rec hBad
    unfold begin_promote_mode1_apply
    rcases hBad with hIdle | hComm | hSet | hNoPin | hBZero | hSZero
    · simp [hIdle]
    · simp [hComm]
    · simp [hSet]
    · cases rec.state <;> simp [hNoPin]
    · have hNotB : ¬ (rec.winner_branch_id > 0#u64) :=
        (u64_eq_zero_iff_not_gt_zero rec.winner_branch_id).mp hBZero
      cases rec.state <;> cases rec.winner_pinned_mode2 <;> simp [hNotB]
    · have hNotS : ¬ (rec.winner_snapshot_id > 0#u64) :=
        (u64_eq_zero_iff_not_gt_zero rec.winner_snapshot_id).mp hSZero
      cases rec.state <;> cases rec.winner_pinned_mode2 <;>
        by_cases hB : rec.winner_branch_id > 0#u64 <;> simp [hB, hNotS]

@[qedup.proof of := CommitPromoteMode1Spec]
theorem commit_promote_mode1_spec_ok : CommitPromoteMode1Spec := by
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro rec mode1_version hZero
    unfold commit_promote_mode1
    simp [hZero]
  · intro rec mode1_version hVer hApp hPin hB hS
    have hBgt : rec.winner_branch_id > 0#u64 := hB
    have hSgt : rec.winner_snapshot_id > 0#u64 := hS
    unfold commit_promote_mode1
    simp [hVer, hApp, hPin, hBgt, hSgt]
  · intro rec mode1_version hVer hComm hDur hVerEq hB hS
    have hBgt : rec.winner_branch_id > 0#u64 := hB
    have hSgt : rec.winner_snapshot_id > 0#u64 := hS
    unfold commit_promote_mode1
    simp [hVer, hComm, hDur, hVerEq, hBgt, hSgt]
  · intro rec mode1_version hVer hBadState
    unfold commit_promote_mode1
    rcases hBadState with hBad | hBad | hBad <;> simp [hVer, hBad]
  · intro rec mode1_version hVer hApp hCorrupt
    unfold commit_promote_mode1
    rcases hCorrupt with hNoPin | hBZero | hSZero
    · simp [hVer, hApp, hNoPin]
    · have hNotB : ¬ (rec.winner_branch_id > 0#u64) :=
        (u64_eq_zero_iff_not_gt_zero rec.winner_branch_id).mp hBZero
      cases rec.winner_pinned_mode2 <;> simp [hVer, hApp, hNotB]
    · have hNotS : ¬ (rec.winner_snapshot_id > 0#u64) :=
        (u64_eq_zero_iff_not_gt_zero rec.winner_snapshot_id).mp hSZero
      cases rec.winner_pinned_mode2 <;>
        by_cases hB : rec.winner_branch_id > 0#u64 <;> simp [hVer, hApp, hB, hNotS]
  · intro rec mode1_version hVer hComm hCorrupt
    unfold commit_promote_mode1
    rcases hCorrupt with hNotDur | hVerNe | hBZero | hSZero
    · simp [hVer, hComm, hNotDur]
    · cases rec.mode1_durable <;> simp [hVer, hComm, hVerNe]
    · have hNotB : ¬ (rec.winner_branch_id > 0#u64) :=
        (u64_eq_zero_iff_not_gt_zero rec.winner_branch_id).mp hBZero
      cases rec.mode1_durable <;>
        by_cases hEqV : rec.mode1_commit_version = mode1_version <;>
        simp [hVer, hComm, hEqV, hNotB]
    · have hNotS : ¬ (rec.winner_snapshot_id > 0#u64) :=
        (u64_eq_zero_iff_not_gt_zero rec.winner_snapshot_id).mp hSZero
      cases rec.mode1_durable <;>
        by_cases hEqV : rec.mode1_commit_version = mode1_version <;>
        by_cases hB : rec.winner_branch_id > 0#u64 <;>
        simp [hVer, hComm, hEqV, hB, hNotS]

@[qedup.proof of := DecidePromoteDeleteMode2WinnerIff]
theorem decide_promote_delete_mode2_winner_iff_ok : DecidePromoteDeleteMode2WinnerIff := by
  intro state mode1_durable winner_pinned_mode2
  cases state <;> cases mode1_durable <;> cases winner_pinned_mode2 <;>
    simp [decide_promote_delete_mode2_winner]

@[qedup.proof of := SettlePromoteDeleteWinnerSpec]
theorem settle_promote_delete_winner_spec_ok : SettlePromoteDeleteWinnerSpec := by
  refine ⟨?_, ?_, ?_, ?_, ?_⟩
  · intro rec hBad
    unfold settle_promote_delete_winner
    rcases hBad with hIdle | hPin | hApp | hNotDur
    · simp [hIdle, decide_promote_delete_mode2_winner]
    · simp [hPin, decide_promote_delete_mode2_winner]
    · simp [hApp, decide_promote_delete_mode2_winner]
    · cases rec.state <;>
        simp [hNotDur, decide_promote_delete_mode2_winner, bind_tc_ok]
  · intro rec hComm hDur hPin hVer
    have hVgt : rec.mode1_commit_version > 0#u64 := hVer
    unfold settle_promote_delete_winner
    simp [hComm, hDur, hPin, decide_promote_delete_mode2_winner, bind_tc_ok, hVgt]
  · intro rec hSet hDur hNotPin hVer
    have hVgt : rec.mode1_commit_version > 0#u64 := hVer
    unfold settle_promote_delete_winner
    simp [hSet, hDur, hNotPin, hVgt]
    cases rec
    simp_all
  · intro rec hComm hCorrupt
    unfold settle_promote_delete_winner
    rcases hCorrupt with hNotPin | hVerZero
    · cases rec.mode1_durable <;>
        simp [hComm, hNotPin, decide_promote_delete_mode2_winner, bind_tc_ok]
    · have hNotV : ¬ (rec.mode1_commit_version > 0#u64) :=
        (u64_eq_zero_iff_not_gt_zero rec.mode1_commit_version).mp hVerZero
      cases rec.mode1_durable <;> cases rec.winner_pinned_mode2 <;>
        simp [hComm, hNotV, decide_promote_delete_mode2_winner, bind_tc_ok]
  · intro rec hSet hCorrupt
    unfold settle_promote_delete_winner
    rcases hCorrupt with hPin | hVerZero
    · cases rec.mode1_durable <;>
        simp [hSet, hPin, decide_promote_delete_mode2_winner, bind_tc_ok]
    · have hNotV : ¬ (rec.mode1_commit_version > 0#u64) :=
        (u64_eq_zero_iff_not_gt_zero rec.mode1_commit_version).mp hVerZero
      cases rec.mode1_durable <;> cases rec.winner_pinned_mode2 <;>
        simp [hSet, hNotV, decide_promote_delete_mode2_winner, bind_tc_ok]

@[qedup.proof of := RecoverPromoteAfterCrashExhaustive]
theorem recover_promote_after_crash_exhaustive_ok : RecoverPromoteAfterCrashExhaustive := by
  intro rec
  refine ⟨?_, ?_, ?_, ?_, ?_⟩ <;> intro hState <;>
    simp [recover_promote_after_crash, hState]

@[qedup.proof of := WinnerRecoverableBeforeOrAfterCrash]
theorem winner_recoverable_before_or_after_crash_ok : WinnerRecoverableBeforeOrAfterCrash := by
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · simp [promote_record_idle, promote_winner_recoverable, bind_tc_ok]
  · intro rec rec' branch_id snapshot_id hRec hStep
    unfold begin_promote_pin_winner at hStep
    by_cases hB : branch_id = 0#u64
    · simp [hB] at hStep
    · by_cases hS : snapshot_id = 0#u64
      · simp [hB, hS] at hStep
      · cases hs : rec.state
        · simp [hB, hS, hs, promote_record_idle, bind_tc_ok] at hStep
          subst hStep
          have hBgt : branch_id > 0#u64 := (u64_ne_zero_iff_gt_zero branch_id).mp hB
          have hSgt : snapshot_id > 0#u64 := (u64_ne_zero_iff_gt_zero snapshot_id).mp hS
          simp [promote_winner_recoverable, hBgt, hSgt]
        · simp only [hB, ↓reduceIte, hS, hs] at hStep
          split_ifs at hStep
          · simp at hStep
          · simp at hStep
            subst hStep
            exact hRec
          all_goals simp at hStep
        · simp [hB, hS, hs] at hStep
        · simp [hB, hS, hs] at hStep
        · simp [hB, hS, hs] at hStep
  · intro rec rec' _ hStep
    unfold begin_promote_mode1_apply at hStep
    cases hs : rec.state <;> simp only [hs] at hStep
    · simp at hStep
    · split_ifs at hStep with hPin hB hS
      · simp at hStep
        subst hStep
        simp [promote_winner_recoverable, hPin, hB, hS]
      all_goals simp at hStep
    · split_ifs at hStep with hPin hB hS
      · simp at hStep
        subst hStep
        simp [promote_winner_recoverable, hs, hPin, hB, hS]
      all_goals simp at hStep
    · simp at hStep
    · simp at hStep
  · intro rec rec' mode1_version hRec hStep
    unfold commit_promote_mode1 at hStep
    by_cases hV : mode1_version = 0#u64
    · simp [hV] at hStep
    · have hVgt : mode1_version > 0#u64 := (u64_ne_zero_iff_gt_zero mode1_version).mp hV
      cases hs : rec.state <;> simp only [hV, ↓reduceIte, hs] at hStep
      · simp at hStep
      · simp at hStep
      · split_ifs at hStep with hPin hB hS
        · simp at hStep
          subst hStep
          simp [promote_winner_recoverable, hPin, hVgt]
        all_goals simp at hStep
      · split_ifs at hStep
        · simp at hStep
          subst hStep
          exact hRec
        all_goals simp at hStep
      · simp at hStep
  · intro rec rec' _ hStep
    unfold settle_promote_delete_winner at hStep
    cases hs : rec.state <;> cases hd : rec.mode1_durable <;> cases hp : rec.winner_pinned_mode2 <;>
      simp [hs, hd, hp, decide_promote_delete_mode2_winner, bind_tc_ok] at hStep
    · split_ifs at hStep with hVer
      · simp at hStep
        subst hStep
        simp [promote_winner_recoverable, hVer]
      · simp at hStep
    · split_ifs at hStep with hVer
      · simp at hStep
        subst hStep
        simp [promote_winner_recoverable, hVer]
      · simp at hStep
  · intro rec hRec hNotIdle
    unfold promote_winner_recoverable at hRec
    cases hs : rec.state <;> simp only [hs] at hRec hNotIdle
    · exact absurd rfl hNotIdle
    · cases hPin : rec.winner_pinned_mode2 <;> simp [hPin] at hRec
      exact Or.inl rfl
    · cases hPin : rec.winner_pinned_mode2 <;> simp [hPin] at hRec
      exact Or.inl rfl
    · cases hDur : rec.mode1_durable <;> simp [hDur] at hRec
      exact Or.inr rfl
    · cases hDur : rec.mode1_durable <;> simp [hDur] at hRec
      exact Or.inr rfl
  · intro rec hRec hAct
    unfold recover_promote_after_crash at hAct
    unfold promote_winner_recoverable at hRec
    cases hs : rec.state <;> simp only [hs] at hAct hRec
    · simp at hAct
    · cases hPin : rec.winner_pinned_mode2 <;> simp [hPin] at hRec
      rfl
    · cases hPin : rec.winner_pinned_mode2 <;> simp [hPin] at hRec
      rfl
    · simp at hAct
    · simp at hAct
  · intro rec hRec hAct
    unfold recover_promote_after_crash at hAct
    unfold promote_winner_recoverable at hRec
    cases hs : rec.state <;> simp only [hs] at hAct hRec
    · simp at hAct
    · simp at hAct
    · simp at hAct
    · cases hDur : rec.mode1_durable <;> simp [hDur] at hRec
      rfl
    · cases hDur : rec.mode1_durable <;> simp [hDur] at hRec
      rfl

end Proofs.Units.ControllerCore.Promote
