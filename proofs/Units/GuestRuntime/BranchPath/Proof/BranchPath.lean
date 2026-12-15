import Qedup
import Aeneas
import Proofs.Units.GuestRuntime.BranchPath.Contract

namespace Proofs.Units.GuestRuntime.BranchPath

open Aeneas Aeneas.Std Result
open Extracted.SandproofGuestRuntime
open Extracted.SandproofGuestRuntime.branch_ns

@[qedup.proof of := StepContainmentDepthRejectsRootEscape]
theorem step_containment_depth_rejects_root_escape_ok :
    StepContainmentDepthRejectsRootEscape := by
  unfold StepContainmentDepthRejectsRootEscape step_containment_depth
  simp

@[qedup.proof of := StepContainmentDepthTransitions]
theorem step_containment_depth_transitions_ok : StepContainmentDepthTransitions := by
  intro d
  refine ⟨?_, ?_, ?_⟩
  · unfold step_containment_depth; simp
  · intro hpos
    unfold step_containment_depth
    have hne : d ≠ 0#usize := by scalar_tac
    simp only [hne, ↓reduceIte]
    have hge : (1#usize : Std.Usize).val ≤ d.val := by scalar_tac
    have hspec := UScalar.sub_bv_spec (x := d) (y := (1#usize : Std.Usize)) hge
    cases hsub : (d - 1#usize : Result Std.Usize) using Result.cases with
    | ret r =>
      rw [hsub] at hspec
      simp at hspec
      refine ⟨r, by simp [bind_tc_ok], by scalar_tac⟩
    | vis i k =>
      rw [hsub] at hspec
      simp at hspec
    | div =>
      rw [hsub] at hspec
      simp at hspec
  · intro d' hok
    unfold step_containment_depth at hok
    simp only [lift, bind_tc_ok] at hok
    have hspec := Usize.checked_add_bv_spec d 1#usize
    cases hadd : Usize.checked_add d 1#usize with
    | none => simp [hadd] at hok
    | some next =>
      simp only [hadd, ok.injEq, PathStepOutcome.Continue.injEq] at hok
      subst hok
      rw [hadd] at hspec
      scalar_tac

@[qedup.proof of := StepSymlinkRedirectGuards]
theorem step_symlink_redirect_guards_ok : StepSymlinkRedirectGuards := by
  intro depth followed bad_target abs_target
  refine ⟨?_, ?_, ?_, ?_⟩
  · intro hge
    unfold step_symlink_redirect MAX_SYMLINK_DEPTH
    have h : followed ≥ 40#usize := by scalar_tac
    simp [h]
  · intro hlt hbad
    subst hbad
    unfold step_symlink_redirect MAX_SYMLINK_DEPTH
    have h : ¬ (followed ≥ 40#usize) := by scalar_tac
    simp [h]
  · intro hlt
    unfold step_symlink_redirect MAX_SYMLINK_DEPTH
    have h : ¬ (followed ≥ 40#usize) := by scalar_tac
    simp [h]
  · intro hlt
    unfold step_symlink_redirect MAX_SYMLINK_DEPTH
    have h : ¬ (followed ≥ 40#usize) := by scalar_tac
    simp [h]

@[qedup.proof of := AcceptsGuestPathMetaBounds]
theorem accepts_guest_path_meta_bounds_ok : AcceptsGuestPathMetaBounds := by
  intro len has_nul
  refine ⟨?_, ?_, ?_⟩
  · unfold accepts_guest_path_meta MAX_PATH_BYTES
    by_cases h0 : len = 0#usize
    · simp only [h0, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff]
      intro ⟨hge, _, _⟩
      scalar_tac
    · cases has_nul
      · by_cases hgt : len > 4096#usize
        · simp only [h0, hgt, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff]
          intro ⟨_, hle, _⟩
          have : ¬ (len > 4096#usize) := by scalar_tac
          exact this hgt
        · simp [h0, hgt]
          exact ⟨by scalar_tac, by scalar_tac⟩
      · simp [h0]
  · intro hbad
    unfold accepts_guest_path_meta MAX_PATH_BYTES
    rcases hbad with h0 | hnul
    · have : len = 0#usize := by scalar_tac
      simp [this]
    · subst hnul
      by_cases h0 : len = 0#usize <;> simp [h0]
  · intro hgt hnul
    subst hnul
    unfold accepts_guest_path_meta MAX_PATH_BYTES
    have h0 : len ≠ 0#usize := by scalar_tac
    have hgt' : len > 4096#usize := by scalar_tac
    simp [h0, hgt']

@[qedup.proof of := AcceptsProcPidRootMetaIff]
theorem accepts_proc_pid_root_meta_iff_ok : AcceptsProcPidRootMetaIff := by
  intro three_segs proc_root digits_ok pid
  unfold accepts_proc_pid_root_meta MAX_LINUX_PID
  cases three_segs <;> cases proc_root <;> cases digits_ok
  case false.false.false | false.false.true | false.true.false | false.true.true |
       true.false.false | true.false.true | true.true.false =>
    simp
  case true.true.true =>
    by_cases h0 : pid = 0#u32
    · subst h0
      simp only [bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, ok.injEq, false_iff, not_and]
      intro _ _ _ hge _
      scalar_tac
    · have hne : (pid != 0#u32) = true := by simp [h0]
      by_cases hle : pid ≤ 2147483647#u32
      · simp [hne, hle]
        exact ⟨by scalar_tac, by scalar_tac⟩
      · simp only [hne, ↓reduceIte, hle, decide_false, ok.injEq, Bool.false_eq_true, false_iff]
        intro ⟨_, _, _, _, hle'⟩
        have : pid ≤ 2147483647#u32 := by scalar_tac
        exact hle this

end Proofs.Units.GuestRuntime.BranchPath
