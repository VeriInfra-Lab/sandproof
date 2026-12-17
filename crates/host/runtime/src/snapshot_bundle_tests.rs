use super::*;
use crate::snapshot_store::SnapshotStage;
use std::{
    fs,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink},
};

struct Fixture {
    temporary: tempfile::TempDir,
    store: SnapshotStore,
    key: [u8; 32],
}

impl Fixture {
    fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        fs::set_permissions(temporary.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let root = temporary.path().join("store");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let owner = rustix::process::geteuid().as_raw();
        let store = SnapshotStore::open_for_owner(&root, owner).unwrap();
        let key = [19; 32];
        let mut stage: SnapshotStage = store.begin(key).unwrap();
        for (index, role) in [
            SnapshotArtifact::State,
            SnapshotArtifact::Memory,
            SnapshotArtifact::Disk(0),
        ]
        .into_iter()
        .enumerate()
        {
            let path = temporary.path().join(format!("source-{index}"));
            let mut source = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
                .unwrap();
            source
                .write_all(&[u8::try_from(index + 1).unwrap(); 17])
                .unwrap();
            stage.copy_artifact(&mut source, owner, role, 17).unwrap();
        }
        let measured = stage.measurements();
        stage.publish(b"actual manifest bytes", &measured).unwrap();
        Self {
            temporary,
            store,
            key,
        }
    }
    fn bundle_path(&self) -> std::path::PathBuf {
        self.store.path.join(key_name("capture-", &self.key))
    }
    fn open(&self) -> Result<SnapshotBundle, RuntimeError> {
        self.store.open_bundle(
            self.key,
            BundleReadLimits {
                state_bytes: 17,
                memory_bytes: 17,
                disk_bytes: 17,
            },
        )
    }
    fn writable_directory(&self) {
        fs::set_permissions(self.bundle_path(), fs::Permissions::from_mode(0o700)).unwrap();
    }
    fn seal_directory(&self) {
        fs::set_permissions(self.bundle_path(), fs::Permissions::from_mode(0o500)).unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        for entry in fs::read_dir(&self.store.path).unwrap().flatten() {
            if entry.file_type().unwrap().is_dir() {
                fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
    }
}

const TEST_LIMITS: BundleReadLimits = BundleReadLimits {
    state_bytes: 17,
    memory_bytes: 17,
    disk_bytes: 17,
};

#[test]
fn live_handoff_reuses_every_original_measurement_in_an_independent_store() {
    let fixture = Fixture::new();
    let original = fixture.open().unwrap();
    let handoff = original.live_capture_handoff().unwrap();
    let pipe = serde_json::to_vec(&handoff).unwrap();
    let handoff: LiveCaptureHandoff = serde_json::from_slice(&pipe).unwrap();
    let receiver = SnapshotStore::open_for_owner(&fixture.store.path, fixture.store.owner).unwrap();
    let checked = receiver
        .open_bundle_after_capture_measuring(fixture.key, TEST_LIMITS, Some(&handoff), |_, _| {
            panic!("receiver rehashed an exact producer measurement");
        })
        .unwrap();
    assert_eq!(checked.manifest_sha256(), original.manifest_sha256());
    assert_eq!(checked.measurements(), original.measurements());
    checked.verify_unchanged().unwrap();
}

#[test]
fn changed_live_handoff_artifacts_require_full_measurement_again() {
    let fixture = Fixture::new();
    let original = fixture.open().unwrap();
    let handoff = original.live_capture_handoff().unwrap();
    let disk = fixture.bundle_path().join("disk-0.img");
    fixture.writable_directory();
    fs::remove_file(&disk).unwrap();
    fs::write(&disk, [9u8; 17]).unwrap();
    fs::set_permissions(&disk, fs::Permissions::from_mode(0o400)).unwrap();
    fixture.seal_directory();

    let mut reads = 0;
    let measured = fixture
        .store
        .open_bundle_after_capture_measuring(
            fixture.key,
            TEST_LIMITS,
            Some(&handoff),
            |file, role| {
                reads += 1;
                measure(file, role)
            },
        )
        .unwrap();
    assert_eq!(reads, 3);
    // A manifest binding the original content must reject these measurements.
    assert_eq!(measured.measurements()[..2], original.measurements()[..2]);
    assert_ne!(measured.measurements()[2], original.measurements()[2]);
}

#[test]
fn an_observation_without_live_handoff_remeasures_after_restart_or_lost_protection() {
    let fixture = Fixture::new();
    let original = fixture.open().unwrap();
    let restarted =
        SnapshotStore::open_for_owner(&fixture.store.path, fixture.store.owner).unwrap();
    for receiver in [&fixture.store, &restarted] {
        let mut reads = 0;
        let measured = receiver
            .open_bundle_after_capture_measuring(fixture.key, TEST_LIMITS, None, |file, role| {
                reads += 1;
                measure(file, role)
            })
            .unwrap();
        assert_eq!(reads, 3);
        assert_eq!(measured.measurements(), original.measurements());
    }
}

#[test]
fn verified_bundle_reuses_hashes_but_checks_current_limits_and_restarts_cold() {
    let fixture = Fixture::new();
    let limits = BundleReadLimits {
        state_bytes: 17,
        memory_bytes: 17,
        disk_bytes: 17,
    };
    let original = fixture
        .store
        .open_bundle_measuring(fixture.key, limits, Measurements::Cache, |_, _| {
            panic!("successful publication lost its verified measurements")
        })
        .unwrap()
        .measurements();
    let cached = fixture
        .store
        .open_bundle_measuring(fixture.key, limits, Measurements::Cache, |_, _| {
            panic!("unchanged sealed files were rehashed")
        })
        .unwrap();
    assert_eq!(cached.measurements(), original);
    assert!(
        fixture
            .store
            .open_bundle_measuring(
                fixture.key,
                BundleReadLimits {
                    memory_bytes: 16,
                    ..limits
                },
                Measurements::Cache,
                measure,
            )
            .is_err()
    );
    let reopened = SnapshotStore::open_for_owner(&fixture.store.path, fixture.store.owner).unwrap();
    let mut reads = 0;
    let fresh = reopened
        .open_bundle_measuring(fixture.key, limits, Measurements::Cache, |file, role| {
            reads += 1;
            measure(file, role)
        })
        .unwrap();
    assert_eq!(reads, 3);
    assert_eq!(fresh.measurements(), original);
}

#[test]
fn failed_bundle_check_requires_fresh_measurements_on_the_next_open() {
    let fixture = Fixture::new();
    let original = fixture.open().unwrap().measurements();
    // The file has not changed, so this refusal cannot rely on timestamp
    // granularity to invalidate a previously successful verification.
    assert!(
        fixture
            .store
            .open_bundle(
                fixture.key,
                BundleReadLimits {
                    state_bytes: 17,
                    memory_bytes: 17,
                    disk_bytes: 16,
                }
            )
            .is_err()
    );
    let mut measured = Vec::new();
    let reopened = fixture
        .store
        .open_bundle_measuring(
            fixture.key,
            BundleReadLimits {
                state_bytes: 17,
                memory_bytes: 17,
                disk_bytes: 17,
            },
            Measurements::Cache,
            |file, artifact| {
                measured.push(artifact);
                measure(file, artifact)
            },
        )
        .unwrap();
    assert_eq!(
        measured,
        [
            SnapshotArtifact::State,
            SnapshotArtifact::Memory,
            SnapshotArtifact::Disk(0)
        ]
    );
    assert_eq!(reopened.measurements(), original);
}

#[test]
fn cached_measurement_rechecks_changed_bytes_and_replaced_inodes() {
    let fixture = Fixture::new();
    let original = fixture.open().unwrap().measurements();
    let disk = fixture.bundle_path().join("disk-0.img");
    fixture.writable_directory();
    fs::remove_file(&disk).unwrap();
    fs::write(&disk, [9u8; 17]).unwrap();
    fs::set_permissions(&disk, fs::Permissions::from_mode(0o400)).unwrap();
    fixture.seal_directory();
    let mut reads = 0;
    let fresh = fixture
        .store
        .open_bundle_measuring(
            fixture.key,
            BundleReadLimits {
                state_bytes: 17,
                memory_bytes: 17,
                disk_bytes: 17,
            },
            Measurements::Cache,
            |file, role| {
                reads += 1;
                measure(file, role)
            },
        )
        .unwrap();
    assert_eq!(reads, 1);
    assert_eq!(fresh.measurements()[..2], original[..2]);
    assert_ne!(fresh.measurements()[2], original[2]);
    fs::set_permissions(&disk, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(fixture.open().is_err());
    fs::write(&disk, [8u8; 17]).unwrap();
    fs::set_permissions(&disk, fs::Permissions::from_mode(0o400)).unwrap();
    let changed = fixture.open().unwrap();
    assert_ne!(changed.measurements()[2], fresh.measurements()[2]);
}

#[test]
fn reopens_original_bytes_and_hashes_without_republishing_or_changing_modes() {
    let fixture = Fixture::new();
    let bundle = fixture.open().unwrap();
    assert_eq!(bundle.manifest_bytes(), b"actual manifest bytes");
    assert_eq!(
        bundle.manifest_sha256(),
        <[u8; 32]>::from(Sha256::digest(b"actual manifest bytes"))
    );
    for (index, file) in bundle.measurements().iter().enumerate() {
        assert_eq!(file.length, 17);
        assert_eq!(
            file.sha256,
            <[u8; 32]>::from(Sha256::digest([u8::try_from(index + 1).unwrap(); 17]))
        );
        assert_eq!(
            fs::metadata(fixture.bundle_path().join(file.artifact.relative_path()))
                .unwrap()
                .mode()
                & 0o777,
            0o400
        );
    }
    bundle.verify_unchanged().unwrap();
    drop(bundle);
    assert!(fixture.bundle_path().join("memory.bin").exists());
    assert!(
        fixture
            .store
            .open_bundle(
                [20; 32],
                BundleReadLimits {
                    state_bytes: 17,
                    memory_bytes: 17,
                    disk_bytes: 17
                }
            )
            .is_err()
    );
    assert_eq!(fs::read_dir(&fixture.store.path).unwrap().count(), 1);
}

#[test]
fn extra_missing_symlink_and_hardlink_files_are_rejected() {
    for variant in 0..4 {
        let fixture = Fixture::new();
        fixture.writable_directory();
        let memory = fixture.bundle_path().join("memory.bin");
        match variant {
            0 => {
                fs::write(fixture.bundle_path().join("extra"), b"unknown").unwrap();
            }
            1 => {
                fs::remove_file(memory).unwrap();
            }
            2 => {
                fs::remove_file(&memory).unwrap();
                symlink(fixture.temporary.path().join("source-1"), memory).unwrap();
            }
            3 => {
                fs::hard_link(memory, fixture.temporary.path().join("extra-link")).unwrap();
            }
            _ => unreachable!(),
        }
        fixture.seal_directory();
        assert!(fixture.open().is_err());
    }
}

#[test]
fn loose_mode_or_byte_budget_cannot_be_accepted_as_a_sealed_source() {
    let fixture = Fixture::new();
    assert!(
        fixture
            .store
            .open_bundle(
                fixture.key,
                BundleReadLimits {
                    state_bytes: 17,
                    memory_bytes: 16,
                    disk_bytes: 17
                }
            )
            .is_err()
    );
    fs::set_permissions(
        fixture.bundle_path().join("disk-0.img"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    assert!(fixture.open().is_err());
}

#[test]
fn retained_original_file_and_directory_identities_reject_later_replacement() {
    let fixture = Fixture::new();
    let bundle = fixture.open().unwrap();
    fixture.writable_directory();
    fs::rename(
        fixture.bundle_path().join("manifest.json"),
        fixture.bundle_path().join("old-manifest"),
    )
    .unwrap();
    fs::write(
        fixture.bundle_path().join("manifest.json"),
        b"actual manifest bytes",
    )
    .unwrap();
    fixture.seal_directory();
    assert!(bundle.verify_unchanged().is_err());

    let fixture = Fixture::new();
    let bundle = fixture.open().unwrap();
    fs::rename(fixture.bundle_path(), fixture.store.path.join("old-bundle")).unwrap();
    fs::create_dir(fixture.bundle_path()).unwrap();
    fixture.seal_directory();
    assert!(bundle.verify_unchanged().is_err());
}

#[test]
fn original_content_mutation_is_not_hidden_by_a_retained_descriptor() {
    let fixture = Fixture::new();
    let bundle = fixture.open().unwrap();
    let path = fixture.bundle_path().join("memory.bin");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&path, b"different content").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
    assert!(bundle.verify_unchanged().is_err());
}

#[test]
fn private_restore_clones_preserve_sealed_sources_and_are_independent() {
    let fixture = Fixture::new();
    let bundle = fixture.open().unwrap();
    let private = fixture.temporary.path().join("private-jail");
    fs::create_dir(&private).unwrap();
    let directory = File::open(&private).unwrap();
    let uid = rustix::process::geteuid().as_raw();
    let gid = rustix::process::getegid().as_raw();
    for role in [
        SnapshotArtifact::State,
        SnapshotArtifact::Memory,
        SnapshotArtifact::Disk(0),
    ] {
        bundle
            .clone_for_restore(&directory, role, uid, gid)
            .unwrap();
    }
    for (name, source, bytes, mode) in [
        ("restore-state.bin", "state.bin", 1, 0o400),
        ("restore-memory.bin", "memory.bin", 2, 0o400),
        ("rootfs.ext4", "disk-0.img", 3, 0o600),
    ] {
        let metadata = fs::metadata(private.join(name)).unwrap();
        assert_eq!(fs::read(private.join(name)).unwrap(), vec![bytes; 17]);
        assert_eq!(metadata.mode() & 0o777, mode);
        assert_eq!(metadata.uid(), uid);
        assert_eq!(metadata.gid(), gid);
        assert_eq!(metadata.nlink(), 1);
        let original = fs::metadata(fixture.bundle_path().join(source)).unwrap();
        assert_eq!(metadata.dev(), original.dev());
        assert_ne!(metadata.ino(), original.ino());
        assert_eq!(original.nlink(), 1);
    }
    fs::write(private.join("rootfs.ext4"), b"new guest writes").unwrap();
    assert_eq!(
        fs::read(fixture.bundle_path().join("disk-0.img")).unwrap(),
        vec![3; 17]
    );
    bundle.verify_unchanged().unwrap();
    assert!(
        bundle
            .clone_for_restore(&directory, SnapshotArtifact::Disk(0), uid, gid)
            .is_err()
    );
    assert_eq!(
        fs::read(private.join("rootfs.ext4")).unwrap(),
        b"new guest writes"
    );
}

#[test]
fn restore_clone_writes_and_source_unlink_cannot_change_the_other_inode() {
    let fixture = Fixture::new();
    let bundle = fixture.open().unwrap();
    let private = fixture.temporary.path().join("private-jail");
    fs::create_dir(&private).unwrap();
    let directory = File::open(&private).unwrap();
    let uid = rustix::process::geteuid().as_raw();
    let gid = rustix::process::getegid().as_raw();
    bundle
        .clone_for_restore(&directory, SnapshotArtifact::Memory, uid, gid)
        .unwrap();
    let target = private.join("restore-memory.bin");
    let source = fixture.bundle_path().join("memory.bin");

    // Only this test's owner changes the readonly mode to exercise writes to
    // both independent inodes. Production retains the sealed/private modes.
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&target, vec![9; 17]).unwrap();
    assert_eq!(fs::read(&source).unwrap(), vec![2; 17]);
    bundle.verify_unchanged().unwrap();

    fs::set_permissions(&source, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&source, vec![8; 17]).unwrap();
    fs::set_permissions(&source, fs::Permissions::from_mode(0o400)).unwrap();
    assert_eq!(fs::read(&target).unwrap(), vec![9; 17]);
    assert!(bundle.verify_unchanged().is_err());

    fixture.writable_directory();
    fs::remove_file(&source).unwrap();
    assert_eq!(fs::read(&target).unwrap(), vec![9; 17]);
    assert!(bundle.verify_unchanged().is_err());
}

#[test]
fn later_restore_clone_failure_preserves_prior_private_material_and_source() {
    let fixture = Fixture::new();
    let bundle = fixture.open().unwrap();
    let private = fixture.temporary.path().join("private-jail");
    fs::create_dir(&private).unwrap();
    let directory = File::open(&private).unwrap();
    let uid = rustix::process::geteuid().as_raw();
    let gid = rustix::process::getegid().as_raw();
    bundle
        .clone_for_restore(&directory, SnapshotArtifact::State, uid, gid)
        .unwrap();
    let sentinel = fixture.temporary.path().join("sentinel");
    fs::write(&sentinel, b"not a restore destination").unwrap();
    symlink(&sentinel, private.join("restore-memory.bin")).unwrap();
    assert!(
        bundle
            .clone_for_restore(&directory, SnapshotArtifact::Memory, uid, gid)
            .is_err()
    );
    assert_eq!(
        fs::read(private.join("restore-state.bin")).unwrap(),
        vec![1; 17]
    );
    assert_eq!(fs::read(&sentinel).unwrap(), b"not a restore destination");
    assert!(private.join("restore-memory.bin").is_symlink());
    bundle.verify_unchanged().unwrap();
}

#[test]
fn restore_clone_rejects_substituted_source_and_destination_symlink() {
    let fixture = Fixture::new();
    let bundle = fixture.open().unwrap();
    let private = fixture.temporary.path().join("private-jail");
    fs::create_dir(&private).unwrap();
    let directory = File::open(&private).unwrap();
    let sentinel = fixture.temporary.path().join("sentinel");
    fs::write(&sentinel, b"unchanged").unwrap();
    symlink(&sentinel, private.join("restore-memory.bin")).unwrap();
    let uid = rustix::process::geteuid().as_raw();
    let gid = rustix::process::getegid().as_raw();
    assert!(
        bundle
            .clone_for_restore(&directory, SnapshotArtifact::Memory, uid, gid)
            .is_err()
    );
    assert_eq!(fs::read(&sentinel).unwrap(), b"unchanged");
    fixture.writable_directory();
    fs::rename(
        fixture.bundle_path().join("state.bin"),
        fixture.bundle_path().join("old-state"),
    )
    .unwrap();
    fs::write(fixture.bundle_path().join("state.bin"), vec![1; 17]).unwrap();
    fixture.seal_directory();
    assert!(
        bundle
            .clone_for_restore(&directory, SnapshotArtifact::State, uid, gid)
            .is_err()
    );
    assert!(!private.join("restore-state.bin").exists());
}

#[test]
fn exact_bundle_retirement_is_restartable_and_never_deletes_a_replacement() {
    let fixture = Fixture::new();
    let bundle = fixture.open().unwrap();
    let plan = fixture.store.capture_retirement_plan(fixture.key).unwrap();
    let plan: crate::snapshot_store::CaptureStoreRetirement =
        serde_json::from_slice(&serde_json::to_vec(&plan).unwrap()).unwrap();
    assert_eq!(plan.directory_key(), &fixture.key);
    assert_eq!(
        fixture
            .store
            .retirement_manifest_sha256(fixture.key)
            .unwrap(),
        bundle.manifest_sha256()
    );
    drop(bundle);
    // A service crash after unlinking one exact original file resumes using
    // its original persisted plan, without reopening an incomplete Full.
    fixture.writable_directory();
    fs::remove_file(fixture.bundle_path().join("state.bin")).unwrap();
    fixture.store.retire_capture_material(&plan).unwrap();
    assert!(!fixture.bundle_path().exists());
    fixture.store.retire_capture_material(&plan).unwrap();
    fs::create_dir(fixture.bundle_path()).unwrap();
    fixture.seal_directory();
    assert!(fixture.store.retire_capture_material(&plan).is_err());
    assert!(fixture.bundle_path().is_dir());
}

#[test]
fn retirement_refuses_unknown_files_changed_inodes_and_other_store() {
    for variant in 0..3 {
        let fixture = Fixture::new();
        fixture.open().unwrap().verify_unchanged().unwrap();
        let plan = fixture.store.capture_retirement_plan(fixture.key).unwrap();
        fixture.writable_directory();
        match variant {
            0 => fs::write(fixture.bundle_path().join("unknown"), b"keep").unwrap(),
            1 => {
                fs::remove_file(fixture.bundle_path().join("memory.bin")).unwrap();
                fs::write(fixture.bundle_path().join("memory.bin"), vec![2; 17]).unwrap();
                fs::set_permissions(
                    fixture.bundle_path().join("memory.bin"),
                    fs::Permissions::from_mode(0o400),
                )
                .unwrap();
            }
            2 => {
                let other = Fixture::new();
                assert!(other.store.retire_capture_material(&plan).is_err());
            }
            _ => unreachable!(),
        }
        fixture.seal_directory();
        if variant != 2 {
            assert!(fixture.store.retire_capture_material(&plan).is_err());
        }
        assert!(fixture.bundle_path().join("manifest.json").exists());
        assert!(fixture.bundle_path().join("disk-0.img").exists());
    }
}

#[test]
fn retirement_also_reclaims_the_exact_completion_and_interrupted_stage() {
    let fixture = Fixture::new();
    fixture
        .store
        .publish_request_end(fixture.key, b"original API-end")
        .unwrap();
    let mut api_stage = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(
            fixture
                .store
                .path
                .join(key_name("api-return-stage-", &fixture.key)),
        )
        .unwrap();
    api_stage.write_all(b"partial API-end").unwrap();
    api_stage.sync_all().unwrap();
    fixture
        .store
        .publish_completion(fixture.key, b"exact original worker completion")
        .unwrap();
    let stage = fixture
        .store
        .path
        .join(key_name("completion-stage-", &fixture.key));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&stage)
        .unwrap();
    file.write_all(b"partial original completion").unwrap();
    file.sync_all().unwrap();
    fixture.open().unwrap().verify_unchanged().unwrap();
    let plan = fixture.store.capture_retirement_plan(fixture.key).unwrap();
    fixture.store.retire_capture_material(&plan).unwrap();
    assert_eq!(fs::read_dir(&fixture.store.path).unwrap().count(), 0);
    fixture.store.retire_capture_material(&plan).unwrap();
}

#[test]
fn general_retirement_covers_a_published_bundle_without_reading_payloads_again() {
    let fixture = Fixture::new();
    assert_eq!(
        fixture
            .store
            .retirement_manifest_sha256(fixture.key)
            .unwrap(),
        <[u8; 32]>::from(Sha256::digest(b"actual manifest bytes"))
    );
    let plan = fixture.store.capture_retirement_plan(fixture.key).unwrap();
    fixture.store.retire_capture_material(&plan).unwrap();
    assert!(!fixture.bundle_path().exists());
    fixture.store.retire_capture_material(&plan).unwrap();
    assert!(
        fixture
            .store
            .retirement_manifest_sha256(fixture.key)
            .is_err()
    );
}

fn publish_bundle_in_store(
    temp_dir: &std::path::Path,
    store: &SnapshotStore,
    key: [u8; 32],
    fill: u8,
) {
    let mut stage = store.begin(key).unwrap();
    for (index, role) in [
        SnapshotArtifact::State,
        SnapshotArtifact::Memory,
        SnapshotArtifact::Disk(0),
    ]
    .into_iter()
    .enumerate()
    {
        let path = temp_dir.join(format!("lru-src-{fill}-{index}"));
        let mut source = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap();
        source
            .write_all(&[fill.wrapping_add(u8::try_from(index).unwrap()); 17])
            .unwrap();
        stage
            .copy_artifact(&mut source, store.owner, role, 17)
            .unwrap();
    }
    let measured = stage.measurements();
    stage.publish(b"actual manifest bytes", &measured).unwrap();
}

struct StoreCleanupGuard(std::path::PathBuf);
impl Drop for StoreCleanupGuard {
    fn drop(&mut self) {
        if let Ok(entries) = fs::read_dir(&self.0) {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    let _ = fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o700));
                }
            }
        }
    }
}

#[test]
fn multi_bundle_cache_avoids_thrashing_across_interleaved_bundles() {
    let temporary = tempfile::tempdir().unwrap();
    fs::set_permissions(temporary.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let root = temporary.path().join("store");
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let _cleanup = StoreCleanupGuard(root.clone());
    let owner = rustix::process::geteuid().as_raw();
    let store = SnapshotStore::open_for_owner(&root, owner).unwrap();

    let keys = [[10_u8; 32], [20_u8; 32], [30_u8; 32], [40_u8; 32]];
    for (i, &key) in keys.iter().enumerate() {
        publish_bundle_in_store(temporary.path(), &store, key, u8::try_from(i).unwrap());
    }

    // Cold reopen populates each key once, then interleaved opens across >=2 bundles hit cache.
    let reopened = SnapshotStore::open_for_owner(&root, owner).unwrap();
    for &key in &keys {
        let mut reads = 0;
        reopened
            .open_bundle_measuring(key, TEST_LIMITS, Measurements::Cache, |file, role| {
                reads += 1;
                measure(file, role)
            })
            .unwrap();
        assert_eq!(reads, 3);
    }

    for _ in 0..3 {
        for &key in &keys {
            reopened
                .open_bundle_measuring(key, TEST_LIMITS, Measurements::Cache, |_, _| {
                    panic!("multi-bundle cache thrashed on cached bundle")
                })
                .unwrap();
        }
    }
}

#[test]
fn lru64_promotes_mru_and_evicts_least_recently_used_at_capacity_64() {
    let slot = std::sync::Mutex::new(None);
    let keys: Vec<[u8; 32]> = (0..65_u8).map(|i| [i.wrapping_add(1); 32]).collect();
    let sample_files = |key_byte: u8| {
        vec![(
            FileStamp {
                device: 1,
                inode: u64::from(key_byte),
                owner: 0,
                group: 0,
                mode: 0o100_400,
                links: 1,
                length: 17,
                modified: (0, 0),
                changed: (0, 0),
            },
            SnapshotFileMeasurement {
                artifact: SnapshotArtifact::State,
                length: 17,
                sha256: [key_byte; 32],
            },
        )]
    };

    for (i, &key) in keys[..BUNDLE_CACHE_CAPACITY].iter().enumerate() {
        BundleMeasurements::record_success(
            &slot,
            key,
            DigestScheme::LinearSha256,
            sample_files(u8::try_from(i + 1).unwrap()),
            None,
        )
        .unwrap();
    }

    // Access keys[0] via Cache open and re-record success -> promotes keys[0] to MRU.
    let (taken, epoch) = BundleMeasurements::take_for_open(
        &slot,
        keys[0],
        DigestScheme::LinearSha256,
        Measurements::Cache,
    )
    .unwrap();
    let taken = taken.expect("keys[0] must be cached in capacity-64 LRU");
    BundleMeasurements::record_success(
        &slot,
        keys[0],
        DigestScheme::LinearSha256,
        taken.files,
        Some(epoch),
    )
    .unwrap();

    // Insert 65th bundle -> must evict keys[1] (now LRU), preserving keys[0] and keys[2..65].
    BundleMeasurements::record_success(
        &slot,
        keys[64],
        DigestScheme::LinearSha256,
        sample_files(65),
        None,
    )
    .unwrap();

    let (evicted, _) = BundleMeasurements::take_for_open(
        &slot,
        keys[1],
        DigestScheme::LinearSha256,
        Measurements::Cache,
    )
    .unwrap();
    assert!(
        evicted.is_none(),
        "LRU entry keys[1] should have been evicted"
    );

    let (promoted, _) = BundleMeasurements::take_for_open(
        &slot,
        keys[0],
        DigestScheme::LinearSha256,
        Measurements::Cache,
    )
    .unwrap();
    assert!(promoted.is_some(), "MRU-promoted keys[0] must stay cached");

    for &key in &keys[2..65] {
        let (hit, _) = BundleMeasurements::take_for_open(
            &slot,
            key,
            DigestScheme::LinearSha256,
            Measurements::Cache,
        )
        .unwrap();
        assert!(hit.is_some(), "non-LRU entry must remain cached");
    }
}

fn create_sealed_bundle_dir(root: &std::path::Path, key: [u8; 32], fill: u8) {
    let dir = root.join(key_name("capture-", &key));
    fs::create_dir(&dir).unwrap();
    for (name, byte) in [
        ("manifest.json", fill),
        ("state.bin", fill.wrapping_add(1)),
        ("memory.bin", fill.wrapping_add(2)),
        ("disk-0.img", fill.wrapping_add(3)),
    ] {
        let path = dir.join(name);
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        if name == "manifest.json" {
            f.write_all(b"actual manifest bytes").unwrap();
        } else {
            f.write_all(&[byte; 17]).unwrap();
        }
        f.set_permissions(fs::Permissions::from_mode(0o400))
            .unwrap();
    }
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
}

#[test]
fn cached_bundle_separates_linear_sha256_and_merkle4m_digests() {
    let temporary = tempfile::tempdir().unwrap();
    fs::set_permissions(temporary.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let root = temporary.path().join("store");
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let _cleanup = StoreCleanupGuard(root.clone());
    let owner = rustix::process::geteuid().as_raw();

    let key_linear = [51_u8; 32];
    create_sealed_bundle_dir(&root, key_linear, 5);
    let linear_store = SnapshotStore::open_for_owner(&root, owner)
        .unwrap()
        .with_digest_scheme(DigestScheme::LinearSha256);
    let linear_expected = linear_store
        .open_bundle_with_scheme(key_linear, TEST_LIMITS, DigestScheme::LinearSha256)
        .unwrap()
        .measurements();

    // Opening the exact same bundle on the same store under Merkle4M must rehash,
    // not return the cached LinearSha256 measurements.
    let merkle_from_linear_store = linear_store
        .open_bundle_with_scheme(key_linear, TEST_LIMITS, DigestScheme::Merkle4M)
        .unwrap()
        .measurements();
    assert_ne!(
        merkle_from_linear_store, linear_expected,
        "Merkle4M open must not return cached LinearSha256 digests"
    );

    let merkle_fresh = SnapshotStore::open_for_owner(&root, owner)
        .unwrap()
        .with_digest_scheme(DigestScheme::Merkle4M)
        .open_bundle(key_linear, TEST_LIMITS)
        .unwrap()
        .measurements();
    assert_eq!(merkle_from_linear_store, merkle_fresh);

    // Reverse direction: populate cache under Merkle4M, then open under LinearSha256.
    let key_merkle = [52_u8; 32];
    create_sealed_bundle_dir(&root, key_merkle, 7);
    let merkle_store = SnapshotStore::open_for_owner(&root, owner)
        .unwrap()
        .with_digest_scheme(DigestScheme::Merkle4M);
    let merkle_expected = merkle_store
        .open_bundle_with_scheme(key_merkle, TEST_LIMITS, DigestScheme::Merkle4M)
        .unwrap()
        .measurements();
    let linear_from_merkle_store = merkle_store
        .open_bundle_with_scheme(key_merkle, TEST_LIMITS, DigestScheme::LinearSha256)
        .unwrap()
        .measurements();
    assert_ne!(
        linear_from_merkle_store, merkle_expected,
        "LinearSha256 open must not return cached Merkle4M digests"
    );
    let linear_fresh = SnapshotStore::open_for_owner(&root, owner)
        .unwrap()
        .with_digest_scheme(DigestScheme::LinearSha256)
        .open_bundle(key_merkle, TEST_LIMITS)
        .unwrap()
        .measurements();
    assert_eq!(linear_from_merkle_store, linear_fresh);
}

#[test]
fn cache_epoch_barrier_survives_64_entry_fifo_eviction() {
    let slot = std::sync::Mutex::new(None);
    let target_key = [1_u8; 32];
    let files = vec![(
        FileStamp {
            device: 1,
            inode: 1,
            owner: 0,
            group: 0,
            mode: 0o100_400,
            links: 1,
            length: 17,
            modified: (0, 0),
            changed: (0, 0),
        },
        SnapshotFileMeasurement {
            artifact: SnapshotArtifact::State,
            length: 17,
            sha256: [1_u8; 32],
        },
    )];

    // Start an open before the failure, then record a failure for target_key.
    let (_, start_epoch) = BundleMeasurements::take_for_open(
        &slot,
        target_key,
        DigestScheme::LinearSha256,
        Measurements::Cache,
    )
    .unwrap();
    BundleMeasurements::record_failure(&slot, target_key);

    // Evict target_key's entry from failed_epochs via 64 failures on other keys.
    for i in 2_u8..=65_u8 {
        BundleMeasurements::record_failure(&slot, [i; 32]);
    }

    // Stale open started before the failure must still be blocked from installing.
    BundleMeasurements::record_success(
        &slot,
        target_key,
        DigestScheme::LinearSha256,
        files.clone(),
        Some(start_epoch),
    )
    .unwrap();
    let (stale_hit, fresh_epoch) = BundleMeasurements::take_for_open(
        &slot,
        target_key,
        DigestScheme::LinearSha256,
        Measurements::Cache,
    )
    .unwrap();
    assert!(
        stale_hit.is_none(),
        "64-entry FIFO eviction of failed_epochs must not defeat the cache epoch barrier"
    );

    // A fresh open started after all failures is still permitted to install.
    BundleMeasurements::record_success(
        &slot,
        target_key,
        DigestScheme::LinearSha256,
        files,
        Some(fresh_epoch),
    )
    .unwrap();
    let (fresh_hit, _) = BundleMeasurements::take_for_open(
        &slot,
        target_key,
        DigestScheme::LinearSha256,
        Measurements::Cache,
    )
    .unwrap();
    assert!(fresh_hit.is_some());
}

#[test]
fn sealed_file_bundle_dir_and_verify_unchanged_reject_special_mode_bits() {
    let owner = rustix::process::geteuid().as_raw();
    for special in [0o4000_u32, 0o2000, 0o1000] {
        let file_facts = crate::snapshot_policy::SnapshotFileFacts {
            owner,
            mode: 0o100_400 | special,
            regular: true,
            links: 1,
            length: 17,
        };
        assert!(
            !crate::snapshot_policy::accepts_sealed_file(file_facts, owner, 17),
            "accepts_sealed_file must reject special mode bit {special:#o}"
        );
        assert!(
            !crate::snapshot_policy::accepts_sealed_bundle_dir(owner, 0o040_500 | special, owner),
            "accepts_sealed_bundle_dir must reject special mode bit {special:#o}"
        );
    }

    let temporary = tempfile::tempdir().unwrap();
    fs::set_permissions(temporary.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let root = temporary.path().join("store");
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let _cleanup = StoreCleanupGuard(root.clone());
    let key = [61_u8; 32];
    create_sealed_bundle_dir(&root, key, 3);
    let store = SnapshotStore::open_for_owner(&root, owner).unwrap();
    let bundle = store.open_bundle(key, TEST_LIMITS).unwrap();
    let bundle_dir = root.join(key_name("capture-", &key));
    // Adding sticky bit (0o1500) to the sealed bundle directory must fail verify_unchanged.
    fs::set_permissions(&bundle_dir, fs::Permissions::from_mode(0o1500)).unwrap();
    let err = bundle.verify_unchanged();
    fs::set_permissions(&bundle_dir, fs::Permissions::from_mode(0o500)).unwrap();
    assert!(
        err.is_err(),
        "verify_unchanged must reject special mode bits on sealed bundle directory"
    );
}
