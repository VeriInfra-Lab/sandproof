import Qedup
import Aeneas
import Extracted.SandboxControllerCore.Types
import Extracted.SandboxControllerCore.Funs

namespace Proofs.Units.ControllerCore.StateMachine

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.model
open Extracted.SandboxControllerCore.ids
open Extracted.SandboxControllerCore.transition
open Extracted.SandboxControllerCore.publication
open Extracted.SandboxControllerCore.scheduler
open Extracted.SandboxControllerCore.request

/-- 1. Fail-closed tenant authorization: only the sandbox's owning tenant or
`Actor.SystemController` is authorized. -/
@[qedup.spec id := "authorized_iff", root := "sandbox_controller_core::transition::authorized"]
def AuthorizedIff : Prop :=
  ∀ (actor : Actor) (owner : TenantId),
    authorized actor owner = ok true ↔
      (actor = Actor.Tenant owner ∨ actor = Actor.SystemController)

/-- 2. `inferred_effect_origin` attributes an effect to the sandbox's current operation
when the command's epoch matches `current_operation.epoch`, and otherwise attributes it
to `EffectOrigin.Maintenance sandbox`. -/
@[qedup.spec id := "inferred_effect_origin_spec", root := "sandbox_controller_core::transition::inferred_effect_origin"]
def InferredEffectOriginSpec : Prop :=
  (∀ (world : World) (command : Command) (sb : SandboxId) (ep : Std.U64)
    (rec : SandboxRecord) (op : Operation),
    Command.sandbox command = ok sb →
    Command.epoch command = ok (some ep) →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sb = ok (some rec) →
    rec.current_operation = some op →
    op.epoch = ep →
    inferred_effect_origin world command =
      ok (EffectOrigin.Operation { sandbox := sb, operation := op.id })) ∧
  (∀ (world : World) (command : Command) (sb : SandboxId),
    Command.sandbox command = ok sb →
    Command.epoch command = ok none →
    inferred_effect_origin world command = ok (EffectOrigin.Maintenance sb))

/-- 3. `supersede_ready_check` accepts iff either there is no current operation,
it is already compensating/terminal, or its pending/unknown ledger row matches
with `result = none`. -/
@[qedup.spec id := "supersede_ready_check_iff", root := "sandbox_controller_core::transition::supersede_ready_check"]
def SupersedeReadyCheckIff : Prop :=
  ∀ (world : World) (sandbox : SandboxId) (current : Option Operation),
    supersede_ready_check world sandbox current = ok true ↔
      match current with
      | none => True
      | some op =>
        match op.status with
        | OperationStatus.Pending | OperationStatus.OutcomeUnknown =>
          ∃ ledger : OperationLedgerRecord,
            store.Store.get model.OperationKey.Insts.CoreCmpPartialEqOperationKey
              world.operations { sandbox := sandbox, operation := op.id } = ok (some ledger) ∧
            ledger.operation = op ∧
            ledger.result = none
        | OperationStatus.Compensating _ | OperationStatus.Succeeded | OperationStatus.Failed _ =>
          True

/-- 4. `begin_pause` transitions the sandbox to `Phase.Pausing`, closes `desired` authority,
records `OperationKind.Pause` at `Pending`, and preserves `current_vm`, `terminal`, and
`effective` authority. -/
@[qedup.spec id := "begin_pause_transitions_to_pausing", root := "sandbox_controller_core::transition::begin_pause"]
def BeginPauseTransitionsToPausing : Prop :=
  ∀ (world next : World) (sandbox : SandboxId) (record : SandboxRecord)
    (opId : OperationId) (vm : VmId) (epoch : Std.U64),
    begin_pause world sandbox record opId vm epoch = ok next →
    ∃ updated : SandboxRecord,
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok next.sandboxes ∧
      updated.phase = Phase.Pausing ∧
      updated.terminal = record.terminal ∧
      updated.current_vm = record.current_vm ∧
      updated.generation = record.generation ∧
      updated.epoch = epoch ∧
      updated.desired = Authority.Closed ∧
      updated.effective = record.effective ∧
      updated.current_operation = some {
        id := opId,
        epoch := epoch,
        kind := OperationKind.Pause,
        status := OperationStatus.Pending
      }

/-- 5. `begin_kill` moves the sandbox to `Phase.Revoking` with `terminal = true`, closes
`desired` authority, strips resume authority from `effective`, and records `OperationKind.Kill`
at `Pending`, preserving all other sandboxes in `world.sandboxes`. -/
@[qedup.spec id := "begin_kill_sets_revoking_and_closes_authority", root := "sandbox_controller_core::transition::begin_kill"]
def BeginKillSetsRevokingAndClosesAuthority : Prop :=
  ∀ (world next : World) (sandbox : SandboxId) (record : SandboxRecord)
    (opId : OperationId) (epoch : Std.U64),
    begin_kill world sandbox record opId epoch = ok next →
    ∃ updated eff,
      Authority.without_resume record.effective = ok eff ∧
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok next.sandboxes ∧
      updated.phase = Phase.Revoking ∧
      updated.terminal = true ∧
      updated.epoch = epoch ∧
      updated.desired = Authority.Closed ∧
      updated.effective = eff ∧
      (∀ s src, record.effective = Authority.Paused s src → eff = Authority.Closed) ∧
      updated.current_operation = some {
        id := opId,
        epoch := epoch,
        kind := OperationKind.Kill,
        status := OperationStatus.Pending
      }

/-- 6. `handle_kill` strictly rejects any `Destroyed` or already-`terminal` sandbox with
`Reject.Terminal`, ensuring kill never revives a destroyed sandbox. -/
@[qedup.spec id := "handle_kill_rejects_destroyed_or_terminal", root := "sandbox_controller_core::request::handle_kill"]
def HandleKillRejectsDestroyedOrTerminal : Prop :=
  ∀ (world : World) (input : KillRequest) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes input.sandbox =
      ok (some record) →
    (record.phase = Phase.Destroyed ∨ record.terminal = true) →
    handle_kill world input = ok (core.result.Result.Err Reject.Terminal)

/-- 7. `handle_publish_running` rejects down controller, missing sandbox, non-`Starting`
phase, `terminal = true`, missing VM/slot, non-`Executing` VM, or unclosed slots, and whenever
accepted it atomically publishes `Phase.Running`, `terminal = false`, `Authority.Running` on both
`desired` and `effective`, activates the net slot, and marks `current_operation` `Succeeded`. -/
@[qedup.spec id := "handle_publish_running_contract", root := "sandbox_controller_core::publication::handle_publish_running"]
def HandlePublishRunningContract : Prop :=
  ((∀ (world : World) (sandbox : SandboxId),
    world.controller_up = false →
    handle_publish_running world sandbox =
      ok (core.result.Result.Err PublicationReject.ControllerDown)) ∧
   (∀ (world : World) (sandbox : SandboxId) (decision : PublicationDecision),
    handle_publish_running world sandbox = ok (core.result.Result.Ok decision) →
    ∃ record vmId vm slotId slot op ledger updated activeSlot,
      world.controller_up = true ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
        ok (some record) ∧
      record.phase = Phase.Starting ∧
      record.terminal = false ∧
      record.current_vm = some vmId ∧
      store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vmId = ok (some vm) ∧
      vm.status = VmStatus.Executing ∧
      record.net_slot = some slotId ∧
      store.Store.get NetSlotId.Insts.CoreCmpPartialEqNetSlotId world.net_slots slotId =
        ok (some slot) ∧
      indexed_slots_closed world sandbox = ok true ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.applied_file_policies sandbox =
        ok (some {
          sandbox := sandbox,
          generation := record.generation,
          workspace := record.workspace,
          policy := record.file_policy
        }) ∧
      effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch false) = ok true ∧
      effect.effect_succeeded_check world
        (Command.PrepareVm sandbox record.epoch record.generation vmId slotId record.restore_from) =
        ok true ∧
      effect.effect_succeeded_check world
        (Command.ConfigureNetwork sandbox record.epoch record.generation vmId slotId record.policy) =
        ok true ∧
      effect.effect_succeeded_check world
        (Command.ActivateVm sandbox record.epoch record.generation vmId) = ok true ∧
      effect.effect_succeeded_check world
        (Command.ApplyFilePolicy sandbox record.epoch record.generation record.workspace record.file_policy) =
        ok true ∧
      record.current_operation = some op ∧
      store.Store.get model.OperationKey.Insts.CoreCmpPartialEqOperationKey
        world.operations { sandbox := sandbox, operation := op.id } = ok (some ledger) ∧
      ledger.sandbox = sandbox ∧
      ledger.operation = op ∧
      ledger.result = none ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
        ok (some { epoch := record.epoch, terminal := false }) ∧
      activeSlot = { slot with active := true } ∧
      updated.phase = Phase.Running ∧
      updated.terminal = false ∧
      updated.restore_from = none ∧
      updated.desired = Authority.Running sandbox record.generation slot.vm
        record.workspace record.workspace_access slotId record.policy ∧
      updated.effective = Authority.Running sandbox record.generation slot.vm
        record.workspace record.workspace_access slotId record.policy ∧
      updated.current_operation = some { op with status := OperationStatus.Succeeded } ∧
      decision.event = PublicationEvent.PublishRunning sandbox ∧
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok decision.next.sandboxes ∧
      store.Store.put NetSlotId.Insts.CoreCmpPartialEqNetSlotId world.net_slots slotId activeSlot =
        ok decision.next.net_slots)) ∧
  (∀ (world : World) (sandbox : SandboxId),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox = ok none →
    handle_publish_running world sandbox =
      ok (core.result.Result.Err PublicationReject.SandboxNotFound)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase ≠ Phase.Starting →
    handle_publish_running world sandbox =
      ok (core.result.Result.Err PublicationReject.WrongPhase)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Starting →
    record.terminal = true →
    handle_publish_running world sandbox =
      ok (core.result.Result.Err PublicationReject.TerminalMismatch)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Starting →
    record.terminal = false →
    record.current_vm = none →
    handle_publish_running world sandbox =
      ok (core.result.Result.Err PublicationReject.VmNotFound)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord) (vmId : VmId),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Starting →
    record.terminal = false →
    record.current_vm = some vmId →
    store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vmId = ok none →
    handle_publish_running world sandbox =
      ok (core.result.Result.Err PublicationReject.VmNotFound)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord) (vmId : VmId) (vm : Vm),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Starting →
    record.terminal = false →
    record.current_vm = some vmId →
    store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vmId = ok (some vm) →
    vm.owner = record.owner →
    vm.sandbox = sandbox →
    vm.generation = record.generation →
    vm.status ≠ VmStatus.Executing →
    handle_publish_running world sandbox =
      ok (core.result.Result.Err PublicationReject.ResourceNotReady)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord) (vmId : VmId) (vm : Vm),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Starting →
    record.terminal = false →
    record.current_vm = some vmId →
    store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vmId = ok (some vm) →
    vm.owner = record.owner →
    vm.sandbox = sandbox →
    vm.generation = record.generation →
    vm.status = VmStatus.Executing →
    record.net_slot = none →
    handle_publish_running world sandbox =
      ok (core.result.Result.Err PublicationReject.SlotNotFound)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord)
    (vmId : VmId) (vm : Vm) (slotId : NetSlotId) (slot : NetSlot),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Starting →
    record.terminal = false →
    record.current_vm = some vmId →
    store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vmId = ok (some vm) →
    vm.owner = record.owner →
    vm.sandbox = sandbox →
    vm.generation = record.generation →
    vm.status = VmStatus.Executing →
    record.net_slot = some slotId →
    store.Store.get NetSlotId.Insts.CoreCmpPartialEqNetSlotId world.net_slots slotId =
      ok (some slot) →
    slot.owner = record.owner →
    slot.sandbox = sandbox →
    slot.generation = record.generation →
    slot.vm = vmId →
    slot.policy = record.policy →
    slot.configured = true →
    slot.active = false →
    indexed_slots_closed world sandbox = ok false →
    handle_publish_running world sandbox =
      ok (core.result.Result.Err PublicationReject.ResourcesNotClosed)) ∧
  (∀ (world : World) (sandbox : SandboxId) (decision : PublicationDecision),
    handle_publish_running world sandbox = ok (core.result.Result.Ok decision) →
    ∃ record vmId vm slotId slot updated activeSlot,
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
        ok (some record) ∧
      record.phase = Phase.Starting ∧
      record.terminal = false ∧
      record.current_vm = some vmId ∧
      store.Store.get VmId.Insts.CoreCmpPartialEqVmId world.vms vmId = ok (some vm) ∧
      vm.status = VmStatus.Executing ∧
      record.net_slot = some slotId ∧
      store.Store.get NetSlotId.Insts.CoreCmpPartialEqNetSlotId world.net_slots slotId =
        ok (some slot) ∧
      slot.configured = true ∧
      slot.active = false ∧
      activeSlot = { slot with active := true } ∧
      updated.phase = Phase.Running ∧
      updated.terminal = false ∧
      updated.restore_from = none ∧
      updated.desired = Authority.Running sandbox record.generation slot.vm
        record.workspace record.workspace_access slotId record.policy ∧
      updated.effective = Authority.Running sandbox record.generation slot.vm
        record.workspace record.workspace_access slotId record.policy ∧
      (∀ op, record.current_operation = some op →
        updated.current_operation = some { op with status := OperationStatus.Succeeded }) ∧
      decision.event = PublicationEvent.PublishRunning sandbox ∧
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok decision.next.sandboxes ∧
      store.Store.put NetSlotId.Insts.CoreCmpPartialEqNetSlotId world.net_slots slotId activeSlot =
        ok decision.next.net_slots)

/-- 8. `handle_publish_paused` rejects down controller, missing sandbox, non-`Pausing` or
`terminal = true` sandboxes, missing/non-durable/mutable snapshots, missing fence, or missing VM,
and whenever accepted it atomically transitions to `Phase.Paused`, clears `current_vm` and
`net_slot`, records `durable_snapshot = some source`, installs `Authority.Paused`, and marks
`current_operation` `Succeeded`. -/
@[qedup.spec id := "handle_publish_paused_contract", root := "sandbox_controller_core::publication::handle_publish_paused"]
def HandlePublishPausedContract : Prop :=
  ((∀ (world : World) (sandbox : SandboxId) (source : RestoreSource),
    world.controller_up = false →
    handle_publish_paused world sandbox source =
      ok (core.result.Result.Err PublicationReject.ControllerDown)) ∧
   (∀ (world : World) (sandbox : SandboxId) (source : RestoreSource)
    (decision : PublicationDecision),
    handle_publish_paused world sandbox source = ok (core.result.Result.Ok decision) →
    ∃ record snap vmId op ledger plan handoff updated,
      world.controller_up = true ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
        ok (some record) ∧
      record.phase = Phase.Pausing ∧
      record.terminal = false ∧
      store.Store.get SnapshotId.Insts.CoreCmpPartialEqSnapshotId world.snapshots source.snapshot =
        ok (some snap) ∧
      snap.stage = SnapshotStage.Durable ∧
      snap.immutable = true ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
        ok (some { epoch := record.epoch, terminal := false }) ∧
      record.current_vm = some vmId ∧
      effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch false) = ok true ∧
      effect.effect_succeeded_check world
        (Command.FreezeVm sandbox record.epoch record.generation vmId) = ok true ∧
      effect.effect_succeeded_check world
        (Command.SealSnapshot sandbox record.epoch record.generation vmId
          record.workspace source.snapshot source.manifest) = ok true ∧
      effect.effect_succeeded_check world
        (Command.CommitSnapshot sandbox record.epoch record.generation
          source.snapshot source.manifest) = ok true ∧
      effect.effect_succeeded_check world
        (Command.StopVm sandbox record.epoch record.generation vmId) = ok true ∧
      indexed_vms_closed world sandbox = ok true ∧
      indexed_slots_closed world sandbox = ok true ∧
      record.current_operation = some op ∧
      store.Store.get model.OperationKey.Insts.CoreCmpPartialEqOperationKey
        world.operations { sandbox := sandbox, operation := op.id } = ok (some ledger) ∧
      ledger.sandbox = sandbox ∧
      ledger.operation = op ∧
      ledger.result = none ∧
      store.Store.get model.OperationKey.Insts.CoreCmpPartialEqOperationKey
        world.operation_plans { sandbox := sandbox, operation := op.id } = ok (some plan) ∧
      plan.target_snapshot = some source ∧
      plan.vm = some vmId ∧
      transition.current_capture world sandbox record = ok (some handoff) ∧
      capture.CaptureHandoff.may_stop_original handoff = ok true ∧
      updated.phase = Phase.Paused ∧
      updated.terminal = false ∧
      updated.current_vm = none ∧
      updated.net_slot = none ∧
      updated.durable_snapshot = some source ∧
      updated.restore_from = none ∧
      updated.desired = Authority.Paused sandbox source ∧
      updated.effective = Authority.Paused sandbox source ∧
      updated.current_operation = some { op with status := OperationStatus.Succeeded } ∧
      decision.event = PublicationEvent.PublishPaused sandbox source.snapshot ∧
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok decision.next.sandboxes)) ∧
  (∀ (world : World) (sandbox : SandboxId) (source : RestoreSource),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox = ok none →
    handle_publish_paused world sandbox source =
      ok (core.result.Result.Err PublicationReject.SandboxNotFound)) ∧
  (∀ (world : World) (sandbox : SandboxId) (source : RestoreSource) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase ≠ Phase.Pausing →
    handle_publish_paused world sandbox source =
      ok (core.result.Result.Err PublicationReject.WrongPhase)) ∧
  (∀ (world : World) (sandbox : SandboxId) (source : RestoreSource) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Pausing →
    record.terminal = true →
    handle_publish_paused world sandbox source =
      ok (core.result.Result.Err PublicationReject.TerminalMismatch)) ∧
  (∀ (world : World) (sandbox : SandboxId) (source : RestoreSource) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Pausing →
    record.terminal = false →
    store.Store.get SnapshotId.Insts.CoreCmpPartialEqSnapshotId world.snapshots source.snapshot =
      ok none →
    handle_publish_paused world sandbox source =
      ok (core.result.Result.Err PublicationReject.SnapshotNotFound)) ∧
  (∀ (world : World) (sandbox : SandboxId) (source : RestoreSource)
    (record : SandboxRecord) (snap : Snapshot),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Pausing →
    record.terminal = false →
    store.Store.get SnapshotId.Insts.CoreCmpPartialEqSnapshotId world.snapshots source.snapshot =
      ok (some snap) →
    snap.owner = record.owner →
    snap.sandbox = sandbox →
    snap.source_generation = record.generation →
    snap.workspace = record.workspace →
    snap.manifest = source.manifest →
    (snap.stage ≠ SnapshotStage.Durable ∨ snap.immutable = false) →
    handle_publish_paused world sandbox source =
      ok (core.result.Result.Err PublicationReject.ResourceNotReady)) ∧
  (∀ (world : World) (sandbox : SandboxId) (source : RestoreSource)
    (record : SandboxRecord) (snap : Snapshot),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Pausing →
    record.terminal = false →
    store.Store.get SnapshotId.Insts.CoreCmpPartialEqSnapshotId world.snapshots source.snapshot =
      ok (some snap) →
    snap.owner = record.owner →
    snap.sandbox = sandbox →
    snap.source_generation = record.generation →
    snap.workspace = record.workspace →
    snap.manifest = source.manifest →
    snap.stage = SnapshotStage.Durable →
    snap.immutable = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox ≠
      ok (some { epoch := record.epoch, terminal := false }) →
    handle_publish_paused world sandbox source =
      ok (core.result.Result.Err PublicationReject.FenceNotInstalled)) ∧
  (∀ (world : World) (sandbox : SandboxId) (source : RestoreSource)
    (record : SandboxRecord) (snap : Snapshot),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Pausing →
    record.terminal = false →
    store.Store.get SnapshotId.Insts.CoreCmpPartialEqSnapshotId world.snapshots source.snapshot =
      ok (some snap) →
    snap.owner = record.owner →
    snap.sandbox = sandbox →
    snap.source_generation = record.generation →
    snap.workspace = record.workspace →
    snap.manifest = source.manifest →
    snap.stage = SnapshotStage.Durable →
    snap.immutable = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
      ok (some { epoch := record.epoch, terminal := false }) →
    record.current_vm = none →
    handle_publish_paused world sandbox source =
      ok (core.result.Result.Err PublicationReject.VmNotFound)) ∧
  (∀ (world : World) (sandbox : SandboxId) (source : RestoreSource)
    (decision : PublicationDecision),
    handle_publish_paused world sandbox source = ok (core.result.Result.Ok decision) →
    ∃ record snap updated,
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
        ok (some record) ∧
      record.phase = Phase.Pausing ∧
      record.terminal = false ∧
      store.Store.get SnapshotId.Insts.CoreCmpPartialEqSnapshotId world.snapshots source.snapshot =
        ok (some snap) ∧
      snap.stage = SnapshotStage.Durable ∧
      snap.immutable = true ∧
      updated.phase = Phase.Paused ∧
      updated.current_vm = none ∧
      updated.net_slot = none ∧
      updated.durable_snapshot = some source ∧
      updated.restore_from = none ∧
      updated.desired = Authority.Paused sandbox source ∧
      updated.effective = Authority.Paused sandbox source ∧
      (∀ op, record.current_operation = some op →
        updated.current_operation = some { op with status := OperationStatus.Succeeded }) ∧
      decision.event = PublicationEvent.PublishPaused sandbox source.snapshot ∧
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok decision.next.sandboxes)

/-- 9. `publish_destroyed_closure_guard` rejects unclosed indexed VMs/slots, missing stop
receipts, unresolved effects (`no_unresolved_effects`), non-`Kill` operations, non-pending/unknown
statuses, and ledger mismatches before `Destroyed` publication. -/
@[qedup.spec id := "publish_destroyed_closure_guard_rejects_unclosed", root := "sandbox_controller_core::publication::publish_destroyed_closure_guard"]
def PublishDestroyedClosureGuardRejectsUnclosed : Prop :=
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord),
    indexed_vms_closed world sandbox = ok false →
    publish_destroyed_closure_guard world sandbox record =
      ok (core.result.Result.Err PublicationReject.ResourcesNotClosed)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord),
    indexed_vms_closed world sandbox = ok true →
    indexed_stops_succeeded world sandbox = ok false →
    publish_destroyed_closure_guard world sandbox record =
      ok (core.result.Result.Err PublicationReject.StopReceiptsMissing)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord),
    indexed_vms_closed world sandbox = ok true →
    indexed_stops_succeeded world sandbox = ok true →
    indexed_slots_closed world sandbox = ok false →
    publish_destroyed_closure_guard world sandbox record =
      ok (core.result.Result.Err PublicationReject.ResourcesNotClosed)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord),
    indexed_vms_closed world sandbox = ok true →
    indexed_stops_succeeded world sandbox = ok true →
    indexed_slots_closed world sandbox = ok true →
    no_unresolved_effects world sandbox = ok false →
    publish_destroyed_closure_guard world sandbox record =
      ok (core.result.Result.Err PublicationReject.ResourcesNotClosed)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord),
    publish_destroyed_closure_guard world sandbox record =
      ok (core.result.Result.Ok PUnit.unit) →
    ∃ op ledger,
      indexed_vms_closed world sandbox = ok true ∧
      indexed_stops_succeeded world sandbox = ok true ∧
      indexed_slots_closed world sandbox = ok true ∧
      no_unresolved_effects world sandbox = ok true ∧
      record.current_operation = some op ∧
      op.kind = OperationKind.Kill ∧
      (op.status = OperationStatus.Pending ∨ op.status = OperationStatus.OutcomeUnknown) ∧
      store.Store.get model.OperationKey.Insts.CoreCmpPartialEqOperationKey
        world.operations { sandbox := sandbox, operation := op.id } = ok (some ledger) ∧
      ledger.sandbox = sandbox ∧
      ledger.operation = op ∧
      ledger.result = none)

/-- 10. `publish_destroyed` sets `Phase.Destroyed`, `terminal = true`, clears `current_vm` and
`net_slot`, closes both `desired` and `effective` authority, and marks `Succeeded`. -/
@[qedup.spec id := "publish_destroyed_marks_destroyed_terminal_and_closed", root := "sandbox_controller_core::publication::publish_destroyed"]
def PublishDestroyedMarksDestroyedTerminalAndClosed : Prop :=
  ∀ (world next : World) (sandbox : SandboxId) (record : SandboxRecord),
    publish_destroyed world sandbox record = ok next →
    ∃ updated : SandboxRecord,
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok next.sandboxes ∧
      updated.phase = Phase.Destroyed ∧
      updated.terminal = true ∧
      updated.current_vm = none ∧
      updated.net_slot = none ∧
      updated.desired = Authority.Closed ∧
      updated.effective = Authority.Closed ∧
      (∀ op, record.current_operation = some op →
        updated.current_operation = some { op with status := OperationStatus.Succeeded })

/-- 10b. `handle_publish_destroyed` rejects down controller, missing sandbox, non-`Revoking` or
non-`terminal` sandboxes, missing terminal fence/prerequisite (unless discharged via
`terminal_closed`), unclosed indexed VMs/slots, missing stop receipts, and unresolved effects,
and whenever accepted it atomically transitions to `Phase.Destroyed` with `terminal = true` and
closed authority. -/
@[qedup.spec id := "handle_publish_destroyed_contract", root := "sandbox_controller_core::publication::handle_publish_destroyed"]
def HandlePublishDestroyedContract : Prop :=
  ((∀ (world : World) (sandbox : SandboxId),
    world.controller_up = false →
    handle_publish_destroyed world sandbox =
      ok (core.result.Result.Err PublicationReject.ControllerDown)) ∧
   (∀ (world : World) (sandbox : SandboxId) (decision : PublicationDecision),
    handle_publish_destroyed world sandbox = ok (core.result.Result.Ok decision) →
    ∃ record op ledger updated,
      world.controller_up = true ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
        ok (some record) ∧
      record.phase = Phase.Revoking ∧
      record.terminal = true ∧
      (maintenance.released_execution.terminal_closed world sandbox = ok true ∨
        (maintenance.released_execution.terminal_closed world sandbox = ok false ∧
          store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
            ok (some { epoch := record.epoch, terminal := true }) ∧
          effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch true) = ok true)) ∧
      indexed_vms_closed world sandbox = ok true ∧
      indexed_stops_succeeded world sandbox = ok true ∧
      indexed_slots_closed world sandbox = ok true ∧
      no_unresolved_effects world sandbox = ok true ∧
      record.current_operation = some op ∧
      op.kind = OperationKind.Kill ∧
      (op.status = OperationStatus.Pending ∨ op.status = OperationStatus.OutcomeUnknown) ∧
      store.Store.get model.OperationKey.Insts.CoreCmpPartialEqOperationKey
        world.operations { sandbox := sandbox, operation := op.id } = ok (some ledger) ∧
      ledger.sandbox = sandbox ∧
      ledger.operation = op ∧
      ledger.result = none ∧
      updated.phase = Phase.Destroyed ∧
      updated.terminal = true ∧
      updated.current_vm = none ∧
      updated.net_slot = none ∧
      updated.desired = Authority.Closed ∧
      updated.effective = Authority.Closed ∧
      updated.current_operation = some { op with status := OperationStatus.Succeeded } ∧
      decision.event = PublicationEvent.PublishDestroyed sandbox ∧
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok decision.next.sandboxes)) ∧
  (∀ (world : World) (sandbox : SandboxId),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox = ok none →
    handle_publish_destroyed world sandbox =
      ok (core.result.Result.Err PublicationReject.SandboxNotFound)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase ≠ Phase.Revoking →
    handle_publish_destroyed world sandbox =
      ok (core.result.Result.Err PublicationReject.WrongPhase)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Revoking →
    record.terminal = false →
    handle_publish_destroyed world sandbox =
      ok (core.result.Result.Err PublicationReject.TerminalMismatch)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Revoking →
    record.terminal = true →
    maintenance.released_execution.terminal_closed world sandbox = ok false →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox ≠
      ok (some { epoch := record.epoch, terminal := true }) →
    handle_publish_destroyed world sandbox =
      ok (core.result.Result.Err PublicationReject.FenceNotInstalled)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Revoking →
    record.terminal = true →
    (maintenance.released_execution.terminal_closed world sandbox = ok true ∨
      (maintenance.released_execution.terminal_closed world sandbox = ok false ∧
        store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
          ok (some { epoch := record.epoch, terminal := true }) ∧
        effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch true) = ok true)) →
    indexed_vms_closed world sandbox = ok false →
    handle_publish_destroyed world sandbox =
      ok (core.result.Result.Err PublicationReject.ResourcesNotClosed)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Revoking →
    record.terminal = true →
    (maintenance.released_execution.terminal_closed world sandbox = ok true ∨
      (maintenance.released_execution.terminal_closed world sandbox = ok false ∧
        store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
          ok (some { epoch := record.epoch, terminal := true }) ∧
        effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch true) = ok true)) →
    indexed_vms_closed world sandbox = ok true →
    indexed_stops_succeeded world sandbox = ok false →
    handle_publish_destroyed world sandbox =
      ok (core.result.Result.Err PublicationReject.StopReceiptsMissing)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Revoking →
    record.terminal = true →
    (maintenance.released_execution.terminal_closed world sandbox = ok true ∨
      (maintenance.released_execution.terminal_closed world sandbox = ok false ∧
        store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
          ok (some { epoch := record.epoch, terminal := true }) ∧
        effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch true) = ok true)) →
    indexed_vms_closed world sandbox = ok true →
    indexed_stops_succeeded world sandbox = ok true →
    indexed_slots_closed world sandbox = ok false →
    handle_publish_destroyed world sandbox =
      ok (core.result.Result.Err PublicationReject.ResourcesNotClosed)) ∧
  (∀ (world : World) (sandbox : SandboxId) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Revoking →
    record.terminal = true →
    (maintenance.released_execution.terminal_closed world sandbox = ok true ∨
      (maintenance.released_execution.terminal_closed world sandbox = ok false ∧
        store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
          ok (some { epoch := record.epoch, terminal := true }) ∧
        effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch true) = ok true)) →
    indexed_vms_closed world sandbox = ok true →
    indexed_stops_succeeded world sandbox = ok true →
    indexed_slots_closed world sandbox = ok true →
    no_unresolved_effects world sandbox = ok false →
    handle_publish_destroyed world sandbox =
      ok (core.result.Result.Err PublicationReject.ResourcesNotClosed)) ∧
  (∀ (world : World) (sandbox : SandboxId) (decision : PublicationDecision),
    handle_publish_destroyed world sandbox = ok (core.result.Result.Ok decision) →
    ∃ record op ledger updated,
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
        ok (some record) ∧
      record.phase = Phase.Revoking ∧
      record.terminal = true ∧
      indexed_vms_closed world sandbox = ok true ∧
      indexed_stops_succeeded world sandbox = ok true ∧
      indexed_slots_closed world sandbox = ok true ∧
      no_unresolved_effects world sandbox = ok true ∧
      record.current_operation = some op ∧
      op.kind = OperationKind.Kill ∧
      (op.status = OperationStatus.Pending ∨ op.status = OperationStatus.OutcomeUnknown) ∧
      store.Store.get model.OperationKey.Insts.CoreCmpPartialEqOperationKey
        world.operations { sandbox := sandbox, operation := op.id } = ok (some ledger) ∧
      ledger.sandbox = sandbox ∧
      ledger.operation = op ∧
      ledger.result = none ∧
      updated.phase = Phase.Destroyed ∧
      updated.terminal = true ∧
      updated.current_vm = none ∧
      updated.net_slot = none ∧
      updated.desired = Authority.Closed ∧
      updated.effective = Authority.Closed ∧
      updated.current_operation = some { op with status := OperationStatus.Succeeded } ∧
      decision.event = PublicationEvent.PublishDestroyed sandbox ∧
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok decision.next.sandboxes)

/-- 11. `handle_publish_failure` rejects down controller, missing sandbox, non-`Revoking` or
non-`terminal` sandboxes (including ordinary pause failures that preserve the live VM), missing
terminal fence/prerequisite, unclosed VMs/slots/planned resources, missing stop receipts, wrong
operation status, and `Kill` operations, and whenever accepted it marks the sandbox
`Destroyed`/`terminal = true` with closed authority and sets the operation status to
`OperationStatus.Failed failure` (never `Succeeded`). -/
@[qedup.spec id := "handle_publish_failure_contract", root := "sandbox_controller_core::publication::handle_publish_failure"]
def HandlePublishFailureContract : Prop :=
  ((∀ (world : World) (sandbox : SandboxId) (failure : FailureKind),
    world.controller_up = false →
    handle_publish_failure world sandbox failure =
      ok (core.result.Result.Err PublicationReject.ControllerDown)) ∧
   (∀ (world : World) (sandbox : SandboxId) (failure : FailureKind)
    (decision : PublicationDecision),
    handle_publish_failure world sandbox failure = ok (core.result.Result.Ok decision) →
    ∃ record op plan ledger updated,
      world.controller_up = true ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
        ok (some record) ∧
      record.phase = Phase.Revoking ∧
      record.terminal = true ∧
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
        ok (some { epoch := record.epoch, terminal := true }) ∧
      effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch true) = ok true ∧
      indexed_vms_closed world sandbox = ok true ∧
      indexed_stops_succeeded world sandbox = ok true ∧
      indexed_slots_closed world sandbox = ok true ∧
      record.current_operation = some op ∧
      op.kind ≠ OperationKind.Kill ∧
      op.status = OperationStatus.Compensating failure ∧
      store.Store.get model.OperationKey.Insts.CoreCmpPartialEqOperationKey
        world.operation_plans { sandbox := sandbox, operation := op.id } = ok (some plan) ∧
      planned_resources_closed world sandbox plan = ok true ∧
      store.Store.get model.OperationKey.Insts.CoreCmpPartialEqOperationKey
        world.operations { sandbox := sandbox, operation := op.id } = ok (some ledger) ∧
      ledger.sandbox = sandbox ∧
      ledger.operation = op ∧
      ledger.result = none ∧
      updated.phase = Phase.Destroyed ∧
      updated.terminal = true ∧
      updated.current_vm = none ∧
      updated.net_slot = none ∧
      updated.desired = Authority.Closed ∧
      updated.effective = Authority.Closed ∧
      updated.current_operation = some { op with status := OperationStatus.Failed failure } ∧
      decision.event = PublicationEvent.PublishFailure sandbox failure ∧
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok decision.next.sandboxes)) ∧
  (∀ (world : World) (sandbox : SandboxId) (failure : FailureKind),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox = ok none →
    handle_publish_failure world sandbox failure =
      ok (core.result.Result.Err PublicationReject.SandboxNotFound)) ∧
  (∀ (world : World) (sandbox : SandboxId) (failure : FailureKind) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase ≠ Phase.Revoking →
    handle_publish_failure world sandbox failure =
      ok (core.result.Result.Err PublicationReject.WrongPhase)) ∧
  (∀ (world : World) (sandbox : SandboxId) (failure : FailureKind) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Revoking →
    record.terminal = false →
    handle_publish_failure world sandbox failure =
      ok (core.result.Result.Err PublicationReject.TerminalMismatch)) ∧
  (∀ (world : World) (sandbox : SandboxId) (failure : FailureKind) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Revoking →
    record.terminal = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox ≠
      ok (some { epoch := record.epoch, terminal := true }) →
    handle_publish_failure world sandbox failure =
      ok (core.result.Result.Err PublicationReject.FenceNotInstalled)) ∧
  (∀ (world : World) (sandbox : SandboxId) (failure : FailureKind) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Revoking →
    record.terminal = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
      ok (some { epoch := record.epoch, terminal := true }) →
    effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch true) = ok true →
    indexed_vms_closed world sandbox = ok false →
    handle_publish_failure world sandbox failure =
      ok (core.result.Result.Err PublicationReject.ResourcesNotClosed)) ∧
  (∀ (world : World) (sandbox : SandboxId) (failure : FailureKind) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Revoking →
    record.terminal = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
      ok (some { epoch := record.epoch, terminal := true }) →
    effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch true) = ok true →
    indexed_vms_closed world sandbox = ok true →
    indexed_stops_succeeded world sandbox = ok false →
    handle_publish_failure world sandbox failure =
      ok (core.result.Result.Err PublicationReject.StopReceiptsMissing)) ∧
  (∀ (world : World) (sandbox : SandboxId) (failure : FailureKind) (record : SandboxRecord),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Revoking →
    record.terminal = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
      ok (some { epoch := record.epoch, terminal := true }) →
    effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch true) = ok true →
    indexed_vms_closed world sandbox = ok true →
    indexed_stops_succeeded world sandbox = ok true →
    indexed_slots_closed world sandbox = ok false →
    handle_publish_failure world sandbox failure =
      ok (core.result.Result.Err PublicationReject.ResourcesNotClosed)) ∧
  (∀ (world : World) (sandbox : SandboxId) (failure : FailureKind)
    (record : SandboxRecord) (op : Operation),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Revoking →
    record.terminal = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
      ok (some { epoch := record.epoch, terminal := true }) →
    effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch true) = ok true →
    indexed_vms_closed world sandbox = ok true →
    indexed_stops_succeeded world sandbox = ok true →
    indexed_slots_closed world sandbox = ok true →
    record.current_operation = some op →
    op.status ≠ OperationStatus.Compensating failure →
    handle_publish_failure world sandbox failure =
      ok (core.result.Result.Err PublicationReject.WrongOperationStatus)) ∧
  (∀ (world : World) (sandbox : SandboxId) (failure : FailureKind)
    (record : SandboxRecord) (op : Operation),
    world.controller_up = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
      ok (some record) →
    record.phase = Phase.Revoking →
    record.terminal = true →
    store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.worker_fences sandbox =
      ok (some { epoch := record.epoch, terminal := true }) →
    effect.effect_succeeded_check world (Command.InstallFence sandbox record.epoch true) = ok true →
    indexed_vms_closed world sandbox = ok true →
    indexed_stops_succeeded world sandbox = ok true →
    indexed_slots_closed world sandbox = ok true →
    record.current_operation = some op →
    op.status = OperationStatus.Compensating failure →
    op.kind = OperationKind.Kill →
    handle_publish_failure world sandbox failure =
      ok (core.result.Result.Err PublicationReject.WrongOperationKind)) ∧
  (∀ (world : World) (sandbox : SandboxId) (failure : FailureKind)
    (decision : PublicationDecision),
    handle_publish_failure world sandbox failure = ok (core.result.Result.Ok decision) →
    ∃ record op updated,
      store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
        ok (some record) ∧
      record.phase = Phase.Revoking ∧
      record.terminal = true ∧
      record.current_operation = some op ∧
      op.kind ≠ OperationKind.Kill ∧
      op.status = OperationStatus.Compensating failure ∧
      updated.phase = Phase.Destroyed ∧
      updated.terminal = true ∧
      updated.current_vm = none ∧
      updated.net_slot = none ∧
      updated.desired = Authority.Closed ∧
      updated.effective = Authority.Closed ∧
      updated.current_operation = some { op with status := OperationStatus.Failed failure } ∧
      decision.event = PublicationEvent.PublishFailure sandbox failure ∧
      store.Store.put SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox updated =
        ok decision.next.sandboxes)

/-- 12. `not_current_vm_check` returns `true` iff no sandbox record holds `current_vm = some vm`,
forbidding VM cleanup on a live current VM. -/
@[qedup.spec id := "not_current_vm_check_iff", root := "sandbox_controller_core::scheduler::not_current_vm_check"]
def NotCurrentVmCheckIff : Prop :=
  ∀ (world : World) (sandbox : SandboxId) (vm : VmId),
    not_current_vm_check world sandbox vm = ok true ↔
      ∀ record : SandboxRecord,
        store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
          ok (some record) →
        record.current_vm ≠ some vm

/-- 13. `not_current_slot_check` returns `true` iff no sandbox record holds `net_slot = some slot`,
forbidding slot cleanup on a live active net slot. -/
@[qedup.spec id := "not_current_slot_check_iff", root := "sandbox_controller_core::scheduler::not_current_slot_check"]
def NotCurrentSlotCheckIff : Prop :=
  ∀ (world : World) (sandbox : SandboxId) (slot : NetSlotId),
    not_current_slot_check world sandbox slot = ok true ↔
      ∀ record : SandboxRecord,
        store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
          ok (some record) →
        record.net_slot ≠ some slot

/-- 14. `abort_dispatch_command_allowed` (the fail-closed command gate enforced at
entry to `dispatch_allowed_during_abort`) strictly forbids starting fresh non-abort work
(`PrepareVm`, `ConfigureNetwork`, `ActivateVm`, `FreezeVm`, `ApplyFilePolicy`,
`SealSnapshot`, `CommitSnapshot`, `CleanupVm`, `CleanupSlot`, or non-terminal
`InstallFence`) while an abort/revocation is active. -/
@[qedup.spec id := "abort_dispatch_command_allowed_only_permits_abort_commands", root := "sandbox_controller_core::scheduler::abort_dispatch_command_allowed"]
def AbortDispatchCommandAllowedOnlyPermitsAbortCommands : Prop :=
  ∀ (command : Command),
    abort_dispatch_command_allowed command = ok true ↔
      (∃ sb ep, command = Command.InstallFence sb ep true) ∨
      (∃ sb ep gen vm, command = Command.StopVm sb ep gen vm) ∨
      (∃ sb ep gen vm sl, command = Command.AbortPrepare sb ep gen vm sl)

end Proofs.Units.ControllerCore.StateMachine
