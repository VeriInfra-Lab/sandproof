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

end Proofs.Units.ControllerService.InboxAdmission
