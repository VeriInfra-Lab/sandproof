import Qedup
import Aeneas
import Extracted.SandproofCenterService.Types
import Extracted.SandproofCenterService.Funs

namespace Proofs.Units.CenterService.LifecycleDispatch

open Aeneas Aeneas.Std Result
open Extracted.SandproofCenterService
open Extracted.SandproofCenterService.lifecycle_policy

/-- **Renewal Checkpoint Route Exact Characterization (`lifecycle_dispatch.rs`)**:
A non-Renew operation always uses `UseOrdinaryListener`. A Renew selects `UseSelectedRoute`
iff exactly one unfenced `Original` route matches, and stays `Pending` iff multiple
unfenced routes match or zero match while the checkpoint identity is fenced. -/
@[qedup.spec id := "decide_renewal_checkpoint_route_exact", root := "sandproof_center_service::lifecycle_policy::decide_renewal_checkpoint_route"]
def DecideRenewalCheckpointRouteExact : Prop :=
  ∀ (is_renew : Bool) (matching_unfenced_routes : Std.U64) (checkpoint_is_fenced : Bool),
    (decide_renewal_checkpoint_route is_renew matching_unfenced_routes checkpoint_is_fenced =
        ok RenewalCheckpointRouteDecision.UseOrdinaryListener ↔
      (is_renew = false ∨
        (matching_unfenced_routes.val = 0 ∧ checkpoint_is_fenced = false))) ∧
    (decide_renewal_checkpoint_route is_renew matching_unfenced_routes checkpoint_is_fenced =
        ok RenewalCheckpointRouteDecision.UseSelectedRoute ↔
      (is_renew = true ∧ matching_unfenced_routes.val = 1)) ∧
    (decide_renewal_checkpoint_route is_renew matching_unfenced_routes checkpoint_is_fenced =
        ok RenewalCheckpointRouteDecision.Pending ↔
      (is_renew = true ∧
        (2 ≤ matching_unfenced_routes.val ∨
          (matching_unfenced_routes.val = 0 ∧ checkpoint_is_fenced = true))))

/-- **Create Observation Readiness Fail-Closed (`lifecycle_dispatch.rs`)**:
Clock regressions (`after_ms < before_ms`), expired deadlines, and mismatched requests or
current intents always fail closed (`FailClockRegression` > `TimedOut` > `Superseded`) and
never reach `ProceedToFinalize` or `AcceptRefused`. -/
@[qedup.spec id := "decide_create_observation_readiness_fail_closed", root := "sandproof_center_service::lifecycle_policy::decide_create_observation_readiness"]
def DecideCreateObservationReadinessFailClosed : Prop :=
  ∀ (before_ms after_ms : Std.U64)
    (deadline_ok matches_request matches_current : Bool)
    (readiness : CreateReadinessKind),
    (after_ms.val < before_ms.val →
      decide_create_observation_readiness before_ms after_ms deadline_ok
        matches_request matches_current readiness =
        ok CreateObservationReadinessDecision.FailClockRegression) ∧
    (before_ms.val ≤ after_ms.val → deadline_ok = false →
      decide_create_observation_readiness before_ms after_ms deadline_ok
        matches_request matches_current readiness =
        ok CreateObservationReadinessDecision.TimedOut) ∧
    (before_ms.val ≤ after_ms.val → deadline_ok = true →
      (matches_request = false ∨ matches_current = false) →
      decide_create_observation_readiness before_ms after_ms deadline_ok
        matches_request matches_current readiness =
        ok CreateObservationReadinessDecision.Superseded) ∧
    ((decide_create_observation_readiness before_ms after_ms deadline_ok
        matches_request matches_current readiness =
        ok CreateObservationReadinessDecision.ProceedToFinalize) ↔
      (before_ms.val ≤ after_ms.val ∧ deadline_ok = true ∧
       matches_request = true ∧ matches_current = true ∧
       readiness = CreateReadinessKind.Observed)) ∧
    ((decide_create_observation_readiness before_ms after_ms deadline_ok
        matches_request matches_current readiness =
        ok CreateObservationReadinessDecision.AcceptRefused) ↔
      (before_ms.val ≤ after_ms.val ∧ deadline_ok = true ∧
       matches_request = true ∧ matches_current = true ∧
       readiness = CreateReadinessKind.Refused)) ∧
    ((readiness = CreateReadinessKind.Pending ∨
      readiness = CreateReadinessKind.Expired ∨
      readiness = CreateReadinessKind.NotRunning ∨
      readiness = CreateReadinessKind.NotCurrent ∨
      readiness = CreateReadinessKind.Observed) →
      decide_create_observation_readiness before_ms after_ms deadline_ok
        matches_request matches_current readiness ≠
        ok CreateObservationReadinessDecision.AcceptRefused) ∧
    ((decide_create_observation_readiness before_ms after_ms deadline_ok
        matches_request matches_current readiness =
        ok CreateObservationReadinessDecision.FailClockRegression) ↔
      after_ms.val < before_ms.val) ∧
    ((decide_create_observation_readiness before_ms after_ms deadline_ok
        matches_request matches_current readiness =
        ok CreateObservationReadinessDecision.TimedOut) ↔
      (before_ms.val ≤ after_ms.val ∧ deadline_ok = false)) ∧
    ((decide_create_observation_readiness before_ms after_ms deadline_ok
        matches_request matches_current readiness =
        ok CreateObservationReadinessDecision.Superseded) ↔
      (before_ms.val ≤ after_ms.val ∧ deadline_ok = true ∧
       (matches_request = false ∨ matches_current = false))) ∧
    ((decide_create_observation_readiness before_ms after_ms deadline_ok
        matches_request matches_current readiness =
        ok CreateObservationReadinessDecision.Pending) ↔
      (before_ms.val ≤ after_ms.val ∧ deadline_ok = true ∧
       matches_request = true ∧ matches_current = true ∧
       readiness = CreateReadinessKind.Pending)) ∧
    ((decide_create_observation_readiness before_ms after_ms deadline_ok
        matches_request matches_current readiness =
        ok CreateObservationReadinessDecision.HostBusy) ↔
      (before_ms.val ≤ after_ms.val ∧ deadline_ok = true ∧
       matches_request = true ∧ matches_current = true ∧
       (readiness = CreateReadinessKind.NotCurrent ∨
        readiness = CreateReadinessKind.NotRunning ∨
        readiness = CreateReadinessKind.Expired)))

/-- **Create Observation Finalize Exact Characterization (`lifecycle_dispatch.rs`)**:
An `Observed` probe is accepted iff any required renewal checkpoint snapshot and route
remained stable before the deadline, the clock/health policy accepted the observation, and
the lease has not expired (`after_ms < end_at_ms`). -/
@[qedup.spec id := "decide_create_observation_finalize_iff", root := "sandproof_center_service::lifecycle_policy::decide_create_observation_finalize"]
def DecideCreateObservationFinalizeIff : Prop :=
  ∀ (checkpoint_required checkpoint_snapshot_present checkpoint_route_matches
    checkpoint_deadline_ok policy_healthy : Bool)
    (after_ms end_at_ms : Std.U64),
    (decide_create_observation_finalize checkpoint_required checkpoint_snapshot_present
        checkpoint_route_matches checkpoint_deadline_ok policy_healthy after_ms end_at_ms =
        ok CreateObservationFinalizeDecision.AcceptObserved ↔
      ((checkpoint_required = false ∨
          (checkpoint_snapshot_present = true ∧
           checkpoint_route_matches = true ∧
           checkpoint_deadline_ok = true)) ∧
       policy_healthy = true ∧
       after_ms.val < end_at_ms.val)) ∧
    (checkpoint_required = true →
      (checkpoint_snapshot_present = false ∨ checkpoint_route_matches = false) →
      decide_create_observation_finalize checkpoint_required checkpoint_snapshot_present
        checkpoint_route_matches checkpoint_deadline_ok policy_healthy after_ms end_at_ms =
        ok CreateObservationFinalizeDecision.Superseded) ∧
    (decide_create_observation_finalize checkpoint_required checkpoint_snapshot_present
        checkpoint_route_matches checkpoint_deadline_ok policy_healthy after_ms end_at_ms =
        ok CreateObservationFinalizeDecision.Superseded ↔
      (checkpoint_required = true ∧
       (checkpoint_snapshot_present = false ∨ checkpoint_route_matches = false))) ∧
    (decide_create_observation_finalize checkpoint_required checkpoint_snapshot_present
        checkpoint_route_matches checkpoint_deadline_ok policy_healthy after_ms end_at_ms =
        ok CreateObservationFinalizeDecision.TimedOut ↔
      (checkpoint_required = true ∧
       checkpoint_snapshot_present = true ∧
       checkpoint_route_matches = true ∧
       checkpoint_deadline_ok = false)) ∧
    (decide_create_observation_finalize checkpoint_required checkpoint_snapshot_present
        checkpoint_route_matches checkpoint_deadline_ok policy_healthy after_ms end_at_ms =
        ok CreateObservationFinalizeDecision.HostBusy ↔
      ((checkpoint_required = false ∨
          (checkpoint_snapshot_present = true ∧
           checkpoint_route_matches = true ∧
           checkpoint_deadline_ok = true)) ∧
       (policy_healthy = false ∨ end_at_ms.val ≤ after_ms.val)))

/-- **Unload Admission Guards (`lifecycle.rs`)**:
Public unload rejects any phase other than `Creating` or `Running` with `RejectConflict`,
and otherwise bijectively routes `(is_resumed, freeze_branches)` without crossing frozen vs.
public or resumed vs. create boundaries. -/
@[qedup.spec id := "decide_unload_admission_guards", root := "sandproof_center_service::lifecycle_policy::decide_unload_admission"]
def DecideUnloadAdmissionGuards : Prop :=
  ∀ (phase : LifecyclePhaseKind) (is_resumed freeze_branches : Bool),
    (decide_unload_admission phase is_resumed freeze_branches =
        ok UnloadAdmissionDecision.RejectConflict ↔
      (phase ≠ LifecyclePhaseKind.Creating ∧ phase ≠ LifecyclePhaseKind.Running)) ∧
    ((phase = LifecyclePhaseKind.Creating ∨ phase = LifecyclePhaseKind.Running) →
      (decide_unload_admission phase true true = ok UnloadAdmissionDecision.AcceptFrozenResumed ∧
       decide_unload_admission phase true false = ok UnloadAdmissionDecision.AcceptPublicResumed ∧
       decide_unload_admission phase false true = ok UnloadAdmissionDecision.AcceptFrozenCreate ∧
       decide_unload_admission phase false false = ok UnloadAdmissionDecision.AcceptPublicCreate))

/-- **Unload Retry & Replay Precedence (`lifecycle.rs`)**:
An exact committed replay always returns `ReturnReplay` regardless of timeout or error state;
sleeping retry occurs iff no replay exists, the error is `Pending`, and positive reply budget
remains; otherwise fail-closed diagnostics are emitted. -/
@[qedup.spec id := "decide_unload_retry_replay_and_bounds", root := "sandproof_center_service::lifecycle_policy::decide_unload_retry"]
def DecideUnloadRetryReplayAndBounds : Prop :=
  ∀ (has_replay is_pending has_time_left observation_expired : Bool),
    (decide_unload_retry has_replay is_pending has_time_left observation_expired =
        ok UnloadRetryDecision.ReturnReplay ↔
      has_replay = true) ∧
    (decide_unload_retry has_replay is_pending has_time_left observation_expired =
        ok UnloadRetryDecision.SleepAndRetry ↔
      (has_replay = false ∧ is_pending = true ∧ has_time_left = true)) ∧
    (has_replay = false → (is_pending = false ∨ has_time_left = false) →
      decide_unload_retry has_replay is_pending has_time_left observation_expired =
        ok (UnloadRetryDecision.FailEmitDiagnostic observation_expired))

/-- **Query Projection Running Characterization (`lifecycle.rs`)**:
Public `Running` projection is permitted iff the committed authority intent still matches,
phase is `Running`, and the observed lease has not expired (`now_ms < end_at_ms`). -/
@[qedup.spec id := "decide_query_projection_running_iff", root := "sandproof_center_service::lifecycle_policy::decide_query_projection_running"]
def DecideQueryProjectionRunningIff : Prop :=
  ∀ (intent_matches : Bool) (phase : LifecyclePhaseKind) (now_ms end_at_ms : Std.U64),
    (decide_query_projection_running intent_matches phase now_ms end_at_ms =
        ok QueryProjectionDecision.ReturnRunning ↔
      (intent_matches = true ∧
       phase = LifecyclePhaseKind.Running ∧
       now_ms.val < end_at_ms.val))

/-- **Background Round Pending Exact Characterization (`lifecycle.rs`)**:
`lifecycle_background_round_has_pending` reports `true` iff the authority lock succeeded,
the dispatch batch read succeeded, and `pending_count > 0`. -/
@[qedup.spec id := "decide_lifecycle_background_pending_iff", root := "sandproof_center_service::lifecycle_policy::decide_lifecycle_background_pending"]
def DecideLifecycleBackgroundPendingIff : Prop :=
  ∀ (lock_ok batch_ok : Bool) (pending_count : Std.Usize),
    decide_lifecycle_background_pending lock_ok batch_ok pending_count = ok true ↔
      (lock_ok = true ∧ batch_ok = true ∧ 0 < pending_count.val)

/-- **Reconcile Intent Routing (`lifecycle_dispatch.rs`)**:
Unrecorded, mismatched, or non-current host receipts always fail closed to `SkipNotCurrent`.
Resumed executions route to `Resume` (even for `Renew`), while unresumed `Resume` intents
never fall through to `CreateOrRenew`. -/
@[qedup.spec id := "decide_reconcile_target_routing", root := "sandproof_center_service::lifecycle_policy::decide_reconcile_target"]
def DecideReconcileTargetRouting : Prop :=
  ∀ (record_ok record_matches record_current : Bool)
    (op : ReconcileOperationKind) (is_resumed_exec : Bool),
    ((record_ok = false ∨ record_matches = false ∨ record_current = false) →
      decide_reconcile_target record_ok record_matches record_current op is_resumed_exec =
        ok ReconcileTarget.SkipNotCurrent) ∧
    (record_ok = true → record_matches = true → record_current = true →
      decide_reconcile_target record_ok record_matches record_current
        ReconcileOperationKind.Unload is_resumed_exec = ok ReconcileTarget.Unload ∧
      decide_reconcile_target record_ok record_matches record_current
        ReconcileOperationKind.Destroy is_resumed_exec = ok ReconcileTarget.Terminal ∧
      decide_reconcile_target record_ok record_matches record_current
        ReconcileOperationKind.Resume false = ok ReconcileTarget.SkipNotCurrent ∧
      (is_resumed_exec = true →
        (op = ReconcileOperationKind.Create ∨
         op = ReconcileOperationKind.Renew ∨
         op = ReconcileOperationKind.Resume) →
        decide_reconcile_target record_ok record_matches record_current op is_resumed_exec =
          ok ReconcileTarget.Resume) ∧
      (is_resumed_exec = false →
        (op = ReconcileOperationKind.Create ∨ op = ReconcileOperationKind.Renew) →
        decide_reconcile_target record_ok record_matches record_current op is_resumed_exec =
          ok ReconcileTarget.CreateOrRenew))

/-- **Reconcile Unload Observation Characterization (`lifecycle_dispatch.rs`)**:
Unload observation acceptance requires host success, request match, at least one of
`unloaded` or `continued`, and a valid deadline; expired deadlines fail closed to `TimedOut`. -/
@[qedup.spec id := "decide_reconcile_unload_observation_iff", root := "sandproof_center_service::lifecycle_policy::decide_reconcile_unload_observation"]
def DecideReconcileUnloadObservationIff : Prop :=
  ∀ (host_ok matches_request has_unloaded has_continued deadline_ok : Bool),
    (decide_reconcile_unload_observation host_ok matches_request has_unloaded
        has_continued deadline_ok = ok UnloadObserveDecision.AcceptContinued ↔
      (host_ok = true ∧ matches_request = true ∧
       has_continued = true ∧ deadline_ok = true)) ∧
    (decide_reconcile_unload_observation host_ok matches_request has_unloaded
        has_continued deadline_ok = ok UnloadObserveDecision.AcceptUnloaded ↔
      (host_ok = true ∧ matches_request = true ∧
       has_unloaded = true ∧ has_continued = false ∧ deadline_ok = true)) ∧
    (decide_reconcile_unload_observation host_ok matches_request has_unloaded
        has_continued deadline_ok = ok UnloadObserveDecision.TimedOut ↔
      (host_ok = true ∧ matches_request = true ∧
       (has_unloaded = true ∨ has_continued = true) ∧ deadline_ok = false)) ∧
    (decide_reconcile_unload_observation host_ok matches_request has_unloaded
        has_continued deadline_ok = ok UnloadObserveDecision.NotReady ↔
      (host_ok = false ∨ matches_request = false ∨
       (has_unloaded = false ∧ has_continued = false)))

/-- **Reconcile Terminal Observation Guard (`lifecycle_dispatch.rs`)**:
A host terminal observation is eligible for authority persistence iff the host call succeeded,
matched the intent, and reported `Cleaned`. -/
@[qedup.spec id := "decide_reconcile_terminal_observation_iff", root := "sandproof_center_service::lifecycle_policy::decide_reconcile_terminal_observation"]
def DecideReconcileTerminalObservationIff : Prop :=
  ∀ (host_ok matches_request is_cleaned : Bool),
    decide_reconcile_terminal_observation host_ok matches_request is_cleaned =
        ok TerminalObserveDecision.PersistTerminal ↔
      (host_ok = true ∧ matches_request = true ∧ is_cleaned = true)

/-- **Reconcile Terminal Observation `NotReady` Guard (`lifecycle_dispatch.rs`)**:
Any failed, mismatched, or non-`Cleaned` host terminal observation returns `NotReady`. -/
@[qedup.spec id := "decide_reconcile_terminal_observation_not_ready_iff", root := "sandproof_center_service::lifecycle_policy::decide_reconcile_terminal_observation"]
def DecideReconcileTerminalObservationNotReadyIff : Prop :=
  ∀ (host_ok matches_request is_cleaned : Bool),
    decide_reconcile_terminal_observation host_ok matches_request is_cleaned =
        ok TerminalObserveDecision.NotReady ↔
      (host_ok = false ∨ matches_request = false ∨ is_cleaned = false)

/-- **Reconcile Terminal Persist-Before-Confirm (`lifecycle_dispatch.rs`)**:
Zero forged terminal acknowledgements: `ConfirmedDone` is returned iff the authority first
persisted the terminal observation, the host confirmation succeeded and matched, and the
authority persisted the confirmation; `FatalError` propagates `PropagateAuthorityError`, and
conflicts or host non-readiness yield `NotReady`. -/
@[qedup.spec id := "decide_reconcile_terminal_confirm_iff", root := "sandproof_center_service::lifecycle_policy::decide_reconcile_terminal_confirm"]
def DecideReconcileTerminalConfirmIff : Prop :=
  ∀ (observe_saved : AuthoritySaveOutcome)
    (host_confirm_ok host_confirm_matches : Bool)
    (confirm_saved : AuthoritySaveOutcome),
    (decide_reconcile_terminal_confirm observe_saved host_confirm_ok
        host_confirm_matches confirm_saved = ok TerminalConfirmDecision.ConfirmedDone ↔
      (observe_saved = AuthoritySaveOutcome.Ok ∧
       host_confirm_ok = true ∧
       host_confirm_matches = true ∧
       confirm_saved = AuthoritySaveOutcome.Ok)) ∧
    (observe_saved = AuthoritySaveOutcome.FatalError →
      decide_reconcile_terminal_confirm observe_saved host_confirm_ok
        host_confirm_matches confirm_saved =
        ok TerminalConfirmDecision.PropagateAuthorityError) ∧
    (decide_reconcile_terminal_confirm observe_saved host_confirm_ok
        host_confirm_matches confirm_saved =
        ok TerminalConfirmDecision.PropagateAuthorityError ↔
      (observe_saved = AuthoritySaveOutcome.FatalError ∨
       (observe_saved = AuthoritySaveOutcome.Ok ∧
        host_confirm_ok = true ∧
        host_confirm_matches = true ∧
        confirm_saved = AuthoritySaveOutcome.FatalError))) ∧
    (decide_reconcile_terminal_confirm observe_saved host_confirm_ok
        host_confirm_matches confirm_saved = ok TerminalConfirmDecision.NotReady ↔
      (observe_saved = AuthoritySaveOutcome.RecoverableConflict ∨
       (observe_saved = AuthoritySaveOutcome.Ok ∧
        (host_confirm_ok = false ∨ host_confirm_matches = false ∨
         confirm_saved = AuthoritySaveOutcome.RecoverableConflict))))

/-- **Wait Current Running Step Characterization (`lifecycle_dispatch.rs`)**:
`wait_current_running` returns `RunningReady` iff the current intent matches, the session is
not terminating, an observation succeeded with phase `Running` and running facts, the lease is
unexpired (`now_ms < end_at_ms`), and the post-check deadline holds. -/
@[qedup.spec id := "decide_wait_running_step_iff", root := "sandproof_center_service::lifecycle_policy::decide_wait_running_step"]
def DecideWaitRunningStepIff : Prop :=
  ∀ (intent_matches is_terminating observed : Bool)
    (phase : LifecyclePhaseKind) (has_running_facts : Bool)
    (now_ms end_at_ms : Std.U64) (post_deadline_ok : Bool),
    (decide_wait_running_step intent_matches is_terminating observed phase
        has_running_facts now_ms end_at_ms post_deadline_ok =
        ok WaitRunningDecision.RunningReady ↔
      (intent_matches = true ∧
       is_terminating = false ∧
       observed = true ∧
       phase = LifecyclePhaseKind.Running ∧
       has_running_facts = true ∧
       now_ms.val < end_at_ms.val ∧
       post_deadline_ok = true)) ∧
    (decide_wait_running_step intent_matches is_terminating observed phase
        has_running_facts now_ms end_at_ms post_deadline_ok =
        ok WaitRunningDecision.FailClosedUnknown ↔
      (intent_matches = false ∨
       is_terminating = true ∨
       (observed = true ∧ phase = LifecyclePhaseKind.Running ∧ has_running_facts = false))) ∧
    (decide_wait_running_step intent_matches is_terminating observed phase
        has_running_facts now_ms end_at_ms post_deadline_ok =
        ok WaitRunningDecision.TimedOut ↔
      (intent_matches = true ∧
       is_terminating = false ∧
       observed = true ∧
       phase = LifecyclePhaseKind.Running ∧
       has_running_facts = true ∧
       now_ms.val < end_at_ms.val ∧
       post_deadline_ok = false)) ∧
    (decide_wait_running_step intent_matches is_terminating observed phase
        has_running_facts now_ms end_at_ms post_deadline_ok =
        ok WaitRunningDecision.RetryPoll ↔
      (intent_matches = true ∧
       is_terminating = false ∧
       (observed = false ∨ phase ≠ LifecyclePhaseKind.Running ∨
        (has_running_facts = true ∧ end_at_ms.val ≤ now_ms.val))))

/-- **Wait Terminal Absent-Record Characterization (`lifecycle_dispatch.rs`)**:
When the active session record has been retired, `wait_current_terminal_before` succeeds iff
the deadline still holds and the retention lane holds a matching `Cleaned` stamp; expired
deadlines yield `TimedOut`, uncleaned/missing stamps yield `FailClosedUnknown`, and `RetryPoll`
is never returned. -/
@[qedup.spec id := "decide_wait_terminal_absent_iff", root := "sandproof_center_service::lifecycle_policy::decide_wait_terminal_absent"]
def DecideWaitTerminalAbsentIff : Prop :=
  ∀ (last_retired_present last_retired_cleaned last_retired_matches deadline_ok : Bool),
    (decide_wait_terminal_absent last_retired_present last_retired_cleaned
        last_retired_matches deadline_ok = ok WaitTerminalDecision.CleanedReady ↔
      (deadline_ok = true ∧
       last_retired_present = true ∧
       last_retired_cleaned = true ∧
       last_retired_matches = true)) ∧
    (deadline_ok = false →
      decide_wait_terminal_absent last_retired_present last_retired_cleaned
        last_retired_matches deadline_ok = ok WaitTerminalDecision.TimedOut) ∧
    (decide_wait_terminal_absent last_retired_present last_retired_cleaned
        last_retired_matches deadline_ok = ok WaitTerminalDecision.TimedOut ↔
      deadline_ok = false) ∧
    (decide_wait_terminal_absent last_retired_present last_retired_cleaned
        last_retired_matches deadline_ok = ok WaitTerminalDecision.FailClosedUnknown ↔
      (deadline_ok = true ∧
       (last_retired_present = false ∨ last_retired_cleaned = false ∨
        last_retired_matches = false))) ∧
    (decide_wait_terminal_absent last_retired_present last_retired_cleaned
        last_retired_matches deadline_ok ≠ ok WaitTerminalDecision.RetryPoll)

/-- **Wait Terminal Present-Record Characterization (`lifecycle_dispatch.rs`)**:
While the session record is present, `wait_current_terminal_before` returns `CleanedReady` iff
the current operation matches, a matching `Cleaned` terminal result is present, and the
deadline has not expired; missing or mismatched intents fail closed (`FailClosedUnknown`),
expired confirmed results yield `TimedOut`, and unconfirmed/non-`Cleaned` states yield `RetryPoll`. -/
@[qedup.spec id := "decide_wait_terminal_present_iff", root := "sandproof_center_service::lifecycle_policy::decide_wait_terminal_present"]
def DecideWaitTerminalPresentIff : Prop :=
  ∀ (has_current_op intent_matches has_terminal terminal_cleaned
    terminal_matches deadline_ok : Bool),
    (decide_wait_terminal_present has_current_op intent_matches has_terminal
        terminal_cleaned terminal_matches deadline_ok = ok WaitTerminalDecision.CleanedReady ↔
      (has_current_op = true ∧
       intent_matches = true ∧
       has_terminal = true ∧
       terminal_cleaned = true ∧
       terminal_matches = true ∧
       deadline_ok = true)) ∧
    ((has_current_op = false ∨ intent_matches = false) →
      decide_wait_terminal_present has_current_op intent_matches has_terminal
        terminal_cleaned terminal_matches deadline_ok =
        ok WaitTerminalDecision.FailClosedUnknown) ∧
    (decide_wait_terminal_present has_current_op intent_matches has_terminal
        terminal_cleaned terminal_matches deadline_ok =
        ok WaitTerminalDecision.FailClosedUnknown ↔
      (has_current_op = false ∨ intent_matches = false)) ∧
    (decide_wait_terminal_present has_current_op intent_matches has_terminal
        terminal_cleaned terminal_matches deadline_ok = ok WaitTerminalDecision.TimedOut ↔
      (has_current_op = true ∧
       intent_matches = true ∧
       has_terminal = true ∧
       terminal_cleaned = true ∧
       terminal_matches = true ∧
       deadline_ok = false)) ∧
    (decide_wait_terminal_present has_current_op intent_matches has_terminal
        terminal_cleaned terminal_matches deadline_ok = ok WaitTerminalDecision.RetryPoll ↔
      (has_current_op = true ∧
       intent_matches = true ∧
       (has_terminal = false ∨ terminal_cleaned = false ∨ terminal_matches = false)))

end Proofs.Units.CenterService.LifecycleDispatch
