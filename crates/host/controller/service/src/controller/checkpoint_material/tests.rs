use super::*;
use crate::controller::{tests_support, transaction};
use crate::{CheckpointMaterialCutoff, CheckpointMaterialRetirement};
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

const NAMESPACE: &str = "0123456789abcdef";
const IMAGE: &[u8] = b"process image";
const LAYER: &[u8] = b"delta file layer";

struct CountedFile {
    file: File,
    bytes: usize,
}

impl CountedFile {
    fn open(path: &Path) -> Self {
        Self {
            file: File::open(path).unwrap(),
            bytes: 0,
        }
    }
}

impl Read for CountedFile {
    fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
        let count = self.file.read(output)?;
        self.bytes += count;
        Ok(count)
    }
}

struct Fixture {
    _directory: tempfile::TempDir,
    database: std::path::PathBuf,
    material: std::path::PathBuf,
}

impl Fixture {
    fn new(max_checkpoints: u32) -> (Self, ControllerJournal) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let database = root.join("controller.db");
        let material = root.join("materials");
        fs::DirBuilder::new().mode(0o700).create(&material).unwrap();
        let mut journal = tests_support::open(&database, NAMESPACE).unwrap();
        journal
            .configure_checkpoint_materials(
                &material,
                HostCheckpointMaterialLimits {
                    max_checkpoints,
                    max_bytes: 1_048_576,
                },
            )
            .unwrap();
        (
            Self {
                _directory: directory,
                database,
                material,
            },
            journal,
        )
    }

    fn reopen(&self) -> ControllerJournal {
        tests_support::open(&self.database, NAMESPACE).unwrap()
    }

    fn stage(&self, journal: &mut ControllerJournal, plan: &HostCheckpointMaterialPlan) {
        // The inputs are real files outside the output root. Their names never
        // grant a material identity.
        let image = self.database.with_extension("source-image");
        let layer = self.database.with_extension("source-layer");
        fs::write(&image, IMAGE).unwrap();
        fs::write(&layer, LAYER).unwrap();
        let mut image_file = CountedFile::open(&image);
        let mut layer_file = CountedFile::open(&layer);
        assert_eq!(
            journal
                .stage_checkpoint_materials(
                    &self.material,
                    plan,
                    &mut [&mut image_file, &mut layer_file]
                )
                .unwrap(),
            HostCheckpointMaterialStatus::Sealed,
        );
        assert_eq!(
            (image_file.bytes, layer_file.bytes),
            (IMAGE.len(), LAYER.len())
        );
        fs::remove_file(image).unwrap();
        fs::remove_file(layer).unwrap();
    }

    fn save(
        &self,
        journal: &mut ControllerJournal,
        plan: &HostCheckpointMaterialPlan,
    ) -> HostCheckpointAdoption {
        assert_eq!(
            journal
                .reserve_checkpoint_materials(&self.material, plan)
                .unwrap(),
            HostCheckpointMaterialReservation::Accepted,
        );
        self.stage(journal, plan);
        journal
            .adopt_checkpoint_materials(&self.material, plan)
            .unwrap()
    }
}

pub(in crate::controller) fn stage_test_inputs(
    journal: &mut ControllerJournal,
    root: &Path,
    plan: &HostCheckpointMaterialPlan,
) {
    let mut image = IMAGE;
    let mut layer = LAYER;
    assert_eq!(
        journal
            .stage_checkpoint_materials(root, plan, &mut [&mut image, &mut layer])
            .unwrap(),
        HostCheckpointMaterialStatus::Sealed,
    );
}

pub(crate) fn plan(id: &str, sequence: u64) -> HostCheckpointMaterialPlan {
    let deployment = sandproof_protocol::DeploymentId::try_from("deployment").unwrap();
    HostCheckpointMaterialPlan {
        operation: OperationKey {
            deployment: deployment.clone(),
            owner: "owner".try_into().unwrap(),
            window: 1_u64.try_into().unwrap(),
            sequence: sequence.try_into().unwrap(),
        },
        accepted_request: format!(r#"{{"checkpoint":"{id}","sequence":{sequence}}}"#).into_bytes(),
        checkpoint: id.try_into().unwrap(),
        source: CheckpointMaterialSource {
            node: NodeIdentity {
                deployment_id: deployment,
                node_id: "node".try_into().unwrap(),
                node_generation: 1_u64.try_into().unwrap(),
            },
            session: "session".try_into().unwrap(),
            target: CheckpointMaterialTarget::Root,
            incarnation: 1_u64.try_into().unwrap(),
            generation: NonZeroU64::new(1).unwrap(),
            capture: 1_u64.try_into().unwrap(),
            writer: "original-writer".try_into().unwrap(),
        },
        template_revision: "template-revision".try_into().unwrap(),
        template: digest(b"template"),
        scope: "workspace".try_into().unwrap(),
        tool: digest(b"tool"),
        whole_root_material: None,
        logical_parent: None,
        physical_parents: vec![],
        files: [
            ("process", CheckpointMaterialKind::ProcessImage, IMAGE),
            ("layer", CheckpointMaterialKind::FileLayer, LAYER),
        ]
        .into_iter()
        .map(|(name, kind, bytes)| CheckpointMaterialFile {
            name: name.try_into().unwrap(),
            kind,
            bytes: NonZeroU64::new(bytes.len() as u64).unwrap(),
            sha256: digest(bytes),
        })
        .collect(),
    }
}

fn assert_readable(
    fixture: &Fixture,
    journal: &ControllerJournal,
    receipt: &HostCheckpointAdoption,
) {
    let (_, mut files) = journal
        .open_checkpoint_materials(&fixture.material, receipt)
        .unwrap();
    for (file, expected) in files.iter_mut().zip([IMAGE, LAYER]) {
        let mut content = Vec::new();
        file.read_to_end(&mut content).unwrap();
        assert_eq!(content, expected);
    }
}

#[test]
fn reopens_original_receipt_and_files_without_source() {
    let (fixture, mut journal) = Fixture::new(2);
    let original = plan("a", 1);
    let receipt = fixture.save(&mut journal, &original);
    drop(journal);
    let mut journal = fixture.reopen();
    assert_eq!(
        journal
            .reserve_checkpoint_materials(&fixture.material, &original)
            .unwrap(),
        HostCheckpointMaterialReservation::Existing(HostCheckpointMaterialStatus::Adopted(
            Box::new(receipt.clone())
        )),
    );
    assert_eq!(
        journal
            .stage_checkpoint_materials(&fixture.material, &original, &mut [])
            .unwrap(),
        HostCheckpointMaterialStatus::Adopted(Box::new(receipt.clone())),
    );
    let replay = journal
        .adopt_checkpoint_materials(&fixture.material, &original)
        .unwrap();
    assert_eq!(replay, receipt);
    assert_eq!(
        serde_json::to_vec(&replay).unwrap(),
        serde_json::to_vec(&receipt).unwrap()
    );
    assert_readable(&fixture, &journal, &receipt);
}

#[test]
fn publication_without_sql_commit_does_not_yield_receipt() {
    let (fixture, mut journal) = Fixture::new(1);
    let original = plan("a", 1);
    journal
        .reserve_checkpoint_materials(&fixture.material, &original)
        .unwrap();
    fixture.stage(&mut journal, &original);
    transaction::fail_next_commit(false);
    assert!(matches!(
        journal.adopt_checkpoint_materials(&fixture.material, &original),
        Err(JournalError::CommitUncertain(_)),
    ));
    drop(journal);
    let mut journal = fixture.reopen();
    assert_eq!(
        journal
            .checkpoint_material_status(&fixture.material, &original)
            .unwrap(),
        Some(HostCheckpointMaterialStatus::Sealed),
    );
    let receipt = journal
        .adopt_checkpoint_materials(&fixture.material, &original)
        .unwrap();
    assert_readable(&fixture, &journal, &receipt);
}

#[test]
fn lost_commit_result_reconciles_same_operation() {
    let (fixture, mut journal) = Fixture::new(1);
    let original = plan("a", 1);
    transaction::fail_next_commit(true);
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &original),
        Err(JournalError::CommitUncertain(_)),
    ));
    assert_eq!(
        journal
            .reserve_checkpoint_materials(&fixture.material, &original)
            .unwrap(),
        HostCheckpointMaterialReservation::Existing(HostCheckpointMaterialStatus::Reserved),
    );
    fixture.stage(&mut journal, &original);
    transaction::fail_next_commit(true);
    assert!(matches!(
        journal.adopt_checkpoint_materials(&fixture.material, &original),
        Err(JournalError::CommitUncertain(_)),
    ));
    let Some(HostCheckpointMaterialStatus::Adopted(receipt)) = journal
        .checkpoint_material_status(&fixture.material, &original)
        .unwrap()
    else {
        panic!("durable result did not reconcile");
    };
    drop(journal);
    assert_readable(&fixture, &fixture.reopen(), &receipt);
}

#[test]
fn same_length_replacement_refuses_adoption() {
    let (fixture, mut journal) = Fixture::new(1);
    let original = plan("a", 1);
    journal
        .reserve_checkpoint_materials(&fixture.material, &original)
        .unwrap();
    fixture.stage(&mut journal, &original);
    let stage = fs::read_dir(&fixture.material)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let entry = stage.join("0");
    let replacement = fixture.database.with_extension("replacement");
    let mut file = File::create(&replacement).unwrap();
    file.write_all(&vec![b'x'; IMAGE.len()]).unwrap();
    file.set_permissions(fs::Permissions::from_mode(0o400))
        .unwrap();
    drop(file);
    fs::rename(replacement, entry).unwrap();
    assert!(matches!(
        journal.adopt_checkpoint_materials(&fixture.material, &original),
        Err(JournalError::InvalidHostEvidence),
    ));
}

#[test]
fn changed_execution_and_receipt_are_refused() {
    let (fixture, mut journal) = Fixture::new(2);
    let original = plan("a", 1);
    let mut receipt = fixture.save(&mut journal, &original);
    let mut request_changed = original.clone();
    request_changed.accepted_request.push(b' ');
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &request_changed),
        Err(JournalError::Conflict),
    ));
    let mut substituted = original;
    substituted.source.incarnation = 2_u64.try_into().unwrap();
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &substituted),
        Err(JournalError::Conflict),
    ));
    receipt.source.incarnation = substituted.source.incarnation;
    assert!(matches!(
        journal.open_checkpoint_materials(&fixture.material, &receipt),
        Err(JournalError::InvalidHostEvidence),
    ));
}

#[test]
fn failed_writer_keeps_reference_and_previous_checkpoint() {
    let (fixture, mut journal) = Fixture::new(2);
    let a = plan("a", 1);
    let receipt = fixture.save(&mut journal, &a);
    let mut b = plan("b", 2);
    b.logical_parent = Some(a.checkpoint.clone());
    b.physical_parents.push(CheckpointMaterialParent {
        checkpoint: a.checkpoint,
        kind: CheckpointMaterialKind::ProcessImage,
        receipt_sha256: receipt.digest().unwrap(),
    });
    journal
        .reserve_checkpoint_materials(&fixture.material, &b)
        .unwrap();
    let mut bad_layer = &b"xxxxxxxxxxxxxxxx"[..];
    let mut good_image = IMAGE;
    assert!(matches!(
        journal.stage_checkpoint_materials(
            &fixture.material,
            &b,
            &mut [&mut good_image, &mut bad_layer]
        ),
        Err(JournalError::InvalidHostEvidence),
    ));
    drop(journal);
    let mut journal = fixture.reopen();
    assert_eq!(
        journal
            .checkpoint_material_status(&fixture.material, &b)
            .unwrap(),
        Some(HostCheckpointMaterialStatus::Reserved),
    );
    let references: u32 = journal
        .journal
        .connection
        .query_row(
            "SELECT count(*) FROM host_checkpoint_material_parent WHERE parent='a' AND child='b'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(references, 1);
    assert_eq!(fs::read_dir(&fixture.material).unwrap().count(), 1);

    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &plan("c", 3)),
        Err(JournalError::MaintenanceCapacity),
    ));
    assert_readable(&fixture, &journal, &receipt);
}

#[test]
fn wrong_parent_receipt_and_unsealed_directory_cannot_publish() {
    let (fixture, mut journal) = Fixture::new(2);
    let a = plan("a", 1);
    fixture.save(&mut journal, &a);
    let mut b = plan("b", 2);
    b.physical_parents.push(CheckpointMaterialParent {
        checkpoint: a.checkpoint,
        kind: CheckpointMaterialKind::FileLayer,
        receipt_sha256: digest(b"unrelated receipt"),
    });
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &b),
        Err(JournalError::InvalidHostEvidence),
    ));
    b.physical_parents.clear();
    journal
        .reserve_checkpoint_materials(&fixture.material, &b)
        .unwrap();
    let hash = digest(&b.encoding().unwrap().0);
    let mut name = String::new();
    for byte in hash.as_bytes() {
        write!(name, "{byte:02x}").unwrap();
    }
    let forged = fixture.material.join(format!("adopted-{name}"));
    fs::DirBuilder::new().mode(0o700).create(&forged).unwrap();
    fs::write(forged.join("0"), IMAGE).unwrap();
    fs::write(forged.join("1"), LAYER).unwrap();
    assert!(matches!(
        journal.adopt_checkpoint_materials(&fixture.material, &b),
        Err(JournalError::Conflict),
    ));
}

const EXIT_POINT: &str = "SANDPROOF_CHECKPOINT_MATERIAL_EXIT_POINT";
const EXIT_ROOT: &str = "SANDPROOF_CHECKPOINT_MATERIAL_EXIT_ROOT";
const EXIT_STATUS: i32 = 41;

pub(super) fn exit_at(point: &str) {
    if std::env::var(EXIT_POINT).is_ok_and(|selected| selected == point) {
        std::process::exit(EXIT_STATUS);
    }
}

#[test]
fn process_exit_preserves_original_stage() {
    if let Some(root) = std::env::var_os(EXIT_ROOT) {
        let root = std::path::PathBuf::from(root);
        let mut journal = tests_support::open(root.join("controller.db"), NAMESPACE).unwrap();
        let material = root.join("materials");
        let original = plan("a", 1);
        let mut image = IMAGE;
        let mut layer = LAYER;
        journal
            .stage_checkpoint_materials(&material, &original, &mut [&mut image, &mut layer])
            .unwrap();
        journal
            .adopt_checkpoint_materials(&material, &original)
            .unwrap();
        panic!("child did not exit at the selected boundary");
    }
    for point in ["data_synced", "directory_published", "adoption_committed"] {
        let (fixture, mut journal) = Fixture::new(1);
        let original = plan("a", 1);
        journal
            .reserve_checkpoint_materials(&fixture.material, &original)
            .unwrap();
        drop(journal);
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "controller::checkpoint_material::tests::process_exit_preserves_original_stage",
                "--test-threads=1",
            ])
            .env(EXIT_ROOT, fixture.database.parent().unwrap())
            .env(EXIT_POINT, point)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(EXIT_STATUS), "{output:?}");
        let mut journal = fixture.reopen();
        let status = journal
            .checkpoint_material_status(&fixture.material, &original)
            .unwrap()
            .unwrap();
        match point {
            "data_synced" => {
                assert_eq!(status, HostCheckpointMaterialStatus::Reserved);
                assert!(matches!(
                    journal.adopt_checkpoint_materials(&fixture.material, &original),
                    Err(JournalError::Conflict),
                ));
                let staged = fs::read_dir(&fixture.material)
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .path();
                assert_eq!(fs::read(staged.join("0")).unwrap(), IMAGE);
                assert_eq!(fs::read(staged.join("1")).unwrap(), LAYER);
            }
            "directory_published" => {
                assert_eq!(status, HostCheckpointMaterialStatus::Sealed);
                let receipt = journal
                    .adopt_checkpoint_materials(&fixture.material, &original)
                    .unwrap();
                assert_readable(&fixture, &journal, &receipt);
            }
            "adoption_committed" => {
                let HostCheckpointMaterialStatus::Adopted(receipt) = status else {
                    panic!("adoption commit missing");
                };
                assert_readable(&fixture, &journal, &receipt);
            }
            _ => unreachable!(),
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a dedicated nearly-full local volume registered for this run"]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn actual_enospc_releases_exact_child_after_reopen() {
    let limited = std::env::var_os("SANDPROOF_CHECKPOINT_ENOSPC_ROOT")
        .expect("set the dedicated volume root from the registered run");
    let owned = tempfile::tempdir().unwrap();
    let material = tempfile::Builder::new()
        .prefix("checkpoint-enospc-")
        .tempdir_in(limited)
        .unwrap();
    let database = owned.path().canonicalize().unwrap().join("controller.db");
    fs::set_permissions(material.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let mut journal = tests_support::open(&database, NAMESPACE).unwrap();
    let fixture = Fixture {
        _directory: owned,
        database,
        material: material.path().canonicalize().unwrap(),
    };
    journal
        .configure_checkpoint_materials(
            &fixture.material,
            HostCheckpointMaterialLimits {
                max_checkpoints: 2,
                max_bytes: 4 * 1024 * 1024,
            },
        )
        .unwrap();
    let a = plan("a", 1);
    let receipt = fixture.save(&mut journal, &a);
    let mut b = plan("b", 2);
    b.physical_parents.push(CheckpointMaterialParent {
        checkpoint: a.checkpoint.clone(),
        kind: CheckpointMaterialKind::FileLayer,
        receipt_sha256: receipt.digest().unwrap(),
    });
    let layer = vec![0x63; 2 * 1024 * 1024];
    b.files[1].bytes = NonZeroU64::new(layer.len() as u64).unwrap();
    b.files[1].sha256 = digest(&layer);
    let intent = save_intent_for_plan(&b, 3 * 1024 * 1024);
    b.accepted_request = serde_json::to_vec(&intent).unwrap();
    let (original_manifest, _) = b.encoding().unwrap();
    assert!(
        journal
            .admit_checkpoint_capture(&fixture.material, &intent, None, None)
            .unwrap()
    );
    journal
        .reserve_checkpoint_materials(&fixture.material, &b)
        .unwrap();
    let mut image = IMAGE;
    let mut layer = layer.as_slice();
    let result =
        journal.stage_checkpoint_materials(&fixture.material, &b, &mut [&mut image, &mut layer]);
    let Err(JournalError::Io(error)) = result else {
        panic!("dedicated volume must return kernel ENOSPC, got {result:?}");
    };
    assert_eq!(error.kind(), std::io::ErrorKind::StorageFull);
    drop(journal);
    let mut journal = fixture.reopen();
    let cleanup = journal
        .checkpoint_capture_cleanup(&fixture.material, &intent)
        .unwrap()
        .unwrap();
    assert_eq!(cleanup.manifest, digest(&original_manifest));
    assert!(cleanup.guest.is_none());
    assert_eq!(
        journal
            .checkpoint_capture_failed_manifest(&fixture.material, &cleanup)
            .unwrap(),
        Some(original_manifest)
    );
    assert_eq!(
        failed_plan_bytes(&journal, &b),
        Some(b.encoding().unwrap().0)
    );
    assert!(matches!(
        journal.checkpoint_material_status(&fixture.material, &b),
        Err(JournalError::OperationFailed)
    ));
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &b),
        Err(JournalError::OperationFailed)
    ));
    let mut changed = b.clone();
    changed.source.writer = "changed-writer".try_into().unwrap();
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &changed),
        Err(JournalError::Conflict)
    ));
    assert_eq!(fs::read_dir(&fixture.material).unwrap().count(), 1);
    assert_readable(&fixture, &journal, &receipt);
    let c = plan("c", 3);
    assert_eq!(
        journal
            .reserve_checkpoint_materials(&fixture.material, &c)
            .unwrap(),
        HostCheckpointMaterialReservation::Accepted,
    );
    assert!(
        journal
            .retire_checkpoint_materials(&fixture.material, &material_retirement(&receipt, 4), 50)
            .unwrap()
            .is_some()
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a dedicated XFS project with an inode hard limit of at most 256"]
fn actual_mkdir_inode_limit_releases_exact_child_after_reopen() {
    let limited = std::env::var_os("SANDPROOF_CHECKPOINT_ENOSPC_ROOT")
        .expect("set the dedicated XFS project root from the registered run");
    let owned = tempfile::tempdir().unwrap();
    let material = tempfile::tempdir_in(&limited).unwrap();
    let fillers = tempfile::tempdir_in(&limited).unwrap();
    let database = owned.path().canonicalize().unwrap().join("controller.db");
    fs::set_permissions(material.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let mut journal = tests_support::open(&database, NAMESPACE).unwrap();
    let fixture = Fixture {
        _directory: owned,
        database,
        material: material.path().canonicalize().unwrap(),
    };
    journal
        .configure_checkpoint_materials(
            &fixture.material,
            HostCheckpointMaterialLimits {
                max_checkpoints: 2,
                max_bytes: 4096,
            },
        )
        .unwrap();
    let a = plan("a", 1);
    let adoption = fixture.save(&mut journal, &a);
    let mut b = plan("b", 2);
    b.physical_parents.push(CheckpointMaterialParent {
        checkpoint: a.checkpoint.clone(),
        kind: CheckpointMaterialKind::FileLayer,
        receipt_sha256: adoption.digest().unwrap(),
    });
    journal
        .reserve_checkpoint_materials(&fixture.material, &b)
        .unwrap();
    for ordinal in 0..=256 {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(fillers.path().join(ordinal.to_string()))
        {
            Ok(_) => assert!(
                ordinal < 256,
                "dedicated project did not enforce inode limit"
            ),
            Err(error) => {
                assert!(matches!(
                    error.kind(),
                    std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
                ));
                break;
            }
        }
    }
    let error = journal
        .stage_checkpoint_material_streams::<&[u8]>(&fixture.material, &b, |_, _| {
            panic!("mkdir ran out of inodes before opening export streams")
        })
        .unwrap_err();
    assert!(matches!(error, JournalError::Io(error) if matches!(
        error.kind(),
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
    )));
    if let Some(evidence) = std::env::var_os("SANDPROOF_CHECKPOINT_INODE_EVIDENCE") {
        // Let the volume owner inspect the kernel's project counters while
        // this attempt still holds every filler inode.
        let evidence = std::path::PathBuf::from(evidence);
        File::create_new(evidence.join("mkdir-refused")).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(25);
        while !evidence.join("quota-read").is_file() {
            assert!(
                std::time::Instant::now() < deadline,
                "volume owner did not complete the live quota readback"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }
    drop(journal);
    let mut journal = fixture.reopen();
    assert_eq!(
        failed_plan_bytes(&journal, &b),
        Some(b.encoding().unwrap().0)
    );
    assert!(matches!(
        journal.checkpoint_material_status(&fixture.material, &b),
        Err(JournalError::OperationFailed),
    ));
    assert_readable(&fixture, &journal, &adoption);
    assert!(
        journal
            .retire_checkpoint_materials(&fixture.material, &material_retirement(&adoption, 3), 50,)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        journal
            .reserve_checkpoint_materials(&fixture.material, &plan("c", 4))
            .unwrap(),
        HostCheckpointMaterialReservation::Accepted,
    );
}

fn material_work(receipt: &HostCheckpointAdoption, sequence: u64) -> CheckpointMaterialWork {
    let mut operation = receipt.operation.clone();
    operation.sequence = sequence.try_into().unwrap();
    CheckpointMaterialWork {
        operation,
        node: receipt.source.node.clone(),
        material: CheckpointMaterialBinding {
            checkpoint: receipt.checkpoint.clone(),
            manifest: receipt.manifest_sha256,
            adoption: receipt.digest().unwrap(),
        },
        destination: None,
    }
}

fn material_retirement(
    receipt: &HostCheckpointAdoption,
    sequence: u64,
) -> CheckpointMaterialRetirement {
    let work = material_work(receipt, sequence);
    CheckpointMaterialRetirement {
        saving_operation: receipt.operation.clone(),
        host: work.node,
        checkpoint: work.material.checkpoint,
        manifest: work.material.manifest,
        adoption: work.material.adoption,
        cutoff: CheckpointMaterialCutoff::Deleted {
            operation: work.operation,
        },
    }
}

fn failed_plan_bytes(
    journal: &ControllerJournal,
    original: &HostCheckpointMaterialPlan,
) -> Option<Vec<u8>> {
    journal
        .journal
        .connection
        .query_row(
            "SELECT plan FROM host_checkpoint_material_failed WHERE operation=?1",
            [original.key().unwrap()],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn failed_material_replay_pins_canonical_plan_after_releasing_parents_and_slot() {
    let (fixture, mut journal) = Fixture::new(2);
    let a = plan("a", 1);
    let adopted = fixture.save(&mut journal, &a);
    let mut b = plan("b", 2);
    b.physical_parents.push(CheckpointMaterialParent {
        checkpoint: a.checkpoint.clone(),
        kind: CheckpointMaterialKind::FileLayer,
        receipt_sha256: adopted.digest().unwrap(),
    });
    journal
        .reserve_checkpoint_materials(&fixture.material, &b)
        .unwrap();
    let accepted: Vec<u8> = journal
        .journal
        .connection
        .query_row(
            "SELECT plan FROM host_checkpoint_material WHERE operation=?1",
            [b.key().unwrap()],
            |row| row.get(0),
        )
        .unwrap();
    journal
        .finish_material_space_failure(&fixture.material, &b, b.manifest_sha256().unwrap())
        .unwrap();
    drop(journal);

    let mut journal = fixture.reopen();
    assert_eq!(failed_plan_bytes(&journal, &b), Some(accepted));
    assert!(matches!(
        journal.checkpoint_material_status(&fixture.material, &b),
        Err(JournalError::OperationFailed)
    ));
    assert_eq!(
        journal
            .reserve_checkpoint_materials(&fixture.material, &plan("c", 3))
            .unwrap(),
        HostCheckpointMaterialReservation::Accepted
    );
    assert_readable(&fixture, &journal, &adopted);
    assert!(
        journal
            .retire_checkpoint_materials(&fixture.material, &material_retirement(&adopted, 4), 50)
            .unwrap()
            .is_some()
    );
    assert!(matches!(
        journal.stage_checkpoint_material_streams::<&[u8]>(&fixture.material, &b, |_, _| panic!(
            "terminal failure must never reopen exports"
        )),
        Err(JournalError::OperationFailed)
    ));
    drop(journal);

    // Alter only the canonical bytes via an external connection, leaving the
    // indexed operation, checkpoint and digest equal to the replay request.
    let mut different = b.clone();
    different.accepted_request.push(b' ');
    let external = Connection::open(&fixture.database).unwrap();
    external
        .execute(
            "UPDATE host_checkpoint_material_failed SET plan=?2 WHERE operation=?1",
            params![b.key().unwrap(), different.encoding().unwrap().0],
        )
        .unwrap();
    drop(external);
    let mut journal = fixture.reopen();
    assert!(matches!(
        journal.checkpoint_material_status(&fixture.material, &b),
        Err(JournalError::Conflict)
    ));
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &b),
        Err(JournalError::Conflict)
    ));
}

#[test]
fn legacy_digest_only_failed_row_fences_without_reissuing_or_certifying_replay() {
    let (fixture, journal) = Fixture::new(1);
    let failed = plan("old", 1);
    let connection = &journal.journal.connection;
    connection
        .execute_batch("DROP TABLE host_checkpoint_material_failed")
        .unwrap();
    connection.execute_batch(failed::LEGACY_SQL).unwrap();
    connection
        .execute(
            "INSERT INTO host_checkpoint_material_failed VALUES(?1,?2,?3)",
            params![
                failed.key().unwrap(),
                failed.checkpoint.as_str(),
                failed.manifest_sha256().unwrap().as_bytes()
            ],
        )
        .unwrap();
    drop(journal);

    let mut journal = fixture.reopen();
    assert!(matches!(
        journal.checkpoint_material_status(&fixture.material, &failed),
        Err(JournalError::UnresolvedAction)
    ));
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &failed),
        Err(JournalError::UnresolvedAction)
    ));
    let mut different = failed.clone();
    different.accepted_request.push(b' ');
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &different),
        Err(JournalError::Conflict)
    ));
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &plan("old", 2)),
        Err(JournalError::Conflict)
    ));
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &plan("different", 1)),
        Err(JournalError::Conflict)
    ));
    let next = plan("next", 2);
    assert_eq!(
        journal
            .reserve_checkpoint_materials(&fixture.material, &next)
            .unwrap(),
        HostCheckpointMaterialReservation::Accepted
    );
    // A new unrelated failure can complete the additive migration even before
    // configure is replayed. The old fence and already retired charge survive.
    journal
        .finish_material_space_failure(&fixture.material, &next, next.manifest_sha256().unwrap())
        .unwrap();
    drop(journal);

    let mut journal = fixture.reopen();
    journal
        .configure_checkpoint_materials(
            &fixture.material,
            HostCheckpointMaterialLimits {
                max_checkpoints: 1,
                max_bytes: 1_048_576,
            },
        )
        .unwrap();
    assert_eq!(failed_plan_bytes(&journal, &failed), None);
    assert_eq!(
        failed_plan_bytes(&journal, &next),
        Some(next.encoding().unwrap().0)
    );
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &failed),
        Err(JournalError::UnresolvedAction)
    ));
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &next),
        Err(JournalError::OperationFailed)
    ));
    assert_eq!(
        journal
            .reserve_checkpoint_materials(&fixture.material, &plan("new", 3))
            .unwrap(),
        HostCheckpointMaterialReservation::Accepted
    );
}

#[test]
fn existing_material_registration_installs_failure_accounting_without_rebinding() {
    let (fixture, mut journal) = Fixture::new(2);
    let original = plan("original", 1);
    let adopted = fixture.save(&mut journal, &original);
    journal
        .journal
        .connection
        .execute_batch(
            "DROP TABLE host_checkpoint_material_failed; DROP TABLE host_checkpoint_capture;",
        )
        .unwrap();
    drop(journal);

    let mut journal = fixture.reopen();
    let checkpoint_tables = |journal: &ControllerJournal| {
        journal
            .journal
            .connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table'
                 AND name IN ('host_checkpoint_material_failed', 'host_checkpoint_capture')",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
    };
    let limits = HostCheckpointMaterialLimits {
        max_checkpoints: 2,
        max_bytes: 1_048_576,
    };
    assert!(
        journal
            .checkpoint_material_status(&fixture.material, &original)
            .is_err()
    );
    assert!(matches!(
        journal.configure_checkpoint_materials(
            &fixture.material,
            HostCheckpointMaterialLimits {
                max_checkpoints: 1,
                ..limits
            },
        ),
        Err(JournalError::Conflict)
    ));
    assert_eq!(checkpoint_tables(&journal), 0);
    journal
        .configure_checkpoint_materials(&fixture.material, limits)
        .unwrap();
    assert_eq!(checkpoint_tables(&journal), 2);
    assert_eq!(
        journal
            .checkpoint_material_status(&fixture.material, &original)
            .unwrap(),
        Some(HostCheckpointMaterialStatus::Adopted(Box::new(adopted)))
    );
}

#[test]
fn retired_material_and_finished_readers_stop_charging_active_slots() {
    let (fixture, mut journal) = Fixture::new(1);
    let mut retired = Vec::new();
    for cycle in 0..20 {
        let base = cycle * 3 + 1;
        let checkpoint = plan(&format!("c{cycle}"), base);
        let adoption = fixture.save(&mut journal, &checkpoint);
        let work = material_work(&adoption, base + 1);
        journal
            .with_checkpoint_reader(&fixture.material, &work, |_| Ok(()))
            .unwrap();
        journal
            .finish_checkpoint_reader(&fixture.material, &work)
            .unwrap();
        let permit = material_retirement(&adoption, base + 2);
        let receipt = journal
            .retire_checkpoint_materials(&fixture.material, &permit, 50)
            .unwrap()
            .unwrap();
        retired.push((permit, receipt));
        drop(journal);
        journal = fixture.reopen();
    }
    assert_eq!(fs::read_dir(&fixture.material).unwrap().count(), 0);
    for (permit, receipt) in retired {
        assert_eq!(
            journal
                .retire_checkpoint_materials(&fixture.material, &permit, 50)
                .unwrap(),
            Some(receipt),
        );
    }
}

#[test]
fn source_space_error_keeps_original_reservation() {
    let (fixture, mut journal) = Fixture::new(1);
    let original = plan("a", 1);
    journal
        .reserve_checkpoint_materials(&fixture.material, &original)
        .unwrap();
    assert!(matches!(
        journal.stage_checkpoint_material_streams::<&[u8]>(&fixture.material, &original, |_, _| {
            Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into())
        }),
        Err(JournalError::Io(_))
    ));
    assert_eq!(fs::read_dir(&fixture.material).unwrap().count(), 0);
    drop(journal);
    assert_eq!(
        fixture
            .reopen()
            .checkpoint_material_status(&fixture.material, &original)
            .unwrap(),
        Some(HostCheckpointMaterialStatus::Reserved),
    );
}

pub(crate) fn save_intent_for_plan(
    source: &HostCheckpointMaterialPlan,
    budget: u64,
) -> sandproof_protocol::checkpoint::host::SaveIntent {
    use sandproof_protocol::checkpoint::{
        Action, Request, TargetExecution, TargetId, TargetPrecondition, host::SaveIntent,
    };
    let operation = &source.operation;
    SaveIntent {
        checkpoint: source.checkpoint.as_str().try_into().unwrap(),
        request: Request {
            protocol_version: sandproof_protocol::checkpoint::PROTOCOL_VERSION,
            window: operation.window,
            sequence: operation.sequence,
            action: Action::Checkpoint {
                expected: TargetPrecondition {
                    execution: TargetExecution {
                        target: TargetId::Original {
                            session: source.source.session.clone(),
                        },
                        session: source.source.session.clone(),
                        incarnation: source.source.incarnation,
                        generation: source.source.generation,
                    },
                    version: 1,
                },
                retention_ms: None,
            },
        },
        operation: operation.clone(),
        node: source.source.node.clone(),
        template_revision: source.template_revision.clone(),
        scope: source.scope.clone(),
        storage_bytes: budget.try_into().unwrap(),
        lifecycle_version: 1,
        checkpoint_expires_at_ms: 50,
        physical_parents: super::super::checkpoint_handoff::physical_parents(source).unwrap(),
    }
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn capture_cleanup_reopens_exact_local_failure_and_original_guest_release() {
    use sandproof_protocol::checkpoint::host::SaveGuestCleanup;
    let (fixture, mut journal) = Fixture::new(1);
    let mut material = plan("failed-save", 1);
    let intent = save_intent_for_plan(&material, 128);
    material.accepted_request = serde_json::to_vec(&intent).unwrap();
    let (encoded, _) = material.encoding().unwrap();
    journal
        .admit_checkpoint_capture(&fixture.material, &intent, None, None)
        .unwrap();
    assert_eq!(
        journal
            .checkpoint_capture_cleanup(&fixture.material, &intent)
            .unwrap(),
        None
    );
    // The real XFS cases exercise the inode-bound producer of this exact row.
    let manifest = digest(&encoded);
    journal
        .journal
        .connection
        .execute(
            "INSERT INTO host_checkpoint_material_failed(operation,checkpoint,digest) VALUES(?1,?2,?3)",
            params![
                serde_json::to_vec(&intent.operation).unwrap(),
                intent.checkpoint.as_str(),
                manifest.as_bytes()
            ],
        )
        .unwrap();
    assert!(matches!(
        journal.checkpoint_capture_cleanup(&fixture.material, &intent),
        Err(JournalError::UnresolvedAction)
    ));
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &material),
        Err(JournalError::UnresolvedAction)
    ));
    let mut changed_plan = material.clone();
    changed_plan.source.writer = "different-writer".try_into().unwrap();
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &changed_plan),
        Err(JournalError::Conflict)
    ));
    journal
        .journal
        .connection
        .execute(
            "UPDATE host_checkpoint_material_failed SET plan=?2 WHERE operation=?1",
            params![material.key().unwrap(), changed_plan.encoding().unwrap().0],
        )
        .unwrap();
    assert!(matches!(
        journal.checkpoint_capture_cleanup(&fixture.material, &intent),
        Err(JournalError::Conflict)
    ));
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &material),
        Err(JournalError::Conflict)
    ));
    journal
        .journal
        .connection
        .execute(
            "UPDATE host_checkpoint_material_failed SET plan=?2 WHERE operation=?1",
            params![material.key().unwrap(), &encoded],
        )
        .unwrap();
    drop(journal);
    let mut journal = fixture.reopen();
    let pending = journal
        .checkpoint_capture_cleanup(&fixture.material, &intent)
        .unwrap()
        .unwrap();
    assert_eq!(pending.manifest, manifest);
    assert!(pending.guest.is_none());
    assert_eq!(
        journal
            .checkpoint_capture_failed_manifest(&fixture.material, &pending)
            .unwrap(),
        Some(encoded)
    );
    let mut changed = intent.clone();
    changed.scope = "changed".try_into().unwrap();
    assert!(matches!(
        journal.checkpoint_capture_cleanup(&fixture.material, &changed),
        Err(JournalError::Conflict)
    ));
    let evidence = SaveGuestCleanup {
        staging_retired: digest(b"original guest release"),
        source_continues: digest(b"original source continues"),
    };
    transaction::fail_next_commit(true);
    assert!(matches!(
        journal.confirm_checkpoint_capture_release(&fixture.material, &pending, evidence.clone()),
        Err(JournalError::CommitUncertain(_))
    ));
    drop(journal);
    let mut journal = fixture.reopen();
    let confirmed = journal
        .checkpoint_capture_cleanup(&fixture.material, &intent)
        .unwrap()
        .unwrap();
    assert_eq!(confirmed.guest.as_ref(), Some(&evidence));
    assert_eq!(
        journal
            .confirm_checkpoint_capture_release(&fixture.material, &pending, evidence.clone())
            .unwrap(),
        confirmed
    );
    assert!(matches!(
        journal.confirm_checkpoint_capture_release(
            &fixture.material,
            &pending,
            SaveGuestCleanup {
                source_continues: digest(b"other guest source"),
                ..evidence
            }
        ),
        Err(JournalError::Conflict)
    ));
}

#[test]
fn closed_public_windows_retire_terminal_history_and_keep_unknown_work() {
    let (fixture, mut journal) = Fixture::new(2);
    let pending = plan("pending", 32);
    journal
        .reserve_checkpoint_materials(&fixture.material, &pending)
        .unwrap();
    for cycle in 0..20 {
        let mut checkpoint = plan(&format!("closed-{cycle}"), 1);
        checkpoint.operation.window = (pending.operation.window.get() + 2 * cycle)
            .try_into()
            .unwrap();
        let adoption = fixture.save(&mut journal, &checkpoint);
        let work = material_work(&adoption, 2);
        journal
            .with_checkpoint_reader(&fixture.material, &work, |_| Ok(()))
            .unwrap();
        journal
            .finish_checkpoint_reader(&fixture.material, &work)
            .unwrap();
        let permit = material_retirement(&adoption, 3);
        let receipt = journal
            .retire_checkpoint_materials(&fixture.material, &permit, 50)
            .unwrap()
            .unwrap();
        assert_eq!(
            journal
                .retire_checkpoint_materials(&fixture.material, &permit, 50)
                .unwrap(),
            Some(receipt)
        );
        let retirement = CheckpointHistoryRetirement {
            node: checkpoint.source.node.clone(),
            owner: checkpoint.operation.owner.clone(),
            closed_through: checkpoint.operation.window,
            operations: vec![
                work.operation.clone(),
                checkpoint.operation.clone(),
                pending.operation.clone(),
            ],
        };
        assert_eq!(
            journal
                .retire_checkpoint_history(&fixture.material, &retirement)
                .unwrap(),
            2
        );
        drop(journal);
        journal = fixture.reopen();
        assert_eq!(
            journal
                .retire_checkpoint_history(&fixture.material, &retirement)
                .unwrap(),
            0
        );
        assert!(matches!(
            journal.reserve_checkpoint_materials(&fixture.material, &checkpoint),
            Err(JournalError::ObsoleteReceipt)
        ));
        assert_eq!(
            journal
                .checkpoint_material_status(&fixture.material, &pending)
                .unwrap(),
            Some(HostCheckpointMaterialStatus::Reserved)
        );
        let (material, readers): (u32, u32) = journal
            .journal
            .connection
            .query_row(
                "SELECT (SELECT count(*) FROM host_checkpoint_material),
                    (SELECT count(*) FROM host_checkpoint_material_reader)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((material, readers), (1, 0));
    }
}

#[test]
fn raw_stream_handoff_keeps_reader_across_failed_delivery() {
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    let (fixture, mut journal) = Fixture::new(2);
    let a = plan("a", 1);
    journal
        .reserve_checkpoint_materials(&fixture.material, &a)
        .unwrap();
    let (mut image_source, mut image_receiver) = UnixStream::pair().unwrap();
    let (mut layer_source, mut layer_receiver) = UnixStream::pair().unwrap();
    image_source.write_all(IMAGE).unwrap();
    layer_source.write_all(LAYER).unwrap();
    image_source.shutdown(Shutdown::Write).unwrap();
    layer_source.shutdown(Shutdown::Write).unwrap();
    journal
        .stage_checkpoint_materials(
            &fixture.material,
            &a,
            &mut [&mut image_receiver, &mut layer_receiver],
        )
        .unwrap();
    let receipt = journal
        .adopt_checkpoint_materials(&fixture.material, &a)
        .unwrap();
    let reader = material_work(&receipt, 2);
    let delete = material_retirement(&receipt, 3);
    let failed = journal.with_checkpoint_reader(&fixture.material, &reader, |_| {
        Err::<(), _>(std::io::Error::from(std::io::ErrorKind::BrokenPipe).into())
    });
    assert!(matches!(failed, Err(JournalError::Io(_))));
    drop(journal);
    let mut journal = fixture.reopen();
    assert_eq!(
        journal
            .retire_checkpoint_materials(&fixture.material, &delete, 50)
            .unwrap(),
        None
    );
    assert!(matches!(
        journal.with_checkpoint_reader(&fixture.material, &material_work(&receipt, 4), |_| Ok(())),
        Err(JournalError::Conflict),
    ));
    let (mut sender, mut receiver) = UnixStream::pair().unwrap();
    journal
        .with_checkpoint_reader(&fixture.material, &reader, |bundle| {
            assert_eq!(bundle.len(), 1);
            assert_eq!(bundle[0].plan(), &a);
            for source in bundle[0].inputs() {
                std::io::copy(source, &mut sender)?;
            }
            sender.shutdown(Shutdown::Write)?;
            Ok(())
        })
        .unwrap();
    let mut bytes = Vec::new();
    receiver.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, [IMAGE, LAYER].concat());
    journal
        .finish_checkpoint_reader(&fixture.material, &reader)
        .unwrap();
    let retired = journal
        .retire_checkpoint_materials(&fixture.material, &delete, 50)
        .unwrap()
        .unwrap();
    assert_eq!(retired.released_bytes, receipt.reserved_bytes);
    assert_eq!(retired.retirement, delete);
    let original_evidence = retired.digest().unwrap();
    assert_eq!(fs::read_dir(&fixture.material).unwrap().count(), 0);
    assert!(matches!(
        journal.with_checkpoint_reader(&fixture.material, &reader, |_| Ok(())),
        Err(JournalError::Conflict),
    ));
    drop(journal);
    let replay = fixture
        .reopen()
        .retire_checkpoint_materials(&fixture.material, &delete, 50)
        .unwrap()
        .unwrap();
    assert_eq!(replay, retired);
    assert_eq!(replay.digest().unwrap(), original_evidence);
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn retired_ancestor_remains_pinned_until_last_physical_successor_retires() {
    let (fixture, mut journal) = Fixture::new(4);
    let a = plan("a", 1);
    let original = fixture.save(&mut journal, &a);
    let mut b = plan("b", 2);
    let parent = CheckpointMaterialParent {
        checkpoint: a.checkpoint.clone(),
        kind: CheckpointMaterialKind::FileLayer,
        receipt_sha256: original.digest().unwrap(),
    };
    b.physical_parents.push(parent.clone());
    journal
        .reserve_checkpoint_materials(&fixture.material, &b)
        .unwrap();
    let mut remove_a = material_retirement(&original, 10);
    remove_a.cutoff = CheckpointMaterialCutoff::Expired { at_ms: 50 };
    assert!(matches!(
        journal.retire_checkpoint_materials(&fixture.material, &remove_a, 49),
        Err(JournalError::InvalidHostEvidence),
    ));
    assert_eq!(
        journal
            .retire_checkpoint_materials(&fixture.material, &remove_a, 50)
            .unwrap(),
        None
    );
    let mut unreserved = plan("d", 4);
    unreserved.physical_parents.push(parent);
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &unreserved),
        Err(JournalError::Conflict),
    ));
    fixture.stage(&mut journal, &b);
    let child = journal
        .adopt_checkpoint_materials(&fixture.material, &b)
        .unwrap();
    let mut c = plan("c", 3);
    c.physical_parents.push(CheckpointMaterialParent {
        checkpoint: b.checkpoint.clone(),
        kind: CheckpointMaterialKind::ProcessImage,
        receipt_sha256: child.digest().unwrap(),
    });
    let grandchild = fixture.save(&mut journal, &c);
    let remove_b = material_retirement(&child, 11);
    assert_eq!(
        journal
            .retire_checkpoint_materials(&fixture.material, &remove_b, 50)
            .unwrap(),
        None
    );
    let reader = material_work(&grandchild, 12);
    let read_chain = |bundle: &mut [CheckpointReadMaterial]| {
        assert_eq!(
            bundle
                .iter()
                .map(CheckpointReadMaterial::plan)
                .collect::<Vec<_>>(),
            [&c, &b, &a]
        );
        for material in bundle {
            for (input, expected) in material.inputs().zip([IMAGE, LAYER]) {
                let mut bytes = Vec::new();
                input.read_to_end(&mut bytes).unwrap();
                assert_eq!(bytes, expected);
            }
        }
        Ok(())
    };
    journal
        .with_checkpoint_reader(&fixture.material, &reader, read_chain)
        .unwrap();
    let remove_c = material_retirement(&grandchild, 13);
    assert_eq!(
        journal
            .retire_checkpoint_materials(&fixture.material, &remove_c, 50)
            .unwrap(),
        None
    );
    drop(journal);
    let mut journal = fixture.reopen();
    for receipt in [&original, &child, &grandchild] {
        assert!(matches!(
            journal.with_checkpoint_reader::<()>(
                &fixture.material,
                &material_work(receipt, 14),
                |_| panic!("cutoff admitted a new reader"),
            ),
            Err(JournalError::Conflict)
        ));
    }
    journal
        .with_checkpoint_reader(&fixture.material, &reader, read_chain)
        .unwrap();
    journal
        .finish_checkpoint_reader(&fixture.material, &reader)
        .unwrap();
    for (permit, adoption) in [
        (&remove_c, &grandchild),
        (&remove_b, &child),
        (&remove_a, &original),
    ] {
        let retired = journal
            .retire_checkpoint_materials(&fixture.material, permit, 50)
            .unwrap()
            .unwrap();
        assert_eq!(retired.released_bytes, adoption.reserved_bytes);
        assert_eq!(
            journal
                .retire_checkpoint_materials(&fixture.material, permit, 50)
                .unwrap(),
            Some(retired)
        );
    }
    assert_eq!(fs::read_dir(&fixture.material).unwrap().count(), 0);
}

#[test]
fn missing_directory_and_unknown_retirement_never_make_release_receipt() {
    let (fixture, mut journal) = Fixture::new(1);
    let a = plan("a", 1);
    let original = fixture.save(&mut journal, &a);
    let delete = material_retirement(&original, 2);
    transaction::fail_next_commit(true);
    assert!(matches!(
        journal.retire_checkpoint_materials(&fixture.material, &delete, 50),
        Err(JournalError::CommitUncertain(_)),
    ));
    let adopted = fs::read_dir(&fixture.material)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::rename(
        adopted,
        fixture.database.with_extension("unexpectedly-moved"),
    )
    .unwrap();
    for _ in 0..2 {
        assert!(matches!(
            journal.retire_checkpoint_materials(&fixture.material, &delete, 50),
            Err(JournalError::Io(_)),
        ));
    }
    let removed: bool = journal
        .journal
        .connection
        .query_row(
            "SELECT removed FROM host_checkpoint_material_retirement WHERE checkpoint='a'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!removed);
}

#[test]
fn interrupted_removal_resumes_under_the_original_sealed_directory() {
    let (fixture, mut journal) = Fixture::new(1);
    let plan = plan("a", 1);
    let adopted = fixture.save(&mut journal, &plan);
    let delete = material_retirement(&adopted, 2);
    transaction::fail_next_commit(true);
    assert!(matches!(
        journal.retire_checkpoint_materials(&fixture.material, &delete, 50),
        Err(JournalError::CommitUncertain(_)),
    ));
    let saved = load_exact(&journal.journal.connection, &plan)
        .unwrap()
        .unwrap();
    let tomb = files::begin_retirement(
        &fixture.material,
        saved.digest,
        saved.seal.as_ref().unwrap(),
    )
    .unwrap();
    fs::remove_file(tomb.join("0")).unwrap();
    File::open(&tomb).unwrap().sync_all().unwrap();
    fs::write(tomb.join("foreign"), b"unowned").unwrap();
    drop(journal);
    let mut journal = fixture.reopen();
    assert!(matches!(
        journal.retire_checkpoint_materials(&fixture.material, &delete, 50),
        Err(JournalError::InvalidHostEvidence),
    ));
    assert_eq!(fs::read(tomb.join("1")).unwrap(), LAYER);
    assert_eq!(fs::read(tomb.join("foreign")).unwrap(), b"unowned");
    fs::remove_file(tomb.join("foreign")).unwrap();
    transaction::fail_next_commit(false);
    assert!(matches!(
        journal.retire_checkpoint_materials(&fixture.material, &delete, 50),
        Err(JournalError::CommitUncertain(_)),
    ));
    assert_eq!(fs::read_dir(&tomb).unwrap().count(), 0);
    drop(journal);
    assert!(
        fixture
            .reopen()
            .retire_checkpoint_materials(&fixture.material, &delete, 50)
            .unwrap()
            .is_some()
    );
    assert_eq!(fs::read_dir(&fixture.material).unwrap().count(), 0);
}

pub(in crate::controller) fn preparation_fixture(
    saved: &HostCheckpointAdoption,
    candidate_plans: Vec<ContentDigest>,
) -> (
    CheckpointPreparation,
    crate::application::HostBranchParent,
    crate::capture::SourceProcessIdentity,
) {
    use crate::capture::SourceProcessIdentity;
    use sandproof_protocol::lifecycle::{CenterIdentity, PROTOCOL_VERSION};

    let mut reader = material_work(saved, 2);
    reader.destination = Some(LifecycleAccessIdentity {
        protocol_version: PROTOCOL_VERSION,
        center: CenterIdentity {
            deployment: reader.node.deployment_id.clone(),
            center: "center".try_into().unwrap(),
        },
        node: reader.node.clone(),
        session: "carrier".try_into().unwrap(),
        operation: saved.operation.clone(),
        accepted_version: 1,
        incarnation: saved.source.incarnation,
    });
    let carrier = serde_json::from_value(serde_json::json!({
        "node": reader.node, "sandbox": 1, "owner": 1, "vm": 1, "generation": 1
    }))
    .unwrap();
    let process = SourceProcessIdentity {
        pid: 11,
        start_time_ticks: 30,
        boot_id: "original-boot".into(),
    };
    let original = CheckpointPreparation {
        domain: CheckpointPreparationDomain::Fork,
        restore_branch: None,
        source_route: None,
        reader,
        original_prepare: digest(b"original prepare"),
        runtime_id: "vm-fixture".try_into().unwrap(),
        runtime_generation: NonZeroU64::new(1).unwrap(),
        candidate_plans,
    };
    (original, carrier, process)
}

fn corruption_call(
    plan: &HostCheckpointMaterialPlan,
    original: &CheckpointPreparation,
) -> crate::application::branching::historical::HistoricalPrepareCall {
    use crate::application::branching::{
        BranchBatchIdentity, BranchControlAction, BranchControlRequest, BranchTarget,
        historical::HistoricalPrepareCall,
    };
    use sandproof_protocol::checkpoint::{TargetExecution, TargetId, host::ForkReadIntent};

    let reader = &original.reader;
    let destination = reader.destination.clone().unwrap();
    let captured = TargetExecution {
        target: TargetId::Original {
            session: plan.source.session.clone(),
        },
        session: plan.source.session.clone(),
        incarnation: plan.source.incarnation,
        generation: plan.source.generation,
    };
    let material = ForkReadIntent {
        destination: destination.clone(),
        reader: reader.operation.clone(),
        checkpoint: reader.material.checkpoint.as_str().try_into().unwrap(),
        captured,
        node: reader.node.clone(),
        template_revision: plan.template_revision.clone(),
        scope: plan.scope.clone(),
        manifest: reader.material.manifest,
        adoption: reader.material.adoption,
    };
    HistoricalPrepareCall {
        branches: BranchControlRequest {
            batch: BranchBatchIdentity {
                parent: destination.session.clone(),
                incarnation: destination.incarnation,
                checkpoint: reader.material.checkpoint.clone(),
                batch: "original-fork-batch".try_into().unwrap(),
            },
            parent: destination,
            operation: reader.operation.clone(),
            targets: vec![BranchTarget {
                sandbox: "branch-original".try_into().unwrap(),
                port: 31_001_u16.try_into().unwrap(),
            }],
            action: BranchControlAction::Start {},
        },
        original_prepare: original.original_prepare,
        selected: Vec::new(),
        material,
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "exercise both concrete SQLite commit outcomes through the same original reader"
)]
fn historical_fork_confirmed_corruption_is_durable_without_retirement() {
    use crate::application::branching::{
        BranchControlAction,
        historical::{HistoricalPrepareReply, HistoricalPrepareResult},
    };

    for committed in [false, true] {
        let (fixture, mut journal) = Fixture::new(2);
        let plan = plan("checkpoint-a", 1);
        let saved = fixture.save(&mut journal, &plan);
        let (original, carrier, process) = preparation_fixture(&saved, vec![digest(b"fork plan")]);
        let binding = PreparationBinding {
            branch: None,
            original: &original,
            carrier: &carrier,
            process: &process,
        };
        let mut call = corruption_call(&plan, &original);
        journal
            .claim_checkpoint_preparation(&fixture.material, &binding, None)
            .unwrap();
        let material = fs::read_dir(&fixture.material)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let displaced = fixture.database.with_extension("displaced");
        fs::rename(material.join("0"), &displaced).unwrap();
        fs::write(material.join("0"), vec![b'x'; IMAGE.len()]).unwrap();
        fs::set_permissions(material.join("0"), fs::Permissions::from_mode(0o400)).unwrap();

        let inspect = |journal: &mut ControllerJournal| {
            journal
                .open_historical_checkpoint_reader(
                    &fixture.material,
                    &original.reader,
                    None,
                    &call.material,
                )
                .unwrap()
                .err()
                .expect("a different inode cannot supply material")
        };
        let witness = inspect(&mut journal);
        transaction::fail_next_commit(committed);
        assert!(matches!(
            journal.record_checkpoint_fork_corruption(&fixture.material, &binding, &call, witness),
            Err(JournalError::CommitUncertain(_)),
        ));
        drop(journal);
        let mut journal = fixture.reopen();
        let prior = journal
            .checkpoint_fork_corruption(&fixture.material, &binding, &call)
            .unwrap();
        assert_eq!(prior.is_some(), committed);
        let receipt = prior.unwrap_or_else(|| {
            let witness = inspect(&mut journal);
            journal
                .record_checkpoint_fork_corruption(&fixture.material, &binding, &call, witness)
                .unwrap()
        });
        call.branches.action = BranchControlAction::Observe {};
        let replay = journal
            .checkpoint_fork_corruption(&fixture.material, &binding, &call)
            .unwrap();
        assert_eq!(replay.as_ref(), Some(&receipt));
        assert_eq!(
            serde_json::to_vec(&receipt.carrier).unwrap(),
            serde_json::to_vec(&carrier).unwrap()
        );
        let corrupt_reply = HistoricalPrepareReply {
            original: call.clone(),
            result: HistoricalPrepareResult::MaterialCorrupt { receipt },
        };
        let encoded = serde_json::to_vec(&corrupt_reply).unwrap();
        assert_eq!(
            serde_json::from_slice::<HistoricalPrepareReply>(&encoded).unwrap(),
            corrupt_reply
        );
        assert!(corrupt_reply.matches(&call));
        let mut changed = call.clone();
        changed.original_prepare = digest(b"another prepare");
        assert!(!corrupt_reply.matches(&changed));
        assert!(
            journal
                .checkpoint_fork_corruption(&fixture.material, &binding, &changed)
                .is_err()
        );
        changed = call.clone();
        changed.material.manifest = digest(b"another checkpoint");
        assert!(
            journal
                .checkpoint_fork_corruption(&fixture.material, &binding, &changed)
                .is_err()
        );
        let recycled = crate::capture::SourceProcessIdentity {
            start_time_ticks: process.start_time_ticks + 1,
            ..process.clone()
        };
        assert!(
            journal
                .checkpoint_fork_corruption(
                    &fixture.material,
                    &PreparationBinding {
                        process: &recycled,
                        ..binding
                    },
                    &call,
                )
                .is_err()
        );
        assert!(
            journal
                .permit_checkpoint_prepare(&binding, 0, &original.candidate_plans[0])
                .is_err()
        );
        assert!(
            journal
                .record_checkpoint_preparation(&binding, vec![Some(digest(b"late"))])
                .is_err()
        );
        assert_eq!(
            ownership::reader(&journal.journal.connection, &original.reader).unwrap(),
            Some((false, None))
        );
        assert!(
            journal
                .retire_checkpoint_materials(&fixture.material, &material_retirement(&saved, 3), 1)
                .unwrap()
                .is_none()
        );
        assert!(material.exists());
    }
}

#[test]
fn historical_fork_unavailable_or_previously_dispatched_keeps_responsibility() {
    let (fixture, mut journal) = Fixture::new(2);
    let plan = plan("checkpoint-a", 1);
    let saved = fixture.save(&mut journal, &plan);
    let (original, carrier, process) = preparation_fixture(&saved, vec![digest(b"fork plan")]);
    let binding = PreparationBinding {
        branch: None,
        original: &original,
        carrier: &carrier,
        process: &process,
    };
    let call = corruption_call(&plan, &original);
    journal
        .claim_checkpoint_preparation(&fixture.material, &binding, None)
        .unwrap();
    let material = fs::read_dir(&fixture.material)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let alternate = fixture.database.with_extension("temporarily-unavailable");
    fs::rename(&material, &alternate).unwrap();
    assert!(
        journal
            .open_historical_checkpoint_reader(
                &fixture.material,
                &original.reader,
                None,
                &call.material,
            )
            .is_err()
    );
    assert!(
        journal
            .checkpoint_fork_corruption(&fixture.material, &binding, &call)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        ownership::reader(&journal.journal.connection, &original.reader).unwrap(),
        Some((false, None))
    );
    fs::rename(&alternate, &material).unwrap();
    assert!(
        journal
            .permit_checkpoint_prepare(&binding, 0, &original.candidate_plans[0])
            .unwrap()
    );
    assert!(!journal.checkpoint_fork_undispatched(&binding).unwrap());
    assert!(
        journal
            .record_checkpoint_fork_corruption(
                &fixture.material,
                &binding,
                &call,
                digest(b"changed after dispatch"),
            )
            .is_err()
    );
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn preparation_reopens_unknown_and_records_only_monotonic_ordered_evidence() {
    use crate::capture::SourceProcessIdentity;

    let (fixture, mut journal) = Fixture::new(2);
    let saved = fixture.save(&mut journal, &plan("checkpoint-a", 1));
    let (original, carrier, process) =
        preparation_fixture(&saved, vec![digest(b"first plan"), digest(b"second plan")]);
    let binding = PreparationBinding {
        branch: None,
        original: &original,
        carrier: &carrier,
        process: &process,
    };
    let read = |journal: &ControllerJournal| {
        journal
            .checkpoint_preparation(&fixture.material, &binding)
            .unwrap()
    };
    assert_eq!(read(&journal), CheckpointPreparationStatus::Absent);
    assert!(
        journal
            .require_checkpoint_preparation_reader(&original.reader, None)
            .is_err()
    );
    transaction::fail_next_commit(true);
    assert!(matches!(
        journal.claim_checkpoint_preparation(&fixture.material, &binding, None),
        Err(JournalError::CommitUncertain(_))
    ));
    drop(journal);
    let mut journal = fixture.reopen();
    journal
        .require_checkpoint_preparation_reader(&original.reader, None)
        .unwrap();
    assert_eq!(
        read(&journal),
        CheckpointPreparationStatus::Unknown(vec![None, None])
    );
    assert!(
        journal
            .claim_checkpoint_preparation(&fixture.material, &binding, None)
            .is_err()
    );

    let reused_pid = SourceProcessIdentity {
        start_time_ticks: process.start_time_ticks + 1,
        ..process.clone()
    };
    let replacement = PreparationBinding {
        process: &reused_pid,
        ..binding
    };
    assert!(matches!(
        journal.checkpoint_preparation(&fixture.material, &replacement),
        Err(JournalError::Conflict)
    ));
    let mut changed = original.clone();
    changed.candidate_plans.reverse();
    let reordered = PreparationBinding {
        original: &changed,
        ..binding
    };
    assert!(matches!(
        journal.checkpoint_preparation(&fixture.material, &reordered),
        Err(JournalError::Conflict)
    ));
    // A durable claim predates delivery. Once the original guest import is
    // read back, the matching ordinal can acquire exactly one send permit.
    assert!(matches!(
        journal.permit_checkpoint_prepare(&binding, 0, &original.candidate_plans[1]),
        Err(JournalError::Conflict),
    ));
    assert!(
        journal
            .permit_checkpoint_prepare(&binding, 0, &original.candidate_plans[0])
            .unwrap()
    );
    transaction::fail_next_commit(true);
    assert!(matches!(
        journal.permit_checkpoint_prepare(&binding, 1, &original.candidate_plans[1]),
        Err(JournalError::CommitUncertain(_)),
    ));
    drop(journal);
    let mut journal = fixture.reopen();
    for (ordinal, plan) in original.candidate_plans.iter().enumerate() {
        assert!(
            !journal
                .permit_checkpoint_prepare(&binding, ordinal, plan)
                .unwrap()
        );
    }

    let first = digest(b"first verified preparation");
    let second = digest(b"second verified preparation");
    let partial = CheckpointPreparationStatus::Unknown(vec![None, Some(second)]);
    assert_eq!(
        journal
            .record_checkpoint_preparation(&binding, vec![None, Some(second)])
            .unwrap(),
        partial
    );
    assert!(matches!(
        journal.record_checkpoint_preparation(&binding, vec![Some(first), Some(first)]),
        Err(JournalError::InvalidHostEvidence)
    ));
    assert_eq!(read(&journal), partial);
    let prepared = CheckpointPreparationStatus::Prepared(vec![first, second]);
    assert_eq!(
        journal
            .record_checkpoint_preparation(&binding, vec![Some(first), None])
            .unwrap(),
        prepared
    );
    drop(journal);
    assert_eq!(read(&fixture.reopen()), prepared);
}

#[test]
fn preparation_claim_failure_rolls_back_the_original_reader() {
    let (fixture, mut journal) = Fixture::new(1);
    let saved = fixture.save(&mut journal, &plan("checkpoint-a", 1));
    let (original, carrier, process) = preparation_fixture(&saved, vec![digest(b"restore plan")]);
    let reader = &original.reader;
    let binding = PreparationBinding {
        branch: None,
        original: &original,
        carrier: &carrier,
        process: &process,
    };
    journal
        .journal
        .connection
        .execute_batch(
            "CREATE TRIGGER fail_preparation BEFORE INSERT ON host_checkpoint_preparation
         BEGIN SELECT RAISE(ABORT,'injected after reader insertion'); END",
        )
        .unwrap();
    assert!(
        journal
            .claim_checkpoint_preparation(&fixture.material, &binding, None)
            .is_err()
    );
    assert_eq!(
        journal
            .checkpoint_preparation(&fixture.material, &binding)
            .unwrap(),
        CheckpointPreparationStatus::Absent
    );
    assert!(
        journal
            .require_checkpoint_preparation_reader(reader, None)
            .is_err()
    );
    journal
        .journal
        .connection
        .execute_batch("DROP TRIGGER fail_preparation")
        .unwrap();
    journal
        .with_checkpoint_reader(&fixture.material, reader, |_| Ok(()))
        .unwrap();
    assert!(matches!(
        journal.claim_checkpoint_preparation(&fixture.material, &binding, None),
        Err(JournalError::Conflict)
    ));
    assert_eq!(
        journal
            .checkpoint_preparation(&fixture.material, &binding)
            .unwrap(),
        CheckpointPreparationStatus::Absent
    );
}

#[test]
fn known_material_library_upgrades_in_place_and_fails_closed_on_missing_installed_table() {
    let (fixture, mut journal) = Fixture::new(2);
    let adoption = fixture.save(&mut journal, &plan("checkpoint-a", 1));
    journal
        .journal
        .connection
        .execute_batch(
            "DROP TABLE host_checkpoint_preparation_dispatch;
         DROP TABLE host_checkpoint_preparation_format;
         DROP TABLE host_checkpoint_preparation;",
        )
        .unwrap();
    drop(journal);

    let mut journal = fixture.reopen();
    let other = fixture.database.with_extension("other");
    fs::DirBuilder::new().mode(0o700).create(&other).unwrap();
    assert!(matches!(
        journal.upgrade_checkpoint_preparations(&other),
        Err(JournalError::InvalidHostEvidence)
    ));
    assert_readable(&fixture, &journal, &adoption);
    let (plan, carrier, process) = preparation_fixture(&adoption, vec![digest(b"restore")]);
    let binding = PreparationBinding {
        branch: None,
        original: &plan,
        carrier: &carrier,
        process: &process,
    };
    assert!(matches!(
        journal.checkpoint_preparation(&fixture.material, &binding),
        Err(JournalError::UnsupportedStore)
    ));

    transaction::fail_next_commit(true);
    assert!(matches!(
        journal.upgrade_checkpoint_preparations(&fixture.material),
        Err(JournalError::CommitUncertain(_))
    ));
    drop(journal);
    let mut journal = fixture.reopen();
    journal
        .upgrade_checkpoint_preparations(&fixture.material)
        .unwrap();
    journal
        .claim_checkpoint_preparation(&fixture.material, &binding, None)
        .unwrap();
    journal
        .upgrade_checkpoint_preparations(&fixture.material)
        .unwrap();
    assert_eq!(
        journal
            .checkpoint_preparation(&fixture.material, &binding)
            .unwrap(),
        CheckpointPreparationStatus::Unknown(vec![None])
    );
    assert_readable(&fixture, &journal, &adoption);
    journal
        .journal
        .connection
        .execute_batch("DROP TABLE host_checkpoint_preparation_dispatch; DROP TABLE host_checkpoint_preparation")
        .unwrap();
    assert!(matches!(
        journal.upgrade_checkpoint_preparations(&fixture.material),
        Err(JournalError::CorruptStore)
    ));
    assert_readable(&fixture, &journal, &adoption);
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn restore_fence_pins_only_confirmed_original_material_and_survives_reopen() {
    use super::RestoreFenceStatus;

    let (fixture, mut journal) = Fixture::new(1);
    let mut historical = plan("checkpoint-a", 1);
    historical.scope = "training-workspace".try_into().unwrap();
    let saved = fixture.save(&mut journal, &historical);
    let descriptor = material_version(
        &historical,
        CheckpointMaterialFormat::WorkspaceV1,
        b"historical restore runtime",
    );
    journal
        .register_checkpoint_material_version(&fixture.material, &descriptor)
        .unwrap();
    let local = [descriptor.writer_runtime];
    let wrong = [digest(b"current but unverified runtime")];
    let readers = Some(local.as_slice());
    let (mut original, carrier, process) =
        preparation_fixture(&saved, vec![digest(b"restore plan")]);
    original.domain = CheckpointPreparationDomain::Restore;
    let binding = PreparationBinding {
        branch: None,
        original: &original,
        carrier: &carrier,
        process: &process,
    };
    let closed = |journal: &ControllerJournal, generation| {
        journal
            .checkpoint_restore_ingress_closed(carrier.sandbox(), generation)
            .unwrap()
    };
    assert_eq!(
        journal
            .checkpoint_restore_material_bounds(
                &fixture.material,
                &original.reader,
                &historical.template_revision
            )
            .unwrap(),
        (
            historical.scope.clone(),
            NonZeroU64::new(saved.reserved_bytes).unwrap()
        ),
    );
    assert!(matches!(
        journal.checkpoint_restore_material_bounds(
            &fixture.material,
            &original.reader,
            &"foreign".try_into().unwrap()
        ),
        Err(JournalError::Conflict)
    ));
    assert!(matches!(
        journal.verify_checkpoint_restore_material(
            &fixture.material,
            &original.reader,
            Some(&wrong)
        ),
        Err(JournalError::UnsupportedInput)
    ));
    assert!(matches!(
        journal.bind_checkpoint_restore_fence(
            &fixture.material,
            &binding,
            Some(digest(b"physical hold")),
            Some(&wrong)
        ),
        Err(JournalError::UnsupportedInput)
    ));
    journal
        .verify_checkpoint_restore_material(&fixture.material, &original.reader, readers)
        .unwrap();
    assert_eq!(
        journal
            .bind_checkpoint_restore_fence(&fixture.material, &binding, None, None)
            .unwrap(),
        RestoreFenceStatus::Absent
    );
    journal
        .require_unstarted_checkpoint_restore(&fixture.material, &binding)
        .unwrap();
    assert!(!closed(&journal, carrier.generation()));
    assert!(matches!(
        journal.claim_checkpoint_preparation(&fixture.material, &binding, readers),
        Err(JournalError::Conflict),
    ));
    assert!(
        journal
            .require_checkpoint_preparation_reader(&original.reader, readers)
            .is_err()
    );

    assert_eq!(
        journal
            .bind_checkpoint_restore_fence(
                &fixture.material,
                &binding,
                Some(digest(b"physical hold")),
                readers,
            )
            .unwrap(),
        RestoreFenceStatus::Closed
    );
    assert!(closed(&journal, carrier.generation()));
    assert!(matches!(
        journal.require_unstarted_checkpoint_restore(&fixture.material, &binding),
        Err(JournalError::Conflict)
    ));
    assert!(!closed(&journal, carrier.generation() + 1));
    drop(journal);

    let mut journal = fixture.reopen();
    assert!(closed(&journal, carrier.generation()));
    assert_eq!(
        journal
            .bind_checkpoint_restore_fence(&fixture.material, &binding, None, None)
            .unwrap(),
        RestoreFenceStatus::Closed
    );
    assert!(
        journal
            .require_checkpoint_preparation_reader(&original.reader, readers)
            .is_ok()
    );
    let mut other = original.clone();
    other.original_prepare = digest(b"other exact request");
    let changed = PreparationBinding {
        original: &other,
        ..binding
    };
    assert!(matches!(
        journal.bind_checkpoint_restore_fence(&fixture.material, &changed, None, None),
        Err(JournalError::Conflict)
    ));
    assert!(journal.reopen_checkpoint_restore_source(&changed).is_err());
    assert!(closed(&journal, carrier.generation()));
    journal
        .claim_checkpoint_preparation(&fixture.material, &binding, readers)
        .unwrap();
    let (_, mut materials) = journal
        .open_checkpoint_reader(&fixture.material, &original.reader, readers)
        .unwrap();
    let mut import = Vec::new();
    assert!(matches!(
        materials[0].write_versioned_import_payload(wrong[0], &mut import),
        Err(JournalError::UnsupportedInput)
    ));
    assert!(import.is_empty());
    materials[0]
        .write_versioned_import_payload(local[0], &mut import)
        .unwrap();
    let size = u32::from_be_bytes(import[..4].try_into().unwrap()) as usize;
    assert_eq!(
        digest(&import[4..4 + size]),
        historical.manifest_sha256().unwrap()
    );
    drop(materials);
    journal.reopen_checkpoint_restore_source(&binding).unwrap();
    assert_eq!(
        journal
            .bind_checkpoint_restore_fence(
                &fixture.material,
                &binding,
                Some(digest(b"physical hold")),
                readers,
            )
            .unwrap(),
        RestoreFenceStatus::SourceOpen
    );
    assert!(!closed(&journal, carrier.generation()));
}

#[test]
fn restore_resume_requires_exact_open_fenced_reader_and_no_preparation() {
    let (fixture, mut journal) = Fixture::new(1);
    let saved = fixture.save(&mut journal, &plan("checkpoint-a", 1));
    let (mut original, carrier, process) =
        preparation_fixture(&saved, vec![digest(b"restore plan")]);
    original.domain = CheckpointPreparationDomain::Restore;
    let binding = PreparationBinding {
        branch: None,
        original: &original,
        carrier: &carrier,
        process: &process,
    };
    let resume = |journal: &ControllerJournal| {
        journal.require_checkpoint_restore_resume(&fixture.material, &binding)
    };
    assert!(matches!(resume(&journal), Err(JournalError::Conflict)));
    journal
        .bind_checkpoint_restore_fence(
            &fixture.material,
            &binding,
            Some(digest(b"physical hold")),
            None,
        )
        .unwrap();
    drop(journal);
    let mut journal = fixture.reopen();
    resume(&journal).unwrap();
    let mut changed = original.clone();
    changed.original_prepare = digest(b"foreign original plan");
    assert!(matches!(
        journal.require_checkpoint_restore_resume(
            &fixture.material,
            &PreparationBinding {
                original: &changed,
                ..binding
            },
        ),
        Err(JournalError::Conflict)
    ));
    journal
        .claim_checkpoint_preparation(&fixture.material, &binding, None)
        .unwrap();
    assert!(matches!(resume(&journal), Err(JournalError::Conflict)));
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn restore_refusal_survives_lost_sqlite_ack_and_only_original_steps_can_dispatch() {
    let (fixture, mut journal) = Fixture::new(1);
    let saved = fixture.save(&mut journal, &plan("checkpoint-a", 1));
    let (mut original, carrier, process) =
        preparation_fixture(&saved, vec![digest(b"restore plan")]);
    original.domain = CheckpointPreparationDomain::Restore;
    let binding = PreparationBinding {
        branch: None,
        original: &original,
        carrier: &carrier,
        process: &process,
    };
    let refusal = digest(b"guest refused original prepare");
    journal
        .bind_checkpoint_restore_fence(
            &fixture.material,
            &binding,
            Some(digest(b"physical hold")),
            None,
        )
        .unwrap();
    journal
        .claim_checkpoint_preparation(&fixture.material, &binding, None)
        .unwrap();
    assert!(
        journal
            .record_checkpoint_restore_refusal(&binding, refusal)
            .is_err()
    );
    assert!(
        journal
            .permit_checkpoint_restore_rollback(&binding, refusal, 1)
            .is_err()
    );
    assert!(
        journal
            .permit_checkpoint_prepare(&binding, 0, &original.candidate_plans[0])
            .unwrap()
    );
    transaction::fail_next_commit(true);
    assert!(matches!(
        journal.record_checkpoint_restore_refusal(&binding, refusal),
        Err(JournalError::CommitUncertain(_))
    ));
    drop(journal);
    let mut journal = fixture.reopen();
    assert_eq!(
        journal
            .checkpoint_preparation(&fixture.material, &binding)
            .unwrap(),
        CheckpointPreparationStatus::RestoreRefused(refusal)
    );
    assert!(
        journal
            .permit_checkpoint_prepare(&binding, 0, &original.candidate_plans[0])
            .is_err()
    );
    assert!(
        journal
            .record_checkpoint_preparation(&binding, vec![Some(digest(b"late prepared"))])
            .is_err()
    );
    assert!(
        journal
            .permit_checkpoint_restore_rollback(&binding, digest(b"other refusal"), 1)
            .is_err()
    );
    assert!(
        journal
            .permit_checkpoint_restore_rollback(&binding, refusal, 2)
            .is_err()
    );
    assert!(
        journal
            .permit_checkpoint_restore_rollback(&binding, refusal, 3)
            .is_err()
    );
    assert!(
        journal
            .permit_checkpoint_restore_rollback(&binding, refusal, 1)
            .unwrap()
    );
    assert!(
        !journal
            .permit_checkpoint_restore_rollback(&binding, refusal, 1)
            .unwrap()
    );
    transaction::fail_next_commit(true);
    assert!(matches!(
        journal.permit_checkpoint_restore_rollback(&binding, refusal, 2),
        Err(JournalError::CommitUncertain(_))
    ));
    drop(journal);
    let mut journal = fixture.reopen();
    assert!(
        !journal
            .permit_checkpoint_restore_rollback(&binding, refusal, 2)
            .unwrap()
    );
    assert!(
        !journal
            .permit_checkpoint_restore_rollback(&binding, refusal, 3)
            .unwrap()
    );
    assert!(
        journal
            .checkpoint_restore_ingress_closed(carrier.sandbox(), carrier.generation())
            .unwrap()
    );
    journal
        .finish_checkpoint_reader(&fixture.material, &original.reader)
        .unwrap();
    let retirement = CheckpointHistoryRetirement {
        node: original.reader.node.clone(),
        owner: original.reader.operation.owner.clone(),
        closed_through: original.reader.operation.window,
        operations: vec![original.reader.operation.clone()],
    };
    assert_eq!(
        journal
            .retire_checkpoint_history(&fixture.material, &retirement)
            .unwrap(),
        0
    );
    journal.reopen_checkpoint_restore_source(&binding).unwrap();
    assert_eq!(
        journal
            .retire_checkpoint_history(&fixture.material, &retirement)
            .unwrap(),
        1
    );
    assert_eq!(
        journal
            .checkpoint_preparation(&fixture.material, &binding)
            .unwrap(),
        CheckpointPreparationStatus::Absent
    );
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn branch_restore_fence_recovers_lost_commit_without_fencing_sibling() {
    use super::{RestoreBranchScope, RestoreFenceStatus};
    use crate::application::branching::{BranchAccessSelector, BranchBatchIdentity};

    let (fixture, mut journal) = Fixture::new(1);
    let saved = fixture.save(&mut journal, &plan("checkpoint-a", 1));
    let (mut original, carrier, process) =
        preparation_fixture(&saved, vec![digest(b"branch restore plan")]);
    original.domain = CheckpointPreparationDomain::Restore;
    let original_branch: sandproof_protocol::SandboxId = "branch-c".try_into().unwrap();
    original.restore_branch = Some(original_branch.clone());
    let parent = original.reader.destination.as_ref().unwrap();
    let mut batch_operation = original.reader.operation.clone();
    batch_operation.sequence = 50.try_into().unwrap();
    let scope = RestoreBranchScope {
        selector: BranchAccessSelector {
            batch: BranchBatchIdentity {
                parent: parent.session.clone(),
                incarnation: parent.incarnation,
                checkpoint: "checkpoint-a".try_into().unwrap(),
                batch: "original-batch".try_into().unwrap(),
            },
            operation: batch_operation,
            branch: original_branch,
        },
        port: 31_001,
    };
    let sibling = RestoreBranchScope {
        selector: BranchAccessSelector {
            branch: "branch-sibling".try_into().unwrap(),
            ..scope.selector.clone()
        },
        port: 31_002,
    };
    let binding = PreparationBinding {
        branch: Some(&scope),
        original: &original,
        carrier: &carrier,
        process: &process,
    };
    transaction::fail_next_commit(true);
    assert!(matches!(
        journal.bind_checkpoint_restore_fence(
            &fixture.material,
            &binding,
            Some(digest(b"host hold")),
            None,
        ),
        Err(JournalError::CommitUncertain(_))
    ));
    drop(journal);

    let mut journal = fixture.reopen();
    let blocked = |journal: &ControllerJournal, scope: &RestoreBranchScope| {
        journal
            .checkpoint_restore_branch_ingress_closed(&scope.selector)
            .unwrap()
    };
    assert!(blocked(&journal, &scope));
    assert!(!blocked(&journal, &sibling));
    assert!(
        !journal
            .checkpoint_restore_ingress_closed(carrier.sandbox(), carrier.generation())
            .unwrap()
    );
    let mut changed = original.clone();
    changed.restore_branch = Some(sibling.selector.branch.clone());
    let foreign = PreparationBinding {
        branch: Some(&sibling),
        original: &changed,
        ..binding
    };
    assert!(matches!(
        journal.bind_checkpoint_restore_fence(&fixture.material, &foreign, None, None),
        Err(JournalError::Conflict)
    ));
    assert!(journal.reopen_checkpoint_restore_source(&foreign).is_err());
    let wrong_port = RestoreBranchScope {
        selector: scope.selector.clone(),
        port: sibling.port,
    };
    let wrong_port = PreparationBinding {
        branch: Some(&wrong_port),
        ..binding
    };
    assert!(matches!(
        journal.bind_checkpoint_restore_fence(&fixture.material, &wrong_port, None, None),
        Err(JournalError::Conflict)
    ));
    assert_eq!(
        journal
            .bind_checkpoint_restore_fence(&fixture.material, &binding, None, None)
            .unwrap(),
        RestoreFenceStatus::Closed
    );
    assert!(matches!(
        journal.checkpoint_restore_sdk(
            &fixture.material,
            &binding,
            Some((
                crate::application::branching::BranchRelayPort::new(scope.port).unwrap(),
                "7".repeat(64)
            )),
        ),
        Err(JournalError::MaintenanceCapacity)
    ));
    transaction::fail_next_commit(true);
    assert!(matches!(
        journal.reopen_checkpoint_restore_source(&binding),
        Err(JournalError::CommitUncertain(_))
    ));
    drop(journal);
    let mut journal = fixture.reopen();
    assert_eq!(
        journal
            .bind_checkpoint_restore_fence(&fixture.material, &binding, None, None)
            .unwrap(),
        RestoreFenceStatus::SourceOpen
    );
    assert!(!blocked(&journal, &scope));
    assert!(!blocked(&journal, &sibling));
}

#[test]
fn restore_sdk_assignment_recovers_exact_old_row_and_never_mints_on_read() {
    use crate::application::branching::BranchRelayPort;

    let (fixture, mut journal) = Fixture::new(1);
    let saved = fixture.save(&mut journal, &plan("checkpoint-a", 1));
    let (original, carrier, process) = preparation_fixture(&saved, vec![digest(b"restore plan")]);
    let binding = PreparationBinding {
        branch: None,
        original: &original,
        carrier: &carrier,
        process: &process,
    };
    let root = &fixture.material;
    let first = BranchRelayPort::new(31_099).unwrap();
    let foreign = BranchRelayPort::new(31_098).unwrap();
    let original_token = "1".repeat(64);
    assert!(
        journal
            .checkpoint_restore_sdk(root, &binding, None)
            .is_err()
    );
    journal
        .bind_checkpoint_restore_fence(root, &binding, Some(digest(b"original hold")), None)
        .unwrap();
    assert!(
        journal
            .checkpoint_restore_sdk(root, &binding, None)
            .unwrap()
            .is_none()
    );
    let original_assignment = journal
        .checkpoint_restore_sdk(root, &binding, Some((first, original_token.clone())))
        .unwrap()
        .unwrap();
    assert_eq!(original_assignment.port(), first);
    assert_eq!(original_assignment.credential(), original_token);
    // Discard the reply to the first claim and re-open the exact database.
    drop(journal);
    let mut journal = fixture.reopen();
    let reused = journal
        .checkpoint_restore_sdk(root, &binding, None)
        .unwrap()
        .unwrap();
    assert_eq!(reused.port(), first);
    assert_eq!(reused.credential(), original_token);
    let same = journal
        .checkpoint_restore_sdk(root, &binding, Some((first, "2".repeat(64))))
        .unwrap()
        .unwrap();
    assert_eq!(same.credential(), original_token);
    assert!(matches!(
        journal.checkpoint_restore_sdk(root, &binding, Some((foreign, "2".repeat(64)))),
        Err(JournalError::Conflict)
    ));
    assert!(matches!(
        journal.reopen_checkpoint_restore_source(&binding),
        Err(JournalError::Conflict)
    ));
    let foreign_process = crate::capture::SourceProcessIdentity {
        start_time_ticks: process.start_time_ticks + 1,
        ..process.clone()
    };
    let changed = PreparationBinding {
        process: &foreign_process,
        ..binding
    };
    assert!(matches!(
        journal.checkpoint_restore_sdk(root, &changed, None),
        Err(JournalError::Conflict)
    ));
}

fn restored_sdk_branch_scope(
    parent: &sandproof_protocol::lifecycle::LifecycleAccessIdentity,
    operation: &sandproof_protocol::lifecycle::OperationKey,
) -> RestoreBranchScope {
    use crate::application::branching::{BranchAccessSelector, BranchBatchIdentity};

    RestoreBranchScope {
        selector: BranchAccessSelector {
            batch: BranchBatchIdentity {
                parent: parent.session.clone(),
                incarnation: parent.incarnation,
                checkpoint: "old-b".try_into().unwrap(),
                batch: "old-batch".try_into().unwrap(),
            },
            operation: operation.clone(),
            branch: "historical-branch".try_into().unwrap(),
        },
        port: 31_001,
    }
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn restored_sdk_readback_binds_listener_and_both_target_roles_after_reopen() {
    use crate::application::branching::BranchRelayPort;
    use sandproof_protocol::checkpoint::{
        TargetExecution, TargetId, restore::RestoreRouteIdentity,
    };

    for use_branch in [false, true] {
        let (fixture, mut journal) = Fixture::new(1);
        let saved = fixture.save(&mut journal, &plan("checkpoint-a", 1));
        let (mut original, carrier, process) =
            preparation_fixture(&saved, vec![digest(b"restore plan")]);
        original.domain = CheckpointPreparationDomain::Restore;
        let parent = original.reader.destination.as_ref().unwrap();
        let branch = use_branch.then(|| restored_sdk_branch_scope(parent, &saved.operation));
        original.restore_branch = branch.as_ref().map(|scope| scope.selector.branch.clone());
        let root = &fixture.material;
        let binding = PreparationBinding {
            branch: branch.as_ref(),
            original: &original,
            carrier: &carrier,
            process: &process,
        };
        let port = BranchRelayPort::new(31_099).unwrap();
        let route = RestoreRouteIdentity {
            operation: original.reader.operation.clone(),
            execution: TargetExecution {
                session: parent.session.clone(),
                incarnation: parent.incarnation,
                generation: 2.try_into().unwrap(),
                target: branch.as_ref().map_or_else(
                    || TargetId::Original {
                        session: parent.session.clone(),
                    },
                    |scope| TargetId::Branch {
                        branch: scope.selector.branch.clone(),
                    },
                ),
            },
            port: port.nonzero(),
            listener: digest(b"original listener"),
        };
        let credential = "c".repeat(64);
        let read_lifecycle = |journal: &ControllerJournal| {
            journal.checkpoint_original_lifecycle_listener(parent, &route, &carrier, &process)
        };
        assert!(matches!(
            read_lifecycle(&journal),
            Err(JournalError::Conflict)
        ));
        journal
            .bind_checkpoint_restore_fence(root, &binding, Some(digest(b"reserved")), None)
            .unwrap();
        journal
            .checkpoint_restore_sdk(root, &binding, Some((port, credential.clone())))
            .unwrap();
        let selector = branch.as_ref().map(|scope| &scope.selector);
        let read = |journal: &ControllerJournal, route: &RestoreRouteIdentity| {
            journal.checkpoint_restored_sdk_route(root, route, &carrier, &process, selector)
        };
        assert!(matches!(
            read(&journal, &route),
            Err(JournalError::Conflict)
        ));
        if use_branch {
            assert!(matches!(
                read_lifecycle(&journal),
                Err(JournalError::Conflict)
            ));
        } else {
            assert!(matches!(
                read_lifecycle(&journal),
                Err(JournalError::UnresolvedAction)
            ));
        }
        transaction::fail_next_commit(true);
        assert!(matches!(
            journal.confirm_checkpoint_sdk_route(root, &binding, &route),
            Err(JournalError::CommitUncertain(_))
        ));
        drop(journal);
        let mut journal = fixture.reopen();
        journal
            .confirm_checkpoint_sdk_route(root, &binding, &route)
            .unwrap();
        let confirmed = read(&journal, &route).unwrap();
        assert_eq!(confirmed.port(), port);
        if use_branch {
            assert!(matches!(
                read_lifecycle(&journal),
                Err(JournalError::Conflict)
            ));
        } else {
            let observed_assignment = read_lifecycle(&journal).unwrap();
            assert_eq!(observed_assignment.port(), port);
            assert_eq!(observed_assignment.credential(), credential);
            let foreign = sandproof_protocol::lifecycle::LifecycleAccessIdentity {
                incarnation: (parent.incarnation.get() + 1).try_into().unwrap(),
                ..parent.clone()
            };
            assert!(matches!(
                journal
                    .checkpoint_original_lifecycle_listener(&foreign, &route, &carrier, &process),
                Err(JournalError::Conflict)
            ));
            let mut stale = route.clone();
            stale.operation.sequence = (route.operation.sequence.get() + 1).try_into().unwrap();
            assert!(matches!(
                journal.checkpoint_original_lifecycle_listener(parent, &stale, &carrier, &process),
                Err(JournalError::UnresolvedAction)
            ));
            stale.operation = route.operation.clone();
            stale.execution.generation = 1.try_into().unwrap();
            assert!(matches!(
                journal.checkpoint_original_lifecycle_listener(parent, &stale, &carrier, &process),
                Err(JournalError::Conflict)
            ));
            stale.execution = route.execution.clone();
            stale.listener = digest(b"foreign listener");
            assert!(matches!(
                journal.checkpoint_original_lifecycle_listener(parent, &stale, &carrier, &process),
                Err(JournalError::Conflict)
            ));
        }
        assert_eq!(
            digest(confirmed.credential().as_bytes()),
            digest(credential.as_bytes())
        );
        let mut replaced_listener = route.clone();
        replaced_listener.listener = digest(b"replaced listener");
        let mut wrong_generation = route.clone();
        wrong_generation.execution.generation = 3.try_into().unwrap();
        for wrong in [&replaced_listener, &wrong_generation] {
            assert!(matches!(read(&journal, wrong), Err(JournalError::Conflict)));
        }
        assert!(matches!(
            journal.confirm_checkpoint_sdk_route(root, &binding, &replaced_listener),
            Err(JournalError::ConflictingReceipt)
        ));
        let changed = crate::capture::SourceProcessIdentity {
            pid: process.pid + 1,
            ..process.clone()
        };
        assert!(matches!(
            journal.checkpoint_restored_sdk_route(root, &route, &carrier, &changed, selector),
            Err(JournalError::Conflict)
        ));
    }
}

pub(crate) fn material_version(
    plan: &HostCheckpointMaterialPlan,
    format: CheckpointMaterialFormat,
    runtime: &[u8],
) -> CheckpointMaterialVersion {
    CheckpointMaterialVersion {
        key: CheckpointMaterialVersionKey {
            template_revision: plan.template_revision.clone(),
            template: plan.template,
            scope: plan.scope.clone(),
            tool: plan.tool,
        },
        format,
        writer_runtime: digest(runtime),
        base: digest(b"shared readonly base"),
        mount_rules: digest(b"mount rules"),
        capture_policy: digest(b"standard physical save"),
        verified_readers: Vec::new(),
    }
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn historical_workspace_selects_only_its_verified_runtime_after_reopen() {
    let (fixture, mut journal) = Fixture::new(4);
    let mut old = plan("old-b", 1);
    old.scope = "training-workspace".try_into().unwrap();
    let before = old.manifest_sha256().unwrap();
    let adopted = fixture.save(&mut journal, &old);
    let legacy_reader = material_work(&adopted, 4);
    journal
        .with_checkpoint_reader(&fixture.material, &legacy_reader, |_| Ok(()))
        .unwrap();
    let mut history = material_version(&old, CheckpointMaterialFormat::WorkspaceV1, b"old runtime");
    let upgraded = digest(b"new runtime");
    let absent = ContentDigest::from_sha256([0; 32]);
    let mut incomplete = history.clone();
    incomplete.base = absent;
    assert!(matches!(
        journal.register_checkpoint_material_version(&fixture.material, &incomplete),
        Err(JournalError::InvalidHostEvidence)
    ));
    let mut unverified = history.clone();
    unverified.verified_readers.push(absent);
    assert!(matches!(
        journal.register_checkpoint_material_version(&fixture.material, &unverified),
        Err(JournalError::InvalidHostEvidence)
    ));
    journal
        .register_checkpoint_material_version(&fixture.material, &history)
        .unwrap();
    let (selected, old_operation) = journal
        .open_checkpoint_reader(
            &fixture.material,
            &legacy_reader,
            Some(&[history.writer_runtime]),
        )
        .unwrap();
    assert!(selected.is_none());
    assert!(old_operation[0].reader_runtime().is_none());
    drop(old_operation);
    journal
        .finish_checkpoint_reader(&fixture.material, &legacy_reader)
        .unwrap();
    let work = material_work(&adopted, 2);
    assert!(matches!(
        journal.with_checkpoint_reader::<()>(&fixture.material, &work, |_| panic!("legacy bypass")),
        Err(JournalError::UnsupportedInput)
    ));
    assert!(matches!(
        journal.with_versioned_checkpoint_reader::<()>(
            &fixture.material,
            &work,
            &[upgraded],
            |_, _| { panic!("unverified runtime") }
        ),
        Err(JournalError::UnsupportedInput)
    ));
    assert!(matches!(
        journal.with_versioned_checkpoint_reader(
            &fixture.material,
            &work,
            &[upgraded, history.writer_runtime],
            |selected, _| {
                assert_eq!(selected.reader_runtime, history.writer_runtime);
                Err::<(), _>(std::io::Error::from(std::io::ErrorKind::BrokenPipe).into())
            },
        ),
        Err(JournalError::Io(_))
    ));
    history.verified_readers.push(upgraded);
    journal
        .register_checkpoint_material_version(&fixture.material, &history)
        .unwrap();
    drop(journal);
    let mut journal = fixture.reopen();
    assert!(matches!(
        journal.with_versioned_checkpoint_reader::<()>(
            &fixture.material,
            &work,
            &[upgraded],
            |_, _| { panic!("cannot rebind an existing operation") }
        ),
        Err(JournalError::UnsupportedInput)
    ));
    journal
        .with_versioned_checkpoint_reader(
            &fixture.material,
            &work,
            &[upgraded, history.writer_runtime],
            |selected, material| {
                assert_eq!(selected.reader_runtime, history.writer_runtime);
                assert_eq!(
                    selected.version.format,
                    CheckpointMaterialFormat::WorkspaceV1
                );
                assert_eq!(material[0].plan().manifest_sha256().unwrap(), before);
                for (file, expected) in material[0].inputs().zip([IMAGE, LAYER]) {
                    let mut data = Vec::new();
                    file.read_to_end(&mut data).unwrap();
                    assert_eq!(data, expected);
                }
                Ok(())
            },
        )
        .unwrap();
    journal
        .finish_checkpoint_reader(&fixture.material, &work)
        .unwrap();
    let new_work = material_work(&adopted, 3);
    journal
        .with_versioned_checkpoint_reader(
            &fixture.material,
            &new_work,
            &[upgraded, history.writer_runtime],
            |selected, _| {
                assert_eq!(selected.reader_runtime, upgraded);
                Ok(())
            },
        )
        .unwrap();
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn whole_root_rejects_unregistered_identity_order_and_wrong_parent_version() {
    let (fixture, mut journal) = Fixture::new(4);
    let old = plan("old-b", 1);
    let adopted = fixture.save(&mut journal, &old);
    let mut whole = plan("whole-b", 2);
    whole.template_revision = "wholecheckpoint-stable-memcg-a-save-cleanup-r3"
        .try_into()
        .unwrap();
    whole.scope = version::WHOLE_ROOT.try_into().unwrap();
    whole.files[0].name = "process".try_into().unwrap();
    whole.files[1].name = "layer-00".try_into().unwrap();
    let intent = save_intent_for_plan(&whole, 128);
    whole.accepted_request = serde_json::to_vec(&intent).unwrap();
    for unpublished in ["whole-root", "whole-root-v1"] {
        let mut alias = whole.clone();
        alias.scope = unpublished.try_into().unwrap();
        let alias_version = material_version(
            &alias,
            CheckpointMaterialFormat::WholeRootV1,
            b"whole runtime",
        );
        assert!(matches!(
            journal.register_checkpoint_material_version(&fixture.material, &alias_version),
            Err(JournalError::InvalidHostEvidence)
        ));
        assert!(matches!(
            journal.reserve_checkpoint_materials(&fixture.material, &alias),
            Err(JournalError::UnsupportedInput)
        ));
    }
    let version = material_version(
        &whole,
        CheckpointMaterialFormat::WholeRootV1,
        b"r3 whole-root runtime",
    );
    let mut v7 = whole.clone();
    v7.template_revision = "wholecheckpoint-stable-memcg-b-only-v7".try_into().unwrap();
    v7.template = digest(b"v7 descriptor");
    v7.tool = digest(b"v7 tools");
    let v7_version = material_version(
        &v7,
        CheckpointMaterialFormat::WholeRootV1,
        b"v7 whole-root runtime",
    );
    journal
        .register_checkpoint_material_version(&fixture.material, &v7_version)
        .unwrap();
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &whole),
        Err(JournalError::UnsupportedInput)
    ));
    journal
        .register_checkpoint_material_version(&fixture.material, &version)
        .unwrap();
    let mut replacement = version.clone();
    replacement.base = digest(b"same name different base");
    assert!(matches!(
        journal.register_checkpoint_material_version(&fixture.material, &replacement),
        Err(JournalError::Conflict)
    ));
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &whole),
        Err(JournalError::UnsupportedInput),
    ));
    assert!(matches!(
        journal.bind_captured_whole_root_version(
            &fixture.material,
            &mut whole,
            digest(b"foreign Create descriptor")
        ),
        Err(JournalError::InvalidHostEvidence),
    ));
    let template = whole.template;
    journal
        .bind_captured_whole_root_version(&fixture.material, &mut whole, template)
        .unwrap();
    let original_material = whole.whole_root_material.unwrap();
    let mut forged = whole.clone();
    forged.whole_root_material.as_mut().unwrap().base = digest(b"another base");
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &forged),
        Err(JournalError::UnsupportedInput),
    ));
    whole.files.swap(0, 1);
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &whole),
        Err(JournalError::InvalidHostEvidence)
    ));
    whole.files.swap(0, 1);
    whole.physical_parents.push(CheckpointMaterialParent {
        checkpoint: old.checkpoint,
        kind: CheckpointMaterialKind::FileLayer,
        receipt_sha256: adopted.digest().unwrap(),
    });
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &whole),
        Err(JournalError::InvalidHostEvidence)
    ));
    whole.physical_parents.clear();
    let whole_receipt = fixture.save(&mut journal, &whole);
    let original_adoption = whole_receipt.for_save(&intent, &whole).unwrap();
    assert_eq!(
        original_adoption.whole_root_material,
        Some(original_material)
    );
    assert!(
        sandproof_protocol::checkpoint::host::SaveOutcome::Adopted(original_adoption.clone())
            .matches(&intent)
    );
    assert!(whole_receipt.for_save(&intent, &forged).is_err());
    drop(journal);
    let mut journal = fixture.reopen();
    assert_eq!(
        journal
            .observe_verified_checkpoint_save(&fixture.material, &intent, &whole)
            .unwrap(),
        Some(original_adoption),
    );
    let work = material_work(&whole_receipt, 3);
    assert!(matches!(
        journal.with_versioned_checkpoint_reader(
            &fixture.material,
            &work,
            &[v7_version.writer_runtime],
            |_, _| Ok(()),
        ),
        Err(JournalError::UnsupportedInput)
    ));
    journal
        .with_versioned_checkpoint_reader(
            &fixture.material,
            &work,
            &[v7_version.writer_runtime, version.writer_runtime],
            |selected, material| {
                assert_eq!(selected.version, version);
                assert_eq!(selected.reader_runtime, version.writer_runtime);
                assert_eq!(material[0].plan(), &whole);
                assert!(matches!(
                    material[0].write_import_payload(Vec::new()),
                    Err(JournalError::UnsupportedInput)
                ));
                let mut transfer = Vec::new();
                material[0]
                    .write_versioned_import_payload(selected.reader_runtime, &mut transfer)?;
                let size = u32::from_be_bytes(transfer[..4].try_into().unwrap()) as usize;
                assert_eq!(
                    digest(&transfer[4..4 + size]),
                    whole_receipt.manifest_sha256
                );
                Ok(())
            },
        )
        .unwrap();
}

#[test]
fn whole_root_v7_and_fork4_keep_their_original_save_and_reader() {
    let (fixture, mut journal) = Fixture::new(4);
    let mut original = plan("original-v7-b", 1);
    original.template_revision = "wholecheckpoint-stable-memcg-b-only-v7".try_into().unwrap();
    original.scope = version::WHOLE_ROOT.try_into().unwrap();
    original.files[1].name = "layer-00".try_into().unwrap();
    original.accepted_request = serde_json::to_vec(&save_intent_for_plan(&original, 64)).unwrap();
    let original_version = material_version(
        &original,
        CheckpointMaterialFormat::WholeRootV1,
        b"original v7 writer and reader runtime",
    );
    journal
        .register_checkpoint_material_version(&fixture.material, &original_version)
        .unwrap();
    let template = original.template;
    journal
        .bind_captured_whole_root_version(&fixture.material, &mut original, template)
        .unwrap();
    let original_adoption = fixture.save(&mut journal, &original);

    let mut fork4 = plan("fork4-v7-b", 2);
    fork4.template_revision = "wholecheckpoint-stable-memcg-b-only-v7-fork4-v1"
        .try_into()
        .unwrap();
    fork4.template = digest(b"distinct fork4 registered template");
    fork4.tool = digest(b"distinct fork4 installed tools and reserve profile");
    fork4.scope = original.scope.clone();
    fork4.files[1].name = original.files[1].name.clone();
    fork4.accepted_request = serde_json::to_vec(&save_intent_for_plan(&fork4, 64)).unwrap();
    let fork4_version = material_version(
        &fork4,
        CheckpointMaterialFormat::WholeRootV1,
        b"fork4 writer and reader runtime",
    );
    journal
        .register_checkpoint_material_version(&fixture.material, &fork4_version)
        .unwrap();
    let template = fork4.template;
    journal
        .bind_captured_whole_root_version(&fixture.material, &mut fork4, template)
        .unwrap();
    let fork4_adoption = fixture.save(&mut journal, &fork4);
    drop(journal);

    let mut journal = fixture.reopen();
    for (sequence, adoption, source, selected, unrelated) in [
        (
            3,
            &original_adoption,
            &original,
            &original_version,
            &fork4_version,
        ),
        (
            4,
            &fork4_adoption,
            &fork4,
            &fork4_version,
            &original_version,
        ),
    ] {
        let work = material_work(adoption, sequence);
        assert!(matches!(
            journal.with_versioned_checkpoint_reader(
                &fixture.material,
                &work,
                &[unrelated.writer_runtime],
                |_, _| Ok(()),
            ),
            Err(JournalError::UnsupportedInput)
        ));
        journal
            .with_versioned_checkpoint_reader(
                &fixture.material,
                &work,
                &[unrelated.writer_runtime, selected.writer_runtime],
                |reader, material| {
                    assert_eq!(reader.version, *selected);
                    assert_eq!(reader.reader_runtime, selected.writer_runtime);
                    assert_eq!(material[0].plan(), source);
                    Ok(())
                },
            )
            .unwrap();
    }
}

#[test]
fn adopted_capture_allows_retirement_after_original_material_removal() {
    let (fixture, mut journal) = Fixture::new(4);
    let install = |journal: &mut ControllerJournal, name: &str, sequence, revision: &str| {
        let mut plan = plan(name, sequence);
        plan.template_revision = revision.try_into().unwrap();
        plan.template = digest(revision.as_bytes());
        plan.scope = version::WHOLE_ROOT.try_into().unwrap();
        plan.files[1].name = "layer-00".try_into().unwrap();
        let intent = save_intent_for_plan(&plan, 64);
        plan.accepted_request = serde_json::to_vec(&intent).unwrap();
        let version = material_version(
            &plan,
            CheckpointMaterialFormat::WholeRootV1,
            name.as_bytes(),
        );
        journal
            .register_checkpoint_material_version(&fixture.material, &version)
            .unwrap();
        let template = plan.template;
        journal
            .bind_captured_whole_root_version(&fixture.material, &mut plan, template)
            .unwrap();
        assert!(
            journal
                .admit_checkpoint_capture(&fixture.material, &intent, Some(&version.key), None)
                .unwrap()
        );
        (plan, version)
    };
    let (old, old_version) = install(&mut journal, "old-b", 2, "old-v6-carrier");
    let blocked = |journal: &mut ControllerJournal| {
        assert!(matches!(
            journal.retire_checkpoint_material_version(&fixture.material, &old_version.key),
            Err(JournalError::Conflict)
        ));
    };
    blocked(&mut journal);
    journal
        .reserve_checkpoint_materials(&fixture.material, &old)
        .unwrap();
    blocked(&mut journal);
    fixture.stage(&mut journal, &old);
    blocked(&mut journal);
    let old_adoption = journal
        .adopt_checkpoint_materials(&fixture.material, &old)
        .unwrap();
    blocked(&mut journal);
    let (new, new_version) = install(&mut journal, "new-b", 6, "new-v7-carrier");
    let new_adoption = fixture.save(&mut journal, &new);
    let retirement = material_retirement(&old_adoption, 9);
    assert!(
        journal
            .retire_checkpoint_materials(&fixture.material, &retirement, 50)
            .unwrap()
            .is_some()
    );
    drop(journal);

    let mut journal = fixture.reopen();
    journal
        .retire_checkpoint_material_version(&fixture.material, &old_version.key)
        .unwrap();
    journal
        .claim_checkpoint_material_dependency_retirement(
            &fixture.material,
            &old_version.key.template,
        )
        .unwrap();
    journal
        .with_versioned_checkpoint_reader(
            &fixture.material,
            &material_work(&new_adoption, 10),
            &[new_version.writer_runtime],
            |reader, material| {
                assert_eq!(reader.version, new_version);
                assert_eq!(material[0].plan(), &new);
                Ok(())
            },
        )
        .unwrap();
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn dependency_cutoff_waits_for_writers_readers_and_shared_versions() {
    let (fixture, mut journal) = Fixture::new(4);
    let a = plan("a", 1);
    let first = material_version(&a, CheckpointMaterialFormat::WorkspaceV1, b"old runtime");
    let mut sibling = plan("sibling", 2);
    sibling.template_revision = "new-template".try_into().unwrap();
    let second = material_version(
        &sibling,
        CheckpointMaterialFormat::WorkspaceV1,
        b"new runtime",
    );
    for installed in [&first, &second] {
        journal
            .register_checkpoint_material_version(&fixture.material, installed)
            .unwrap();
    }
    let mut active_capture = plan("still-capturing", 9);
    active_capture.template_revision = "pending-template".try_into().unwrap();
    let mut capture_version = material_version(
        &active_capture,
        CheckpointMaterialFormat::WorkspaceV1,
        b"capturing runtime",
    );
    capture_version.base = digest(b"independent capture base");
    let capture = save_intent_for_plan(&active_capture, 128);
    assert!(matches!(
        journal.admit_checkpoint_capture(
            &fixture.material,
            &capture,
            Some(&capture_version.key),
            None
        ),
        Err(JournalError::UnsupportedInput)
    ));
    journal
        .register_checkpoint_material_version(&fixture.material, &capture_version)
        .unwrap();
    assert!(
        journal
            .admit_checkpoint_capture(
                &fixture.material,
                &capture,
                Some(&capture_version.key),
                None
            )
            .unwrap()
    );
    assert!(matches!(
        journal.retire_checkpoint_material_version(&fixture.material, &capture_version.key),
        Err(JournalError::Conflict)
    ));
    let adopted = fixture.save(&mut journal, &a);
    let mut b = plan("b", 3);
    b.physical_parents.push(CheckpointMaterialParent {
        checkpoint: a.checkpoint.clone(),
        kind: CheckpointMaterialKind::ProcessImage,
        receipt_sha256: adopted.digest().unwrap(),
    });
    journal
        .reserve_checkpoint_materials(&fixture.material, &b)
        .unwrap();
    let retirement = material_retirement(&adopted, 4);
    assert!(
        journal
            .retire_checkpoint_materials(&fixture.material, &retirement, 50)
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        journal.retire_checkpoint_material_version(&fixture.material, &first.key),
        Err(JournalError::Conflict)
    ));
    fixture.stage(&mut journal, &b);
    let child = journal
        .adopt_checkpoint_materials(&fixture.material, &b)
        .unwrap();
    let work = material_work(&child, 5);
    journal
        .with_versioned_checkpoint_reader(
            &fixture.material,
            &work,
            &[first.writer_runtime],
            |_, materials| {
                assert_eq!(materials.len(), 2);
                Ok(())
            },
        )
        .unwrap();
    let remove_child = material_retirement(&child, 6);
    assert!(
        journal
            .retire_checkpoint_materials(&fixture.material, &remove_child, 50)
            .unwrap()
            .is_none()
    );
    drop(journal);
    let mut journal = fixture.reopen();
    assert!(matches!(
        journal.claim_checkpoint_material_dependency_retirement(&fixture.material, &first.base),
        Err(JournalError::Conflict)
    ));
    journal
        .finish_checkpoint_reader(&fixture.material, &work)
        .unwrap();
    assert!(
        journal
            .retire_checkpoint_materials(&fixture.material, &remove_child, 50)
            .unwrap()
            .is_some()
    );
    assert!(
        journal
            .retire_checkpoint_materials(&fixture.material, &retirement, 50)
            .unwrap()
            .is_some()
    );
    journal
        .retire_checkpoint_material_version(&fixture.material, &first.key)
        .unwrap();
    assert!(matches!(
        journal.claim_checkpoint_material_dependency_retirement(&fixture.material, &first.base),
        Err(JournalError::Conflict)
    ));
    journal
        .retire_checkpoint_material_version(&fixture.material, &second.key)
        .unwrap();
    journal
        .claim_checkpoint_material_dependency_retirement(&fixture.material, &first.base)
        .unwrap();
    drop(journal);
    let mut journal = fixture.reopen();
    journal
        .claim_checkpoint_material_dependency_retirement(&fixture.material, &first.base)
        .unwrap();
    let mut new = second;
    new.key.template_revision = "later-template".try_into().unwrap();
    assert!(matches!(
        journal.register_checkpoint_material_version(&fixture.material, &new),
        Err(JournalError::Conflict)
    ));
}

#[test]
fn save_exit_requires_original_backing_and_reopens_after_unknown_commit() {
    for durable in [false, true] {
        save_exit_release_commit(durable);
    }
}

#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn save_exit_release_commit(durable: bool) {
    use crate::controller::bounded_tests;
    use crate::{HostSaveBacking, NeverCrash, capture::SourceProcessIdentity};
    use sandbox_controller_core::{SandboxId, maintenance::slots::HostSlotPhase};
    use sandproof_protocol::checkpoint::host::{SaveDispatch, SaveGuestCleanup};
    use sandproof_protocol::lifecycle::{CenterIdentity, PROTOCOL_VERSION};

    let (fixture, mut journal) = Fixture::new(2);
    bounded_tests::create(&mut journal, 1);
    let slot = journal.host_slot_context(SandboxId(1)).unwrap().unwrap();
    let mut material = plan("original-exit", 2);
    material.scope = version::WHOLE_ROOT.try_into().unwrap();
    material.files[0].name = "process".try_into().unwrap();
    material.files[1].name = "layer-00".try_into().unwrap();
    let intent = save_intent_for_plan(&material, 128);
    let mut parent_key = intent.operation.clone();
    parent_key.sequence = 1.try_into().unwrap();
    let dispatch = SaveDispatch {
        source_route: None,
        parent: LifecycleAccessIdentity {
            protocol_version: PROTOCOL_VERSION,
            center: CenterIdentity {
                deployment: intent.node.deployment_id.clone(),
                center: "center".try_into().unwrap(),
            },
            node: intent.node.clone(),
            session: material.source.session.clone(),
            operation: parent_key,
            accepted_version: intent.lifecycle_version,
            incarnation: material.source.incarnation,
        },
        intent,
    };
    let backing = HostSaveBacking {
        slot,
        source: SourceProcessIdentity {
            pid: 1234,
            start_time_ticks: 5678,
            boot_id: "boot".into(),
        },
        backing: digest(b"original private disk"),
    };
    let version = material_version(&material, CheckpointMaterialFormat::WholeRootV1, b"runtime");
    journal
        .register_checkpoint_material_version(&fixture.material, &version)
        .unwrap();
    material.accepted_request = serde_json::to_vec(&dispatch.intent).unwrap();
    let template = material.template;
    journal
        .bind_captured_whole_root_version(&fixture.material, &mut material, template)
        .unwrap();

    let operation = material.key().unwrap();
    let (encoded, _) = material.encoding().unwrap();
    let manifest = digest(&encoded);
    journal
        .admit_checkpoint_capture(
            &fixture.material,
            &dispatch.intent,
            Some(&version.key),
            Some((&dispatch, &backing)),
        )
        .unwrap();
    // The actual ENOSPC writer persists this exact shape after material removal.
    journal.journal.connection.execute(
        "INSERT INTO host_checkpoint_material_failed(operation,checkpoint,digest,plan) VALUES(?1,?2,?3,?4)",
        params![operation, material.checkpoint.as_str(), manifest.as_bytes(), encoded],
    ).unwrap();
    let pending = journal
        .checkpoint_capture_cleanup(&fixture.material, &dispatch.intent)
        .unwrap()
        .unwrap();
    let read =
        |journal: &ControllerJournal| journal.checkpoint_save_exit(&fixture.material, &dispatch);
    assert_eq!(read(&journal).unwrap(), None);
    let mut foreign = backing.clone();
    foreign.source.start_time_ticks += 1;
    save_exit::confirm(&journal.journal.connection, slot, &foreign).unwrap();
    assert_eq!(read(&journal).unwrap(), None);
    foreign = backing.clone();
    foreign.slot.binding.generation += 1;
    assert!(matches!(
        save_exit::confirm(&journal.journal.connection, slot, &foreign),
        Err(JournalError::Conflict)
    ));
    save_exit::confirm(&journal.journal.connection, foreign.slot, &foreign).unwrap();
    assert_eq!(read(&journal).unwrap(), None);

    bounded_tests::destroy(&mut journal, 1);
    journal
        .begin_host_slot_release(slot, &mut NeverCrash)
        .unwrap();
    let witness_count = |journal: &ControllerJournal| -> u32 {
        journal
            .journal
            .connection
            .query_row(
                "SELECT COUNT(*) FROM controller_release_witnesses",
                [],
                |row| row.get(0),
            )
            .unwrap()
    };
    assert_eq!(witness_count(&journal), 0);

    assert!(matches!(
        journal.confirm_host_slot_release(slot, Some(&foreign), &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
    assert_eq!(
        journal.host_slot_inventory().unwrap()[0].1,
        HostSlotPhase::Releasing
    );
    assert_eq!(witness_count(&journal), 0);
    assert_eq!(read(&journal).unwrap(), None);

    transaction::fail_next_commit(durable);
    assert!(matches!(
        journal.confirm_host_slot_release(slot, Some(&backing), &mut NeverCrash),
        Err(JournalError::CommitUncertain(_))
    ));
    drop(journal);
    let mut journal = fixture.reopen();
    let expected_phase = if durable {
        HostSlotPhase::Free
    } else {
        HostSlotPhase::Releasing
    };
    assert_eq!(journal.host_slot_inventory().unwrap()[0].1, expected_phase);
    assert_eq!(witness_count(&journal), u32::from(durable));
    let observed = read(&journal).unwrap();
    assert_eq!(observed.is_some(), durable);
    journal
        .confirm_host_slot_release(slot, Some(&backing), &mut NeverCrash)
        .unwrap();
    assert_eq!(
        journal.host_slot_inventory().unwrap()[0].1,
        HostSlotPhase::Free
    );
    assert_eq!(witness_count(&journal), 1);
    let settled = read(&journal).unwrap().unwrap();
    assert!(settled.matches(&dispatch.intent));
    assert_eq!(settled.parent, dispatch.parent);
    assert_eq!(settled.prior_host_cleanup.as_ref(), Some(&pending));
    assert_ne!(settled.source_exit, settled.staging_retired);
    assert_ne!(settled.storage_released, settled.staging_retired);
    if durable {
        assert_eq!(observed.as_ref(), Some(&settled));
    }
    journal
        .confirm_host_slot_release(slot, Some(&backing), &mut NeverCrash)
        .unwrap();
    assert_eq!(witness_count(&journal), 1);
    assert_eq!(read(&journal).unwrap(), Some(settled));
    assert!(matches!(
        journal.confirm_checkpoint_capture_release(
            &fixture.material,
            &pending,
            SaveGuestCleanup {
                staging_retired: digest(b"late guest staging"),
                source_continues: digest(b"late guest source")
            }
        ),
        Err(JournalError::Conflict)
    ));
    let mut changed = dispatch.clone();
    changed.parent.operation.sequence = 3.try_into().unwrap();
    assert!(matches!(
        journal.checkpoint_save_exit(&fixture.material, &changed),
        Err(JournalError::Conflict)
    ));
    assert!(matches!(
        journal.reserve_checkpoint_materials(&fixture.material, &material),
        Err(JournalError::OperationFailed)
    ));
}

#[test]
fn dependency_release_binds_one_replica_across_reopen() {
    use std::os::unix::fs::MetadataExt;

    let (fixture, mut journal) = Fixture::new(1);
    let original = plan("original", 1);
    let version = material_version(&original, CheckpointMaterialFormat::WorkspaceV1, b"writer");
    let replica = tempfile::tempdir().unwrap();
    let file = replica.path().join("base");
    fs::write(&file, version.base.as_bytes()).unwrap();
    let identity = fs::metadata(&file).unwrap();
    let binding = CheckpointDependencyRelease {
        dependency: version.base,
        object: digest(b"manager-owned replica key"),
        manifest: digest(b"original immutable manifest"),
        device: identity.dev(),
        inode: identity.ino().try_into().unwrap(),
    };
    journal
        .register_checkpoint_material_version(&fixture.material, &version)
        .unwrap();
    assert!(matches!(
        journal.begin_checkpoint_dependency_release(&fixture.material, &binding),
        Err(JournalError::Conflict)
    ));
    assert!(file.is_file());
    journal
        .retire_checkpoint_material_version(&fixture.material, &version.key)
        .unwrap();
    journal
        .claim_checkpoint_material_dependency_retirement(&fixture.material, &version.base)
        .unwrap();
    assert!(matches!(
        journal.complete_checkpoint_dependency_release(&fixture.material, &binding),
        Err(JournalError::Conflict)
    ));
    assert_eq!(
        journal
            .begin_checkpoint_dependency_release(&fixture.material, &binding)
            .unwrap(),
        CheckpointDependencyReleaseState::Pending
    );
    drop(journal);
    // Model the manager's synchronized removal followed by a lost receipt.
    fs::remove_file(&file).unwrap();
    File::open(replica.path()).unwrap().sync_all().unwrap();
    let mut journal = fixture.reopen();
    assert_eq!(
        journal
            .begin_checkpoint_dependency_release(&fixture.material, &binding)
            .unwrap(),
        CheckpointDependencyReleaseState::Pending
    );
    let mut changed = binding.clone();
    changed.manifest = digest(b"replacement manifest");
    assert!(matches!(
        journal.complete_checkpoint_dependency_release(&fixture.material, &changed),
        Err(JournalError::Conflict)
    ));
    assert_eq!(
        journal
            .complete_checkpoint_dependency_release(&fixture.material, &binding)
            .unwrap(),
        CheckpointDependencyReleaseState::Completed
    );
    drop(journal);
    assert_eq!(
        fixture
            .reopen()
            .begin_checkpoint_dependency_release(&fixture.material, &binding)
            .unwrap(),
        CheckpointDependencyReleaseState::Completed
    );
}
