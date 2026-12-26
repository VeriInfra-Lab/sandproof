import Qedup
import Aeneas
import Extracted.SandboxRuntime.Types
import Extracted.SandboxRuntime.Funs

namespace Proofs.Units.SandboxRuntime.RetirementPlan

open Aeneas Aeneas.Std Result
open Extracted.SandboxRuntime
open Extracted.SandboxRuntime.linux.retirement

/-- Claim directory anti-reuse match accepts iff a claim directory was expected,
the observed path is a directory, and `(device, inode, owner, mode)` all match. -/
@[qedup.spec id := "claim_dir_identity_matches_iff", root := "sandbox_runtime::linux::retirement::claim_dir_identity_matches"]
def ClaimDirIdentityMatchesIff : Prop :=
  ∀ (expected_present : Bool) (expected : FileIdentityStamp)
    (observed_is_dir : Bool) (observed : FileIdentityStamp),
    claim_dir_identity_matches expected_present expected observed_is_dir observed = ok true ↔
      (expected_present = true ∧
       observed_is_dir = true ∧
       expected.device = observed.device ∧
       expected.inode = observed.inode ∧
       expected.owner = observed.owner ∧
       expected.mode = observed.mode)

/-- File birth-identity anti-reuse match accepts iff the observed path is a
regular file with `nlink == 1`, zero group/other permissions (`mode & 0o077 == 0`),
exact agreement on `(device, inode, owner, mode, size, change_seconds, change_nanoseconds)`,
and matching content digest. -/
@[qedup.spec id := "retired_file_birth_matches_iff", root := "sandbox_runtime::linux::retirement::retired_file_birth_matches"]
def RetiredFileBirthMatchesIff : Prop :=
  ∀ (expected observed : FileBirthStamp)
    (observed_is_file : Bool) (observed_nlink : Std.U64) (digest_matches : Bool),
    retired_file_birth_matches expected observed observed_is_file observed_nlink digest_matches = ok true ↔
      (observed_is_file = true ∧
       observed_nlink = 1#u64 ∧
       (observed.mode &&& 63#u32) = 0#u32 ∧
       expected.device = observed.device ∧
       expected.inode = observed.inode ∧
       expected.owner = observed.owner ∧
       expected.mode = observed.mode ∧
       expected.size = observed.size ∧
       expected.change_seconds = observed.change_seconds ∧
       expected.change_nanoseconds = observed.change_nanoseconds ∧
       digest_matches = true)

/-- Claim-file entry check enforces root ownership (`owner == 0`) and that
`console.log` omits a digest while all record files bind a digest. -/
@[qedup.spec id := "retired_file_entry_valid_iff", root := "sandbox_runtime::linux::retirement::retired_file_entry_valid"]
def RetiredFileEntryValidIff : Prop :=
  ∀ (is_console : Bool) (owner : Std.U32) (has_digest : Bool),
    retired_file_entry_valid is_console owner has_digest = ok true ↔
      (owner = 0#u32 ∧ (is_console = true ↔ has_digest = false))

/-- Unlaunched namespace absence is permitted iff no process or namespace was
created, both `aborted.json` and `network-intent.json` exist, and no launch or
uplink marker (`record.json`, `failed-prepare.json`, `uplink-*`) is present. -/
@[qedup.spec id := "permits_unlaunched_namespace_absence_iff", root := "sandbox_runtime::linux::retirement::permits_unlaunched_namespace_absence_facts"]
def PermitsUnlaunchedNamespaceAbsenceIff : Prop :=
  ∀ (has_process has_namespace has_aborted has_net_intent has_launch_marker : Bool),
    permits_unlaunched_namespace_absence_facts
        has_process has_namespace has_aborted has_net_intent has_launch_marker = ok true ↔
      (has_process = false ∧
       has_namespace = false ∧
       has_aborted = true ∧
       has_net_intent = true ∧
       has_launch_marker = false)

/-- Full retirement manifest validation fails closed on any version, resource ID,
config, host-slot, file allowlist, ownership, digest, claim/process/namespace/uplink
consistency, or save-backing evidence violation. -/
@[qedup.spec id := "validate_retirement_manifest_iff", root := "sandbox_runtime::linux::retirement::validate_retirement_manifest_facts"]
def ValidateRetirementManifestIff : Prop :=
  ∀ (facts : RetirementManifestFacts),
    validate_retirement_manifest_facts facts = ok true ↔
      (facts.version = 1#u32 ∧
       facts.resource_id_matches = true ∧
       facts.config_matches = true ∧
       facts.has_host_slot = true ∧
       facts.all_files_known = true ∧
       facts.all_files_valid = true ∧
       (facts.has_claim = true → facts.claim_owner = 0#u32) ∧
       facts.has_record_file = facts.has_process ∧
       (facts.has_save_backing = true →
         facts.save_backing_nonzero = true ∧
         facts.has_process = true ∧
         facts.has_save_backing_registered = true ∧
         facts.has_save_backing_removed = true) ∧
       facts.has_network_file = facts.has_namespace ∧
       (facts.unlaunched_network_absence = true →
         facts.has_process = false ∧
         facts.has_namespace = false ∧
         facts.has_aborted_file = true ∧
         facts.has_network_intent_file = true ∧
         facts.has_launch_or_uplink_marker = false) ∧
       (facts.has_network_intent_file = true →
         facts.has_namespace = true ∨ facts.unlaunched_network_absence = true) ∧
       (facts.has_namespace = true → facts.namespace_inode ≠ 0#u64) ∧
       facts.uplink_intent = facts.has_uplink_intent_file ∧
       (facts.has_claim = true →
         facts.has_process = true ∨ facts.has_aborted_file = true) ∧
       (facts.has_claim = false →
         facts.files_empty = true ∧
         facts.has_process = false ∧
         facts.uplink_intent = false) ∧
       (facts.has_private_netns = false →
         facts.has_network_or_uplink_file = false ∧
         facts.has_namespace = false ∧
         facts.unlaunched_network_absence = false ∧
         facts.uplink_intent = false) ∧
       (facts.uplink_intent = false →
         facts.has_uplink_prepared_file = false) ∧
       (facts.has_process = true →
         facts.process_resource_id_matches = true ∧
         facts.process_pid ≠ 0#u32 ∧
         facts.process_pid.val ≤ 2147483647 ∧
         facts.process_start_time_ticks ≠ 0#u64 ∧
         facts.process_boot_id_valid = true))

/-- Physical path check rejects any live VM process, non-absent jail, remaining
private netns or cgroup path, or remaining uplink resources. -/
@[qedup.spec id := "retirement_paths_absent_iff", root := "sandbox_runtime::linux::retirement::retirement_paths_absent"]
def RetirementPathsAbsentIff : Prop :=
  ∀ (process_live jail_absent netns_present cgroup_present uplink_absent : Bool),
    retirement_paths_absent process_live jail_absent netns_present cgroup_present uplink_absent = ok true ↔
      (process_live = false ∧
       jail_absent = true ∧
       netns_present = false ∧
       cgroup_present = false ∧
       uplink_absent = true)

/-- Namespace holder check matches iff both `(device, inode)` agree. -/
@[qedup.spec id := "namespace_holder_matches_iff", root := "sandbox_runtime::linux::retirement::namespace_holder_matches"]
def NamespaceHolderMatchesIff : Prop :=
  ∀ (exp_dev exp_ino obs_dev obs_ino : Std.U64),
    namespace_holder_matches exp_dev exp_ino obs_dev obs_ino = ok true ↔
      (exp_dev = obs_dev ∧ exp_ino = obs_ino)

/-- Physical retirement confirmation requires cleared paths, unheld host UID,
and (whenever a namespace was recorded) unheld `/proc` namespace references. -/
@[qedup.spec id := "retirement_physical_clear_iff", root := "sandbox_runtime::linux::retirement::retirement_physical_clear"]
def RetirementPhysicalClearIff : Prop :=
  ∀ (paths_ok uid_unheld has_namespace namespace_unheld : Bool),
    retirement_physical_clear paths_ok uid_unheld has_namespace namespace_unheld = ok true ↔
      (paths_ok = true ∧
       uid_unheld = true ∧
       (has_namespace = true → namespace_unheld = true))

/-- Final retirement observation never succeeds while the manifest is invalid,
physical resources remain, the `.claims/<id>` directory exists, or conntrack
flows remain. -/
@[qedup.spec id := "retirement_observation_ok_iff", root := "sandbox_runtime::linux::retirement::retirement_observation_ok"]
def RetirementObservationOkIff : Prop :=
  ∀ (manifest_valid physical_clear claim_present conntrack_absent : Bool),
    retirement_observation_ok manifest_valid physical_clear claim_present conntrack_absent = ok true ↔
      (manifest_valid = true ∧
       physical_clear = true ∧
       claim_present = false ∧
       conntrack_absent = true)

/-- Save-backing release witness is only emitted when both a valid source process
identity and a recorded save-backing digest are present. -/
@[qedup.spec id := "permits_released_save_backing_iff", root := "sandbox_runtime::linux::retirement::permits_released_save_backing"]
def PermitsReleasedSaveBackingIff : Prop :=
  ∀ (has_valid_source has_save_backing : Bool),
    permits_released_save_backing has_valid_source has_save_backing = ok true ↔
      (has_valid_source = true ∧ has_save_backing = true)

/-- Bounded record-read limit returns `some (max_bytes + 1)` iff `max_bytes + 1 ≤ Std.U64.max`,
and `none` iff `max_bytes + 1` overflows `u64`. -/
@[qedup.spec id := "checked_record_read_limit_bounds", root := "sandbox_runtime::linux::retirement::checked_record_read_limit"]
def CheckedRecordReadLimitBounds : Prop :=
  (∀ (max_bytes limit : Std.U64),
    checked_record_read_limit max_bytes = ok (some limit) ↔
      (max_bytes.val + 1 ≤ Std.U64.max ∧
       limit.val = max_bytes.val + 1)) ∧
  (∀ (max_bytes : Std.U64),
    checked_record_read_limit max_bytes = ok none ↔
      Std.U64.max < max_bytes.val + 1)

/-- Manifest/record size conversion preserves the exact byte count iff `len.val ≤ Std.U64.max`,
and rejects overflow (`none`) iff `Std.U64.max < len.val`. -/
@[qedup.spec id := "checked_u64_from_usize_bounds", root := "sandbox_runtime::linux::retirement::checked_u64_from_usize"]
def CheckedU64FromUsizeBounds : Prop :=
  (∀ (len : Std.Usize) (out : Std.U64),
    checked_u64_from_usize len = ok (some out) ↔
      (out.val = len.val ∧ len.val ≤ Std.U64.max)) ∧
  (∀ (len : Std.Usize),
    checked_u64_from_usize len = ok none ↔
      Std.U64.max < len.val)

/-- Base template snapshot artifacts (`base-state.bin`, `base-mem.bin`, `base-rootfs.ext4`,
`template-manifest.json`) are never permitted to be retired, and retirement is allowed iff
the artifact is not a base template artifact and closure retirement checks pass. -/
@[qedup.spec id := "base_template_never_retired", root := "sandbox_runtime::snapshot_store::material_retirement::allow_artifact_retirement"]
def BaseTemplateNeverRetired : Prop :=
  ∀ (is_base_template_artifact closure_retirement_ok : Bool),
    (Extracted.SandboxRuntime.snapshot_store.material_retirement.allow_artifact_retirement
        is_base_template_artifact closure_retirement_ok = ok true ↔
      (is_base_template_artifact = false ∧ closure_retirement_ok = true)) ∧
    (is_base_template_artifact = true →
      Extracted.SandboxRuntime.snapshot_store.material_retirement.allow_artifact_retirement
        is_base_template_artifact closure_retirement_ok = ok false)

end Proofs.Units.SandboxRuntime.RetirementPlan
