import Qedup
import Aeneas
import Extracted.SandboxControllerCore.Types
import Extracted.SandboxControllerCore.Funs

namespace Proofs.Units.ControllerCore.WorkflowEffects

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.ids
open Extracted.SandboxControllerCore.model
open Extracted.SandboxControllerCore.capture
open Extracted.SandboxControllerCore.effect
open Extracted.SandboxControllerCore.scheduler
open Extracted.SandboxControllerCore.terminal
open Extracted.SandboxControllerCore.worker
open Extracted.SandboxControllerCore.workflow

/-- 1. Exact characterization of `command_result_present` across all 12 `Command` variants,
including the H4 `ActivateVm` guard (rejects missing VM and `VmStatus.Prepared`, and rejects
`VmStatus.Frozen` when `continuation_activation` holds). -/
@[qedup.spec id := "command_result_present_iff", root := "sandbox_controller_core::effect::command_result_present"]
def CommandResultPresentIff : Prop :=
  ∀ (world : World) (command : Command),
    command_result_present world command = ok true ↔
      match command with
      | Command.InstallFence sandbox epoch term =>
        ∃ fence : WorkerFence,
          store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
            ok (some fence) ∧
          epoch ≤ fence.epoch ∧
          (term = false ∨ fence.terminal = true)
      | Command.PrepareVm sandbox _ generation vm slot _ =>
        ∃ (vmRec : Vm) (slotRec : NetSlot),
          store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vm = ok (some vmRec) ∧
          store.Store.get NetSlotId.Insts.CoreCmpPartialEqNetSlotId world.net_slots slot =
            ok (some slotRec) ∧
          vmRec.sandbox = sandbox ∧
          vmRec.generation = generation ∧
          vmRec.status ≠ VmStatus.Reclaimed ∧
          slotRec.sandbox = sandbox ∧
          slotRec.generation = generation ∧
          slotRec.vm = vm ∧
          slotRec.reclaimed = false
      | Command.ConfigureNetwork sandbox _ generation vm slot policy =>
        ∃ rec : NetSlot,
          store.Store.get NetSlotId.Insts.CoreCmpPartialEqNetSlotId world.net_slots slot =
            ok (some rec) ∧
          rec.sandbox = sandbox ∧
          rec.generation = generation ∧
          rec.vm = vm ∧
          rec.policy = policy ∧
          rec.configured = true
      | Command.ActivateVm sandbox _ generation vm =>
        ∃ (cont : Bool) (rec : Vm),
          continuation_activation world command = ok cont ∧
          store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vm = ok (some rec) ∧
          rec.sandbox = sandbox ∧
          rec.generation = generation ∧
          rec.status ≠ VmStatus.Prepared ∧
          (cont = true → rec.status ≠ VmStatus.Frozen)
      | Command.FreezeVm sandbox _ generation vm =>
        ∃ rec : Vm,
          store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vm = ok (some rec) ∧
          rec.sandbox = sandbox ∧
          rec.generation = generation ∧
          (rec.status = VmStatus.Frozen ∨
           rec.status = VmStatus.Stopped ∨
           rec.status = VmStatus.Reclaimed)
      | Command.ApplyFilePolicy sandbox _ generation workspace policy =>
        ∃ rec : AppliedFilePolicy,
          store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId
            world.applied_file_policies sandbox = ok (some rec) ∧
          rec.sandbox = sandbox ∧
          generation ≤ rec.generation ∧
          rec.workspace = workspace ∧
          rec.policy = policy
      | Command.SealSnapshot sandbox _ generation _ workspace snapshot manifest =>
        ∃ rec : Snapshot,
          store.Store.get SnapshotId.Insts.CoreCmpPartialEqSnapshotId world.snapshots snapshot =
            ok (some rec) ∧
          rec.sandbox = sandbox ∧
          rec.source_generation = generation ∧
          rec.workspace = workspace ∧
          rec.manifest = manifest
      | Command.CommitSnapshot sandbox _ generation snapshot manifest =>
        ∃ rec : Snapshot,
          store.Store.get SnapshotId.Insts.CoreCmpPartialEqSnapshotId world.snapshots snapshot =
            ok (some rec) ∧
          rec.sandbox = sandbox ∧
          rec.source_generation = generation ∧
          rec.manifest = manifest ∧
          rec.stage = SnapshotStage.Durable ∧
          rec.immutable = true
      | Command.StopVm sandbox _ generation vm =>
        ∃ rec : Vm,
          store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vm = ok (some rec) ∧
          rec.sandbox = sandbox ∧
          rec.generation = generation ∧
          (rec.status = VmStatus.Stopped ∨ rec.status = VmStatus.Reclaimed)
      | Command.AbortPrepare sandbox _ generation vm slot =>
        ∃ (vmRec : Vm) (slotRec : NetSlot),
          store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vm = ok (some vmRec) ∧
          store.Store.get NetSlotId.Insts.CoreCmpPartialEqNetSlotId world.net_slots slot =
            ok (some slotRec) ∧
          vmRec.sandbox = sandbox ∧
          vmRec.generation = generation ∧
          vmRec.status = VmStatus.Reclaimed ∧
          slotRec.sandbox = sandbox ∧
          slotRec.generation = generation ∧
          slotRec.vm = vm ∧
          slotRec.reclaimed = true ∧
          slotRec.active = false
      | Command.CleanupVm sandbox generation vm =>
        ∃ rec : Vm,
          store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vm = ok (some rec) ∧
          rec.sandbox = sandbox ∧
          rec.generation = generation ∧
          rec.status = VmStatus.Reclaimed
      | Command.CleanupSlot sandbox generation slot =>
        ∃ rec : NetSlot,
          store.Store.get NetSlotId.Insts.CoreCmpPartialEqNetSlotId world.net_slots slot =
            ok (some rec) ∧
          rec.sandbox = sandbox ∧
          rec.generation = generation ∧
          rec.reclaimed = true

/-- 2. Exact characterization of `effect_outcome_valid`: `Succeeded` requires
`command_result_present = ok true` and `Failed` requires `command_result_present = ok false`. -/
@[qedup.spec id := "effect_outcome_valid_iff", root := "sandbox_controller_core::effect::effect_outcome_valid"]
def EffectOutcomeValidIff : Prop :=
  ∀ (world : World) (command : Command) (outcome : EffectOutcome),
    effect_outcome_valid world command outcome = ok true ↔
      match outcome with
      | EffectOutcome.Succeeded _ => command_result_present world command = ok true
      | EffectOutcome.Failed _ => command_result_present world command = ok false

/-- 3. Exact classification of `is_startup_command` over all 12 `Command` variants. -/
@[qedup.spec id := "is_startup_command_iff", root := "sandbox_controller_core::effect::is_startup_command"]
def IsStartupCommandIff : Prop :=
  ∀ (command : Command),
    is_startup_command command = ok true ↔
      (∃ sb ep, command = Command.InstallFence sb ep false) ∨
      (∃ sb ep gen vm sl src, command = Command.PrepareVm sb ep gen vm sl src) ∨
      (∃ sb ep gen vm sl pol, command = Command.ConfigureNetwork sb ep gen vm sl pol) ∨
      (∃ sb ep gen vm, command = Command.ActivateVm sb ep gen vm) ∨
      (∃ sb ep gen ws pol, command = Command.ApplyFilePolicy sb ep gen ws pol)

/-- 4. Exact characterization of `startup_dispatch_revoked`: true iff `command` is a startup
command and its sandbox record exists with `terminal = true`. -/
@[qedup.spec id := "startup_dispatch_revoked_iff", root := "sandbox_controller_core::effect::startup_dispatch_revoked"]
def StartupDispatchRevokedIff : Prop :=
  ∀ (world : World) (command : Command),
    startup_dispatch_revoked world command = ok true ↔
      (is_startup_command command = ok true ∧
       ∃ (sb : SandboxId) (record : SandboxRecord),
         Command.sandbox command = ok sb ∧
         store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sb =
           ok (some record) ∧
         record.terminal = true)

/-- 5. Exhaustive specification of `handle_effect_dispatch`: fail-closed on retired non-`StopVm`,
`controller_up = false`, missing effect, non-dispatchable status, revoked startup dispatch, and
disallowed capture dispatch; exact `↔` for acceptance and `EffectStatus.Dispatched` update. -/
@[qedup.spec id := "handle_effect_dispatch_contract", root := "sandbox_controller_core::effect::handle_effect_dispatch"]
def HandleEffectDispatchContract : Prop :=
  (∀ (world : World) (id : EffectId),
    (∀ sb ep gen vm, id.logical.command ≠ Command.StopVm sb ep gen vm) →
    maintenance.released_execution.discharged world id = ok true →
    handle_effect_dispatch world id = ok (core.result.Result.Err EffectReject.EffectRetired)) ∧
  (∀ (world : World) (id : EffectId),
    ((∃ sb ep gen vm, id.logical.command = Command.StopVm sb ep gen vm) ∨
     maintenance.released_execution.discharged world id = ok false) →
    world.controller_up = false →
    handle_effect_dispatch world id = ok (core.result.Result.Err EffectReject.ControllerDown)) ∧
  (∀ (world : World) (id : EffectId),
    ((∃ sb ep gen vm, id.logical.command = Command.StopVm sb ep gen vm) ∨
     maintenance.released_execution.discharged world id = ok false) →
    world.controller_up = true →
    store.Store.get EffectId.Insts.CoreCmpPartialEqEffectId world.effects id = ok none →
    handle_effect_dispatch world id = ok (core.result.Result.Err EffectReject.EffectNotFound)) ∧
  (∀ (world : World) (id : EffectId) (st : EffectStatus),
    ((∃ sb ep gen vm, id.logical.command = Command.StopVm sb ep gen vm) ∨
     maintenance.released_execution.discharged world id = ok false) →
    world.controller_up = true →
    store.Store.get EffectId.Insts.CoreCmpPartialEqEffectId world.effects id = ok (some st) →
    ((st ≠ EffectStatus.Committed ∧ st ≠ EffectStatus.OutcomeUnknown) ∨
     startup_dispatch_revoked world id.logical.command = ok true ∨
     capture.continuation.capture_dispatch_allowed world id = ok false) →
    handle_effect_dispatch world id = ok (core.result.Result.Err EffectReject.NotDispatchable)) ∧
  (∀ (world : World) (id : EffectId) (dec : EffectDecision),
    handle_effect_dispatch world id = ok (core.result.Result.Ok dec) ↔
      (((∃ sb ep gen vm, id.logical.command = Command.StopVm sb ep gen vm) ∨
        maintenance.released_execution.discharged world id = ok false) ∧
       world.controller_up = true ∧
       (∃ st,
         store.Store.get EffectId.Insts.CoreCmpPartialEqEffectId world.effects id = ok (some st) ∧
         (st = EffectStatus.Committed ∨ st = EffectStatus.OutcomeUnknown)) ∧
       startup_dispatch_revoked world id.logical.command = ok false ∧
       capture.continuation.capture_dispatch_allowed world id = ok true ∧
       dec.event = Event.DispatchEffect id ∧
       dispatch_effect world id = ok dec.next ∧
       store.Store.get EffectId.Insts.CoreCmpPartialEqEffectId dec.next.effects id =
         ok (some EffectStatus.Dispatched)))

/-- 6. Exhaustive specification of `handle_effect_timeout`: rejects discharged, missing, or
non-`Dispatched`/`OutcomeUnknown` effects; marks `Dispatched` as `OutcomeUnknown` and idempotently
preserves `OutcomeUnknown`. -/
@[qedup.spec id := "handle_effect_timeout_contract", root := "sandbox_controller_core::effect::handle_effect_timeout"]
def HandleEffectTimeoutContract : Prop :=
  (∀ (world : World) (id : EffectId),
    maintenance.released_execution.discharged world id = ok true →
    handle_effect_timeout world id = ok (core.result.Result.Err EffectReject.EffectRetired)) ∧
  (∀ (world : World) (id : EffectId),
    maintenance.released_execution.discharged world id = ok false →
    store.Store.get EffectId.Insts.CoreCmpPartialEqEffectId world.effects id = ok none →
    handle_effect_timeout world id = ok (core.result.Result.Err EffectReject.EffectNotFound)) ∧
  (∀ (world : World) (id : EffectId) (st : EffectStatus),
    maintenance.released_execution.discharged world id = ok false →
    store.Store.get EffectId.Insts.CoreCmpPartialEqEffectId world.effects id = ok (some st) →
    st ≠ EffectStatus.Dispatched →
    st ≠ EffectStatus.OutcomeUnknown →
    handle_effect_timeout world id = ok (core.result.Result.Err EffectReject.NotDispatched)) ∧
  (∀ (world : World) (id : EffectId) (dec : EffectDecision),
    handle_effect_timeout world id = ok (core.result.Result.Ok dec) ↔
      (maintenance.released_execution.discharged world id = ok false ∧
       ∃ st,
         store.Store.get EffectId.Insts.CoreCmpPartialEqEffectId world.effects id = ok (some st) ∧
         ((st = EffectStatus.Dispatched ∧
           dec.event = Event.EffectTimeout id ∧
           mark_effect_outcome_unknown world id = ok dec.next ∧
           store.Store.get EffectId.Insts.CoreCmpPartialEqEffectId dec.next.effects id =
             ok (some EffectStatus.OutcomeUnknown)) ∨
          (st = EffectStatus.OutcomeUnknown ∧
           dec.event = Event.EffectTimeout id ∧
           dec.next = world))))

/-- 7. Exact characterization of `stoppable_vm_status` over all `VmStatus` variants. -/
@[qedup.spec id := "stoppable_vm_status_iff", root := "sandbox_controller_core::scheduler::stoppable_vm_status"]
def StoppableVmStatusIff : Prop :=
  ∀ (status : VmStatus),
    scheduler.stoppable_vm_status status = ok true ↔
      (status = VmStatus.Prepared ∨
       status = VmStatus.Executing ∨
       status = VmStatus.Frozen)

/-- 8. C6 exhaustive contract for `handle_schedule_abort_prepare`: rejects `controller_up = false`,
missing sandbox, non-`Revoking` or non-terminal, non-`Create`/`Resume` or non-`Compensating`,
missing/mismatched plan, materialized VM/slot, unresolved `Resume` `PrepareVm`, and uninstalled
terminal fence; accepts BOTH `Create` and `Resume` when `PrepareVm` is unmaterialized and
resolved, preserving `world.sandboxes` and emitting `ScheduleAbortPrepare`. -/
@[qedup.spec id := "handle_schedule_abort_prepare_contract", root := "sandbox_controller_core::scheduler::handle_schedule_abort_prepare"]
def HandleScheduleAbortPrepareContract : Prop :=
  (∀ (world : World) (sb : SandboxId) (gen : Std.U64) (vm : VmId) (slot : NetSlotId),
    world.controller_up = false →
    handle_schedule_abort_prepare world sb gen vm slot =
      ok (core.result.Result.Err SchedulerReject.ControllerDown)) ∧
  (∀ (world : World) (sb : SandboxId) (gen : Std.U64) (vm : VmId) (slot : NetSlotId),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sb = ok none →
    handle_schedule_abort_prepare world sb gen vm slot =
      ok (core.result.Result.Err SchedulerReject.SandboxNotFound)) ∧
  (∀ (world : World) (sb : SandboxId) (gen : Std.U64) (vm : VmId) (slot : NetSlotId)
    (rec : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sb = ok (some rec) →
    (rec.phase ≠ Phase.Revoking ∨ rec.terminal = false) →
    handle_schedule_abort_prepare world sb gen vm slot =
      ok (core.result.Result.Err SchedulerReject.WrongPhase)) ∧
  (∀ (world : World) (sb : SandboxId) (gen : Std.U64) (vm : VmId) (slot : NetSlotId)
    (rec : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sb = ok (some rec) →
    rec.phase = Phase.Revoking →
    rec.terminal = true →
    rec.current_operation = none →
    handle_schedule_abort_prepare world sb gen vm slot =
      ok (core.result.Result.Err SchedulerReject.OperationUnavailable)) ∧
  (∀ (world : World) (sb : SandboxId) (gen : Std.U64) (vm : VmId) (slot : NetSlotId)
    (rec : SandboxRecord) (op : Operation),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sb = ok (some rec) →
    rec.phase = Phase.Revoking →
    rec.terminal = true →
    rec.current_operation = some op →
    ((op.kind ≠ OperationKind.Create ∧ op.kind ≠ OperationKind.Resume) ∨
     (∀ f, op.status ≠ OperationStatus.Compensating f)) →
    handle_schedule_abort_prepare world sb gen vm slot =
      ok (core.result.Result.Err SchedulerReject.WrongPhase)) ∧
  (∀ (world : World) (sb : SandboxId) (gen : Std.U64) (vm : VmId) (slot : NetSlotId)
    (dec : request.Decision),
    handle_schedule_abort_prepare world sb gen vm slot = ok (core.result.Result.Ok dec) ↔
      (world.controller_up = true ∧
       ∃ (rec : SandboxRecord) (op : Operation) (plan : OperationPlan),
         store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sb =
           ok (some rec) ∧
         rec.phase = Phase.Revoking ∧
         rec.terminal = true ∧
         rec.current_operation = some op ∧
         (op.kind = OperationKind.Create ∨ op.kind = OperationKind.Resume) ∧
         (∃ f, op.status = OperationStatus.Compensating f) ∧
         store.Store.get OperationKey.Insts.CoreCmpPartialEqOperationKey world.operation_plans
           { sandbox := sb, operation := op.id } = ok (some plan) ∧
         plan.key = { sandbox := sb, operation := op.id } ∧
         plan.epoch = rec.epoch ∧
         plan.generation = gen ∧
         rec.generation = gen ∧
         plan.sealed = true ∧
         plan.vm = some vm ∧
         plan.slot = some slot ∧
         vm ∈ plan.stop_vms.val ∧
         slot ∈ plan.close_slots.val ∧
         store.Store.contains_key VmId.Insts.CoreCmpPartialEqVmId world.vms vm = ok false ∧
         store.Store.contains_key NetSlotId.Insts.CoreCmpPartialEqNetSlotId world.net_slots slot =
           ok false ∧
         (op.kind = OperationKind.Resume →
           resume_prepare_unresolved world sb plan = ok false) ∧
         store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sb =
           ok (some { epoch := rec.epoch, terminal := true }) ∧
         effect_succeeded_check world (Command.InstallFence sb rec.epoch true) = ok true ∧
         dec.event = Event.ScheduleAbortPrepare sb gen vm slot ∧
         (∃ w1,
           model.World.Insts.CoreCloneClone.clone world = ok w1 ∧
           transition.enqueue w1 (Command.AbortPrepare sb rec.epoch gen vm slot) = ok dec.next) ∧
         dec.next.sandboxes = world.sandboxes))

/-- 9. C6/C7 exact characterization of `prepare_abort_dispatch_allowed`: rejects all non-abort
commands via `abort_dispatch_command_allowed` and `StopVm`, requires
`only_uncertain_prepare_for_abort`, and accepts only the exact current terminal fence or planned
`AbortPrepare`. -/
@[qedup.spec id := "prepare_abort_dispatch_allowed_iff", root := "sandbox_controller_core::scheduler::prepare_abort_dispatch_allowed"]
def PrepareAbortDispatchAllowedIff : Prop :=
  ∀ (world : World) (command : Command),
    prepare_abort_dispatch_allowed world command = ok true ↔
      (abort_dispatch_command_allowed command = ok true ∧
       ∃ (sb : SandboxId) (record : SandboxRecord),
         Command.sandbox command = ok sb ∧
         only_uncertain_prepare_for_abort world sb = ok true ∧
         store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sb =
           ok (some record) ∧
         ((∃ ep, command = Command.InstallFence sb ep true ∧ ep = record.epoch) ∨
          (∃ ep gen vm sl op plan,
            command = Command.AbortPrepare sb ep gen vm sl ∧
            record.current_operation = some op ∧
            store.Store.get OperationKey.Insts.CoreCmpPartialEqOperationKey world.operation_plans
              { sandbox := sb, operation := op.id } = ok (some plan) ∧
            ep = plan.epoch ∧
            gen = plan.generation ∧
            plan.vm = some vm ∧
            plan.slot = some sl)))

/-- 10. C7 exact characterization of `startup_effect_in_current_abort_direct`: accepts BOTH
`Create` and `Resume` original operations with matching sandbox/epoch/plan/command/unresolved
status, and rejects `Pause`, `Kill`, wrong phase, non-terminal, or mismatched epoch. -/
@[qedup.spec id := "startup_effect_in_current_abort_iff", root := "sandbox_controller_core::terminal::startup_effect_in_current_abort_direct"]
def StartupEffectInCurrentAbortIff : Prop :=
  ∀ (world : World) (effectId : EffectId),
    startup_effect_in_current_abort_direct world effectId = ok true ↔
      ∃ (sandbox : SandboxId) (epoch generation : Std.U64)
        (record : SandboxRecord) (op : Operation)
        (logical : LogicalEffectRecord) (origKey : OperationKey)
        (original : OperationLedgerRecord) (plan : OperationPlan)
        (status : Option EffectStatus),
        startup_command_scope world effectId.logical.command =
          ok (some (sandbox, epoch, generation)) ∧
        store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
          ok (some record) ∧
        record.current_operation = some op ∧
        store.Store.get LogicalEffectId.Insts.CoreCmpPartialEqLogicalEffectId
          world.logical_effects effectId.logical = ok (some logical) ∧
        logical.origin = EffectOrigin.Operation origKey ∧
        store.Store.get OperationKey.Insts.CoreCmpPartialEqOperationKey
          world.operations origKey = ok (some original) ∧
        store.Store.get OperationKey.Insts.CoreCmpPartialEqOperationKey
          world.operation_plans origKey = ok (some plan) ∧
        (original.operation.kind = OperationKind.Resume →
          is_prepare_command effectId.logical.command = ok true →
          resumed_prepare_origin world original plan effectId.logical.command record = ok true) ∧
        ((op.id = origKey.operation ∧
          (op.kind = OperationKind.Create ∨ op.kind = OperationKind.Resume) ∧
          (∃ f, op.status = OperationStatus.Compensating f) ∧
          record.epoch = epoch) ∨
         (op.id ≠ origKey.operation ∧
          op.kind = OperationKind.Kill ∧
          epoch < record.epoch)) ∧
        (is_non_terminal_fence_command effectId.logical.command = ok true ∨
          plan.sealed = true) ∧
        record.terminal = true ∧
        record.phase = Phase.Revoking ∧
        (original.operation.kind = OperationKind.Create ∨
          original.operation.kind = OperationKind.Resume) ∧
        origKey.sandbox = sandbox ∧
        plan.key = origKey ∧
        record.generation = generation ∧
        plan.generation = generation ∧
        plan.epoch = epoch ∧
        startup_command_matches world effectId.logical.command plan record = ok true ∧
        logical.current_attempt = effectId.attempt ∧
        logical.result = none ∧
        store.Store.get EffectId.Insts.CoreCmpPartialEqEffectId world.effects effectId =
          ok status ∧
        (status = some EffectStatus.Dispatched ∨ status = some EffectStatus.OutcomeUnknown)

/-- 11. C7 exact characterization of `activation_in_current_abort_direct`: accepts BOTH
`Create` and `Resume` (with succeeded `PrepareVm`) activations in current compensation or
superseding `Kill`, and rejects `Pause`/`Kill` origins, wrong phase, or mismatched epoch. -/
@[qedup.spec id := "activation_in_current_abort_iff", root := "sandbox_controller_core::terminal::activation_in_current_abort_direct"]
def ActivationInCurrentAbortIff : Prop :=
  ∀ (world : World) (effectId : EffectId),
    activation_in_current_abort_direct world effectId = ok true ↔
      ∃ (sandbox : SandboxId) (epoch generation : Std.U64) (vm : VmId)
        (record : SandboxRecord) (op : Operation)
        (logical : LogicalEffectRecord) (origKey : OperationKey)
        (plan currentPlan : OperationPlan) (original : OperationLedgerRecord)
        (slot : NetSlotId) (resume : Bool),
        effectId.logical.command = Command.ActivateVm sandbox epoch generation vm ∧
        store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
          ok (some record) ∧
        record.current_operation = some op ∧
        store.Store.get LogicalEffectId.Insts.CoreCmpPartialEqLogicalEffectId
          world.logical_effects effectId.logical = ok (some logical) ∧
        logical.origin = EffectOrigin.Operation origKey ∧
        store.Store.get OperationKey.Insts.CoreCmpPartialEqOperationKey
          world.operation_plans origKey = ok (some plan) ∧
        store.Store.get OperationKey.Insts.CoreCmpPartialEqOperationKey
          world.operation_plans { sandbox := sandbox, operation := op.id } =
          ok (some currentPlan) ∧
        store.Store.get OperationKey.Insts.CoreCmpPartialEqOperationKey
          world.operations origKey = ok (some original) ∧
        resume_activation_origin world original plan effectId = ok resume ∧
        (original.operation.kind = OperationKind.Create ∨ resume = true) ∧
        ((origKey = { sandbox := sandbox, operation := op.id } ∧
          (op.kind = OperationKind.Create ∨ op.kind = OperationKind.Resume) ∧
          (∃ f, op.status = OperationStatus.Compensating f) ∧
          record.epoch = epoch) ∨
         (origKey ≠ { sandbox := sandbox, operation := op.id } ∧
          op.kind = OperationKind.Kill ∧
          epoch < record.epoch)) ∧
        (resume = true →
          currentPlan.key = { sandbox := sandbox, operation := op.id } ∧
          currentPlan.sealed = true ∧
          currentPlan.epoch = record.epoch ∧
          currentPlan.generation = generation) ∧
        plan.slot = some slot ∧
        record.phase = Phase.Revoking ∧
        record.terminal = true ∧
        op.epoch = record.epoch ∧
        record.generation = generation ∧
        record.current_vm = some vm ∧
        record.net_slot = some slot ∧
        plan.key = origKey ∧
        plan.sealed = true ∧
        plan.epoch = epoch ∧
        plan.generation = generation ∧
        plan.vm = some vm ∧
        vm ∈ plan.stop_vms.val ∧
        slot ∈ plan.close_slots.val ∧
        vm ∈ currentPlan.stop_vms.val ∧
        slot ∈ currentPlan.close_slots.val ∧
        logical.current_attempt = effectId.attempt ∧
        logical.result = none ∧
        activation_resources_match world record sandbox generation vm slot = ok true

/-- 12. Exact characterization of `activation_stop`: maps `ActivateVm` to exact matching
`StopVm` and rejects all non-`ActivateVm` commands with `none`. -/
@[qedup.spec id := "activation_stop_iff", root := "sandbox_controller_core::terminal::activation_stop"]
def ActivationStopIff : Prop :=
  (∀ (effectId : EffectId) (cmd : Command),
    activation_stop effectId = ok (some cmd) ↔
      ∃ sb ep gen vm,
        effectId.logical.command = Command.ActivateVm sb ep gen vm ∧
        cmd = Command.StopVm sb ep gen vm) ∧
  (∀ (effectId : EffectId),
    activation_stop effectId = ok none ↔
      ∀ sb ep gen vm, effectId.logical.command ≠ Command.ActivateVm sb ep gen vm)

/-- 13. Exact characterization of `activation_stop_covered`: maps `ActivateVm` to exact
covering `StopVm` at `coverage.epoch` iff `coverage.operation.sandbox = sb` and `ep ≤ coverage.epoch`. -/
@[qedup.spec id := "activation_stop_covered_iff", root := "sandbox_controller_core::terminal::activation_stop_covered"]
def ActivationStopCoveredIff : Prop :=
  (∀ (effectId : EffectId) (cov : StopCoverage) (cmd : Command),
    activation_stop_covered effectId cov = ok (some cmd) ↔
      ∃ sb ep gen vm,
        effectId.logical.command = Command.ActivateVm sb ep gen vm ∧
        cov.operation.sandbox = sb ∧
        ep ≤ cov.epoch ∧
        cmd = Command.StopVm sb cov.epoch gen vm) ∧
  (∀ (effectId : EffectId) (cov : StopCoverage),
    activation_stop_covered effectId cov = ok none ↔
      ¬ ∃ sb ep gen vm,
        effectId.logical.command = Command.ActivateVm sb ep gen vm ∧
        cov.operation.sandbox = sb ∧
        ep ≤ cov.epoch)

/-- 14. Exact characterization of `fence_can_advance`: monotonic epoch and terminal fence
barrier (`fence.terminal = true → terminal = true`). -/
@[qedup.spec id := "fence_can_advance_iff", root := "sandbox_controller_core::worker::fence_can_advance"]
def FenceCanAdvanceIff : Prop :=
  ∀ (old : Option WorkerFence) (epoch : Std.U64) (terminal : Bool),
    fence_can_advance old epoch terminal = ok true ↔
      match old with
      | none => True
      | some fence => fence.epoch ≤ epoch ∧ (fence.terminal = false ∨ terminal = true)

/-- 15. Exact characterization of `revocation_phase` over all `Phase` variants. -/
@[qedup.spec id := "revocation_phase_iff", root := "sandbox_controller_core::worker::revocation_phase"]
def RevocationPhaseIff : Prop :=
  ∀ (phase : Phase),
    revocation_phase phase = ok true ↔
      (phase = Phase.Pausing ∨ phase = Phase.Revoking)

/-- 16. Exact characterization of `operation_is_compensating` over all `OperationStatus`
variants. -/
@[qedup.spec id := "operation_is_compensating_iff", root := "sandbox_controller_core::worker::operation_is_compensating"]
def OperationIsCompensatingIff : Prop :=
  ∀ (status : OperationStatus),
    operation_is_compensating status = ok true ↔
      ∃ f, status = OperationStatus.Compensating f

/-- 17. Exact characterization of `vm_reclaimed`. -/
@[qedup.spec id := "vm_reclaimed_iff", root := "sandbox_controller_core::workflow::vm_reclaimed"]
def VmReclaimedIff : Prop :=
  ∀ (world : World) (vm : VmId),
    vm_reclaimed world vm = ok true ↔
      ∃ rec : Vm,
        store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vm = ok (some rec) ∧
        rec.status = VmStatus.Reclaimed

/-- 18. Exact characterization of `slot_reclaimed`. -/
@[qedup.spec id := "slot_reclaimed_iff", root := "sandbox_controller_core::workflow::slot_reclaimed"]
def SlotReclaimedIff : Prop :=
  ∀ (world : World) (slot : NetSlotId),
    slot_reclaimed world slot = ok true ↔
      ∃ rec : NetSlot,
        store.Store.get NetSlotId.Insts.CoreCmpPartialEqNetSlotId world.net_slots slot =
          ok (some rec) ∧
        rec.reclaimed = true

/-- 19. Exact characterization of `vm_needs_stop`. -/
@[qedup.spec id := "vm_needs_stop_iff", root := "sandbox_controller_core::workflow::vm_needs_stop"]
def VmNeedsStopIff : Prop :=
  ∀ (world : World) (vm : VmId),
    vm_needs_stop world vm = ok true ↔
      ∃ rec : Vm,
        store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vm = ok (some rec) ∧
        rec.status ≠ VmStatus.Stopped ∧
        rec.status ≠ VmStatus.Reclaimed

/-- 20. H6 exhaustive contract for `pause_step`: when capture does not accept registration or
`may_stop_original = true`, `pause_step` never schedules `ReservePauseSnapshot`, `SealSnapshot`,
or `CommitSnapshot`; and exact `WorkflowStep` characterization across all capture/snapshot/VM
states. -/
@[qedup.spec id := "pause_step_h6_contract", root := "sandbox_controller_core::workflow::pause_step"]
def PauseStepH6Contract : Prop :=
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord) (plan : OperationPlan),
    (match plan.capture with
     | none => True
     | some h =>
       CaptureHandoff.accepts_registration h = ok false ∧
       CaptureHandoff.may_stop_original h = ok false) →
    pause_step world sandbox record plan = ok WorkflowStep.Blocked) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord) (plan : OperationPlan)
    (handoff : CaptureHandoff),
    plan.capture = some handoff →
    CaptureHandoff.may_stop_original handoff = ok true →
    (∀ key,
      pause_step world sandbox record plan ≠
        ok (WorkflowStep.Apply (controller.ControllerInput.Scheduler
          (SchedulerInput.ReservePauseSnapshot key)))) ∧
    (∀ sb snap man,
      pause_step world sandbox record plan ≠
        ok (WorkflowStep.Apply (controller.ControllerInput.Scheduler
          (SchedulerInput.SealSnapshot sb snap man)))) ∧
    (∀ sb snap,
      pause_step world sandbox record plan ≠
        ok (WorkflowStep.Apply (controller.ControllerInput.Scheduler
          (SchedulerInput.CommitSnapshot sb snap)))) ∧
    ((∃ source vm,
        plan.target_snapshot = some source ∧
        plan.vm = some vm ∧
        effect_succeeded_check world
          (Command.StopVm sandbox plan.epoch plan.generation vm) = ok true ∧
        pause_step world sandbox record plan =
          ok (WorkflowStep.Apply (controller.ControllerInput.Publication
            (publication.PublicationInput.Paused sandbox source)))) ∨
     ((plan.target_snapshot = none ∨
       plan.vm = none ∨
       ∃ vm, plan.vm = some vm ∧
         effect_succeeded_check world
           (Command.StopVm sandbox plan.epoch plan.generation vm) = ok false) ∧
      pause_step world sandbox record plan = ok WorkflowStep.Blocked))) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord) (plan : OperationPlan)
    (handoff : CaptureHandoff),
    plan.capture = some handoff →
    CaptureHandoff.accepts_registration handoff = ok true →
    CaptureHandoff.may_stop_original handoff = ok false →
    (plan.target_snapshot = none →
      pause_step world sandbox record plan =
        ok (WorkflowStep.Apply (controller.ControllerInput.Scheduler
          (SchedulerInput.ReservePauseSnapshot plan.key)))) ∧
    (∀ source,
      plan.target_snapshot = some source →
      plan.vm = none →
      pause_step world sandbox record plan = ok WorkflowStep.Blocked) ∧
    (∀ source vm,
      plan.target_snapshot = some source →
      plan.vm = some vm →
      store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vm = ok none →
      pause_step world sandbox record plan = ok WorkflowStep.Blocked) ∧
    (∀ source vm physical,
      plan.target_snapshot = some source →
      plan.vm = some vm →
      store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vm = ok (some physical) →
      scheduled world
        (Command.SealSnapshot sandbox plan.epoch plan.generation vm record.workspace
          source.snapshot source.manifest) = ok false →
      ((physical.status ≠ VmStatus.Frozen ∨ unresolved world sandbox = ok true) →
        pause_step world sandbox record plan = ok WorkflowStep.Blocked) ∧
      (physical.status = VmStatus.Frozen →
        unresolved world sandbox = ok false →
        pause_step world sandbox record plan =
          ok (WorkflowStep.Apply (controller.ControllerInput.Scheduler
            (SchedulerInput.SealSnapshot sandbox source.snapshot source.manifest))))) ∧
    (∀ source vm physical,
      plan.target_snapshot = some source →
      plan.vm = some vm →
      store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vm = ok (some physical) →
      scheduled world
        (Command.SealSnapshot sandbox plan.epoch plan.generation vm record.workspace
          source.snapshot source.manifest) = ok true →
      (effect_succeeded_check world
        (Command.SealSnapshot sandbox plan.epoch plan.generation vm record.workspace
          source.snapshot source.manifest) = ok false →
        pause_step world sandbox record plan = ok WorkflowStep.Blocked) ∧
      (effect_succeeded_check world
        (Command.SealSnapshot sandbox plan.epoch plan.generation vm record.workspace
          source.snapshot source.manifest) = ok true →
        scheduled world
          (Command.CommitSnapshot sandbox plan.epoch plan.generation
            source.snapshot source.manifest) = ok false →
        pause_step world sandbox record plan =
          ok (WorkflowStep.Apply (controller.ControllerInput.Scheduler
            (SchedulerInput.CommitSnapshot sandbox source.snapshot)))) ∧
      (effect_succeeded_check world
        (Command.SealSnapshot sandbox plan.epoch plan.generation vm record.workspace
          source.snapshot source.manifest) = ok true →
        scheduled world
          (Command.CommitSnapshot sandbox plan.epoch plan.generation
            source.snapshot source.manifest) = ok true →
        ((effect_succeeded_check world
            (Command.CommitSnapshot sandbox plan.epoch plan.generation
              source.snapshot source.manifest) = ok false ∨
          effect_succeeded_check world
            (Command.StopVm sandbox plan.epoch plan.generation vm) = ok false) →
          pause_step world sandbox record plan = ok WorkflowStep.Blocked) ∧
        (effect_succeeded_check world
            (Command.CommitSnapshot sandbox plan.epoch plan.generation
              source.snapshot source.manifest) = ok true →
          effect_succeeded_check world
            (Command.StopVm sandbox plan.epoch plan.generation vm) = ok true →
          pause_step world sandbox record plan =
            ok (WorkflowStep.Apply (controller.ControllerInput.Publication
              (publication.PublicationInput.Paused sandbox source)))))))

end Proofs.Units.ControllerCore.WorkflowEffects
