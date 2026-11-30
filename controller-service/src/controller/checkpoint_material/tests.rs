use super::*;
use crate::controller::{tests_support, transaction};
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

fn plan(id: &str, sequence: u64) -> HostCheckpointMaterialPlan {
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
            receipt.clone()
        )),
    );
    assert_eq!(
        journal
            .stage_checkpoint_materials(&fixture.material, &original, &mut [])
            .unwrap(),
        HostCheckpointMaterialStatus::Adopted(receipt.clone()),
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
    let name = hash
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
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
fn actual_enospc_keeps_previous_checkpoint_and_charge() {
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
        checkpoint: a.checkpoint,
        kind: CheckpointMaterialKind::FileLayer,
        receipt_sha256: receipt.digest().unwrap(),
    });
    let layer = vec![0x63; 2 * 1024 * 1024];
    b.files[1].bytes = NonZeroU64::new(layer.len() as u64).unwrap();
    b.files[1].sha256 = digest(&layer);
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
    let journal = fixture.reopen();
    assert_eq!(
        journal
            .checkpoint_material_status(&fixture.material, &b)
            .unwrap(),
        Some(HostCheckpointMaterialStatus::Reserved),
    );
    assert_eq!(fs::read_dir(&fixture.material).unwrap().count(), 1);
    assert_readable(&fixture, &journal, &receipt);
}

#[test]
fn historical_read_checks_both_digests_and_exact_captured_generation() {
    let (fixture, mut journal) = Fixture::new(1);
    let original = plan("a", 1);
    let receipt = fixture.save(&mut journal, &original);
    let mut expected = sandproof_protocol::checkpoint::host::ForkReadIntent {
        reader: OperationKey {
            sequence: 2.try_into().unwrap(),
            ..original.operation.clone()
        },
        checkpoint: original.checkpoint.as_str().try_into().unwrap(),
        node: original.source.node.clone(),
        captured: sandproof_protocol::checkpoint::TargetExecution {
            session: original.source.session.clone(),
            target: sandproof_protocol::checkpoint::TargetId::Original {
                session: original.source.session.clone(),
            },
            incarnation: original.source.incarnation,
            generation: original.source.generation,
        },
        template_revision: original.template_revision.clone(),
        scope: original.scope.clone(),
        manifest: receipt.manifest_sha256,
        adoption: receipt.digest().unwrap(),
    };
    let (saved, mut files) = journal
        .open_checkpoint_materials_for(&fixture.material, &expected)
        .unwrap();
    assert_eq!(saved, original);
    let mut first = Vec::new();
    files[0].read_to_end(&mut first).unwrap();
    assert_eq!(first, IMAGE);
    expected.adoption = ContentDigest::from_sha256([3; 32]);
    assert!(matches!(
        journal.open_checkpoint_materials_for(&fixture.material, &expected),
        Err(JournalError::InvalidHostEvidence)
    ));
    expected.adoption = receipt.digest().unwrap();
    expected.captured.generation = NonZeroU64::new(original.source.generation.get() + 1).unwrap();
    assert!(matches!(
        journal.open_checkpoint_materials_for(&fixture.material, &expected),
        Err(JournalError::InvalidHostEvidence)
    ));
}
