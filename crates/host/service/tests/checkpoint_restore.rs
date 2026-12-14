//! Real host `SQLite` reader and exact material bytes with a controlled guest.
#![cfg(unix)]

#[allow(dead_code, reason = "reuse the original host coordinator fixture")]
#[path = "../../controller/service/tests/support/lifecycle_application.rs"]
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
    workspace: &'static str,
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
        if action == "checkpoint_restore_probe_source" {
            return Ok(serde_json::to_vec(&json!({
                "version": 1, "plan": request["plan"], "source": request["source"],
                "status": "source_observed",
                "process": {"pid": 77, "start_ticks": 101, "pid_namespace": 109},
                "scope": {
                    "cgroup": {"device": 1, "inode": 2},
                    "workspace": {"device": 3, "inode": 4},
                },
            }))?);
        }
        if matches!(
            action,
            "checkpoint_restore_observe"
                | "checkpoint_freeze_source"
                | "checkpoint_restore_freeze_if_unstarted_or_observe"
        ) {
            let mut reply = json!({
                "version": 1, "plan": request["plan"], "source": request["source"],
                "process": request["process"], "status": "unknown",
            });
            if action != "checkpoint_restore_observe" {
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
                "workspace": self.workspace, "process": {"pid": 55, "start_ticks": 77, "pid_namespace": 99},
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
    assert_eq!(plan.observe_source(&mut fake).unwrap(), Some(original));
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
    assert_eq!(
        plan.freeze_source_if_unstarted(progress, original, &mut fake)
            .unwrap(),
        Some(evidence)
    );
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
        assert_eq!(request["access_token"], "opaque-host-only-test-secret");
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
    let original = registered_restore_fixture(&progress, &work, parent, &guest);
    let history = Arc::new(Mutex::new(Vec::new()));
    let fake = |import_reply_lost, prepared| FakeGuest {
        history: Arc::clone(&history),
        manifest: manifest.clone(),
        import_reply_lost,
        prepared,
        workspace: "/work",
    };
    assert_restore_source_credential(&bound());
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
    assert_restore_prepare_once(&original, &progress, &mut fake(false, false), &history);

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

fn registered_restore_fixture(
    progress: &RecoveryProgress,
    work: &CheckpointMaterialWork,
    parent: LifecycleAccessIdentity,
    guest: &RestoreGuestIdentity,
) -> RegisteredRestorePlan {
    let recovery = progress.plan();
    RegisteredRestorePlan::new(
        &RestoreDispatch {
            source_route: None,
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
        progress,
        guest,
    )
    .unwrap()
}

fn assert_restore_source_credential(plan: &RestoreGuestPlan) {
    let credential = "opaque-host-only-test-secret";
    assert!(
        plan.bind_source_credential(
            credential,
            &mut CredentialGuest {
                reply: json!({"status": "bound"}),
            }
        )
        .unwrap()
    );
    assert!(
        !plan
            .bind_source_credential(
                credential,
                &mut CredentialGuest {
                    reply: json!({"status": "unknown"}),
                }
            )
            .unwrap()
    );
    assert!(matches!(
        plan.bind_source_credential(
            credential,
            &mut CredentialGuest {
                reply: json!({"status": "bound", "access_token": credential}),
            }
        ),
        Err(JournalError::InvalidHostEvidence)
    ));
}

fn assert_restore_prepare_once(
    original: &RegisteredRestorePlan,
    progress: &RecoveryProgress,
    receiver: &mut FakeGuest,
    history: &Mutex<Vec<String>>,
) {
    let mut sent = false;
    let mut permit = |ordinal: usize, plan: &ContentDigest| {
        assert_eq!(ordinal, 0);
        assert_eq!(*plan, original.preparation().candidate_plans[0]);
        Ok(!std::mem::replace(&mut sent, true))
    };
    let first = original
        .prepare_io(
            progress,
            9,
            CheckpointPreparationIo::Observe(&[None], &mut permit),
            receiver,
        )
        .unwrap();
    assert!(matches!(&first, std::ops::ControlFlow::Continue(evidence) if evidence[0].is_some()));
    assert_eq!(
        original
            .prepare_io(
                progress,
                9,
                CheckpointPreparationIo::Observe(&[None], &mut permit),
                receiver
            )
            .unwrap(),
        first,
    );
    assert_eq!(
        *history.lock().unwrap(),
        [
            "checkpoint_restore_probe_source",
            "checkpoint_restore_observe",
            "checkpoint_freeze_source",
            "checkpoint_restore_freeze_if_unstarted_or_observe",
            "import",
            "checkpoint_material_observe",
            "checkpoint_prepare",
            "checkpoint_material_observe",
            "checkpoint_observe"
        ]
    );
}

struct ListenerGuest(Value);

impl RestoreGuestTransport for ListenerGuest {
    fn import(
        &mut self,
        _: &[u8],
        _: &mut CheckpointReadMaterial,
    ) -> Result<Vec<u8>, JournalError> {
        panic!("listener observation must not import material")
    }

    fn exchange(&mut self, request: &[u8]) -> Result<Vec<u8>, JournalError> {
        let request: Value = serde_json::from_slice(request)?;
        assert_eq!(request["operation"], "checkpoint_restore_observe_route");
        Ok(serde_json::to_vec(&json!({
            "version": request["version"], "plan": request["plan"],
            "target": request["target"], "process": request["process"],
            "status": "ready", "listener": self.0,
        }))?)
    }
}

#[test]
fn registered_candidate_requires_distinct_listener_and_old_sdk_denial_evidence() {
    use sandproof_node::branch_recovery::Selection;

    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let material_root = root.join("materials");
    DirBuilder::new()
        .mode(0o700)
        .create(&material_root)
        .unwrap();
    let (_, parent) = ready_host(&root, &material_root);
    let original = progress(&parent, 4);
    let advance = |position: RecoveryProgress, outcome| {
        position
            .with_receipt(&RecoveryReceipt {
                expected: position.clone(),
                action: position.next_action().unwrap(),
                outcome,
            })
            .unwrap()
    };
    let selected = advance(original, ActionOutcome::Decided(Selection::Candidate));
    let fenced = advance(selected, ActionOutcome::Confirmed);
    let publish = advance(fenced, ActionOutcome::Confirmed);
    let plan = RestoreGuestPlan::new(
        &publish,
        CheckpointMaterialWork {
            operation: publish.plan().key.clone(),
            node: parent.node.clone(),
            destination: Some(parent),
            material: CheckpointMaterialBinding {
                checkpoint: "save-b".try_into().unwrap(),
                manifest: digest(b"manifest"),
                adoption: digest(b"adoption"),
            },
        },
        &RestoreGuestIdentity {
            operation: "restore-id".try_into().unwrap(),
            candidate: "candidate-id".try_into().unwrap(),
            runtime: "vm-c".try_into().unwrap(),
            runtime_generation: 9.try_into().unwrap(),
            scope: "workspace".try_into().unwrap(),
            material_budget: 1024.try_into().unwrap(),
        },
    )
    .unwrap();
    let process = RestoreGuestProcess {
        pid: 77.try_into().unwrap(),
        start_ticks: 101.try_into().unwrap(),
        pid_namespace: 109.try_into().unwrap(),
    };
    let mut listener = json!({"port": 31007, "evidence": digest(b"socket")});
    let proof = |value| plan.observe_ready_route(&publish, process, &mut ListenerGuest(value));
    assert!(proof(listener.clone()).unwrap().is_none());
    listener["source_revoked"] = json!(ContentDigest::from_sha256([0; 32]));
    assert!(matches!(
        proof(listener.clone()),
        Err(JournalError::InvalidHostEvidence)
    ));
    listener["source_revoked"] = json!(digest(b"HTTP 401"));
    let ready = proof(listener.clone()).unwrap().unwrap();
    let denied = ready.source_revoked.unwrap();
    assert_ne!(denied, ready.evidence);
    assert_eq!(ready.execution.generation.get(), 2);
    listener["source_revoked"] = json!(digest(b"HTTP 403"));
    let changed = proof(listener).unwrap().unwrap();
    assert_eq!(changed.evidence, ready.evidence);
    assert_ne!(changed.source_revoked, ready.source_revoked);
}

struct CoexistenceObservation {
    status: &'static str,
    foreign: bool,
    original_budget: Option<u64>,
    observed_budgets: Vec<u64>,
}

impl RestoreGuestTransport for CoexistenceObservation {
    fn import(
        &mut self,
        _request: &[u8],
        _material: &mut CheckpointReadMaterial,
    ) -> Result<Vec<u8>, JournalError> {
        panic!("admission observation cannot import material")
    }

    fn exchange(&mut self, request: &[u8]) -> Result<Vec<u8>, JournalError> {
        let request: Value = serde_json::from_slice(request)?;
        assert_eq!(
            request["operation"],
            "checkpoint_restore_observe_coexistence"
        );
        let budget = request["plan"]["max_material_bytes"].as_u64().unwrap();
        self.observed_budgets.push(budget);
        if self
            .original_budget
            .is_some_and(|original| original != budget)
        {
            return Err(JournalError::UnresolvedAction);
        }
        let mut reply = json!({
            "version": request["version"],
            "plan": request["plan"],
            "source": request["source"],
            "process": request["process"],
            "status": self.status,
            "reservation": null
        });
        if self.foreign {
            reply["process"]["start_ticks"] = json!(900);
        }
        Ok(serde_json::to_vec(&reply)?)
    }
}

fn assert_restore_coexistence_observation(
    candidate: &impl Fn(&str, std::num::NonZeroU64) -> RestoreGuestPlan,
) {
    let process = RestoreGuestProcess {
        pid: 12.try_into().unwrap(),
        start_ticks: 34.try_into().unwrap(),
        pid_namespace: 56.try_into().unwrap(),
    };
    let observer = candidate("training-whole-root-v1", 1024.try_into().unwrap());
    let mut reply = CoexistenceObservation {
        status: "rejected",
        foreign: false,
        original_budget: None,
        observed_budgets: Vec::new(),
    };
    let first = observer
        .observe_coexistence_refusal(process, None, &mut reply)
        .unwrap();
    assert!(first.is_some());
    assert_eq!(
        observer
            .observe_coexistence_refusal(process, None, &mut reply)
            .unwrap(),
        first
    );
    reply.foreign = true;
    assert!(matches!(
        observer.observe_coexistence_refusal(process, None, &mut reply),
        Err(JournalError::InvalidHostEvidence)
    ));
    reply.foreign = false;
    reply.status = "unknown";
    assert!(
        observer
            .observe_coexistence_refusal(process, None, &mut reply)
            .unwrap()
            .is_none()
    );

    let one = 1_677_721_600;
    let two = 3_355_443_200;
    let upgraded = candidate("training-whole-root-v1", one.try_into().unwrap());
    let mut old = CoexistenceObservation {
        status: "rejected",
        foreign: false,
        original_budget: Some(two),
        observed_budgets: Vec::new(),
    };
    // The guest has an immutable rejection written using the original larger
    // budget. A modern Observe can read it without issuing any Prepare.
    assert!(
        upgraded
            .observe_coexistence_refusal(process, two.try_into().ok(), &mut old)
            .unwrap()
            .is_some()
    );
    assert_eq!(old.observed_budgets, [one, two]);
    old.status = "unknown";
    assert!(matches!(
        upgraded.observe_coexistence_refusal(process, two.try_into().ok(), &mut old),
        Err(JournalError::UnresolvedAction)
    ));
}

#[test]
fn restore_checks_registered_root_and_material_before_fencing_source() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let material_root = root.join("materials");
    DirBuilder::new()
        .mode(0o700)
        .create(&material_root)
        .unwrap();
    let (_, parent) = ready_host(&root, &material_root);
    let prepare = progress(&parent, 3);
    let mut material = save_plan(&parent);
    let checkpoint = material.checkpoint.clone();
    let candidate = |scope: &str, budget| {
        RestoreGuestPlan::new(
            &prepare,
            CheckpointMaterialWork {
                operation: prepare.plan().key.clone(),
                node: parent.node.clone(),
                destination: Some(parent.clone()),
                material: CheckpointMaterialBinding {
                    checkpoint: checkpoint.clone(),
                    manifest: digest(b"exact original manifest"),
                    adoption: digest(b"exact original adoption"),
                },
            },
            &RestoreGuestIdentity {
                operation: "restore-id".try_into().unwrap(),
                candidate: "candidate-id".try_into().unwrap(),
                runtime: "vm-c".try_into().unwrap(),
                runtime_generation: 9.try_into().unwrap(),
                scope: scope.try_into().unwrap(),
                material_budget: budget,
            },
        )
        .unwrap()
    };
    assert_restore_coexistence_observation(&candidate);

    let legacy = candidate("workspace", 1024.try_into().unwrap());
    let whole = candidate("training-whole-root-v1", 1024.try_into().unwrap());
    let over = candidate("training-whole-root-v1", 1.try_into().unwrap());
    let revision = material.template_revision.clone();
    let (template, tool) = (material.template, material.tool);
    assert!(
        legacy
            .check_admission_material(&material, &revision, template, tool)
            .is_ok()
    );
    assert!(matches!(
        whole.check_admission_material(&material, &revision, template, tool),
        Err(JournalError::Conflict)
    ));
    material.scope = "training-whole-root-v1".try_into().unwrap();
    assert!(
        whole
            .check_admission_material(&material, &revision, template, tool)
            .is_ok()
    );
    assert!(matches!(
        over.check_admission_material(&material, &revision, template, tool),
        Err(JournalError::CaptureMaterialQuotaExceeded)
    ));
    assert!(matches!(
        whole.check_admission_material(&material, &revision, template, digest(b"foreign tool")),
        Err(JournalError::Conflict)
    ));
    assert!(matches!(
        whole.check_admission_material(&material, &revision, digest(b"foreign template"), tool),
        Err(JournalError::Conflict)
    ));
    assert!(matches!(
        whole.check_admission_material(
            &material,
            &"other-revision".try_into().unwrap(),
            template,
            tool
        ),
        Err(JournalError::Conflict)
    ));
    for (plan, accepted, rejected) in [(legacy, "/work", "/"), (whole, "/", "/work")] {
        let guest = |workspace| FakeGuest {
            history: Arc::new(Mutex::new(Vec::new())),
            manifest: Vec::new(),
            import_reply_lost: false,
            prepared: true,
            workspace,
        };
        assert!(
            plan.observe(&prepare, &mut guest(accepted))
                .unwrap()
                .is_some()
        );
        assert!(matches!(
            plan.observe(&prepare, &mut guest(rejected)),
            Err(JournalError::InvalidHostEvidence)
        ));
    }
}
