use super::*;
use sandproof_controller_service::application::branching::{
    BranchAccessIdentity, BranchAccessSelector, BranchControlAction, BranchControlRequest,
    BranchControlStatus, BranchProviderReply, BranchProviderRequest, BranchStartFailure,
};
use sandproof_controller_service::application::{
    ApplicationError, ControllerApplication, DataKind,
};
use sandproof_controller_service::application::{HostBranchBatchKey, HostBranchLimits};
use sandproof_protocol::lifecycle::AuthenticatedCenterContext;
use serde_json::{Value, json};

struct Fixture {
    dir: tempfile::TempDir,
    state: Arc<Mutex<local::State>>,
    app: Arc<ControllerApplication<local::TestHost>>,
    lifecycle: HostLifecycle<local::TestHost>,
    request: BranchControlRequest,
    context: AuthenticatedCenterContext,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(Mutex::new(local::state()));
        let app = Self::open(dir.path(), &state, true);
        let lifecycle = HostLifecycle::new(Arc::clone(&app));
        let create = local::request();
        let context = local::context();
        lifecycle
            .record_lifecycle(create.clone(), context.clone())
            .await
            .unwrap();
        lifecycle
            .advance(create.clone(), Some(local::template()), local::compute())
            .await
            .unwrap();
        let parent = local::access(&create);
        let (key, targets) = super::branch_data::branch_plan(&parent);
        Self {
            dir,
            state,
            app,
            lifecycle,
            request: BranchControlRequest {
                parent,
                operation: key.operation,
                batch: key.batch,
                targets: targets.to_vec(),
                action: BranchControlAction::Start {},
            },
            context,
        }
    }

    fn open(
        path: &std::path::Path,
        state: &Arc<Mutex<local::State>>,
        provision: bool,
    ) -> Arc<ControllerApplication<local::TestHost>> {
        let app = local::application(
            &path.join("db"),
            Arc::clone(state),
            Arc::new(local::TestClock(AtomicI64::new(10))),
            provision,
        );
        app.configure_host_branching(HostBranchLimits {
            max_batches: 2,
            max_branches_per_vm: 2,
        })
        .unwrap();
        app
    }

    fn restarted(self) -> Self {
        let Self {
            dir,
            state,
            app,
            lifecycle,
            request,
            context,
        } = self;
        drop(lifecycle);
        drop(app);
        let app = Self::open(dir.path(), &state, false);
        let lifecycle = HostLifecycle::new(Arc::clone(&app));
        Self {
            dir,
            state,
            app,
            lifecycle,
            request,
            context,
        }
    }

    fn route_open(&self, index: usize) -> bool {
        self.route_credential(index).is_some()
    }

    fn route_credential(&self, index: usize) -> Option<String> {
        let identity = BranchAccessIdentity {
            parent: self.request.parent.clone(),
            selector: BranchAccessSelector {
                operation: self.request.operation.clone(),
                batch: self.request.batch.clone(),
                branch: self.request.targets[index].sandbox.clone(),
            },
        };
        self.app
            .lifecycle_branch_data_authorization(&identity, &self.context, DataKind::FileRead)
            .ok()
            .map(|(_, credential)| credential)
    }

    fn assert_sibling_credential(&self, expected: &str) {
        assert!(
            self.route_credential(1)
                .is_some_and(|credential| credential == expected),
            "the sibling did not retain its original credential"
        );
    }

    fn release_first(&mut self) {
        self.request.action = BranchControlAction::Release {
            branch: Some(self.request.targets[0].sandbox.clone()),
        };
    }

    async fn exchange(
        &self,
        reply: impl FnOnce(Value) -> Result<Value, ApplicationError> + Send + 'static,
    ) -> Result<BranchControlStatus, sandproof_internal::ReceiveError> {
        let mut reply = Some(reply);
        self.lifecycle
            .drive_branch_control(
                self.request.clone(),
                self.context.clone(),
                |_, _| Ok(Some(())),
                move |(), request| match request {
                    BranchProviderRequest::Guest(bytes) => {
                        reply.take().unwrap()(serde_json::from_slice(bytes).unwrap()).map(|value| {
                            BranchProviderReply::Guest(serde_json::to_vec(&value).unwrap())
                        })
                    }
                    BranchProviderRequest::ConfirmParentExit(_) => {
                        Err(ApplicationError::OutcomeUnknown)
                    }
                },
            )
            .await
            .map(|reply| {
                assert_eq!(reply.original, self.request);
                reply.status
            })
    }
}

fn complete_ready() -> Value {
    json!({
        "batch_id": "batch", "status": "ready", "released": [],
        "branches": [
            {"branch_id": "first", "port": 31000},
            {"branch_id": "sibling", "port": 31001},
        ],
    })
}

fn partial_ready() -> Value {
    json!({
        "batch_id": "batch", "status": "ready", "released": ["first"],
        "branches": [{"branch_id": "sibling", "port": 31001}],
    })
}

#[tokio::test]
async fn exact_capacity_refusal_survives_reopen_without_restarting_work() {
    let fixture = Fixture::new().await;
    assert_eq!(
        fixture
            .exchange(|command| {
                assert_eq!(command["operation"], "start");
                Ok(json!({"batch_id": "old", "status": "never_started"}))
            })
            .await,
        Ok(BranchControlStatus::Pending {}),
    );
    let refusal = json!({"batch_id": "batch", "status": "never_started"});
    let original = refusal.clone();
    assert_eq!(
        fixture.exchange(move |_| Ok(original)).await,
        Ok(BranchControlStatus::Failed {
            reason: BranchStartFailure::GuestCapacity
        })
    );
    assert!(!fixture.route_open(0));
    let fixture = fixture.restarted();
    assert_eq!(
        fixture
            .exchange(move |command| {
                assert_eq!(command["operation"], "observe");
                Ok(refusal)
            })
            .await,
        Ok(BranchControlStatus::Failed {
            reason: BranchStartFailure::GuestCapacity
        })
    );
    assert!(!fixture.route_open(0));
}

#[tokio::test]
async fn observed_batch_loss_closes_both_original_routes() {
    let mut fixture = Fixture::new().await;
    assert_eq!(
        fixture.exchange(|_| Ok(complete_ready())).await,
        Ok(BranchControlStatus::Ready {})
    );
    assert!(fixture.route_open(0) && fixture.route_open(1));
    fixture.request.action = BranchControlAction::Observe {};
    assert_eq!(
        fixture
            .exchange(|_| Ok(json!({"batch_id": "batch", "status": "lost"})))
            .await,
        Ok(BranchControlStatus::Pending {})
    );
    assert_eq!(
        fixture
            .exchange(|_| Ok(json!({"batch_id": "batch", "status": "failed_clean"})))
            .await,
        Ok(BranchControlStatus::Failed {
            reason: BranchStartFailure::GuestSetupFailed
        })
    );
    assert!(!fixture.route_open(0) && !fixture.route_open(1));
}

#[tokio::test]
async fn native_branch_control_start_reuses_plan_and_requires_exact_ready() {
    let mut fixture = Fixture::new().await;
    let (sent, received) = oneshot::channel();
    assert_eq!(
        fixture
            .exchange(|command| {
                assert_eq!(command["operation"], "start");
                assert_eq!(command["plan"]["batch_id"], "batch");
                assert_eq!(command["plan"]["checkpoint_id"], "checkpoint");
                let first = command;
                let secret = first["plan"]["branches"][0]["access_token"]
                    .as_str()
                    .unwrap();
                assert_eq!(secret.len(), 64);
                assert_ne!(secret, first["plan"]["branches"][1]["access_token"]);
                sent.send(first).unwrap();
                Err(ApplicationError::OutcomeUnknown)
            })
            .await,
        Ok(BranchControlStatus::Pending {}),
    );
    assert!(!fixture.route_open(0));
    let original = received.await.unwrap();
    let port = fixture.request.targets[0].port;
    fixture.request.targets[0].port = 31_002.try_into().unwrap();
    assert_eq!(
        fixture
            .exchange(|_| panic!("a changed durable plan reached the guest"))
            .await,
        Err(sandproof_internal::ReceiveError::Unavailable),
    );
    fixture.request.targets[0].port = port;
    for invalid in [
        json!({"batch_id": "old", "status": "failed_clean"}),
        json!({"batch_id": "batch", "status": "rejected"}),
        json!({"batch_id": "batch", "status": "ready", "released": ["other"],
               "branches": [{"branch_id": "first", "port": 31000}]}),
        json!({"batch_id": "batch", "status": "ready", "released": [],
               "branches": [{"branch_id": "first", "port": 31001},
                            {"branch_id": "sibling", "port": 31000}]}),
        partial_ready(),
    ] {
        let original = original.clone();
        assert_eq!(
            fixture
                .exchange(move |command| {
                    assert_eq!(command, original);
                    Ok(invalid)
                })
                .await,
            Ok(BranchControlStatus::Pending {}),
        );
        assert!(!fixture.route_open(0));
    }
    assert_eq!(
        fixture.exchange(|_| Ok(complete_ready())).await,
        Ok(BranchControlStatus::Ready {}),
    );
    assert!(fixture.route_open(0) && fixture.route_open(1));
}

#[tokio::test]
async fn native_branch_control_release_fences_before_exchange_and_waits_for_census() {
    let mut fixture = Fixture::new().await;
    fixture.exchange(|_| Ok(complete_ready())).await.unwrap();
    let first_credential = fixture.route_credential(0).unwrap();
    let sibling_credential = fixture.route_credential(1).unwrap();
    fixture.release_first();
    let state = Arc::clone(&fixture.state);
    let app = Arc::clone(&fixture.app);
    let identity = BranchAccessIdentity {
        parent: fixture.request.parent.clone(),
        selector: BranchAccessSelector {
            operation: fixture.request.operation.clone(),
            batch: fixture.request.batch.clone(),
            branch: fixture.request.targets[0].sandbox.clone(),
        },
    };
    let context = fixture.context.clone();
    assert_eq!(
        fixture
            .exchange(move |command| {
                assert_eq!(command["operation"], "release");
                assert_eq!(command["branch_id"], "first");
                assert!(
                    app.lifecycle_branch_data_authorization(&identity, &context, DataKind::Exec)
                        .is_err()
                );
                state.lock().unwrap().live_branch_relay = Some(31_000);
                Ok(json!({"batch_id": "batch", "status": "lost"}))
            })
            .await,
        Ok(BranchControlStatus::CleaningUp {}),
    );
    assert!(!fixture.route_open(0) && fixture.route_open(1));
    assert_eq!(
        fixture.exchange(|_| Ok(complete_ready())).await,
        Ok(BranchControlStatus::CleaningUp {}),
    );
    assert_eq!(
        fixture.exchange(|_| Ok(partial_ready())).await,
        Err(sandproof_internal::ReceiveError::Unavailable),
    );
    let fixture =
        replay_fenced_release_after_restart(fixture, &first_credential, &sibling_credential).await;

    let mut fixture = fixture.restarted();
    assert!(!fixture.route_open(0) && !fixture.route_open(1));
    assert_committed_release_replays_without_native_provider(&fixture).await;
    fixture.request.action = BranchControlAction::Observe {};
    fixture
        .exchange(|command| {
            assert_eq!(
                command,
                json!({"operation": "observe", "batch_id": "batch"})
            );
            Ok(partial_ready())
        })
        .await
        .unwrap();
    assert!(!fixture.route_open(0));
    fixture.assert_sibling_credential(&sibling_credential);
}

async fn assert_committed_release_replays_without_native_provider(fixture: &Fixture) {
    assert_eq!(
        fixture
            .lifecycle
            .drive_branch_control(
                fixture.request.clone(),
                fixture.context.clone(),
                |_, _| panic!("a committed release must not reacquire its native provider"),
                |(), _| panic!("a committed release must not consult the guest")
            )
            .await
            .unwrap()
            .status,
        BranchControlStatus::Released {}
    );
    let mut changed = fixture.request.clone();
    changed.targets[0].port = 31_007.try_into().unwrap();
    assert_eq!(
        fixture
            .lifecycle
            .drive_branch_control(
                changed,
                fixture.context.clone(),
                |_, _| panic!("a changed original must not acquire a native provider"),
                |(), _| panic!("a changed original must not consult the guest")
            )
            .await,
        Err(sandproof_internal::ReceiveError::Unavailable)
    );
}

async fn replay_fenced_release_after_restart(
    fixture: Fixture,
    first_credential: &str,
    sibling_credential: &str,
) -> Fixture {
    // Reopen before the exact original relay exits. Guest release evidence
    // alone must not free the port when the original volatile pins disappear.
    let mut fixture = fixture.restarted();
    assert!(!fixture.route_open(0) && !fixture.route_open(1));
    fixture.request.action = BranchControlAction::Observe {};
    assert_eq!(
        fixture.exchange(|_| Ok(partial_ready())).await,
        Ok(BranchControlStatus::Pending {}),
    );
    assert!(!fixture.route_open(0));
    fixture.assert_sibling_credential(sibling_credential);

    let mut replacement_operation = fixture.request.operation.clone();
    replacement_operation.sequence = 11.try_into().unwrap();
    let mut replacement_batch = fixture.request.batch.clone();
    replacement_batch.batch = "replacement-batch".try_into().unwrap();
    let replacement = HostBranchBatchKey {
        operation: replacement_operation,
        batch: replacement_batch,
    };
    let mut targets = [fixture.request.targets[0].clone()];
    targets[0].sandbox = "replacement".try_into().unwrap();
    let reserve_replacement = |fixture: &Fixture| {
        fixture.app.reserve_host_branch_batch(
            &fixture.request.parent,
            &fixture.context,
            &replacement,
            &targets,
        )
    };
    assert_eq!(
        reserve_replacement(&fixture),
        Err(ApplicationError::NotFound)
    );

    fixture.release_first();
    assert_eq!(
        fixture
            .exchange(|command| {
                assert_eq!(
                    command,
                    json!({"operation": "release", "batch_id": "batch", "branch_id": "first"})
                );
                Ok(partial_ready())
            })
            .await,
        Err(sandproof_internal::ReceiveError::Unavailable),
    );
    assert_eq!(
        reserve_replacement(&fixture),
        Err(ApplicationError::NotFound)
    );

    // Only the sibling's relay remains live. Its port and credential must
    // survive retirement of the original branch and reservation of its port.
    fixture.state.lock().unwrap().live_branch_relay = Some(31_001);
    assert_eq!(
        fixture.exchange(|_| Ok(partial_ready())).await,
        Ok(BranchControlStatus::Released {}),
    );
    assert!(reserve_replacement(&fixture).is_ok());
    let new_plan = fixture
        .app
        .pending_host_branch_guest_plan(&fixture.request.parent, &fixture.context, &replacement)
        .unwrap();
    let reissued_original = new_plan[0].token() == first_credential;
    assert!(!reissued_original, "retired credential was issued again");
    assert!(!fixture.route_open(0));
    fixture.assert_sibling_credential(sibling_credential);
    fixture
}

#[tokio::test]
async fn native_branch_control_fails_only_after_original_cleanup_or_exact_pin_refusal() {
    let mut fixture = Fixture::new().await;
    let reply = fixture
        .lifecycle
        .drive_branch_control(
            fixture.request.clone(),
            fixture.context.clone(),
            |_, _| Ok(None::<()>),
            |(), _| panic!("a rejected checkpoint must never reach guest control"),
        )
        .await
        .unwrap();
    assert_eq!(
        reply.status,
        BranchControlStatus::Failed {
            reason: BranchStartFailure::CheckpointUnavailable,
        },
    );
    let key = HostBranchBatchKey {
        operation: fixture.request.operation.clone(),
        batch: fixture.request.batch.clone(),
    };
    assert!(
        fixture
            .app
            .pending_host_branch_guest_plan(&fixture.request.parent, &fixture.context, &key)
            .is_err()
    );

    fixture.state.lock().unwrap().live_branch_relay = Some(31_001);
    assert_eq!(
        fixture
            .exchange(|_| Ok(json!({"batch_id": "batch", "status": "failed_clean"})))
            .await,
        Err(sandproof_internal::ReceiveError::Unavailable),
    );
    fixture.state.lock().unwrap().live_branch_relay = None;
    assert_eq!(
        fixture
            .exchange(|command| {
                assert_eq!(command["operation"], "observe");
                Ok(json!({"batch_id": "batch", "status": "failed_clean"}))
            })
            .await,
        Ok(BranchControlStatus::Failed {
            reason: BranchStartFailure::GuestSetupFailed,
        }),
    );

    // Cleanup can race ahead of any Start receipt. Only the original guest's
    // durable terminal tombstone settles the newly reserved local batch.
    fixture.request.operation.sequence = 10.try_into().unwrap();
    fixture.request.batch.batch = "early-close".try_into().unwrap();
    fixture.request.targets[0].sandbox = "new-first".try_into().unwrap();
    fixture.request.targets[1].sandbox = "new-sibling".try_into().unwrap();
    fixture.request.action = BranchControlAction::Release { branch: None };
    assert_eq!(
        fixture
            .exchange(|command| {
                assert_eq!(
                    command,
                    json!({"operation": "release", "batch_id": "early-close"})
                );
                Ok(json!({"batch_id": "early-close", "status": "released"}))
            })
            .await,
        Ok(BranchControlStatus::Released {}),
    );
    fixture.request.action = BranchControlAction::Start {};
    assert_eq!(
        fixture
            .exchange(|command| {
                assert_eq!(
                    command,
                    json!({"operation": "observe", "batch_id": "early-close"})
                );
                Ok(json!({"batch_id": "early-close", "status": "released"}))
            })
            .await,
        Ok(BranchControlStatus::Pending {}),
    );
}

#[tokio::test]
async fn exact_parent_exit_fences_original_native_routes_without_releasing_capacity() {
    let mut fixture = Fixture::new().await;
    assert_eq!(
        fixture.exchange(|_| Ok(complete_ready())).await,
        Ok(BranchControlStatus::Ready {})
    );
    fixture.request.action = BranchControlAction::Observe {};
    assert_eq!(
        fixture
            .exchange(|_| Err(ApplicationError::OutcomeUnknown))
            .await,
        Ok(BranchControlStatus::Pending {}),
    );
    assert!(fixture.route_open(0) && fixture.route_open(1));

    let key = HostBranchBatchKey {
        operation: fixture.request.operation.clone(),
        batch: fixture.request.batch.clone(),
    };
    assert_reused_parent_pid_refused(&fixture, &key);
    assert!(fixture.route_open(0) && fixture.route_open(1));

    let exact = fixture
        .lifecycle
        .drive_branch_control(
            fixture.request.clone(),
            fixture.context.clone(),
            |_, _| Ok(Some(())),
            |(), request| match request {
                BranchProviderRequest::Guest(_) => Err(ApplicationError::OutcomeUnknown),
                BranchProviderRequest::ConfirmParentExit(source) => {
                    assert!(
                        source.pid != 0
                            && source.start_time_ticks != 0
                            && !source.boot_id.is_empty()
                    );
                    Ok(BranchProviderReply::ParentExited)
                }
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        exact.status,
        BranchControlStatus::ParentExited { .. }
    ));
    assert!(!fixture.route_open(0) && !fixture.route_open(1));

    let durable = fixture.restarted();
    let reply = durable
        .lifecycle
        .drive_branch_control(
            durable.request.clone(),
            durable.context.clone(),
            |_, _| Ok(Some(())),
            |(), _| panic!("persisted exit evidence must replay without invoking the provider"),
        )
        .await
        .unwrap();
    assert_eq!(reply, exact);
    assert!(
        durable
            .app
            .change_host_branch_close(
                &durable.request.parent,
                &durable.context,
                &key,
                sandproof_controller_service::application::HostBranchClose::ConfirmGone(None),
            )
            .is_err()
    );
    let mut successor = key;
    successor.operation.sequence = 11.try_into().unwrap();
    successor.batch.batch = "new-batch".try_into().unwrap();
    let mut target = durable.request.targets[0].clone();
    target.sandbox = "new-branch".try_into().unwrap();
    target.port = 31_002.try_into().unwrap();
    assert_eq!(
        durable.app.reserve_host_branch_batch(
            &durable.request.parent,
            &durable.context,
            &successor,
            &[target],
        ),
        Err(ApplicationError::NotFound)
    );
}

fn assert_reused_parent_pid_refused(fixture: &Fixture, key: &HostBranchBatchKey) {
    let (control, _) = fixture
        .app
        .prepare_host_branch_control(
            &fixture.request.parent,
            &fixture.context,
            key,
            &fixture.request.targets,
            false,
            |_, _| Ok(Some(())),
        )
        .unwrap()
        .unwrap();
    let mut reused_pid = fixture
        .app
        .host_branch_exit_source(&control, &fixture.request, &fixture.context)
        .unwrap();
    reused_pid.start_time_ticks = reused_pid.start_time_ticks.checked_add(1).unwrap();
    assert_eq!(
        fixture.app.fence_exited_host_branch_parent(
            &control,
            &fixture.request,
            &fixture.context,
            &reused_pid,
        ),
        Err(ApplicationError::OutcomeUnknown),
    );
}

#[cfg(unix)]
fn checkpoint_stream_plan(
    parent: &sandproof_protocol::lifecycle::LifecycleAccessIdentity,
    operation: sandproof_protocol::lifecycle::OperationKey,
) -> sandproof_controller_service::HostCheckpointMaterialPlan {
    use sandproof_controller_service::{
        CheckpointMaterialFile, CheckpointMaterialKind, CheckpointMaterialSource,
        CheckpointMaterialTarget, HostCheckpointMaterialPlan,
    };
    use sandproof_protocol::lifecycle::ContentDigest;
    use std::num::NonZeroU64;
    let digest = ContentDigest::from_sha256([
        45, 113, 22, 66, 183, 38, 176, 68, 1, 98, 124, 169, 251, 172, 50, 245, 200, 83, 15, 177,
        144, 60, 196, 219, 2, 37, 135, 23, 146, 26, 72, 129,
    ]);
    HostCheckpointMaterialPlan {
        operation,
        accepted_request: b"authenticated capture fixture".to_vec(),
        checkpoint: "checkpoint".try_into().unwrap(),
        source: CheckpointMaterialSource {
            node: parent.node.clone(),
            session: parent.session.clone(),
            target: CheckpointMaterialTarget::Root,
            incarnation: parent.incarnation,
            generation: NonZeroU64::MIN,
            capture: 1_u64.try_into().unwrap(),
            writer: "original-worker".try_into().unwrap(),
        },
        template_revision: local::template().revision,
        template: digest,
        scope: "workspace".try_into().unwrap(),
        tool: digest,
        whole_root_material: None,
        logical_parent: None,
        physical_parents: vec![],
        files: [
            ("image", CheckpointMaterialKind::ProcessImage),
            ("layer", CheckpointMaterialKind::FileLayer),
        ]
        .into_iter()
        .map(|(name, kind)| CheckpointMaterialFile {
            name: name.try_into().unwrap(),
            kind,
            bytes: NonZeroU64::MIN,
            sha256: digest,
        })
        .collect(),
    }
}

#[cfg(unix)]
fn checkpoint_export_fixture(
    plan: sandproof_controller_service::HostCheckpointMaterialPlan,
) -> impl FnMut(
    usize,
    &sandproof_controller_service::CheckpointMaterialFile,
) -> Result<std::io::Cursor<[u8; 1]>, sandproof_controller_service::JournalError> {
    use sandproof_host_service::checkpoint_material::{export_guest_request, verify_guest_export};
    let session = plan.source.session.as_protocol_id();
    let capture = json!({
        "kind": "capture", "checkpoint_id": plan.checkpoint,
        "operation_id": plan.source.writer, "scope": plan.scope,
        "runtime_id": "exact-vm", "generation": 3, "max_material_bytes": 2,
        "target": {"session_id": session, "kind": "session", "target_id": session,
            "generation": plan.source.generation},
    });
    move |ordinal, file| {
        let request: Value =
            serde_json::from_slice(&export_guest_request(&plan, &capture, ordinal)?)?;
        assert_eq!(request["operation"], "checkpoint_material_read");
        assert_eq!(request["ordinal"], ordinal);
        let wrong = json!({"status":"stream","plan":capture,"ordinal":ordinal+1,"file":file});
        assert!(
            verify_guest_export(&serde_json::to_vec(&wrong)?, &capture, ordinal, file).is_err()
        );
        let correct = json!({"status":"stream","plan":capture,"ordinal":ordinal,"file":file});
        verify_guest_export(&serde_json::to_vec(&correct)?, &capture, ordinal, file)?;
        Ok(std::io::Cursor::new(*b"x"))
    }
}

#[cfg(unix)]
fn checkpoint_import_fixture(
    materials: &mut [sandproof_controller_service::CheckpointReadMaterial],
) -> Result<Vec<u8>, sandproof_controller_service::JournalError> {
    use sandproof_host_service::checkpoint_material::{import_guest_request, verify_guest_import};
    use std::fmt::Write as _;
    let material = &mut materials[0];
    let raw_digest = material.plan().manifest_sha256()?;
    let mut digest = String::new();
    for byte in raw_digest.as_bytes() {
        write!(digest, "{byte:02x}").unwrap();
    }
    let prepare = json!({"kind": "prepare", "checkpoint_id": "checkpoint", "scope": "workspace", "material_sha256": digest});
    let command: Value = serde_json::from_slice(&import_guest_request(material, &prepare)?)?;
    assert_eq!(command["version"], 2);
    assert_eq!(
        command["original_operation"],
        json!(material.plan().operation)
    );
    assert_eq!(command["original_source"], json!(material.plan().source));
    let manifest = serde_json::to_vec(material.plan())?;
    let ack = serde_json::to_vec(&json!({"status":"imported","plan":prepare}))?;
    let transfer = |source: &mut sandproof_controller_service::CheckpointReadMaterial| {
        framed_checkpoint_import(source, &manifest, raw_digest, &ack)
    };
    // The reader may be borrowed for more than one candidate in a fork.
    let (bytes, reply) = transfer(material)?;
    assert_eq!(transfer(material)?, (bytes.clone(), reply.clone()));
    verify_guest_import(&reply, &prepare)?;
    Ok(bytes)
}

#[cfg(unix)]
fn framed_checkpoint_import(
    source: &mut sandproof_controller_service::CheckpointReadMaterial,
    manifest: &[u8],
    raw_digest: sandproof_protocol::lifecycle::ContentDigest,
    ack: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), sandproof_controller_service::JournalError> {
    use sandproof_host_service::checkpoint_material::write_guest_import;
    use std::{
        io::{ErrorKind, Read as _, Write as _},
        os::unix::net::UnixStream,
        time::Duration,
    };
    let (mut host, mut guest) = UnixStream::pair()?;
    for stream in [&host, &guest] {
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    }
    std::thread::scope(|scope| {
        let task = scope.spawn(|| {
            let mut prefix = [0; 4];
            guest.read_exact(&mut prefix).unwrap();
            assert_eq!(u32::from_be_bytes(prefix) as usize, manifest.len());
            let mut received = vec![0; manifest.len()];
            guest.read_exact(&mut received).unwrap();
            assert_eq!(received, manifest);
            let mut bytes = [0; 2];
            guest.read_exact(&mut bytes).unwrap();
            let mut end = [0; 40];
            guest.read_exact(&mut end).unwrap();
            assert_eq!(&end[..8], b"SPC-END\0");
            assert_eq!(&end[8..], raw_digest.as_bytes());
            guest.set_nonblocking(true).unwrap();
            assert_eq!(
                guest.read(&mut [0]).unwrap_err().kind(),
                ErrorKind::WouldBlock
            );
            guest.set_nonblocking(false).unwrap();
            guest.write_all(ack).unwrap();
            bytes.to_vec()
        });
        write_guest_import(source, &mut host)?;
        let mut reply = vec![0; ack.len()];
        host.read_exact(&mut reply)?;
        Ok((task.join().unwrap(), reply))
    })
}

#[cfg(unix)]
#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "observe one protected capture and read through material transfer"
)]
async fn protected_checkpoint_streams_bind_active_parent_and_restore_bytes() {
    use sandproof_controller_service::{
        HostCheckpointMaterialLimits, HostCheckpointMaterialReservation,
        HostCheckpointMaterialStatus,
    };
    use sandproof_host_service::checkpoint_material::historical_fork_reader_work;
    use sandproof_protocol::checkpoint::{TargetExecution, TargetId, host::ForkReadIntent};
    use std::os::unix::fs::DirBuilderExt;
    let fixture = Fixture::new().await;
    let material = fixture.dir.path().canonicalize().unwrap().join("material");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&material)
        .unwrap();
    fixture
        .app
        .configure_checkpoint_materials(
            &material,
            HostCheckpointMaterialLimits {
                max_checkpoints: 2,
                max_bytes: 1024,
            },
        )
        .unwrap();
    let parent = &fixture.request.parent;
    let mut operation = fixture.request.operation.clone();
    operation.sequence = 15_u64.try_into().unwrap();
    let plan = checkpoint_stream_plan(parent, operation.clone());
    let mut stale = plan.clone();
    stale.source.incarnation = parent.incarnation.checked_next().unwrap();
    assert!(matches!(
        fixture
            .lifecycle
            .reserve_checkpoint_materials(
                fixture.context.clone(),
                parent.clone(),
                material.clone(),
                stale
            )
            .await,
        Err(ApplicationError::Conflict),
    ));
    assert_eq!(
        fixture
            .lifecycle
            .reserve_checkpoint_materials(
                fixture.context.clone(),
                parent.clone(),
                material.clone(),
                plan.clone()
            )
            .await
            .unwrap(),
        HostCheckpointMaterialReservation::Accepted,
    );
    let receipt = fixture
        .lifecycle
        .receive_checkpoint_materials(
            fixture.context.clone(),
            parent.clone(),
            material.clone(),
            plan.clone(),
            checkpoint_export_fixture(plan.clone()),
        )
        .await
        .unwrap();
    assert_eq!(
        fixture
            .lifecycle
            .reconcile_checkpoint_materials(fixture.context.clone(), material.clone(), plan.clone())
            .await
            .unwrap(),
        Some(HostCheckpointMaterialStatus::Adopted(Box::new(
            receipt.clone()
        ))),
    );
    operation.sequence = 16_u64.try_into().unwrap();
    let read = ForkReadIntent {
        reader: operation,
        node: parent.node.clone(),
        checkpoint: receipt.checkpoint.as_str().try_into().unwrap(),
        manifest: receipt.manifest_sha256,
        adoption: receipt.digest().unwrap(),
        captured: TargetExecution {
            session: receipt.source.session.clone(),
            target: TargetId::Original {
                session: receipt.source.session.clone(),
            },
            incarnation: receipt.source.incarnation,
            generation: receipt.source.generation,
        },
        template_revision: plan.template_revision,
        scope: plan.scope,
        destination: parent.clone(),
    };
    let mut bad = read.clone();
    bad.captured.incarnation = bad.captured.incarnation.checked_next().unwrap();
    assert!(
        fixture
            .lifecycle
            .with_historical_fork_reader::<()>(
                fixture.context.clone(),
                material.clone(),
                bad,
                |_| panic!("wrong source cannot transfer")
            )
            .await
            .is_err()
    );
    let bytes = fixture
        .lifecycle
        .with_historical_fork_reader(
            fixture.context.clone(),
            material.clone(),
            read.clone(),
            |material| checkpoint_import_fixture(std::slice::from_mut(material)),
        )
        .await
        .unwrap();
    let reader = historical_fork_reader_work(&read).unwrap();
    assert_eq!(bytes, b"xx");
    fixture
        .lifecycle
        .finish_checkpoint_reader(fixture.context.clone(), material.clone(), reader)
        .await
        .unwrap();
    let fixture = exercise_historical_preparation(fixture, material.clone(), read.clone()).await;
    exercise_historical_activation(fixture, material, read).await;
}

#[cfg(unix)]
async fn exercise_historical_preparation(
    mut fixture: Fixture,
    material: std::path::PathBuf,
    mut read: sandproof_protocol::checkpoint::host::ForkReadIntent,
) -> Fixture {
    use sandproof_controller_service::application::branching::historical::{
        HistoricalPrepareCall, HistoricalPrepareResult,
    };
    use sandproof_host_service::HistoricalPrepareBinding;

    let sandproof_protocol::lifecycle::LifecycleOperation::Create { create, .. } =
        local::request().request.operation
    else {
        unreachable!()
    };
    read.reader = fixture.request.operation.clone();
    fixture.request.targets[0].sandbox = "branch-first".try_into().unwrap();
    fixture.request.targets[1].sandbox = "branch-second".try_into().unwrap();
    let descriptor =
        sandproof_protocol::lifecycle::ContentDigest::from_sha256(create.template_digest);
    let generation = fixture
        .lifecycle
        .historical_fork_carrier(fixture.context.clone(), read.clone(), descriptor)
        .await
        .unwrap()
        .generation()
        .try_into()
        .unwrap();
    let trace = Arc::new(Mutex::new(Vec::new()));
    let drive = |action, lose_discard| {
        let mut branches = fixture.request.clone();
        branches.action = action;
        let trace = Arc::clone(&trace);
        fixture.lifecycle.prepare_historical_fork(
            fixture.context.clone(),
            HistoricalPrepareCall {
                branches,
                material: read.clone(),
                original_prepare: sandproof_protocol::lifecycle::ContentDigest::from_sha256(
                    [7; 32],
                ),
                selected: Vec::new(),
            },
            material.clone(),
            HistoricalPrepareBinding {
                runtime: "boot".try_into().unwrap(),
                runtime_generation: generation,
                descriptor,
                max_material_bytes: 1024_u64.try_into().unwrap(),
            },
            move |_, _| {
                Ok(Some(PartialHistoricalGuest {
                    trace,
                    generation,
                    lose_discard,
                }))
            },
        )
    };
    let prepared = drive(BranchControlAction::Start {}, false).await.unwrap();
    assert!(matches!(
        prepared.result,
        HistoricalPrepareResult::Unavailable { ordinal: 1, .. }
    ));
    assert!(!fixture.route_open(0));
    assert!(!fixture.route_open(1));

    let cleanup = BranchControlAction::Release { branch: None };
    assert_eq!(
        drive(cleanup.clone(), true).await.unwrap().result,
        HistoricalPrepareResult::Pending {},
    );
    assert!(matches!(
        drive(cleanup, false).await.unwrap().result,
        HistoricalPrepareResult::Discarded { receipts, reader }
            if receipts.len() == 2 && reader.operation == read.reader
    ));
    assert_eq!(
        *trace.lock().unwrap(),
        [
            "import/branch-first",
            "checkpoint_prepare/branch-first",
            "import/branch-second",
            "checkpoint_prepare/branch-second",
            "checkpoint_discard/branch-first",
            "checkpoint_discard/branch-second",
            "checkpoint_discard/branch-first",
            "checkpoint_discard/branch-second",
        ]
    );
    fixture
}

#[cfg(unix)]
async fn exercise_historical_activation(
    mut fixture: Fixture,
    material: std::path::PathBuf,
    mut read: sandproof_protocol::checkpoint::host::ForkReadIntent,
) {
    use sandproof_controller_service::application::branching::historical::{
        HistoricalPrepareCall, HistoricalPrepareResult,
    };
    use sandproof_host_service::HistoricalPrepareBinding;
    use sandproof_protocol::lifecycle::ContentDigest;

    let mut creation = local::request();
    let descriptor = ContentDigest::from_sha256(local::create_mut(&mut creation).template_digest);
    fixture.request.operation.sequence = 17_u64.try_into().unwrap();
    fixture.request.batch.batch = "historical-live".try_into().unwrap();
    fixture.request.targets[0].sandbox = "branch-live-first".try_into().unwrap();
    fixture.request.targets[1].sandbox = "branch-live-second".try_into().unwrap();
    read.reader = fixture.request.operation.clone();
    let generation = fixture
        .lifecycle
        .historical_fork_carrier(fixture.context.clone(), read.clone(), descriptor)
        .await
        .unwrap()
        .generation()
        .try_into()
        .unwrap();
    let credentials = Arc::new(Mutex::new(Vec::new()));
    let drive = |selected| {
        let branches = fixture.request.clone();
        let credentials = Arc::clone(&credentials);
        let expected = branches.targets.clone();
        fixture.lifecycle.prepare_historical_fork(
            fixture.context.clone(),
            HistoricalPrepareCall {
                branches,
                material: read.clone(),
                original_prepare: ContentDigest::from_sha256([8; 32]),
                selected,
            },
            material.clone(),
            HistoricalPrepareBinding {
                runtime: "boot".try_into().unwrap(),
                runtime_generation: generation,
                descriptor,
                max_material_bytes: 1024_u64.try_into().unwrap(),
            },
            move |_, _| {
                Ok(Some(ActivationGuest {
                    expected,
                    credentials,
                }))
            },
        )
    };
    let HistoricalPrepareResult::Prepared { receipts } = drive(Vec::new()).await.unwrap().result
    else {
        panic!("missing original preparations")
    };
    assert!(!fixture.route_open(0));
    assert!(!fixture.route_open(1));
    let routed = drive(receipts.clone()).await.unwrap();
    assert!(
        matches!(&routed.result, HistoricalPrepareResult::Routed { registrations, reader }
        if registrations.len() == 2 && reader.operation == read.reader)
    );
    for (index, secret) in credentials.lock().unwrap().iter().enumerate() {
        assert_eq!(fixture.route_credential(index).as_ref(), Some(secret));
    }
    assert_eq!(credentials.lock().unwrap().len(), 2);
    assert_eq!(drive(receipts).await.unwrap(), routed);
    assert_eq!(credentials.lock().unwrap().len(), 2);
}

#[cfg(unix)]
struct ActivationGuest {
    expected: Vec<sandproof_controller_service::application::branching::BranchTarget>,
    credentials: Arc<Mutex<Vec<String>>>,
}

#[cfg(unix)]
impl sandproof_host_service::HistoricalPrepareGuest for ActivationGuest {
    fn exchange(
        &self,
        bytes: &[u8],
    ) -> Result<Vec<u8>, sandproof_controller_service::JournalError> {
        let command: Value = serde_json::from_slice(bytes)?;
        let plan = &command["plan"];
        let reply = match command["operation"].as_str().unwrap() {
            "checkpoint_prepare" => json!({
                "version": 1, "plan": plan, "status": "prepared",
                "receipt": {
                    "material_sha256": plan["material_sha256"], "workspace": "/work",
                    "process": {"pid": 2, "start_ticks": 1, "pid_namespace": 1},
                    "keeper": {"pid": 3, "start_ticks": 1, "pid_namespace": 1},
                    "scope": {"device": 1, "inode": 2}, "material_occupancy": [],
                },
            }),
            "checkpoint_fork_route" => {
                if let Some(token) = command["access_token"].as_str() {
                    self.credentials.lock().unwrap().push(token.to_owned());
                }
                json!({
                    "version": 1, "original": command["original"], "status": "routed",
                    "listener": {"pid": 4, "start_ticks": 1, "pid_namespace": 1},
                })
            }
            "observe" => {
                let branches: Vec<_> = self
                    .expected
                    .iter()
                    .map(|target| json!({"branch_id": target.sandbox, "port":target.port}))
                    .collect();
                json!({"status":"ready", "batch_id":command["batch_id"], "branches":branches,"released":[]})
            }
            _ => panic!("unexpected historical activation command"),
        };
        Ok(serde_json::to_vec(&reply)?)
    }

    fn import(
        &self,
        material: &mut sandproof_controller_service::CheckpointReadMaterial,
        _plan: &Value,
    ) -> Result<(), sandproof_controller_service::JournalError> {
        assert_eq!(
            checkpoint_import_fixture(std::slice::from_mut(material))?,
            b"xx"
        );
        Ok(())
    }
}

#[cfg(unix)]
struct PartialHistoricalGuest {
    trace: Arc<Mutex<Vec<String>>>,
    generation: std::num::NonZeroU64,
    lose_discard: bool,
}

#[cfg(unix)]
impl sandproof_host_service::HistoricalPrepareGuest for PartialHistoricalGuest {
    fn exchange(
        &self,
        bytes: &[u8],
    ) -> Result<Vec<u8>, sandproof_controller_service::JournalError> {
        let command: Value = serde_json::from_slice(bytes)?;
        let plan = &command["plan"];
        assert_eq!(plan["generation"].as_u64(), Some(self.generation.get()));
        let branch = plan["candidate_id"].as_str().unwrap();
        let operation = command["operation"].as_str().unwrap();
        self.trace
            .lock()
            .unwrap()
            .push(format!("{operation}/{branch}"));
        let reply = match (operation, branch) {
            ("checkpoint_prepare", "branch-first") => json!({
                "version": 1, "plan": plan, "status": "prepared",
                "receipt": {
                    "material_sha256": plan["material_sha256"], "workspace": "/work",
                    "process": {"pid": 2, "start_ticks": 1, "pid_namespace": 1},
                    "keeper": {"pid": 3, "start_ticks": 1, "pid_namespace": 1},
                    "scope": {"device": 1, "inode": 2}, "material_occupancy": [],
                },
            }),
            ("checkpoint_prepare", "branch-second") => json!({
                "version": 1, "plan": plan, "status": "unavailable",
            }),
            ("checkpoint_discard", "branch-first") if self.lose_discard => {
                return Err(sandproof_controller_service::JournalError::UnresolvedAction);
            }
            ("checkpoint_discard", _) => json!({"version": 1, "plan": plan, "status": "discarded"}),
            _ => panic!("unexpected historical work"),
        };
        Ok(serde_json::to_vec(&reply)?)
    }

    fn import(
        &self,
        material: &mut sandproof_controller_service::CheckpointReadMaterial,
        plan: &Value,
    ) -> Result<(), sandproof_controller_service::JournalError> {
        let branch = plan["candidate_id"].as_str().unwrap();
        self.trace.lock().unwrap().push(format!("import/{branch}"));
        assert_eq!(
            checkpoint_import_fixture(std::slice::from_mut(material))?,
            b"xx"
        );
        Ok(())
    }
}

mod checkpoint_save {
    use super::*;
    use sandproof_controller_service::{
        HostCheckpointMaterialLimits, HostCheckpointMaterialStatus, JournalError,
    };
    use sandproof_host_service::{CheckpointGuestBinding, CheckpointGuestPort};
    use sandproof_protocol::{
        checkpoint::{
            Action, Request, TargetExecution, TargetId, TargetPrecondition,
            host::{SaveDispatch, SaveIntent, WHOLE_ROOT_SCOPE},
        },
        lifecycle::ContentDigest,
    };
    use std::{
        fmt::Write as _,
        fs::DirBuilder,
        io::Write,
        os::unix::{fs::DirBuilderExt, net::UnixStream},
        sync::atomic::{AtomicUsize, Ordering},
    };

    const ARTIFACTS: [(&str, &str, &[u8], &str); 2] = [
        (
            "process",
            "process_image",
            b"process-image",
            "b490ad9bfb6e01ea4d2c669ab7dc0564e86fc49e0eb60bc2eaf62c42ef79814d",
        ),
        (
            "layer-00",
            "file_layer",
            b"file-layer",
            "a90c059919b4a33bbc7bb75ae0d962a964e027a0b111c35c6b57f3f6147bed7a",
        ),
    ];

    fn file(ordinal: usize) -> Value {
        let (name, kind, bytes, hash) = ARTIFACTS[ordinal];
        let digest: [u8; 32] =
            std::array::from_fn(|i| u8::from_str_radix(&hash[i * 2..i * 2 + 2], 16).unwrap());
        json!({"name":name,"kind":kind,"bytes":bytes.len(),"sha256":digest})
    }

    struct Guest {
        calls: Arc<AtomicUsize>,
        app: Arc<ControllerApplication<local::TestHost>>,
        context: AuthenticatedCenterContext,
        dispatch: SaveDispatch,
        root: std::path::PathBuf,
        retirement: Arc<Mutex<Option<Value>>>,
    }
    impl CheckpointGuestPort for Guest {
        type Stream = UnixStream;

        fn capture(&self, request: &[u8]) -> Result<Vec<u8>, ApplicationError> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            let request: Value = serde_json::from_slice(request).unwrap();
            assert_eq!(request["plan"]["max_material_bytes"], 128);
            assert_eq!(request["plan"]["generation"], 1);
            if request["operation"] == "checkpoint_capture_retire" {
                return self.retire(&request, call);
            }
            if call == 0 {
                assert_eq!(request["operation"], "checkpoint_capture");
                return Err(ApplicationError::OutcomeUnknown);
            }
            assert!((1..=2).contains(&call));
            assert_eq!(request["operation"], "checkpoint_observe");
            let mut process = file(0);
            let whole = self.dispatch.intent.scope.as_str() == WHOLE_ROOT_SCOPE;
            if call == 1 && !whole {
                process["name"] = json!("wrong");
            }
            let workspace = if whole && call == 2 { "/" } else { "/work" };
            Ok(serde_json::to_vec(&json!({
                "version":1, "status":"captured", "plan":request["plan"],
                "receipt":{"checkpoint_id":request["plan"]["checkpoint_id"],"workspace":workspace,"files":[process,file(1)]},
            })).unwrap())
        }

        fn open_material(&self, request: &[u8]) -> Result<(Vec<u8>, Self::Stream), JournalError> {
            let request: Value = serde_json::from_slice(request)?;
            assert_eq!(request["operation"], "checkpoint_material_read");
            let ordinal = usize::try_from(request["ordinal"].as_u64().unwrap()).unwrap();
            assert_eq!(self.calls.fetch_add(1, Ordering::SeqCst), ordinal + 3);
            let (mut source, target) = UnixStream::pair()?;
            source.write_all(ARTIFACTS[ordinal].2)?;
            source.shutdown(std::net::Shutdown::Write)?;
            let reply = serde_json::to_vec(&json!({
                "status":"stream","plan":request["plan"],"ordinal":ordinal,"file":file(ordinal),
            }))?;
            Ok((reply, target))
        }
    }

    impl Guest {
        fn retire(&self, request: &Value, call: usize) -> Result<Vec<u8>, ApplicationError> {
            let plan = self
                .app
                .checkpoint_capture_plan(&self.context, &self.dispatch, &self.root)
                .unwrap()
                .unwrap();
            let Some(HostCheckpointMaterialStatus::Adopted(adopted)) = self
                .app
                .reconcile_checkpoint_materials(&self.context, &self.root, &plan)
                .unwrap()
            else {
                panic!("retirement preceded durable adoption");
            };
            assert_eq!(request["adoption"]["files"], json!([file(0), file(1)]));
            let mut manifest = String::with_capacity(64);
            for byte in adopted.manifest_sha256.as_bytes() {
                write!(manifest, "{byte:02x}").unwrap();
            }
            assert_eq!(request["adoption"]["manifest_sha256"], manifest);
            let mut original = self.retirement.lock().unwrap();
            assert_eq!(original.get_or_insert_with(|| request.clone()), request);
            let mut reply = json!({"version":1, "status":"retired", "plan":request["plan"],
                "adoption":request["adoption"]});
            match call {
                5 => return Err(ApplicationError::OutcomeUnknown),
                6 => reply["status"] = json!("unknown"),
                7 => reply["adoption"]["manifest_sha256"] = json!("00".repeat(32)),
                8 => {}
                _ => panic!("unexpected staging retirement"),
            }
            Ok(serde_json::to_vec(&reply).unwrap())
        }
    }

    fn dispatch(fixture: &Fixture, scope: &str) -> SaveDispatch {
        let parent = fixture.request.parent.clone();
        let mut operation = fixture.request.operation.clone();
        operation.sequence = 8.try_into().unwrap();
        SaveDispatch {
            source_route: None,
            intent: SaveIntent {
                node: parent.node.clone(),
                checkpoint: "cp-host-streams".try_into().unwrap(),
                template_revision: local::template().revision,
                scope: scope.try_into().unwrap(),
                storage_bytes: 128.try_into().unwrap(),
                lifecycle_version: parent.accepted_version,
                checkpoint_expires_at_ms: 999,
                physical_parents: Vec::new(),
                request: Request {
                    protocol_version: 1,
                    window: operation.window,
                    sequence: operation.sequence,
                    action: Action::Checkpoint {
                        expected: TargetPrecondition {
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
                        retention_ms: None,
                    },
                },
                operation,
            },
            parent,
        }
    }

    fn prepare(
        fixture: &Fixture,
        dispatch: &SaveDispatch,
        root: &std::path::Path,
        invoke: Arc<AtomicUsize>,
        retirement: Arc<Mutex<Option<Value>>>,
    ) -> impl FnOnce(
        &local::TestHost,
        &sandproof_controller_service::application::HostBranchParent,
    ) -> Result<(Guest, CheckpointGuestBinding), ApplicationError>
    + Send
    + 'static {
        let scope = dispatch.intent.scope.clone();
        let template = if scope.as_str() == WHOLE_ROOT_SCOPE {
            ContentDigest::from_sha256(local::template().digest)
        } else {
            ContentDigest::from_sha256([1; 32])
        };
        let guest = Guest {
            calls: invoke,
            app: Arc::clone(&fixture.app),
            context: fixture.context.clone(),
            dispatch: dispatch.clone(),
            root: root.to_owned(),
            retirement,
        };
        move |_: &local::TestHost,
              parent: &sandproof_controller_service::application::HostBranchParent| {
            Ok((
                guest,
                CheckpointGuestBinding {
                    revision: local::template().revision,
                    scope,
                    template,
                    tool: ContentDigest::from_sha256([2; 32]),
                    runtime: "vm-runtime".try_into().unwrap(),
                    generation: parent.generation().try_into().unwrap(),
                },
            ))
        }
    }

    fn material_root(fixture: &Fixture) -> std::path::PathBuf {
        let root = fixture
            .dir
            .path()
            .canonicalize()
            .unwrap()
            .join("checkpoints");
        DirBuilder::new().mode(0o700).create(&root).unwrap();
        fixture
            .app
            .configure_checkpoint_materials(
                &root,
                HostCheckpointMaterialLimits {
                    max_checkpoints: 2,
                    max_bytes: 256,
                },
            )
            .unwrap();
        root
    }

    #[tokio::test]
    async fn host_capture_retires_staging_only_after_adoption_and_reconciles_original_key() {
        exercise_capture("workspace").await;
    }

    #[tokio::test]
    async fn whole_root_capture_binds_version_and_replays_the_durable_receipt() {
        exercise_capture(WHOLE_ROOT_SCOPE).await;
    }

    #[allow(
        clippy::too_many_lines,
        reason = "trace one original physical capture through lost retirement, reopen and Destroy"
    )]
    async fn exercise_capture(scope: &str) {
        use sandproof_controller_service::{
            CheckpointMaterialFormat, CheckpointMaterialVersion, CheckpointMaterialVersionKey,
        };
        use sandproof_protocol::checkpoint::host::WholeRootSaveMaterial;

        let fixture = Fixture::new().await;
        let root = material_root(&fixture);
        let dispatch = dispatch(&fixture, scope);
        let expected = (scope == WHOLE_ROOT_SCOPE).then(|| WholeRootSaveMaterial {
            template: ContentDigest::from_sha256(local::template().digest),
            tool: ContentDigest::from_sha256([2; 32]),
            base: ContentDigest::from_sha256([3; 32]),
            writer_runtime: ContentDigest::from_sha256([4; 32]),
            mount_rules: ContentDigest::from_sha256([5; 32]),
            capture_policy: ContentDigest::from_sha256([6; 32]),
        });
        if let Some(material) = expected {
            fixture
                .app
                .register_checkpoint_material_version(
                    &root,
                    &CheckpointMaterialVersion {
                        key: CheckpointMaterialVersionKey {
                            template_revision: dispatch.intent.template_revision.clone(),
                            scope: dispatch.intent.scope.clone(),
                            template: material.template,
                            tool: material.tool,
                        },
                        format: CheckpointMaterialFormat::WholeRootV1,
                        base: material.base,
                        writer_runtime: material.writer_runtime,
                        mount_rules: material.mount_rules,
                        capture_policy: material.capture_policy,
                        verified_readers: Vec::new(),
                    },
                )
                .unwrap();
        }
        assert_ne!(dispatch.parent.incarnation.get(), 1);
        let calls = Arc::new(AtomicUsize::new(0));
        let retirement = Arc::new(Mutex::new(None));
        let digest = ContentDigest::from_sha256(local::template().digest);
        let wrong_template = fixture
            .lifecycle
            .drive_checkpoint_capture(
                fixture.context.clone(),
                dispatch.clone(),
                root.clone(),
                false,
                ContentDigest::from_sha256([1; 32]),
                |_, _| -> Result<(Guest, CheckpointGuestBinding), ApplicationError> {
                    panic!("replaced descriptor must be rejected before preparing the guest")
                },
            )
            .await;
        assert!(matches!(wrong_template, Err(ApplicationError::Conflict)));
        let first = fixture
            .lifecycle
            .drive_checkpoint_capture(
                fixture.context.clone(),
                dispatch.clone(),
                root.clone(),
                false,
                digest,
                prepare(
                    &fixture,
                    &dispatch,
                    &root,
                    Arc::clone(&calls),
                    Arc::clone(&retirement),
                ),
            )
            .await;
        assert!(matches!(first, Err(ApplicationError::OutcomeUnknown)));
        let replay = fixture
            .lifecycle
            .drive_checkpoint_capture(
                fixture.context.clone(),
                dispatch.clone(),
                root.clone(),
                false,
                digest,
                prepare(
                    &fixture,
                    &dispatch,
                    &root,
                    Arc::clone(&calls),
                    Arc::clone(&retirement),
                ),
            )
            .await
            .unwrap();
        assert!(replay.is_none());
        let wrong = fixture
            .lifecycle
            .drive_checkpoint_capture(
                fixture.context.clone(),
                dispatch.clone(),
                root.clone(),
                true,
                digest,
                prepare(
                    &fixture,
                    &dispatch,
                    &root,
                    Arc::clone(&calls),
                    Arc::clone(&retirement),
                ),
            )
            .await;
        if expected.is_some() {
            assert!(matches!(wrong, Err(ApplicationError::OutcomeUnknown)));
            assert!(
                fixture
                    .app
                    .checkpoint_capture_plan(&fixture.context, &dispatch, &root)
                    .unwrap()
                    .is_none()
            );
        } else {
            assert!(matches!(wrong, Err(ApplicationError::Conflict)));
        }
        let lost_retirement = fixture
            .lifecycle
            .drive_checkpoint_capture(
                fixture.context.clone(),
                dispatch.clone(),
                root.clone(),
                true,
                digest,
                prepare(
                    &fixture,
                    &dispatch,
                    &root,
                    Arc::clone(&calls),
                    Arc::clone(&retirement),
                ),
            )
            .await
            .unwrap();
        assert!(lost_retirement.is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 6);

        let reopened = fixture.restarted();
        let mut receipts = Vec::new();
        for _ in 0..3 {
            receipts.push(
                reopened
                    .observe_staging(
                        &dispatch,
                        &root,
                        digest,
                        Arc::clone(&calls),
                        Arc::clone(&retirement),
                    )
                    .await
                    .unwrap(),
            );
        }
        assert!(receipts[0].is_none());
        assert!(receipts[1].is_none());
        let receipt = receipts.pop().unwrap().unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 9);
        assert_eq!(receipt.reserved_bytes.get(), 23);
        assert_eq!(receipt.whole_root_material, expected);

        let stop = local::destroy(&local::request());
        reopened
            .lifecycle
            .record_lifecycle(stop.clone(), reopened.context.clone())
            .await
            .unwrap();
        let pending = reopened
            .lifecycle
            .drive_checkpoint_capture(
                reopened.context.clone(),
                dispatch.clone(),
                root.clone(),
                true,
                digest,
                |_, _| -> Result<(Guest, CheckpointGuestBinding), ApplicationError> {
                    panic!("an unconfirmed terminal intent cannot reopen the guest")
                },
            )
            .await;
        assert!(matches!(pending, Err(ApplicationError::OutcomeUnknown)));
        local::drive(&reopened.lifecycle).await;
        assert_eq!(
            reopened
                .lifecycle
                .observe_terminal(stop, reopened.context.clone())
                .await
                .unwrap()
                .status,
            sandproof_protocol::lifecycle::TerminalStatus::Cleaned
        );
        let observed = reopened
            .lifecycle
            .drive_checkpoint_capture(
                reopened.context.clone(),
                dispatch,
                root,
                true,
                digest,
                |_, _| -> Result<(Guest, CheckpointGuestBinding), ApplicationError> {
                    panic!("durable source release must not prepare another guest")
                },
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(observed, receipt);
        assert_eq!(calls.load(Ordering::SeqCst), 9);
    }

    impl Fixture {
        async fn observe_staging(
            &self,
            dispatch: &SaveDispatch,
            root: &std::path::Path,
            digest: ContentDigest,
            calls: Arc<AtomicUsize>,
            retirement: Arc<Mutex<Option<Value>>>,
        ) -> Result<Option<sandproof_protocol::checkpoint::host::SaveAdoption>, ApplicationError>
        {
            self.lifecycle
                .drive_checkpoint_capture(
                    self.context.clone(),
                    dispatch.clone(),
                    root.to_owned(),
                    true,
                    digest,
                    prepare(self, dispatch, root, calls, retirement),
                )
                .await
        }
    }
}
