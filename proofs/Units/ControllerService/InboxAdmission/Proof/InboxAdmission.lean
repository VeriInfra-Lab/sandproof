import Qedup
import Proofs.Units.ControllerService.InboxAdmission.Contract

namespace Proofs.Units.ControllerService.InboxAdmission

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.controller.admission

@[qedup.proof of := ComputeRunningLifetimeResumeNeverRefreshes]
theorem compute_running_lifetime_resume_never_refreshes_ok :
    ComputeRunningLifetimeResumeNeverRefreshes := by
  intro lifetime started now_ms hStarted hNonNeg hAfterStart hBeforeDeadline hBeforeMax
  unfold compute_running_lifetime
  rw [hStarted]
  simp only [core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok]
  rw [if_neg hNonNeg, if_neg hAfterStart, if_neg hBeforeDeadline, if_neg hBeforeMax]

@[qedup.proof of := ComputeRunningLifetimeResumeRejectsExpired]
theorem compute_running_lifetime_resume_rejects_expired_ok :
    ComputeRunningLifetimeResumeRejectsExpired := by
  intro lifetime started now_ms hStarted hExpired
  unfold compute_running_lifetime
  rw [hStarted]
  simp only [core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok]
  by_cases hNeg : now_ms < 0#i64
  · rw [if_pos hNeg]
  · rw [if_neg hNeg]
    by_cases hBeforeStart : now_ms < started
    · rw [if_pos hBeforeStart]
    · rw [if_neg hBeforeStart]
      by_cases hPastDeadline : now_ms ≥ lifetime.deadline_ms
      · rw [if_pos hPastDeadline]
      · rw [if_neg hPastDeadline]
        have hPastMax : now_ms ≥ lifetime.max_deadline_ms := by
          rcases hExpired with h | h | h | h
          · exact absurd h hNeg
          · exact absurd h hBeforeStart
          · exact absurd h hPastDeadline
          · exact h
        rw [if_pos hPastMax]

@[qedup.proof of := ComputeRunningLifetimeMissingStartIsCorrupt]
theorem compute_running_lifetime_missing_start_is_corrupt_ok :
    ComputeRunningLifetimeMissingStartIsCorrupt := by
  intro kind lifetime now_ms hNone
  simp [compute_running_lifetime, hNone, core.option.Option.ok_or,
    core.result.Result.Insts.CoreOpsTry.branch,
    core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
    core.convert.FromSame.from, bind_tc_ok]

@[qedup.proof of := ComputeRunningLifetimeCreateRejects]
theorem compute_running_lifetime_create_rejects_ok :
    ComputeRunningLifetimeCreateRejects := by
  intro lifetime origin now_ms hStarted
  refine ⟨?_, ?_, ?_⟩
  · intro hBadClock
    unfold compute_running_lifetime
    rw [hStarted]
    simp only [core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok]
    by_cases hNeg : now_ms < 0#i64
    · rw [if_pos hNeg]
    · rw [if_neg hNeg]
      by_cases hBeforeOrigin : now_ms < origin
      · rw [if_pos hBeforeOrigin]
      · rw [if_neg hBeforeOrigin]
        have hWatchdog : now_ms ≥ lifetime.startup_deadline_ms := by
          rcases hBadClock with h | h | h
          · exact absurd h hNeg
          · exact absurd h hBeforeOrigin
          · exact h
        rw [if_pos hWatchdog]
  · intro hNonNeg hAfterOrigin hBeforeWatchdog hSubNone
    unfold compute_running_lifetime
    rw [hStarted]
    simp only [core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok]
    rw [if_neg hNonNeg, if_neg hAfterOrigin, if_neg hBeforeWatchdog]
    rcases hSubNone with hSub1 | ⟨dur, hSub1, hSub2⟩
    · rw [hSub1]
      simp [lift, core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
        core.convert.FromSame.from, bind_tc_ok]
    · rw [hSub1, hSub2]
      simp [lift, core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
        core.convert.FromSame.from, bind_tc_ok]
  · intro dur maxDur hNonNeg hAfterOrigin hBeforeWatchdog hSub1 hSub2 hAddNone
    unfold compute_running_lifetime
    rw [hStarted]
    simp only [core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok]
    rw [if_neg hNonNeg, if_neg hAfterOrigin, if_neg hBeforeWatchdog]
    rw [hSub1, hSub2]
    rcases hAddNone with hAdd1 | ⟨newDl, hAdd1, hAdd2⟩
    · simp [lift, hSub1, hSub2, hAdd1, core.option.Option.ok_or,
        core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
        core.convert.FromSame.from, bind_tc_ok]
    · simp [lift, hSub1, hSub2, hAdd1, hAdd2, core.option.Option.ok_or,
        core.result.Result.Insts.CoreOpsTry.branch,
        core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
        core.convert.FromSame.from, bind_tc_ok]

@[qedup.proof of := ComputeRunningLifetimeCreateRefreshes]
theorem compute_running_lifetime_create_refreshes_ok :
    ComputeRunningLifetimeCreateRefreshes := by
  intro lifetime origin now_ms dur maxDur newDl newMax hStarted
    hNonNeg hAfterOrigin hBeforeWatchdog hSub1 hSub2 hAdd1 hAdd2
  unfold compute_running_lifetime
  rw [hStarted]
  simp only [core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok]
  rw [if_neg hNonNeg, if_neg hAfterOrigin, if_neg hBeforeWatchdog]
  simp [lift, hSub1, hSub2, hAdd1, hAdd2, bind_tc_ok]

@[qedup.proof of := ComputeRunningLifetimeRejectsPauseAndKill]
theorem compute_running_lifetime_rejects_pause_and_kill_ok :
    ComputeRunningLifetimeRejectsPauseAndKill := by
  intro lifetime origin now_ms hStarted
  constructor <;>
  · unfold compute_running_lifetime
    rw [hStarted]
    simp only [core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok]
    by_cases hNeg : now_ms < 0#i64
    · rw [if_pos hNeg]
    · rw [if_neg hNeg]
      by_cases hBeforeOrigin : now_ms < origin
      · rw [if_pos hBeforeOrigin]
      · rw [if_neg hBeforeOrigin]

end Proofs.Units.ControllerService.InboxAdmission
