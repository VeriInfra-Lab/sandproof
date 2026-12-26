//! Pure acceptance guards used by the real snapshot store, bundle, and diff paths.
//! Fields are single Metadata/stamp observations of already-open descriptors;
//! these guards do not acquire descriptors or establish writer exclusion.

#[derive(Clone, Copy, Debug)]
pub(crate) struct SnapshotFileFacts {
    pub owner: u32,
    pub mode: u32,
    pub regular: bool,
    pub links: u64,
    pub length: u64,
}

pub(crate) fn accepts(facts: SnapshotFileFacts, expected_owner: u32, max_length: u64) -> bool {
    // Keep the exact Unix group/other mask visible to review and extraction.
    let group_other_permissions = facts.mode & 0o077;
    facts.regular
        && facts.owner == expected_owner
        && group_other_permissions == 0
        && facts.links == 1
        && facts.length > 0
        && facts.length <= max_length
}

/// Sealed bundle files (`manifest.json`, state, memory, disk) require strict `0400` mode
/// in addition to `accepts`.
pub(crate) fn accepts_sealed_file(
    facts: SnapshotFileFacts,
    expected_owner: u32,
    max_length: u64,
) -> bool {
    accepts(facts, expected_owner, max_length) && (facts.mode & 0o7777) == 0o400
}

/// Trusted parent/store directory guard used by `snapshot_store::trusted_directory`.
#[allow(clippy::verbose_bit_mask)]
pub(crate) fn accepts_trusted_directory(
    is_dir: bool,
    uid: u32,
    mode: u32,
    expected_owner: u32,
    private: bool,
) -> bool {
    if !is_dir {
        return false;
    }
    if uid != 0 && uid != expected_owner {
        return false;
    }
    if (mode & 0o022) != 0 && !(uid == 0 && (mode & 0o1000) != 0) {
        return false;
    }
    if private {
        uid == expected_owner && (mode & 0o077) == 0
    } else {
        true
    }
}

/// Sealed capture bundle directory must belong to `expected_owner` with exact `0500` mode.
pub(crate) fn accepts_sealed_bundle_dir(uid: u32, mode: u32, expected_owner: u32) -> bool {
    uid == expected_owner && (mode & 0o7777) == 0o500
}

/// Publication precondition: non-empty bounded manifest, matching measurements,
/// and all three required full-snapshot artifacts (State, Memory, Disk).
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn accepts_publish_requirements(
    manifest_len: usize,
    max_manifest_bytes: usize,
    measurements_match: bool,
    has_state: bool,
    has_memory: bool,
    has_disk: bool,
) -> bool {
    manifest_len > 0
        && manifest_len <= max_manifest_bytes
        && measurements_match
        && has_state
        && has_memory
        && has_disk
}

/// Post-measurement TOCTOU guard shared by `LinearSha256` and `Merkle4M`:
/// file stamp must stay unchanged and no trailing bytes may appear beyond EOF.
pub(crate) fn accepts_stamped_measurement(stamp_matches: bool, extra_bytes_read: usize) -> bool {
    stamp_matches && extra_bytes_read == 0
}

/// Live capture handoff guard: key, directory stamp, manifest stamp, and manifest SHA-256
/// must all match the sealed bundle observed on disk.
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn accepts_live_handoff_header(
    key_matches: bool,
    dir_stamp_matches: bool,
    manifest_stamp_matches: bool,
    manifest_digest_matches: bool,
) -> bool {
    key_matches && dir_stamp_matches && manifest_stamp_matches && manifest_digest_matches
}

/// LRU verification cache epoch barrier: if a failure was recorded strictly after
/// `start_epoch`, this stale open must not install its measurement into the cache.
/// Un-epoched installs (`None`) may never overwrite a recorded failure barrier (`Some(_)`).
pub(crate) fn cache_epoch_permits_install(
    start_epoch: Option<u64>,
    latest_failed_epoch: Option<u64>,
) -> bool {
    match (start_epoch, latest_failed_epoch) {
        (Some(start), Some(failed_at)) => failed_at <= start,
        (None, Some(_)) => false,
        (_, None) => true,
    }
}

/// Private diff-restore backing memory guard (`0o7777` rejects suid/sgid/sticky bits too).
#[allow(clippy::too_many_arguments)]
pub(crate) fn accepts_backing_memory_facts(
    is_file: bool,
    length: u64,
    expected_size: u64,
    links: u64,
    uid: u32,
    required_user: u32,
    gid: u32,
    required_group: u32,
    mode: u32,
) -> bool {
    is_file
        && length == expected_size
        && links == 1
        && uid == required_user
        && gid == required_group
        && (mode & 0o7777) == 0o400
}

#[cfg(test)]
mod tests {
    use super::cache_epoch_permits_install;

    #[test]
    fn cache_epoch_barrier_blocks_unepoched_and_stale_installs() {
        assert!(!cache_epoch_permits_install(None, Some(1)));
        assert!(!cache_epoch_permits_install(Some(1), Some(2)));
        assert!(cache_epoch_permits_install(Some(2), Some(2)));
        assert!(cache_epoch_permits_install(Some(3), Some(2)));
        assert!(cache_epoch_permits_install(None, None));
        assert!(cache_epoch_permits_install(Some(0), None));
    }
}
