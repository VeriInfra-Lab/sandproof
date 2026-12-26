use super::*;
use std::{
    fs::{self, OpenOptions},
    os::unix::fs::{OpenOptionsExt, symlink},
};

struct Fixture {
    root: tempfile::TempDir,
    store: std::path::PathBuf,
    owner: u32,
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), Permissions::from_mode(0o700)).unwrap();
        let store = root.path().join("store");
        fs::create_dir(&store).unwrap();
        fs::set_permissions(&store, Permissions::from_mode(0o700)).unwrap();
        Self {
            root,
            store,
            owner: rustix::process::geteuid().as_raw(),
        }
    }
    fn open(&self) -> SnapshotStore {
        SnapshotStore::open_for_owner(&self.store, self.owner).unwrap()
    }
    fn source(&self, name: &str, bytes: &[u8]) -> File {
        let path = self.root.path().join(name);
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap();
        file.write_all(bytes).unwrap();
        file
    }
    fn full_stage(&self, key: [u8; 32]) -> SnapshotStage {
        let mut stage = self.open().begin(key).unwrap();
        for (index, role) in [
            SnapshotArtifact::State,
            SnapshotArtifact::Memory,
            SnapshotArtifact::Disk(0),
        ]
        .into_iter()
        .enumerate()
        {
            let mut input = self.source(&format!("source-{index}"), b"actual bytes");
            stage
                .copy_artifact(&mut input, self.owner, role, 100)
                .unwrap();
        }
        stage
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        // Restore our own fixture directories for non-root tempdir reclamation.
        for entry in fs::read_dir(&self.store).unwrap().flatten() {
            if entry.file_type().unwrap().is_dir() {
                fs::set_permissions(entry.path(), Permissions::from_mode(0o700)).unwrap();
            }
        }
    }
}

#[test]
fn clone_uses_independent_inodes_with_bidirectional_write_and_unlink_isolation() {
    let fixture = Fixture::new();
    let payload = b"original independent contents";
    let mut source = fixture.source("clone-source", payload);
    let mut target = fixture.source("clone-target", b"");
    let directory = File::open(fixture.root.path()).unwrap();
    require_same_xfs_mount(&directory, &source).unwrap();
    require_same_xfs_mount(&directory, &target).unwrap();
    let source_before = FileStamp::from_metadata(&source.metadata().unwrap());
    let target_before = target.metadata().unwrap();
    let source_position = source.stream_position().unwrap();
    clone_whole_file(&source, &target).unwrap();
    assert_eq!(
        FileStamp::from_metadata(&source.metadata().unwrap()),
        source_before
    );
    assert_eq!(source.stream_position().unwrap(), source_position);
    assert_eq!(target.stream_position().unwrap(), 0);
    let cloned = target.metadata().unwrap();
    assert_eq!(
        (cloned.dev(), cloned.ino()),
        (target_before.dev(), target_before.ino())
    );
    assert_ne!(source_before.inode, cloned.ino());
    assert_eq!((cloned.nlink(), cloned.mode() & 0o777), (1, 0o600));
    assert_eq!(cloned.len(), payload.len() as u64);
    source.seek(SeekFrom::Start(0)).unwrap();
    source.write_all(b"S").unwrap();
    assert_eq!(
        fs::read(fixture.root.path().join("clone-target")).unwrap(),
        payload
    );
    target.write_all(b"T").unwrap();
    let mut expected_source = payload.to_vec();
    expected_source[0] = b'S';
    let mut expected_target = payload.to_vec();
    expected_target[0] = b'T';
    assert_eq!(
        fs::read(fixture.root.path().join("clone-source")).unwrap(),
        expected_source
    );
    fs::remove_file(fixture.root.path().join("clone-source")).unwrap();
    assert_eq!(
        fs::read(fixture.root.path().join("clone-target")).unwrap(),
        expected_target
    );
    fs::remove_file(fixture.root.path().join("clone-target")).unwrap();
    source.seek(SeekFrom::Start(0)).unwrap();
    let mut still_open = Vec::new();
    source.read_to_end(&mut still_open).unwrap();
    assert_eq!(still_open, expected_source);
}

#[test]
fn whole_clone_preserves_unaligned_lengths_and_sparse_logical_bytes() {
    let fixture = Fixture::new();
    for length in [1_u64, 10_003, 2 * 1024 * 1024 + 17] {
        let mut source = fixture.source(&format!("sparse-source-{length}"), b"");
        let target = fixture.source(&format!("sparse-target-{length}"), b"");
        source.set_len(length).unwrap();
        source.write_all(b"A").unwrap();
        source.seek(SeekFrom::Start(length - 1)).unwrap();
        source.write_all(b"Z").unwrap();
        let before = FileStamp::from_metadata(&source.metadata().unwrap());
        clone_whole_file(&source, &target).unwrap();
        assert_eq!(
            FileStamp::from_metadata(&source.metadata().unwrap()),
            before
        );
        let left = fs::read(fixture.root.path().join(format!("sparse-source-{length}"))).unwrap();
        let right = fs::read(fixture.root.path().join(format!("sparse-target-{length}"))).unwrap();
        assert_eq!(left, right);
        assert_eq!(target.metadata().unwrap().len(), length);
        if length > 1024 * 1024 {
            assert!(source.metadata().unwrap().blocks() * 512 < length / 2);
            assert!(target.metadata().unwrap().blocks() * 512 < length / 2);
        }
    }
}

#[test]
fn clone_rejects_aliases_links_nonprivate_and_nonempty_files_without_truncating_them() {
    for defect in [
        "empty-source",
        "nonempty-target",
        "source-link",
        "target-link",
        "source-mode",
        "target-mode",
        "same-inode",
    ] {
        let fixture = Fixture::new();
        let source = fixture.source(
            "checked-source",
            if defect == "empty-source" {
                b""
            } else {
                b"source"
            },
        );
        let target = fixture.source(
            "checked-target",
            if defect == "nonempty-target" {
                b"keep target"
            } else {
                b""
            },
        );
        match defect {
            "source-link" => fs::hard_link(
                fixture.root.path().join("checked-source"),
                fixture.root.path().join("alias"),
            )
            .unwrap(),
            "target-link" => fs::hard_link(
                fixture.root.path().join("checked-target"),
                fixture.root.path().join("alias"),
            )
            .unwrap(),
            "source-mode" => source
                .set_permissions(Permissions::from_mode(0o644))
                .unwrap(),
            "target-mode" => target
                .set_permissions(Permissions::from_mode(0o400))
                .unwrap(),
            _ => {}
        }
        let source_before = FileStamp::from_metadata(&source.metadata().unwrap());
        let target_before = FileStamp::from_metadata(&target.metadata().unwrap());
        let result = clone_whole_file(
            &source,
            if defect == "same-inode" {
                &source
            } else {
                &target
            },
        );
        assert!(
            matches!(result, Err(RuntimeError::IdentityMismatch(_))),
            "{defect}"
        );
        assert_eq!(
            FileStamp::from_metadata(&source.metadata().unwrap()),
            source_before,
            "{defect}"
        );
        assert_eq!(
            FileStamp::from_metadata(&target.metadata().unwrap()),
            target_before,
            "{defect}"
        );
    }
}

#[test]
fn read_only_destination_returns_real_clone_error_and_retains_both_files() {
    let fixture = Fixture::new();
    let source = fixture.source("readable-source", b"source bytes");
    drop(fixture.source("read-only-fd", b""));
    let target = File::open(fixture.root.path().join("read-only-fd")).unwrap();
    let before = FileStamp::from_metadata(&source.metadata().unwrap());
    let RuntimeError::Io(error) = clone_whole_file(&source, &target).unwrap_err() else {
        panic!("valid metadata must reach the real FICLONE descriptor check");
    };
    assert_eq!(
        error.raw_os_error(),
        Some(rustix::io::Errno::BADF.raw_os_error())
    );
    assert_eq!(target.metadata().unwrap().len(), 0);
    assert_eq!(
        FileStamp::from_metadata(&source.metadata().unwrap()),
        before
    );
}

#[test]
fn cross_device_clone_is_rejected_without_read_write_fallback() {
    let fixture = Fixture::new();
    let source = fixture.source("cross-device-source", b"original data");
    let other = tempfile::tempdir_in("/dev/shm").unwrap();
    let target = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(other.path().join("target"))
        .unwrap();
    assert_ne!(
        source.metadata().unwrap().dev(),
        target.metadata().unwrap().dev(),
        "this Linux check requires the configured data FS and independent tmpfs"
    );
    assert!(matches!(
        clone_whole_file(&source, &target),
        Err(RuntimeError::IdentityMismatch(_))
    ));
    assert_eq!(target.metadata().unwrap().len(), 0);
    assert_eq!(
        fs::read(fixture.root.path().join("cross-device-source")).unwrap(),
        b"original data"
    );
}

#[test]
fn non_xfs_clone_is_rejected_before_content_creation() {
    let root = tempfile::tempdir_in("/dev/shm").unwrap();
    let mut source = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(root.path().join("source"))
        .unwrap();
    let target = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(root.path().join("target"))
        .unwrap();
    source
        .write_all(b"unsupported FS retains the original")
        .unwrap();
    let before = FileStamp::from_metadata(&source.metadata().unwrap());
    assert!(matches!(
        clone_whole_file(&source, &target),
        Err(RuntimeError::IdentityMismatch(_))
    ));
    assert_eq!(target.metadata().unwrap().len(), 0);
    assert_eq!(
        FileStamp::from_metadata(&source.metadata().unwrap()),
        before
    );
}

#[test]
fn copies_actual_bytes_and_publishes_exact_files_without_reusing_names() {
    let fixture = Fixture::new();
    let key = [1; 32];
    let stage = fixture.full_stage(key);
    let measurements = stage.measurements();
    let published = stage.publish(b"{\"bound\":true}", &measurements).unwrap();
    assert_eq!(published.files, measurements);
    assert_eq!(
        published.manifest_sha256,
        <[u8; 32]>::from(Sha256::digest(b"{\"bound\":true}"))
    );
    let bundle = fixture.store.join(key_name("capture-", &key));
    assert!(!fixture.store.join(key_name("staging-", &key)).exists());
    for entry in &published.files {
        let path = bundle.join(entry.artifact.relative_path());
        let bytes = fs::read(&path).unwrap();
        assert_eq!(bytes, b"actual bytes");
        assert_eq!(entry.sha256, <[u8; 32]>::from(Sha256::digest(&bytes)));
        assert_eq!(entry.length, bytes.len() as u64);
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o400);
    }
    assert_eq!(bundle.metadata().unwrap().mode() & 0o777, 0o500);
    assert!(fixture.open().begin(key).is_err());
}

#[test]
fn stage_drop_and_copy_error_keep_original_and_partial_materials() {
    let fixture = Fixture::new();
    let key = [2; 32];
    let mut original = fixture.source("original", b"preserve live state");
    original.seek(SeekFrom::Start(0)).unwrap();
    let source_path = fixture.root.path().join("original");
    let mut write_only = OpenOptions::new().write(true).open(&source_path).unwrap();
    let mut stage = fixture.open().begin(key).unwrap();
    assert!(
        stage
            .copy_artifact(
                &mut write_only,
                fixture.owner,
                SnapshotArtifact::Memory,
                100
            )
            .is_err()
    );
    drop(stage);
    assert_eq!(fs::read(source_path).unwrap(), b"preserve live state");
    assert!(
        fixture
            .store
            .join(key_name("staging-", &key))
            .join("memory.bin")
            .exists()
    );
    assert!(!fixture.store.join(key_name("capture-", &key)).exists());
    assert!(fixture.open().begin(key).is_err());
}

#[test]
#[ignore = "subprocess entry with a private file size limit"]
fn actual_clone_size_limit_error_child() {
    let root = std::env::var_os("SANDPROOF_UNIT_CLONE_FSIZE_ROOT").unwrap();
    let root = std::path::PathBuf::from(root);
    let owner = rustix::process::geteuid().as_raw();
    let store = SnapshotStore::open_for_owner(&root.join("store"), owner).unwrap();
    let mut source = File::open(root.join("large-source")).unwrap();
    let original = FileStamp::from_metadata(&source.metadata().unwrap());
    let key = [27; 32];
    let mut stage = store.begin(key).unwrap();
    let result = stage.copy_artifact(&mut source, owner, SnapshotArtifact::Memory, 196_608);
    let RuntimeError::Io(error) = result.unwrap_err() else {
        panic!("expected actual FICLONE size-limit failure");
    };
    // The fixed Linux/XFS operator sample returns EINVAL from whole FICLONE
    // under this exact limit, before any target bytes become established.
    assert_eq!(
        error.raw_os_error(),
        Some(rustix::io::Errno::INVAL.raw_os_error())
    );
    assert!(
        stage.measurements().is_empty(),
        "a failed clone is not a completed artifact"
    );
    drop(stage);
    let length = fs::metadata(
        root.join("store")
            .join(key_name("staging-", &key))
            .join("memory.bin"),
    )
    .unwrap()
    .len();
    assert_eq!(
        length, 0,
        "the actual clone size-limit failure precedes content creation"
    );
    assert_eq!(
        FileStamp::from_metadata(&source.metadata().unwrap()),
        original
    );
    assert!(!root.join("store").join(key_name("capture-", &key)).exists());
    assert!(
        store.begin(key).is_err(),
        "same original partial work cannot be silently reused"
    );
}

#[test]
fn actual_clone_size_limit_failure_keeps_empty_target_and_original_source() {
    let fixture = Fixture::new();
    let payload = vec![b'L'; 196_608];
    drop(fixture.source("large-source", &payload));
    // Keep the limit/ignored signal local to this exact child. CoW has no
    // userspace mid-write boundary: check the real ioctl refusal, not a fake
    // partial-copy count or an assumed EFBIG from the old write loop.
    let output = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "trap '' XFSZ; ulimit -f 128; exec \"$@\"",
            "clone-fsize",
        ])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "--ignored",
            "snapshot_store::tests::actual_clone_size_limit_error_child",
            "--nocapture",
        ])
        .env("SANDPROOF_UNIT_CLONE_FSIZE_ROOT", fixture.root.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read(fixture.root.path().join("large-source")).unwrap(),
        payload
    );
    assert_eq!(
        fixture
            .store
            .join(key_name("staging-", &[27; 32]))
            .join("memory.bin")
            .metadata()
            .unwrap()
            .len(),
        0
    );
}

#[test]
#[ignore = "requires root and independently prepared source/store XFS project quotas"]
fn actual_project_quota_clone_failure_keeps_original_source_and_staging() {
    check_project_quota_clone_failure(None);
}

#[test]
#[ignore = "requires root and a third private XFS project with enough quota for the control clone"]
fn actual_project_quota_clone_failure_with_healthy_control() {
    let control = PathBuf::from(
        std::env::var_os("SANDPROOF_UNIT_CLONE_QUOTA_CONTROL")
            .expect("explicit prepared healthy control store required"),
    );
    check_project_quota_clone_failure(Some(&control));
}

fn check_project_quota_clone_failure(control_path: Option<&Path>) {
    assert_eq!(rustix::process::geteuid().as_raw(), 0, "root required");
    let source_path = std::path::PathBuf::from(
        std::env::var_os("SANDPROOF_UNIT_CLONE_QUOTA_SOURCE")
            .expect("explicit prepared quota source required"),
    );
    let store_path = std::path::PathBuf::from(
        std::env::var_os("SANDPROOF_UNIT_CLONE_QUOTA_STORE")
            .expect("explicit prepared quota store required"),
    );
    assert!(source_path.is_absolute() && store_path.is_absolute());
    assert_eq!(source_path.canonicalize().unwrap(), source_path);
    assert_eq!(store_path.canonicalize().unwrap(), store_path);
    assert!(fs::read_dir(&store_path).unwrap().next().is_none());
    let store = SnapshotStore::open(&store_path).unwrap();
    let mut source = File::from(
        open(
            &source_path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap(),
    );
    let control = control_path.map(|path| {
        assert!(path.is_absolute());
        assert_eq!(path.canonicalize().unwrap(), path);
        assert!(fs::read_dir(path).unwrap().next().is_none());
        let control = SnapshotStore::open(path).unwrap();
        require_same_xfs_mount(&store.directory, &control.directory).unwrap();
        let limited = store.directory.metadata().unwrap();
        let healthy = control.directory.metadata().unwrap();
        assert_ne!(
            limited.ino(),
            healthy.ino(),
            "independent control store required"
        );
        control
    });
    let original = source.metadata().unwrap();
    assert_eq!(original.uid(), 0);
    assert_eq!(original.len(), 2 * 1024 * 1024);
    assert!(
        original.blocks() * 512 >= original.len(),
        "dense source required"
    );
    let source_before = FileStamp::from_metadata(&original);
    let digest_before: [u8; 32] = Sha256::digest(fs::read(&source_path).unwrap()).into();
    let (partial, target) = check_limited_project_clone(
        &store,
        &mut source,
        &source_path,
        &original,
        &source_before,
        digest_before,
    );

    if let Some(control) = control {
        let control_key = [34; 32];
        let mut stage = control.begin(control_key).unwrap();
        let measurement = stage
            .copy_artifact(&mut source, 0, SnapshotArtifact::Memory, original.len())
            .unwrap();
        assert_eq!(measurement.length, original.len());
        assert_eq!(measurement.sha256, digest_before);
        assert_eq!(stage.measurements(), [measurement]);
        let control_file = control
            .path
            .join(key_name("staging-", &control_key))
            .join("memory.bin");
        let healthy = fs::symlink_metadata(control_file).unwrap();
        assert_eq!(healthy.dev(), original.dev());
        assert_ne!(healthy.ino(), original.ino());
        assert_ne!(healthy.ino(), target.ino());
        assert_eq!(
            (healthy.len(), healthy.nlink(), healthy.mode() & 0o777),
            (original.len(), 1, 0o400)
        );
        assert_eq!(
            FileStamp::from_metadata(&source.metadata().unwrap()),
            source_before
        );
        assert_eq!(
            FileStamp::from_metadata(&fs::symlink_metadata(partial.join("memory.bin")).unwrap()),
            FileStamp::from_metadata(&target)
        );
        eprintln!(
            "healthy control after quota refusal inode={} bytes={} source_sha256={digest_before:?}",
            healthy.ino(),
            healthy.len()
        );
    }
}

fn check_limited_project_clone(
    store: &SnapshotStore,
    source: &mut File,
    source_path: &Path,
    original: &std::fs::Metadata,
    source_before: &FileStamp,
    digest_before: [u8; 32],
) -> (PathBuf, std::fs::Metadata) {
    let store_path = &store.path;
    let key = [33; 32];
    let partial = store_path.join(key_name("staging-", &key));
    let mut stage = store.begin(key).unwrap();
    let staging_before = fs::symlink_metadata(&partial).unwrap();
    let mut phases = Vec::new();
    let result = stage.copy_artifact_observing(
        source,
        0,
        SnapshotArtifact::Memory,
        original.len(),
        &mut |artifact, event| {
            assert_eq!(artifact, SnapshotArtifact::Memory);
            phases.push(event);
            Ok(())
        },
    );
    let RuntimeError::Io(error) = result.unwrap_err() else {
        panic!("expected actual kernel project space/quota refusal");
    };
    let errno = error.raw_os_error().expect("actual kernel errno required");
    assert!(
        errno == rustix::io::Errno::NOSPC.raw_os_error()
            || errno == rustix::io::Errno::DQUOT.raw_os_error(),
        "expected ENOSPC or EDQUOT, got {errno}"
    );
    assert_eq!(phases, [SnapshotArtifactEvent::BeforeClone]);
    assert!(stage.measurements().is_empty());
    assert_eq!(
        FileStamp::from_metadata(&source.metadata().unwrap()),
        *source_before
    );
    assert_eq!(
        FileStamp::from_metadata(&fs::symlink_metadata(source_path).unwrap()),
        *source_before
    );
    let digest_after: [u8; 32] = Sha256::digest(fs::read(source_path).unwrap()).into();
    assert_eq!(digest_after, digest_before);
    drop(stage);
    let retained = fs::symlink_metadata(&partial).unwrap();
    assert!(retained.is_dir());
    assert_eq!(
        (retained.dev(), retained.ino()),
        (staging_before.dev(), staging_before.ino())
    );
    let target = fs::symlink_metadata(partial.join("memory.bin")).unwrap();
    assert!(target.is_file());
    assert_eq!(
        target.len(),
        0,
        "this quota refusal precedes complete cloning"
    );
    assert_eq!(
        (target.uid(), target.nlink(), target.mode() & 0o777),
        (0, 1, 0o600)
    );
    assert_eq!(target.dev(), original.dev());
    assert_ne!(target.ino(), original.ino());
    assert!(!store_path.join(key_name("capture-", &key)).exists());
    assert!(!store_path.join(key_name("completed-", &key)).exists());
    assert!(
        matches!(store.begin(key), Err(RuntimeError::Io(error))
            if error.raw_os_error() == Some(rustix::io::Errno::EXIST.raw_os_error())),
        "same partial work cannot be adopted"
    );
    eprintln!(
        "quota clone refusal errno={errno} source_device={} source_inode={} source_bytes={} source_sha256={digest_after:?} target_inode={} target_bytes={}",
        original.dev(),
        original.ino(),
        original.len(),
        target.ino(),
        target.len()
    );
    (partial, target)
}

#[test]
fn real_parent_sync_error_after_publish_keeps_original_bundle_reopenable() {
    let fixture = Fixture::new();
    let key = [28; 32];
    let mut stage = fixture.full_stage(key);
    let measured = stage.measurements();
    let before = stage.parent.metadata().unwrap();
    // O_PATH is the SAME original directory inode: renameat is valid, but
    // fsync on this descriptor returns EBADF after the actual publication.
    // This is fixture-only FD substitution, never a production sync bypass.
    stage.parent = File::from(
        open(
            &fixture.store,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap(),
    );
    assert_eq!(
        (
            stage.parent.metadata().unwrap().dev(),
            stage.parent.metadata().unwrap().ino()
        ),
        (before.dev(), before.ino())
    );
    assert!(matches!(
        stage.publish(b"original bound manifest", &measured),
        Err(RuntimeError::Io(_))
    ));
    let bundle = fixture
        .open()
        .open_bundle(
            key,
            BundleReadLimits {
                state_bytes: 100,
                memory_bytes: 100,
                disk_bytes: 100,
            },
        )
        .unwrap();
    assert_eq!(bundle.manifest_bytes(), b"original bound manifest");
    assert_eq!(bundle.measurements(), measured);
    assert!(
        fixture.open().begin(key).is_err(),
        "visible publication must not be repeated"
    );
    for index in 0..3 {
        assert_eq!(
            fs::read(fixture.root.path().join(format!("source-{index}"))).unwrap(),
            b"actual bytes"
        );
    }
}

fn assert_short_manifest_retained(stage: &Path, before: &Metadata, expected: &[u8]) {
    let retained = stage.symlink_metadata().unwrap();
    assert_eq!(
        (retained.dev(), retained.ino(), retained.mode() & 0o777),
        (before.dev(), before.ino(), 0o700)
    );
    let manifest = stage.join("manifest.json");
    assert_eq!(fs::read(&manifest).unwrap().as_slice(), expected);
    let saved = manifest.symlink_metadata().unwrap();
    assert_eq!((saved.mode() & 0o777, saved.nlink()), (0o600, 1));
}

fn assert_path_missing(path: &Path) {
    let error = path.symlink_metadata().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound, "{path:?}");
}

#[test]
#[ignore = "requires approved XFS and an isolated child with RLIMIT_FSIZE=128 and SIGXFSZ ignored"]
fn actual_manifest_short_write_retains_stage_and_allows_healthy_publication() {
    use rustix::process::{Resource, getrlimit, setrlimit};

    const PREFIX_BYTES: usize = 128;
    let mut limit = getrlimit(Resource::Fsize);
    assert_eq!(limit.current, Some(PREFIX_BYTES as u64));
    let fixture = Fixture::new();
    let store = fixture.open();
    let key = [42; 32];
    let healthy_key = [43; 32];
    let stage = fixture.full_stage(key);
    let measured = stage.measurements();
    let stage_path = fixture.store.join(key_name("staging-", &key));
    let stage_before = stage_path.symlink_metadata().unwrap();
    let mut healthy = store.begin(healthy_key).unwrap();
    let originals = measured
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let path = fixture.root.path().join(format!("source-{index}"));
            let mut source = File::open(&path).unwrap();
            let stamp = FileStamp::from_metadata(&source.metadata().unwrap());
            assert_eq!(
                healthy
                    .copy_artifact(&mut source, fixture.owner, entry.artifact, entry.length)
                    .unwrap(),
                *entry
            );
            let clone = stage_path.join(entry.artifact.relative_path());
            (
                path,
                stamp,
                FileStamp::from_metadata(&clone.metadata().unwrap()),
            )
        })
        .collect::<Vec<_>>();

    // The storage primitive receives already validated, opaque manifest bytes.
    let manifest = serde_json::to_vec(&serde_json::json!({"payload": "m".repeat(1024)})).unwrap();
    assert!(manifest.len() > PREFIX_BYTES);
    let result = stage.publish(&manifest, &measured);
    let RuntimeError::Io(error) = result.unwrap_err() else {
        panic!("the original manifest write must reach the process file-size limit");
    };
    assert_eq!(
        error.raw_os_error(),
        Some(rustix::io::Errno::FBIG.raw_os_error())
    );
    let prefix = &manifest[..PREFIX_BYTES];
    assert_short_manifest_retained(&stage_path, &stage_before, prefix);
    for (entry, (_, _, stamp)) in measured.iter().zip(&originals) {
        let path = stage_path.join(entry.artifact.relative_path());
        let metadata = path.symlink_metadata().unwrap();
        assert_eq!(&FileStamp::from_metadata(&metadata), stamp);
        assert_eq!(
            <[u8; 32]>::from(Sha256::digest(fs::read(path).unwrap())),
            entry.sha256
        );
    }
    for kind in ["capture-", "completed-"] {
        assert_path_missing(&fixture.store.join(key_name(kind, &key)));
    }
    let limits = BundleReadLimits {
        state_bytes: 100,
        memory_bytes: 100,
        disk_bytes: 100,
    };
    assert!(store.open_bundle(key, limits).is_err());
    assert!(matches!(store.begin(key), Err(RuntimeError::Io(error))
        if error.raw_os_error() == Some(rustix::io::Errno::EXIST.raw_os_error())));
    let plan = store.capture_retirement_plan(key).unwrap();
    let plan: CaptureStoreRetirement =
        serde_json::from_slice(&serde_json::to_vec(&plan).unwrap()).unwrap();

    // Raise only this child's soft limit for the healthy key; never retry the
    // interrupted publish or replace its partial manifest.
    limit.current = Some(manifest.len() as u64);
    setrlimit(Resource::Fsize, limit).unwrap();
    let published = healthy.publish(&manifest, &measured).unwrap();
    assert_eq!(
        *published.manifest_sha256(),
        <[u8; 32]>::from(Sha256::digest(&manifest))
    );
    assert_short_manifest_retained(&stage_path, &stage_before, prefix);
    let reopened = fixture.open();
    reopened.retire_capture_material(&plan).unwrap();
    reopened.retire_capture_material(&plan).unwrap();
    assert_path_missing(&stage_path);
    let bundle = reopened.open_bundle(healthy_key, limits).unwrap();
    assert_eq!(bundle.manifest_bytes(), manifest.as_slice());
    assert_eq!(bundle.measurements(), measured);
    for (path, stamp, _) in originals {
        assert_eq!(
            FileStamp::from_metadata(&path.symlink_metadata().unwrap()),
            stamp
        );
    }
    eprintln!(
        "manifest short write kept {} of {} bytes, errno=EFBIG; healthy key reopened and original partial plan retired",
        prefix.len(),
        manifest.len()
    );
}

#[test]
fn measurement_observer_follows_full_clone_and_failure_never_seals_the_artifact() {
    let fixture = Fixture::new();
    let key = [29; 32];
    let payload = vec![7; COPY_BUFFER_BYTES * 2];
    let mut source = fixture.source("observed-source", &payload);
    let mut stage = fixture.open().begin(key).unwrap();
    let partial = fixture
        .store
        .join(key_name("staging-", &key))
        .join("memory.bin");
    let mut events = Vec::new();
    let result = stage.copy_artifact_observing(
        &mut source,
        fixture.owner,
        SnapshotArtifact::Memory,
        payload.len() as u64,
        &mut |role, event| {
            events.push(event);
            assert_eq!(role, SnapshotArtifact::Memory);
            if event == SnapshotArtifactEvent::BeforeClone {
                assert_eq!(partial.metadata().unwrap().len(), 0);
                return Ok(());
            }
            // The whole independent clone already exists, even though the
            // SHA-256 reader has not measured all logical bytes yet.
            assert_eq!(fs::read(&partial).unwrap(), payload);
            if event == SnapshotArtifactEvent::Cloned {
                return Ok(());
            }
            assert_eq!(
                event,
                SnapshotArtifactEvent::Measuring {
                    measured_bytes: COPY_BUFFER_BYTES as u64,
                    total_bytes: payload.len() as u64
                }
            );
            Err(RuntimeError::Io(io::Error::other(
                "controlled target measurement boundary failure",
            )))
        },
    );
    assert!(result.is_err());
    assert_eq!(
        events,
        vec![
            SnapshotArtifactEvent::BeforeClone,
            SnapshotArtifactEvent::Cloned,
            SnapshotArtifactEvent::Measuring {
                measured_bytes: COPY_BUFFER_BYTES as u64,
                total_bytes: payload.len() as u64
            }
        ]
    );
    assert!(stage.measurements().is_empty());
    assert_eq!(
        fs::read(fixture.root.path().join("observed-source")).unwrap(),
        payload
    );
    assert!(!fixture.store.join(key_name("capture-", &key)).exists());
}

#[test]
fn clone_measurement_and_sync_window_failures_retain_the_same_unsealed_work() {
    for stop in [
        SnapshotArtifactEvent::BeforeClone,
        SnapshotArtifactEvent::Cloned,
        SnapshotArtifactEvent::BeforeSync,
        SnapshotArtifactEvent::Synced,
    ] {
        let fixture = Fixture::new();
        let key = [30; 32];
        let payload = vec![9; COPY_BUFFER_BYTES * 2];
        let mut source = fixture.source("window-source", &payload);
        let before = FileStamp::from_metadata(&source.metadata().unwrap());
        let mut stage = fixture.open().begin(key).unwrap();
        let target = fixture
            .store
            .join(key_name("staging-", &key))
            .join("memory.bin");
        let result = stage.copy_artifact_observing(
            &mut source,
            fixture.owner,
            SnapshotArtifact::Memory,
            payload.len() as u64,
            &mut |_, event| {
                if event != stop {
                    return Ok(());
                }
                assert_eq!(
                    target.metadata().unwrap().len(),
                    if stop == SnapshotArtifactEvent::BeforeClone {
                        0
                    } else {
                        payload.len() as u64
                    }
                );
                if stop == SnapshotArtifactEvent::Synced {
                    assert_eq!(target.metadata().unwrap().mode() & 0o777, 0o400);
                }
                Err(RuntimeError::Io(io::Error::other(
                    "controlled real materialization boundary failure",
                )))
            },
        );
        assert!(result.is_err(), "{stop:?}");
        assert!(stage.measurements().is_empty());
        drop(stage);
        assert_eq!(
            FileStamp::from_metadata(&source.metadata().unwrap()),
            before
        );
        assert!(target.exists());
        assert!(!fixture.store.join(key_name("capture-", &key)).exists());
        assert!(fixture.open().begin(key).is_err());
    }
}

#[test]
fn source_or_clone_mutation_during_measurement_or_sync_prevents_sealing() {
    for mutate_source in [true, false] {
        for stop in [
            SnapshotArtifactEvent::BeforeClone,
            SnapshotArtifactEvent::Cloned,
            SnapshotArtifactEvent::BeforeSync,
            SnapshotArtifactEvent::Synced,
        ] {
            let fixture = Fixture::new();
            let key = [31; 32];
            let payload = vec![8; COPY_BUFFER_BYTES * 2];
            let mut source = fixture.source("mutable-source", &payload);
            let mut stage = fixture.open().begin(key).unwrap();
            let target = fixture
                .store
                .join(key_name("staging-", &key))
                .join("memory.bin");
            let result = stage.copy_artifact_observing(
                &mut source,
                fixture.owner,
                SnapshotArtifact::Memory,
                payload.len() as u64,
                &mut |_, event| {
                    if event == stop {
                        let path = if mutate_source {
                            fixture.root.path().join("mutable-source")
                        } else {
                            target.clone()
                        };
                        fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
                        let mut writer = OpenOptions::new().write(true).open(path).unwrap();
                        writer.write_all(b"X").unwrap();
                        // Deterministic identity/length change; do not rely on
                        // the filesystem timestamp clock advancing in this test.
                        writer.set_len(payload.len() as u64 - 1).unwrap();
                    }
                    Ok(())
                },
            );
            assert!(
                matches!(result, Err(RuntimeError::IdentityMismatch(_))),
                "{mutate_source}/{stop:?}"
            );
            assert!(stage.measurements().is_empty());
            assert!(!fixture.store.join(key_name("capture-", &key)).exists());
            if mutate_source {
                assert_eq!(
                    fs::read(target).unwrap(),
                    if stop == SnapshotArtifactEvent::BeforeClone {
                        Vec::new()
                    } else {
                        payload
                    }
                );
            } else {
                assert_eq!(
                    fs::read(fixture.root.path().join("mutable-source")).unwrap(),
                    payload
                );
            }
        }
    }
}

#[test]
fn second_artifact_kernel_clone_failure_keeps_the_first_and_all_material_responsibility() {
    let fixture = Fixture::new();
    let key = [32; 32];
    let mut stage = fixture.open().begin(key).unwrap();
    let mut state_source = fixture.source("first-state", b"original state");
    stage
        .copy_artifact(
            &mut state_source,
            fixture.owner,
            SnapshotArtifact::State,
            100,
        )
        .unwrap();
    drop(fixture.source("second-memory", b"original memory"));
    let mut write_only = OpenOptions::new()
        .write(true)
        .open(fixture.root.path().join("second-memory"))
        .unwrap();
    assert!(matches!(
        stage.copy_artifact(
            &mut write_only,
            fixture.owner,
            SnapshotArtifact::Memory,
            100
        ),
        Err(RuntimeError::Io(_))
    ));
    assert_eq!(stage.measurements().len(), 1);
    let measured = stage.measurements();
    assert!(
        stage
            .publish(b"incomplete bundle cannot publish", &measured)
            .is_err()
    );
    let partial = fixture.store.join(key_name("staging-", &key));
    assert_eq!(
        fs::read(partial.join("state.bin")).unwrap(),
        b"original state"
    );
    assert_eq!(partial.join("memory.bin").metadata().unwrap().len(), 0);
    assert_eq!(
        fs::read(fixture.root.path().join("second-memory")).unwrap(),
        b"original memory"
    );
    assert!(!fixture.store.join(key_name("capture-", &key)).exists());
    assert!(fixture.open().begin(key).is_err());
}

#[test]
fn rejects_hardlinked_non_private_wrong_owner_empty_and_over_budget_sources() {
    let fixture = Fixture::new();
    let mut stage = fixture.open().begin([3; 32]).unwrap();
    let mut source = fixture.source("source", b"payload");
    let role = SnapshotArtifact::State;
    assert!(
        stage
            .copy_artifact(&mut source, fixture.owner, role, 6)
            .is_err()
    );
    assert!(
        stage
            .copy_artifact(&mut source, fixture.owner.wrapping_add(1), role, 100)
            .is_err()
    );
    source
        .set_permissions(Permissions::from_mode(0o644))
        .unwrap();
    assert!(
        stage
            .copy_artifact(&mut source, fixture.owner, role, 100)
            .is_err()
    );
    source
        .set_permissions(Permissions::from_mode(0o600))
        .unwrap();
    fs::hard_link(
        fixture.root.path().join("source"),
        fixture.root.path().join("alias"),
    )
    .unwrap();
    assert!(
        stage
            .copy_artifact(&mut source, fixture.owner, role, 100)
            .is_err()
    );
    let mut empty = fixture.source("empty", b"");
    assert!(
        stage
            .copy_artifact(&mut empty, fixture.owner, role, 100)
            .is_err()
    );
    assert!(stage.measurements().is_empty());
}

#[test]
fn rejects_symlink_ancestor_and_non_private_store() {
    let fixture = Fixture::new();
    let link = fixture.root.path().join("alias");
    symlink(&fixture.store, &link).unwrap();
    assert!(SnapshotStore::open_for_owner(&link, fixture.owner).is_err());
    fs::set_permissions(&fixture.store, Permissions::from_mode(0o755)).unwrap();
    assert!(SnapshotStore::open_for_owner(&fixture.store, fixture.owner).is_err());
}

#[test]
fn missing_or_forged_measurements_cannot_publish() {
    let fixture = Fixture::new();
    let key = [4; 32];
    let stage = fixture.full_stage(key);
    let mut expected = stage.measurements();
    expected[0].sha256[0] ^= 1;
    assert!(stage.publish(b"bound manifest", &expected).is_err());
    assert!(!fixture.store.join(key_name("capture-", &key)).exists());
    assert!(fixture.store.join(key_name("staging-", &key)).exists());
}

#[test]
fn missing_disk_cannot_publish_and_duplicate_role_is_rejected() {
    let fixture = Fixture::new();
    let key = [5; 32];
    let mut stage = fixture.open().begin(key).unwrap();
    let mut source = fixture.source("source", b"actual bytes");
    stage
        .copy_artifact(&mut source, fixture.owner, SnapshotArtifact::State, 100)
        .unwrap();
    assert!(
        stage
            .copy_artifact(&mut source, fixture.owner, SnapshotArtifact::State, 100)
            .is_err()
    );
    stage
        .copy_artifact(&mut source, fixture.owner, SnapshotArtifact::Memory, 100)
        .unwrap();
    let expected = stage.measurements();
    assert!(stage.publish(b"manifest", &expected).is_err());
}

#[test]
fn replacement_or_modification_of_copied_file_cannot_publish() {
    for replace in [false, true] {
        let fixture = Fixture::new();
        let key = [6; 32];
        let stage = fixture.full_stage(key);
        let expected = stage.measurements();
        let path = fixture
            .store
            .join(key_name("staging-", &key))
            .join("state.bin");
        if replace {
            fs::rename(&path, path.with_extension("old")).unwrap();
            fs::write(&path, b"substitute").unwrap();
        } else {
            fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
            fs::write(&path, b"changed after copy").unwrap();
        }
        assert!(stage.publish(b"manifest", &expected).is_err());
        assert!(!fixture.store.join(key_name("capture-", &key)).exists());
    }
}

#[test]
fn store_must_not_overlap_runtime_even_with_parent_components() {
    let fixture = Fixture::new();
    let store = fixture.open();
    assert!(
        store
            .require_separate_from(&fixture.root.path().join("v"))
            .is_ok()
    );
    assert!(store.require_separate_from(&fixture.store).is_err());
    assert!(
        store
            .require_separate_from(&fixture.store.join("v"))
            .is_err()
    );
    assert!(store.require_separate_from(fixture.root.path()).is_err());
    assert!(
        store
            .require_separate_from(&fixture.store.join("subdir/.."))
            .is_err()
    );
}

#[test]
fn parallel_multi_artifact_measurement_matches_sequential_sha256_and_fadvise_windows() {
    let fixture = Fixture::new();
    let store = fixture.open();
    let key = [41; 32];
    let state_bytes: Vec<u8> = (0..65_539_usize)
        .map(|i| u8::try_from((i * 31 + 1) & 0xff).unwrap())
        .collect();
    let memory_bytes: Vec<u8> = (0..(17 * 1024 * 1024 + 123))
        .map(|i| u8::try_from((i * 73 + 2) & 0xff).unwrap())
        .collect();
    let disk_bytes: Vec<u8> = (0..(5 * 1024 * 1024 + 7))
        .map(|i| u8::try_from((i * 131 + 3) & 0xff).unwrap())
        .collect();

    let expected_state: [u8; 32] = Sha256::digest(&state_bytes).into();
    let expected_memory: [u8; 32] = Sha256::digest(&memory_bytes).into();
    let expected_disk: [u8; 32] = Sha256::digest(&disk_bytes).into();

    let mut state_src = fixture.source("par-state", &state_bytes);
    let mut memory_src = fixture.source("par-memory", &memory_bytes);
    let mut disk_src = fixture.source("par-disk", &disk_bytes);

    let mut stage = store.begin(key).unwrap();
    let measured = stage
        .copy_artifacts_observing(
            &mut [
                (
                    &mut state_src,
                    fixture.owner,
                    SnapshotArtifact::State,
                    state_bytes.len() as u64,
                ),
                (
                    &mut memory_src,
                    fixture.owner,
                    SnapshotArtifact::Memory,
                    memory_bytes.len() as u64,
                ),
                (
                    &mut disk_src,
                    fixture.owner,
                    SnapshotArtifact::Disk(0),
                    disk_bytes.len() as u64,
                ),
            ],
            None,
        )
        .unwrap();

    assert_eq!(measured.len(), 3);
    assert_eq!(measured[0].sha256, expected_state);
    assert_eq!(measured[1].sha256, expected_memory);
    assert_eq!(measured[2].sha256, expected_disk);
    assert_eq!(measured[0].length, state_bytes.len() as u64);
    assert_eq!(measured[1].length, memory_bytes.len() as u64);
    assert_eq!(measured[2].length, disk_bytes.len() as u64);

    stage.publish(b"parallel manifest", &measured).unwrap();

    // Cold open on a fresh SnapshotStore exercises parallel uncached bundle hashing too.
    let cold_store = fixture.open();
    let opened = cold_store
        .open_bundle(
            key,
            BundleReadLimits {
                state_bytes: state_bytes.len() as u64,
                memory_bytes: memory_bytes.len() as u64,
                disk_bytes: disk_bytes.len() as u64,
            },
        )
        .unwrap();
    assert_eq!(opened.measurements(), measured);
}

#[test]
fn parallel_multi_artifact_observer_relays_all_events_and_digests() {
    let fixture = Fixture::new();
    let store = fixture.open();
    let key_obs = [42; 32];
    let obs_state_bytes = vec![0xA1; 1024];
    let obs_mem_bytes = vec![0xB2; COPY_BUFFER_BYTES + 100];
    let obs_disk_bytes = vec![0xC3; COPY_BUFFER_BYTES + 200];
    let mut obs_state = fixture.source("obs-state", &obs_state_bytes);
    let mut obs_mem = fixture.source("obs-mem", &obs_mem_bytes);
    let mut obs_disk = fixture.source("obs-disk", &obs_disk_bytes);
    let mut stage_obs = store.begin(key_obs).unwrap();
    let mut synced = Vec::new();
    let mut max_measured = [0_u64; 3];
    let obs_measured = stage_obs
        .copy_artifacts_observing(
            &mut [
                (
                    &mut obs_state,
                    fixture.owner,
                    SnapshotArtifact::State,
                    obs_state_bytes.len() as u64,
                ),
                (
                    &mut obs_mem,
                    fixture.owner,
                    SnapshotArtifact::Memory,
                    obs_mem_bytes.len() as u64,
                ),
                (
                    &mut obs_disk,
                    fixture.owner,
                    SnapshotArtifact::Disk(0),
                    obs_disk_bytes.len() as u64,
                ),
            ],
            Some(&mut |artifact, event| {
                let idx = match artifact {
                    SnapshotArtifact::State => 0,
                    SnapshotArtifact::Memory => 1,
                    SnapshotArtifact::Disk(0) => 2,
                    SnapshotArtifact::Disk(_) => unreachable!(),
                };
                match event {
                    SnapshotArtifactEvent::Measuring { measured_bytes, .. } => {
                        max_measured[idx] = max_measured[idx].max(measured_bytes);
                    }
                    SnapshotArtifactEvent::Synced => synced.push(artifact),
                    _ => {}
                }
                Ok(())
            }),
        )
        .unwrap();
    assert_eq!(
        synced,
        [
            SnapshotArtifact::State,
            SnapshotArtifact::Memory,
            SnapshotArtifact::Disk(0)
        ]
    );
    assert_eq!(
        max_measured,
        [
            obs_state_bytes.len() as u64,
            obs_mem_bytes.len() as u64,
            obs_disk_bytes.len() as u64
        ]
    );
    assert_eq!(
        obs_measured[0].sha256,
        <[u8; 32]>::from(Sha256::digest(&obs_state_bytes))
    );
    assert_eq!(
        obs_measured[1].sha256,
        <[u8; 32]>::from(Sha256::digest(&obs_mem_bytes))
    );
    assert_eq!(
        obs_measured[2].sha256,
        <[u8; 32]>::from(Sha256::digest(&obs_disk_bytes))
    );
}

#[test]
fn merkle_4m_store_stage_and_cold_bundle_open_round_trip() {
    let fixture = Fixture::new();
    let store = fixture.open().with_digest_scheme(DigestScheme::Merkle4M);
    let key = [77; 32];

    let state_bytes = vec![0x11; 2048];
    let memory_bytes = vec![0x22; 5 * 1024 * 1024 + 33];
    let mut state_src = fixture.source("merkle-state", &state_bytes);
    let mut mem_src = fixture.source("merkle-mem", &memory_bytes);

    let disk_path = fixture.root.path().join("merkle-disk.img");
    let mut disk_file = File::options()
        .create_new(true)
        .read(true)
        .write(true)
        .open(&disk_path)
        .unwrap();
    let disk_len = 64_u64 * 1024 * 1024 + 512;
    disk_file.set_len(disk_len).unwrap();
    disk_file.seek(SeekFrom::Start(8 * 1024 * 1024)).unwrap();
    disk_file.write_all(&vec![0x44; 65_536]).unwrap();
    disk_file
        .set_permissions(Permissions::from_mode(0o400))
        .unwrap();
    disk_file.sync_all().unwrap();

    let mut stage = store.begin(key).unwrap();
    let measured = stage
        .copy_artifacts_observing(
            &mut [
                (
                    &mut state_src,
                    fixture.owner,
                    SnapshotArtifact::State,
                    state_bytes.len() as u64,
                ),
                (
                    &mut mem_src,
                    fixture.owner,
                    SnapshotArtifact::Memory,
                    memory_bytes.len() as u64,
                ),
                (
                    &mut disk_file,
                    fixture.owner,
                    SnapshotArtifact::Disk(0),
                    disk_len,
                ),
            ],
            None,
        )
        .unwrap();

    let expected_state =
        merkle::hash_file_merkle_4m(&state_src, state_bytes.len() as u64, None, None).unwrap();
    let expected_mem =
        merkle::hash_file_merkle_4m(&mem_src, memory_bytes.len() as u64, None, None).unwrap();
    let expected_disk = merkle::hash_file_merkle_4m(&disk_file, disk_len, None, None).unwrap();
    assert_eq!(measured[0].sha256, expected_state);
    assert_eq!(measured[1].sha256, expected_mem);
    assert_eq!(measured[2].sha256, expected_disk);

    stage.publish(b"merkle manifest", &measured).unwrap();

    let cold_store = fixture.open().with_digest_scheme(DigestScheme::Merkle4M);
    let opened = cold_store
        .open_bundle(
            key,
            BundleReadLimits {
                state_bytes: state_bytes.len() as u64,
                memory_bytes: memory_bytes.len() as u64,
                disk_bytes: disk_len,
            },
        )
        .unwrap();
    assert_eq!(opened.measurements(), measured);
}

#[test]
fn unobserved_batch_copy_and_syncfs_publish_preserve_permissions_and_cold_reopen() {
    let fixture = Fixture::new();
    let store = fixture.open().with_digest_scheme(DigestScheme::Merkle4M);
    let key = [88; 32];
    let mut state_src = fixture.source("batch-state.bin", b"state-payload");
    let mut mem_src = fixture.source("batch-mem.bin", &vec![0x5A; 131_072]);
    let mut disk_src = fixture.source("batch-disk.img", &vec![0xA5; 262_144]);

    let mut stage = store.begin(key).unwrap();
    let measured = stage
        .copy_artifacts_observing(
            &mut [
                (&mut state_src, fixture.owner, SnapshotArtifact::State, 1024),
                (
                    &mut mem_src,
                    fixture.owner,
                    SnapshotArtifact::Memory,
                    262_144,
                ),
                (
                    &mut disk_src,
                    fixture.owner,
                    SnapshotArtifact::Disk(0),
                    524_288,
                ),
            ],
            None,
        )
        .unwrap();
    stage.publish(b"batch manifest", &measured).unwrap();

    let bundle_dir = fixture.store.join(key_name("capture-", &key));
    assert_eq!(bundle_dir.metadata().unwrap().mode() & 0o777, 0o500);
    for name in ["manifest.json", "state.bin", "memory.bin", "disk-0.img"] {
        assert_eq!(
            bundle_dir.join(name).metadata().unwrap().mode() & 0o777,
            0o400
        );
    }

    let cold = fixture.open().with_digest_scheme(DigestScheme::Merkle4M);
    let opened = cold
        .open_bundle(
            key,
            BundleReadLimits {
                state_bytes: 1024,
                memory_bytes: 262_144,
                disk_bytes: 524_288,
            },
        )
        .unwrap();
    assert_eq!(opened.manifest_bytes(), b"batch manifest");
    assert_eq!(opened.measurements(), measured);
}

#[test]
fn b10_stage_publish_does_not_clear_concurrent_failure_barrier() {
    let fixture = Fixture::new();
    let store = fixture.open();
    let key = [99; 32];
    let mut stage = store.begin(key).unwrap();
    assert_eq!(stage.start_epoch, 0);

    for (index, role) in [
        SnapshotArtifact::State,
        SnapshotArtifact::Memory,
        SnapshotArtifact::Disk(0),
    ]
    .into_iter()
    .enumerate()
    {
        let mut input = fixture.source(&format!("b10-source-{index}"), b"actual bytes");
        stage
            .copy_artifact(&mut input, fixture.owner, role, 100)
            .unwrap();
    }
    let measured: Vec<_> = stage
        .copied
        .iter()
        .map(|entry| entry.measurement.clone())
        .collect();

    // Simulate a concurrent verification failure recorded after `begin` captured `start_epoch = 0`.
    let failed = store.open_bundle(
        key,
        BundleReadLimits {
            state_bytes: 1,
            memory_bytes: 1,
            disk_bytes: 1,
        },
    );
    assert!(failed.is_err());
    assert_eq!(
        bundle::BundleMeasurements::current_epoch(&store.verified_bundle).unwrap(),
        1
    );

    stage.publish(b"b10 manifest", &measured).unwrap();
    // Stale `publish` must NOT install into the cache over the concurrent failure barrier.
    let cache = store.verified_bundle.lock().unwrap();
    assert_ne!(
        cache.as_ref().map(|c| c.directory_key),
        Some(key),
        "SnapshotStage::publish must not bypass a concurrent failure barrier"
    );
}
