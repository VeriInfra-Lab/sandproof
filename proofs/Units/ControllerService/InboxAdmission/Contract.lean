import Qedup
import Aeneas
import Extracted.SandproofControllerService.Types
import Extracted.SandproofControllerService.Funs

namespace Proofs.Units.ControllerService.InboxAdmission

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.controller.admission

/-- Resume within the original lifetime window never extends or refreshes lifetime deadlines
(returns `Ok None` to keep the saved lifetime unchanged). -/
@[qedup.spec id := "compute_running_lifetime_resume_never_refreshes", root := "sandproof_controller_service::controller::admission::compute_running_lifetime"]
def ComputeRunningLifetimeResumeNeverRefreshes : Prop :=
  ∀ (lifetime : Lifetime) (started now_ms : Std.I64),
    lifetime.started_at_ms = some started →
    ¬(now_ms < 0#i64) →
    ¬(now_ms < started) →
    ¬(now_ms ≥ lifetime.deadline_ms) →
    ¬(now_ms ≥ lifetime.max_deadline_ms) →
    compute_running_lifetime OperationKind.Resume lifetime now_ms =
      ok (core.result.Result.Ok none)

/-- Resume outside the valid window (negative clock, clock before `started_at_ms`, or at/past
`deadline_ms` or `max_deadline_ms`) is rejected with `UnsupportedInput`. -/
@[qedup.spec id := "compute_running_lifetime_resume_rejects_expired", root := "sandproof_controller_service::controller::admission::compute_running_lifetime"]
def ComputeRunningLifetimeResumeRejectsExpired : Prop :=
  ∀ (lifetime : Lifetime) (started now_ms : Std.I64),
    lifetime.started_at_ms = some started →
    (now_ms < 0#i64 ∨ now_ms < started ∨ now_ms ≥ lifetime.deadline_ms ∨ now_ms ≥ lifetime.max_deadline_ms) →
    compute_running_lifetime OperationKind.Resume lifetime now_ms =
      ok (core.result.Result.Err LifetimeError.UnsupportedInput)

/-- A lifetime missing `started_at_ms` is always rejected as `CorruptStore`. -/
@[qedup.spec id := "compute_running_lifetime_missing_start_is_corrupt", root := "sandproof_controller_service::controller::admission::compute_running_lifetime"]
def ComputeRunningLifetimeMissingStartIsCorrupt : Prop :=
  ∀ (kind : OperationKind) (lifetime : Lifetime) (now_ms : Std.I64),
    lifetime.started_at_ms = none →
    compute_running_lifetime kind lifetime now_ms =
      ok (core.result.Result.Err LifetimeError.CorruptStore)

end Proofs.Units.ControllerService.InboxAdmission
