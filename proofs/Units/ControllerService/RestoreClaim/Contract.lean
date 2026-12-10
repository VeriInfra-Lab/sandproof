import Qedup
import Aeneas
import Extracted.SandproofControllerService.Types
import Extracted.SandproofControllerService.Funs

namespace Proofs.Units.ControllerService.RestoreClaim

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.sandbox_controller_core.ids
open Extracted.SandproofControllerService.sandbox_controller_core.request
open Extracted.SandproofControllerService.controller.lifecycle_inbox.model
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.restore

/-- Without `material_use`, no action may claim activation. -/
@[qedup.spec id := "decide_activation_claim_rejects_without_material_use", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::restore::decide_activation_claim"]
def DecideActivationClaimRejectsWithoutMaterialUse : Prop :=
  ∀ (claim : RestoreClaim) (action : sandproof_protocol.WorkAction EffectId),
    claim.material_use = false →
    decide_activation_claim claim action = ok ActivationClaimDecision.Reject

/-- The first `ActivateVm` action on an eligible restore claim records the write-once activation. -/
@[qedup.spec id := "decide_activation_claim_records_first_activation", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::restore::decide_activation_claim"]
def DecideActivationClaimRecordsFirstActivation : Prop :=
  ∀ (claim : RestoreClaim) (action : sandproof_protocol.WorkAction EffectId)
    (s : SandboxId) (e g : Std.U64) (v : VmId),
    claim.material_use = true →
    action.command.logical.command = Command.ActivateVm s e g v →
    claim.activation = none →
    decide_activation_claim claim action = ok ActivationClaimDecision.RecordNew

/-- Replaying the exact same `ActivateVm` action that already holds the write-once claim is idempotent. -/
@[qedup.spec id := "decide_activation_claim_allows_same_replay", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::restore::decide_activation_claim"]
def DecideActivationClaimAllowsSameReplay : Prop :=
  ∀ (claim : RestoreClaim) (action : sandproof_protocol.WorkAction EffectId)
    (s : SandboxId) (e g : Std.U64) (v : VmId),
    claim.material_use = true →
    action.command.logical.command = Command.ActivateVm s e g v →
    claim.activation = some action →
    decide_activation_claim claim action = ok ActivationClaimDecision.AllowExisting

/-- M2 write-once barrier: once a restore claim records an `ActivateVm` action, any distinct
`ActivateVm` action is rejected (prevents duplicate restore / split-brain execution). -/
@[qedup.spec id := "decide_activation_claim_write_once_barrier", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::restore::decide_activation_claim"]
def DecideActivationClaimWriteOnceBarrier : Prop :=
  ∀ (claim : RestoreClaim) (orig action : sandproof_protocol.WorkAction EffectId)
    (s : SandboxId) (e g : Std.U64) (v : VmId),
    claim.material_use = true →
    action.command.logical.command = Command.ActivateVm s e g v →
    claim.activation = some orig →
    orig ≠ action →
    decide_activation_claim claim action = ok ActivationClaimDecision.Reject

/-- M2 reload guard: `permits_resume_claim` rejects any claim that already has an activation,
lacks `material_use`, targets a terminal sandbox, or is not in `Phase.Paused`. -/
@[qedup.spec id := "permits_resume_claim_rejects_reloaded_or_ineligible", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::restore::permits_resume_claim"]
def PermitsResumeClaimRejectsReloadedOrIneligible : Prop :=
  ∀ (claim : RestoreClaim) (request : ResumeRequest) (row : SandboxRecord)
    (target_snapshot : Option RestoreSource),
    (claim.activation ≠ none ∨ claim.material_use = false ∨ row.terminal = true ∨ row.phase ≠ Phase.Paused) →
    permits_resume_claim claim request row target_snapshot = ok false

/-- M3 mutual exclusion: `permits_new_restore_record` rejects admitting a new restore claim
whenever retirement has already started or the lifecycle work state is non-current/terminal. -/
@[qedup.spec id := "permits_new_restore_record_forbids_retired", root := "sandproof_controller_service::controller::lifecycle_inbox::source_work::restore::permits_new_restore_record"]
def PermitsNewRestoreRecordForbidsRetired : Prop :=
  ∀ (record : SourceWorkRecord) (state : LifecycleWorkState)
    (session_inc : Option sandproof_protocol.lifecycle.identity.IncarnationId)
    (source_inc target_inc : sandproof_protocol.lifecycle.identity.IncarnationId),
    (record.retirement ≠ none ∨ state.current = false ∨ state.terminal = true) →
    permits_new_restore_record record state session_inc source_inc target_inc = ok false

end Proofs.Units.ControllerService.RestoreClaim
