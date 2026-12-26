import Qedup
import Aeneas
import Extracted.SandproofControllerService.Types
import Extracted.SandproofControllerService.Funs

namespace Proofs.Units.ControllerService.StartupInventory

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.host_contract
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots
open Extracted.SandproofControllerService.startup_inventory

/-- Exact bidirectional characterization of `host_slot_contexts_equal`:
returns `ok true` iff every field of `HostSlotContext` matches identically. -/
@[qedup.spec id := "host_slot_contexts_equal_iff", root := "sandproof_controller_service::startup_inventory::host_slot_contexts_equal"]
def HostSlotContextsEqualIff : Prop :=
  ∀ (lhs rhs : HostSlotContext),
    host_slot_contexts_equal lhs rhs = ok true ↔ lhs = rhs

/-- Exact exhaustive 2-way classification of `classify_slot_record_uniqueness`. -/
@[qedup.spec id := "classify_slot_record_uniqueness_exhaustive", root := "sandproof_controller_service::startup_inventory::classify_slot_record_uniqueness"]
def ClassifySlotRecordUniquenessExhaustive : Prop :=
  ∀ (position_is_new vm_id_is_new : Bool),
    (classify_slot_record_uniqueness position_is_new vm_id_is_new =
        ok SlotRecordUniqueness.Unique ↔
      (position_is_new = true ∧ vm_id_is_new = true)) ∧
    (classify_slot_record_uniqueness position_is_new vm_id_is_new =
        ok SlotRecordUniqueness.DuplicatePositionOrVmId ↔
      (position_is_new = false ∨ vm_id_is_new = false))

/-- Exact exhaustive 2-way classification of `classify_observed_slot_ownership`. -/
@[qedup.spec id := "classify_observed_slot_ownership_exhaustive", root := "sandproof_controller_service::startup_inventory::classify_observed_slot_ownership"]
def ClassifyObservedSlotOwnershipExhaustive : Prop :=
  ∀ (has_durable_position : Bool),
    (classify_observed_slot_ownership has_durable_position =
        ok ObservedSlotOwnership.MatchedDurable ↔
      has_durable_position = true) ∧
    (classify_observed_slot_ownership has_durable_position =
        ok ObservedSlotOwnership.OrphanObserved ↔
      has_durable_position = false)

/-- Exact 10-way exhaustive classification of `audit_host_slot_context_pair`:
admits exactly the 6 legal WAL lag shapes (`(Occupied, none)`, `(Occupied, some (prior, Free))`,
`(Occupied, some (durable, Occupied))`, `(Releasing, some (durable, Occupied))`,
`(Releasing, some (durable, Releasing | Free))`, `(Free, some (durable, Free))`) and classifies
every invalid input into its exact rejection variant. -/
@[qedup.spec id := "audit_host_slot_context_pair_exhaustive", root := "sandproof_controller_service::startup_inventory::audit_host_slot_context_pair"]
def AuditHostSlotContextPairExhaustive : Prop :=
  ∀ (durable : HostSlotContext) (durable_phase : HostSlotPhase)
    (observed : Option (HostSlotContext × HostSlotPhase)) (can_install : Bool),
    let admitFresh :=
      durable_phase = HostSlotPhase.Occupied ∧ observed = none ∧
      durable.expected_previous = none ∧ can_install = true
    let admitRebind :=
      ∃ prior,
        durable_phase = HostSlotPhase.Occupied ∧
        observed = some (prior, HostSlotPhase.Free) ∧
        durable.position = prior.position ∧
        durable.expected_previous = some prior.binding.vm ∧
        prior.binding.vm.val < durable.binding.vm.val ∧
        can_install = true
    let admitExact :=
      durable_phase = HostSlotPhase.Occupied ∧
      observed = some (durable, HostSlotPhase.Occupied)
    let admitRelOcc :=
      durable_phase = HostSlotPhase.Releasing ∧
      observed = some (durable, HostSlotPhase.Occupied)
    let admitRelRet :=
      ∃ op,
        durable_phase = HostSlotPhase.Releasing ∧
        (op = HostSlotPhase.Releasing ∨ op = HostSlotPhase.Free) ∧
        observed = some (durable, op)
    let admitFree :=
      durable_phase = HostSlotPhase.Free ∧
      observed = some (durable, HostSlotPhase.Free)
    let rejectMismatch :=
      (durable_phase = HostSlotPhase.Occupied ∧ observed = none ∧
        durable.expected_previous.isSome = true) ∨
      (∃ prior,
        durable_phase = HostSlotPhase.Occupied ∧
        observed = some (prior, HostSlotPhase.Free) ∧
        (durable.position ≠ prior.position ∨
         durable.expected_previous ≠ some prior.binding.vm)) ∨
      (∃ current,
        durable_phase = HostSlotPhase.Occupied ∧
        observed = some (current, HostSlotPhase.Occupied) ∧
        durable ≠ current) ∨
      (∃ current,
        durable_phase = HostSlotPhase.Releasing ∧
        observed = some (current, HostSlotPhase.Occupied) ∧
        durable ≠ current) ∨
      (∃ current op,
        durable_phase = HostSlotPhase.Releasing ∧
        (op = HostSlotPhase.Releasing ∨ op = HostSlotPhase.Free) ∧
        observed = some (current, op) ∧
        durable ≠ current) ∨
      (∃ current,
        durable_phase = HostSlotPhase.Free ∧
        observed = some (current, HostSlotPhase.Free) ∧
        durable ≠ current)
    let rejectNonMono :=
      ∃ prior,
        durable_phase = HostSlotPhase.Occupied ∧
        observed = some (prior, HostSlotPhase.Free) ∧
        durable.position = prior.position ∧
        durable.expected_previous = some prior.binding.vm ∧
        durable.binding.vm.val ≤ prior.binding.vm.val
    let rejectInstall :=
      (durable_phase = HostSlotPhase.Occupied ∧ observed = none ∧
        durable.expected_previous = none ∧ can_install = false) ∨
      (∃ prior,
        durable_phase = HostSlotPhase.Occupied ∧
        observed = some (prior, HostSlotPhase.Free) ∧
        durable.position = prior.position ∧
        durable.expected_previous = some prior.binding.vm ∧
        prior.binding.vm.val < durable.binding.vm.val ∧
        can_install = false)
    let rejectPhaseLag :=
      (∃ current,
        durable_phase = HostSlotPhase.Occupied ∧
        observed = some (current, HostSlotPhase.Releasing)) ∨
      (durable_phase = HostSlotPhase.Releasing ∧ observed = none) ∨
      (durable_phase = HostSlotPhase.Free ∧ observed = none) ∨
      (∃ current,
        durable_phase = HostSlotPhase.Free ∧
        (observed = some (current, HostSlotPhase.Occupied) ∨
         observed = some (current, HostSlotPhase.Releasing)))
    let res := audit_host_slot_context_pair durable durable_phase observed can_install
    (res = ok ContextPairAdmission.AdmitFreshInstall ↔ admitFresh) ∧
    (res = ok ContextPairAdmission.AdmitRebindAfterFree ↔ admitRebind) ∧
    (res = ok ContextPairAdmission.AdmitExactMatch ↔ admitExact) ∧
    (res = ok ContextPairAdmission.AdmitReleaseLagOccupied ↔ admitRelOcc) ∧
    (res = ok ContextPairAdmission.AdmitReleaseLagRetiring ↔ admitRelRet) ∧
    (res = ok ContextPairAdmission.AdmitFreeTombstone ↔ admitFree) ∧
    (res = ok ContextPairAdmission.RejectBindingMismatch ↔ rejectMismatch) ∧
    (res = ok ContextPairAdmission.RejectNonMonotoneVmId ↔ rejectNonMono) ∧
    (res = ok ContextPairAdmission.RejectInstallForbidden ↔ rejectInstall) ∧
    (res = ok ContextPairAdmission.RejectInvalidPhaseLag ↔ rejectPhaseLag)

/-- Strict rejection guarantees for `audit_host_slot_context_pair`: non-monotone VM IDs,
mismatched rebind positions, mismatched contexts, and forbidden installs never admit. -/
@[qedup.spec id := "audit_host_slot_context_pair_rejects_non_monotone_and_mismatch", root := "sandproof_controller_service::startup_inventory::audit_host_slot_context_pair"]
def AuditHostSlotContextPairRejectsNonMonotoneAndMismatch : Prop :=
  (∀ (durable prior : HostSlotContext) (can_install : Bool),
    durable.position = prior.position →
    durable.expected_previous = some prior.binding.vm →
    durable.binding.vm.val ≤ prior.binding.vm.val →
    audit_host_slot_context_pair durable HostSlotPhase.Occupied
      (some (prior, HostSlotPhase.Free)) can_install =
      ok ContextPairAdmission.RejectNonMonotoneVmId) ∧
  (∀ (durable prior : HostSlotContext) (can_install : Bool),
    durable.position ≠ prior.position →
    audit_host_slot_context_pair durable HostSlotPhase.Occupied
      (some (prior, HostSlotPhase.Free)) can_install =
      ok ContextPairAdmission.RejectBindingMismatch) ∧
  (∀ (durable current : HostSlotContext) (durable_phase obs_phase : HostSlotPhase)
    (can_install : Bool),
    durable ≠ current →
    ((durable_phase = HostSlotPhase.Occupied ∧ obs_phase = HostSlotPhase.Occupied) ∨
     durable_phase = HostSlotPhase.Releasing ∨
     (durable_phase = HostSlotPhase.Free ∧ obs_phase = HostSlotPhase.Free)) →
    audit_host_slot_context_pair durable durable_phase (some (current, obs_phase)) can_install =
      ok ContextPairAdmission.RejectBindingMismatch) ∧
  (∀ (durable : HostSlotContext),
    durable.expected_previous = none →
    audit_host_slot_context_pair durable HostSlotPhase.Occupied none false =
      ok ContextPairAdmission.RejectInstallForbidden)

/-- Exact exhaustive 2-way classification of `startup_slot_launch_action`:
includes original launch options iff durable phase is `Occupied | Releasing` and
physical host phase is `some Occupied`; skips in every other case. -/
@[qedup.spec id := "startup_slot_launch_action_exhaustive", root := "sandproof_controller_service::startup_inventory::startup_slot_launch_action"]
def StartupSlotLaunchActionExhaustive : Prop :=
  ∀ (durable_phase : HostSlotPhase) (observed_phase : Option HostSlotPhase),
    (startup_slot_launch_action durable_phase observed_phase =
        ok StartupSlotLaunchAction.IncludeLaunchOptions ↔
      ((durable_phase = HostSlotPhase.Occupied ∨ durable_phase = HostSlotPhase.Releasing) ∧
       observed_phase = some HostSlotPhase.Occupied)) ∧
    (startup_slot_launch_action durable_phase observed_phase =
        ok StartupSlotLaunchAction.SkipSlot ↔
      (durable_phase = HostSlotPhase.Free ∨ observed_phase ≠ some HostSlotPhase.Occupied))

/-- Exact 10-way exhaustive classification of `audit_observed_slot_state`, preserving the
exact rejection ordering of `sandproof-server`'s cold-start host slot audit. -/
@[qedup.spec id := "audit_observed_slot_state_exhaustive", root := "sandproof_controller_service::startup_inventory::audit_observed_slot_state"]
def AuditObservedSlotStateExhaustive : Prop :=
  ∀ (input : ObservedSlotAuditInput),
    let helper := input.helper_pending = true
    let procAbsent := input.process_state = ObservedProcessState.Absent
    let procLive := input.process_state = ObservedProcessState.LiveOrUnknown
    let anyRes :=
      input.resources.has_network = true ∨
      input.resources.has_disk = true ∨
      input.resources.has_cgroup = true
    let failedPrep :=
      (input.prepare_flags.aborted_unlaunched = true ∨
       input.prepare_flags.failed_prepare_reclaimed = true) ∧
      ((input.prepare_flags.aborted_unlaunched = true ∧ ¬procAbsent) ∨ anyRes)
    let claimGate :=
      input.claim_present = true ∧ procAbsent ∧
      input.prepare_flags.aborted_unlaunched = false
    let claimReject :=
      claimGate ∧
      (input.sandbox_phase = Phase.Destroyed ∨
       input.uncertain_prepare = UncertainPrepareStatus.Absent)
    let claimQuery :=
      claimGate ∧
      input.sandbox_phase ≠ Phase.Destroyed ∧
      input.uncertain_prepare = UncertainPrepareStatus.NotQueried
    let vmIdBad := ∃ vm, input.vm_record = some vm ∧ vm.identity_matches = false
    let vmRecBad :=
      ∃ vm, input.vm_record = some vm ∧ vm.identity_matches = true ∧
        vm.reclaimed = true ∧ (anyRes ∨ procLive)
    let netIdBad := ∃ net, input.network_record = some net ∧ net.identity_matches = false
    let netRecBad :=
      ∃ net, input.network_record = some net ∧ net.identity_matches = true ∧
        net.reclaimed = true ∧ input.resources.has_network = true
    let destLive := input.sandbox_phase = Phase.Destroyed ∧ procLive
    let helperBypassClaim := helper
    let res := audit_observed_slot_state input
    (res = ok ObservedSlotAuditAction.AcceptHelperPending ↔
      (helper ∧ ¬failedPrep ∧ ¬vmIdBad ∧ ¬vmRecBad ∧ ¬netIdBad ∧ ¬netRecBad)) ∧
    (res = ok ObservedSlotAuditAction.RejectFailedPrepareResidue ↔ failedPrep) ∧
    (res = ok ObservedSlotAuditAction.RejectClaimWithoutProcess ↔
      (¬helperBypassClaim ∧ ¬failedPrep ∧ claimReject)) ∧
    (res = ok ObservedSlotAuditAction.RequireCurrentUncertainPrepare ↔
      (¬helperBypassClaim ∧ ¬failedPrep ∧ claimQuery)) ∧
    (res = ok ObservedSlotAuditAction.RejectVmIdentityMismatch ↔
      (¬failedPrep ∧ (helperBypassClaim ∨ (¬claimReject ∧ ¬claimQuery)) ∧ vmIdBad)) ∧
    (res = ok ObservedSlotAuditAction.RejectReclaimedVmResidue ↔
      (¬failedPrep ∧ (helperBypassClaim ∨ (¬claimReject ∧ ¬claimQuery)) ∧ ¬vmIdBad ∧ vmRecBad)) ∧
    (res = ok ObservedSlotAuditAction.RejectNetworkIdentityMismatch ↔
      (¬failedPrep ∧ (helperBypassClaim ∨ (¬claimReject ∧ ¬claimQuery)) ∧
       ¬vmIdBad ∧ ¬vmRecBad ∧ netIdBad)) ∧
    (res = ok ObservedSlotAuditAction.RejectReclaimedNetworkResidue ↔
      (¬failedPrep ∧ (helperBypassClaim ∨ (¬claimReject ∧ ¬claimQuery)) ∧
       ¬vmIdBad ∧ ¬vmRecBad ∧ ¬netIdBad ∧ netRecBad)) ∧
    (res = ok ObservedSlotAuditAction.RejectDestroyedLiveVm ↔
      (¬helper ∧ ¬failedPrep ∧ ¬claimReject ∧ ¬claimQuery ∧ ¬vmIdBad ∧ ¬vmRecBad ∧
       ¬netIdBad ∧ ¬netRecBad ∧ destLive)) ∧
    (res = ok ObservedSlotAuditAction.Accept ↔
      (¬helper ∧ ¬failedPrep ∧ ¬claimReject ∧ ¬claimQuery ∧ ¬vmIdBad ∧ ¬vmRecBad ∧
       ¬netIdBad ∧ ¬netRecBad ∧ ¬destLive))

/-- Once `uncertain_prepare` has been resolved to `Matched` or `Absent`,
`audit_observed_slot_state` never requests another journal query. -/
@[qedup.spec id := "audit_observed_slot_state_lazy_query_resolves", root := "sandproof_controller_service::startup_inventory::audit_observed_slot_state"]
def AuditObservedSlotStateLazyQueryResolves : Prop :=
  ∀ (input : ObservedSlotAuditInput),
    (input.uncertain_prepare ≠ UncertainPrepareStatus.NotQueried →
      audit_observed_slot_state input ≠ ok ObservedSlotAuditAction.RequireCurrentUncertainPrepare) ∧
    (audit_observed_slot_state input = ok ObservedSlotAuditAction.RequireCurrentUncertainPrepare →
      input.helper_pending = false ∧
      input.claim_present = true ∧
      input.process_state = ObservedProcessState.Absent ∧
      input.prepare_flags.aborted_unlaunched = false ∧
      input.sandbox_phase ≠ Phase.Destroyed ∧
      input.uncertain_prepare = UncertainPrepareStatus.NotQueried)

/-- Accepting an observed slot (`Accept` or `AcceptHelperPending`) always guarantees absence of
failed-prepare residue, reclaimed VM/network residue, and VM/network identity mismatches;
`Accept` additionally guarantees `helper_pending = false`, no destroyed live VM, and matched
uncertain prepare when a claim lacks a process. -/
@[qedup.spec id := "audit_observed_slot_state_guards_destroyed_and_reclaimed", root := "sandproof_controller_service::startup_inventory::audit_observed_slot_state"]
def AuditObservedSlotStateGuardsDestroyedAndReclaimed : Prop :=
  ∀ (input : ObservedSlotAuditInput),
    let anyRes :=
      input.resources.has_network = true ∨
      input.resources.has_disk = true ∨
      input.resources.has_cgroup = true
    (audit_observed_slot_state input = ok ObservedSlotAuditAction.Accept →
      input.helper_pending = false ∧
      ¬((input.prepare_flags.aborted_unlaunched = true ∨
         input.prepare_flags.failed_prepare_reclaimed = true) ∧
        ((input.prepare_flags.aborted_unlaunched = true ∧
          input.process_state ≠ ObservedProcessState.Absent) ∨ anyRes)) ∧
      ¬(input.sandbox_phase = Phase.Destroyed ∧
        input.process_state = ObservedProcessState.LiveOrUnknown) ∧
      (∀ vm, input.vm_record = some vm →
        vm.identity_matches = true ∧
        (vm.reclaimed = true →
          ¬anyRes ∧ input.process_state ≠ ObservedProcessState.LiveOrUnknown)) ∧
      (∀ net, input.network_record = some net →
        net.identity_matches = true ∧
        (net.reclaimed = true → input.resources.has_network = false)) ∧
      ((input.claim_present = true ∧
        input.process_state = ObservedProcessState.Absent ∧
        input.prepare_flags.aborted_unlaunched = false) →
        input.sandbox_phase ≠ Phase.Destroyed ∧
        input.uncertain_prepare = UncertainPrepareStatus.Matched)) ∧
    (audit_observed_slot_state input = ok ObservedSlotAuditAction.AcceptHelperPending →
      input.helper_pending = true ∧
      ¬((input.prepare_flags.aborted_unlaunched = true ∨
         input.prepare_flags.failed_prepare_reclaimed = true) ∧
        ((input.prepare_flags.aborted_unlaunched = true ∧
          input.process_state ≠ ObservedProcessState.Absent) ∨ anyRes)) ∧
      (∀ vm, input.vm_record = some vm →
        vm.identity_matches = true ∧
        (vm.reclaimed = true →
          ¬anyRes ∧ input.process_state ≠ ObservedProcessState.LiveOrUnknown)) ∧
      (∀ net, input.network_record = some net →
        net.identity_matches = true ∧
        (net.reclaimed = true → input.resources.has_network = false)))

end Proofs.Units.ControllerService.StartupInventory
