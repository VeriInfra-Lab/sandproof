//! Real host `SQLite` reader and exact material bytes with a controlled guest.
#![cfg(unix)]

#[allow(dead_code, reason = "reuse the original host coordinator fixture")]
#[path = "../../controller-service/tests/support/lifecycle_application.rs"]
mod lifecycle;
use lifecycle::fixture as local;

use sandproof_controller_service::{
    CheckpointMaterialBinding, CheckpointMaterialFile, CheckpointMaterialKind,
    CheckpointMaterialSource, CheckpointMaterialTarget, CheckpointMaterialWork,
    CheckpointReadMaterial, HostCheckpointMaterialLimits, HostCheckpointMaterialPlan, JournalError,
    application::CheckpointPreparationIo,
};
use sandproof_host_service::{
    HostLifecycle,
    checkpoint_material::restore::{
        RegisteredRestorePlan, RestoreGuestEffect, RestoreGuestIdentity, RestoreGuestPlan,
        RestoreGuestProcess, RestoreGuestTransport,
    },
};
use sandproof_node::branch_recovery::{
    ActionOutcome, RecoveryPlan, RecoveryProgress, RecoveryReceipt,
};
use sandproof_protocol::{
    checkpoint::{
        Action, PROTOCOL_VERSION, Request, TargetExecution, TargetId, TargetPrecondition,
        restore::RestoreDispatch,
    },
    lifecycle::{ContentDigest, LifecycleAccessIdentity, LifecycleOperation},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::DirBuilder,
    os::unix::fs::DirBuilderExt,
    sync::{Arc, Mutex},
};

const IMAGE: &[u8] = b"process bytes";
const LAYER: &[u8] = b"layer bytes";

fn digest(bytes: &[u8]) -> ContentDigest {
    ContentDigest::from_sha256(Sha256::digest(bytes).into())
}

struct FakeGuest {
    history: Arc<Mutex<Vec<String>>>,
    manifest: Vec<u8>,
    import_reply_lost: bool,
    prepared: bool,
}

impl RestoreGuestTransport for FakeGuest {
    fn import(
        &mut self,
        request: &[u8],
        material: &mut CheckpointReadMaterial,
    ) -> Result<Vec<u8>, JournalError> {
        let request: Value = serde_json::from_slice(request)?;
        self.history.lock().unwrap().push("import".into());
        assert_eq!(request["operation"], "checkpoint_material_import");
        assert_eq!(
            request["original_operation"],
            serde_json::to_value(&material.plan().operation)?
        );
        let mut upload = Vec::new();
        material.write_import_payload(&mut upload)?;
        let size: usize = u32::from_be_bytes(upload[..4].try_into().unwrap())
            .try_into()
            .unwrap();
        assert_eq!(&upload[4..4 + size], self.manifest.as_slice());
        assert_eq!(&upload[4 + size..], [IMAGE, LAYER].concat());
        if self.import_reply_lost {
            return Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe).into());
        }
        Ok(serde_json::to_vec(
            &json!({"status": "imported", "plan": request["plan"]}),
        )?)
    }

    fn exchange(&mut self, request: &[u8]) -> Result<Vec<u8>, JournalError> {
        let request: Value = serde_json::from_slice(request)?;
        let action = request["operation"].as_str().unwrap();
        self.history.lock().unwrap().push(action.into());
        if action == "checkpoint_material_observe" {
            return Ok(serde_json::to_vec(
                &json!({"status": "imported", "plan": request["plan"]}),
            )?);
        }
        if matches!(
            action,
            "checkpoint_restore_observe" | "checkpoint_freeze_source"
        ) {
            let mut reply = json!({
                "version": 1, "plan": request["plan"], "source": request["source"],
                "process": request["process"], "status": "unknown",
            });
            if action == "checkpoint_freeze_source" {
                reply["status"] = json!("source_frozen");
                reply["receipt"] = json!({"source_scope": {
                    "cgroup": {"device": 1, "inode": 2},
                    "workspace": {"device": 3, "inode": 4},
                }});
            }
            return Ok(serde_json::to_vec(&reply)?);
        }
        self.prepared |= action == "checkpoint_prepare";
        let mut reply = json!({"version": 1, "plan": request["plan"], "status": "unknown"});
        if self.prepared {
            reply["status"] = json!("prepared");
            reply["receipt"] = json!({
                "workspace": "/work", "process": {"pid": 55, "start_ticks": 77, "pid_namespace": 99},
                "material_sha256": request["plan"]["material_sha256"],
                "keeper": {"pid": 51, "start_ticks": 72, "pid_namespace": 99},
                "scope": {"device": 1, "inode": 5}, "material_occupancy": [],

            });
        }
        Ok(serde_json::to_vec(&reply)?)
    }
}

type TestLifecycle = HostLifecycle<local::TestHost>;

fn ready_host(
    root: &std::path::Path,
    material_root: &std::path::Path,
) -> (TestLifecycle, LifecycleAccessIdentity) {
    let state = Arc::new(Mutex::new(local::State {
        epoch: local::TestEpoch::Matching,
        ..local::State::default()
    }));
    let app = Arc::new(lifecycle::application(
        &root.join("controller.db"),
        state,
        true,
    ));
    let create = lifecycle::request();
    let context = lifecycle::context();
    app.record_lifecycle_intent(&create, &context).unwrap();
    app.establish_lifecycle_host_epoch().unwrap();
    app.advance_recorded_lifecycle_create_with_verification(
        &create,
        context.expected_node(),
        Some(local::template()),
        local::compute(),
        None,
    )
    .unwrap();
    let LifecycleOperation::Create {
        target_incarnation, ..
    } = create.request.operation
    else {
        unreachable!()
    };
    let identity = LifecycleAccessIdentity {
        protocol_version: sandproof_protocol::lifecycle::PROTOCOL_VERSION,
        center: create.center,
        node: create.request.binding.node,
        session: create.request.binding.session,
        operation: create.request.binding.key,
        accepted_version: create.accepted_version,
        incarnation: target_incarnation,
    };
    app.configure_checkpoint_materials(
        material_root,
        HostCheckpointMaterialLimits {
            max_checkpoints: 3,
            max_bytes: 4096,
        },
    )
    .unwrap();
    (HostLifecycle::new(app), identity)
}

fn save_plan(parent: &LifecycleAccessIdentity) -> HostCheckpointMaterialPlan {
    let mut operation = parent.operation.clone();
    operation.sequence = 2.try_into().unwrap();
    HostCheckpointMaterialPlan {
        operation,
        accepted_request: br#"{"operation":"test-save-b"}"#.to_vec(),
        checkpoint: "save-b".try_into().unwrap(),
        source: CheckpointMaterialSource {
            node: parent.node.clone(),
            session: parent.session.clone(),
            target: CheckpointMaterialTarget::Root,
            incarnation: parent.incarnation,
            generation: 1.try_into().unwrap(),
            capture: 1.try_into().unwrap(),
            writer: "guest-save-b".try_into().unwrap(),
        },
        template_revision: "template-r1".try_into().unwrap(),
        template: digest(b"template"),
        scope: "workspace".try_into().unwrap(),
        tool: digest(b"criu"),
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
            bytes: u64::try_from(bytes.len()).unwrap().try_into().unwrap(),
            sha256: digest(bytes),
        })
        .collect(),
    }
}

fn progress(parent: &LifecycleAccessIdentity, steps: u8) -> RecoveryProgress {
    let mut key = parent.operation.clone();
    key.sequence = 3.try_into().unwrap();
    let mut progress = RecoveryProgress::new(RecoveryPlan {
        key,
        node: parent.node.clone(),
        source: TargetPrecondition {
            execution: TargetExecution {
                target: TargetId::Original {
                    session: parent.session.clone(),
                },
                session: parent.session.clone(),
                incarnation: parent.incarnation,
                generation: 1.try_into().unwrap(),
            },
            version: parent.accepted_version,
        },
        checkpoint: "save-b".try_into().unwrap(),
        candidate_generation: 2.try_into().unwrap(),
    })
    .unwrap();
    for _ in 0..steps {
        progress = progress
            .with_receipt(&RecoveryReceipt {
                expected: progress.clone(),
                action: progress.next_action().unwrap(),
                outcome: ActionOutcome::Confirmed,
            })
            .unwrap();
    }
    progress
}

async fn adopt_material(
    host: &TestLifecycle,
    parent: &LifecycleAccessIdentity,
    material_root: &std::path::Path,
) -> (
    Vec<u8>,
    sandproof_controller_service::HostCheckpointAdoption,
) {
    let context = lifecycle::context();
    let saved = save_plan(parent);
    let manifest = serde_json::to_vec(&saved).unwrap();
    host.reserve_checkpoint_materials(
        context.clone(),
        parent.clone(),
        material_root.to_path_buf(),
        saved.clone(),
    )
    .await
    .unwrap();
    let adopted = host
        .receive_checkpoint_materials(
            context.clone(),
            parent.clone(),
            material_root.to_path_buf(),
            saved,
            |ordinal, _| Ok(std::io::Cursor::new([IMAGE, LAYER][ordinal])),
        )
        .await
        .unwrap();

    (manifest, adopted)
}

fn check_freeze_exchange(
    progress: &RecoveryProgress,
    plan: &RestoreGuestPlan,
    mut fake: FakeGuest,
) {
    let original = RestoreGuestProcess {
        pid: 77.try_into().unwrap(),
        start_ticks: 101.try_into().unwrap(),
        pid_namespace: 109.try_into().unwrap(),
    };
    assert!(
        plan.drive_effect(progress, original, None, true, &mut fake)
            .unwrap()
            .is_none()
    );
    let evidence = plan
        .drive_effect(progress, original, None, false, &mut fake)
        .unwrap()
        .unwrap();
    assert_eq!(evidence.effect, RestoreGuestEffect::SourceFrozen);
}

struct CredentialGuest {
    reply: Value,
}
impl RestoreGuestTransport for CredentialGuest {
    fn import(
        &mut self,
        _request: &[u8],
        _material: &mut CheckpointReadMaterial,
    ) -> Result<Vec<u8>, JournalError> {
        panic!("source bind cannot transfer materials")
    }

    fn exchange(&mut self, request: &[u8]) -> Result<Vec<u8>, JournalError> {
        let request: Value = serde_json::from_slice(request)?;
        assert_eq!(
            request["operation"],
            "checkpoint_restore_bind_source_credential"
        );
        assert!(request["access_token"] == "opaque-host-only-test-secret");
        let mut reply = self.reply.clone();
        reply["version"] = request["version"].clone();
        reply["runtime"] = request["runtime"].clone();
        reply["target"] = request["target"].clone();
        Ok(serde_json::to_vec(&reply)?)
    }
}

#[tokio::test]
async fn restore_reader_observes_original_import_then_sends_prepare_once() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let material_root = root.join("materials");
    DirBuilder::new()
        .mode(0o700)
        .create(&material_root)
        .unwrap();
    let (host, parent) = ready_host(&root, &material_root);
    let context = lifecycle::context();
    let (manifest, adopted) = adopt_material(&host, &parent, &material_root).await;

    let frozen_action = progress(&parent, 2);
    let progress = progress(&parent, 3);
    let work = CheckpointMaterialWork {
        operation: progress.plan().key.clone(),
        node: parent.node.clone(),
        destination: Some(parent.clone()),
        material: CheckpointMaterialBinding {
            checkpoint: adopted.checkpoint.clone(),
            manifest: adopted.manifest_sha256,
            adoption: adopted.digest().unwrap(),
        },
    };
    let guest = RestoreGuestIdentity {
        operation: "guest-restore-b".try_into().unwrap(),
        runtime: "vm-c".try_into().unwrap(),
        runtime_generation: 9.try_into().unwrap(),
        candidate: "private-b".try_into().unwrap(),
        scope: "workspace".try_into().unwrap(),
        material_budget: 1024.try_into().unwrap(),
    };
    let bound = || RestoreGuestPlan::new(&progress, work.clone(), &guest).unwrap();
    let recovery = progress.plan();
    let original = RegisteredRestorePlan::new(
        &RestoreDispatch {
            operation: recovery.key.clone(),
            request: Request {
                protocol_version: PROTOCOL_VERSION,
                window: recovery.key.window,
                sequence: recovery.key.sequence,
                action: Action::Restore {
                    expected: recovery.source.clone(),
                    checkpoint: recovery.checkpoint.clone(),
                },
            },
            carrier: parent,
            candidate: TargetExecution {
                generation: recovery.candidate_generation,
                ..recovery.source.execution.clone()
            },
            template_revision: "template-r1".try_into().unwrap(),
            manifest: work.material.manifest,
            adoption: work.material.adoption,
            original_prepare: digest(b"original restore prepare"),
        },
        &progress,
        &guest,
    )
    .unwrap();
    let history = Arc::new(Mutex::new(Vec::new()));
    let fake = |import_reply_lost, prepared| FakeGuest {
        history: Arc::clone(&history),
        manifest: manifest.clone(),
        import_reply_lost,
        prepared,
    };
    let credential = "opaque-host-only-test-secret";
    assert!(
        bound()
            .bind_source_credential(
                credential,
                &mut CredentialGuest {
                    reply: json!({"status": "bound"}),
                }
            )
            .unwrap()
    );
    assert!(
        !bound()
            .bind_source_credential(
                credential,
                &mut CredentialGuest {
                    reply: json!({"status": "unknown"}),
                }
            )
            .unwrap()
    );
    assert!(matches!(
        bound().bind_source_credential(
            credential,
            &mut CredentialGuest {
                reply: json!({"status": "bound", "access_token": credential}),
            }
        ),
        Err(JournalError::InvalidHostEvidence)
    ));
    check_freeze_exchange(&frozen_action, &bound(), fake(false, false));
    let adapter = original.clone();
    let position = progress.clone();
    let mut lost = fake(true, false);
    assert!(
        host.with_checkpoint_reader(
            context.clone(),
            material_root.clone(),
            work.clone(),
            move |materials| {
                adapter.prepare_io(
                    &position,
                    9,
                    CheckpointPreparationIo::Prepare(materials, &mut |_, _| {
                        panic!("unconfirmed import granted Prepare")
                    }),
                    &mut lost,
                )
            }
        )
        .await
        .is_err()
    );
    let mut sent = false;
    let mut permit = |ordinal: usize, plan: &ContentDigest| {
        assert_eq!(ordinal, 0);
        assert_eq!(*plan, original.preparation().candidate_plans[0]);
        Ok(!std::mem::replace(&mut sent, true))
    };
    let mut receiver = fake(false, false);
    let first = original
        .prepare_io(
            &progress,
            9,
            CheckpointPreparationIo::Observe(&[None], &mut permit),
            &mut receiver,
        )
        .unwrap();
    assert!(first[0].is_some());
    assert_eq!(
        original
            .prepare_io(
                &progress,
                9,
                CheckpointPreparationIo::Observe(&[None], &mut permit),
                &mut receiver
            )
            .unwrap(),
        first,
    );
    assert_eq!(
        *history.lock().unwrap(),
        [
            "checkpoint_restore_observe",
            "checkpoint_freeze_source",
            "import",
            "checkpoint_material_observe",
            "checkpoint_prepare",
            "checkpoint_material_observe",
            "checkpoint_observe"
        ]
    );

    host.finish_checkpoint_reader(context.clone(), material_root.clone(), work.clone())
        .await
        .unwrap();
    assert!(
        host.with_checkpoint_reader::<()>(context, material_root, work, |_| panic!(
            "finished reader reopened"
        ))
        .await
        .is_err()
    );
}
