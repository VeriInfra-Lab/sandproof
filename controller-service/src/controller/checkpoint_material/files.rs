use super::{CheckpointMaterialFile, ContentDigest, JournalError, MAX_SEAL_BYTES};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fmt::Write as _,
    fs::{self, DirBuilder, File, Metadata, OpenOptions, Permissions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Inode {
    device: u64,
    inode: u64,
}

impl Inode {
    fn from_metadata(meta: &Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
        }
    }

    fn read_private_directory(path: &Path) -> Result<Self, JournalError> {
        let meta = path.symlink_metadata()?;
        if !meta.is_dir() || meta.mode() & 0o777 != 0o700 {
            return Err(JournalError::InvalidHostEvidence);
        }
        Ok(Self::from_metadata(&meta))
    }
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileIdentity {
    device: u64,
    inode: u64,
    len: u64,
    mtime: i64,
    mtime_ns: i64,
    ctime: i64,
    ctime_ns: i64,
}

impl FileIdentity {
    fn read(meta: &Metadata) -> Result<Self, JournalError> {
        if !meta.is_file() || meta.nlink() != 1 || meta.mode() & 0o777 != 0o400 {
            return Err(JournalError::InvalidHostEvidence);
        }
        Ok(Self {
            device: meta.dev(),
            inode: meta.ino(),
            len: meta.len(),
            mtime: meta.mtime(),
            mtime_ns: meta.mtime_nsec(),
            ctime: meta.ctime(),
            ctime_ns: meta.ctime_nsec(),
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Seal {
    directory: Inode,
    files: Vec<FileIdentity>,
}

impl Seal {
    // The reservation charges the original SQL budget for the entire fixed
    // storage slot before any file IO starts.
    pub(super) fn encode(&self) -> Result<Vec<u8>, JournalError> {
        let json = serde_json::to_vec(self)?;
        if json.len() > MAX_SEAL_BYTES - 2 {
            return Err(JournalError::MaintenanceCapacity);
        }
        let len = u16::try_from(json.len()).map_err(|_| JournalError::MaintenanceCapacity)?;
        let mut encoded = vec![0; MAX_SEAL_BYTES];
        encoded[..2].copy_from_slice(&len.to_be_bytes());
        encoded[2..2 + json.len()].copy_from_slice(&json);
        Ok(encoded)
    }

    pub(super) fn decode(
        bytes: &[u8],
        plan: &[CheckpointMaterialFile],
    ) -> Result<Self, JournalError> {
        if bytes.len() != MAX_SEAL_BYTES {
            return Err(JournalError::CorruptStore);
        }
        let end = 2 + usize::from(u16::from_be_bytes([bytes[0], bytes[1]]));
        if end > bytes.len() || bytes[end..].iter().any(|&byte| byte != 0) {
            return Err(JournalError::CorruptStore);
        }
        let seal: Self = serde_json::from_slice(&bytes[2..end])?;
        if seal.files.len() != plan.len()
            || seal.files.iter().zip(plan).any(|(file, expected)| {
                file.len != expected.bytes.get() || file.device != seal.directory.device
            })
        {
            return Err(JournalError::CorruptStore);
        }
        Ok(seal)
    }
}

pub(super) fn root_identity(root: &Path) -> Result<Vec<u8>, JournalError> {
    if !root.is_absolute() || root.canonicalize()? != root {
        return Err(JournalError::InvalidHostEvidence);
    }
    Ok(serde_json::to_vec(&Inode::read_private_directory(root)?)?)
}

fn directory(root: &Path, digest: ContentDigest, prefix: &str) -> PathBuf {
    let mut name = String::from(prefix);
    for byte in digest.as_bytes() {
        write!(name, "{byte:02x}").expect("writing to String cannot fail");
    }
    root.join(name)
}

fn copy_one(
    source: &mut dyn Read,
    mut copy: &File,
    expected: &CheckpointMaterialFile,
    buffer: &mut [u8],
) -> Result<FileIdentity, StageError> {
    let mut remaining = expected.bytes.get();
    let mut hasher = Sha256::new();
    while remaining > 0 {
        let limit = usize::try_from(remaining.min(buffer.len() as u64))
            .expect("read size bounded by buffer");
        let count = match source.read(&mut buffer[..limit]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            return Err(JournalError::InvalidHostEvidence.into());
        }
        copy.write_all(&buffer[..count])
            .map_err(StageError::output)?;
        hasher.update(&buffer[..count]);
        remaining -= count as u64;
    }
    if source.read(&mut buffer[..1])? != 0
        || ContentDigest::from_sha256(hasher.finalize().into()) != expected.sha256
    {
        return Err(JournalError::InvalidHostEvidence.into());
    }
    copy.set_permissions(Permissions::from_mode(0o400))
        .map_err(StageError::output)?;
    copy.sync_all().map_err(StageError::output)?;
    Ok(FileIdentity::read(&copy.metadata()?)?)
}

pub(super) enum StageError {
    // Returned from stage only after this writer's exact staging was removed and synced.
    OutputSpace(io::Error),
    Unknown(JournalError),
}

impl StageError {
    fn output(error: io::Error) -> Self {
        if matches!(
            error.kind(),
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
        ) {
            Self::OutputSpace(error)
        } else {
            error.into()
        }
    }
}

impl From<io::Error> for StageError {
    fn from(error: io::Error) -> Self {
        Self::Unknown(error.into())
    }
}

impl From<JournalError> for StageError {
    fn from(error: JournalError) -> Self {
        Self::Unknown(error)
    }
}

struct StageDirGuard<'a> {
    root: &'a Path,
    path: PathBuf,
    directory: Inode,
    created: Vec<Inode>,
    armed: bool,
}

impl Drop for StageDirGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = discard_staging(self.root, &self.path, self.directory, &self.created);
        }
    }
}

pub(super) fn stage<R: Read>(
    root: &Path,
    digest: ContentDigest,
    plan: &[CheckpointMaterialFile],
    mut connect: impl FnMut(usize, &CheckpointMaterialFile) -> Result<R, JournalError>,
) -> Result<Seal, StageError> {
    let path = directory(root, digest, "stage-");
    let original_root = root_identity(root)?;
    require_unused_staging(root, digest)?;
    if let Err(error) = DirBuilder::new().mode(0o700).create(&path) {
        let failure = StageError::output(error);
        if matches!(&failure, StageError::OutputSpace(_)) {
            // The exclusive writer's own mkdir was refused. Confirm this
            // attempt left no entry and durably witnessed the original root.
            require_unused_staging(root, digest)?;
            if root_identity(root)? != original_root {
                return Err(JournalError::InvalidHostEvidence.into());
            }
            File::open(root)?.sync_all()?;
        }
        return Err(failure);
    }
    let directory = Inode::read_private_directory(&path)?;
    let mut guard = StageDirGuard {
        root,
        path,
        directory,
        created: Vec::with_capacity(plan.len()),
        armed: true,
    };
    let result = (|| {
        let mut files = Vec::with_capacity(plan.len());
        let mut buffer = vec![0; 64 * 1024];
        for (index, expected) in plan.iter().enumerate() {
            let mut source = connect(index, expected)?;
            let copy = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(guard.path.join(index.to_string()))
                .map_err(StageError::output)?;
            guard.created.push(Inode::from_metadata(&copy.metadata()?));
            files.push(copy_one(&mut source, &copy, expected, &mut buffer)?);
        }
        File::open(&guard.path)?
            .sync_all()
            .map_err(StageError::output)?;
        File::open(root)?.sync_all().map_err(StageError::output)?;
        Ok(Seal { directory, files })
    })();
    if result.is_err() {
        guard.armed = false;
        discard_staging(root, &guard.path, directory, &guard.created)?;
    } else {
        guard.armed = false;
    }
    result
}

fn require_unused_staging(root: &Path, digest: ContentDigest) -> Result<(), JournalError> {
    for prefix in ["stage-", "adopted-", "retiring-"] {
        if exists(&directory(root, digest, prefix))? {
            return Err(JournalError::Conflict);
        }
    }
    Ok(())
}

fn remove_staged_entries(root: &Path, path: &Path, count: usize) -> Result<(), JournalError> {
    // This process created every entry and still has the only write
    // authority for this root. Never remove an unsealed directory from
    // a previous attempt or an entry with unknown ownership.
    for index in 0..count {
        fs::remove_file(path.join(index.to_string()))?;
    }
    fs::remove_dir(path)?;
    File::open(root)?.sync_all()?;
    Ok(())
}

fn discard_staging(
    root: &Path,
    path: &Path,
    expected_directory: Inode,
    created: &[Inode],
) -> Result<(), JournalError> {
    if Inode::read_private_directory(path)? != expected_directory
        || entry_count(path, created.len())? != created.len()
    {
        return Err(JournalError::InvalidHostEvidence);
    }
    for (index, &expected) in created.iter().enumerate() {
        let meta = path.join(index.to_string()).symlink_metadata()?;
        if !meta.is_file() || meta.nlink() != 1 || Inode::from_metadata(&meta) != expected {
            return Err(JournalError::InvalidHostEvidence);
        }
    }
    remove_staged_entries(root, path, created.len())
}

pub(super) fn discard_sealed(
    root: &Path,
    digest: ContentDigest,
    seal: &Seal,
) -> Result<(), JournalError> {
    let path = directory(root, digest, "stage-");
    if Inode::read_private_directory(&path)? != seal.directory
        || entry_count(&path, seal.files.len())? != seal.files.len()
    {
        return Err(JournalError::InvalidHostEvidence);
    }
    for (index, expected) in seal.files.iter().enumerate() {
        let meta = path.join(index.to_string()).symlink_metadata()?;
        if &FileIdentity::read(&meta)? != expected {
            return Err(JournalError::InvalidHostEvidence);
        }
    }
    remove_staged_entries(root, &path, seal.files.len())
}

fn entry_count(path: &Path, max: usize) -> Result<usize, JournalError> {
    Ok(fs::read_dir(path)?
        .take(max + 1)
        .try_fold(0, |count, entry| entry.map(|_| count + 1))?)
}

fn exists(path: &Path) -> Result<bool, JournalError> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(super) enum MaterialOpenError {
    Unavailable(JournalError),
    Changed(ContentDigest),
}

impl From<JournalError> for MaterialOpenError {
    fn from(error: JournalError) -> Self {
        Self::Unavailable(error)
    }
}

impl From<io::Error> for MaterialOpenError {
    fn from(error: io::Error) -> Self {
        JournalError::from(error).into()
    }
}

impl From<MaterialOpenError> for JournalError {
    fn from(error: MaterialOpenError) -> Self {
        match error {
            MaterialOpenError::Unavailable(error) => error,
            MaterialOpenError::Changed(_) => Self::InvalidHostEvidence,
        }
    }
}

fn open_exact(
    path: &Path,
    seal: &Seal,
    classify_change: bool,
) -> Result<Vec<File>, MaterialOpenError> {
    if Inode::read_private_directory(path)? != seal.directory {
        return Err(JournalError::InvalidHostEvidence.into());
    }
    if entry_count(path, seal.files.len())? != seal.files.len() {
        return Err(JournalError::InvalidHostEvidence.into());
    }
    let mut files = Vec::with_capacity(seal.files.len());
    for (index, expected) in seal.files.iter().enumerate() {
        let entry = path.join(index.to_string());
        let observed = FileIdentity::read(&entry.symlink_metadata()?)?;
        if !classify_change && &observed != expected {
            return Err(JournalError::InvalidHostEvidence.into());
        }
        let file = File::open(entry)?;
        let opened = FileIdentity::read(&file.metadata()?)?;
        if opened != observed {
            return Err(JournalError::InvalidHostEvidence.into());
        }
        if &opened != expected {
            // The published directory is still the sealed directory and the
            // opened private file agrees with its directory entry. A mere
            // permission, link, device or ctime discrepancy is inconclusive.
            if opened.device != expected.device
                || (opened.inode, opened.len, opened.mtime, opened.mtime_ns)
                    == (
                        expected.inode,
                        expected.len,
                        expected.mtime,
                        expected.mtime_ns,
                    )
                || Inode::read_private_directory(path)? != seal.directory
            {
                return Err(JournalError::InvalidHostEvidence.into());
            }
            let witness = serde_json::to_vec(&(
                "sealed-checkpoint-artifact-changed-v1",
                seal.directory,
                index,
                expected,
                opened,
            ))
            .map_err(JournalError::from)?;
            return Err(MaterialOpenError::Changed(ContentDigest::from_sha256(
                Sha256::digest(witness).into(),
            )));
        }
        files.push(file);
    }
    Ok(files)
}

pub(super) fn open_published(
    root: &Path,
    digest: ContentDigest,
    seal: &Seal,
) -> Result<Vec<File>, JournalError> {
    open_published_with(root, digest, seal, false).map_err(JournalError::from)
}

pub(super) fn open_published_with(
    root: &Path,
    digest: ContentDigest,
    seal: &Seal,
    classify_change: bool,
) -> Result<Vec<File>, MaterialOpenError> {
    if exists(&directory(root, digest, "stage-"))? {
        return Err(JournalError::InvalidHostEvidence.into());
    }
    open_exact(&directory(root, digest, "adopted-"), seal, classify_change)
}

pub(super) fn publish(root: &Path, digest: ContentDigest, seal: &Seal) -> Result<(), JournalError> {
    let staged = directory(root, digest, "stage-");
    let published = directory(root, digest, "adopted-");
    if exists(&published)? {
        open_published(root, digest, seal)?;
    } else {
        // The private root is exclusively managed under the original journal's
        // host lease. Both names are in this root and on its filesystem.
        open_exact(&staged, seal, false)?;
        fs::rename(&staged, &published)?;
        open_published(root, digest, seal)?;
    }
    File::open(root)?.sync_all()?;
    Ok(())
}

// Keep the original directory inode as a durable witness until SQL confirms
// the byte retirement. A missing original directory alone never proves it.
pub(super) fn begin_retirement(
    root: &Path,
    digest: ContentDigest,
    seal: &Seal,
) -> Result<PathBuf, JournalError> {
    let tomb = directory(root, digest, "retiring-");
    let published = directory(root, digest, "adopted-");
    if exists(&tomb)? {
        if exists(&published)? || exists(&directory(root, digest, "stage-"))? {
            return Err(JournalError::InvalidHostEvidence);
        }
    } else {
        open_published(root, digest, seal)?;
        fs::rename(&published, &tomb)?;
    }
    if Inode::read_private_directory(&tomb)? != seal.directory {
        return Err(JournalError::InvalidHostEvidence);
    }
    File::open(root)?.sync_all()?;
    Ok(tomb)
}

pub(super) fn remove_published(
    root: &Path,
    digest: ContentDigest,
    seal: &Seal,
) -> Result<(), JournalError> {
    let tomb = begin_retirement(root, digest, seal)?;
    let mut left = Vec::new();
    for (index, expected) in seal.files.iter().enumerate() {
        let path = tomb.join(index.to_string());
        if exists(&path)? {
            if &FileIdentity::read(&path.symlink_metadata()?)? != expected {
                return Err(JournalError::InvalidHostEvidence);
            }
            left.push(path);
        }
    }
    if entry_count(&tomb, left.len())? != left.len() {
        return Err(JournalError::InvalidHostEvidence);
    }
    for path in left {
        fs::remove_file(path)?;
    }
    File::open(tomb)?.sync_all()?;
    Ok(())
}

pub(super) fn finish_retirement(
    root: &Path,
    digest: ContentDigest,
    seal: &Seal,
) -> Result<(), JournalError> {
    if exists(&directory(root, digest, "adopted-"))? || exists(&directory(root, digest, "stage-"))?
    {
        return Err(JournalError::InvalidHostEvidence);
    }
    let tomb = directory(root, digest, "retiring-");
    if exists(&tomb)? {
        if Inode::read_private_directory(&tomb)? != seal.directory || entry_count(&tomb, 0)? != 0 {
            return Err(JournalError::InvalidHostEvidence);
        }
        fs::remove_dir(tomb)?;
    }
    File::open(root)?.sync_all()?;
    Ok(())
}
