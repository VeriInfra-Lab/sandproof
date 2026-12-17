use super::*;
use crate::application::branching::{
    BranchAccessIdentity, BranchBatchIdentity, BranchResumeCleanup, BranchResumeCleanupReceipt,
    BranchResumePermit, BranchResumeSelection, BranchSnapshotMember, BranchTarget,
};
use crate::application::{HostBranchBatchKey, HostBranchClose, HostBranchLimits, HostBranchParent};
use crate::capture::{BranchFreezeReceipt, BranchInstallEvidence};
use sandproof_protocol::{
    ResourceEvidence, WorkOutcome, WorkReceipt, lifecycle::LifecycleAccessIdentity,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct InstalledEvidence {
    #[serde(flatten)]
    original: FullEvidence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    branches: Option<BranchInstallEvidence>,
}

impl ResourceEvidence for InstalledEvidence {
    fn resource(&self) -> &sandproof_protocol::ResourceRef {
        self.original.resource()
    }
}

impl HostEvidence for InstalledEvidence {
    fn validates(&self, command: &core::Command) -> bool {
        self.original.validates(command)
    }
    fn installed_branches(&self, command: &core::Command) -> Option<&BranchInstallEvidence> {
        self.validates(command)
            .then_some(self.branches.as_ref())
            .flatten()
    }
    fn source_process_identity(
        &self,
        command: &core::Command,
        resource: &sandproof_protocol::ResourceRef,
    ) -> Option<SourceProcessIdentity> {
        self.original.source_process_identity(command, resource)
    }
}

fn access(intent: &AcceptedLifecycleIntent, incarnation: IncarnationId) -> LifecycleAccessIdentity {
    let binding = &intent.request.binding;
    LifecycleAccessIdentity {
        protocol_version: binding.protocol_version,
        center: intent.center.clone(),
        node: binding.node.clone(),
        session: binding.session.clone(),
        operation: binding.key.clone(),
        accepted_version: intent.accepted_version,
        incarnation,
    }
}

fn active_fixture(path: &Path) -> (ControllerJournal, BranchResumePermit, HostBranchBatchKey) {
    active_fixture_with_branch_route(path, |_, _, _, _, _| {})
}

fn active_fixture_with_branch_route(
    path: &Path,
    register: impl FnOnce(
        &mut ControllerJournal,
        &LifecycleAccessIdentity,
        &HostBranchBatchKey,
        &HostBranchParent,
        &BranchTarget,
    ),
) -> (ControllerJournal, BranchResumePermit, HostBranchBatchKey) {
    let (mut journal, _) = running_source(path);
    let context = v3::context();
    let parent = access(&v3::request(), IncarnationId::try_from(101).unwrap());
    let mut operation = parent.operation.clone();
    operation.sequence = 20.try_into().unwrap();
    let key = HostBranchBatchKey {
        operation,
        batch: BranchBatchIdentity {
            parent: parent.session.clone(),
            incarnation: parent.incarnation,
            checkpoint: "checkpoint".try_into().unwrap(),
            batch: "batch".try_into().unwrap(),
        },
    };
    let targets = [("a", 31_000), ("b", 31_001)].map(|(sandbox, port)| BranchTarget {
        sandbox: sandbox.try_into().unwrap(),
        port: port.try_into().unwrap(),
    });
    journal
        .configure_host_branching(HostBranchLimits {
            max_batches: 2,
            max_branches_per_vm: 2,
        })
        .unwrap();
    journal
        .reserve_host_branch_batch(&parent, &context, &key, &targets, 10)
        .unwrap();
    journal
        .publish_host_branch_batch(&parent, &context, &key, &targets, 10)
        .unwrap();
    let old = journal
        .current_branch_parent(&parent, &context, 10)
        .unwrap();
    register(&mut journal, &parent, &key, &old, &targets[0]);
    let roster = crate::controller::branching::observe_branch_snapshot(
        &journal.journal.connection,
        &unload(),
        old.sandbox(),
        old.vm(),
        old.generation(),
    )
    .unwrap();
    journal
        .record_lifecycle_with_roster(&unload(), &context, Some(&roster), &mut NeverCrash)
        .unwrap();
    let source = observed_for_full(&mut journal);
    let full = full_request(&source);
    let (freeze, _) = journal
        .prepare_lifecycle_branch_freeze::<Evidence>(
            &source.work,
            &context,
            (&full, &roster),
            10,
            &mut NeverCrash,
        )
        .unwrap();
    let freeze: BranchFreezeReceipt = serde_json::from_value(serde_json::json!({
        "version":1, "status":"frozen", "freeze":freeze,
    }))
    .unwrap();
    let accepted = journal
        .admit_lifecycle_frozen_full_capture::<Evidence>(
            &source.work,
            &context,
            (&full, None, Some(&freeze)),
            10,
            &mut NeverCrash,
        )
        .unwrap();
    finish_full_component(&mut journal, &accepted);
    let slot = journal.host_slot_context(old.sandbox()).unwrap().unwrap();
    journal
        .release_host_slot(slot, |_| Ok(()), &mut NeverCrash)
        .unwrap();
    let resume = record_real_resume(&mut journal);
    let permit = BranchResumePermit {
        resume,
        frozen_members: roster.digest().unwrap(),
        selection: BranchResumeSelection {
            target_incarnation: 102.try_into().unwrap(),
            retained: roster.members().to_vec(),
            discard: vec![],
        },
    };
    journal
        .admit_lifecycle_resume_with_branches(
            &permit.resume,
            &context,
            10,
            (v3::limits(), v3::fixture::compute()),
            Some(&permit),
            &mut NeverCrash,
        )
        .unwrap();
    journal
        .register_data_credential(old.sandbox(), 2, [99; 32], &mut NeverCrash)
        .unwrap();
    (journal, permit, key)
}

fn finish_activation(
    journal: &mut ControllerJournal,
    sandbox: core::SandboxId,
    action: &sandproof_protocol::WorkAction<core::EffectId>,
    original_installed: BranchInstallEvidence,
) {
    let evidence =
        |action: &sandproof_protocol::WorkAction<core::EffectId>, branches| InstalledEvidence {
            original: FullEvidence {
                resource: action.identity.resource.clone(),
                command: action.command.command().clone(),
            },
            branches,
        };
    journal
        .complete(
            &WorkReceipt {
                identity: action.identity.clone(),
                outcome: WorkOutcome::ObservedSuccess(evidence(action, Some(original_installed))),
            },
            &mut NeverCrash,
        )
        .unwrap();
    finish_restored_component_with(journal, sandbox, |action| evidence(action, None));
}

fn route(
    journal: &ControllerJournal,
    parent: &LifecycleAccessIdentity,
    context: &AuthenticatedCenterContext,
    member: &BranchSnapshotMember,
) -> Result<crate::application::HostBranchRoute, JournalError> {
    let mut selector = member.selector.clone();
    selector.batch.incarnation = parent.incarnation;
    journal.host_branch_data_route(
        &BranchAccessIdentity {
            parent: parent.clone(),
            selector,
        },
        context,
        sandproof_protocol::DataKind::Exec,
        10,
    )
}

struct InFlightClose {
    action: sandproof_protocol::WorkAction<core::EffectId>,
    install: crate::capture::RestoreWorkRequest,
    original_installed: BranchInstallEvidence,
    cleanup: BranchResumeCleanup,
}

fn stage_before_activation_receipt(
    journal: &mut ControllerJournal,
    sandbox: core::SandboxId,
    original: &BranchResumePermit,
    context: &AuthenticatedCenterContext,
) -> InFlightClose {
    let action = claim_restore_action(journal, sandbox, |command| {
        matches!(command, core::Command::ActivateVm { .. })
    });
    let install = journal
        .lifecycle_restore_work(&original.resume, context)
        .unwrap();
    let original_installed = BranchInstallEvidence {
        decision: install.branch_install().unwrap().decision_digest().unwrap(),
        retained: vec![
            ContentDigest::from_sha256([7; 32]),
            ContentDigest::from_sha256([8; 32]),
        ],
        discard: vec![],
        restored_routes: vec![],
    };
    let revoked = original.selection.retained[0].clone();
    let cleanup = BranchResumeCleanup {
        resume: original.resume.clone(),
        frozen_members: original.frozen_members,
        initial_decision: original.digest().unwrap(),
        member: revoked.clone(),
    };
    journal.stage_branch_cleanup(&cleanup, context).unwrap();
    assert!(
        journal
            .branch_cleanup_work(&cleanup, context)
            .unwrap()
            .is_none()
    );
    assert!(
        journal
            .lifecycle_branch_install_result(original, context, 10)
            .unwrap()
            .is_none()
    );
    InFlightClose {
        action,
        install,
        original_installed,
        cleanup,
    }
}

#[test]
fn wrong_branch_install_receipt_leaves_activation_and_members_pending() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let (mut journal, original, _) = active_fixture(&path);
    let context = v3::context();
    let sandbox = journal
        .lifecycle_work_state(&original.resume, &context)
        .unwrap()
        .local
        .unwrap()
        .sandbox;
    let InFlightClose {
        action,
        original_installed,
        cleanup,
        ..
    } = stage_before_activation_receipt(&mut journal, sandbox, &original, &context);
    let mut wrong = original_installed.clone();
    wrong.decision = ContentDigest::from_sha256([42; 32]);
    let result = journal.complete(
        &WorkReceipt {
            identity: action.identity.clone(),
            outcome: WorkOutcome::ObservedSuccess(InstalledEvidence {
                original: FullEvidence {
                    resource: action.identity.resource.clone(),
                    command: action.command.command().clone(),
                },
                branches: Some(wrong),
            }),
        },
        &mut NeverCrash,
    );
    assert!(
        matches!(result, Err(JournalError::InvalidHostEvidence)),
        "wrong member decision must not advance activation: {result:?}",
    );
    assert!(journal.journal.connection.is_autocommit());
    drop(journal);
    let mut journal = v3::open(&path);
    bootstrap(&mut journal);
    assert!(
        journal
            .lifecycle_branch_install_result(&original, &context, 10)
            .unwrap()
            .is_none()
    );
    assert!(
        journal
            .branch_cleanup_work(&cleanup, &context)
            .unwrap()
            .is_none()
    );
    finish_activation(&mut journal, sandbox, &action, original_installed);
    assert!(
        journal
            .branch_cleanup_work(&cleanup, &context)
            .unwrap()
            .is_some()
    );
}

#[test]
fn parent_observation_after_normal_close_keeps_original_installation_for_branch_readback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let (mut journal, original, mut key) = active_fixture(&path);
    let context = v3::context();
    let sandbox = journal
        .lifecycle_work_state(&original.resume, &context)
        .unwrap()
        .local
        .unwrap()
        .sandbox;
    let action = claim_restore_action(&mut journal, sandbox, |command| {
        matches!(command, core::Command::ActivateVm { .. })
    });
    let original_work = journal
        .lifecycle_restore_observation_work(&original.resume, &context, false)
        .unwrap();
    assert!(!original_work.observe_parent_only());
    let installed = BranchInstallEvidence {
        decision: original_work
            .branch_install()
            .unwrap()
            .decision_digest()
            .unwrap(),
        retained: vec![
            ContentDigest::from_sha256([7; 32]),
            ContentDigest::from_sha256([8; 32]),
        ],
        discard: vec![],
        restored_routes: vec![],
    };
    finish_activation(&mut journal, sandbox, &action, installed.clone());
    assert!(
        !journal
            .lifecycle_restore_observation_work(&original.resume, &context, false)
            .unwrap()
            .observe_parent_only()
    );
    let (receipt, _, revoked) = journal
        .lifecycle_branch_install_result(&original, &context, 10)
        .unwrap()
        .unwrap();
    assert_eq!(receipt, installed);
    assert!(revoked.is_empty());
    let parent = access(&original.resume, original.selection.target_incarnation);
    key.batch.incarnation = parent.incarnation;
    for member in &original.selection.retained {
        assert!(route(&journal, &parent, &context, member).is_ok());
        journal
            .change_host_branch_close(
                &parent,
                &context,
                &key,
                10,
                HostBranchClose::Begin(Some(&member.target.sandbox)),
            )
            .unwrap();
        assert!(route(&journal, &parent, &context, member).is_err());
        journal
            .change_host_branch_close(
                &parent,
                &context,
                &key,
                10,
                HostBranchClose::ConfirmGone(Some(&member.target.sandbox)),
            )
            .unwrap();
        assert!(route(&journal, &parent, &context, member).is_err());
    }
    drop(journal);
    let journal = v3::open(&path);
    let observed = journal
        .lifecycle_restore_observation_work(&original.resume, &context, false)
        .unwrap();
    assert!(observed.observe_parent_only());
    assert_eq!(
        observed.binding_digest().unwrap(),
        original_work.binding_digest().unwrap()
    );
    assert_eq!(observed.branch_install(), original_work.branch_install());
    assert!(observed.branch_revocations().is_empty());
    assert!(
        !journal
            .lifecycle_restore_observation_work(&original.resume, &context, true)
            .unwrap()
            .observe_parent_only()
    );
}

#[test]
fn restore_cleanup_reopens_in_flight_and_leaves_sibling_on_original_target() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let (mut journal, original, mut key) = active_fixture(&path);
    let context = v3::context();
    let sandbox = journal
        .lifecycle_work_state(&original.resume, &context)
        .unwrap()
        .local
        .unwrap()
        .sandbox;
    let InFlightClose {
        action,
        install,
        original_installed,
        cleanup,
    } = stage_before_activation_receipt(&mut journal, sandbox, &original, &context);
    let revoked = cleanup.member.clone();
    drop(journal);
    let mut journal = v3::open(&path);
    bootstrap(&mut journal);
    finish_activation(&mut journal, sandbox, &action, original_installed.clone());
    let work = journal
        .branch_cleanup_work(&cleanup, &context)
        .unwrap()
        .unwrap();
    assert_eq!(work.action(), &action);
    assert_eq!(
        work.restore().binding_digest().unwrap(),
        install.binding_digest().unwrap()
    );
    assert_eq!(work.item().member, revoked);
    assert_eq!(
        work.item().installed_outcome,
        original_installed.retained[0]
    );
    let parent = access(&original.resume, original.selection.target_incarnation);
    key.batch.incarnation = parent.incarnation;
    let route = |journal: &ControllerJournal, member: &BranchSnapshotMember| {
        route(journal, &parent, &context, member)
    };
    assert!(route(&journal, &revoked).is_err());
    let before = route(&journal, &original.selection.retained[1]).unwrap();
    // An independently completed normal close cannot invalidate or re-open
    // the cleanup obligation. The guest still owes exact absence evidence.
    journal
        .change_host_branch_close(
            &parent,
            &context,
            &key,
            10,
            HostBranchClose::ConfirmGone(Some(&revoked.target.sandbox)),
        )
        .unwrap();
    assert!(
        journal
            .lifecycle_branch_install_result(&original, &context, 10)
            .unwrap()
            .is_none()
    );
    let reply = BranchResumeCleanupReceipt {
        cleanup: cleanup.clone(),
        removed: ContentDigest::from_sha256([9; 32]),
    };
    journal
        .finish_branch_cleanup(&reply, &context, &work)
        .unwrap();
    journal
        .finish_branch_cleanup(&reply, &context, &work)
        .unwrap();
    assert!(
        journal
            .branch_cleanup_work(&cleanup, &context)
            .unwrap()
            .is_none()
    );
    let (updated, _, revoked_members) = journal
        .lifecycle_branch_install_result(&original, &context, 10)
        .unwrap()
        .unwrap();
    assert_eq!(updated, original_installed);
    assert_eq!(revoked_members, vec![revoked.clone()]);
    let after = route(&journal, &original.selection.retained[1]).unwrap();
    assert_eq!(
        (before.parent(), before.token()),
        (after.parent(), after.token())
    );
    assert_eq!(
        journal.observed_branch_cleanup(&cleanup, &context).unwrap(),
        Some(reply)
    );
    let mut wrong = cleanup;
    wrong.initial_decision = ContentDigest::from_sha256([42; 32]);
    assert!(journal.stage_branch_cleanup(&wrong, &context).is_err());
    assert!(route(&journal, &revoked).is_err());
}

#[test]
fn selected_branch_migrates_and_closes_its_effective_listener_only() {
    for append_close in [false, true] {
        selected_branch_resume_and_close(append_close);
    }
}

#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn selected_branch_resume_and_close(append_close: bool) {
    use crate::{
        HostCheckpointMaterialLimits,
        application::branching::{BranchAccessSelector, BranchRelayPort},
        controller::{
            branching::host_branch_port_held,
            checkpoint_material::{
                CheckpointPreparationDomain, PreparationBinding, RestoreBranchScope, tests,
            },
        },
    };
    use sandproof_protocol::checkpoint::{
        TargetExecution, TargetId, restore::RestoreRouteIdentity,
    };
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let root = dir.path().canonicalize().unwrap().join("materials");
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let port = BranchRelayPort::new(31_002).unwrap();
    let selected_token = "c".repeat(64);
    let (mut journal, permit, mut key) =
        active_fixture_with_branch_route(&path, |journal, parent, key, carrier, target| {
            journal
                .configure_checkpoint_materials(
                    &root,
                    HostCheckpointMaterialLimits {
                        max_checkpoints: 1,
                        max_bytes: 1_048_576,
                    },
                )
                .unwrap();
            let mut material = tests::plan("checkpoint-a", 21);
            material.operation = parent.operation.clone();
            material.operation.sequence = 21.try_into().unwrap();
            material.source.node = parent.node.clone();
            material.source.session = parent.session.clone();
            material.source.incarnation = parent.incarnation;
            journal
                .reserve_checkpoint_materials(&root, &material)
                .unwrap();
            tests::stage_test_inputs(journal, &root, &material);
            let adopted = journal
                .adopt_checkpoint_materials(&root, &material)
                .unwrap();
            let (mut restore, _, process) =
                tests::preparation_fixture(&adopted, vec![ContentDigest::from_sha256([5; 32])]);
            restore.reader.operation = material.operation.clone();
            restore.reader.operation.sequence = 22.try_into().unwrap();
            restore.reader.destination = Some(parent.clone());
            restore.runtime_generation = carrier.generation().try_into().unwrap();
            restore.domain = CheckpointPreparationDomain::Restore;
            restore.restore_branch = Some(target.sandbox.clone());
            let scope = RestoreBranchScope {
                selector: BranchAccessSelector {
                    batch: key.batch.clone(),
                    operation: key.operation.clone(),
                    branch: target.sandbox.clone(),
                },
                port: target.port.get(),
            };
            let binding = PreparationBinding {
                original: &restore,
                carrier,
                process: &process,
                branch: Some(&scope),
            };
            let route = RestoreRouteIdentity {
                operation: restore.reader.operation.clone(),
                execution: TargetExecution {
                    session: parent.session.clone(),
                    target: TargetId::Branch {
                        branch: target.sandbox.clone(),
                    },
                    incarnation: parent.incarnation,
                    generation: 2.try_into().unwrap(),
                },
                port: port.nonzero(),
                listener: ContentDigest::from_sha256([6; 32]),
            };
            journal
                .bind_checkpoint_restore_fence(
                    &root,
                    &binding,
                    Some(ContentDigest::from_sha256([7; 32])),
                    None,
                )
                .unwrap();
            journal
                .checkpoint_restore_sdk(&root, &binding, Some((port, selected_token.clone())))
                .unwrap();
            journal
                .confirm_checkpoint_sdk_route(&root, &binding, &route)
                .unwrap();
            journal
                .confirm_checkpoint_source_retirement(
                    &root,
                    &binding,
                    &route,
                    ContentDigest::from_sha256([8; 32]),
                )
                .unwrap();
            journal
                .finish_checkpoint_reader(&root, &restore.reader)
                .unwrap();
        });
    let members = &permit.selection.retained;
    assert_eq!(members.len(), 2);
    assert_eq!(members[0].target.port.get(), 31_000);
    assert_eq!(members[0].effective_port(), port.nonzero());
    assert_eq!(members[1].effective_port().get(), 31_001);
    let context = v3::context();
    let sandbox = journal
        .lifecycle_work_state(&permit.resume, &context)
        .unwrap()
        .local
        .unwrap()
        .sandbox;
    let action = claim_restore_action(&mut journal, sandbox, |command| {
        matches!(command, core::Command::ActivateVm { .. })
    });
    let install = journal
        .lifecycle_restore_work(&permit.resume, &context)
        .unwrap();
    let mut successor = members[0].restored.clone().unwrap();
    successor.execution.incarnation = permit.selection.target_incarnation;
    successor.listener = ContentDigest::from_sha256([11; 32]);
    let evidence = BranchInstallEvidence {
        decision: install.branch_install().unwrap().decision_digest().unwrap(),
        retained: vec![
            ContentDigest::from_sha256([9; 32]),
            ContentDigest::from_sha256([10; 32]),
        ],
        discard: vec![],
        restored_routes: vec![successor.clone()],
    };
    let parent = access(&permit.resume, permit.selection.target_incarnation);
    assert!(route(&journal, &parent, &context, &members[0]).is_err());
    assert!(route(&journal, &parent, &context, &members[1]).is_err());
    let cleanup = append_close.then(|| BranchResumeCleanup {
        resume: permit.resume.clone(),
        frozen_members: permit.frozen_members,
        initial_decision: permit.digest().unwrap(),
        member: members[0].clone(),
    });
    if let Some(cleanup) = &cleanup {
        journal.stage_branch_cleanup(cleanup, &context).unwrap();
        assert!(
            journal
                .branch_cleanup_work(cleanup, &context)
                .unwrap()
                .is_none()
        );
    }
    finish_activation(&mut journal, sandbox, &action, evidence);
    drop(journal);

    let mut journal = v3::open(&path);
    bootstrap(&mut journal);
    key.batch.incarnation = parent.incarnation;
    let sibling = route(&journal, &parent, &context, &members[1]).unwrap();
    assert_eq!(sibling.port().get(), 31_001);
    let target = sibling.parent().clone();
    let first = Some(&members[0].target.sandbox);
    let original = members
        .iter()
        .map(|member| member.target.clone())
        .collect::<Vec<_>>();
    let effective = journal
        .host_branch_effective_targets(&parent, &context, &key, &original, 10)
        .unwrap();
    assert_eq!(effective[0].port, port.nonzero());
    assert_eq!(effective[1], original[1]);
    if cleanup.is_none() {
        let current = route(&journal, &parent, &context, &members[0]).unwrap();
        assert_eq!(current.port(), port);
        assert_ne!(current.token(), selected_token);
        let assignment = journal
            .checkpoint_migrated_sdk_assignment(&root, &successor, &current)
            .unwrap()
            .unwrap();
        assert_eq!(assignment.port(), port);
        assert_eq!(assignment.credential(), current.token());
        let prior = members[0].restored.as_ref().unwrap();
        assert!(matches!(
            journal.checkpoint_migrated_sdk_assignment(&root, prior, &current),
            Err(JournalError::Conflict)
        ));
        let mut wrong_listener = successor.clone();
        wrong_listener.listener = prior.listener;
        assert!(matches!(
            journal.checkpoint_migrated_sdk_assignment(&root, &wrong_listener, &current),
            Err(JournalError::Conflict)
        ));
        assert!(
            journal
                .checkpoint_migrated_sdk_assignment(&root, &successor, &sibling)
                .unwrap()
                .is_none()
        );
        journal
            .change_host_branch_close(&parent, &context, &key, 10, HostBranchClose::Begin(first))
            .unwrap();
    } else {
        assert!(route(&journal, &parent, &context, &members[0]).is_err());
        assert!(
            journal
                .lifecycle_branch_install_result(&permit, &context, 10)
                .unwrap()
                .is_none()
        );
    }
    let (_, closing) = journal
        .host_branch_closing_ports(&parent, &context, &key, first, 10)
        .unwrap();
    assert_eq!(closing, vec![port]);
    assert!(host_branch_port_held(&journal.journal.connection, &target, port).unwrap());
    if let Some(cleanup) = cleanup {
        let work = journal
            .branch_cleanup_work(&cleanup, &context)
            .unwrap()
            .unwrap();
        let receipt = BranchResumeCleanupReceipt {
            cleanup,
            removed: ContentDigest::from_sha256([11; 32]),
        };
        journal
            .finish_branch_cleanup(&receipt, &context, &work)
            .unwrap();
    } else {
        journal
            .change_host_branch_close(
                &parent,
                &context,
                &key,
                10,
                HostBranchClose::ConfirmGone(first),
            )
            .unwrap();
    }
    assert!(!host_branch_port_held(&journal.journal.connection, &target, port).unwrap());
    assert!(route(&journal, &parent, &context, &members[0]).is_err());
    let still_sibling = route(&journal, &parent, &context, &members[1]).unwrap();
    assert_eq!(
        (still_sibling.port(), still_sibling.token()),
        (sibling.port(), sibling.token())
    );
}
