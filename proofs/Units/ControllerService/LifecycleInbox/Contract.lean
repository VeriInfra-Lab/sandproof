import Qedup
import Aeneas
import Extracted.SandproofControllerService.Types
import Extracted.SandproofControllerService.Funs

namespace Proofs.Units.ControllerService.LifecycleInbox

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.sandbox_controller_core.ids
open Extracted.SandproofControllerService.sandbox_controller_core.maintenance.retirement
open Extracted.SandproofControllerService.sandproof_protocol.lifecycle.request
open Extracted.SandproofControllerService.controller.internal_inbox.model
open Extracted.SandproofControllerService.controller.admission
open Extracted.SandproofControllerService.capture.work
open Extracted.SandproofControllerService.controller.lifecycle_inbox.model
open Extracted.SandproofControllerService.controller.lifecycle_inbox.codec
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.codec
open Extracted.SandproofControllerService.controller.lifecycle_inbox.native_retirement
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.full
open Extracted.SandproofControllerService.controller.lifecycle_inbox.readiness.snapshot
open Extracted.SandproofControllerService.controller.lifecycle_inbox.access
open Extracted.SandproofControllerService.controller.lifecycle_inbox.audit
open Extracted.SandproofControllerService.controller.lifecycle_inbox.pending
open Extracted.SandproofControllerService.application.coordinator.internal_health

/-- Exact bidirectional characterization of `config_bounds_valid`: deployment and host epoch
validity hold, all session/operation/byte bounds are within limits, and `config_required_bytes`
evaluates without overflow to at most 16 MiB (`16777216`). -/
@[qedup.spec id := "config_bounds_valid_iff", root := "sandproof_controller_service::controller::lifecycle_inbox::model::config_bounds_valid"]
def ConfigBoundsValidIff : Prop :=
  ∀ (deployment_matches host_epoch_valid : Bool)
    (max_sessions max_operations_per_session : Std.U16)
    (max_options_bytes max_profile_bytes max_manifest_bytes : Std.U32),
    config_bounds_valid deployment_matches host_epoch_valid max_sessions
      max_operations_per_session max_options_bytes max_profile_bytes max_manifest_bytes = ok true ↔
      (deployment_matches = true ∧
       host_epoch_valid = true ∧
       1 ≤ max_sessions.val ∧ max_sessions.val ≤ 4096 ∧
       8 ≤ max_operations_per_session.val ∧ max_operations_per_session.val ≤ 128 ∧
       1 ≤ max_options_bytes.val ∧ max_options_bytes.val ≤ 65536 ∧
       1 ≤ max_profile_bytes.val ∧ max_profile_bytes.val ≤ 65536 ∧
       1 ≤ max_manifest_bytes.val ∧ max_manifest_bytes.val ≤ 262144 ∧
       max_sessions.val *
         (4 * max_options_bytes.val +
          max_operations_per_session.val * 8192 +
          2 * max_manifest_bytes.val +
          max_profile_bytes.val +
          32768) + 8192 ≤ 16777216)

/-- Exhaustive 3-way classification of `retention_slot_decision`: rejects with `RejectConflict`
iff the identity was recently retired, the slot is out of `1..=max_sessions`, or the lane window
does not match; rejects with `RejectCapacity` iff conflict guards pass and sessions/slot are full;
and returns `Admit` iff all bounds, window, and capacity guards hold. -/
@[qedup.spec id := "retention_slot_decision_classified", root := "sandproof_controller_service::controller::lifecycle_inbox::model::retention_slot_decision"]
def RetentionSlotDecisionClassified : Prop :=
  ∀ (recently_retired : Bool) (slot max_sessions : Std.U16)
    (lane_window_matches : Bool) (active_sessions : Std.Usize) (slot_used : Bool),
    let conflict :=
      recently_retired = true ∨ slot.val = 0 ∨ slot.val > max_sessions.val ∨ lane_window_matches = false
    let capacity := active_sessions.val ≥ max_sessions.val ∨ slot_used = true
    (retention_slot_decision recently_retired slot max_sessions lane_window_matches
      active_sessions slot_used = ok RetentionSlotDecision.RejectConflict ↔ conflict) ∧
    (retention_slot_decision recently_retired slot max_sessions lane_window_matches
      active_sessions slot_used = ok RetentionSlotDecision.RejectCapacity ↔ (¬conflict ∧ capacity)) ∧
    (retention_slot_decision recently_retired slot max_sessions lane_window_matches
      active_sessions slot_used = ok RetentionSlotDecision.Admit ↔ (¬conflict ∧ ¬capacity))

/-- Exact bidirectional characterization of `sessions_conflict`: two inbox sessions conflict iff
they share the same session ID, occupy the same retention slot, or bind the same local sandbox. -/
@[qedup.spec id := "sessions_conflict_iff", root := "sandproof_controller_service::controller::lifecycle_inbox::model::sessions_conflict"]
def SessionsConflictIff : Prop :=
  ∀ (same_session_id : Bool) (old_slot new_slot : Std.U16)
    (old_local new_local : Option InternalLocalBinding),
    sessions_conflict same_session_id old_slot new_slot old_local new_local = ok true ↔
      (same_session_id = true ∨
       old_slot = new_slot ∨
       (∃ prior local_, old_local = some prior ∧ new_local = some local_ ∧
         prior.sandbox = local_.sandbox))

/-- Exact bidirectional characterization of `sql_i64`: converts a `u64` to `some i64` iff
`value ≤ i64::MAX` (`9223372036854775807`), and `none` otherwise. -/
@[qedup.spec id := "sql_i64_iff", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::codec::sql_i64"]
def SqlI64Iff : Prop :=
  ∀ (value : Std.U64),
    (∃ r : Std.I64, sql_i64 value = ok (some r) ∧ r.val = (value.val : Int)) ↔
      value.val ≤ 9223372036854775807

/-- Exact bidirectional characterization of `source_work_rows_valid`: SQLite
`controller_source_work_records` integrity holds iff `reserve` fits within `max_sql_value_bytes`
and 16 MiB, row count and min/max IDs span `1..=expected_rows_sql`, all reserve sizes equal
`reserve_sql`, and `0 ≤ max_len ≤ reserve`. -/
@[qedup.spec id := "source_work_rows_valid_iff", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::codec::source_work_rows_valid"]
def SourceWorkRowsValidIff : Prop :=
  ∀ (expected_rows_sql : Std.I64) (reserve : Std.U64) (reserve_sql : Std.I64)
    (max_sql_value_bytes : Std.U64) (row_count min_id max_id min_reserve max_reserve max_len : Std.I64),
    source_work_rows_valid expected_rows_sql reserve reserve_sql max_sql_value_bytes
      row_count min_id max_id min_reserve max_reserve max_len = ok true ↔
      (reserve.val ≤ max_sql_value_bytes.val ∧
       reserve.val ≤ 16777216 ∧
       row_count = expected_rows_sql ∧
       min_id.val = 1 ∧
       max_id = expected_rows_sql ∧
       min_reserve = reserve_sql ∧
       max_reserve = reserve_sql ∧
       0 ≤ max_len.val ∧
       max_len.val ≤ (reserve.val : Int))

/-- Exact bidirectional characterization of `inbox_row_bounds_valid`: SQLite inbox row bounds
hold iff both `length` and `reserve` are non-negative and `length ≤ reserve ≤ min(max_sql_value_bytes, 16 MiB)`. -/
@[qedup.spec id := "inbox_row_bounds_valid_iff", root := "sandproof_controller_service::controller::lifecycle_inbox::codec::inbox_row_bounds_valid"]
def InboxRowBoundsValidIff : Prop :=
  ∀ (length reserve : Std.I64) (max_sql_value_bytes : Std.U64),
    inbox_row_bounds_valid length reserve max_sql_value_bytes = ok true ↔
      (0 ≤ length.val ∧
       0 ≤ reserve.val ∧
       length.val ≤ reserve.val ∧
       reserve.val ≤ (max_sql_value_bytes.val : Int) ∧
       reserve.val ≤ 16777216)

/-- Exhaustive 3-way classification of `compute_charged_bytes`: returns `CorruptStore` iff
`future_sql < 0`, `future < length`, or `future > max_sql_value_bytes`; returns
`MaintenanceCapacity` iff bounds pass and `current - length + future` underflows or overflows `u64`;
and returns `Ok next` with `next.val = current.val - length.val + future_sql.val` otherwise. -/
@[qedup.spec id := "compute_charged_bytes_classified", root := "sandproof_controller_service::controller::lifecycle_inbox::codec::compute_charged_bytes"]
def ComputeChargedBytesClassified : Prop :=
  ∀ (current length : Std.U64) (future_sql : Std.I64) (max_sql_value_bytes : Std.U64),
    let corrupt :=
      future_sql.val < 0 ∨ future_sql.val < (length.val : Int) ∨
      future_sql.val > (max_sql_value_bytes.val : Int)
    let arith_err :=
      length.val > current.val ∨
      ((current.val : Int) - (length.val : Int) + future_sql.val ≥ (2 ^ 64 : Int))
    (compute_charged_bytes current length future_sql max_sql_value_bytes =
      ok (core.result.Result.Err ChargedBytesError.CorruptStore) ↔ corrupt) ∧
    (compute_charged_bytes current length future_sql max_sql_value_bytes =
      ok (core.result.Result.Err ChargedBytesError.MaintenanceCapacity) ↔ (¬corrupt ∧ arith_err)) ∧
    (∀ (next : Std.U64),
      compute_charged_bytes current length future_sql max_sql_value_bytes =
        ok (core.result.Result.Ok next) ↔
        (¬corrupt ∧ ¬arith_err ∧
          (next.val : Int) = (current.val : Int) - (length.val : Int) + future_sql.val))

/-- Exact bidirectional characterization of `permits_native_retirement_ready`: native retirement
readiness is permitted iff the session is terminal with no saved receipt, the last lifecycle
operation is `Destroy`, the sandbox record is terminally `Destroyed` with matching owner and
`current_operation`, and world terminal cleanup passes. -/
@[qedup.spec id := "permits_native_retirement_ready_iff", root := "sandproof_controller_service::controller::lifecycle_inbox::native_retirement::permits_native_retirement_ready"]
def PermitsNativeRetirementReadyIff : Prop :=
  ∀ (session_terminal has_saved_receipt : Bool) (last_operation : LifecycleOperation)
    (last_local_operation : Option OperationId) (local_owner : TenantId)
    (row : SandboxRecord) (world_cleanup_ok : Bool),
    permits_native_retirement_ready session_terminal has_saved_receipt last_operation
      last_local_operation local_owner row world_cleanup_ok = ok true ↔
      (session_terminal = true ∧
       has_saved_receipt = false ∧
       last_operation = LifecycleOperation.Destroy ∧
       row.terminal = true ∧
       row.phase = Phase.Destroyed ∧
       row.owner = local_owner ∧
       (∃ op, row.current_operation = some op ∧ some op.id = last_local_operation) ∧
       world_cleanup_ok = true)

/-- Exact bidirectional characterization of `native_retirement_receipt_valid`: a saved native
retirement receipt is valid iff the session is terminal with matching `local`, the last operation
is `Destroy` at `session_current_version`, `last_local_operation = some request.operation`, the
intent digest matches, sandbox/owner/epoch/operation fields align, all four quiescence statuses are
`Confirmed`, and `encoded_len ≤ 8192`. -/
@[qedup.spec id := "native_retirement_receipt_valid_iff", root := "sandproof_controller_service::controller::lifecycle_inbox::native_retirement::native_retirement_receipt_valid"]
def NativeRetirementReceiptValidIff : Prop :=
  ∀ (session_terminal : Bool) (session_local : Option InternalLocalBinding)
    (saved_local : InternalLocalBinding) (last_operation : LifecycleOperation)
    (last_accepted_version session_current_version : Std.U64)
    (last_local_operation : Option OperationId)
    (saved_request_binding expected_request_binding :
      sandproof_protocol.lifecycle.digest.ContentDigest)
    (request : RetireRequest) (encoded_len : Std.Usize),
    native_retirement_receipt_valid session_terminal session_local saved_local last_operation
      last_accepted_version session_current_version last_local_operation saved_request_binding
      expected_request_binding request encoded_len = ok true ↔
      (session_terminal = true ∧
       session_local = some saved_local ∧
       last_operation = LifecycleOperation.Destroy ∧
       last_accepted_version = session_current_version ∧
       last_local_operation = some request.operation ∧
       saved_request_binding = expected_request_binding ∧
       request.sandbox = saved_local.sandbox ∧
       request.owner = saved_local.owner ∧
       request.quiescence.sandbox = request.sandbox ∧
       request.quiescence.owner = request.owner ∧
       request.quiescence.epoch = request.epoch ∧
       request.quiescence.operation = request.operation ∧
       request.quiescence.worker_drained = QuiescenceStatus.Confirmed ∧
       request.quiescence.data_connections_drained = QuiescenceStatus.Confirmed ∧
       request.quiescence.host_resources_reclaimed = QuiescenceStatus.Confirmed ∧
       request.quiescence.external_pins_released = QuiescenceStatus.Confirmed ∧
       encoded_len.val ≤ 8192)

/-- Exact bidirectional characterization of `full_capture_reservation`: reserves
`2 * (state_bytes + memory_bytes + disk_bytes) + 589824` bytes iff all checked arithmetic
operations fit within `u64`, and `none` on overflow. -/
@[qedup.spec id := "full_capture_reservation_iff", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::full::full_capture_reservation"]
def FullCaptureReservationIff : Prop :=
  ∀ (full : FullCaptureWorkRequest),
    (∃ total : Std.U64,
      full_capture_reservation full = ok (some total) ∧
      total.val = 2 * (full.state_bytes.val + full.memory_bytes.val + full.disk_bytes.val) + 589824) ↔
      2 * (full.state_bytes.val + full.memory_bytes.val + full.disk_bytes.val) + 589824 < 2 ^ 64

/-- Exact bidirectional characterization of `unload_cleanup_matches_capture`: an unload
maintenance cleanup action binds to a capture record iff the command is `CleanupVm` or
`CleanupSlot`, the logical effect origin is `Maintenance sandbox`, and the sandbox record is
non-terminal `Paused` with `current_operation` matching `capture_operation`. -/
@[qedup.spec id := "unload_cleanup_matches_capture_iff", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::full::unload_cleanup_matches_capture"]
def UnloadCleanupMatchesCaptureIff : Prop :=
  ∀ (command : Command) (logical_origin : Option EffectOrigin) (sandbox : SandboxId)
    (row : Option SandboxRecord) (capture_operation : Option OperationId),
    unload_cleanup_matches_capture command logical_origin sandbox row capture_operation = ok true ↔
      (((∃ s e v, command = Command.CleanupVm s e v) ∨
        (∃ s e sl, command = Command.CleanupSlot s e sl)) ∧
       logical_origin = some (EffectOrigin.Maintenance sandbox) ∧
       ∃ r op, row = some r ∧
         r.terminal = false ∧
         r.phase = Phase.Paused ∧
         r.current_operation = some op ∧
         some op.id = capture_operation)

/-- Exhaustive classification of `native_post_continuation_readiness`: non-`Running` or terminal
sandboxes yield `NotRunning`; missing execution/continuation or non-`Running` historical result
yields `StartupIncomplete`; missing lifetime yields `CorruptMissingLifetime`; expired deadline
yields `Expired`; invalid/missing `started_at_ms` yields `OriginalEvidenceMissing`; and `Ready`
holds iff all running, continuation, result, and lifetime guards pass. -/
@[qedup.spec id := "native_post_continuation_readiness_classified", root := "sandproof_controller_service::controller::lifecycle_inbox::readiness::snapshot::native_post_continuation_readiness"]
def NativePostContinuationReadinessClassified : Prop :=
  ∀ (native_terminal : Bool) (native_phase : Phase)
    (completed_original continued_present : Bool)
    (historical_result : Option OperationResult) (native_generation : Std.U64)
    (lifetime : Option Lifetime) (now_ms : Std.I64),
    let not_running := native_terminal = true ∨ native_phase ≠ Phase.Running
    let startup_inc :=
      (completed_original = false ∧ continued_present = false) ∨
      historical_result ≠ some (OperationResult.Running native_generation)
    let missing_lt := lifetime = none
    let expired := ∃ lt, lifetime = some lt ∧ lt.deadline_ms.val ≤ now_ms.val
    let ev_missing :=
      ∃ lt, lifetime = some lt ∧
        (lt.started_at_ms = none ∨
         ∃ st, lt.started_at_ms = some st ∧
           (st.val > now_ms.val ∨ st.val > lt.startup_deadline_ms.val))
    (native_post_continuation_readiness native_terminal native_phase completed_original
      continued_present historical_result native_generation lifetime now_ms =
      ok NativePostReadiness.NotRunning ↔ not_running) ∧
    (native_post_continuation_readiness native_terminal native_phase completed_original
      continued_present historical_result native_generation lifetime now_ms =
      ok NativePostReadiness.StartupIncomplete ↔ (¬not_running ∧ startup_inc)) ∧
    (native_post_continuation_readiness native_terminal native_phase completed_original
      continued_present historical_result native_generation lifetime now_ms =
      ok NativePostReadiness.CorruptMissingLifetime ↔ (¬not_running ∧ ¬startup_inc ∧ missing_lt)) ∧
    (native_post_continuation_readiness native_terminal native_phase completed_original
      continued_present historical_result native_generation lifetime now_ms =
      ok NativePostReadiness.Expired ↔ (¬not_running ∧ ¬startup_inc ∧ ¬missing_lt ∧ expired)) ∧
    (native_post_continuation_readiness native_terminal native_phase completed_original
      continued_present historical_result native_generation lifetime now_ms =
      ok NativePostReadiness.OriginalEvidenceMissing ↔
        (¬not_running ∧ ¬startup_inc ∧ ¬missing_lt ∧ ¬expired ∧ ev_missing)) ∧
    (native_post_continuation_readiness native_terminal native_phase completed_original
      continued_present historical_result native_generation lifetime now_ms =
      ok NativePostReadiness.Ready ↔
        (¬not_running ∧ ¬startup_inc ∧ ¬missing_lt ∧ ¬expired ∧ ¬ev_missing))

/-- Exhaustive 3-way classification of `decide_lifecycle_local_access`: terminal sessions,
mismatched versions/incarnations, `Destroy`, unresolved `Unload`, unapplied `Renew`, mismatched
`Create`/`Resume` operations, and terminal/non-`Running`/wrong-owner sandbox records are strictly
rejected with `RejectConflict`; missing sandbox records after valid session/operation checks yield
`CorruptMissingRecord`; and `Allow` is granted iff all session, operation, and running-sandbox
guards pass. -/
@[qedup.spec id := "decide_lifecycle_local_access_classified", root := "sandproof_controller_service::controller::lifecycle_inbox::access::decide_lifecycle_local_access"]
def DecideLifecycleLocalAccessClassified : Prop :=
  ∀ (session_terminal : Bool) (session_current_version identity_accepted_version : Std.U64)
    (session_incarnation : Option sandproof_protocol.lifecycle.identity.IncarnationId)
    (identity_incarnation : sandproof_protocol.lifecycle.identity.IncarnationId)
    (operation : LifecycleOperation) (entry_local_operation : Option OperationId)
    (local_operation : OperationId) (applied_deadline : Option Std.I64)
    (unload_resolved : Bool) (record : Option SandboxRecord) (local_owner : TenantId),
    let session_ok :=
      session_terminal = false ∧
      session_current_version = identity_accepted_version ∧
      session_incarnation = some identity_incarnation
    let op_ok := match operation with
      | LifecycleOperation.Create _ _ => entry_local_operation = some local_operation
      | LifecycleOperation.Resume _ _ _ _ => entry_local_operation = some local_operation
      | LifecycleOperation.Renew _ _ _ => applied_deadline.isSome = true
      | LifecycleOperation.Unload _ _ => unload_resolved = true
      | LifecycleOperation.Destroy => False
    let allow_ok :=
      session_ok ∧ op_ok ∧
      ∃ r, record = some r ∧ r.owner = local_owner ∧ r.terminal = false ∧ r.phase = Phase.Running
    let corrupt_ok := session_ok ∧ op_ok ∧ record = none
    (decide_lifecycle_local_access session_terminal session_current_version
      identity_accepted_version session_incarnation identity_incarnation operation
      entry_local_operation local_operation applied_deadline unload_resolved record local_owner =
      ok LocalAccessDecision.Allow ↔ allow_ok) ∧
    (decide_lifecycle_local_access session_terminal session_current_version
      identity_accepted_version session_incarnation identity_incarnation operation
      entry_local_operation local_operation applied_deadline unload_resolved record local_owner =
      ok LocalAccessDecision.CorruptMissingRecord ↔ corrupt_ok) ∧
    (decide_lifecycle_local_access session_terminal session_current_version
      identity_accepted_version session_incarnation identity_incarnation operation
      entry_local_operation local_operation applied_deadline unload_resolved record local_owner =
      ok LocalAccessDecision.RejectConflict ↔ (¬allow_ok ∧ ¬corrupt_ok))

/-- Exhaustive 3-way classification of `decide_checkpoint_route`: a terminal session returns
`CleanedTerminalNone` iff `destroy_cleaned_ok = true`, and `UnresolvedAction` otherwise; an active
session returns `ForwardCurrent` iff `session_incarnation = some original_incarnation` and
`node_matches = true`, and `UnresolvedAction` otherwise. -/
@[qedup.spec id := "decide_checkpoint_route_classified", root := "sandproof_controller_service::controller::lifecycle_inbox::access::decide_checkpoint_route"]
def DecideCheckpointRouteClassified : Prop :=
  ∀ (session_terminal destroy_cleaned_ok : Bool)
    (session_incarnation : Option sandproof_protocol.lifecycle.identity.IncarnationId)
    (original_incarnation : sandproof_protocol.lifecycle.identity.IncarnationId)
    (node_matches : Bool),
    (decide_checkpoint_route session_terminal destroy_cleaned_ok session_incarnation
      original_incarnation node_matches = ok CheckpointRouteDecision.CleanedTerminalNone ↔
      (session_terminal = true ∧ destroy_cleaned_ok = true)) ∧
    (decide_checkpoint_route session_terminal destroy_cleaned_ok session_incarnation
      original_incarnation node_matches = ok CheckpointRouteDecision.ForwardCurrent ↔
      (session_terminal = false ∧ session_incarnation = some original_incarnation ∧
        node_matches = true)) ∧
    (decide_checkpoint_route session_terminal destroy_cleaned_ok session_incarnation
      original_incarnation node_matches = ok CheckpointRouteDecision.UnresolvedAction ↔
      ((session_terminal = true ∧ destroy_cleaned_ok = false) ∨
       (session_terminal = false ∧
         (session_incarnation ≠ some original_incarnation ∨ node_matches = false))))

/-- Exact characterization of `decide_lifecycle_capacity_slots`: separates physical execution
slots available for resuming retained sessions (`physical - pending_unmapped_exec`, saturating
at 0) from `create_slots` for new sessions (`min execution_slots unused_lanes`). Preserves the
cross-service invariant `create_slots ≤ execution_slots ≤ physical`, allowing a full-lane paused
host (`unused_lanes = 0`, `physical ≥ 1`, `pending_unmapped_exec = 0`) to advertise
`create_slots = 0` and `execution_slots = physical` while a physically full host (`physical = 0`)
advertises zero for both. -/
@[qedup.spec id := "decide_lifecycle_capacity_slots_exact", root := "sandproof_controller_service::controller::lifecycle_inbox::audit::decide_lifecycle_capacity_slots"]
def DecideLifecycleCapacitySlotsExact : Prop :=
  ∀ (physical unused_lanes pending_unmapped_exec : Std.U64),
    ∃ out : LifecycleCapacitySlots,
      decide_lifecycle_capacity_slots physical unused_lanes pending_unmapped_exec = ok out ∧
      out.execution_slots.val = physical.val - pending_unmapped_exec.val ∧
      out.create_slots.val = min (physical.val - pending_unmapped_exec.val) unused_lanes.val ∧
      out.create_slots.val ≤ out.execution_slots.val ∧
      out.execution_slots.val ≤ physical.val

/-- Exact bidirectional characterization of `unload_completed_locally`: a recorded `Unload` is
skipped by `lifecycle_pending_unloads` iff the local sandbox is non-terminal `Paused` with no
active VM or network slot, holds a durable snapshot, has all VMs and network slots reclaimed,
has reached `WorkflowStep::Complete`, and has no non-`Free` host slot. -/
@[qedup.spec id := "unload_completed_locally_iff", root := "sandproof_controller_service::controller::lifecycle_inbox::pending::unload_completed_locally"]
def UnloadCompletedLocallyIff : Prop :=
  ∀ (terminal : Bool) (phase : Phase)
    (has_current_vm has_net_slot has_durable_snapshot
     all_vms_reclaimed all_slots_reclaimed workflow_complete
     has_non_free_host_slot : Bool),
    unload_completed_locally terminal phase has_current_vm has_net_slot
      has_durable_snapshot all_vms_reclaimed all_slots_reclaimed
      workflow_complete has_non_free_host_slot = ok true ↔
      (terminal = false ∧
       phase = Phase.Paused ∧
       has_current_vm = false ∧
       has_net_slot = false ∧
       has_durable_snapshot = true ∧
       all_vms_reclaimed = true ∧
       all_slots_reclaimed = true ∧
       workflow_complete = true ∧
       has_non_free_host_slot = false)

/-- Exact bidirectional characterization of `available_resource`: bounds a reported resource
component by its remaining global limit (`limit - used`, saturating at `0`) and the
host-observed availability `avail`, yielding `min (limit.val - used.val) avail.val`. -/
@[qedup.spec id := "available_resource_exact", root := "sandproof_controller_service::application::coordinator::internal_health::available_resource"]
def AvailableResourceExact : Prop :=
  ∀ (limit used avail : Std.U64),
    (∃ r : Std.U64,
      available_resource limit used avail = ok r ∧
      r.val = min (limit.val - used.val) avail.val) ∧
    (∀ (r : Std.U64),
      available_resource limit used avail = ok r ↔
        r.val = min (limit.val - used.val) avail.val)

end Proofs.Units.ControllerService.LifecycleInbox
