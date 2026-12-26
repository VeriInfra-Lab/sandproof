//! Original-FD `CoW` cloning and durable publication for full snapshot materials.
//!
//! This module owns files, not restore eligibility or VM lifetime. In particular,
//! dropping a stage (including on error) never removes its partial files and never
//! stops a VM. The controller must retain the durable capture work on every error;
//! even an error from the final directory sync may follow a completed rename.
//!
//! Callers serialize the capture against resume/host writers and bind these file
//! measurements to their complete operation/profile manifest before publication.
//! Protected root-owned parents exclude unrelated privileged writers/mount changes.

use crate::{
    RuntimeError,
    snapshot_policy::{SnapshotFileFacts, accepts},
};
use rustix::fs::{
    AtFlags, Mode, OFlags, RenameFlags, mkdirat, open, openat, renameat_with, statat, syncfs,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::{File, Metadata, Permissions},
    io::{self, Read, Seek, SeekFrom, Write},
    num::NonZeroU64,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

#[path = "snapshot_bundle.rs"]
mod bundle;
#[path = "snapshot_clone.rs"]
mod file_clone;
pub(crate) use file_clone::{clone_template_file, clone_whole_file, require_same_xfs_mount};
#[path = "snapshot_completion.rs"]
mod completion;
pub(crate) use completion::MAX_COMPLETION_BYTES;
#[path = "snapshot_material_retirement.rs"]
pub mod material_retirement;
#[path = "snapshot_store/merkle.rs"]
pub mod merkle;
pub use merkle::DigestScheme;
#[path = "snapshot_retirement.rs"]
mod retirement;
pub(crate) use bundle::BundleMeasurements;
pub use bundle::{BundleReadLimits, LiveCaptureHandoff, SnapshotBundle};
pub use material_retirement::CaptureStoreRetirement;

const MAX_MANIFEST_BYTES: usize = 1_048_576;
const COPY_BUFFER_BYTES: usize = 4 * 1024 * 1024;
const FADVISE_DONTNEED_WINDOW_BYTES: u64 = 16 * 1024 * 1024;

/// A physical artifact role, not an authorization or logical manifest digest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotArtifact {
    State,
    Memory,
    /// Index in the fixed compatibility profile's writable-drive list.
    Disk(u32),
}

/// Real single-artifact work boundaries. Measurement counts bytes READ from the
/// complete clone for SHA-256; it is never physical-copy or disk-write progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotArtifactEvent {
    BeforeClone,
    Cloned,
    Measuring {
        measured_bytes: u64,
        total_bytes: u64,
    },
    BeforeSync,
    Synced,
}

impl SnapshotArtifact {
    #[must_use]
    pub fn relative_path(self) -> String {
        match self {
            Self::State => "state.bin".to_owned(),
            Self::Memory => "memory.bin".to_owned(),
            Self::Disk(index) => format!("disk-{index}.img"),
        }
    }
}

/// SHA-256 of actual logical file bytes. This is not `core::ManifestDigest(u64)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotFileMeasurement {
    pub artifact: SnapshotArtifact,
    pub length: u64,
    pub sha256: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileStamp {
    device: u64,
    inode: u64,
    owner: u32,
    group: u32,
    mode: u32,
    links: u64,
    length: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl FileStamp {
    pub(crate) fn from_metadata(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            owner: metadata.uid(),
            group: metadata.gid(),
            mode: metadata.mode(),
            links: metadata.nlink(),
            length: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

struct CopiedFile {
    file: File,
    stamp: FileStamp,
    measurement: SnapshotFileMeasurement,
}

/// An already existing private store, separate from every reusable VM jail.
/// No pathname supplied by a guest/request is used as a destination filename.
pub struct SnapshotStore {
    path: PathBuf,
    directory: File,
    owner: u32,
    digest_scheme: DigestScheme,
    pub(crate) verified_bundle: Arc<Mutex<Option<bundle::BundleMeasurements>>>,
}

/// A unique original directory; interrupted stages are deliberately retained.
pub struct SnapshotStage {
    parent: File,
    directory: File,
    directory_key: [u8; 32],
    stage_name: String,
    owner: u32,
    digest_scheme: DigestScheme,
    copied: Vec<CopiedFile>,
    verified_bundle: Arc<Mutex<Option<bundle::BundleMeasurements>>>,
    start_epoch: u64,
}

/// Physical file and sync facts only. This does not permit stopping the source
/// VM; the controller must durably accept the bound bundle first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedSnapshotFiles {
    directory_key: [u8; 32],
    files: Vec<SnapshotFileMeasurement>,
    manifest_sha256: [u8; 32],
}

impl PublishedSnapshotFiles {
    #[must_use]
    pub fn directory_key(&self) -> &[u8; 32] {
        &self.directory_key
    }
    #[must_use]
    pub fn files(&self) -> &[SnapshotFileMeasurement] {
        &self.files
    }
    #[must_use]
    pub fn manifest_sha256(&self) -> &[u8; 32] {
        &self.manifest_sha256
    }
}

fn invalid(message: &'static str) -> RuntimeError {
    RuntimeError::IdentityMismatch(message)
}

fn os_error(error: rustix::io::Errno) -> RuntimeError {
    RuntimeError::Io(io::Error::from(error))
}

fn fadvise_dontneed(file: &File, start: u64, end: u64) {
    if let Some(len) = NonZeroU64::new(end.saturating_sub(start)) {
        let _ = rustix::fs::fadvise(file, start, Some(len), rustix::fs::Advice::DontNeed);
    }
}

pub(super) fn hash_file_streaming(
    file: &mut File,
    expected_stamp: &FileStamp,
    before_message: &'static str,
    during_message: &'static str,
    abort: Option<&AtomicBool>,
    mut on_chunk: impl FnMut(u64) -> Result<(), RuntimeError>,
) -> Result<[u8; 32], RuntimeError> {
    if *expected_stamp != FileStamp::from_metadata(&file.metadata()?) {
        return Err(invalid(before_message));
    }
    file.seek(SeekFrom::Start(0))?;
    // Best-effort hints to enable sequential readahead and avoid evicting host
    // page cache while hashing multi-GiB snapshot artifacts; ignore unsupported FS errors.
    let _ = rustix::fs::fadvise(&*file, 0, None, rustix::fs::Advice::Sequential);
    let mut digest = Sha256::new();
    let buffer_len = usize::try_from(expected_stamp.length.min(COPY_BUFFER_BYTES as u64))
        .map_err(|_| invalid("snapshot measurement block length"))?;
    let mut buffer = Vec::new();
    if buffer_len > 0 {
        buffer.try_reserve_exact(buffer_len).map_err(|_| {
            RuntimeError::Io(io::Error::other(
                "snapshot measurement buffer allocation failed",
            ))
        })?;
        buffer.resize(buffer_len, 0_u8);
    }
    let mut remaining = expected_stamp.length;
    let mut measured: u64 = 0;
    let mut window_start: u64 = 0;
    while remaining > 0 {
        if abort.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(invalid("snapshot measurement aborted by sibling failure"));
        }
        let count = usize::try_from(remaining.min(buffer.len() as u64))
            .map_err(|_| invalid("snapshot measurement block length"))?;
        file.read_exact(&mut buffer[..count])?;
        digest.update(&buffer[..count]);
        remaining -= count as u64;
        measured += count as u64;
        if measured - window_start >= FADVISE_DONTNEED_WINDOW_BYTES {
            fadvise_dontneed(file, window_start, measured);
            window_start = measured;
        }
        on_chunk(measured)?;
    }
    if expected_stamp.length >= FADVISE_DONTNEED_WINDOW_BYTES && measured > window_start {
        fadvise_dontneed(file, window_start, measured);
    }
    let mut extra = [0_u8; 1];
    let extra_read = file.read(&mut extra)?;
    if extra_read != 0 {
        return Err(invalid(during_message));
    }
    let stamp_matches = *expected_stamp == FileStamp::from_metadata(&file.metadata()?);
    if !crate::snapshot_policy::accepts_stamped_measurement(stamp_matches, extra_read) {
        return Err(invalid(during_message));
    }
    Ok(digest.finalize().into())
}

fn measure_clone_observing(
    file: &mut File,
    cloned: &FileStamp,
    artifact: SnapshotArtifact,
    scheme: DigestScheme,
    abort: Option<&AtomicBool>,
    observe: &mut impl FnMut(SnapshotArtifact, SnapshotArtifactEvent) -> Result<(), RuntimeError>,
) -> Result<[u8; 32], RuntimeError> {
    let mut on_chunk = |measured_bytes| {
        observe(
            artifact,
            SnapshotArtifactEvent::Measuring {
                measured_bytes,
                total_bytes: cloned.length,
            },
        )
    };
    match scheme {
        DigestScheme::LinearSha256 => hash_file_streaming(
            file,
            cloned,
            "snapshot clone changed before measurement",
            "snapshot clone changed during measurement",
            abort,
            on_chunk,
        ),
        DigestScheme::Merkle4M => merkle::hash_file_merkle_stamped(
            file,
            cloned,
            "snapshot clone changed before measurement",
            "snapshot clone changed during measurement",
            abort,
            Some(&mut on_chunk),
        ),
    }
}

fn file_facts(metadata: &Metadata) -> SnapshotFileFacts {
    SnapshotFileFacts {
        owner: metadata.uid(),
        mode: metadata.mode(),
        regular: metadata.is_file(),
        links: metadata.nlink(),
        length: metadata.len(),
    }
}

fn trusted_directory(metadata: &Metadata, owner: u32, private: bool) -> bool {
    crate::snapshot_policy::accepts_trusted_directory(
        metadata.is_dir(),
        metadata.uid(),
        metadata.mode(),
        owner,
        private,
    )
}

pub(crate) fn open_store(path: &Path, owner: u32) -> Result<File, RuntimeError> {
    if !path.is_absolute() || path.as_os_str().len() > 4096 {
        return Err(invalid("snapshot store path"));
    }
    let names: Vec<_> = path
        .components()
        .skip(1)
        .map(|part| match part {
            Component::Normal(name) => Ok(name),
            _ => Err(invalid("snapshot store component")),
        })
        .collect::<Result<_, _>>()?;
    if names.is_empty() || names.len() > 128 {
        return Err(invalid("snapshot store depth"));
    }
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut current = File::from(open("/", flags, Mode::empty()).map_err(os_error)?);
    if !trusted_directory(&current.metadata()?, owner, false) {
        return Err(invalid("snapshot store root"));
    }
    for (index, name) in names.iter().enumerate() {
        let last = index + 1 == names.len();
        let access = if last {
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
        } else {
            flags
        };
        current = File::from(openat(&current, *name, access, Mode::empty()).map_err(os_error)?);
        if !trusted_directory(&current.metadata()?, owner, last) {
            return Err(invalid("snapshot store directory"));
        }
    }
    Ok(current)
}

pub(crate) fn matches_entry(
    directory: &File,
    name: &OsStr,
    file: &File,
) -> Result<(), RuntimeError> {
    let entry = statat(directory, name, AtFlags::SYMLINK_NOFOLLOW).map_err(os_error)?;
    let opened = file.metadata()?;
    if entry.st_dev != opened.dev() || entry.st_ino != opened.ino() {
        return Err(invalid("snapshot file or directory replaced"));
    }
    Ok(())
}

fn key_name(prefix: &str, key: &[u8; 32]) -> String {
    use std::fmt::Write as _;
    let mut name = prefix.to_owned();
    for byte in key {
        write!(&mut name, "{byte:02x}").expect("writing to a String cannot fail");
    }
    name
}

impl SnapshotStore {
    pub(crate) fn from_layout(
        path: PathBuf,
        directory: File,
        owner: u32,
        verified_bundle: Arc<Mutex<Option<bundle::BundleMeasurements>>>,
    ) -> Self {
        Self {
            path,
            directory,
            owner,
            digest_scheme: DigestScheme::LinearSha256,
            verified_bundle,
        }
    }
    /// Configure the digest scheme used when measuring new clones and verifying uncached bundles.
    #[must_use]
    pub const fn with_digest_scheme(mut self, scheme: DigestScheme) -> Self {
        self.digest_scheme = scheme;
        self
    }
    /// Current digest scheme configured on this store handle.
    #[must_use]
    pub const fn digest_scheme(&self) -> DigestScheme {
        self.digest_scheme
    }
    /// Open a root-owned protected store through checked ancestor descriptors.
    /// # Errors
    /// Rejects non-root execution, symlinks, replaceable ancestors and loose modes.
    pub fn open(path: &Path) -> Result<Self, RuntimeError> {
        if rustix::process::geteuid().as_raw() != 0 {
            return Err(invalid("snapshot store requires root controller"));
        }
        Self::open_for_owner(path, 0)
    }

    fn open_for_owner(path: &Path, owner: u32) -> Result<Self, RuntimeError> {
        Ok(Self {
            path: path.to_owned(),
            directory: open_store(path, owner)?,
            owner,
            digest_scheme: DigestScheme::LinearSha256,
            verified_bundle: Arc::default(),
        })
    }

    pub(crate) fn require_separate_from(&self, runtime_root: &Path) -> Result<(), RuntimeError> {
        if !runtime_root.is_absolute()
            || runtime_root
                .components()
                .any(|part| matches!(part, Component::ParentDir | Component::Prefix(_)))
            || self.path.starts_with(runtime_root)
            || runtime_root.starts_with(&self.path)
        {
            return Err(invalid("snapshot store overlaps reusable runtime tree"));
        }
        Ok(())
    }

    /// Create one new stage. The key is derived from the complete bound capture
    /// identity by the caller; it selects storage and never grants permission.
    /// # Errors
    /// Existing stages/bundles are never adopted or overwritten.
    pub fn begin(&self, directory_key: [u8; 32]) -> Result<SnapshotStage, RuntimeError> {
        let start_epoch = bundle::BundleMeasurements::current_epoch(&self.verified_bundle)?;
        let stage_name = key_name("staging-", &directory_key);
        let final_name = key_name("capture-", &directory_key);
        match statat(
            &self.directory,
            final_name.as_str(),
            AtFlags::SYMLINK_NOFOLLOW,
        ) {
            Ok(_) => return Err(RuntimeError::AlreadyClaimed),
            Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(os_error(error)),
        }
        mkdirat(&self.directory, stage_name.as_str(), Mode::RWXU).map_err(os_error)?;
        let directory = File::from(
            openat(
                &self.directory,
                stage_name.as_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(os_error)?,
        );
        if !trusted_directory(&directory.metadata()?, self.owner, true) {
            return Err(invalid("snapshot stage owner"));
        }
        matches_entry(&self.directory, OsStr::new(&stage_name), &directory)?;
        Ok(SnapshotStage {
            parent: self.directory.try_clone()?,
            directory,
            directory_key,
            stage_name,
            owner: self.owner,
            digest_scheme: self.digest_scheme,
            copied: Vec::new(),
            verified_bundle: Arc::clone(&self.verified_bundle),
            start_epoch,
        })
    }
}

struct PreparedClone<'a> {
    source: &'a mut File,
    before: FileStamp,
    original_len: u64,
    artifact: SnapshotArtifact,
    name: String,
    destination: File,
    cloned: FileStamp,
}

fn measure_clones_concurrently(
    prepared: &mut [PreparedClone<'_>],
    scheme: DigestScheme,
    observe: &mut Option<
        &mut dyn FnMut(SnapshotArtifact, SnapshotArtifactEvent) -> Result<(), RuntimeError>,
    >,
) -> Result<Vec<[u8; 32]>, RuntimeError> {
    if prepared.len() <= 1 {
        return prepared
            .iter_mut()
            .map(|item| {
                measure_clone_observing(
                    &mut item.destination,
                    &item.cloned,
                    item.artifact,
                    scheme,
                    None,
                    &mut |artifact, event| {
                        if let Some(cb) = observe.as_deref_mut() {
                            cb(artifact, event)?;
                        }
                        Ok(())
                    },
                )
            })
            .collect();
    }
    let abort = AtomicBool::new(false);
    match observe.as_deref_mut() {
        None => measure_clones_unobserved(prepared, scheme, &abort),
        Some(cb) => measure_clones_observed(prepared, scheme, &abort, cb),
    }
}

fn measure_clones_unobserved(
    prepared: &mut [PreparedClone<'_>],
    scheme: DigestScheme,
    abort: &AtomicBool,
) -> Result<Vec<[u8; 32]>, RuntimeError> {
    let results: Vec<Result<[u8; 32], RuntimeError>> = std::thread::scope(|scope| {
        let handles: Vec<_> = prepared
            .iter_mut()
            .map(|item| {
                scope.spawn(move || {
                    let res = measure_clone_observing(
                        &mut item.destination,
                        &item.cloned,
                        item.artifact,
                        scheme,
                        Some(abort),
                        &mut |_, _| Ok(()),
                    );
                    if res.is_err() {
                        abort.store(true, Ordering::Relaxed);
                    }
                    res
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| Err(invalid("snapshot measurement worker panicked")))
            })
            .collect()
    });
    results.into_iter().collect()
}

fn measure_clones_observed(
    prepared: &mut [PreparedClone<'_>],
    scheme: DigestScheme,
    abort: &AtomicBool,
    cb: &mut dyn FnMut(SnapshotArtifact, SnapshotArtifactEvent) -> Result<(), RuntimeError>,
) -> Result<Vec<[u8; 32]>, RuntimeError> {
    type EventMsg = (
        SnapshotArtifact,
        SnapshotArtifactEvent,
        mpsc::SyncSender<Result<(), RuntimeError>>,
    );
    let (event_tx, event_rx) = mpsc::channel::<EventMsg>();
    let results: Vec<Result<[u8; 32], RuntimeError>> = std::thread::scope(|scope| {
        let handles: Vec<_> = prepared
            .iter_mut()
            .map(|item| {
                let tx = event_tx.clone();
                scope.spawn(move || {
                    let res = measure_clone_observing(
                        &mut item.destination,
                        &item.cloned,
                        item.artifact,
                        scheme,
                        Some(abort),
                        &mut |artifact, event| {
                            let (reply_tx, reply_rx) = mpsc::sync_channel(0);
                            if tx.send((artifact, event, reply_tx)).is_err() {
                                return Err(invalid("snapshot measurement observer closed"));
                            }
                            reply_rx.recv().unwrap_or_else(|_| {
                                Err(invalid("snapshot measurement observer disconnected"))
                            })
                        },
                    );
                    if res.is_err() {
                        abort.store(true, Ordering::Relaxed);
                    }
                    res
                })
            })
            .collect();
        drop(event_tx);
        while let Ok((artifact, event, reply_tx)) = event_rx.recv() {
            let res = cb(artifact, event);
            if res.is_err() {
                abort.store(true, Ordering::Relaxed);
            }
            let _ = reply_tx.send(res);
        }
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| Err(invalid("snapshot measurement worker panicked")))
            })
            .collect()
    });
    results.into_iter().collect()
}

fn sync_stage_before_publish(
    directory: &File,
    manifest: &File,
    copied: &[CopiedFile],
) -> Result<(), RuntimeError> {
    match syncfs(directory) {
        Ok(()) => Ok(()),
        Err(rustix::io::Errno::NOSYS | rustix::io::Errno::OPNOTSUPP) => {
            for entry in copied {
                entry.file.sync_all()?;
            }
            manifest.sync_all()?;
            directory.sync_all()?;
            Ok(())
        }
        Err(error) => Err(os_error(error)),
    }
}

impl SnapshotStage {
    /// Override the digest scheme used by subsequent `copy_artifact*` calls on this stage.
    #[must_use]
    pub const fn with_digest_scheme(mut self, scheme: DigestScheme) -> Self {
        self.digest_scheme = scheme;
        self
    }
    /// Current digest scheme configured on this stage.
    #[must_use]
    pub const fn digest_scheme(&self) -> DigestScheme {
        self.digest_scheme
    }
    #[must_use]
    pub fn directory_key(&self) -> &[u8; 32] {
        &self.directory_key
    }
    #[must_use]
    pub fn measurements(&self) -> Vec<SnapshotFileMeasurement> {
        self.copied
            .iter()
            .map(|entry| entry.measurement.clone())
            .collect()
    }

    /// Clone an original open file, then read/hash its complete logical bytes.
    /// Writers stay drained; file identity/metadata are checked throughout.
    /// # Errors
    /// Clone/read/sync errors, budget overflow, links, duplicate roles and mutation
    /// retain the partial destination under the same capture responsibility.
    pub fn copy_artifact(
        &mut self,
        source: &mut File,
        source_owner: u32,
        artifact: SnapshotArtifact,
        max_length: u64,
    ) -> Result<SnapshotFileMeasurement, RuntimeError> {
        self.copy_artifact_observing(source, source_owner, artifact, max_length, &mut |_, _| {
            Ok(())
        })
    }

    pub(crate) fn copy_artifact_observing(
        &mut self,
        source: &mut File,
        source_owner: u32,
        artifact: SnapshotArtifact,
        max_length: u64,
        observe: &mut impl FnMut(SnapshotArtifact, SnapshotArtifactEvent) -> Result<(), RuntimeError>,
    ) -> Result<SnapshotFileMeasurement, RuntimeError> {
        let mut results = self.copy_artifacts_observing(
            &mut [(source, source_owner, artifact, max_length)],
            Some(observe),
        )?;
        results
            .pop()
            .ok_or_else(|| invalid("missing copied snapshot measurement"))
    }

    /// Clone and measure one or more independent snapshot artifacts. When multiple
    /// artifacts are provided, SHA-256 measurement runs concurrently across files via
    /// `std::thread::scope` while preserving all size, `FileStamp`, and error checks.
    pub(crate) fn copy_artifacts_observing(
        &mut self,
        sources: &mut [(&mut File, u32, SnapshotArtifact, u64)],
        mut observe: Option<
            &mut dyn FnMut(SnapshotArtifact, SnapshotArtifactEvent) -> Result<(), RuntimeError>,
        >,
    ) -> Result<Vec<SnapshotFileMeasurement>, RuntimeError> {
        for (index, (_, _, artifact, _)) in sources.iter().enumerate() {
            if self
                .copied
                .iter()
                .any(|entry| entry.measurement.artifact == *artifact)
                || sources[..index]
                    .iter()
                    .any(|(_, _, previous, _)| previous == artifact)
            {
                return Err(invalid("duplicate snapshot artifact"));
            }
        }
        matches_entry(&self.parent, OsStr::new(&self.stage_name), &self.directory)?;

        let mut prepared = Vec::with_capacity(sources.len());
        for (source, source_owner, artifact, max_length) in sources.iter_mut() {
            prepared.push(self.prepare_clone_for_artifact(
                source,
                *source_owner,
                *artifact,
                *max_length,
                &mut observe,
            )?);
        }

        let digests = measure_clones_concurrently(&mut prepared, self.digest_scheme, &mut observe)?;

        let defer_sync = observe.is_none() && prepared.len() > 1;
        let mut measurements = Vec::with_capacity(prepared.len());
        for (item, digest) in prepared.into_iter().zip(digests) {
            let measurement =
                self.finalize_cloned_artifact(item, digest, !defer_sync, &mut observe)?;
            measurements.push(measurement);
        }
        Ok(measurements)
    }

    fn prepare_clone_for_artifact<'a>(
        &self,
        source: &'a mut File,
        source_owner: u32,
        artifact: SnapshotArtifact,
        max_length: u64,
        observe: &mut Option<
            &mut dyn FnMut(SnapshotArtifact, SnapshotArtifactEvent) -> Result<(), RuntimeError>,
        >,
    ) -> Result<PreparedClone<'a>, RuntimeError> {
        let original = source.metadata()?;
        if !accepts(file_facts(&original), source_owner, max_length) {
            return Err(invalid("snapshot source ownership, type or length"));
        }
        let before = FileStamp::from_metadata(&original);
        let name = artifact.relative_path();
        let destination = File::from(
            openat(
                &self.directory,
                name.as_str(),
                OFlags::CREATE | OFlags::EXCL | OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(os_error)?,
        );
        if destination.metadata()?.uid() != self.owner {
            return Err(invalid("snapshot clone destination owner"));
        }
        matches_entry(&self.directory, OsStr::new(&name), &destination)?;
        if let Some(cb) = observe.as_deref_mut() {
            cb(artifact, SnapshotArtifactEvent::BeforeClone)?;
        }
        if before != FileStamp::from_metadata(&source.metadata()?) {
            return Err(invalid("snapshot source changed before FICLONE"));
        }
        clone_whole_file(source, &destination)?;
        let cloned = FileStamp::from_metadata(&destination.metadata()?);
        if let Some(cb) = observe.as_deref_mut() {
            cb(artifact, SnapshotArtifactEvent::Cloned)?;
        }
        if before != FileStamp::from_metadata(&source.metadata()?) {
            return Err(invalid("snapshot source changed before measurement"));
        }
        Ok(PreparedClone {
            source,
            before,
            original_len: original.len(),
            artifact,
            name,
            destination,
            cloned,
        })
    }

    fn finalize_cloned_artifact(
        &mut self,
        item: PreparedClone<'_>,
        digest: [u8; 32],
        sync_now: bool,
        observe: &mut Option<
            &mut dyn FnMut(SnapshotArtifact, SnapshotArtifactEvent) -> Result<(), RuntimeError>,
        >,
    ) -> Result<SnapshotFileMeasurement, RuntimeError> {
        if let Some(cb) = observe.as_deref_mut() {
            cb(item.artifact, SnapshotArtifactEvent::BeforeSync)?;
        }
        if item.cloned != FileStamp::from_metadata(&item.destination.metadata()?)
            || item.before != FileStamp::from_metadata(&item.source.metadata()?)
        {
            return Err(invalid("snapshot source or clone changed before sync"));
        }
        item.destination
            .set_permissions(Permissions::from_mode(0o400))?;
        if sync_now {
            item.destination.sync_all()?;
        }
        let metadata = item.destination.metadata()?;
        if !accepts(file_facts(&metadata), self.owner, item.original_len)
            || metadata.len() != item.original_len
        {
            return Err(invalid("snapshot destination identity or length"));
        }
        matches_entry(&self.directory, OsStr::new(&item.name), &item.destination)?;
        if let Some(cb) = observe.as_deref_mut() {
            cb(item.artifact, SnapshotArtifactEvent::Synced)?;
        }
        if FileStamp::from_metadata(&metadata)
            != FileStamp::from_metadata(&item.destination.metadata()?)
            || item.before != FileStamp::from_metadata(&item.source.metadata()?)
        {
            return Err(invalid("snapshot source or clone changed after sync"));
        }
        matches_entry(&self.directory, OsStr::new(&item.name), &item.destination)?;
        let measurement = SnapshotFileMeasurement {
            artifact: item.artifact,
            length: item.original_len,
            sha256: digest,
        };
        self.copied.push(CopiedFile {
            file: item.destination,
            stamp: FileStamp::from_metadata(&metadata),
            measurement: measurement.clone(),
        });
        Ok(measurement)
    }

    /// Publish exact measured files with the caller's completely bound manifest.
    /// The caller must check the manifest's identity/profile/file projection before
    /// this call; this primitive neither parses nor certifies business fields.
    /// # Errors
    /// No error removes materials. Rename/sync errors can have visible effects.
    pub fn publish(
        self,
        manifest: &[u8],
        expected: &[SnapshotFileMeasurement],
    ) -> Result<PublishedSnapshotFiles, RuntimeError> {
        let measurements_match = expected == self.measurements();
        let has_state = expected
            .iter()
            .any(|entry| entry.artifact == SnapshotArtifact::State);
        let has_memory = expected
            .iter()
            .any(|entry| entry.artifact == SnapshotArtifact::Memory);
        let has_disk = expected
            .iter()
            .any(|entry| matches!(entry.artifact, SnapshotArtifact::Disk(_)));
        if !crate::snapshot_policy::accepts_publish_requirements(
            manifest.len(),
            MAX_MANIFEST_BYTES,
            measurements_match,
            has_state,
            has_memory,
            has_disk,
        ) {
            if manifest.is_empty() || manifest.len() > MAX_MANIFEST_BYTES || !measurements_match {
                return Err(invalid("snapshot manifest or file measurements"));
            }
            return Err(invalid("incomplete full snapshot files"));
        }
        matches_entry(&self.parent, OsStr::new(&self.stage_name), &self.directory)?;
        for entry in &self.copied {
            if entry.stamp != FileStamp::from_metadata(&entry.file.metadata()?) {
                return Err(invalid("snapshot copy changed before publication"));
            }
            matches_entry(
                &self.directory,
                OsStr::new(&entry.measurement.artifact.relative_path()),
                &entry.file,
            )?;
        }
        let mut file = File::from(
            openat(
                &self.directory,
                "manifest.json",
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(os_error)?,
        );
        file.write_all(manifest)?;
        file.set_permissions(Permissions::from_mode(0o400))?;
        matches_entry(&self.directory, OsStr::new("manifest.json"), &file)?;
        self.directory
            .set_permissions(Permissions::from_mode(0o500))?;
        sync_stage_before_publish(&self.directory, &file, &self.copied)?;
        matches_entry(&self.parent, OsStr::new(&self.stage_name), &self.directory)?;
        let final_name = key_name("capture-", &self.directory_key);
        renameat_with(
            &self.parent,
            self.stage_name.as_str(),
            &self.parent,
            final_name.as_str(),
            RenameFlags::NOREPLACE,
        )
        .map_err(os_error)?;
        self.parent.sync_all()?;
        matches_entry(&self.parent, OsStr::new(&final_name), &self.directory)?;
        let files = self
            .copied
            .iter()
            .filter(|entry| {
                matches!(
                    entry.measurement.artifact,
                    SnapshotArtifact::State | SnapshotArtifact::Memory | SnapshotArtifact::Disk(0)
                )
            })
            .map(|entry| (entry.stamp.clone(), entry.measurement.clone()))
            .collect();
        bundle::BundleMeasurements::record_success(
            &self.verified_bundle,
            self.directory_key,
            self.digest_scheme,
            files,
            Some(self.start_epoch),
        )?;
        Ok(PublishedSnapshotFiles {
            directory_key: self.directory_key,
            files: expected.to_vec(),
            manifest_sha256: Sha256::digest(manifest).into(),
        })
    }
}

#[cfg(test)]
#[path = "snapshot_store_tests.rs"]
mod tests;
