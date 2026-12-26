//! Bounded tombstone retirement. The node persists this immutable manifest
//! before deleting anything, and serializes all access to the physical slot.

use super::{
    NetworkRecord, ProcessRecord, ResourceMarker, Runtime, RuntimeConfig, RuntimeError,
    check_trusted_path, errno_to_io, path_present, read_trusted_record, verified_process,
};
use rustix::fs::{AtFlags, Dir, Mode, OFlags, open, openat, statat, unlinkat};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::{self, File, Metadata},
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::Path,
};

use super::staging::{MAX_CLAIM_RECORD_BYTES, claim_file_names, known_claim_file};

/// A bounded exact-delete capability, durable outside the claim it retires.
/// Fields are deliberately private; consumers may persist/round-trip it but
/// must capture it with `Runtime::retirement_manifest` before deletion starts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetirementManifest {
    version: u32,
    resource_id: String,
    config: RuntimeConfig,
    claim: Option<FileIdentity>,
    files: BTreeMap<String, RetiredFile>,
    process: Option<ProcessRecord>,
    uplink_intent: bool,
    namespace: Option<NamespaceIdentity>,
    unlaunched_network_absence: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    save_backing: Option<[u8; 32]>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NamespaceIdentity {
    device: u64,
    inode: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileIdentityStamp {
    pub device: u64,
    pub inode: u64,
    pub owner: u32,
    pub mode: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileBirthStamp {
    pub device: u64,
    pub inode: u64,
    pub owner: u32,
    pub mode: u32,
    pub size: u64,
    pub change_seconds: i64,
    pub change_nanoseconds: i64,
}

#[derive(Clone, Copy, Debug)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct RetirementManifestFacts {
    pub version: u32,
    pub resource_id_matches: bool,
    pub config_matches: bool,
    pub has_host_slot: bool,
    pub all_files_known: bool,
    pub all_files_valid: bool,
    pub has_claim: bool,
    pub claim_owner: u32,
    pub files_empty: bool,
    pub has_record_file: bool,
    pub has_aborted_file: bool,
    pub has_network_file: bool,
    pub has_network_intent_file: bool,
    pub has_uplink_intent_file: bool,
    pub has_save_backing_registered: bool,
    pub has_save_backing_removed: bool,
    pub has_launch_or_uplink_marker: bool,
    pub has_process: bool,
    pub process_resource_id_matches: bool,
    pub process_pid: u32,
    pub process_start_time_ticks: u64,
    pub process_boot_id_valid: bool,
    pub has_namespace: bool,
    pub namespace_inode: u64,
    pub unlaunched_network_absence: bool,
    pub uplink_intent: bool,
    pub has_private_netns: bool,
    pub has_network_or_uplink_file: bool,
    pub has_uplink_prepared_file: bool,
    pub has_save_backing: bool,
    pub save_backing_nonzero: bool,
}

/// Pure identity comparison for a claim directory or file inode.
pub(crate) fn file_identity_matches(
    expected: FileIdentityStamp,
    observed: FileIdentityStamp,
) -> bool {
    expected.device == observed.device
        && expected.inode == observed.inode
        && expected.owner == observed.owner
        && expected.mode == observed.mode
}

/// Pure claim directory anti-reuse guard: rejects absent manifests, non-directories,
/// and any `(device, inode, owner, mode)` mismatch.
pub(crate) fn claim_dir_identity_matches(
    expected_present: bool,
    expected: FileIdentityStamp,
    observed_is_dir: bool,
    observed: FileIdentityStamp,
) -> bool {
    expected_present && observed_is_dir && file_identity_matches(expected, observed)
}

/// Pure structural guard for capturing a retired claim file: regular file,
/// single hardlink, and zero group/other permissions (`mode & 0o077 == 0`).
#[allow(clippy::verbose_bit_mask)]
pub(crate) fn retired_file_capture_valid(is_file: bool, nlink: u64, mode: u32) -> bool {
    is_file && nlink == 1 && (mode & 0o077) == 0
}

/// Pure birth-identity and content guard for `RetiredFile::verify`: rejects any
/// non-regular file, hardlink count != 1, group/other permission bits, mismatch in
/// `(device, inode, owner, mode, size, change_seconds, change_nanoseconds)`, or
/// content digest mismatch.
pub(crate) fn retired_file_birth_matches(
    expected: FileBirthStamp,
    observed: FileBirthStamp,
    observed_is_file: bool,
    observed_nlink: u64,
    digest_matches: bool,
) -> bool {
    retired_file_capture_valid(observed_is_file, observed_nlink, observed.mode)
        && expected.device == observed.device
        && expected.inode == observed.inode
        && expected.owner == observed.owner
        && expected.mode == observed.mode
        && expected.size == observed.size
        && expected.change_seconds == observed.change_seconds
        && expected.change_nanoseconds == observed.change_nanoseconds
        && digest_matches
}

/// Pure claim-file entry invariant: root-owned (`owner == 0`) and `console.log`
/// omits a content digest whereas all record files carry one.
pub(crate) fn retired_file_entry_valid(is_console: bool, owner: u32, has_digest: bool) -> bool {
    owner == 0 && (is_console != has_digest)
}

/// Pure overflow-free `usize -> u64` byte-budget conversion.
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn checked_u64_from_usize(len: usize) -> Option<u64> {
    let casted = len as u64;
    if casted as usize == len {
        Some(casted)
    } else {
        None
    }
}

/// Pure overflow-free `max_bytes + 1` bounded-read limit for `record_digest`.
pub(crate) fn checked_record_read_limit(max_bytes: u64) -> Option<u64> {
    max_bytes.checked_add(1)
}

/// Pure byte-bound guard for `record_digest`.
pub(crate) fn record_bytes_within_bound(metadata_len: u64, read_len: u64, max_bytes: u64) -> bool {
    metadata_len <= max_bytes && read_len <= max_bytes
}

/// Pure release-evidence check for `RetirementManifest::released_save_backing`.
pub(crate) fn permits_released_save_backing(
    has_valid_source: bool,
    has_save_backing: bool,
) -> bool {
    has_valid_source && has_save_backing
}

/// Pure manifest evidence check for recorded save-backing release.
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn save_backing_manifest_evidence_valid(
    has_save_backing: bool,
    save_backing_nonzero: bool,
    has_process: bool,
    has_registered_record: bool,
    has_removed_record: bool,
) -> bool {
    !has_save_backing
        || (save_backing_nonzero && has_process && has_registered_record && has_removed_record)
}

/// Pure decision guard for `permits_unlaunched_namespace_absence`.
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn permits_unlaunched_namespace_absence_facts(
    has_process: bool,
    has_namespace: bool,
    has_aborted_file: bool,
    has_network_intent_file: bool,
    has_launch_or_uplink_marker: bool,
) -> bool {
    !has_process
        && !has_namespace
        && has_aborted_file
        && has_network_intent_file
        && !has_launch_or_uplink_marker
}

/// Pure fail-closed validator for `Runtime::validate_retirement_manifest`.
pub(crate) fn validate_retirement_manifest_facts(facts: RetirementManifestFacts) -> bool {
    if facts.version != 1
        || !facts.resource_id_matches
        || !facts.config_matches
        || !facts.has_host_slot
        || !facts.all_files_known
        || !facts.all_files_valid
    {
        return false;
    }
    if facts.has_claim && facts.claim_owner != 0 {
        return false;
    }
    if facts.has_record_file != facts.has_process {
        return false;
    }
    if !save_backing_manifest_evidence_valid(
        facts.has_save_backing,
        facts.save_backing_nonzero,
        facts.has_process,
        facts.has_save_backing_registered,
        facts.has_save_backing_removed,
    ) {
        return false;
    }
    if facts.has_network_file != facts.has_namespace {
        return false;
    }
    if facts.unlaunched_network_absence
        && !permits_unlaunched_namespace_absence_facts(
            facts.has_process,
            facts.has_namespace,
            facts.has_aborted_file,
            facts.has_network_intent_file,
            facts.has_launch_or_uplink_marker,
        )
    {
        return false;
    }
    if facts.has_network_intent_file && !facts.has_namespace && !facts.unlaunched_network_absence {
        return false;
    }
    if facts.has_namespace && facts.namespace_inode == 0 {
        return false;
    }
    if facts.uplink_intent != facts.has_uplink_intent_file {
        return false;
    }
    if facts.has_claim && !facts.has_process && !facts.has_aborted_file {
        return false;
    }
    if !facts.has_claim && (!facts.files_empty || facts.has_process || facts.uplink_intent) {
        return false;
    }
    if !facts.has_private_netns
        && (facts.has_network_or_uplink_file
            || facts.has_namespace
            || facts.unlaunched_network_absence
            || facts.uplink_intent)
    {
        return false;
    }
    if !facts.uplink_intent && facts.has_uplink_prepared_file {
        return false;
    }
    if facts.has_process
        && (!facts.process_resource_id_matches
            || !super::helper_gate::valid_process_identity_fields(
                facts.process_pid,
                facts.process_start_time_ticks,
                facts.process_boot_id_valid,
            ))
    {
        return false;
    }
    true
}

/// Pure physical-path absence check for `Runtime::verify_retirement_paths`.
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn retirement_paths_absent(
    process_live: bool,
    jail_absent: bool,
    netns_present: bool,
    cgroup_present: bool,
    uplink_absent: bool,
) -> bool {
    !process_live && jail_absent && !netns_present && !cgroup_present && uplink_absent
}

/// Pure namespace `(device, inode)` match predicate for `require_not_namespace_holder`.
pub(crate) fn namespace_holder_matches(
    expected_device: u64,
    expected_inode: u64,
    observed_device: u64,
    observed_inode: u64,
) -> bool {
    expected_device == observed_device && expected_inode == observed_inode
}

/// Pure physical-retirement confirmation check for `Runtime::verify_retirement_physical`.
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn retirement_physical_clear(
    paths_ok: bool,
    uid_unheld: bool,
    has_namespace: bool,
    namespace_unheld: bool,
) -> bool {
    paths_ok && uid_unheld && (!has_namespace || namespace_unheld)
}

/// Pure post-retirement claim and conntrack absence check for `verify_retired_claim_and_flows`.
pub(crate) fn retired_claim_and_flows_clear(claim_present: bool, conntrack_absent: bool) -> bool {
    !claim_present && conntrack_absent
}

/// Pure top-level retirement observation gate for `Runtime::observe_retired_locked`.
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn retirement_observation_ok(
    manifest_valid: bool,
    physical_clear: bool,
    claim_present: bool,
    conntrack_absent: bool,
) -> bool {
    manifest_valid
        && physical_clear
        && retired_claim_and_flows_clear(claim_present, conntrack_absent)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileIdentity {
    device: u64,
    inode: u64,
    owner: u32,
    mode: u32,
}

impl FileIdentity {
    fn from_metadata(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            owner: metadata.uid(),
            mode: metadata.mode(),
        }
    }
    fn stamp(&self) -> FileIdentityStamp {
        FileIdentityStamp {
            device: self.device,
            inode: self.inode,
            owner: self.owner,
            mode: self.mode,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RetiredFile {
    identity: FileIdentity,
    size: u64,
    change_seconds: i64,
    change_nanoseconds: i64,
    // Console can be large, but has stopped changing once the process exits.
    // Exact inode/size/ctime is sufficient; record files also bind their bytes.
    digest: Option<[u8; 32]>,
}

impl RetiredFile {
    fn birth_stamp(&self) -> FileBirthStamp {
        FileBirthStamp {
            device: self.identity.device,
            inode: self.identity.inode,
            owner: self.identity.owner,
            mode: self.identity.mode,
            size: self.size,
            change_seconds: self.change_seconds,
            change_nanoseconds: self.change_nanoseconds,
        }
    }
    fn capture_at(
        dir: &File,
        name: &str,
        console: bool,
    ) -> Result<(Self, bool, u64), RuntimeError> {
        let file = File::from(
            openat(
                dir,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(errno_to_io)?,
        );
        let metadata = file.metadata()?;
        let observed_is_file = metadata.is_file();
        let observed_nlink = metadata.nlink();
        if !retired_file_capture_valid(observed_is_file, observed_nlink, metadata.mode()) {
            return Err(RuntimeError::IdentityMismatch(
                "retirement file type or permissions",
            ));
        }
        let entry = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(errno_to_io)?;
        if entry.st_dev != metadata.dev() || entry.st_ino != metadata.ino() {
            return Err(RuntimeError::IdentityMismatch(
                "retirement file entry replaced",
            ));
        }
        let digest = if console {
            None
        } else {
            Some(record_digest_file(&file, &metadata)?)
        };
        Ok((
            Self {
                identity: FileIdentity::from_metadata(&metadata),
                size: metadata.len(),
                change_seconds: metadata.ctime(),
                change_nanoseconds: metadata.ctime_nsec(),
                digest,
            },
            observed_is_file,
            observed_nlink,
        ))
    }

    #[cfg(test)]
    fn capture(path: &Path, console: bool) -> Result<Self, RuntimeError> {
        let parent = path.parent().ok_or(RuntimeError::InvalidId)?;
        let name = path
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or(RuntimeError::InvalidId)?;
        let dir = File::from(
            open(
                parent,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(errno_to_io)?,
        );
        let (captured, _, _) = Self::capture_at(&dir, name, console)?;
        Ok(captured)
    }

    fn verify_at(&self, dir: &File, name: &str) -> Result<(), RuntimeError> {
        let (current, observed_is_file, observed_nlink) =
            Self::capture_at(dir, name, self.digest.is_none())?;
        if !retired_file_birth_matches(
            self.birth_stamp(),
            current.birth_stamp(),
            observed_is_file,
            observed_nlink,
            current.digest == self.digest,
        ) {
            return Err(RuntimeError::IdentityMismatch(
                "retirement file identity or content changed",
            ));
        }
        Ok(())
    }
}

fn record_digest_file(file: &File, before: &Metadata) -> Result<[u8; 32], RuntimeError> {
    if !record_bytes_within_bound(before.len(), 0, MAX_CLAIM_RECORD_BYTES) {
        return Err(RuntimeError::IdentityMismatch(
            "retirement record exceeds byte bound",
        ));
    }
    let read_limit = checked_record_read_limit(MAX_CLAIM_RECORD_BYTES).ok_or(
        RuntimeError::InvalidConfiguration("retirement record bound overflow"),
    )?;
    let mut bytes = Vec::new();
    file.take(read_limit).read_to_end(&mut bytes)?;
    let read_len = checked_u64_from_usize(bytes.len()).ok_or(RuntimeError::IdentityMismatch(
        "retirement record grew beyond byte bound",
    ))?;
    if !record_bytes_within_bound(0, read_len, MAX_CLAIM_RECORD_BYTES) {
        return Err(RuntimeError::IdentityMismatch(
            "retirement record grew beyond byte bound",
        ));
    }
    let after = file.metadata()?;
    if after.dev() != before.dev()
        || after.ino() != before.ino()
        || after.len() != before.len()
        || after.ctime() != before.ctime()
        || after.ctime_nsec() != before.ctime_nsec()
    {
        return Err(RuntimeError::IdentityMismatch(
            "retirement file mutated during digest read",
        ));
    }
    Ok(Sha256::digest(bytes).into())
}

impl RetirementManifest {
    /// The exact backing removal recorded before this claim was retired.
    /// Use only after re-observing the original physical slot release.
    #[must_use]
    pub fn released_save_backing(&self) -> Option<(super::RuntimeProcessIdentity, [u8; 32])> {
        let source = self
            .process
            .as_ref()
            .and_then(|process| process.source_identity().ok());
        let backing = self.save_backing;
        if !permits_released_save_backing(source.is_some(), backing.is_some()) {
            return None;
        }
        Some((source?, backing?))
    }

    /// Pure serialized upper bound for one future retirement manifest. The
    /// supplied runtime configuration and resource ID must already bound the
    /// caller's configured paths/identity. This returns only a byte count,
    /// never an exact-delete capability. All canonical and staged claim names
    /// are charged, including the legacy console entry's metadata (not its
    /// contents). Numeric fields use their longest JSON representation.
    /// # Errors
    /// Rejects configurations that cannot be serialized or sized as u64.
    pub fn maximum_serialized_bytes(
        config: &RuntimeConfig,
        resource_id: &str,
    ) -> Result<u64, RuntimeError> {
        let identity = FileIdentity {
            device: u64::MAX,
            inode: u64::MAX,
            owner: u32::MAX,
            mode: u32::MAX,
        };
        let file = RetiredFile {
            identity: identity.clone(),
            size: u64::MAX,
            change_seconds: i64::MIN,
            change_nanoseconds: i64::MIN,
            digest: Some([u8::MAX; 32]),
        };
        let files = claim_file_names()
            .map(|name| (name, file.clone()))
            .collect();
        let value = Self {
            version: u32::MAX,
            resource_id: resource_id.to_owned(),
            config: config.clone(),
            claim: Some(identity),
            files,
            process: Some(ProcessRecord {
                resource_id: resource_id.to_owned(),
                pid: u32::MAX,
                start_time_ticks: u64::MAX,
                boot_id: "ffffffff-ffff-ffff-ffff-ffffffffffff".into(),
                launch_cpu_domain: vec![u32::MAX; 256],
            }),
            uplink_intent: false,
            namespace: Some(NamespaceIdentity {
                device: u64::MAX,
                inode: u64::MAX,
            }),
            unlaunched_network_absence: false,
            save_backing: Some([u8::MAX; 32]),
        };
        checked_u64_from_usize(serde_json::to_vec(&value)?.len()).ok_or(
            RuntimeError::InvalidConfiguration("retirement size overflow"),
        )
    }
}

fn capture_claim_files(claim_dir: &File) -> Result<BTreeMap<String, RetiredFile>, RuntimeError> {
    let mut files = BTreeMap::new();
    for entry in Dir::read_from(claim_dir).map_err(errno_to_io)? {
        let entry = entry.map_err(errno_to_io)?;
        let raw = entry.file_name().to_bytes();
        if raw == b"." || raw == b".." {
            continue;
        }
        let name = std::str::from_utf8(raw)
            .map_err(|_| RuntimeError::InvalidId)?
            .to_owned();
        if !known_claim_file(name.as_str()) {
            return Err(RuntimeError::IdentityMismatch(
                "unknown retirement claim entry",
            ));
        }
        let is_console = name == "console.log";
        let (file, _, _) = RetiredFile::capture_at(claim_dir, &name, is_console)?;
        if !retired_file_entry_valid(is_console, file.identity.owner, file.digest.is_some()) {
            return Err(RuntimeError::IdentityMismatch("retirement file owner"));
        }
        files.insert(name, file);
    }
    Ok(files)
}

impl Runtime {
    pub(super) fn require_never_launched<E: From<RuntimeError>>(
        &self,
        id: &str,
        verify_binding: impl Fn() -> Result<(), E>,
    ) -> Result<(), E> {
        let _gate = self
            .acquire_helper_gate()?
            .ok_or(RuntimeError::InvalidConfiguration(
                "unlaunched observation needs a host slot",
            ))?;
        verify_binding()?;
        let manifest = self.retirement_manifest_locked(id)?;
        if manifest.claim.is_some() {
            return Err(RuntimeError::IdentityMismatch("launch claim exists").into());
        }
        verify_binding()
    }

    /// Capture the bounded claim deletion plan after physical cleanup.
    /// The caller must durably store it before calling `retire` and retain the
    /// same runtime configuration throughout retries and free-slot observation.
    /// # Errors
    /// Rejects a live/unknown resource, untrusted claim or unrecognized entry.
    pub fn retirement_manifest(&self, id: &str) -> Result<RetirementManifest, RuntimeError> {
        self.validate_network_id(id)?;
        if self.config.host_slot.is_none() {
            return Err(RuntimeError::InvalidConfiguration(
                "retirement requires an explicit physical host slot",
            ));
        }
        let _gate = self.acquire_helper_gate()?;
        self.retirement_manifest_locked(id)
    }

    fn retirement_manifest_locked(&self, id: &str) -> Result<RetirementManifest, RuntimeError> {
        self.validate_network_id(id)?;
        let claim_path = self.config.chroot_base.join(".claims").join(id);
        let mut manifest = RetirementManifest {
            version: 1,
            resource_id: id.to_owned(),
            config: self.config.clone(),
            claim: None,
            files: BTreeMap::new(),
            process: None,
            uplink_intent: false,
            namespace: None,
            unlaunched_network_absence: false,
            save_backing: None,
        };
        if path_present(&claim_path)? {
            check_trusted_path(&claim_path)?;
            let claim_dir = File::from(
                open(
                    &claim_path,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(errno_to_io)?,
            );
            let metadata = claim_dir.metadata()?;
            if !metadata.is_dir() || metadata.mode() & 0o077 != 0 {
                return Err(RuntimeError::IdentityMismatch(
                    "retirement claim type or permissions",
                ));
            }
            manifest.claim = Some(FileIdentity::from_metadata(&metadata));
            manifest.files = capture_claim_files(&claim_dir)?;
            if manifest.files.contains_key("record.json") {
                let process = self.read_record(id)?;
                manifest.save_backing = self.retired_save_backing(id, &process)?;
                manifest.process = Some(process);
            } else if !self.was_reclaimed_unlaunched(id)? {
                return Err(RuntimeError::MissingRecord);
            }
            if manifest.files.contains_key("network.json") {
                let record: NetworkRecord = read_trusted_record(&claim_path.join("network.json"))?;
                if record.resource_id != id || record.namespace_inode == 0 {
                    return Err(RuntimeError::IdentityMismatch(
                        "retirement namespace record",
                    ));
                }
                manifest.namespace = Some(NamespaceIdentity {
                    inode: record.namespace_inode,
                    device: record
                        .namespace_device
                        .ok_or(RuntimeError::IdentityMismatch(
                            "retirement namespace device missing",
                        ))?,
                });
            } else if manifest.files.contains_key("network-intent.json") {
                let intent: ResourceMarker =
                    read_trusted_record(&claim_path.join("network-intent.json"))?;
                if intent.resource_id != id || !permits_unlaunched_namespace_absence(&manifest) {
                    return Err(RuntimeError::IdentityMismatch(
                        "retirement namespace identity was not preserved",
                    ));
                }
                // The exact helper/route gate is already drained. Canonical
                // network.json precedes every VMM and guest/relay entrant; the
                // validated abort marker plus absent physical resources below
                // proves the never-entered branch without inventing an inode.
                manifest.unlaunched_network_absence = true;
            }
            manifest.uplink_intent = self.validate_retirement_uplink_intent(id)?;
        }
        self.require_cgroup_absent(id)?;
        if self.config.private_netns.is_none()
            && manifest.files.keys().any(|name| {
                let stem = name.strip_prefix(".staging-").unwrap_or(name);
                stem.starts_with("network") || stem.starts_with("uplink")
            })
        {
            return Err(RuntimeError::IdentityMismatch(
                "recorded private network cannot be disabled for retirement",
            ));
        }
        if !manifest.uplink_intent
            && (manifest.files.contains_key("uplink-prepared.json")
                || manifest.files.contains_key(".staging-uplink-prepared.json"))
        {
            return Err(RuntimeError::IdentityMismatch(
                "prepared uplink lost its intent",
            ));
        }
        self.verify_retirement_physical(id, &manifest)?;
        // A claim with no uplink intent cannot authorize deleting unrelated
        // flows. Initial slot adoption must have established pool emptiness.
        if !manifest.uplink_intent {
            self.require_retired_conntrack_absent(id)?;
        }
        Ok(manifest)
    }

    /// Delete only the recorded stopped claim's exact files and empty folder.
    /// Missing entries are accepted on retry; replacements or new entries are
    /// rejected before deleting any more files. No recursive deletion is used.
    /// # Errors
    /// Any mismatch or unknown physical/conntrack observation leaves release
    /// incomplete. Persist the manifest and retry under the same slot binding.
    pub fn retire(&self, id: &str, manifest: &RetirementManifest) -> Result<(), RuntimeError> {
        self.validate_retirement_manifest(id, manifest)?;
        let gate = self.acquire_helper_gate()?;
        self.retire_claim_locked(id, manifest, gate.as_ref())?;
        self.observe_retired_locked(id, manifest)
    }

    /// Finish physical retirement on a single exclusive slot lock. Install the
    /// original Releasing record before destructive work; the node publishes Free
    /// under this same lock only after the final physical and node observations.
    /// An interruption leaves only the durable manifest for the ordinary recovery path.
    ///
    /// # Errors
    /// Gate, identity, observation, cleanup and publication errors propagate to
    /// the caller, including an uncertain write of either durable slot record.
    pub fn with_slot_retirement<T, E: From<RuntimeError>>(
        &self,
        id: &str,
        manifest: &RetirementManifest,
        install_releasing: impl FnOnce() -> Result<(), E>,
        remove_node_files: impl FnOnce() -> Result<(), E>,
        publish_free: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        self.validate_retirement_manifest(id, manifest)?;
        let gate = self
            .acquire_helper_gate()?
            .ok_or(RuntimeError::InvalidConfiguration(
                "retirement requires an exclusive physical slot",
            ))?;
        install_releasing()?;
        self.retire_claim_locked(id, manifest, Some(&gate))?;
        // Preserve named-resource and claim/flow checks before deleting the
        // original node files. Both complete holder scans run again before Free.
        self.verify_retirement_paths(id, manifest)?;
        self.verify_retired_claim_and_flows(id)?;
        remove_node_files()?;
        self.observe_retired_locked(id, manifest)?;
        publish_free()
    }

    fn retire_claim_locked(
        &self,
        id: &str,
        manifest: &RetirementManifest,
        gate: Option<&super::RuntimeHelperGuard>,
    ) -> Result<(), RuntimeError> {
        self.verify_retirement_physical(id, manifest)?;
        let claim = self.config.chroot_base.join(".claims").join(id);
        let _ = verify_claim(&claim, manifest)?;
        if manifest.uplink_intent {
            self.purge_retired_conntrack(id, gate)?;
        } else {
            self.require_retired_conntrack_absent(id)?;
        }
        retire_claim(&claim, manifest)?;
        Ok(())
    }

    /// Read-only verification of a Free binding, including restart recovery.
    /// # Errors
    /// Rejects residual/recreated claims, physical resources, flows or context.
    pub fn observe_retired(
        &self,
        id: &str,
        manifest: &RetirementManifest,
    ) -> Result<(), RuntimeError> {
        self.validate_retirement_manifest(id, manifest)?;
        let _gate = self.acquire_helper_gate()?;
        self.observe_retired_locked(id, manifest)
    }

    /// Recheck a binding whose complete retirement was durably confirmed Free.
    ///
    /// The node must have persisted Free only after final physical and node
    /// verification under the original incarnation. At that
    /// point no thread or descriptor held the old namespace. Its inode may
    /// subsequently identify an unrelated namespace, so it is no longer a
    /// live identity witness. Named resources, original PID/start, claims and
    /// the exclusive physical address are still checked on every reuse.
    /// # Errors
    /// Rejects changed manifests, helpers, recreated resources or address state.
    pub fn observe_released(
        &self,
        id: &str,
        manifest: &RetirementManifest,
    ) -> Result<(), RuntimeError> {
        self.with_released_slot(id, manifest, || Ok(()))
    }

    /// Recheck the original Free cell and consume the immutable result while
    /// the exact slot gate still excludes reuse.
    /// # Errors
    /// Propagates original physical and caller-side observations.
    pub fn with_released_slot<T, E: From<RuntimeError>>(
        &self,
        id: &str,
        manifest: &RetirementManifest,
        observe: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        self.validate_retirement_manifest(id, manifest)?;
        let _gate = self.acquire_helper_gate()?;
        self.verify_retirement_locations(id, manifest)?;
        self.verify_retired_claim_and_flows(id)?;
        observe()
    }

    fn observe_retired_locked(
        &self,
        id: &str,
        manifest: &RetirementManifest,
    ) -> Result<(), RuntimeError> {
        let manifest_valid = self.retirement_manifest_facts_valid(id, manifest)?;
        let physical_clear = self.observe_retirement_physical(id, manifest)?;
        let (_, claim_present, conntrack_absent) = self.observe_retired_claim_and_flows(id)?;
        if !retirement_observation_ok(
            manifest_valid,
            physical_clear,
            claim_present,
            conntrack_absent,
        ) {
            return Err(RuntimeError::IdentityMismatch(
                "retirement observation incomplete",
            ));
        }
        Ok(())
    }

    fn observe_retired_claim_and_flows(
        &self,
        id: &str,
    ) -> Result<(bool, bool, bool), RuntimeError> {
        let claim_present = path_present(&self.config.chroot_base.join(".claims").join(id))?;
        let conntrack_absent = match self.require_retired_conntrack_absent(id) {
            Ok(()) => true,
            Err(RuntimeError::IdentityMismatch(_)) => false,
            Err(error) => return Err(error),
        };
        let clear = retired_claim_and_flows_clear(claim_present, conntrack_absent);
        Ok((clear, claim_present, conntrack_absent))
    }

    fn verify_retired_claim_and_flows(&self, id: &str) -> Result<(), RuntimeError> {
        let (clear, claim_present, _) = self.observe_retired_claim_and_flows(id)?;
        if !clear {
            let message = if claim_present {
                "retired claim still exists"
            } else {
                "retired flows still exist"
            };
            return Err(RuntimeError::IdentityMismatch(message));
        }
        Ok(())
    }

    fn retirement_manifest_facts_valid(
        &self,
        id: &str,
        manifest: &RetirementManifest,
    ) -> Result<bool, RuntimeError> {
        self.validate_network_id(id)?;
        let facts = RetirementManifestFacts {
            version: manifest.version,
            resource_id_matches: manifest.resource_id == id,
            config_matches: manifest.config == self.config,
            has_host_slot: self.config.host_slot.is_some(),
            all_files_known: manifest
                .files
                .keys()
                .all(|name| known_claim_file(name.as_str())),
            all_files_valid: manifest.files.iter().all(|(name, file)| {
                retired_file_entry_valid(
                    name == "console.log",
                    file.identity.owner,
                    file.digest.is_some(),
                )
            }),
            has_claim: manifest.claim.is_some(),
            claim_owner: manifest.claim.as_ref().map_or(0, |claim| claim.owner),
            files_empty: manifest.files.is_empty(),
            has_record_file: manifest.files.contains_key("record.json"),
            has_aborted_file: manifest.files.contains_key("aborted.json"),
            has_network_file: manifest.files.contains_key("network.json"),
            has_network_intent_file: manifest.files.contains_key("network-intent.json"),
            has_uplink_intent_file: manifest.files.contains_key("uplink-intent.json"),
            has_save_backing_registered: manifest
                .files
                .contains_key(super::save_backing::REGISTERED),
            has_save_backing_removed: manifest.files.contains_key(super::save_backing::REMOVED),
            has_launch_or_uplink_marker: manifest_has_launch_or_uplink_marker(manifest),
            has_process: manifest.process.is_some(),
            process_resource_id_matches: manifest
                .process
                .as_ref()
                .is_some_and(|process| process.resource_id == id),
            process_pid: manifest.process.as_ref().map_or(0, |process| process.pid),
            process_start_time_ticks: manifest
                .process
                .as_ref()
                .map_or(0, |process| process.start_time_ticks),
            process_boot_id_valid: manifest
                .process
                .as_ref()
                .is_some_and(|process| super::helper_gate::valid_boot_id(&process.boot_id)),
            has_namespace: manifest.namespace.is_some(),
            namespace_inode: manifest
                .namespace
                .as_ref()
                .map_or(0, |namespace| namespace.inode),
            unlaunched_network_absence: manifest.unlaunched_network_absence,
            uplink_intent: manifest.uplink_intent,
            has_private_netns: self.config.private_netns.is_some(),
            has_network_or_uplink_file: manifest.files.keys().any(|name| {
                let stem = name.strip_prefix(".staging-").unwrap_or(name);
                stem.starts_with("network") || stem.starts_with("uplink")
            }),
            has_uplink_prepared_file: manifest.files.contains_key("uplink-prepared.json")
                || manifest.files.contains_key(".staging-uplink-prepared.json"),
            has_save_backing: manifest.save_backing.is_some(),
            save_backing_nonzero: manifest
                .save_backing
                .is_some_and(|backing| backing != [0; 32]),
        };
        Ok(validate_retirement_manifest_facts(facts))
    }

    fn validate_retirement_manifest(
        &self,
        id: &str,
        manifest: &RetirementManifest,
    ) -> Result<(), RuntimeError> {
        if !self.retirement_manifest_facts_valid(id, manifest)? {
            return Err(RuntimeError::IdentityMismatch(
                "retirement manifest context",
            ));
        }
        Ok(())
    }

    fn observe_retirement_physical(
        &self,
        id: &str,
        manifest: &RetirementManifest,
    ) -> Result<bool, RuntimeError> {
        let (paths_ok, uid_unheld) = self.observe_retirement_locations(id, manifest)?;
        let has_namespace = manifest.namespace.is_some();
        let namespace_unheld = match &manifest.namespace {
            Some(namespace) => match require_namespace_unheld(Path::new("/proc"), namespace) {
                Ok(()) => true,
                Err(RuntimeError::IdentityMismatch(_)) => false,
                Err(error) => return Err(error),
            },
            None => false,
        };
        Ok(retirement_physical_clear(
            paths_ok,
            uid_unheld,
            has_namespace,
            namespace_unheld,
        ))
    }

    fn verify_retirement_physical(
        &self,
        id: &str,
        manifest: &RetirementManifest,
    ) -> Result<(), RuntimeError> {
        if !self.observe_retirement_physical(id, manifest)? {
            return Err(RuntimeError::IdentityMismatch(
                "retirement physical resources remain",
            ));
        }
        Ok(())
    }

    fn observe_retirement_locations(
        &self,
        id: &str,
        manifest: &RetirementManifest,
    ) -> Result<(bool, bool), RuntimeError> {
        let (paths_ok, _) = self.observe_retirement_paths(id, manifest)?;
        // The original position remains closed and its helper gate is held.
        // UID absence supplements, rather than replaces, the exact process,
        // namespace-holder, backing and exclusive-incarnation obligations.
        let uid_unheld = match super::uid_retirement::require_host_uid_unheld(self.config.vm_uid) {
            Ok(()) => true,
            Err(RuntimeError::IdentityMismatch(_)) => false,
            Err(error) => return Err(error),
        };
        Ok((paths_ok, uid_unheld))
    }

    fn verify_retirement_locations(
        &self,
        id: &str,
        manifest: &RetirementManifest,
    ) -> Result<(), RuntimeError> {
        let (paths_ok, uid_unheld) = self.observe_retirement_locations(id, manifest)?;
        if !paths_ok || !uid_unheld {
            return Err(RuntimeError::IdentityMismatch(
                "retirement physical resources remain",
            ));
        }
        Ok(())
    }

    fn observe_retirement_paths(
        &self,
        id: &str,
        manifest: &RetirementManifest,
    ) -> Result<(bool, &'static str), RuntimeError> {
        let process_live = match &manifest.process {
            Some(process) => verified_process(process)?.is_some(),
            None => false,
        };
        let jail_absent = self.observe_jail(id)? == super::JailObservation::Absent;
        let netns_present = match self.config.private_netns.as_deref() {
            Some(path) => path_present(path)?,
            None => false,
        };
        let cgroup_present = match self
            .config
            .host_resources
            .as_ref()
            .map(|settings| settings.cgroup_parent.join(id))
            .as_deref()
        {
            Some(path) => path_present(path)?,
            None => false,
        };
        let uplink_absent = self.uplink_resources_absent(id)?;
        let ok = retirement_paths_absent(
            process_live,
            jail_absent,
            netns_present,
            cgroup_present,
            uplink_absent,
        );
        let reason = if process_live {
            "retirement process is live"
        } else if !jail_absent {
            "retirement jail is not absent"
        } else if !uplink_absent {
            "retirement uplink remains"
        } else {
            "retirement physical resource remains"
        };
        Ok((ok, reason))
    }

    fn verify_retirement_paths(
        &self,
        id: &str,
        manifest: &RetirementManifest,
    ) -> Result<(), RuntimeError> {
        let (ok, reason) = self.observe_retirement_paths(id, manifest)?;
        if !ok {
            return Err(RuntimeError::IdentityMismatch(reason));
        }
        Ok(())
    }
}

fn manifest_has_launch_or_uplink_marker(manifest: &RetirementManifest) -> bool {
    manifest.files.keys().any(|name| {
        let name = name.strip_prefix(".staging-").unwrap_or(name);
        name == "record.json"
            || name == "failed-prepare.json"
            || name == "network.json"
            || name.starts_with("uplink-")
    })
}

fn permits_unlaunched_namespace_absence(manifest: &RetirementManifest) -> bool {
    permits_unlaunched_namespace_absence_facts(
        manifest.process.is_some(),
        manifest.namespace.is_some(),
        manifest.files.contains_key("aborted.json"),
        manifest.files.contains_key("network-intent.json"),
        manifest_has_launch_or_uplink_marker(manifest),
    )
}

/// Inspect thread namespaces and FD tables, rather than only named handles.
/// A relay may retain an open namespace FD without entering the namespace;
/// non-leader threads may also have their own namespace or descriptor table.
fn require_namespace_unheld(
    proc_root: &Path,
    namespace: &NamespaceIdentity,
) -> Result<(), RuntimeError> {
    for process in fs::read_dir(proc_root)? {
        let process = process?;
        if !numeric_proc_name(&process.file_name()) {
            continue;
        }
        let tasks = match fs::read_dir(process.path().join("task")) {
            Ok(tasks) => tasks,
            Err(error) if process_disappeared(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        for task in tasks {
            let task = task?;
            if !numeric_proc_name(&task.file_name()) {
                continue;
            }
            require_task_namespace_unheld(&task.path(), namespace, || Ok(()))?;
        }
    }
    Ok(())
}

fn require_task_namespace_unheld(
    task: &Path,
    namespace: &NamespaceIdentity,
    after_fd_scan: impl FnOnce() -> Result<(), RuntimeError>,
) -> Result<(), RuntimeError> {
    let descriptors = match fs::read_dir(task.join("fd")) {
        Ok(descriptors) => descriptors,
        Err(error) if process_disappeared(&error) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for descriptor in descriptors {
        let descriptor = descriptor?;
        if numeric_proc_name(&descriptor.file_name()) {
            require_not_namespace_holder(&descriptor.path(), namespace)?;
        }
    }
    // The named handle was already absent before this pass. Check descriptors
    // before membership so a same-PID setns-and-close transition cannot fall
    // between a root-namespace observation and a later empty descriptor list.
    after_fd_scan()?;
    require_not_namespace_holder(&task.join("ns/net"), namespace)
}

fn numeric_proc_name(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .is_some_and(|name| !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_digit()))
}

fn process_disappeared(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
        || error.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error())
}

fn require_not_namespace_holder(
    path: &Path,
    namespace: &NamespaceIdentity,
) -> Result<(), RuntimeError> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if process_disappeared(&error) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if namespace_holder_matches(
        namespace.device,
        namespace.inode,
        metadata.dev(),
        metadata.ino(),
    ) {
        return Err(RuntimeError::IdentityMismatch(
            "retired namespace still held by a process or descriptor",
        ));
    }
    Ok(())
}

fn verify_claim_at(
    parent_dir: &File,
    claim_name: &str,
    manifest: &RetirementManifest,
) -> Result<Option<File>, RuntimeError> {
    let claim_dir = match openat(
        parent_dir,
        claim_name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => File::from(fd),
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => {
            return Err(RuntimeError::IdentityMismatch(
                "retirement claim identity changed",
            ));
        }
        Err(error) => return Err(errno_to_io(error).into()),
    };
    let metadata = claim_dir.metadata()?;
    let entry = statat(parent_dir, claim_name, AtFlags::SYMLINK_NOFOLLOW).map_err(errno_to_io)?;
    if entry.st_dev != metadata.dev() || entry.st_ino != metadata.ino() {
        return Err(RuntimeError::IdentityMismatch(
            "retirement claim identity changed",
        ));
    }
    let expected_stamp = manifest.claim.as_ref().map_or(
        FileIdentityStamp {
            device: 0,
            inode: 0,
            owner: 0,
            mode: 0,
        },
        FileIdentity::stamp,
    );
    if !claim_dir_identity_matches(
        manifest.claim.is_some(),
        expected_stamp,
        metadata.is_dir(),
        FileIdentity::from_metadata(&metadata).stamp(),
    ) {
        return Err(RuntimeError::IdentityMismatch(
            "retirement claim identity changed",
        ));
    }
    for entry in Dir::read_from(&claim_dir).map_err(errno_to_io)? {
        let entry = entry.map_err(errno_to_io)?;
        let raw = entry.file_name().to_bytes();
        if raw == b"." || raw == b".." {
            continue;
        }
        let name = std::str::from_utf8(raw)
            .map_err(|_| RuntimeError::InvalidId)?
            .to_owned();
        let file = manifest
            .files
            .get(&name)
            .ok_or(RuntimeError::IdentityMismatch(
                "unrecorded retirement entry",
            ))?;
        file.verify_at(&claim_dir, &name)?;
    }
    Ok(Some(claim_dir))
}

fn open_claim_parent(path: &Path) -> Result<Option<(File, String)>, RuntimeError> {
    let parent = path.parent().ok_or(RuntimeError::InvalidId)?;
    let claim_name = path
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or(RuntimeError::InvalidId)?
        .to_owned();
    let parent_dir = match open(
        parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => File::from(fd),
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => {
            return Err(RuntimeError::IdentityMismatch(
                "retirement claim identity changed",
            ));
        }
        Err(error) => return Err(errno_to_io(error).into()),
    };
    Ok(Some((parent_dir, claim_name)))
}

fn verify_claim(path: &Path, manifest: &RetirementManifest) -> Result<bool, RuntimeError> {
    let Some((parent_dir, claim_name)) = open_claim_parent(path)? else {
        return Ok(false);
    };
    Ok(verify_claim_at(&parent_dir, &claim_name, manifest)?.is_some())
}

fn retire_claim(path: &Path, manifest: &RetirementManifest) -> Result<(), RuntimeError> {
    let Some((parent_dir, claim_name)) = open_claim_parent(path)? else {
        return Ok(());
    };
    let Some(claim_dir) = verify_claim_at(&parent_dir, &claim_name, manifest)? else {
        // An earlier process may have removed the entry then crashed before
        // syncing its parent. Absence alone is not durable completion.
        parent_dir.sync_all()?;
        return Ok(());
    };
    for (name, file) in &manifest.files {
        match file.verify_at(&claim_dir, name) {
            Ok(()) => {
                unlinkat(&claim_dir, name.as_str(), AtFlags::empty()).map_err(errno_to_io)?;
            }
            Err(RuntimeError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    claim_dir.sync_all()?;
    unlinkat(&parent_dir, claim_name.as_str(), AtFlags::REMOVEDIR).map_err(errno_to_io)?;
    parent_dir.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RuntimeHostSlot;
    use std::{
        io::Write,
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        path::PathBuf,
    };

    const ID: &str = "vm-0123456789abcdef-9000000";

    fn config(base: &Path) -> RuntimeConfig {
        RuntimeConfig {
            workcheckpoint_legacy_mmio: false,
            workcheckpoint_kernel: None,
            guest_instance_id: "guest-instance".into(),
            console_policy: None,
            host_slot: Some(RuntimeHostSlot {
                position: 0,
                helper_gate: crate::RuntimeHelperGate {
                    path: base.join("helper.lock"),
                    device: 1,
                    inode: 1,
                    max_data_routes_per_slot: 2,
                },
                uplink_index: 200,
                vm: 9_000_000,
            }),
            jailer: PathBuf::from("/usr/bin/true"),
            firecracker: PathBuf::from("/usr/bin/true"),
            chroot_base: base.to_owned(),
            kernel: PathBuf::from("/kernel"),
            rootfs: PathBuf::from("/rootfs"),
            vm_uid: 10001,
            vm_gid: 10001,
            vcpu_count: 1,
            memory_mib: 128,
            host_resources: None,
            private_netns: None,
            access_token_hash: None,
        }
    }

    fn fixture() -> (tempfile::TempDir, RetirementManifest) {
        let temp = tempfile::tempdir().unwrap();
        let claim = temp.path().join(".claims").join(ID);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&claim)
            .unwrap();
        let mut files = BTreeMap::new();
        for (name, bytes) in [
            ("record.json", "{\"resource_id\":\"old\"}"),
            ("console.log", "stopped"),
            ("network.json", "{}"),
            (".staging-record.json", "{\"resource_id\":"),
        ] {
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(claim.join(name))
                .unwrap()
                .write_all(bytes.as_bytes())
                .unwrap();
            files.insert(
                name.into(),
                RetiredFile::capture(&claim.join(name), name == "console.log").unwrap(),
            );
        }
        let manifest = RetirementManifest {
            version: 1,
            resource_id: ID.into(),
            config: config(temp.path()),
            claim: Some(FileIdentity::from_metadata(
                &fs::symlink_metadata(claim).unwrap(),
            )),
            files,
            process: None,
            uplink_intent: false,
            namespace: None,
            unlaunched_network_absence: false,
            save_backing: None,
        };
        (temp, manifest)
    }

    #[test]
    fn manifest_storage_bound_covers_all_claim_names_and_numeric_extremes() {
        let (_temp, mut manifest) = fixture();
        let expected = RetirementManifest::maximum_serialized_bytes(&manifest.config, ID).unwrap();
        let sample = manifest.files["record.json"].clone();
        for name in claim_file_names() {
            assert!(known_claim_file(&name));
            let mut file = sample.clone();
            file.identity.device = u64::MAX;
            file.identity.inode = u64::MAX;
            file.identity.owner = u32::MAX;
            file.identity.mode = u32::MAX;
            file.size = u64::MAX;
            file.change_seconds = i64::MIN;
            file.change_nanoseconds = i64::MIN;
            file.digest = Some([u8::MAX; 32]);
            manifest.files.insert(name, file);
        }
        manifest.process = Some(ProcessRecord {
            resource_id: ID.into(),
            pid: u32::MAX,
            start_time_ticks: u64::MAX,
            boot_id: "ffffffff-ffff-ffff-ffff-ffffffffffff".into(),
            launch_cpu_domain: (7936..=8191).collect(),
        });
        manifest.namespace = Some(NamespaceIdentity {
            device: u64::MAX,
            inode: u64::MAX,
        });
        assert!(serde_json::to_vec(&manifest).unwrap().len() as u64 <= expected);
        let prior = expected;
        manifest.config.jailer =
            PathBuf::from(format!("{}suffix", manifest.config.jailer.display()));
        assert_eq!(
            RetirementManifest::maximum_serialized_bytes(&manifest.config, ID).unwrap() - prior,
            6
        );
    }

    #[test]
    fn never_launched_network_failure_requires_abort_and_no_later_launch_evidence() {
        let (_temp, mut manifest) = fixture();
        let entry = manifest.files["network.json"].clone();
        manifest.files.clear();
        manifest
            .files
            .insert("network-intent.json".into(), entry.clone());
        assert!(!permits_unlaunched_namespace_absence(&manifest));
        manifest.files.insert("aborted.json".into(), entry.clone());
        assert!(permits_unlaunched_namespace_absence(&manifest));
        for name in [
            "record.json",
            ".staging-record.json",
            "failed-prepare.json",
            "network.json",
            ".staging-network.json",
            "uplink-intent.json",
            ".staging-uplink-prepared.json",
        ] {
            manifest.files.insert(name.into(), entry.clone());
            assert!(!permits_unlaunched_namespace_absence(&manifest));
            manifest.files.remove(name);
        }
        manifest.namespace = Some(NamespaceIdentity {
            device: 1,
            inode: 1,
        });
        assert!(!permits_unlaunched_namespace_absence(&manifest));
    }

    #[test]
    #[ignore = "requires root for a private physical retirement observation; no KVM or VM"]
    fn never_launched_is_observable_after_reopen_and_refuses_a_claim_or_network() {
        assert_eq!(rustix::process::geteuid().as_raw(), 0);
        let temp = tempfile::tempdir_in("/var/lib").unwrap();
        let mut config = config(temp.path());
        config.vm_uid = 4_118_500;
        config.vm_gid = config.vm_uid;
        config.private_netns = Some(temp.path().join(ID));
        let slot = config.host_slot.as_mut().unwrap();
        slot.uplink_index = 900_001;
        let gate = File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&slot.helper_gate.path)
            .unwrap()
            .metadata()
            .unwrap();
        slot.helper_gate.device = gate.dev();
        slot.helper_gate.inode = gate.ino();
        let reopen = || Runtime {
            config: serde_json::from_slice(&serde_json::to_vec(&config).unwrap()).unwrap(),
        };

        let observations = std::cell::Cell::new(0);
        reopen()
            .require_never_launched(ID, || {
                assert!(reopen().acquire_helper_gate().is_err());
                observations.set(observations.get() + 1);
                Ok::<(), RuntimeError>(())
            })
            .unwrap();
        assert_eq!(observations.get(), 2);
        observations.set(0);
        assert!(matches!(
            reopen().require_never_launched(ID, || {
                assert!(reopen().acquire_helper_gate().is_err());
                observations.set(observations.get() + 1);
                if observations.get() == 2 {
                    return Err(RuntimeError::IdentityMismatch("terminal binding changed"));
                }
                Ok(())
            }),
            Err(RuntimeError::IdentityMismatch("terminal binding changed"))
        ));
        reopen()
            .require_never_launched(ID, || Ok::<(), RuntimeError>(()))
            .unwrap();
        let network = config.private_netns.as_ref().unwrap();
        fs::write(network, []).unwrap();
        assert!(
            reopen()
                .require_never_launched(ID, || Ok::<(), RuntimeError>(()))
                .is_err()
        );
        assert!(network.is_file());
        fs::remove_file(network).unwrap();

        let claim = temp.path().join(".claims").join(ID);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&claim)
            .unwrap();
        assert!(
            reopen()
                .require_never_launched(ID, || Ok::<(), RuntimeError>(()))
                .is_err()
        );
        assert!(claim.is_dir());
    }

    #[test]
    #[ignore = "requires root on isolated Linux for real read-only namespace/conntrack observations"]
    fn durable_free_allows_recycled_namespace_inode_but_not_recreated_resources() {
        assert_eq!(rustix::process::geteuid().as_raw(), 0);
        let temp = tempfile::tempdir_in("/var/lib").unwrap();
        let mut config = config(temp.path());
        config.private_netns = Some(temp.path().join(ID));
        let slot = config.host_slot.as_mut().unwrap();
        slot.uplink_index = 900_001;
        let gate = File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&slot.helper_gate.path)
            .unwrap()
            .metadata()
            .unwrap();
        slot.helper_gate.device = gate.dev();
        slot.helper_gate.inode = gate.ino();
        let runtime = Runtime { config };
        let claim = temp.path().join(".claims").join(ID);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&claim)
            .unwrap();
        runtime
            .write_new_record(
                &claim.join("record.json"),
                &ProcessRecord {
                    resource_id: ID.into(),
                    pid: i32::MAX as u32,
                    start_time_ticks: 1,
                    boot_id: "01234567-89ab-cdef-0123-456789abcdef".into(),
                    launch_cpu_domain: vec![0],
                },
            )
            .unwrap();
        // Synthetic stopped identity: no VM or namespace is created by this
        // component fixture. Real host inventory must establish absence.
        runtime
            .write_new_record(
                &claim.join("network.json"),
                &NetworkRecord {
                    resource_id: ID.into(),
                    namespace_inode: u64::MAX,
                    namespace_device: Some(u64::MAX),
                },
            )
            .unwrap();
        let mut manifest = runtime.retirement_manifest(ID).unwrap();
        runtime.retire(ID, &manifest).unwrap();
        runtime.observe_retired(ID, &manifest).unwrap();
        let persisted = serde_json::to_vec(&manifest).unwrap();
        manifest = serde_json::from_slice(&persisted).unwrap();
        // Deterministic collision injection after complete retirement: model
        // the old numeric ID now belonging to an unrelated live namespace.
        // No production witness or kernel namespace is modified.
        let current = fs::metadata("/proc/self/ns/net").unwrap();
        manifest.namespace = Some(NamespaceIdentity {
            device: current.dev(),
            inode: current.ino(),
        });
        assert!(runtime.observe_retired(ID, &manifest).is_err());
        runtime.observe_released(ID, &manifest).unwrap();
        fs::create_dir(&claim).unwrap();
        assert!(runtime.observe_released(ID, &manifest).is_err());
        fs::remove_dir(&claim).unwrap();
        let namespace = runtime.config.private_netns.as_ref().unwrap();
        fs::write(namespace, b"foreign named resource").unwrap();
        assert!(runtime.observe_released(ID, &manifest).is_err());
        assert_eq!(fs::read(namespace).unwrap(), b"foreign named resource");
        fs::remove_file(namespace).unwrap();
        runtime.observe_released(ID, &manifest).unwrap();
        assert!(!claim.exists());
    }

    #[test]
    fn fd_to_namespace_transition_at_observation_boundary_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let task = temp.path().join("task");
        fs::create_dir_all(task.join("ns")).unwrap();
        fs::create_dir(task.join("fd")).unwrap();
        let held = temp.path().join("old-inode");
        fs::write(&held, b"namespace fixture").unwrap();
        fs::write(task.join("ns/net"), b"different namespace").unwrap();
        let metadata = fs::metadata(&held).unwrap();
        let namespace = NamespaceIdentity {
            device: metadata.dev(),
            inode: metadata.ino(),
        };
        assert!(
            require_task_namespace_unheld(&task, &namespace, || {
                fs::remove_file(task.join("ns/net"))?;
                fs::hard_link(&held, task.join("ns/net"))?;
                Ok(())
            })
            .is_err()
        );
    }

    #[test]
    fn namespace_scan_rejects_live_thread_and_open_fd_after_named_handle_disappears() {
        let temp = tempfile::tempdir().unwrap();
        let task = temp.path().join("123/task/124");
        fs::create_dir_all(task.join("ns")).unwrap();
        fs::create_dir(task.join("fd")).unwrap();
        let original = temp.path().join("namespace");
        fs::write(&original, b"namespace inode fixture").unwrap();
        let metadata = fs::metadata(&original).unwrap();
        let namespace = NamespaceIdentity {
            device: metadata.dev(),
            inode: metadata.ino(),
        };
        fs::hard_link(&original, task.join("ns/net")).unwrap();
        fs::remove_file(&original).unwrap();
        assert!(require_namespace_unheld(temp.path(), &namespace).is_err());
        fs::rename(task.join("ns/net"), task.join("fd/7")).unwrap();
        // The task need not be inside the namespace to keep it alive.
        assert!(require_namespace_unheld(temp.path(), &namespace).is_err());
        fs::remove_file(task.join("fd/7")).unwrap();
        assert!(require_namespace_unheld(temp.path(), &namespace).is_ok());
    }

    #[test]
    fn namespace_scan_does_not_confuse_inode_on_another_device_and_fails_unknown() {
        let temp = tempfile::tempdir().unwrap();
        let task = temp.path().join("1/task/2");
        fs::create_dir_all(task.join("ns")).unwrap();
        fs::create_dir(task.join("fd")).unwrap();
        fs::write(task.join("ns/net"), b"fixture").unwrap();
        let metadata = fs::metadata(task.join("ns/net")).unwrap();
        let namespace = NamespaceIdentity {
            device: metadata.dev() + 1,
            inode: metadata.ino(),
        };
        assert!(require_namespace_unheld(temp.path(), &namespace).is_ok());
        fs::remove_dir(task.join("fd")).unwrap();
        fs::write(task.join("fd"), b"unobservable descriptor table").unwrap();
        assert!(require_namespace_unheld(temp.path(), &namespace).is_err());
    }

    #[test]
    fn serialized_manifest_resumes_every_partial_claim_deletion() {
        for deleted in 0..=4 {
            let (temp, manifest) = fixture();
            let claim = temp.path().join(".claims").join(ID);
            let persisted = serde_json::to_vec(&manifest).unwrap();
            for name in manifest.files.keys().take(deleted) {
                fs::remove_file(claim.join(name)).unwrap();
            }
            let restored: RetirementManifest = serde_json::from_slice(&persisted).unwrap();
            retire_claim(&claim, &restored).unwrap();
            assert!(!claim.exists());
            retire_claim(&claim, &restored).unwrap();
        }
    }

    #[test]
    fn unlaunched_claim_partial_process_stage_is_removed_only_by_saved_manifest() {
        let (temp, mut manifest) = fixture();
        let claim = temp.path().join(".claims").join(ID);
        fs::remove_file(claim.join("record.json")).unwrap();
        manifest.files.remove("record.json");
        let aborted = claim.join("aborted.json");
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&aborted)
            .unwrap()
            .write_all(b"{\"resource_id\":\"vm-test\"}")
            .unwrap();
        manifest.files.insert(
            "aborted.json".into(),
            RetiredFile::capture(&aborted, false).unwrap(),
        );
        assert!(manifest.process.is_none());
        assert!(manifest.files.contains_key(".staging-record.json"));
        let persisted = serde_json::to_vec(&manifest).unwrap();
        let recovered: RetirementManifest = serde_json::from_slice(&persisted).unwrap();
        retire_claim(&claim, &recovered).unwrap();
        assert!(!claim.exists());
    }

    #[test]
    fn replaced_file_is_not_deleted_and_other_files_remain() {
        let (temp, manifest) = fixture();
        let claim = temp.path().join(".claims").join(ID);
        fs::rename(claim.join("network.json"), temp.path().join("old-network")).unwrap();
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(claim.join("network.json"))
            .unwrap()
            .write_all(b"{}")
            .unwrap();
        assert!(retire_claim(&claim, &manifest).is_err());
        assert!(claim.join("record.json").exists());
        assert!(claim.join("console.log").exists());
        assert!(claim.join("network.json").exists());
    }

    #[test]
    fn changed_record_or_unrecognized_entry_blocks_all_deletion() {
        let (temp, manifest) = fixture();
        let claim = temp.path().join(".claims").join(ID);
        fs::write(claim.join("network.json"), b"[]").unwrap();
        assert!(retire_claim(&claim, &manifest).is_err());
        assert!(claim.join("record.json").exists());
        let (temp, manifest) = fixture();
        let claim = temp.path().join(".claims").join(ID);
        fs::write(claim.join("foreign"), b"do not delete").unwrap();
        assert!(retire_claim(&claim, &manifest).is_err());
        assert!(claim.join("record.json").exists());
    }

    #[test]
    fn replaced_directory_or_symlink_is_not_adopted() {
        let (temp, manifest) = fixture();
        let claim = temp.path().join(".claims").join(ID);
        fs::rename(&claim, temp.path().join("old")).unwrap();
        fs::DirBuilder::new().mode(0o700).create(&claim).unwrap();
        assert!(retire_claim(&claim, &manifest).is_err());
        fs::remove_dir(&claim).unwrap();
        std::os::unix::fs::symlink(temp.path().join("old"), &claim).unwrap();
        assert!(retire_claim(&claim, &manifest).is_err());
        assert!(temp.path().join("old").join("record.json").exists());
    }

    #[test]
    fn absent_claim_manifest_cannot_delete_a_later_claim() {
        let (temp, mut manifest) = fixture();
        manifest.claim = None;
        manifest.files.clear();
        let claim = temp.path().join(".claims").join(ID);
        assert!(retire_claim(&claim, &manifest).is_err());
        assert!(claim.join("record.json").exists());
    }

    #[test]
    fn stale_context_and_unknown_manifest_version_fail_before_host_access() {
        let (temp, mut manifest) = fixture();
        // No claim is needed to check all permanent/configuration bindings.
        manifest.claim = None;
        manifest.files.clear();
        let runtime = Runtime {
            config: config(temp.path()),
        };
        assert!(runtime.validate_retirement_manifest(ID, &manifest).is_ok());
        let mut changed = manifest.clone();
        changed.config.host_slot.as_mut().unwrap().vm += 1;
        assert!(runtime.retire(ID, &changed).is_err());
        changed = manifest.clone();
        changed.config.host_slot.as_mut().unwrap().position += 1;
        assert!(runtime.observe_retired(ID, &changed).is_err());
        changed = manifest.clone();
        changed.config.host_slot.as_mut().unwrap().uplink_index += 1;
        assert!(runtime.retire(ID, &changed).is_err());
        changed = manifest.clone();
        changed.config.vm_uid += 1;
        assert!(runtime.retire(ID, &changed).is_err());
        changed = manifest.clone();
        changed.version += 1;
        assert!(runtime.retire(ID, &changed).is_err());
        assert!(
            runtime
                .retire("vm-0123456789abcdef-9000001", &manifest)
                .is_err()
        );
    }

    #[test]
    fn manifest_shape_and_records_are_bounded() {
        let (temp, manifest) = fixture();
        assert!(serde_json::to_vec(&manifest).unwrap().len() < 4096);
        let record = temp.path().join("large-record.json");
        let file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&record)
            .unwrap();
        file.set_len(MAX_CLAIM_RECORD_BYTES + 1).unwrap();
        assert!(RetiredFile::capture(&record, false).is_err());
        assert!(RetiredFile::capture(&record, true).is_ok());
    }

    #[test]
    fn validate_retirement_manifest_enforces_private_netns_uplink_and_process_identity() {
        let (temp, base) = fixture();
        let entry = base.files["network.json"].clone();
        let runtime = Runtime {
            config: config(temp.path()),
        };

        // 1. private_netns: None must reject network* / uplink* claim files.
        let mut net_manifest = base.clone();
        net_manifest.claim = None;
        net_manifest.files.clear();
        net_manifest
            .files
            .insert(".staging-network.json".into(), entry.clone());
        assert!(
            runtime
                .validate_retirement_manifest(ID, &net_manifest)
                .is_err(),
            "private_netns: None must reject .staging-network.json"
        );

        // 2. uplink_intent: false must reject uplink-prepared.json.
        let mut uplink_manifest = base.clone();
        uplink_manifest.config.private_netns = Some(PathBuf::from(format!("/run/netns/{ID}")));
        uplink_manifest.claim = None;
        uplink_manifest.files.clear();
        uplink_manifest
            .files
            .insert("uplink-prepared.json".into(), entry.clone());
        assert!(
            runtime
                .validate_retirement_manifest(ID, &uplink_manifest)
                .is_err(),
            "uplink_intent: false must reject uplink-prepared.json"
        );

        // 3. process.pid > i32::MAX and invalid boot_id must be rejected.
        let mut proc_manifest = base;
        proc_manifest.config.private_netns = Some(PathBuf::from(format!("/run/netns/{ID}")));
        proc_manifest.namespace = Some(NamespaceIdentity {
            device: 1,
            inode: 2,
        });
        proc_manifest.process = Some(ProcessRecord {
            resource_id: ID.into(),
            pid: (i32::MAX as u32) + 1,
            start_time_ticks: 10,
            boot_id: "01234567-89ab-cdef-0123-456789abcdef".into(),
            launch_cpu_domain: vec![0],
        });
        assert!(
            runtime
                .validate_retirement_manifest(ID, &proc_manifest)
                .is_err(),
            "process.pid > i32::MAX must be rejected"
        );

        proc_manifest.process.as_mut().unwrap().pid = 100;
        proc_manifest.process.as_mut().unwrap().boot_id = "not-a-valid-boot-id".into();
        assert!(
            runtime
                .validate_retirement_manifest(ID, &proc_manifest)
                .is_err(),
            "invalid process.boot_id must be rejected"
        );
    }

    #[test]
    fn retired_file_capture_and_retire_claim_reject_symlinks_via_dirfd() {
        let (temp, manifest) = fixture();
        let claim = temp.path().join(".claims").join(ID);
        let link = temp.path().join("symlink-target");
        fs::write(&link, b"target").unwrap();
        fs::remove_file(claim.join("network.json")).unwrap();
        std::os::unix::fs::symlink(&link, claim.join("network.json")).unwrap();
        assert!(RetiredFile::capture(&claim.join("network.json"), false).is_err());
        assert!(retire_claim(&claim, &manifest).is_err());
        assert!(link.exists());
    }

    #[test]
    fn verify_claim_at_rejects_absent_manifest_claim_when_directory_exists() {
        let (temp, mut manifest) = fixture();
        manifest.claim = None;
        let claim = temp.path().join(".claims").join(ID);
        let (parent_dir, claim_name) = open_claim_parent(&claim).unwrap().unwrap();
        let err = verify_claim_at(&parent_dir, &claim_name, &manifest).unwrap_err();
        assert!(matches!(
            err,
            RuntimeError::IdentityMismatch("retirement claim identity changed")
        ));
    }
}
