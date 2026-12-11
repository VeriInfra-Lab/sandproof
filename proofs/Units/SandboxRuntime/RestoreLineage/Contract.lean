import Qedup
import Aeneas
import Extracted.SandboxRuntime.Types
import Extracted.SandboxRuntime.Funs

namespace Proofs.Units.SandboxRuntime.RestoreLineage

open Aeneas Aeneas.Std Result
open Extracted.SandboxRuntime
open Extracted.SandboxRuntime.snapshot_policy
open Extracted.SandboxRuntime.linux.snapshot_restore
open Extracted.SandboxRuntime.linux.snapshot.diff
open Extracted.SandboxRuntime.linux.snapshot.request_end

/-- `restore_intent_valid` enforces version 1, exact resource id, runtime config, manifest digest,
work digest, and boot-plan compatibility; any single mismatch is rejected. -/
@[qedup.spec id := "restore_intent_valid_iff", root := "sandbox_runtime::linux::snapshot_restore::restore_intent_valid"]
def RestoreIntentValidIff : Prop :=
  ∀ (version : Std.U32)
    (same_id same_cfg same_man same_work boot_ok : Bool),
    restore_intent_valid version same_id same_cfg same_man same_work boot_ok = ok true ↔
      (version = 1#u32 ∧
       same_id = true ∧
       same_cfg = true ∧
       same_man = true ∧
       same_work = true ∧
       boot_ok = true)

/-- Legacy MMIO restores require matching protected boot-plan digest; non-legacy restores forbid
an unexpected protected boot plan. -/
@[qedup.spec id := "restore_boot_plan_valid_iff", root := "sandbox_runtime::linux::snapshot_restore::restore_boot_plan_valid"]
def RestoreBootPlanValidIff : Prop :=
  ∀ (legacy_mmio prot_matches prot_none : Bool),
    (legacy_mmio = true →
      restore_boot_plan_valid true prot_matches prot_none = ok prot_matches) ∧
    (legacy_mmio = false →
      restore_boot_plan_valid false prot_matches prot_none = ok prot_none)

/-- A loaded restore record (`diff_parent` / observation) matches iff BOTH `intent_sha256`
and `process` identity match, preventing cross-intent or foreign-VM adoption. -/
@[qedup.spec id := "loaded_record_matches_iff", root := "sandbox_runtime::linux::snapshot_restore::loaded_record_matches"]
def LoadedRecordMatchesIff : Prop :=
  ∀ (same_intent same_proc : Bool),
    loaded_record_matches same_intent same_proc = ok true ↔
      (same_intent = true ∧ same_proc = true)

/-- Restore API timeout must lie strictly within `[1s, 300s]`. -/
@[qedup.spec id := "restore_timeout_valid_bounds", root := "sandbox_runtime::linux::snapshot_restore::restore_timeout_valid"]
def RestoreTimeoutValidBounds : Prop :=
  ∀ (secs : Std.U64) (nanos : Std.U32),
    restore_timeout_valid secs nanos = ok true ↔
      (1 ≤ secs.val ∧ (secs.val < 300 ∨ (secs.val = 300 ∧ nanos = 0#u32)))

/-- Pre-activation decision rejects any foreign process or `Exited` VM, sends `SendResume`
only from `Paused`, and returns `AlreadyRunning` without re-resuming when already `Running`. -/
@[qedup.spec id := "decide_activation_step_guards", root := "sandbox_runtime::linux::snapshot_restore::decide_activation_step"]
def DecideActivationStepGuards : Prop :=
  (∀ (st : LoadedSnapshotState), decide_activation_step st false = ok none) ∧
  (decide_activation_step LoadedSnapshotState.Exited true = ok none) ∧
  (decide_activation_step LoadedSnapshotState.Paused true = ok (some ActivationStep.SendResume)) ∧
  (decide_activation_step LoadedSnapshotState.Running true = ok (some ActivationStep.AlreadyRunning))

/-- Post-activation confirmation requires the exact same process in `Running` state;
and load requests strictly keep `resume_vm = false`, `clock_realtime = false`, and empty network overrides. -/
@[qedup.spec id := "accepts_activation_outcome_iff", root := "sandbox_runtime::linux::snapshot_restore::accepts_activation_outcome"]
def AcceptsActivationOutcomeIff : Prop :=
  ∀ (same_proc : Bool) (after_st : LoadedSnapshotState),
    accepts_activation_outcome same_proc after_st = ok true ↔
      (same_proc = true ∧ after_st = LoadedSnapshotState.Running)

@[qedup.spec id := "load_request_paused_only_iff", root := "sandbox_runtime::linux::snapshot_restore::load_request_paused_only"]
def LoadRequestPausedOnlyIff : Prop :=
  ∀ (resume_vm clock_rt net_empty : Bool),
    load_request_paused_only resume_vm clock_rt net_empty = ok true ↔
      (resume_vm = false ∧ clock_rt = false ∧ net_empty = true)

/-- Private diff-restore backing memory file must be a regular file with exact baseline size,
single hardlink, exact owner/group, and strict `0400` mode (rejecting suid/sgid/sticky bits). -/
@[qedup.spec id := "accepts_backing_memory_facts_iff", root := "sandbox_runtime::snapshot_policy::accepts_backing_memory_facts"]
def AcceptsBackingMemoryFactsIff : Prop :=
  ∀ (is_file : Bool) (length expected_size links : Std.U64)
    (uid req_u gid req_g mode : Std.U32),
    accepts_backing_memory_facts is_file length expected_size links uid req_u gid req_g mode = ok true ↔
      (is_file = true ∧
       length = expected_size ∧
       links = 1#u64 ∧
       uid = req_u ∧
       gid = req_g ∧
       (mode &&& 4095#u32) = 256#u32)

/-- Dirty capture request-end mode check forbids reinterpreting `Full` as `Diff` or accepting
a `Diff` without a matching dirty attempt from the exact same source process. -/
@[qedup.spec id := "permits_capture_request_kind_guards", root := "sandbox_runtime::linux::snapshot::diff::permits_capture_request_kind"]
def PermitsCaptureRequestKindGuards : Prop :=
  (∀ (same_src : Bool) (ak : Option CaptureKind),
    permits_capture_request_kind false same_src ak (some CaptureKind.Diff) = ok false) ∧
  (∀ (ak ret : Option CaptureKind),
    permits_capture_request_kind true false ak ret = ok false) ∧
  (∀ (same_src : Bool) (ak ret : Option CaptureKind),
    permits_capture_request_kind true same_src ak ret = ok true →
      same_src = true ∧ ak.isSome = true ∧ ak = ret)

end Proofs.Units.SandboxRuntime.RestoreLineage
