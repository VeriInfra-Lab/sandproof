use super::super::*;
use sandproof_center_service::CheckpointSaveHost;
use sandproof_controller_service::{
    CheckpointMaterialFile, CheckpointMaterialKind, CheckpointMaterialSource,
    CheckpointMaterialTarget, ControllerJournal, HostCheckpointMaterialLimits,
    HostCheckpointMaterialPlan, JournalError,
};
use sandproof_protocol::checkpoint::host::{
    MaterialKind, MaterialParent, SaveAdoption, SaveDispatch, SaveIntent,
};
use std::{
    fs::DirBuilder,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

const IMAGE: &[u8] = b"controlled process image";
const LAYER: &[u8] = b"controlled file layer";

pub(super) struct Host {
    _directory: tempfile::TempDir,
    root: PathBuf,
    journal: Mutex<ControllerJournal>,
    sends: AtomicUsize,
    observations: AtomicUsize,
}

impl Host {
    pub(super) fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let local = directory.path().canonicalize().unwrap();
        let root = local.join("checkpoint-materials");
        DirBuilder::new().mode(0o700).create(&root).unwrap();
        let mut journal = local::open_complete(local.join("host.db"), "0123456789abcdef").unwrap();
        journal
            .configure_checkpoint_materials(
                &root,
                HostCheckpointMaterialLimits {
                    max_checkpoints: 4,
                    max_bytes: 400,
                },
            )
            .unwrap();
        Self {
            _directory: directory,
            root,
            journal: Mutex::new(journal),
            sends: AtomicUsize::new(0),
            observations: AtomicUsize::new(0),
        }
    }

    pub(super) fn calls(&self) -> (usize, usize) {
        (
            self.sends.load(Ordering::SeqCst),
            self.observations.load(Ordering::SeqCst),
        )
    }
}

impl CheckpointSaveHost for Host {
    fn send_save(&self, request: &SaveDispatch) -> Result<Option<SaveAdoption>, PortError> {
        let intent = &request.intent;
        assert_eq!(self.sends.fetch_add(1, Ordering::SeqCst), 0);
        let plan = material_plan(intent);
        let mut over_budget = plan.clone();
        over_budget.files[0].bytes = intent.storage_bytes;
        let mut journal = self.journal.lock().unwrap();
        assert!(matches!(
            journal.receive_verified_checkpoint_save(&self.root, intent, &over_budget, &mut []),
            Err(JournalError::MaintenanceCapacity)
        ));
        let receipt = journal
            .receive_verified_checkpoint_save(
                &self.root,
                intent,
                &plan,
                &mut [&mut &IMAGE[..], &mut &LAYER[..]],
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            receipt.reserved_bytes.get(),
            u64::try_from(IMAGE.len() + LAYER.len()).unwrap()
        );
        Err(PortError::OutcomeUnknown)
    }

    fn observe_save(&self, request: &SaveDispatch) -> Result<Option<SaveAdoption>, PortError> {
        let intent = &request.intent;
        let plan = material_plan(intent);
        let observation = self.observations.fetch_add(1, Ordering::SeqCst);
        let mut journal = self.journal.lock().unwrap();
        let mut wrong_source = plan.clone();
        wrong_source.source.generation = 2.try_into().unwrap();
        assert!(matches!(
            journal.observe_verified_checkpoint_save(&self.root, intent, &wrong_source),
            Err(JournalError::InvalidHostEvidence)
        ));
        let mut receipt = journal
            .observe_verified_checkpoint_save(&self.root, intent, &plan)
            .unwrap();
        if observation == 0 {
            receipt.as_mut().unwrap().intent.scope = "changed-scope".try_into().unwrap();
        }
        if observation == 1 {
            receipt
                .as_mut()
                .unwrap()
                .physical_parents
                .push(MaterialParent {
                    checkpoint: "substituted-parent".try_into().unwrap(),
                    adoption: ContentDigest::from_sha256([6; 32]),
                    kind: MaterialKind::FileLayer,
                });
        }
        Ok(receipt)
    }
}

fn material_plan(intent: &SaveIntent) -> HostCheckpointMaterialPlan {
    let Action::Checkpoint { expected, .. } = &intent.request.action else {
        panic!("expected a save");
    };
    let execution = &expected.execution;
    let file = |name: &str, kind, data: &[u8]| CheckpointMaterialFile {
        name: name.try_into().unwrap(),
        kind,
        bytes: u64::try_from(data.len()).unwrap().try_into().unwrap(),
        sha256: ContentDigest::from_sha256(
            ring::digest::digest(&ring::digest::SHA256, data)
                .as_ref()
                .try_into()
                .unwrap(),
        ),
    };
    HostCheckpointMaterialPlan {
        operation: intent.operation.clone(),
        accepted_request: serde_json::to_vec(intent).unwrap(),
        checkpoint: intent.checkpoint.as_str().try_into().unwrap(),
        source: CheckpointMaterialSource {
            node: intent.node.clone(),
            session: execution.session.clone(),
            target: CheckpointMaterialTarget::Root,
            incarnation: execution.incarnation,
            generation: execution.generation,
            capture: 1.try_into().unwrap(),
            writer: "original-capture-writer".try_into().unwrap(),
        },
        template_revision: intent.template_revision.clone(),
        template: ContentDigest::from_sha256([1; 32]),
        scope: intent.scope.clone(),
        tool: ContentDigest::from_sha256([2; 32]),
        whole_root_material: None,
        logical_parent: None,
        physical_parents: Vec::new(),
        files: vec![
            file("image", CheckpointMaterialKind::ProcessImage, IMAGE),
            file("layer", CheckpointMaterialKind::FileLayer, LAYER),
        ],
    }
}
