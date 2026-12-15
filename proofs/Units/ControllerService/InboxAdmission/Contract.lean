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

/-- `Create` rejects invalid clocks, startup watchdog expiration (`now_ms ≥ startup_deadline_ms`),
and checked addition overflow (`now_ms + duration` or `now_ms + maximum`) with `UnsupportedInput`,
and rejects checked subtraction overflow (`deadline_ms - origin` or `max_deadline_ms - origin`) with
`CorruptStore`. -/
@[qedup.spec id := "compute_running_lifetime_create_rejects", root := "sandproof_controller_service::controller::admission::compute_running_lifetime"]
def ComputeRunningLifetimeCreateRejects : Prop :=
  ∀ (lifetime : Lifetime) (origin now_ms : Std.I64),
    lifetime.started_at_ms = some origin →
    (((now_ms < 0#i64 ∨ now_ms < origin ∨ now_ms ≥ lifetime.startup_deadline_ms) →
        compute_running_lifetime OperationKind.Create lifetime now_ms =
          ok (core.result.Result.Err LifetimeError.UnsupportedInput)) ∧
     (¬(now_ms < 0#i64) → ¬(now_ms < origin) → ¬(now_ms ≥ lifetime.startup_deadline_ms) →
       (I64.checked_sub lifetime.deadline_ms origin = none ∨
        (∃ dur, I64.checked_sub lifetime.deadline_ms origin = some dur ∧
          I64.checked_sub lifetime.max_deadline_ms origin = none)) →
       compute_running_lifetime OperationKind.Create lifetime now_ms =
         ok (core.result.Result.Err LifetimeError.CorruptStore)) ∧
     (∀ (dur maxDur : Std.I64),
       ¬(now_ms < 0#i64) → ¬(now_ms < origin) → ¬(now_ms ≥ lifetime.startup_deadline_ms) →
       I64.checked_sub lifetime.deadline_ms origin = some dur →
       I64.checked_sub lifetime.max_deadline_ms origin = some maxDur →
       (I64.checked_add now_ms dur = none ∨
        (∃ newDl, I64.checked_add now_ms dur = some newDl ∧
          I64.checked_add now_ms maxDur = none)) →
       compute_running_lifetime OperationKind.Create lifetime now_ms =
         ok (core.result.Result.Err LifetimeError.UnsupportedInput)))

/-- Valid `Create` publication refreshes `started_at_ms` to `some now_ms` and shifts both
`deadline_ms` and `max_deadline_ms` by `now_ms - origin`, preserving `startup_deadline_ms`
and `disk_bytes` exactly. -/
@[qedup.spec id := "compute_running_lifetime_create_refreshes", root := "sandproof_controller_service::controller::admission::compute_running_lifetime"]
def ComputeRunningLifetimeCreateRefreshes : Prop :=
  ∀ (lifetime : Lifetime) (origin now_ms dur maxDur newDl newMax : Std.I64),
    lifetime.started_at_ms = some origin →
    ¬(now_ms < 0#i64) →
    ¬(now_ms < origin) →
    ¬(now_ms ≥ lifetime.startup_deadline_ms) →
    I64.checked_sub lifetime.deadline_ms origin = some dur →
    I64.checked_sub lifetime.max_deadline_ms origin = some maxDur →
    I64.checked_add now_ms dur = some newDl →
    I64.checked_add now_ms maxDur = some newMax →
    compute_running_lifetime OperationKind.Create lifetime now_ms =
      ok (core.result.Result.Ok (some {
        lifetime with
        started_at_ms := some now_ms,
        deadline_ms := newDl,
        max_deadline_ms := newMax
      }))

/-- `Pause` and `Kill` never refresh or reuse a running lifetime; whenever `started_at_ms` is
present they are rejected with `UnsupportedInput`. -/
@[qedup.spec id := "compute_running_lifetime_rejects_pause_and_kill", root := "sandproof_controller_service::controller::admission::compute_running_lifetime"]
def ComputeRunningLifetimeRejectsPauseAndKill : Prop :=
  ∀ (lifetime : Lifetime) (origin now_ms : Std.I64),
    lifetime.started_at_ms = some origin →
    compute_running_lifetime OperationKind.Pause lifetime now_ms =
      ok (core.result.Result.Err LifetimeError.UnsupportedInput) ∧
    compute_running_lifetime OperationKind.Kill lifetime now_ms =
      ok (core.result.Result.Err LifetimeError.UnsupportedInput)

end Proofs.Units.ControllerService.InboxAdmission
