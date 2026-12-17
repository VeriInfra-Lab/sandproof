import Qedup
import Proofs.Units.SandboxRuntime.BundleIntegrity.Proof.BundleIntegrity
import Proofs.Units.SandboxRuntime.RestoreLineage.Proof.RestoreLineage
import Proofs.Units.SandboxRuntime.StopIdentity.Proof.StopIdentity

/-!
# V9 Host Runtime Safety Composition (`HostRuntimeSafety`)

Discharges the Rust decision-layer obligations of V6 (`sandbox-runtime`) at pure `L3:KernelProved`
with zero custom axioms:
1. **Bundle integrity & Merkle4M/LinearSha256 policy gate** (`BundleIntegrity`, 9 theorems):
   rejects any symlink/hardlink/owner/mode/length/manifest/handoff/TOCTOU/cache-epoch violation
   and proves 4 MiB sparse Merkle chunk spans stay strictly in-bounds without `u64` overflow.
2. **Restore intent, diff-parent lineage & single-activation gate** (`RestoreLineage`, 9 theorems):
   rejects mismatched restore intent, foreign `diff_parent` / backing memory, auto-resume load
   flags, or cross-mode `Diff`/`Full` capture reinterpretation.
3. **Anti-PID-reuse exact stop identity gate** (`StopIdentity`, 6 theorems):
   rejects invalid `(pid, start_time_ticks, boot_id)`, host reboot, reused PID, zombie/dead
   tasks, or `--id` command-line mismatch before signaling.
-/

namespace Proofs.Properties.HostRuntimeSafety

open Proofs.Units.SandboxRuntime.BundleIntegrity
open Proofs.Units.SandboxRuntime.RestoreLineage
open Proofs.Units.SandboxRuntime.StopIdentity

@[qedup.property id := "v9_host_runtime_safety",
  uses := [
    "unit:sandbox_runtime::bundle_integrity#accepts_iff",
    "unit:sandbox_runtime::bundle_integrity#accepts_sealed_file_iff",
    "unit:sandbox_runtime::bundle_integrity#accepts_trusted_directory_guards",
    "unit:sandbox_runtime::bundle_integrity#accepts_sealed_bundle_dir_iff",
    "unit:sandbox_runtime::bundle_integrity#accepts_publish_requirements_iff",
    "unit:sandbox_runtime::bundle_integrity#accepts_stamped_measurement_iff",
    "unit:sandbox_runtime::bundle_integrity#accepts_live_handoff_header_iff",
    "unit:sandbox_runtime::bundle_integrity#cache_epoch_permits_install_blocks_stale",
    "unit:sandbox_runtime::bundle_integrity#merkle_chunk_span_in_bounds",
    "unit:sandbox_runtime::restore_lineage#restore_intent_valid_iff",
    "unit:sandbox_runtime::restore_lineage#restore_boot_plan_valid_iff",
    "unit:sandbox_runtime::restore_lineage#loaded_record_matches_iff",
    "unit:sandbox_runtime::restore_lineage#restore_timeout_valid_bounds",
    "unit:sandbox_runtime::restore_lineage#decide_activation_step_guards",
    "unit:sandbox_runtime::restore_lineage#accepts_activation_outcome_iff",
    "unit:sandbox_runtime::restore_lineage#load_request_paused_only_iff",
    "unit:sandbox_runtime::restore_lineage#accepts_backing_memory_facts_iff",
    "unit:sandbox_runtime::restore_lineage#permits_capture_request_kind_guards",
    "unit:sandbox_runtime::stop_identity#valid_process_identity_fields_iff",
    "unit:sandbox_runtime::stop_identity#valid_boot_id_byte_spec",
    "unit:sandbox_runtime::stop_identity#valid_boot_id_bytes_iff",
    "unit:sandbox_runtime::stop_identity#accepts_stop_source_identity_iff",
    "unit:sandbox_runtime::stop_identity#classify_verified_process_no_pid_reuse_kill",
    "unit:sandbox_runtime::stop_identity#classify_verified_process_signal_iff"
  ],
  stack := "pure_lean"]
def V9HostRuntimeSafety : Prop :=
  -- V6-a: Snapshot store, bundle, and Merkle4M integrity guards
  (AcceptsIff ∧
   AcceptsSealedFileIff ∧
   AcceptsTrustedDirectoryGuards ∧
   AcceptsSealedBundleDirIff ∧
   AcceptsPublishRequirementsIff ∧
   AcceptsStampedMeasurementIff ∧
   AcceptsLiveHandoffHeaderIff ∧
   CacheEpochPermitsInstallBlocksStale ∧
   MerkleChunkSpanInBounds) ∧
  -- V6-b: Restore intent, diff-parent lineage, paused-only load & single-activation guards
  (RestoreIntentValidIff ∧
   RestoreBootPlanValidIff ∧
   LoadedRecordMatchesIff ∧
   RestoreTimeoutValidBounds ∧
   DecideActivationStepGuards ∧
   AcceptsActivationOutcomeIff ∧
   LoadRequestPausedOnlyIff ∧
   AcceptsBackingMemoryFactsIff ∧
   PermitsCaptureRequestKindGuards) ∧
  -- V6-c: Anti-PID-reuse (pid, start_time_ticks, boot_id) stop identity guards
  (ValidProcessIdentityFieldsIff ∧
   ValidBootIdByteSpec ∧
   ValidBootIdBytesIff ∧
   AcceptsStopSourceIdentityIff ∧
   ClassifyVerifiedProcessNoPidReuseKill ∧
   ClassifyVerifiedProcessSignalIff)

@[qedup.proof of := V9HostRuntimeSafety]
theorem v9_host_runtime_safety_ok : V9HostRuntimeSafety :=
  ⟨⟨accepts_iff_ok,
    accepts_sealed_file_iff_ok,
    accepts_trusted_directory_guards_ok,
    accepts_sealed_bundle_dir_iff_ok,
    accepts_publish_requirements_iff_ok,
    accepts_stamped_measurement_iff_ok,
    accepts_live_handoff_header_iff_ok,
    cache_epoch_permits_install_blocks_stale_ok,
    merkle_chunk_span_in_bounds_ok⟩,
   ⟨restore_intent_valid_iff_ok,
    restore_boot_plan_valid_iff_ok,
    loaded_record_matches_iff_ok,
    restore_timeout_valid_bounds_ok,
    decide_activation_step_guards_ok,
    accepts_activation_outcome_iff_ok,
    load_request_paused_only_iff_ok,
    accepts_backing_memory_facts_iff_ok,
    permits_capture_request_kind_guards_ok⟩,
   ⟨valid_process_identity_fields_iff_ok,
    valid_boot_id_byte_spec_ok,
    valid_boot_id_bytes_iff_ok,
    accepts_stop_source_identity_iff_ok,
    classify_verified_process_no_pid_reuse_kill_ok,
    classify_verified_process_signal_iff_ok⟩⟩

end Proofs.Properties.HostRuntimeSafety
