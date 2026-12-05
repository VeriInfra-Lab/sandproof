use super::*;
use crate::application::branching::{
    BranchAccessIdentity, BranchBatchIdentity, BranchResumeCleanup, BranchResumeCleanupReceipt,
    BranchResumePermit, BranchResumeSelection, BranchSnapshotMember, BranchTarget,
};
use crate::application::{HostBranchBatchKey, HostBranchClose, HostBranchLimits};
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
