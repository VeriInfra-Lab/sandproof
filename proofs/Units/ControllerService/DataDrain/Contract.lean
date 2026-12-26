import Qedup
import Aeneas
import Extracted.SandproofControllerService.Types
import Extracted.SandproofControllerService.Funs

namespace Proofs.Units.ControllerService.DataDrain

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.application.data_drain
open Extracted.SandproofControllerService.application.coordinator.lifecycle_intent
open Extracted.SandproofControllerService.application.coordinator.lifecycle_unload
open Extracted.SandproofControllerService.application.coordinator.execution
open Extracted.SandproofControllerService.application.coordinator.data_access

/-- Local route pins are dropped iff the coordinator holds the sole remaining `Arc` (`strong_count = 1`),
and a lease is `drained` iff routes are dropped AND exit was not marked `unknown`. -/
@[qedup.spec id := "lease_drained_iff", root := "sandproof_controller_service::application::data_drain::lease_drained"]
def LeaseDrainedIff : Prop :=
  ∀ (strong_count : Std.Usize) (unknown : Bool),
    lease_drained strong_count unknown = ok true ↔
      (strong_count = 1#usize ∧ unknown = false)

/-- Any live data pin (`strong_count ≠ 1`) or unknown exit (`unknown = true`) is NEVER drained. -/
@[qedup.spec id := "lease_live_or_unknown_never_drained", root := "sandproof_controller_service::application::data_drain::lease_drained"]
def LeaseLiveOrUnknownNeverDrained : Prop :=
  ∀ (strong_count : Std.Usize) (unknown : Bool),
    (strong_count ≠ 1#usize → lease_drained strong_count unknown = ok false) ∧
    (unknown = true → lease_drained strong_count true = ok false)

/-- Branch/restored data pins require revoked watch, zero live receivers, sole lease pin,
and a known (non-unknown) exit. -/
@[qedup.spec id := "pin_drained_iff", root := "sandproof_controller_service::application::data_drain::pin_drained"]
def PinDrainedIff : Prop :=
  ∀ (revoked : Bool) (receiver_count strong_count : Std.Usize) (unknown : Bool),
    pin_drained revoked receiver_count strong_count unknown = ok true ↔
      (revoked = true ∧ receiver_count = 0#usize ∧ strong_count = 1#usize ∧ unknown = false)

/-- Access-ending lifecycle operations (`Unload` / `Destroy`) revoke the target sandbox on
current commit, broadcast `All` on `CommitUncertain`, and return `None` on non-current commits,
`none` sandbox, or `Rejected`; non-access-ending operations never spuriously revoke data leases. -/
@[qedup.spec id := "decide_data_revocation_guards", root := "sandproof_controller_service::application::coordinator::lifecycle_intent::decide_data_revocation"]
def DecideDataRevocationGuards : Prop :=
  (∀ (outcome : RecordCommitOutcome),
    decide_data_revocation LifecycleOpAccessEffect.KeepsAccess outcome = ok DataRevocation.None) ∧
  (∀ (sid : sandbox_controller_core.ids.SandboxId),
    decide_data_revocation LifecycleOpAccessEffect.EndsAccess
      (RecordCommitOutcome.Committed true (some sid)) = ok (DataRevocation.Sandbox sid)) ∧
  (decide_data_revocation LifecycleOpAccessEffect.EndsAccess
    (RecordCommitOutcome.Committed true none) = ok DataRevocation.None) ∧
  (∀ (sid : Option sandbox_controller_core.ids.SandboxId),
    decide_data_revocation LifecycleOpAccessEffect.EndsAccess
      (RecordCommitOutcome.Committed false sid) = ok DataRevocation.None) ∧
  (decide_data_revocation LifecycleOpAccessEffect.EndsAccess
    RecordCommitOutcome.CommitUncertain = ok DataRevocation.All) ∧
  (decide_data_revocation LifecycleOpAccessEffect.EndsAccess
    RecordCommitOutcome.Rejected = ok DataRevocation.None)

/-- Full bidirectional characterization of `renew_requires_revocation` (both `ok true` and
`ok false`): immediate data-lease revocation triggers iff either the committed current renewal's
effective end is at or past `now_ms`, OR `CommitUncertain` occurs on a pre-existing live current
shortening-to-expired lease. -/
@[qedup.spec id := "renew_requires_revocation_guards", root := "sandproof_controller_service::application::coordinator::lifecycle_intent::renew_requires_revocation"]
def RenewRequiresRevocationGuards : Prop :=
  ∀ (committed_current : Bool) (eff_end now_ms : Std.I64)
    (uncertain before_cur before_term short_exp : Bool),
    (renew_requires_revocation committed_current eff_end now_ms
        uncertain before_cur before_term short_exp = ok true ↔
      ((committed_current = true ∧ eff_end.val ≤ now_ms.val) ∨
       (uncertain = true ∧ before_cur = true ∧ before_term = false ∧ short_exp = true))) ∧
    (renew_requires_revocation committed_current eff_end now_ms
        uncertain before_cur before_term short_exp = ok false ↔
      ¬((committed_current = true ∧ eff_end.val ≤ now_ms.val) ∨
        (uncertain = true ∧ before_cur = true ∧ before_term = false ∧ short_exp = true)))

/-- **Pre-Freeze Drain Gate (`Unload` → `FreezeVm`)**:
When `phase = Phase.Pausing`, `decide_pre_freeze_drain` permits `ProceedToFreeze` iff
ALL local watch channels are revoked with zero receivers, any local `DataLease` has dropped
all live pins (`strong_count = 1`), all branch data pins are drained, the host data gate
reports drained, and post-host re-locking confirms the host slot context is unchanged and
branch pins remain drained. Any in-flight writer strictly blocks with `BlockBusy`. -/
@[qedup.spec id := "decide_pre_freeze_drain_iff", root := "sandproof_controller_service::application::coordinator::lifecycle_unload::decide_pre_freeze_drain"]
def DecidePreFreezeDrainIff : Prop :=
  ∀ (watches_ok : Bool) (lease_sc : Option Std.Usize)
    (branches_ok host_ok ctx_ok branches_still_ok : Bool),
    decide_pre_freeze_drain sandbox_controller_core.model.Phase.Pausing
      watches_ok lease_sc branches_ok host_ok ctx_ok branches_still_ok =
      ok UnloadDrainDecision.ProceedToFreeze ↔
      (watches_ok = true ∧
       (match lease_sc with | none => True | some sc => sc = 1#usize) ∧
       branches_ok = true ∧
       host_ok = true ∧
       ctx_ok = true ∧
       branches_still_ok = true)

/-- An active local writer (`lease_sc = some sc` with `sc ≠ 1`), live watch receiver,
undrained branch pin, or undrained host gate strictly blocks `Unload` from entering Freeze. -/
@[qedup.spec id := "decide_pre_freeze_drain_blocks_inflight_writer", root := "sandproof_controller_service::application::coordinator::lifecycle_unload::decide_pre_freeze_drain"]
def DecidePreFreezeDrainBlocksInflightWriter : Prop :=
  ∀ (sc : Std.Usize) (watches_ok branches_ok host_ok ctx_ok branches_still_ok : Bool),
    sc ≠ 1#usize →
    decide_pre_freeze_drain sandbox_controller_core.model.Phase.Pausing
      watches_ok (some sc) branches_ok host_ok ctx_ok branches_still_ok =
      ok UnloadDrainDecision.BlockBusy

/-- Slot release requires reclaimed resources, revoked/empty local watches, dropped local pins,
unpinned release, AND either a known clean in-memory lease exit (`some 1#usize, false`) OR
explicit host-side route-drain confirmation (`host_ok = true`). In particular, when `lease_sc = none`
(e.g., after controller restart when the in-memory `DataLease` is absent) or `unk = true`,
`host_ok = true` is strictly required. -/
@[qedup.spec id := "permits_slot_release_drain_requires_host_on_unknown", root := "sandproof_controller_service::application::coordinator::execution::permits_slot_release_drain"]
def PermitsSlotReleaseDrainRequiresHostOnUnknown : Prop :=
  (∀ (res_ok watches_ok unk pinned : Bool),
    permits_slot_release_drain res_ok watches_ok none unk false pinned = ok false) ∧
  (∀ (res_ok watches_ok : Bool) (sc : Std.Usize) (pinned : Bool),
    permits_slot_release_drain res_ok watches_ok (some sc) true false pinned = ok false) ∧
  (∀ (res_ok watches_ok : Bool) (lease_sc : Option Std.Usize) (unk host_ok : Bool),
    permits_slot_release_drain res_ok watches_ok lease_sc unk host_ok true = ok false) ∧
  (∀ (res_ok watches_ok : Bool) (lease_sc : Option Std.Usize) (unk host_ok pinned : Bool),
    permits_slot_release_drain res_ok watches_ok lease_sc unk host_ok pinned = ok true ↔
      (res_ok = true ∧ watches_ok = true ∧ pinned = false ∧
       match lease_sc with
       | none => host_ok = true
       | some sc => sc = 1#usize ∧ (unk = false ∨ host_ok = true)))

/-- Once a permit is revoked, checkpoint ingress is closed, the sandbox is terminal, or the
sandbox leaves `Running` (e.g., enters `Pausing` / `Paused`), `spawn_data_relay` strictly rejects
any new data relay. -/
@[qedup.spec id := "permits_relay_spawn_rejects_revoked_or_non_running", root := "sandproof_controller_service::application::coordinator::data_access::permits_relay_spawn"]
def PermitsRelaySpawnRejectsRevokedOrNonRunning : Prop :=
  ∀ (revoked ingress_closed : Bool) (phase : sandbox_controller_core.model.Phase)
    (record_terminal : Bool)
    (rec_vm : Option sandbox_controller_core.ids.VmId) (tgt_vm : sandbox_controller_core.ids.VmId)
    (rec_gen tgt_gen : Std.U64),
    permits_relay_spawn revoked ingress_closed phase record_terminal rec_vm tgt_vm rec_gen tgt_gen =
      ok true ↔
      (revoked = false ∧
       ingress_closed = false ∧
       phase = sandbox_controller_core.model.Phase.Running ∧
       record_terminal = false ∧
       rec_vm = some tgt_vm ∧
       rec_gen = tgt_gen)

end Proofs.Units.ControllerService.DataDrain
