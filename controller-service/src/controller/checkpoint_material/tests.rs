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

pub(in crate::controller) fn plan(id: &str, sequence: u64) -> HostCheckpointMaterialPlan {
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
            .admit_checkpoint_capture(&fixture.material, &intent)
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
fn actual_mkdir_edquot_releases_exact_child_after_reopen() {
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
                assert_eq!(error.kind(), std::io::ErrorKind::QuotaExceeded);
                break;
            }
        }
    }
    let error = journal
        .stage_checkpoint_material_streams::<&[u8]>(&fixture.material, &b, |_, _| {
            panic!("mkdir ran out of inodes before opening export streams")
        })
        .unwrap_err();
    assert!(
        matches!(error, JournalError::Io(error) if error.kind() == std::io::ErrorKind::QuotaExceeded)
    );
    drop(journal);
    let mut journal = fixture.reopen();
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

fn save_intent_for_plan(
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
fn capture_cleanup_reopens_exact_local_failure_and_original_guest_release() {
    use sandproof_protocol::checkpoint::host::SaveGuestCleanup;
    let (fixture, mut journal) = Fixture::new(1);
    let mut material = plan("failed-save", 1);
    let intent = save_intent_for_plan(&material, 128);
    material.accepted_request = serde_json::to_vec(&intent).unwrap();
    let (encoded, _) = material.encoding().unwrap();
    journal
        .admit_checkpoint_capture(&fixture.material, &intent)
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
    journal
        .with_checkpoint_reader(&fixture.material, &reader, |bundle| {
            assert_eq!(
                bundle
                    .iter()
                    .map(CheckpointReadMaterial::plan)
                    .collect::<Vec<_>>(),
                [&c, &b, &a]
            );
            Ok(())
        })
        .unwrap();
    journal
        .finish_checkpoint_reader(&fixture.material, &reader)
        .unwrap();
    let remove_c = material_retirement(&grandchild, 13);
    assert!(
        journal
            .retire_checkpoint_materials(&fixture.material, &remove_c, 50)
            .unwrap()
            .is_some()
    );
    assert!(
        journal
            .retire_checkpoint_materials(&fixture.material, &remove_b, 50)
            .unwrap()
            .is_some()
    );
    assert!(
        journal
            .retire_checkpoint_materials(&fixture.material, &remove_a, 50)
            .unwrap()
            .is_some()
    );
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

fn preparation_fixture(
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
        reader,
        original_prepare: digest(b"original prepare"),
        runtime_id: "vm-fixture".try_into().unwrap(),
        runtime_generation: NonZeroU64::new(1).unwrap(),
        candidate_plans,
    };
    (original, carrier, process)
}

#[test]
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
            .require_checkpoint_preparation_reader(&original.reader)
            .is_err()
    );
    transaction::fail_next_commit(true);
    assert!(matches!(
        journal.claim_checkpoint_preparation(&fixture.material, &binding),
        Err(JournalError::CommitUncertain(_))
    ));
    drop(journal);
    let mut journal = fixture.reopen();
    journal
        .require_checkpoint_preparation_reader(&original.reader)
        .unwrap();
    assert_eq!(
        read(&journal),
        CheckpointPreparationStatus::Unknown(vec![None, None])
    );
    assert!(
        journal
            .claim_checkpoint_preparation(&fixture.material, &binding)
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
            .claim_checkpoint_preparation(&fixture.material, &binding)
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
            .require_checkpoint_preparation_reader(reader)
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
        journal.claim_checkpoint_preparation(&fixture.material, &binding),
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
        .claim_checkpoint_preparation(&fixture.material, &binding)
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
fn restore_fence_pins_only_confirmed_original_material_and_survives_reopen() {
    use super::RestoreFenceStatus;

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
    let closed = |journal: &ControllerJournal, generation| {
        journal
            .checkpoint_restore_ingress_closed(carrier.sandbox(), generation)
            .unwrap()
    };
    journal
        .verify_checkpoint_restore_material(&fixture.material, &original.reader)
        .unwrap();
    assert_eq!(
        journal
            .bind_checkpoint_restore_fence(&fixture.material, &binding, None)
            .unwrap(),
        RestoreFenceStatus::Absent
    );
    assert!(!closed(&journal, carrier.generation()));
    assert!(matches!(
        journal.claim_checkpoint_preparation(&fixture.material, &binding),
        Err(JournalError::Conflict),
    ));
    assert!(
        journal
            .require_checkpoint_preparation_reader(&original.reader)
            .is_err()
    );

    assert_eq!(
        journal
            .bind_checkpoint_restore_fence(
                &fixture.material,
                &binding,
                Some(digest(b"physical hold"))
            )
            .unwrap(),
        RestoreFenceStatus::Closed
    );
    assert!(closed(&journal, carrier.generation()));
    assert!(!closed(&journal, carrier.generation() + 1));
    drop(journal);

    let mut journal = fixture.reopen();
    assert!(closed(&journal, carrier.generation()));
    assert_eq!(
        journal
            .bind_checkpoint_restore_fence(&fixture.material, &binding, None)
            .unwrap(),
        RestoreFenceStatus::Closed
    );
    assert!(
        journal
            .require_checkpoint_preparation_reader(&original.reader)
            .is_ok()
    );
    let mut other = original.clone();
    other.original_prepare = digest(b"other exact request");
    let changed = PreparationBinding {
        original: &other,
        ..binding
    };
    assert!(matches!(
        journal.bind_checkpoint_restore_fence(&fixture.material, &changed, None),
        Err(JournalError::Conflict)
    ));
    assert!(journal.reopen_checkpoint_restore_source(&changed).is_err());
    assert!(closed(&journal, carrier.generation()));
    journal
        .claim_checkpoint_preparation(&fixture.material, &binding)
        .unwrap();
    journal.reopen_checkpoint_restore_source(&binding).unwrap();
    assert_eq!(
        journal
            .bind_checkpoint_restore_fence(
                &fixture.material,
                &binding,
                Some(digest(b"physical hold"))
            )
            .unwrap(),
        RestoreFenceStatus::SourceOpen
    );
    assert!(!closed(&journal, carrier.generation()));
}

#[test]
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
            Some(digest(b"host hold"))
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
        journal.bind_checkpoint_restore_fence(&fixture.material, &foreign, None),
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
        journal.bind_checkpoint_restore_fence(&fixture.material, &wrong_port, None),
        Err(JournalError::Conflict)
    ));
    assert_eq!(
        journal
            .bind_checkpoint_restore_fence(&fixture.material, &binding, None)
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
            .bind_checkpoint_restore_fence(&fixture.material, &binding, None)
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
        .bind_checkpoint_restore_fence(root, &binding, Some(digest(b"original hold")))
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
    assert!(original_assignment.credential() == original_token);
    // Discard the reply to the first claim and re-open the exact database.
    drop(journal);
    let mut journal = fixture.reopen();
    let reused = journal
        .checkpoint_restore_sdk(root, &binding, None)
        .unwrap()
        .unwrap();
    assert_eq!(reused.port(), first);
    assert!(reused.credential() == original_token);
    let same = journal
        .checkpoint_restore_sdk(root, &binding, Some((first, "2".repeat(64))))
        .unwrap()
        .unwrap();
    assert!(same.credential() == original_token);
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
