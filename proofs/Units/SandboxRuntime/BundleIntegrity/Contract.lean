import Qedup
import Aeneas
import Extracted.SandboxRuntime.Types
import Extracted.SandboxRuntime.Funs

namespace Proofs.Units.SandboxRuntime.BundleIntegrity

open Aeneas Aeneas.Std Result
open Extracted.SandboxRuntime
open Extracted.SandboxRuntime.snapshot_policy
open Extracted.SandboxRuntime.snapshot_store.merkle

/-- `snapshot_policy::accepts` accepts an open file descriptor iff it is a regular file,
owned by `expected_owner`, with zero group/other permission bits, `links == 1`, and
`0 < length ≤ max_length`. -/
@[qedup.spec id := "accepts_iff", root := "sandbox_runtime::snapshot_policy::accepts"]
def AcceptsIff : Prop :=
  ∀ (facts : SnapshotFileFacts) (expected_owner : Std.U32) (max_length : Std.U64),
    accepts facts expected_owner max_length = ok true ↔
      (facts.regular = true ∧
       facts.owner = expected_owner ∧
       (facts.mode &&& 63#u32) = 0#u32 ∧
       facts.links = 1#u64 ∧
       0 < facts.length.val ∧
       facts.length.val ≤ max_length.val)

/-- Sealed bundle files (`manifest.json`, state, memory, disk) strictly require mode `0400`
in addition to `accepts`; any write/exec/group/other bit, symlink, hardlink > 1, 0-length, or
oversized file is rejected. -/
@[qedup.spec id := "accepts_sealed_file_iff", root := "sandbox_runtime::snapshot_policy::accepts_sealed_file"]
def AcceptsSealedFileIff : Prop :=
  ∀ (facts : SnapshotFileFacts) (expected_owner : Std.U32) (max_length : Std.U64),
    accepts_sealed_file facts expected_owner max_length = ok true ↔
      (accepts facts expected_owner max_length = ok true ∧
       (facts.mode &&& 4095#u32) = 256#u32)

/-- Trusted directories must be directories owned by root or `expected_owner`,
reject group/other write bits unless root-owned with sticky bit (`0o1000`), and
when `private` require exact `expected_owner` with zero group/other permissions (`0o077`). -/
@[qedup.spec id := "accepts_trusted_directory_guards", root := "sandbox_runtime::snapshot_policy::accepts_trusted_directory"]
def AcceptsTrustedDirectoryGuards : Prop :=
  ∀ (is_dir : Bool) (uid mode expected_owner : Std.U32) (priv : Bool),
    accepts_trusted_directory is_dir uid mode expected_owner priv = ok true ↔
      (is_dir = true ∧
       (uid = 0#u32 ∨ uid = expected_owner) ∧
       ((mode &&& 18#u32) = 0#u32 ∨ (uid = 0#u32 ∧ (mode &&& 512#u32) ≠ 0#u32)) ∧
       (priv = true → uid = expected_owner ∧ (mode &&& 63#u32) = 0#u32))

/-- Sealed capture bundle directories must belong to `expected_owner` with exact `0500` mode
and no setuid/setgid/sticky bits (`mode & 0o7777 == 0o500`). -/
@[qedup.spec id := "accepts_sealed_bundle_dir_iff", root := "sandbox_runtime::snapshot_policy::accepts_sealed_bundle_dir"]
def AcceptsSealedBundleDirIff : Prop :=
  ∀ (uid mode expected_owner : Std.U32),
    accepts_sealed_bundle_dir uid mode expected_owner = ok true ↔
      (uid = expected_owner ∧ (mode &&& 4095#u32) = 320#u32)

/-- Publishing a full snapshot bundle requires a non-empty bounded manifest, exact measurement
agreement, and all three artifacts (`State`, `Memory`, `Disk`). -/
@[qedup.spec id := "accepts_publish_requirements_iff", root := "sandbox_runtime::snapshot_policy::accepts_publish_requirements"]
def AcceptsPublishRequirementsIff : Prop :=
  ∀ (manifest_len max_manifest_bytes : Std.Usize)
    (measurements_match has_state has_memory has_disk : Bool),
    accepts_publish_requirements manifest_len max_manifest_bytes
      measurements_match has_state has_memory has_disk = ok true ↔
      (0 < manifest_len.val ∧
       manifest_len.val ≤ max_manifest_bytes.val ∧
       measurements_match = true ∧
       has_state = true ∧
       has_memory = true ∧
       has_disk = true)

/-- Both `LinearSha256` and `Merkle4M` reject any file whose `FileStamp` mutated or which grew
trailing bytes past EOF during hashing. -/
@[qedup.spec id := "accepts_stamped_measurement_iff", root := "sandbox_runtime::snapshot_policy::accepts_stamped_measurement"]
def AcceptsStampedMeasurementIff : Prop :=
  ∀ (stamp_matches : Bool) (extra_bytes_read : Std.Usize),
    accepts_stamped_measurement stamp_matches extra_bytes_read = ok true ↔
      (stamp_matches = true ∧ extra_bytes_read = 0#usize)

/-- Live capture handoff requires exact agreement on bundle key, directory stamp, manifest stamp,
and manifest SHA-256 digest; any single mismatch is rejected. -/
@[qedup.spec id := "accepts_live_handoff_header_iff", root := "sandbox_runtime::snapshot_policy::accepts_live_handoff_header"]
def AcceptsLiveHandoffHeaderIff : Prop :=
  ∀ (key_m dir_m man_m dig_m : Bool),
    accepts_live_handoff_header key_m dir_m man_m dig_m = ok true ↔
      (key_m = true ∧ dir_m = true ∧ man_m = true ∧ dig_m = true)

/-- An open started before a verification failure or evicted failure epoch floor
(`failed_at > start`) can never install a stale measurement into the LRU bundle cache;
an un-epoched install (`none`) can never overwrite a recorded failure barrier (`some _`);
only `failed_at ≤ start` or an absent barrier (`none`) is permitted. -/
@[qedup.spec id := "cache_epoch_permits_install_blocks_stale", root := "sandbox_runtime::snapshot_policy::cache_epoch_permits_install"]
def CacheEpochPermitsInstallBlocksStale : Prop :=
  ∀ (start_ep latest_failed : Option Std.U64),
    (cache_epoch_permits_install start_ep latest_failed = ok true ↔
      match start_ep, latest_failed with
      | some s, some f => f.val ≤ s.val
      | none, some _ => False
      | _, none => True) ∧
    (∀ (s f : Std.U64), s.val < f.val →
      cache_epoch_permits_install (some s) (some f) = ok false) ∧
    (∀ (f : Std.U64),
      cache_epoch_permits_install none (some f) = ok false)

/-- `merkle_chunk_span` returns strictly in-bounds, non-empty 4 MiB spans `(offset, len)` iff
`offset = index * 4194304 < file_len` without `u64` multiplication overflow and
`len = min 4194304 (file_len - offset)`, and returns `none` iff `index * 4194304` overflows `u64`
or `file_len ≤ index * 4194304`. -/
@[qedup.spec id := "merkle_chunk_span_in_bounds", root := "sandbox_runtime::snapshot_store::merkle::merkle_chunk_span"]
def MerkleChunkSpanInBounds : Prop :=
  (∀ (file_len index offset len : Std.U64),
    merkle_chunk_span file_len index = ok (some (offset, len)) ↔
      (offset.val = index.val * 4194304 ∧
       offset.val < file_len.val ∧
       len.val = min 4194304 (file_len.val - offset.val) ∧
       0 < len.val ∧
       len.val ≤ 4194304 ∧
       offset.val + len.val ≤ file_len.val)) ∧
  (∀ (file_len index : Std.U64),
    merkle_chunk_span file_len index = ok none ↔
      (Std.U64.max < index.val * 4194304 ∨ file_len.val ≤ index.val * 4194304))

end Proofs.Units.SandboxRuntime.BundleIntegrity
