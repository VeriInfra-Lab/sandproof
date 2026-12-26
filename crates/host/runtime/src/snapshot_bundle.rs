//! Read-only reopening of an original published bundle, not restore authority.
use super::{
    DigestScheme, FileStamp, SnapshotArtifact, SnapshotFileMeasurement, SnapshotStore,
    clone_whole_file, file_facts, invalid, key_name, matches_entry, merkle, os_error,
};
use crate::RuntimeError;
use rustix::fs::{self, Mode, OFlags};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    ffi::OsStr,
    fs::File,
    io::Read,
    os::unix::fs::{MetadataExt, PermissionsExt},
    sync::Mutex,
};

/// Measurements carried once by the exact live capture worker over its bound
/// pipe. They are not recovered from disk and convey no publication authority.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveCaptureHandoff {
    directory_key: [u8; 32],
    directory: FileStamp,
    manifest: FileStamp,
    manifest_sha256: [u8; 32],
    // The existing bundle format fixes the order as state, RAM, disk zero.
    files: [(FileStamp, [u8; 32]); 3],
}

#[derive(Clone, Copy)]
enum Measurements<'a> {
    Cache,
    Fresh,
    Live(&'a LiveCaptureHandoff),
}

const NAMES: [&str; 4] = ["manifest.json", "state.bin", "memory.bin", "disk-0.img"];

/// Upper bounds come from the original work and fixed physical profile.
#[derive(Clone, Copy, Debug)]
pub struct BundleReadLimits {
    pub state_bytes: u64,
    pub memory_bytes: u64,
    pub disk_bytes: u64,
}

pub(super) struct OriginalFile {
    pub(super) file: File,
    pub(super) stamp: FileStamp,
    pub(super) measurement: SnapshotFileMeasurement,
}

pub(crate) const BUNDLE_CACHE_CAPACITY: usize = 64;

#[derive(Clone)]
pub(super) struct CachedBundle {
    pub(super) directory_key: [u8; 32],
    pub(super) digest_scheme: DigestScheme,
    pub(super) files: Vec<(FileStamp, SnapshotFileMeasurement)>,
}

impl CachedBundle {
    fn find(
        &self,
        scheme: DigestScheme,
        artifact: SnapshotArtifact,
        stamp: &FileStamp,
    ) -> Option<SnapshotFileMeasurement> {
        if self.digest_scheme != scheme {
            return None;
        }
        self.files
            .iter()
            .find(|(previous, measurement)| previous == stamp && measurement.artifact == artifact)
            .map(|(_, measurement)| measurement.clone())
    }
}

/// Bounded LRU(64) cache of recently verified bundles per protected store.
/// No file descriptors or durable authority are retained. Reopening the
/// deployment starts empty.
#[derive(Clone)]
pub(crate) struct BundleMeasurements {
    pub(super) directory_key: [u8; 32],
    entries: VecDeque<CachedBundle>,
    epoch: u64,
    failed_epochs: VecDeque<([u8; 32], u64)>,
    min_evicted_failed_epoch: u64,
}

impl BundleMeasurements {
    fn new() -> Self {
        Self {
            directory_key: [0_u8; 32],
            entries: VecDeque::with_capacity(BUNDLE_CACHE_CAPACITY),
            epoch: 0,
            failed_epochs: VecDeque::with_capacity(BUNDLE_CACHE_CAPACITY),
            min_evicted_failed_epoch: 0,
        }
    }

    fn sync_mru_key(&mut self) {
        self.directory_key = self
            .entries
            .back()
            .map_or([0_u8; 32], |entry| entry.directory_key);
    }

    pub(super) fn evict_key(&mut self, directory_key: [u8; 32]) {
        self.entries
            .retain(|entry| entry.directory_key != directory_key);
        self.sync_mru_key();
    }

    fn insert_mru(
        &mut self,
        directory_key: [u8; 32],
        digest_scheme: DigestScheme,
        files: Vec<(FileStamp, SnapshotFileMeasurement)>,
    ) {
        if let Some(pos) = self.entries.iter().position(|entry| {
            entry.directory_key == directory_key && entry.digest_scheme == digest_scheme
        }) {
            self.entries.remove(pos);
        }
        if self.entries.len() >= BUNDLE_CACHE_CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back(CachedBundle {
            directory_key,
            digest_scheme,
            files,
        });
        self.directory_key = directory_key;
    }

    fn take_for_open(
        slot: &Mutex<Option<Self>>,
        directory_key: [u8; 32],
        digest_scheme: DigestScheme,
        source: Measurements<'_>,
    ) -> Result<(Option<CachedBundle>, u64), RuntimeError> {
        let mut guard = slot
            .lock()
            .map_err(|_| invalid("bundle verification cache unavailable"))?;
        let Some(cache) = guard.as_mut() else {
            return Ok((None, 0));
        };
        let removed = cache
            .entries
            .iter()
            .position(|entry| {
                entry.directory_key == directory_key && entry.digest_scheme == digest_scheme
            })
            .and_then(|pos| cache.entries.remove(pos));
        cache.sync_mru_key();
        let start_epoch = cache.epoch;
        let usable = if matches!(source, Measurements::Cache) {
            removed
        } else {
            None
        };
        Ok((usable, start_epoch))
    }

    fn record_failure(slot: &Mutex<Option<Self>>, directory_key: [u8; 32]) {
        let Ok(mut guard) = slot.lock() else {
            return;
        };
        let cache = guard.get_or_insert_with(Self::new);
        cache
            .entries
            .retain(|entry| entry.directory_key != directory_key);
        cache.epoch = cache.epoch.saturating_add(1);
        let failure_epoch = cache.epoch;
        if let Some(pos) = cache
            .failed_epochs
            .iter()
            .position(|(key, _)| *key == directory_key)
        {
            cache.failed_epochs.remove(pos);
        }
        if cache.failed_epochs.len() >= BUNDLE_CACHE_CAPACITY
            && let Some((_, evicted_epoch)) = cache.failed_epochs.pop_front()
        {
            cache.min_evicted_failed_epoch = cache.min_evicted_failed_epoch.max(evicted_epoch);
        }
        cache
            .failed_epochs
            .push_back((directory_key, failure_epoch));
        cache.sync_mru_key();
    }

    pub(super) fn current_epoch(slot: &Mutex<Option<Self>>) -> Result<u64, RuntimeError> {
        let guard = slot
            .lock()
            .map_err(|_| invalid("bundle verification cache unavailable"))?;
        Ok(guard.as_ref().map_or(0, |cache| cache.epoch))
    }

    pub(super) fn record_success(
        slot: &Mutex<Option<Self>>,
        directory_key: [u8; 32],
        digest_scheme: DigestScheme,
        files: Vec<(FileStamp, SnapshotFileMeasurement)>,
        start_epoch: Option<u64>,
    ) -> Result<(), RuntimeError> {
        let mut guard = slot
            .lock()
            .map_err(|_| invalid("bundle verification cache unavailable"))?;
        let cache = guard.get_or_insert_with(Self::new);
        let latest_failed = cache
            .failed_epochs
            .iter()
            .filter(|(key, _)| *key == directory_key)
            .map(|(_, failed_at)| *failed_at)
            .max();
        let min_evicted =
            (cache.min_evicted_failed_epoch > 0).then_some(cache.min_evicted_failed_epoch);
        if !crate::snapshot_policy::cache_epoch_permits_install(
            start_epoch,
            latest_failed.max(min_evicted),
        ) {
            return Ok(());
        }
        cache.insert_mru(directory_key, digest_scheme, files);
        Ok(())
    }
}

/// Existing bytes checked through retained original descriptors. This value
/// does not prove capture provenance, database registration, pin or stop rights.
pub struct SnapshotBundle {
    pub(super) parent: File,
    pub(super) directory: File,
    pub(super) directory_key: [u8; 32],
    pub(super) owner: u32,
    pub(super) manifest_file: File,
    pub(super) manifest_stamp: FileStamp,
    manifest: Vec<u8>,
    pub(super) files: Vec<OriginalFile>,
}

fn names_only(directory: &File) -> Result<(), RuntimeError> {
    let mut found = Vec::new();
    for item in fs::Dir::read_from(directory).map_err(os_error)? {
        let item = item.map_err(os_error)?;
        let name = item.file_name().to_bytes();
        if name != b"." && name != b".." {
            let name = std::str::from_utf8(name).map_err(|_| invalid("bundle file name"))?;
            if !NAMES.contains(&name) || found.iter().any(|value| value == name) {
                return Err(invalid("unknown or duplicate bundle file"));
            }
            found.push(name.to_owned());
        }
    }
    if found.len() != NAMES.len() {
        return Err(invalid("missing full bundle file"));
    }
    Ok(())
}

pub(super) fn original_file(
    directory: &File,
    name: &str,
    owner: u32,
    limit: u64,
) -> Result<File, RuntimeError> {
    let file = File::from(
        fs::openat(
            directory,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .map_err(os_error)?,
    );
    let metadata = file.metadata()?;
    if !crate::snapshot_policy::accepts_sealed_file(file_facts(&metadata), owner, limit) {
        return Err(invalid("sealed source type, owner, links, length or mode"));
    }
    matches_entry(directory, OsStr::new(name), &file)?;
    Ok(file)
}

fn read_manifest(directory: &File, owner: u32) -> Result<(File, FileStamp, Vec<u8>), RuntimeError> {
    let mut manifest_file = original_file(
        directory,
        "manifest.json",
        owner,
        super::MAX_MANIFEST_BYTES as u64,
    )?;
    let manifest_stamp = FileStamp::from_metadata(&manifest_file.metadata()?);
    let mut manifest = Vec::new();
    manifest
        .try_reserve_exact(
            usize::try_from(manifest_stamp.length).map_err(|_| invalid("manifest length"))?,
        )
        .map_err(|_| invalid("manifest allocation"))?;
    Read::by_ref(&mut manifest_file)
        .take(super::MAX_MANIFEST_BYTES as u64 + 1)
        .read_to_end(&mut manifest)?;
    if manifest.len() as u64 != manifest_stamp.length {
        return Err(invalid("manifest changed during read"));
    }
    Ok((manifest_file, manifest_stamp, manifest))
}

#[cfg(test)]
fn measure(
    file: &mut File,
    artifact: SnapshotArtifact,
) -> Result<(SnapshotFileMeasurement, FileStamp), RuntimeError> {
    measure_with_scheme(file, artifact, DigestScheme::LinearSha256)
}

fn measure_with_scheme(
    file: &mut File,
    artifact: SnapshotArtifact,
    scheme: DigestScheme,
) -> Result<(SnapshotFileMeasurement, FileStamp), RuntimeError> {
    let before = FileStamp::from_metadata(&file.metadata()?);
    let sha256 = match scheme {
        DigestScheme::LinearSha256 => super::hash_file_streaming(
            file,
            &before,
            "sealed source changed during read",
            "sealed source changed during read",
            None,
            |_| Ok(()),
        )?,
        DigestScheme::Merkle4M => merkle::hash_file_merkle_stamped(
            file,
            &before,
            "sealed source changed during read",
            "sealed source changed during read",
            None,
            None,
        )?,
    };
    Ok((
        SnapshotFileMeasurement {
            artifact,
            length: before.length,
            sha256,
        },
        before,
    ))
}

fn measure_uncached_entries(
    opened_files: &mut [(SnapshotArtifact, File)],
    resolved: &mut [Option<(SnapshotFileMeasurement, FileStamp)>],
    measure_batch: impl FnOnce(
        &mut [(SnapshotArtifact, &mut File)],
    ) -> Result<Vec<(SnapshotFileMeasurement, FileStamp)>, RuntimeError>,
) -> Result<(), RuntimeError> {
    let uncached_indices: Vec<usize> = resolved
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| item.is_none().then_some(idx))
        .collect();
    if uncached_indices.is_empty() {
        return Ok(());
    }
    let mut batch: Vec<(SnapshotArtifact, &mut File)> = Vec::with_capacity(uncached_indices.len());
    let mut iter_files = opened_files.iter_mut();
    let mut cursor = 0;
    for &target_idx in &uncached_indices {
        while cursor < target_idx {
            let _ = iter_files.next();
            cursor += 1;
        }
        let (artifact, file) = iter_files
            .next()
            .ok_or_else(|| invalid("missing uncached bundle file"))?;
        cursor += 1;
        batch.push((*artifact, file));
    }
    let measured = measure_batch(&mut batch)?;
    if measured.len() != uncached_indices.len() {
        return Err(invalid("unexpected bundle measurement count"));
    }
    for (idx, item) in uncached_indices.into_iter().zip(measured) {
        resolved[idx] = Some(item);
    }
    Ok(())
}

fn measure_uncached_parallel_with_scheme(
    items: &mut [(SnapshotArtifact, &mut File)],
    scheme: DigestScheme,
) -> Result<Vec<(SnapshotFileMeasurement, FileStamp)>, RuntimeError> {
    if items.len() <= 1 {
        return items
            .iter_mut()
            .map(|(artifact, file)| measure_with_scheme(file, *artifact, scheme))
            .collect();
    }
    let results: Vec<Result<(SnapshotFileMeasurement, FileStamp), RuntimeError>> =
        std::thread::scope(|scope| {
            let handles: Vec<_> = items
                .iter_mut()
                .map(|(artifact, file)| {
                    let artifact = *artifact;
                    scope.spawn(move || measure_with_scheme(file, artifact, scheme))
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .unwrap_or_else(|_| Err(invalid("bundle measurement worker panicked")))
                })
                .collect()
        });
    results.into_iter().collect()
}

impl SnapshotStore {
    /// Reopen one existing original key; never creates, republishes or adopts a
    /// stage. The caller still establishes the original accepted work/pin.
    /// # Errors
    /// Rejects links, extra/missing files, mode changes and changed identities.
    pub fn open_bundle(
        &self,
        directory_key: [u8; 32],
        limits: BundleReadLimits,
    ) -> Result<SnapshotBundle, RuntimeError> {
        self.open_bundle_with_scheme(directory_key, limits, self.digest_scheme)
    }

    /// Reopen one existing original key using an explicit `DigestScheme` for uncached verification.
    /// # Errors
    /// Rejects links, extra/missing files, mode changes and changed identities.
    pub fn open_bundle_with_scheme(
        &self,
        directory_key: [u8; 32],
        limits: BundleReadLimits,
        scheme: DigestScheme,
    ) -> Result<SnapshotBundle, RuntimeError> {
        self.open_bundle_with_batch(
            directory_key,
            limits,
            scheme,
            Measurements::Cache,
            |items| measure_uncached_parallel_with_scheme(items, scheme),
        )
    }

    pub(crate) fn open_bundle_after_capture(
        &self,
        directory_key: [u8; 32],
        limits: BundleReadLimits,
        handoff: Option<&LiveCaptureHandoff>,
    ) -> Result<SnapshotBundle, RuntimeError> {
        let scheme = self.digest_scheme;
        if let Some(handoff) = handoff
            && let Ok(bundle) = self.open_bundle_with_batch(
                directory_key,
                limits,
                scheme,
                Measurements::Live(handoff),
                |items| measure_uncached_parallel_with_scheme(items, scheme),
            )
        {
            return Ok(bundle);
        }
        self.open_bundle_with_batch(
            directory_key,
            limits,
            scheme,
            Measurements::Fresh,
            |items| measure_uncached_parallel_with_scheme(items, scheme),
        )
    }

    #[cfg(test)]
    fn open_bundle_after_capture_measuring(
        &self,
        directory_key: [u8; 32],
        limits: BundleReadLimits,
        handoff: Option<&LiveCaptureHandoff>,
        mut measure_file: impl FnMut(
            &mut File,
            SnapshotArtifact,
        )
            -> Result<(SnapshotFileMeasurement, FileStamp), RuntimeError>,
    ) -> Result<SnapshotBundle, RuntimeError> {
        if let Some(handoff) = handoff
            && let Ok(bundle) = self.open_bundle_measuring(
                directory_key,
                limits,
                Measurements::Live(handoff),
                &mut measure_file,
            )
        {
            return Ok(bundle);
        }
        // The caller still checks these measurements against the original
        // completion and manifest. Do not reuse any process-local measurements
        // when a live handoff was unavailable or failed an identity check.
        self.open_bundle_measuring(directory_key, limits, Measurements::Fresh, measure_file)
    }

    #[cfg(test)]
    fn open_bundle_measuring(
        &self,
        directory_key: [u8; 32],
        limits: BundleReadLimits,
        source: Measurements<'_>,
        mut measure_file: impl FnMut(
            &mut File,
            SnapshotArtifact,
        )
            -> Result<(SnapshotFileMeasurement, FileStamp), RuntimeError>,
    ) -> Result<SnapshotBundle, RuntimeError> {
        self.open_bundle_with_batch(directory_key, limits, self.digest_scheme, source, |items| {
            items
                .iter_mut()
                .map(|(artifact, file)| measure_file(file, *artifact))
                .collect()
        })
    }

    fn open_bundle_with_batch(
        &self,
        directory_key: [u8; 32],
        limits: BundleReadLimits,
        scheme: DigestScheme,
        source: Measurements<'_>,
        measure_batch: impl FnOnce(
            &mut [(SnapshotArtifact, &mut File)],
        )
            -> Result<Vec<(SnapshotFileMeasurement, FileStamp)>, RuntimeError>,
    ) -> Result<SnapshotBundle, RuntimeError> {
        // Consume any cached entry for this key before dropping the lock so
        // every error leaves this key invalidated and an older concurrent open
        // cannot reinstall a result after another open failed.
        let (cached, start_epoch) = BundleMeasurements::take_for_open(
            &self.verified_bundle,
            directory_key,
            scheme,
            source,
        )?;
        let result = self.open_bundle_inner(
            directory_key,
            limits,
            scheme,
            source,
            cached.as_ref(),
            measure_batch,
        );
        match result {
            Ok(opened) => {
                let files = opened
                    .files
                    .iter()
                    .map(|entry| (entry.stamp.clone(), entry.measurement.clone()))
                    .collect();
                BundleMeasurements::record_success(
                    &self.verified_bundle,
                    directory_key,
                    scheme,
                    files,
                    Some(start_epoch),
                )?;
                Ok(opened)
            }
            Err(error) => {
                BundleMeasurements::record_failure(&self.verified_bundle, directory_key);
                Err(error)
            }
        }
    }

    fn open_bundle_inner(
        &self,
        directory_key: [u8; 32],
        limits: BundleReadLimits,
        scheme: DigestScheme,
        source: Measurements<'_>,
        cached: Option<&CachedBundle>,
        measure_batch: impl FnOnce(
            &mut [(SnapshotArtifact, &mut File)],
        )
            -> Result<Vec<(SnapshotFileMeasurement, FileStamp)>, RuntimeError>,
    ) -> Result<SnapshotBundle, RuntimeError> {
        let name = key_name("capture-", &directory_key);
        let directory = File::from(
            fs::openat(
                &self.directory,
                name.as_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(os_error)?,
        );
        let metadata = directory.metadata()?;
        if !crate::snapshot_policy::accepts_sealed_bundle_dir(
            metadata.uid(),
            metadata.mode(),
            self.owner,
        ) {
            return Err(invalid("sealed bundle directory owner or mode"));
        }
        matches_entry(&self.directory, OsStr::new(&name), &directory)?;
        names_only(&directory)?;
        let (manifest_file, manifest_stamp, manifest) = read_manifest(&directory, self.owner)?;
        if let Measurements::Live(handoff) = source
            && !crate::snapshot_policy::accepts_live_handoff_header(
                handoff.directory_key == directory_key,
                handoff.directory == FileStamp::from_metadata(&metadata),
                handoff.manifest == manifest_stamp,
                handoff.manifest_sha256 == <[u8; 32]>::from(Sha256::digest(&manifest)),
            )
        {
            return Err(invalid("live capture directory or manifest changed"));
        }
        let specs = [
            (SnapshotArtifact::State, limits.state_bytes),
            (SnapshotArtifact::Memory, limits.memory_bytes),
            (SnapshotArtifact::Disk(0), limits.disk_bytes),
        ];
        let mut opened_files = Vec::with_capacity(specs.len());
        let mut resolved: Vec<Option<(SnapshotFileMeasurement, FileStamp)>> =
            Vec::with_capacity(specs.len());
        for (index, (artifact, limit)) in specs.into_iter().enumerate() {
            let file = original_file(&directory, &artifact.relative_path(), self.owner, limit)?;
            let stamp = FileStamp::from_metadata(&file.metadata()?);
            let known = if let Measurements::Live(handoff) = source {
                let (original, sha256) = &handoff.files[index];
                if *original != stamp {
                    return Err(invalid("live capture material file changed"));
                }
                Some((
                    SnapshotFileMeasurement {
                        artifact,
                        length: stamp.length,
                        sha256: *sha256,
                    },
                    stamp,
                ))
            } else {
                cached
                    .and_then(|entry| entry.find(scheme, artifact, &stamp))
                    .map(|measurement| (measurement, stamp))
            };
            opened_files.push((artifact, file));
            resolved.push(known);
        }

        measure_uncached_entries(&mut opened_files, &mut resolved, measure_batch)?;

        let files: Vec<OriginalFile> = opened_files
            .into_iter()
            .zip(resolved)
            .map(|((_, file), item)| {
                let (measurement, stamp) =
                    item.ok_or_else(|| invalid("missing bundle measurement"))?;
                Ok(OriginalFile {
                    file,
                    stamp,
                    measurement,
                })
            })
            .collect::<Result<_, RuntimeError>>()?;

        let opened = SnapshotBundle {
            parent: self.directory.try_clone()?,
            directory,
            directory_key,
            owner: self.owner,
            manifest_file,
            manifest_stamp,
            manifest,
            files,
        };
        opened.verify_unchanged()?;
        if let Measurements::Live(handoff) = source
            && handoff.directory != FileStamp::from_metadata(&opened.directory.metadata()?)
        {
            return Err(invalid("live capture directory changed during open"));
        }
        Ok(opened)
    }
}

impl SnapshotBundle {
    /// Export measured identities for the private live capture reply.
    /// # Errors
    /// Refuses changed entries or material files outside the fixed bundle format.
    pub fn live_capture_handoff(&self) -> Result<LiveCaptureHandoff, RuntimeError> {
        let directory = FileStamp::from_metadata(&self.directory.metadata()?);
        self.verify_unchanged()?;
        let [state, ram, disk] = self.files.as_slice() else {
            return Err(invalid("unexpected live capture file count"));
        };
        if directory != FileStamp::from_metadata(&self.directory.metadata()?) {
            return Err(invalid(
                "live capture directory changed while generating reply",
            ));
        }
        Ok(LiveCaptureHandoff {
            directory_key: self.directory_key,
            directory,
            manifest: self.manifest_stamp.clone(),
            manifest_sha256: self.manifest_sha256(),
            files: [state, ram, disk].map(|file| (file.stamp.clone(), file.measurement.sha256)),
        })
    }

    #[must_use]
    pub fn manifest_bytes(&self) -> &[u8] {
        &self.manifest
    }
    #[must_use]
    pub fn manifest_sha256(&self) -> [u8; 32] {
        Sha256::digest(&self.manifest).into()
    }
    #[must_use]
    pub fn directory_key(&self) -> &[u8; 32] {
        &self.directory_key
    }
    #[must_use]
    pub fn measurements(&self) -> Vec<SnapshotFileMeasurement> {
        self.files
            .iter()
            .map(|entry| entry.measurement.clone())
            .collect()
    }

    /// Clone an original sealed artifact into one fresh private jail inode.
    /// Source ownership/mode never changes. The caller has already reserved
    /// the full logical write budget and keeps its loader/backing responsibility until
    /// exact process exit and explicit cleanup, including on any error here.
    /// # Errors
    /// Existing destinations, unsupported cloning, changed sources or hash mismatches
    /// preserve the partial destination; they never release source usage.
    pub(crate) fn clone_for_restore(
        &self,
        destination_root: &File,
        artifact: SnapshotArtifact,
        uid: u32,
        gid: u32,
    ) -> Result<(), RuntimeError> {
        self.verify_unchanged()?;
        let original = self
            .files
            .iter()
            .find(|file| file.measurement.artifact == artifact)
            .ok_or_else(|| invalid("missing restore artifact"))?;
        let name = match artifact {
            SnapshotArtifact::State => "restore-state.bin",
            SnapshotArtifact::Memory => "restore-memory.bin",
            SnapshotArtifact::Disk(0) => "rootfs.ext4",
            SnapshotArtifact::Disk(_) => return Err(invalid("unsupported restore disk")),
        };
        let destination = File::from(
            fs::openat(
                destination_root,
                name,
                OFlags::CREATE | OFlags::EXCL | OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(os_error)?,
        );
        clone_whole_file(&original.file, &destination)?;
        // FICLONE copies the exact verified source FD into this fresh private
        // inode. Its successful content guarantee and unchanged source stamps
        // carry the original digest to the clone before guest access begins.
        if destination.metadata()?.len() != original.measurement.length {
            return Err(invalid("restore clone length differs"));
        }
        if FileStamp::from_metadata(&original.file.metadata()?) != original.stamp {
            return Err(invalid("original bundle file changed"));
        }
        matches_entry(
            &self.directory,
            OsStr::new(&original.measurement.artifact.relative_path()),
            &original.file,
        )?;
        fs::fchown(
            &destination,
            Some(rustix::process::Uid::from_raw(uid)),
            Some(rustix::process::Gid::from_raw(gid)),
        )
        .map_err(os_error)?;
        let mode = if artifact == SnapshotArtifact::Disk(0) {
            0o600
        } else {
            0o400
        };
        destination.set_permissions(std::fs::Permissions::from_mode(mode))?;
        matches_entry(destination_root, OsStr::new(name), &destination)?;
        Ok(())
    }

    /// Check the same original entries after node binding validation. Immutable
    /// source/no unrelated privileged writer remains a deployment condition.
    /// # Errors
    /// A metadata/entry/name change leaves the original responsibility unknown.
    pub fn verify_unchanged(&self) -> Result<(), RuntimeError> {
        matches_entry(
            &self.parent,
            OsStr::new(&key_name("capture-", &self.directory_key)),
            &self.directory,
        )?;
        let directory = self.directory.metadata()?;
        if !crate::snapshot_policy::accepts_sealed_bundle_dir(
            directory.uid(),
            directory.mode(),
            self.owner,
        ) {
            return Err(invalid("bundle directory changed"));
        }
        names_only(&self.directory)?;
        if FileStamp::from_metadata(&self.manifest_file.metadata()?) != self.manifest_stamp {
            return Err(invalid("original manifest changed"));
        }
        matches_entry(
            &self.directory,
            OsStr::new("manifest.json"),
            &self.manifest_file,
        )?;
        for entry in &self.files {
            if FileStamp::from_metadata(&entry.file.metadata()?) != entry.stamp {
                return Err(invalid("original bundle file changed"));
            }
            matches_entry(
                &self.directory,
                OsStr::new(&entry.measurement.artifact.relative_path()),
                &entry.file,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "snapshot_bundle_tests.rs"]
mod tests;
