import Qedup
import Aeneas
import Extracted.SandproofControllerService.Types
import Extracted.SandproofControllerService.Funs

namespace Proofs.Units.ControllerService.CoordinatorFlow

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.sandbox_controller_core.ids
open Extracted.SandproofControllerService.application.coordinator.lifecycle_unload
open Extracted.SandproofControllerService.application.coordinator.recovery
open Extracted.SandproofControllerService.application.coordinator.execution

/-- Exact exhaustive classification of `decide_branch_freeze_action`:
requires `Running` or `Pausing` phase, waits for drain when local routes/branch pins are
undrained OR `lease_unknown ∧ ¬host_drained`, and distinguishes `ObserveReceipt` vs `Dispatch`. -/
@[qedup.spec id := "decide_branch_freeze_action_exhaustive", root := "sandproof_controller_service::application::coordinator::lifecycle_unload::decide_branch_freeze_action"]
def DecideBranchFreezeActionExhaustive : Prop :=
  ∀ (phase : Phase) (routes_and_pins_drained lease_unknown host_drained has_receipt : Bool),
    (decide_branch_freeze_action phase routes_and_pins_drained lease_unknown host_drained has_receipt =
        ok BranchFreezeAction.Reject ↔
      (phase ≠ Phase.Running ∧ phase ≠ Phase.Pausing)) ∧
    (decide_branch_freeze_action phase routes_and_pins_drained lease_unknown host_drained has_receipt =
        ok BranchFreezeAction.WaitDrain ↔
      ((phase = Phase.Running ∨ phase = Phase.Pausing) ∧
       (routes_and_pins_drained = false ∨ (lease_unknown = true ∧ host_drained = false)))) ∧
    (decide_branch_freeze_action phase routes_and_pins_drained lease_unknown host_drained has_receipt =
        ok BranchFreezeAction.ObserveReceipt ↔
      ((phase = Phase.Running ∨ phase = Phase.Pausing) ∧
       routes_and_pins_drained = true ∧
       (lease_unknown = false ∨ host_drained = true) ∧
       has_receipt = true)) ∧
    (decide_branch_freeze_action phase routes_and_pins_drained lease_unknown host_drained has_receipt =
        ok BranchFreezeAction.Dispatch ↔
      ((phase = Phase.Running ∨ phase = Phase.Pausing) ∧
       routes_and_pins_drained = true ∧
       (lease_unknown = false ∨ host_drained = true) ∧
       has_receipt = false))

/-- Exact `↔` for `permits_unlaunched_abort`: permits observing an unlaunched abort iff
command is `AbortPrepare`, effect status is `Dispatched` or `OutcomeUnknown`, the sandbox
is terminal, and the journal issued an unlaunched-abort permit. -/
@[qedup.spec id := "permits_unlaunched_abort_iff", root := "sandproof_controller_service::application::coordinator::lifecycle_unload::permits_unlaunched_abort"]
def PermitsUnlaunchedAbortIff : Prop :=
  ∀ (cmd : Command) (status : Option EffectStatus)
    (sandbox_terminal journal_permit_present : Bool),
    permits_unlaunched_abort cmd status sandbox_terminal journal_permit_present = ok true ↔
      ((∃ s e g v sl, cmd = Command.AbortPrepare s e g v sl) ∧
       (status = some EffectStatus.Dispatched ∨ status = some EffectStatus.OutcomeUnknown) ∧
       sandbox_terminal = true ∧
       journal_permit_present = true)

/-- Exact `↔` for `matches_cleanup_identity`: binds `Maintenance(key.sandbox)` origin,
nonterminal `Paused` sandbox row, matching `current_operation.id = key.operation`, and exact
generation on both `SandboxRecord` and `OperationPlan`. -/
@[qedup.spec id := "matches_cleanup_identity_iff", root := "sandproof_controller_service::application::coordinator::lifecycle_unload::matches_cleanup_identity"]
def MatchesCleanupIdentityIff : Prop :=
  ∀ (key : OperationKey) (origin : EffectOrigin) (generation : Std.U64)
    (row : SandboxRecord) (plan : OperationPlan),
    matches_cleanup_identity key origin generation row plan = ok true ↔
      (origin = EffectOrigin.Maintenance key.sandbox ∧
       row.terminal = false ∧
       row.phase = Phase.Paused ∧
       (∃ op, row.current_operation = some op ∧ op.id = key.operation) ∧
       row.generation = generation ∧
       plan.key = key ∧
       plan.generation = generation)

/-- Exact `↔` for `matches_capture_action_identity`: requires `has_full_capture = true`,
`capture_op = some op`, matching `logical.current_attempt = action_attempt`,
`EffectOrigin.Operation { sandbox := cmd.sandbox, operation := op }` for `FreezeVm` /
`SealSnapshot` / `CommitSnapshot` / `StopVm`, and `cleanup_target_ok = some true` for
`CleanupVm` / `CleanupSlot`. All other commands are strictly rejected. -/
@[qedup.spec id := "matches_capture_action_identity_iff", root := "sandproof_controller_service::application::coordinator::lifecycle_unload::matches_capture_action_identity"]
def MatchesCaptureActionIdentityIff : Prop :=
  ∀ (has_full_capture : Bool) (capture_op : Option OperationId) (cmd : Command)
    (action_attempt : Std.U64) (logical : LogicalEffectRecord) (cleanup_target_ok : Option Bool),
    matches_capture_action_identity has_full_capture capture_op cmd action_attempt logical
        cleanup_target_ok = ok true ↔
      (has_full_capture = true ∧
       logical.current_attempt = action_attempt ∧
       ∃ op, capture_op = some op ∧
         let key : OperationKey := { sandbox := cmd_sandbox cmd, operation := op }
         match cmd with
         | Command.FreezeVm _ _ _ _
         | Command.SealSnapshot _ _ _ _ _ _ _
         | Command.CommitSnapshot _ _ _ _ _
         | Command.StopVm _ _ _ _ => logical.origin = EffectOrigin.Operation key
         | Command.CleanupVm _ _ _
         | Command.CleanupSlot _ _ _ => cleanup_target_ok = some true
         | _ => False)
where
  cmd_sandbox : Command → SandboxId
    | Command.InstallFence s _ _ => s
    | Command.PrepareVm s _ _ _ _ _ => s
    | Command.ConfigureNetwork s _ _ _ _ _ => s
    | Command.ActivateVm s _ _ _ => s
    | Command.FreezeVm s _ _ _ => s
    | Command.ApplyFilePolicy s _ _ _ _ => s
    | Command.SealSnapshot s _ _ _ _ _ _ => s
    | Command.CommitSnapshot s _ _ _ _ => s
    | Command.StopVm s _ _ _ => s
    | Command.AbortPrepare s _ _ _ _ => s
    | Command.CleanupVm s _ _ => s
    | Command.CleanupSlot s _ _ => s

/-- Exact `↔` for `permits_host_slot_binding`: permits binding iff the effect is still
`Committed` (unclaimed), settled in a prior incarnation, OR is a terminal `InstallFence`
for an unlaunched terminal `Revoking` sandbox. -/
@[qedup.spec id := "permits_host_slot_binding_iff", root := "sandproof_controller_service::application::coordinator::recovery::permits_host_slot_binding"]
def PermitsHostSlotBindingIff : Prop :=
  ∀ (record : SandboxRecord) (status : Option EffectStatus) (settled_prior : Bool) (cmd : Command),
    permits_host_slot_binding record status settled_prior cmd = ok true ↔
      (status = some EffectStatus.Committed ∨
       settled_prior = true ∨
       (record.terminal = true ∧
        record.phase = Phase.Revoking ∧
        record.current_vm = none ∧
        ∃ s e, cmd = Command.InstallFence s e true))

/-- Exact `↔` for `needs_effect_recovery`: discharged and settled (`Acknowledged`,
`RetiredBy*`) effects never require recovery; `Dispatched`, `OutcomeUnknown`, and `none`
always require recovery; `Committed` requires recovery iff `committed_dispatch_active ≠ some false`. -/
@[qedup.spec id := "needs_effect_recovery_iff", root := "sandproof_controller_service::application::coordinator::recovery::needs_effect_recovery"]
def NeedsEffectRecoveryIff : Prop :=
  ∀ (discharged : Bool) (status : Option EffectStatus) (committed_active : Option Bool),
    needs_effect_recovery discharged status committed_active = ok true ↔
      (discharged = false ∧
       (status = none ∨
        status = some EffectStatus.Dispatched ∨
        status = some EffectStatus.OutcomeUnknown ∨
        (status = some EffectStatus.Committed ∧ committed_active ≠ some false)))

/-- Exact `↔` for `matches_reclaim_target`: blocks `PrepareVm` / `ActivateVm` whenever
`terminal_revoking = true`, requires `journal_matches = some true` for all 8 reclaimable
command kinds, and accepts `Unchecked` commands when not blocked. -/
@[qedup.spec id := "matches_reclaim_target_iff", root := "sandproof_controller_service::application::coordinator::recovery::matches_reclaim_target"]
def MatchesReclaimTargetIff : Prop :=
  ∀ (cmd : Command) (journal_matches : Option Bool) (terminal_revoking : Bool),
    matches_reclaim_target cmd journal_matches terminal_revoking = ok true ↔
      (¬(terminal_revoking = true ∧
          ((∃ s e g v sl src, cmd = Command.PrepareVm s e g v sl src) ∨
           (∃ s e g v, cmd = Command.ActivateVm s e g v))) ∧
       (reclaim_requires_check cmd = true → journal_matches = some true))
where
  reclaim_requires_check : Command → Bool
    | Command.InstallFence _ _ _ => true
    | Command.PrepareVm _ _ _ _ _ _ => true
    | Command.ConfigureNetwork _ _ _ _ _ (NetworkPolicy.Ipv4 _ _ _) => true
    | Command.ActivateVm _ _ _ _ => true
    | Command.StopVm _ _ _ _ => true
    | Command.AbortPrepare _ _ _ _ _ => true
    | Command.CleanupVm _ _ _ => true
    | _ => false

/-- Exact `↔` for `permits_workflow_resource_reclaimed`: permits advance/release iff
in the reclaimed terminal set, OR terminal with `terminal_cleanup_ok = some true`, OR
nonterminal `Paused` with a `durable_snapshot`, all VMs reclaimed, and all slots closed
and reclaimed. -/
@[qedup.spec id := "permits_workflow_resource_reclaimed_iff", root := "sandproof_controller_service::application::coordinator::execution::permits_workflow_resource_reclaimed"]
def PermitsWorkflowResourceReclaimedIff : Prop :=
  ∀ (in_reclaimed_set : Bool) (row : Option SandboxRecord) (terminal_cleanup_ok : Option Bool)
    (all_vms_reclaimed all_slots_closed_and_reclaimed : Bool),
    permits_workflow_resource_reclaimed in_reclaimed_set row terminal_cleanup_ok
        all_vms_reclaimed all_slots_closed_and_reclaimed = ok true ↔
      (in_reclaimed_set = true ∨
       ∃ r, row = some r ∧
         ((r.terminal = true ∧ terminal_cleanup_ok = some true) ∨
          (r.terminal = false ∧
           r.phase = Phase.Paused ∧
           r.durable_snapshot.isSome = true ∧
           all_vms_reclaimed = true ∧
           all_slots_closed_and_reclaimed = true)))

/-- Exact exhaustive 3-way classification of `reconcile_dispatched_post_commit_action`:
- `ResumePostCommitUnload` iff `status ∈ {Dispatched, OutcomeUnknown}`, `sandbox_terminal = false`,
  `capture_commit = some Registered`, `has_committed_expectation = true`,
  `capture_action_matched = true`, and either `(StopVm ∧ phase = Pausing)` or
  `((CleanupVm ∨ CleanupSlot) ∧ phase = Paused)`;
- `ResumeTerminalCleanup` iff `status ∈ {Dispatched, OutcomeUnknown}`, `sandbox_terminal = true`,
  `phase ∈ {Revoking, Destroyed}`, `terminal_cleanup_matched = true`, and
  `cmd ∈ {CleanupVm, CleanupSlot}`;
- `Reject` in every other case (strictly forbidding pre-commit `StopVm`, `FreezeVm`,
  `SealSnapshot`, `CommitSnapshot`, and all startup/fence commands). -/
@[qedup.spec id := "reconcile_dispatched_post_commit_action_exhaustive", root := "sandproof_controller_service::application::coordinator::execution::reconcile_dispatched_post_commit_action"]
def ReconcileDispatchedPostCommitActionExhaustive : Prop :=
  ∀ (cmd : Command) (status : Option EffectStatus) (phase : Phase) (sandbox_terminal : Bool)
    (capture_commit : Option sandbox_controller_core.capture.CaptureCommit)
    (has_committed_expectation capture_action_matched terminal_cleanup_matched : Bool),
    let uncertain :=
      status = some EffectStatus.Dispatched ∨ status = some EffectStatus.OutcomeUnknown
    let is_stop := ∃ s e g v, cmd = Command.StopVm s e g v
    let is_cleanup :=
      (∃ s g v, cmd = Command.CleanupVm s g v) ∨ (∃ s g sl, cmd = Command.CleanupSlot s g sl)
    let post_commit_ok :=
      uncertain ∧
      sandbox_terminal = false ∧
      capture_commit = some sandbox_controller_core.capture.CaptureCommit.Registered ∧
      has_committed_expectation = true ∧
      capture_action_matched = true ∧
      ((is_stop ∧ phase = Phase.Pausing) ∨ (is_cleanup ∧ phase = Phase.Paused))
    let terminal_ok :=
      uncertain ∧
      sandbox_terminal = true ∧
      (phase = Phase.Revoking ∨ phase = Phase.Destroyed) ∧
      terminal_cleanup_matched = true ∧
      is_cleanup
    (reconcile_dispatched_post_commit_action cmd status phase sandbox_terminal capture_commit
        has_committed_expectation capture_action_matched terminal_cleanup_matched =
        ok DispatchedRecoveryAction.ResumePostCommitUnload ↔ post_commit_ok) ∧
    (reconcile_dispatched_post_commit_action cmd status phase sandbox_terminal capture_commit
        has_committed_expectation capture_action_matched terminal_cleanup_matched =
        ok DispatchedRecoveryAction.ResumeTerminalCleanup ↔ terminal_ok) ∧
    (reconcile_dispatched_post_commit_action cmd status phase sandbox_terminal capture_commit
        has_committed_expectation capture_action_matched terminal_cleanup_matched =
        ok DispatchedRecoveryAction.Reject ↔ (¬post_commit_ok ∧ ¬terminal_ok))

/-- Exact `↔` for `host_slot_requires_launch_options`: startup host inventory supplies
original controller launch options iff the durable slot is `Occupied` or `Releasing`
(covering the crash window after durable `BeginRelease` and before physical release)
and the physical host slot is still `some Occupied`. -/
@[qedup.spec id := "host_slot_requires_launch_options_iff", root := "sandproof_controller_service::application::coordinator::recovery::host_slot_requires_launch_options"]
def HostSlotRequiresLaunchOptionsIff : Prop :=
  ∀ (durable_phase : sandbox_controller_core.maintenance.slots.HostSlotPhase)
    (observed_phase : Option sandbox_controller_core.maintenance.slots.HostSlotPhase),
    host_slot_requires_launch_options durable_phase observed_phase = ok true ↔
      ((durable_phase = sandbox_controller_core.maintenance.slots.HostSlotPhase.Occupied ∨
        durable_phase = sandbox_controller_core.maintenance.slots.HostSlotPhase.Releasing) ∧
       observed_phase = some sandbox_controller_core.maintenance.slots.HostSlotPhase.Occupied)

end Proofs.Units.ControllerService.CoordinatorFlow
