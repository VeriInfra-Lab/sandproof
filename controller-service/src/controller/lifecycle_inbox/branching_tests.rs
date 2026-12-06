//! `SQLite` plus the original native Running admission, with protected guest
//! readiness/cleanup observations supplied by each test.
use super::super::{ControllerJournal, tests as fixture};
use crate::application::branching::{
    BranchAccessIdentity, BranchAccessSelector, BranchBatchIdentity, BranchTarget,
};
use crate::application::{
    HostBranchBatchKey, HostBranchBatchPhase, HostBranchClose, HostBranchLimits,
};
use crate::{InternalLocalBinding, JournalError, NeverCrash};
use sandproof_protocol::{
    DataKind, SandboxId,
    lifecycle::{
        AcceptedLifecycleIntent, AuthenticatedCenterContext, LifecycleAccessIdentity,
        LifecycleOperation, LifecycleWindowClose, TerminalLifecycleObservation, TerminalStatus,
    },
};
use std::path::Path;

const NOW: i64 = 25;
const LIMITS: HostBranchLimits = HostBranchLimits {
    max_batches: 3,
    max_branches_per_vm: 2,
};

fn running(
    path: &Path,
) -> (
    ControllerJournal,
    LifecycleAccessIdentity,
    AuthenticatedCenterContext,
) {
    let mut journal = fixture::initialize(path);
    let request = fixture::create("alpha", "session-a");
    let context = AuthenticatedCenterContext::from_verified_peer_registration(
        request.center.clone(),
        request.request.binding.node.clone(),
    );
    let (parent, _) = admit_running(&mut journal, &request, &context);
    (journal, parent, context)
}

fn admit_running(
    journal: &mut ControllerJournal,
    request: &AcceptedLifecycleIntent,
    context: &AuthenticatedCenterContext,
) -> (LifecycleAccessIdentity, InternalLocalBinding) {
    journal
        .record_lifecycle_intent(request, context, &mut NeverCrash)
        .unwrap();
    let local = journal
        .admit_lifecycle_create(request, context, fixture::admission(), &mut NeverCrash)
        .unwrap()
        .local
        .unwrap();
    crate::finish_admitted_create_timed(
        journal,
        local.sandbox,
        local.operation,
        &mut crate::controller::tests_support::worker,
        &mut || Ok(20),
    )
    .unwrap();
    let LifecycleOperation::Create {
        target_incarnation, ..
    } = request.request.operation
    else {
        unreachable!();
    };
    let parent = LifecycleAccessIdentity {
        center: request.center.clone(),
        node: request.request.binding.node.clone(),
        session: request.request.binding.session.clone(),
        operation: request.request.binding.key.clone(),
        accepted_version: request.accepted_version,
        incarnation: target_incarnation,
        protocol_version: request.request.binding.protocol_version,
    };
    (parent, local)
}

fn key(parent: &LifecycleAccessIdentity, batch: &str, sequence: u64) -> HostBranchBatchKey {
    let mut operation = parent.operation.clone();
    operation.sequence = sequence.try_into().unwrap();
    HostBranchBatchKey {
        operation,
        batch: BranchBatchIdentity {
            parent: parent.session.clone(),
            incarnation: parent.incarnation,
            checkpoint: "checkpoint".try_into().unwrap(),
            batch: batch.try_into().unwrap(),
        },
    }
}

fn access(
    parent: &LifecycleAccessIdentity,
    key: &HostBranchBatchKey,
    sandbox: &SandboxId,
) -> BranchAccessIdentity {
    BranchAccessIdentity {
        parent: parent.clone(),
        selector: BranchAccessSelector {
            batch: key.batch.clone(),
            operation: key.operation.clone(),
            branch: sandbox.clone(),
        },
    }
}

fn target(id: &str, port: u16) -> BranchTarget {
    BranchTarget {
        sandbox: id.try_into().unwrap(),
        port: port.try_into().unwrap(),
    }
}

#[test]
fn restore_branch_source_resolves_only_its_original_native_selector_and_sdk_port() {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, parent, context) = running(&directory.path().join("db"));
    let key = key(&parent, "batch-a", 10);
    let planned = [target("branch-c", 31_001), target("sibling", 31_002)];
    journal.configure_host_branching(LIMITS).unwrap();
    journal
        .reserve_host_branch_batch(&parent, &context, &key, &planned, NOW)
        .unwrap();
    let original = journal
        .pending_host_branch_guest_plan(&parent, &context, &key, NOW)
        .unwrap();
    let carrier = journal
        .current_branch_parent(&parent, &context, NOW)
        .unwrap();
    assert!(
        journal
            .resolve_checkpoint_restore_branch(
                &parent,
                &context,
                NOW,
                &carrier,
                &planned[0].sandbox,
            )
            .is_err()
    );
    journal
        .publish_host_branch_batch(&parent, &context, &key, &planned, NOW)
        .unwrap();
    let (selector, route) = journal
        .resolve_checkpoint_restore_branch(&parent, &context, NOW, &carrier, &planned[0].sandbox)
        .unwrap();
    assert_eq!(
        selector,
        access(&parent, &key, &planned[0].sandbox).selector
    );
    assert_eq!(route.port().nonzero(), planned[0].port);
    assert!(route.token() == original[0].token());
    assert!(route.token() != original[1].token());
    let mut foreign = parent.clone();
    foreign.session = "foreign-session".try_into().unwrap();
    assert!(
        journal
            .resolve_checkpoint_restore_branch(
                &foreign,
                &context,
                NOW,
                &carrier,
                &planned[0].sandbox,
            )
            .is_err()
    );
    journal
        .change_host_branch_close(
            &parent,
            &context,
            &key,
            NOW,
            HostBranchClose::Begin(Some(&planned[0].sandbox)),
        )
        .unwrap();
    assert!(
        journal
            .resolve_checkpoint_restore_branch(
                &parent,
                &context,
                NOW,
                &carrier,
                &planned[0].sandbox,
            )
            .is_err()
    );
    assert!(
        journal
            .resolve_checkpoint_restore_branch(
                &parent,
                &context,
                NOW,
                &carrier,
                &planned[1].sandbox,
            )
            .is_ok()
    );
}

#[test]
fn next_save_reads_only_the_selected_restored_branch_on_the_original_carrier() {
    use crate::HostCheckpointMaterialLimits;
    use crate::controller::checkpoint_material::{
        CheckpointPreparationDomain, PreparationBinding, RestoreBranchScope, tests,
    };
    use sandproof_protocol::{
        checkpoint::{TargetExecution, TargetId, restore::RestoreRouteIdentity},
        lifecycle::ContentDigest,
    };

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap().join("materials");
    std::fs::create_dir(&root).unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = directory.path().join("db");
    let (mut journal, parent, context) = running(&path);
    journal
        .configure_checkpoint_materials(
            &root,
            HostCheckpointMaterialLimits {
                max_checkpoints: 1,
                max_bytes: 1_048_576,
            },
        )
        .unwrap();
    let key = key(&parent, "batch-restored", 10);
    let targets = [target("restored-c", 31_001), target("sibling", 31_002)];
    journal.configure_host_branching(LIMITS).unwrap();
    journal
        .reserve_host_branch_batch(&parent, &context, &key, &targets, NOW)
        .unwrap();
    journal
        .pending_host_branch_guest_plan(&parent, &context, &key, NOW)
        .unwrap();
    journal
        .publish_host_branch_batch(&parent, &context, &key, &targets, NOW)
        .unwrap();
    let carrier = journal
        .current_branch_parent(&parent, &context, NOW)
        .unwrap();
    let mut plan = tests::plan("checkpoint-a", 1);
    plan.operation = parent.operation.clone();
    plan.operation.sequence = 11.try_into().unwrap();
    plan.source.node = parent.node.clone();
    plan.source.session = parent.session.clone();
    plan.source.incarnation = parent.incarnation;
    journal.reserve_checkpoint_materials(&root, &plan).unwrap();
    tests::stage_test_inputs(&mut journal, &root, &plan);
    let saved = journal.adopt_checkpoint_materials(&root, &plan).unwrap();
    let (mut restore, _, process) =
        tests::preparation_fixture(&saved, vec![ContentDigest::from_sha256([8; 32])]);
    restore.reader.operation = parent.operation.clone();
    restore.reader.operation.sequence = 12.try_into().unwrap();
    restore.reader.destination = Some(parent.clone());
    restore.runtime_generation = carrier.generation().try_into().unwrap();
    restore.domain = CheckpointPreparationDomain::Restore;
    restore.restore_branch = Some(targets[0].sandbox.clone());
    let scope = RestoreBranchScope {
        selector: access(&parent, &key, &targets[0].sandbox).selector,
        port: targets[0].port.get(),
    };
    let binding = PreparationBinding {
        original: &restore,
        carrier: &carrier,
        process: &process,
        branch: Some(&scope),
    };
    let port = crate::application::branching::BranchRelayPort::new(31_003).unwrap();
    let route = RestoreRouteIdentity {
        operation: restore.reader.operation.clone(),
        execution: TargetExecution {
            target: TargetId::Branch {
                branch: targets[0].sandbox.clone(),
            },
            session: parent.session.clone(),
            incarnation: parent.incarnation,
            generation: 2.try_into().unwrap(),
        },
        port: port.nonzero(),
        listener: ContentDigest::from_sha256([9; 32]),
    };
    let mut next = route.operation.clone();
    next.sequence = 13.try_into().unwrap();
    let read = |journal: &ControllerJournal, execution: &TargetExecution| {
        journal.checkpoint_restored_branch_source(
            &root,
            (execution, &next),
            &route,
            &carrier,
            &process,
        )
    };
    let observe_roster = |journal: &mut ControllerJournal| {
        let tx = crate::controller::transaction::WorldTransaction::begin(
            &mut journal.journal.connection,
            &journal.committed_world,
        )?;
        let mut unload = unload_parent(&parent);
        unload.request.binding.key.sequence = 15.try_into().unwrap();
        crate::controller::branching::observe_branch_snapshot(
            &tx,
            &unload,
            carrier.sandbox(),
            carrier.vm(),
            carrier.generation(),
        )
    };
    let before = observe_roster(&mut journal).unwrap();
    assert_eq!(before.members().len(), 2);
    assert_eq!(before.members()[0].target.port.get(), 31_001);
    assert_eq!(before.members()[1].target.port.get(), 31_002);
    journal
        .bind_checkpoint_restore_fence(
            &root,
            &binding,
            Some(ContentDigest::from_sha256([7; 32])),
            None,
        )
        .unwrap();
    journal
        .checkpoint_restore_sdk(&root, &binding, Some((port, "c".repeat(64))))
        .unwrap();
    assert!(read(&journal, &route.execution).is_err());
    journal
        .confirm_checkpoint_sdk_route(&root, &binding, &route)
        .unwrap();
    assert!(read(&journal, &route.execution).is_err());
    // The replacement's port differs from both original Fork ports. While the
    // old source has no retirement receipt the two listeners are not a roster.
    assert!(matches!(
        observe_roster(&mut journal),
        Err(JournalError::Conflict)
    ));
    let evidence = ContentDigest::from_sha256([10; 32]);
    let mut changed = route.clone();
    changed.listener = ContentDigest::from_sha256([11; 32]);
    assert!(
        journal
            .confirm_checkpoint_source_retirement(&root, &binding, &changed, evidence)
            .is_err()
    );
    crate::controller::transaction::fail_next_commit(true);
    assert!(matches!(
        journal.confirm_checkpoint_source_retirement(&root, &binding, &route, evidence),
        Err(JournalError::CommitUncertain(_))
    ));
    drop(journal);
    let mut journal = fixture::open(&path);
    fixture::refresh_epoch(&mut journal);
    journal
        .confirm_checkpoint_source_retirement(&root, &binding, &route, evidence)
        .unwrap();
    assert!(
        journal
            .confirm_checkpoint_source_retirement(
                &root,
                &binding,
                &route,
                ContentDigest::from_sha256([12; 32]),
            )
            .is_err()
    );
    let assignment = read(&journal, &route.execution).unwrap();
    assert_eq!(assignment.port(), port);
    assert!(assignment.credential() == "c".repeat(64));

    let roster = observe_roster(&mut journal).unwrap();
    assert_eq!(roster.members()[0].target, targets[0]);
    assert_eq!(roster.members()[0].restored.as_ref(), Some(&route));
    assert_eq!(roster.members()[0].effective_port(), port.nonzero());
    assert_eq!(roster.members()[1].target, targets[1]);
    assert!(roster.members()[1].restored.is_none());
    let canonical = |members| {
        crate::application::branching::BranchSnapshot::from_observation(roster.unload(), members)
    };
    let mut forged = roster.members().to_vec();
    forged[0].restored.as_mut().unwrap().port = targets[0].port;
    assert!(canonical(forged).is_none());
    let mut forged = roster.members().to_vec();
    forged[0].restored.as_mut().unwrap().execution.target = TargetId::Branch {
        branch: targets[1].sandbox.clone(),
    };
    assert!(canonical(forged).is_none());
    let mut forged = roster.members().to_vec();
    forged[0].restored.as_mut().unwrap().execution.generation = 3.try_into().unwrap();
    let forged = canonical(forged).unwrap();
    assert!(matches!(
        journal.record_lifecycle_with_roster(
            roster.unload(),
            &context,
            Some(&forged),
            &mut NeverCrash
        ),
        Err(JournalError::Conflict)
    ));

    let mut wrong = route.execution.clone();
    wrong.generation = 1.try_into().unwrap();
    assert!(read(&journal, &wrong).is_err());
    wrong = route.execution.clone();
    wrong.target = TargetId::Branch {
        branch: targets[1].sandbox.clone(),
    };
    assert!(read(&journal, &wrong).is_err());

    // Keep the exact first operation permanently closed while moving the
    // same physical VM into a new original reservation for generation 2.
    let mut second = restore.clone();
    second.reader.operation = next.clone();
    second.source_route = Some(route.clone());
    let next_scope = RestoreBranchScope {
        selector: scope.selector.clone(),
        port: port.get(),
    };
    let second_binding = PreparationBinding {
        original: &second,
        branch: Some(&next_scope),
        ..binding
    };
    let hold = ContentDigest::from_sha256([13; 32]);
    journal
        .bind_checkpoint_restore_fence(&root, &second_binding, Some(hold), None)
        .unwrap();
    assert!(matches!(
        observe_roster(&mut journal),
        Err(JournalError::Conflict)
    ));
    assert!(
        journal
            .checkpoint_restored_ingress_closed(&route.operation)
            .unwrap()
    );
    let mut conflicting = second.clone();
    conflicting.reader.operation.sequence = 14.try_into().unwrap();
    let conflicting = PreparationBinding {
        original: &conflicting,
        ..second_binding
    };
    assert!(
        journal
            .bind_checkpoint_restore_fence(&root, &conflicting, Some(hold), None)
            .is_err()
    );
    assert!(
        journal
            .checkpoint_restore_branch_ingress_closed(&scope.selector)
            .unwrap()
    );
    let sibling = access(&parent, &key, &targets[1].sandbox).selector;
    assert!(
        !journal
            .checkpoint_restore_branch_ingress_closed(&sibling)
            .unwrap()
    );
    let second_port = crate::application::branching::BranchRelayPort::new(31_004).unwrap();
    let second_route = RestoreRouteIdentity {
        operation: second.reader.operation.clone(),
        execution: TargetExecution {
            generation: 3.try_into().unwrap(),
            ..route.execution.clone()
        },
        port: second_port.nonzero(),
        listener: ContentDigest::from_sha256([14; 32]),
    };
    journal
        .checkpoint_restore_sdk(&root, &second_binding, Some((second_port, "d".repeat(64))))
        .unwrap();
    journal
        .confirm_checkpoint_sdk_route(&root, &second_binding, &second_route)
        .unwrap();
    journal
        .confirm_checkpoint_source_retirement(&root, &second_binding, &second_route, hold)
        .unwrap();
    assert!(
        journal
            .checkpoint_restored_ingress_closed(&route.operation)
            .unwrap()
    );
    assert!(
        !journal
            .checkpoint_restored_ingress_closed(&second_route.operation)
            .unwrap()
    );
    let roster = observe_roster(&mut journal).unwrap();
    assert_eq!(roster.members()[0].restored.as_ref(), Some(&second_route));
    assert_eq!(roster.members()[1].target, targets[1]);
}

#[test]
fn host_branch_reservation_replays_exact_private_plan_after_restart() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("db");
    let (mut journal, parent, context) = running(&path);
    let key = key(&parent, "batch-a", 10);
    let planned = [target("a", 31_000), target("b", 31_001)];
    let first = access(&parent, &key, &planned[0].sandbox);
    assert!(matches!(
        journal.reserve_host_branch_batch(&parent, &context, &key, &planned, NOW),
        Err(JournalError::UnsupportedStore)
    ));
    journal.configure_host_branching(LIMITS).unwrap();
    assert_eq!(
        journal
            .reserve_host_branch_batch(&parent, &context, &key, &planned, NOW)
            .unwrap(),
        HostBranchBatchPhase::Pending
    );
    assert!(
        journal
            .host_branch_data_route(&first, &context, DataKind::Exec, NOW)
            .is_err()
    );
    let original = journal
        .pending_host_branch_guest_plan(&parent, &context, &key, NOW)
        .unwrap();
    assert_ne!(original[0].token(), original[1].token());
    drop(journal);

    let mut journal = fixture::open(&path);
    assert!(
        journal
            .pending_host_branch_guest_plan(&parent, &context, &key, NOW)
            .is_err()
    );
    fixture::refresh_epoch(&mut journal);
    journal.configure_host_branching(LIMITS).unwrap();
    let duplicate = journal
        .pending_host_branch_guest_plan(&parent, &context, &key, NOW)
        .unwrap();
    for (left, right) in original.iter().zip(&duplicate) {
        assert_eq!(left.target(), right.target());
        assert_eq!(left.token(), right.token());
    }
    assert!(
        journal
            .reserve_host_branch_batch(&parent, &context, &key, &planned[..1], NOW)
            .is_err()
    );
    assert!(
        journal
            .publish_host_branch_batch(&parent, &context, &key, &planned[..1], NOW)
            .is_err()
    );
    assert!(
        journal
            .publish_host_branch_batch(
                &parent,
                &context,
                &key,
                &[planned[1].clone(), planned[0].clone()],
                NOW
            )
            .is_err()
    );
    journal
        .publish_host_branch_batch(&parent, &context, &key, &planned, NOW)
        .unwrap();
    let ready = journal
        .host_branch_data_route(&first, &context, DataKind::Exec, NOW)
        .unwrap();
    assert_eq!(ready.port().get(), 31_000);
    assert_eq!(ready.token(), original[0].token());
    assert!(
        journal
            .host_branch_data_route(&first, &context, DataKind::FileRead, 60_021)
            .is_err()
    );
    let mut foreign = first.clone();
    foreign.selector.operation.owner = "bravo".try_into().unwrap();
    assert!(
        journal
            .host_branch_data_route(&foreign, &context, DataKind::FileRead, NOW)
            .is_err()
    );
    let mut stale = first.clone();
    stale.parent.accepted_version += 1;
    assert!(
        journal
            .host_branch_data_route(&stale, &context, DataKind::FileRead, NOW)
            .is_err()
    );
}

#[test]
fn fenced_branch_cannot_route_or_reuse_its_port_before_exact_cleanup() {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, parent, context) = running(&directory.path().join("db"));
    journal.configure_host_branching(LIMITS).unwrap();
    let original = key(&parent, "batch-a", 10);
    let successor = key(&parent, "batch-b", 11);
    let planned = [target("a", 31_000), target("b", 31_001)];
    let new = [target("c", 31_000)];
    journal
        .reserve_host_branch_batch(&parent, &context, &original, &planned, NOW)
        .unwrap();
    journal
        .publish_host_branch_batch(&parent, &context, &original, &planned, NOW)
        .unwrap();
    let branch_a = access(&parent, &original, &planned[0].sandbox);
    let branch_b = access(&parent, &original, &planned[1].sandbox);
    let old = journal
        .host_branch_data_route(&branch_a, &context, DataKind::Exec, NOW)
        .unwrap();
    let close_a = Some(&planned[0].sandbox);
    assert!(
        journal
            .change_host_branch_close(
                &parent,
                &context,
                &original,
                NOW,
                HostBranchClose::ConfirmGone(close_a)
            )
            .is_err()
    );
    journal
        .change_host_branch_close(
            &parent,
            &context,
            &original,
            NOW,
            HostBranchClose::Begin(close_a),
        )
        .unwrap();
    assert!(
        journal
            .host_branch_data_route(&branch_a, &context, DataKind::Exec, NOW)
            .is_err()
    );
    assert!(
        journal
            .host_branch_data_route(&branch_b, &context, DataKind::FileRead, NOW)
            .is_ok()
    );
    assert!(
        journal
            .reserve_host_branch_batch(&parent, &context, &successor, &new, NOW)
            .is_err()
    );
    journal
        .change_host_branch_close(
            &parent,
            &context,
            &original,
            NOW,
            HostBranchClose::ConfirmGone(close_a),
        )
        .unwrap();
    journal
        .reserve_host_branch_batch(&parent, &context, &successor, &new, NOW)
        .unwrap();
    journal
        .publish_host_branch_batch(&parent, &context, &successor, &new, NOW)
        .unwrap();
    let branch_c = access(&parent, &successor, &new[0].sandbox);
    let ready = journal
        .host_branch_data_route(&branch_c, &context, DataKind::FileWrite, NOW)
        .unwrap();
    assert_eq!(ready.port(), old.port());
    assert_ne!(ready.token(), old.token());
    assert!(
        journal
            .host_branch_data_route(&branch_a, &context, DataKind::Exec, NOW)
            .is_err()
    );
}

fn unload_parent(parent: &LifecycleAccessIdentity) -> AcceptedLifecycleIntent {
    use sandproof_protocol::lifecycle::ExpectedSession;

    let mut unload = fixture::create("alpha", "session-a");
    unload.accepted_version = 2;
    unload.request.binding.expected = ExpectedSession::Version(1);
    unload.request.binding.key.sequence = 11.try_into().unwrap();
    unload.request.operation = LifecycleOperation::Unload {
        source_incarnation: parent.incarnation,
        capture: 1.try_into().unwrap(),
    };
    unload
}

#[test]
fn pending_and_closing_guest_work_both_block_native_parent_unload() {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, parent, context) = running(&directory.path().join("db"));
    journal.configure_host_branching(LIMITS).unwrap();
    let original = key(&parent, "batch-a", 10);
    let planned = [target("a", 31_000)];
    journal
        .reserve_host_branch_batch(&parent, &context, &original, &planned, NOW)
        .unwrap();

    let unload = unload_parent(&parent);
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &context, &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
    assert!(matches!(
        journal.lifecycle_work_state(&unload, &context),
        Err(JournalError::Conflict)
    ));
    journal
        .change_host_branch_close(
            &parent,
            &context,
            &original,
            NOW,
            HostBranchClose::Begin(None),
        )
        .unwrap();
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &context, &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
    journal
        .change_host_branch_close(
            &parent,
            &context,
            &original,
            NOW,
            HostBranchClose::ConfirmGone(None),
        )
        .unwrap();
    journal
        .record_lifecycle_intent(&unload, &context, &mut NeverCrash)
        .unwrap();
    let after_unload = key(&parent, "after-unload", 12);
    assert!(
        journal
            .reserve_host_branch_batch(&parent, &context, &after_unload, &planned, NOW)
            .is_err()
    );
}

#[test]
fn branch_snapshot_contains_only_published_routes_and_rejects_partial_close() {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, parent, context) = running(&directory.path().join("db"));
    journal.configure_host_branching(LIMITS).unwrap();
    let native = journal
        .current_branch_parent(&parent, &context, NOW)
        .unwrap();
    let original = key(&parent, "batch-a", 10);
    let planned = [target("a", 31_000), target("b", 31_001)];
    journal
        .reserve_host_branch_batch(&parent, &context, &original, &planned, NOW)
        .unwrap();
    let unload = unload_parent(&parent);
    assert!(matches!(
        journal.observe_lifecycle_branch_snapshot(&unload, &context, NOW),
        Err(JournalError::Conflict)
    ));
    let inspect = |journal: &ControllerJournal| {
        crate::controller::branching::observe_branch_snapshot(
            &journal.journal.connection,
            &unload,
            native.sandbox(),
            native.vm(),
            native.generation(),
        )
    };
    assert!(matches!(inspect(&journal), Err(JournalError::Conflict)));
    journal
        .publish_host_branch_batch(&parent, &context, &original, &planned, NOW)
        .unwrap();
    let frozen = inspect(&journal).unwrap();
    assert_eq!(frozen.members().len(), 2);
    assert!(
        serde_json::to_value(&frozen).unwrap()["members"][0]
            .get("token")
            .is_none()
    );
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &context, &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
    let branch = Some(&planned[0].sandbox);
    journal
        .change_host_branch_close(
            &parent,
            &context,
            &original,
            NOW,
            HostBranchClose::Begin(branch),
        )
        .unwrap();
    assert!(matches!(inspect(&journal), Err(JournalError::Conflict)));
    journal
        .change_host_branch_close(
            &parent,
            &context,
            &original,
            NOW,
            HostBranchClose::ConfirmGone(branch),
        )
        .unwrap();
    assert_eq!(inspect(&journal).unwrap().members(), &frozen.members()[1..]);
    let remaining = Some(&planned[1].sandbox);
    for close in [
        HostBranchClose::Begin(remaining),
        HostBranchClose::ConfirmGone(remaining),
    ] {
        journal
            .change_host_branch_close(&parent, &context, &original, NOW, close)
            .unwrap();
    }
    journal
        .record_lifecycle_intent(&unload, &context, &mut NeverCrash)
        .unwrap();
    assert!(
        journal
            .observe_lifecycle_branch_snapshot(&unload, &context, NOW)
            .unwrap()
            .members()
            .is_empty()
    );
    assert!(matches!(
        journal.observe_lifecycle_branch_snapshot(&unload, &context, i64::MAX),
        Err(JournalError::Conflict)
    ));
}

fn material_plan(
    parent: &LifecycleAccessIdentity,
) -> crate::controller::checkpoint_material::HostCheckpointMaterialPlan {
    let mut plan = crate::controller::checkpoint_material::tests::plan("capture-b", 20);
    plan.operation.deployment = parent.node.deployment_id.clone();
    plan.operation.owner = parent.operation.owner.clone();
    plan.source.node = parent.node.clone();
    plan.source.session = parent.session.clone();
    plan.source.incarnation = parent.incarnation;
    plan
}

fn material_root(directory: &Path, journal: &mut ControllerJournal) -> std::path::PathBuf {
    use std::os::unix::fs::DirBuilderExt as _;
    let root = directory.canonicalize().unwrap().join("materials");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    journal
        .configure_checkpoint_materials(
            &root,
            crate::controller::checkpoint_material::HostCheckpointMaterialLimits {
                max_checkpoints: 4,
                max_bytes: 1024 * 1024,
            },
        )
        .unwrap();
    root
}

#[test]
fn concurrent_checkpoint_capture_and_native_unload_commit_only_one_original_request() {
    use std::sync::{Arc, Barrier, Mutex};
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("db");
    let (mut journal, parent, context) = running(&db);
    let root = material_root(directory.path(), &mut journal);
    let unload = unload_parent(&parent);
    let plan = material_plan(&parent);
    let journal = Arc::new(Mutex::new(journal));
    let barrier = Arc::new(Barrier::new(3));
    let (capture_result, unload_result) = std::thread::scope(|scope| {
        let capture = scope.spawn(|| {
            barrier.wait();
            journal
                .lock()
                .unwrap()
                .reserve_checkpoint_materials(&root, &plan)
        });
        let pause = scope.spawn(|| {
            barrier.wait();
            journal
                .lock()
                .unwrap()
                .record_lifecycle_intent(&unload, &context, &mut NeverCrash)
        });
        barrier.wait();
        (capture.join().unwrap(), pause.join().unwrap())
    });
    assert!(matches!(
        (&capture_result, &unload_result),
        (Ok(_), Err(JournalError::Conflict)) | (Err(JournalError::Conflict), Ok(_))
    ));
    drop(journal);
    let mut reopened = fixture::open(&db);
    assert_eq!(
        reopened
            .checkpoint_material_status(&root, &plan)
            .unwrap()
            .is_some(),
        capture_result.is_ok(),
    );
    assert_eq!(
        reopened.lifecycle_work_state(&unload, &context).is_ok(),
        unload_result.is_ok()
    );
    // No second winner can appear on retry after reopening.
    if capture_result.is_ok() {
        assert!(matches!(
            reopened.record_lifecycle_intent(&unload, &context, &mut NeverCrash),
            Err(JournalError::Conflict)
        ));
    } else {
        assert!(matches!(
            reopened.reserve_checkpoint_materials(&root, &plan),
            Err(JournalError::Conflict)
        ));
    }
}

#[test]
fn adopted_material_allows_unload_after_exact_pending_reader_is_settled() {
    use crate::controller::checkpoint_material::{
        CheckpointMaterialBinding, CheckpointMaterialWork,
    };
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("db");
    let (mut journal, parent, context) = running(&db);
    let root = material_root(directory.path(), &mut journal);
    let unload = unload_parent(&parent);
    let plan = material_plan(&parent);
    journal.reserve_checkpoint_materials(&root, &plan).unwrap();
    journal
        .stage_checkpoint_materials(
            &root,
            &plan,
            &mut [&mut &b"process image"[..], &mut &b"delta file layer"[..]],
        )
        .unwrap();
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &context, &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
    let saved = journal.adopt_checkpoint_materials(&root, &plan).unwrap();

    let mut work = CheckpointMaterialWork {
        operation: plan.operation.clone(),
        node: plan.source.node.clone(),
        material: CheckpointMaterialBinding {
            checkpoint: plan.checkpoint.clone(),
            manifest: saved.manifest_sha256,
            adoption: saved.digest().unwrap(),
        },
        destination: Some(parent),
    };
    work.operation.sequence = 21.try_into().unwrap();
    let pending =
        journal.with_checkpoint_reader::<()>(&root, &work, |_| Err(JournalError::Conflict));
    assert!(matches!(pending, Err(JournalError::Conflict)));
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &context, &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
    journal.finish_checkpoint_reader(&root, &work).unwrap();
    journal
        .record_lifecycle_intent(&unload, &context, &mut NeverCrash)
        .unwrap();
    work.operation.sequence = 22.try_into().unwrap();
    assert!(matches!(
        journal.with_checkpoint_reader(&root, &work, |_| Ok(())),
        Err(JournalError::Conflict)
    ));
    assert_eq!(
        journal.checkpoint_material_status(&root, &plan).unwrap(),
        Some(
            crate::controller::checkpoint_material::HostCheckpointMaterialStatus::Adopted(
                Box::new(saved)
            )
        ),
    );
}

#[test]
fn pending_checkpoint_retirement_blocks_unload_until_original_cleanup() {
    use crate::controller::checkpoint_material::{
        CheckpointMaterialBinding, CheckpointMaterialWork,
    };
    use crate::{CheckpointMaterialCutoff, CheckpointMaterialRetirement};
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("db");
    let (mut journal, parent, context) = running(&db);
    let root = material_root(directory.path(), &mut journal);
    let unload = unload_parent(&parent);
    let plan = material_plan(&parent);
    journal.reserve_checkpoint_materials(&root, &plan).unwrap();
    journal
        .stage_checkpoint_materials(
            &root,
            &plan,
            &mut [&mut &b"process image"[..], &mut &b"delta file layer"[..]],
        )
        .unwrap();
    let saved = journal.adopt_checkpoint_materials(&root, &plan).unwrap();
    let mut operation = plan.operation.clone();
    operation.sequence = 21.try_into().unwrap();
    let reader = CheckpointMaterialWork {
        operation,
        node: plan.source.node.clone(),
        material: CheckpointMaterialBinding {
            checkpoint: plan.checkpoint.clone(),
            manifest: saved.manifest_sha256,
            adoption: saved.digest().unwrap(),
        },
        destination: Some(parent),
    };
    journal
        .with_checkpoint_reader(&root, &reader, |_| Ok(()))
        .unwrap();
    let retirement = crate::CheckpointMaterialRetirement {
        saving_operation: plan.operation,
        host: plan.source.node,
        checkpoint: plan.checkpoint,
        manifest: saved.manifest_sha256,
        adoption: saved.digest().unwrap(),
        cutoff: crate::CheckpointMaterialCutoff::Expired {
            at_ms: NOW.unsigned_abs(),
        },
    };
    assert!(
        journal
            .retire_checkpoint_materials(&root, &retirement, NOW)
            .unwrap()
            .is_none()
    );
    journal.finish_checkpoint_reader(&root, &reader).unwrap();
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &context, &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
    assert!(
        journal
            .retire_checkpoint_materials(&root, &retirement, NOW)
            .unwrap()
            .is_some()
    );
    journal
        .record_lifecycle_intent(&unload, &context, &mut NeverCrash)
        .unwrap();
}

#[test]
fn material_unload_gate_follows_auth_replay_and_original_sql_and_branch_errors() {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, parent, context) = running(&directory.path().join("db"));
    let _root = material_root(directory.path(), &mut journal);
    journal.configure_host_branching(LIMITS).unwrap();
    let original = key(&parent, "batch-a", 10);
    let planned = [target("a", 31_000)];
    journal
        .reserve_host_branch_batch(&parent, &context, &original, &planned, NOW)
        .unwrap();
    let unload = unload_parent(&parent);
    let config: (Vec<u8>, u32, i64) = journal
        .journal
        .connection
        .query_row(
            "SELECT root,max_checkpoints,max_bytes FROM host_checkpoint_material_config WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    let damage_material = |journal: &ControllerJournal| {
        assert_eq!(
            journal
                .journal
                .connection
                .execute("DELETE FROM host_checkpoint_material_config WHERE id=1", [],)
                .unwrap(),
            1
        );
    };
    damage_material(&journal);
    let mut foreign_center = unload.center.clone();
    foreign_center.center = "other-center".try_into().unwrap();
    let foreign = AuthenticatedCenterContext::from_verified_peer_registration(
        foreign_center,
        unload.request.binding.node.clone(),
    );
    journal.journal.connection.execute_batch(
        "CREATE TEMP TRIGGER fail_original_material_order BEFORE UPDATE ON controller_lifecycle_inbox
         BEGIN SELECT RAISE(ABORT, 'original inbox update before material'); END;",
    ).unwrap();
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &foreign, &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &context, &mut NeverCrash),
        Err(JournalError::Sqlite(rusqlite::Error::SqliteFailure(_, Some(message))))
            if message == "original inbox update before material"
    ));
    journal
        .journal
        .connection
        .execute_batch("DROP TRIGGER fail_original_material_order")
        .unwrap();
    // The old branch check reports the live reservation before the material
    // check can report the damaged registration.
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &context, &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
    for close in [
        HostBranchClose::Begin(None),
        HostBranchClose::ConfirmGone(None),
    ] {
        journal
            .change_host_branch_close(&parent, &context, &original, NOW, close)
            .unwrap();
    }
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &context, &mut NeverCrash),
        Err(JournalError::Sqlite(rusqlite::Error::QueryReturnedNoRows))
    ));
    journal
        .journal
        .connection
        .execute(
            "INSERT INTO host_checkpoint_material_config VALUES(1,2,?1,?2,?3)",
            rusqlite::params![config.0, config.1, config.2],
        )
        .unwrap();
    let accepted = journal
        .record_lifecycle_intent(&unload, &context, &mut NeverCrash)
        .unwrap();
    damage_material(&journal);
    journal
        .journal
        .connection
        .execute_batch(
            "CREATE TEMP TRIGGER fail_replay_save BEFORE UPDATE ON controller_lifecycle_inbox
         BEGIN SELECT RAISE(ABORT, 'replay must skip the write'); END;",
        )
        .unwrap();
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &foreign, &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
    assert_eq!(
        journal
            .record_lifecycle_intent(&unload, &context, &mut NeverCrash)
            .unwrap(),
        accepted
    );
}

#[test]
fn material_unload_gate_refusal_rolls_back_original_inbox_on_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("db");
    let (mut journal, parent, context) = running(&db);
    let root = material_root(directory.path(), &mut journal);
    let unload = unload_parent(&parent);
    let plan = material_plan(&parent);
    journal.reserve_checkpoint_materials(&root, &plan).unwrap();
    let inbox_bytes = |journal: &ControllerJournal| {
        journal
            .journal
            .connection
            .query_row(
                "SELECT state_json,sha256 FROM controller_lifecycle_inbox WHERE id=1",
                [],
                |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
            )
            .unwrap()
    };
    let inbox = inbox_bytes(&journal);
    let world = journal.world().unwrap();
    let undecided_material = journal.checkpoint_material_status(&root, &plan).unwrap();
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &context, &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
    drop(journal);
    let mut journal = fixture::open(&db);
    assert_eq!(inbox_bytes(&journal), inbox);
    assert_eq!(journal.world().unwrap(), world);
    assert_eq!(
        journal.checkpoint_material_status(&root, &plan).unwrap(),
        undecided_material
    );
    assert!(matches!(
        journal.lifecycle_work_state(&unload, &context),
        Err(JournalError::Conflict)
    ));
    journal
        .stage_checkpoint_materials(
            &root,
            &plan,
            &mut [&mut &b"process image"[..], &mut &b"delta file layer"[..]],
        )
        .unwrap();
    journal.adopt_checkpoint_materials(&root, &plan).unwrap();
    let accepted = journal
        .record_lifecycle_intent(&unload, &context, &mut NeverCrash)
        .unwrap();
    assert_eq!(
        journal.lifecycle_work_state(&unload, &context).unwrap(),
        accepted
    );
}

#[test]
fn material_unload_gate_preserves_unregistered_legacy_database() {
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("db");
    let (mut journal, parent, context) = running(&db);
    journal.configure_host_branching(LIMITS).unwrap();
    let material_schema_count =
        |journal: &ControllerJournal| {
            journal.journal.connection.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name GLOB 'host_checkpoint_material*'",
            [],
            |row| row.get::<_, u32>(0),
        ).unwrap()
        };
    assert_eq!(material_schema_count(&journal), 0);
    let unload = unload_parent(&parent);
    let accepted = journal
        .record_lifecycle_intent(&unload, &context, &mut NeverCrash)
        .unwrap();
    drop(journal);
    let reopened = fixture::open(&db);
    assert_eq!(material_schema_count(&reopened), 0);
    assert_eq!(
        reopened.lifecycle_work_state(&unload, &context).unwrap(),
        accepted
    );
}

#[test]
fn protected_branch_unload_records_exact_active_roster_and_rejects_changed_replay() {
    use crate::application::branching::BranchSnapshot;
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("db");
    let (mut journal, parent, context) = running(&db);
    journal.configure_host_branching(LIMITS).unwrap();
    let native = journal
        .current_branch_parent(&parent, &context, NOW)
        .unwrap();
    let key = key(&parent, "batch-a", 10);
    let targets = [target("a", 31_000)];
    journal
        .reserve_host_branch_batch(&parent, &context, &key, &targets, NOW)
        .unwrap();
    journal
        .publish_host_branch_batch(&parent, &context, &key, &targets, NOW)
        .unwrap();
    let unload = unload_parent(&parent);
    let full = crate::controller::branching::observe_branch_snapshot(
        &journal.journal.connection,
        &unload,
        native.sandbox(),
        native.vm(),
        native.generation(),
    )
    .unwrap();
    let empty = BranchSnapshot::from_observation(&unload, Vec::new()).unwrap();
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &context, &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
    assert!(matches!(
        journal.record_lifecycle_with_roster(&unload, &context, Some(&empty), &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
    let accepted = journal
        .record_lifecycle_with_roster(&unload, &context, Some(&full), &mut NeverCrash)
        .unwrap();
    drop(journal);
    let mut journal = fixture::open(&db);
    assert_eq!(
        journal.recorded_branch_roster(&unload, &context).unwrap(),
        Some(full.clone())
    );
    assert_eq!(
        journal
            .record_lifecycle_with_roster(&unload, &context, Some(&full), &mut NeverCrash)
            .unwrap(),
        accepted
    );
    assert!(matches!(
        journal.record_lifecycle_with_roster(&unload, &context, Some(&empty), &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
}

#[test]
fn protected_unload_checks_roster_before_material_and_rolls_back_tentative_roster() {
    use crate::application::branching::BranchSnapshot;
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("db");
    let (mut journal, parent, context) = running(&db);
    journal.configure_host_branching(LIMITS).unwrap();
    material_root(directory.path(), &mut journal);
    let native = journal
        .current_branch_parent(&parent, &context, NOW)
        .unwrap();
    let branch = key(&parent, "batch-a", 10);
    let targets = [target("a", 31_000)];
    journal
        .reserve_host_branch_batch(&parent, &context, &branch, &targets, NOW)
        .unwrap();
    journal
        .publish_host_branch_batch(&parent, &context, &branch, &targets, NOW)
        .unwrap();

    let unload = unload_parent(&parent);
    let full = crate::controller::branching::observe_branch_snapshot(
        &journal.journal.connection,
        &unload,
        native.sandbox(),
        native.vm(),
        native.generation(),
    )
    .unwrap();
    let empty = BranchSnapshot::from_observation(&unload, Vec::new()).unwrap();
    let observer =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let before = crate::controller::tests_support::unload_watch::read_inbox(&observer);
    journal
        .journal
        .connection
        .execute_batch(
            "CREATE TEMP TABLE original_material_config AS
             SELECT * FROM host_checkpoint_material_config;
             DELETE FROM host_checkpoint_material_config;",
        )
        .unwrap();

    let wrong =
        journal.record_lifecycle_with_roster(&unload, &context, Some(&empty), &mut NeverCrash);
    assert!(
        matches!(wrong, Err(JournalError::Conflict)),
        "protected roster rejection must precede material SQL: {wrong:?}",
    );
    assert!(journal.journal.connection.is_autocommit());
    assert_eq!(
        crate::controller::tests_support::unload_watch::read_inbox(&observer),
        before
    );
    assert!(matches!(
        journal.record_lifecycle_with_roster(&unload, &context, Some(&full), &mut NeverCrash),
        Err(JournalError::Sqlite(rusqlite::Error::QueryReturnedNoRows))
    ));
    assert!(journal.journal.connection.is_autocommit());
    assert_eq!(
        crate::controller::tests_support::unload_watch::read_inbox(&observer),
        before
    );

    journal
        .journal
        .connection
        .execute_batch(
            "INSERT INTO host_checkpoint_material_config SELECT * FROM original_material_config;",
        )
        .unwrap();
    let accepted = journal
        .record_lifecycle_with_roster(&unload, &context, Some(&full), &mut NeverCrash)
        .unwrap();
    drop(journal);
    let mut journal = fixture::open(&db);
    assert_eq!(
        journal.recorded_branch_roster(&unload, &context).unwrap(),
        Some(full.clone())
    );
    assert_eq!(
        journal
            .record_lifecycle_with_roster(&unload, &context, Some(&full), &mut NeverCrash)
            .unwrap(),
        accepted
    );
}

#[test]
fn native_unload_preserves_original_errors_and_replay_with_damaged_branch_ledger() {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, parent, context) = running(&directory.path().join("db"));
    journal.configure_host_branching(LIMITS).unwrap();
    let unload = unload_parent(&parent);
    let set_limit = |journal: &ControllerJournal, limit: u16| {
        journal
            .journal
            .connection
            .execute(
                "UPDATE controller_host_branch_config SET max_batches=?1",
                [limit],
            )
            .unwrap();
    };
    set_limit(&journal, 0);
    let mut foreign_center = unload.center.clone();
    foreign_center.center = "other-center".try_into().unwrap();
    let foreign = AuthenticatedCenterContext::from_verified_peer_registration(
        foreign_center,
        unload.request.binding.node.clone(),
    );
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &foreign, &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
    journal
        .journal
        .connection
        .execute_batch(
            "CREATE TEMP TRIGGER fail_original_save BEFORE UPDATE ON controller_lifecycle_inbox
             BEGIN SELECT RAISE(ABORT, 'original inbox save failed'); END;",
        )
        .unwrap();
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &context, &mut NeverCrash),
        Err(JournalError::Sqlite(rusqlite::Error::SqliteFailure(_, Some(message))))
            if message == "original inbox save failed"
    ));
    journal
        .journal
        .connection
        .execute_batch("DROP TRIGGER fail_original_save")
        .unwrap();
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &context, &mut NeverCrash),
        Err(JournalError::CorruptStore)
    ));
    assert!(matches!(
        journal.lifecycle_work_state(&unload, &context),
        Err(JournalError::Conflict)
    ));

    set_limit(&journal, LIMITS.max_batches);
    let accepted = journal
        .record_lifecycle_intent(&unload, &context, &mut NeverCrash)
        .unwrap();
    set_limit(&journal, 0);
    assert_eq!(
        journal
            .record_lifecycle_intent(&unload, &context, &mut NeverCrash)
            .unwrap(),
        accepted,
    );
}

#[test]
fn first_unload_preserves_branch_guard_then_exact_material_sql_error() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("db");
    let (mut journal, parent, context) = running(&path);
    journal.configure_host_branching(LIMITS).unwrap();
    material_root(directory.path(), &mut journal);
    let branch = key(&parent, "batch-a", 10);
    journal
        .reserve_host_branch_batch(&parent, &context, &branch, &[target("a", 31_000)], NOW)
        .unwrap();

    let unload = unload_parent(&parent);
    let observer =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let before = crate::controller::tests_support::unload_watch::read_inbox(&observer);
    let set_config = |journal: &ControllerJournal, missing| {
        let change = if missing {
            "DELETE FROM host_checkpoint_material_config"
        } else {
            "INSERT INTO host_checkpoint_material_config SELECT * FROM original_material_config"
        };
        journal.journal.connection.execute_batch(change).unwrap();
    };
    journal
        .journal
        .connection
        .execute_batch(
            "CREATE TEMP TABLE original_material_config AS
             SELECT * FROM host_checkpoint_material_config",
        )
        .unwrap();

    set_config(&journal, true);
    let result = journal.record_lifecycle_intent(&unload, &context, &mut NeverCrash);
    assert!(
        matches!(result, Err(JournalError::Conflict)),
        "old branch rejection must precede the material SQL error: {result:?}",
    );
    assert!(journal.journal.connection.is_autocommit());
    assert_eq!(
        crate::controller::tests_support::unload_watch::read_inbox(&observer),
        before
    );

    set_config(&journal, false);
    for action in [
        HostBranchClose::Begin(None),
        HostBranchClose::ConfirmGone(None),
    ] {
        journal
            .change_host_branch_close(&parent, &context, &branch, NOW, action)
            .unwrap();
    }
    set_config(&journal, true);
    assert!(matches!(
        journal.record_lifecycle_intent(&unload, &context, &mut NeverCrash),
        Err(JournalError::Sqlite(rusqlite::Error::QueryReturnedNoRows))
    ));
    assert!(journal.journal.connection.is_autocommit());
    assert_eq!(
        crate::controller::tests_support::unload_watch::read_inbox(&observer),
        before
    );

    set_config(&journal, false);
    let accepted = journal
        .record_lifecycle_intent(&unload, &context, &mut NeverCrash)
        .unwrap();
    set_config(&journal, true);
    assert_eq!(
        journal
            .record_lifecycle_intent(&unload, &context, &mut NeverCrash)
            .unwrap(),
        accepted,
    );
}

#[test]
fn unknown_branch_reservation_commit_reconciles_only_the_original_plan() {
    for commit_did_persist in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("db");
        let (mut journal, parent, context) = running(&path);
        journal.configure_host_branching(LIMITS).unwrap();
        let original = key(&parent, "batch-a", 10);
        let planned = [target("a", 31_000)];
        crate::controller::transaction::fail_next_commit(commit_did_persist);
        assert!(matches!(
            journal.reserve_host_branch_batch(&parent, &context, &original, &planned, NOW),
            Err(JournalError::CommitUncertain(_))
        ));
        drop(journal);
        let mut journal = fixture::open(&path);
        fixture::refresh_epoch(&mut journal);
        let recovered = journal.pending_host_branch_guest_plan(&parent, &context, &original, NOW);
        assert_eq!(recovered.is_ok(), commit_did_persist);
        let existing_token = recovered.ok().map(|rows| rows[0].token().to_owned());
        assert_eq!(
            journal
                .reserve_host_branch_batch(&parent, &context, &original, &planned, NOW)
                .unwrap(),
            HostBranchBatchPhase::Pending
        );
        let after = journal
            .pending_host_branch_guest_plan(&parent, &context, &original, NOW)
            .unwrap();
        if let Some(existing) = existing_token {
            assert_eq!(after[0].token(), existing);
        }
    }
}

#[test]
fn host_branch_quota_retires_with_exact_terminal_parent_window_and_rejects_old_replay() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("db");
    let (mut journal, original, context) = running(&path);
    journal
        .configure_host_branching(HostBranchLimits {
            max_batches: 2,
            ..LIMITS
        })
        .unwrap();
    let first = key(&original, "first", 10);
    let first_targets = [target("first", 31_000)];
    journal
        .reserve_host_branch_batch(&original, &context, &first, &first_targets, NOW)
        .unwrap();
    let create = fixture::create("alpha", "session-a");
    let local = journal
        .lifecycle_work_state(&create, &context)
        .unwrap()
        .local
        .unwrap();

    let (survivor, _) = admit_running(
        &mut journal,
        &fixture::create("bravo", "session-b"),
        &context,
    );
    let other = key(&survivor, "surviving", 10);
    let other_targets = [target("other", 31_000)];
    journal
        .reserve_host_branch_batch(&survivor, &context, &other, &other_targets, NOW)
        .unwrap();
    let other_token = journal
        .pending_host_branch_guest_plan(&survivor, &context, &other, NOW)
        .unwrap()[0]
        .token()
        .to_owned();
    let successor = key(&survivor, "next", 11);
    let successor_targets = [target("next", 31_001)];
    let must_retain_quota = |journal: &mut ControllerJournal| {
        assert!(matches!(
            journal.reserve_host_branch_batch(
                &survivor,
                &context,
                &successor,
                &successor_targets,
                NOW
            ),
            Err(JournalError::MaintenanceCapacity)
        ));
    };
    must_retain_quota(&mut journal);

    let close =
        confirm_terminal_branch_parent(&mut journal, &create, local, &context, must_retain_quota);
    crate::controller::transaction::fail_next_commit(false);
    assert!(matches!(
        journal.close_lifecycle_window(&close, &context, &mut NeverCrash),
        Err(JournalError::CommitUncertain(_))
    ));
    drop(journal);
    let mut journal = fixture::open(&path);
    fixture::refresh_epoch(&mut journal);
    must_retain_quota(&mut journal);

    crate::controller::transaction::fail_next_commit(true);
    assert!(matches!(
        journal.close_lifecycle_window(&close, &context, &mut NeverCrash),
        Err(JournalError::CommitUncertain(_))
    ));
    drop(journal);
    let mut journal = fixture::open(&path);
    fixture::refresh_epoch(&mut journal);
    let ack = journal
        .close_lifecycle_window(&close, &context, &mut NeverCrash)
        .unwrap();
    assert_eq!(ack.terminal, close.terminal);
    assert_eq!(ack.retired_through, close.terminal.request.retention.window);
    assert_eq!(
        journal
            .pending_host_branch_guest_plan(&survivor, &context, &other, NOW)
            .unwrap()[0]
            .token(),
        other_token,
    );
    assert!(matches!(
        journal.reserve_host_branch_batch(&original, &context, &first, &first_targets, NOW),
        Err(JournalError::Conflict)
    ));
    assert_eq!(
        journal
            .reserve_host_branch_batch(&survivor, &context, &successor, &successor_targets, NOW)
            .unwrap(),
        HostBranchBatchPhase::Pending,
    );
}

fn confirm_terminal_branch_parent(
    journal: &mut ControllerJournal,
    create: &AcceptedLifecycleIntent,
    local: InternalLocalBinding,
    context: &AuthenticatedCenterContext,
    must_retain_quota: impl Fn(&mut ControllerJournal),
) -> LifecycleWindowClose {
    let close = LifecycleWindowClose {
        terminal: TerminalLifecycleObservation {
            request: fixture::destroy(create),
            status: TerminalStatus::Cleaned,
        },
    };
    journal
        .record_lifecycle_intent(&close.terminal.request, context, &mut NeverCrash)
        .unwrap();
    assert!(matches!(
        journal.close_lifecycle_window(&close, context, &mut NeverCrash),
        Err(JournalError::UnresolvedAction)
    ));
    must_retain_quota(journal);

    crate::finish_accepted_kill(
        journal,
        local.sandbox,
        sandbox_controller_core::OperationId(2),
        &mut crate::controller::tests_support::worker,
    )
    .unwrap();
    let position = journal.host_slot_context(local.sandbox).unwrap().unwrap();
    assert!(
        journal
            .release_host_slot(
                position,
                |_| Err(crate::WorkerTransportError::ReplyLost),
                &mut NeverCrash
            )
            .is_err()
    );
    must_retain_quota(journal);
    journal
        .release_host_slot(position, |_| Ok(()), &mut NeverCrash)
        .unwrap();
    assert!(matches!(
        journal.close_lifecycle_window(&close, context, &mut NeverCrash),
        Err(JournalError::UnresolvedAction)
    ));
    must_retain_quota(journal);
    journal
        .confirm_lifecycle_terminal(&close.terminal, context, &mut NeverCrash)
        .unwrap();

    close
}

#[test]
fn close_window_rejects_branch_ledger_above_configured_limit() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("db");
    let (mut journal, original, context) = running(&path);
    journal.configure_host_branching(LIMITS).unwrap();
    let create = fixture::create("alpha", "session-a");
    let local = journal
        .lifecycle_work_state(&create, &context)
        .unwrap()
        .local
        .unwrap();

    for (name, sequence, port) in [("first", 10, 31_000), ("second", 11, 31_001)] {
        assert_eq!(
            journal
                .reserve_host_branch_batch(
                    &original,
                    &context,
                    &key(&original, name, sequence),
                    &[target(name, port)],
                    NOW,
                )
                .unwrap(),
            HostBranchBatchPhase::Pending
        );
    }
    let (survivor, _) = admit_running(
        &mut journal,
        &fixture::create("bravo", "session-b"),
        &context,
    );
    assert_eq!(
        journal
            .reserve_host_branch_batch(
                &survivor,
                &context,
                &key(&survivor, "surviving", 12),
                &[target("other", 31_000)],
                NOW,
            )
            .unwrap(),
        HostBranchBatchPhase::Pending
    );
    let successor = key(&survivor, "next", 13);
    let successor_targets = [target("next", 31_002)];
    let must_retain_quota = |journal: &mut ControllerJournal| {
        assert!(matches!(
            journal.reserve_host_branch_batch(
                &survivor,
                &context,
                &successor,
                &successor_targets,
                NOW
            ),
            Err(JournalError::MaintenanceCapacity)
        ));
    };
    let close =
        confirm_terminal_branch_parent(&mut journal, &create, local, &context, must_retain_quota);

    // All three records came from the native admission path. Lower just the
    // fixture's global limit so the last existing record must be observed.
    let max_batches = LIMITS.max_batches - 1;
    assert_eq!(
        journal
            .journal
            .connection
            .execute(
                "UPDATE controller_host_branch_config SET max_batches=?1 WHERE id=1",
                [max_batches],
            )
            .unwrap(),
        1
    );
    assert_eq!(
        journal.registered_host_branching().unwrap(),
        Some(HostBranchLimits {
            max_batches,
            ..LIMITS
        })
    );
    let ledger = branch_ledger_rows(&journal);
    let inbox = branch_inbox_row(&journal);
    assert_eq!(ledger.len(), usize::from(max_batches) + 1);

    let closed = journal.close_lifecycle_window(&close, &context, &mut NeverCrash);
    assert!(
        closed.is_err(),
        "RETIREMENT_LIMIT_TRUNCATION: CloseWindow accepted an over-capacity branch ledger"
    );
    assert!(matches!(closed, Err(JournalError::CorruptStore)));

    drop(journal);
    let mut journal = fixture::open(&path);
    assert!(
        branch_ledger_rows(&journal) == ledger,
        "retirement changed branch records"
    );
    assert!(
        branch_inbox_row(&journal) == inbox,
        "retirement changed the inbox"
    );
    fixture::refresh_epoch(&mut journal);
    must_retain_quota(&mut journal);
}

fn branch_ledger_rows(journal: &ControllerJournal) -> Vec<[Vec<u8>; 5]> {
    let mut statement = journal
        .journal
        .connection
        .prepare(
            "SELECT operation,parent,execution,record,sha256
             FROM controller_host_branch_batches ORDER BY operation",
        )
        .unwrap();
    let rows = statement
        .query_map([], |row| {
            Ok([
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ])
        })
        .unwrap();
    rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
}

fn branch_inbox_row(journal: &ControllerJournal) -> (Vec<u8>, Vec<u8>, i64) {
    journal
        .journal
        .connection
        .query_row(
            "SELECT state_json,sha256,reserve_bytes FROM controller_lifecycle_inbox WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap()
}

#[test]
fn original_save_claim_and_unload_exclude_each_other_before_any_capture_bytes() {
    use sandproof_protocol::checkpoint::{
        Action, Request, TargetExecution, TargetId, TargetPrecondition, host::SaveIntent,
    };
    use std::num::NonZeroU64;
    for capture_first in [true, false] {
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("db");
        let (mut journal, parent, context) = running(&db);
        let root = material_root(directory.path(), &mut journal);
        let unload = unload_parent(&parent);
        let material = material_plan(&parent);
        let intent = SaveIntent {
            operation: material.operation.clone(),
            request: Request {
                protocol_version: sandproof_protocol::checkpoint::PROTOCOL_VERSION,
                window: material.operation.window,
                sequence: material.operation.sequence,
                action: Action::Checkpoint {
                    expected: TargetPrecondition {
                        execution: TargetExecution {
                            target: TargetId::Original {
                                session: parent.session.clone(),
                            },
                            session: parent.session.clone(),
                            incarnation: parent.incarnation,
                            generation: material.source.generation,
                        },
                        version: 1,
                    },
                    retention_ms: None,
                },
            },
            node: parent.node.clone(),
            checkpoint: material.checkpoint.as_str().try_into().unwrap(),
            template_revision: material.template_revision,
            scope: material.scope,
            storage_bytes: NonZeroU64::new(1024).unwrap(),
            lifecycle_version: parent.accepted_version,
            checkpoint_expires_at_ms: 360_000,
            physical_parents: vec![],
        };
        if capture_first {
            assert!(
                journal
                    .admit_checkpoint_capture(&root, &intent, None, None)
                    .unwrap()
            );
            drop(journal);
            let mut journal = fixture::open(&db);
            assert!(journal.checkpoint_capture_started(&root, &intent).unwrap());
            assert!(matches!(
                journal.record_lifecycle_intent(&unload, &context, &mut NeverCrash),
                Err(JournalError::Conflict)
            ));
        } else {
            journal
                .record_lifecycle_intent(&unload, &context, &mut NeverCrash)
                .unwrap();
            assert!(matches!(
                journal.admit_checkpoint_capture(&root, &intent, None, None),
                Err(JournalError::Conflict)
            ));
            assert!(!journal.checkpoint_capture_started(&root, &intent).unwrap());
        }
    }
}
