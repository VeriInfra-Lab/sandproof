use super::*;

fn fixture(count: u16) -> (OperationKey, ForkRequest, ForkAdmission) {
    let operation = OperationKey {
        deployment: "deployment".try_into().unwrap(),
        owner: "tenant".try_into().unwrap(),
        window: 2.try_into().unwrap(),
        sequence: 4.try_into().unwrap(),
    };
    let request = ForkRequest {
        checkpoint: "checkpoint-b".try_into().unwrap(),
        count: NonZeroU16::new(count).unwrap(),
    };
    let environment = ForkEnvironment {
        owner: operation.owner.clone(),
        node: NodeIdentity {
            deployment_id: operation.deployment.clone(),
            node_id: "host".try_into().unwrap(),
            node_generation: 1.try_into().unwrap(),
        },
        template_revision: "training-template".try_into().unwrap(),
        trust_domain: "training-domain".try_into().unwrap(),
    };
    let source = PublishedSource {
        checkpoint: request.checkpoint.clone(),
        original_session: "original-parent".try_into().unwrap(),
        material_digest: ContentDigest::from_sha256([2; 32]),
        environment: environment.clone(),
    };
    let placement = ForkPlacement {
        execution: ForkExecution {
            session: "managed-parent".try_into().unwrap(),
            incarnation: 1.try_into().unwrap(),
            environment,
        },
        batch: "original-batch".try_into().unwrap(),
        targets: (0..count)
            .map(|ordinal| BranchTarget {
                sandbox: format!("branch-original-batch-{ordinal}")
                    .try_into()
                    .unwrap(),
                port: NonZeroU16::new(BranchRelayPort::FIRST + ordinal).unwrap(),
            })
            .collect(),
    };
    let admission = ForkAdmission {
        source,
        original_parent: OriginalParent::Destroyed,
        placement,
        available_branches: usize::from(MAX_HOT_FANOUT_BRANCHES),
        available_managed_vms: 1,
    };
    (operation, request, admission)
}

fn reserve(
    operation: &OperationKey,
    request: &ForkRequest,
    admission: ForkAdmission,
) -> HistoricalForkPlan {
    let AdmissionDecision::Reserve(plan) =
        plan_fork(operation, request, None, || Ok(admission)).unwrap()
    else {
        panic!("new operation must reserve its original plan");
    };
    *plan
}

fn receipt<'a>(plan: &'a HistoricalForkPlan, outcome: HostOutcome<'a>) -> ForkReceipt<'a> {
    ForkReceipt {
        operation: plan.operation(),
        source: plan.source(),
        placement: plan.placement(),
        outcome,
    }
}

#[test]
fn full_exact_batches_publish_only_for_the_placed_execution() {
    for count in [1, 2, 4] {
        let (key, request, admission) = fixture(count);
        let plan = reserve(&key, &request, admission);
        let targets = &plan.placement().targets;
        let all_ready = receipt(&plan, HostOutcome::AllReady(targets));
        let execution = &plan.placement().execution;
        for stale in [
            None,
            Some(ForkExecution {
                incarnation: execution.incarnation.checked_next().unwrap(),
                ..execution.clone()
            }),
        ] {
            assert_eq!(
                reconcile_fork(&plan, BatchPhase::Pending, stale.as_ref(), Some(all_ready)),
                Ok(BatchDecision::Hold)
            );
        }
        let short = receipt(&plan, HostOutcome::AllReady(&targets[..targets.len() - 1]));
        assert_eq!(
            reconcile_fork(&plan, BatchPhase::Pending, Some(execution), Some(short)),
            Err(ForkError::InvalidPlan)
        );
        let mut other_targets = targets.clone();
        other_targets[0].port = NonZeroU16::new(BranchRelayPort::LAST).unwrap();
        let changed = receipt(&plan, HostOutcome::AllReady(&other_targets));
        assert_eq!(
            reconcile_fork(&plan, BatchPhase::Pending, Some(execution), Some(changed)),
            Err(ForkError::InvalidPlan)
        );
        assert_eq!(
            reconcile_fork(&plan, BatchPhase::Pending, Some(execution), Some(all_ready)),
            Ok(BatchDecision::Publish)
        );
        assert_eq!(
            reconcile_fork(&plan, BatchPhase::Ready, Some(execution), Some(all_ready)),
            Ok(BatchDecision::Hold)
        );
    }
}

#[test]
fn kth_failure_requires_cleanup_confirmation_with_no_late_publication() {
    let (key, request, admission) = fixture(4);
    let plan = reserve(&key, &request, admission);
    let execution = Some(&plan.placement().execution);
    for ordinal in 0..4 {
        let reason = BranchStartFailure::GuestSetupFailed;
        let failure = receipt(&plan, HostOutcome::TargetFailed { ordinal, reason });
        assert_eq!(
            reconcile_fork(&plan, BatchPhase::Pending, execution, Some(failure)),
            Ok(BatchDecision::BeginCleanup(reason))
        );
        assert_eq!(
            reconcile_fork(&plan, BatchPhase::CleaningUp, execution, Some(failure)),
            Ok(BatchDecision::Hold)
        );
    }
    let forged = receipt(
        &plan,
        HostOutcome::TargetFailed {
            ordinal: 4,
            reason: BranchStartFailure::GuestSetupFailed,
        },
    );
    assert_eq!(
        reconcile_fork(&plan, BatchPhase::Pending, execution, Some(forged)),
        Err(ForkError::InvalidPlan)
    );
    let ready = receipt(&plan, HostOutcome::AllReady(&plan.placement().targets));
    assert_eq!(
        reconcile_fork(&plan, BatchPhase::CleaningUp, execution, Some(ready)),
        Ok(BatchDecision::Hold)
    );
    assert_eq!(
        reconcile_fork(&plan, BatchPhase::CleaningUp, execution, None),
        Ok(BatchDecision::Hold)
    );
    let cleaned = receipt(&plan, HostOutcome::BatchCleaned);
    for (phase, decision) in [
        (BatchPhase::Pending, BatchDecision::Hold),
        (BatchPhase::CleaningUp, BatchDecision::ConfirmCleanup),
        (BatchPhase::Terminal, BatchDecision::Hold),
    ] {
        assert_eq!(
            reconcile_fork(&plan, phase, None, Some(cleaned)),
            Ok(decision)
        );
    }
}

#[test]
fn offline_parent_replays_the_same_allocation_for_the_original_key() {
    for availability in [OriginalParent::Paused, OriginalParent::Destroyed] {
        let (key, request, mut admission) = fixture(1);
        admission.original_parent = availability;
        let plan = reserve(&key, &request, admission);
        for _ in 0..2 {
            assert_eq!(
                plan_fork(&key, &request, Some(&plan), || panic!(
                    "must replay before admission"
                )),
                Ok(AdmissionDecision::Replay(&plan))
            );
        }
        let changed = ForkRequest {
            count: NonZeroU16::new(2).unwrap(),
            ..request
        };
        assert_eq!(
            plan_fork(&key, &changed, Some(&plan), || panic!(
                "must report key conflict"
            )),
            Err(ForkError::Conflict)
        );
        assert!(plan.managed_parent());
        assert_eq!(
            &plan.batch_identity().parent,
            &plan.placement().execution.session
        );
        assert_ne!(plan.batch_identity().parent, plan.source().original_session);
        assert_eq!(plan.batch_identity().checkpoint, plan.source().checkpoint);
    }
}

#[test]
fn original_parent_exit_cannot_fence_the_managed_execution() {
    let (key, request, admission) = fixture(2);
    let plan = reserve(&key, &request, admission);
    let source = ContentDigest::from_sha256([3; 32]);
    let mut old_placement = plan.placement().clone();
    old_placement.execution.session = plan.source().original_session.clone();
    let exit = ForkReceipt {
        placement: &old_placement,
        ..receipt(&plan, HostOutcome::ExecutionExited { source })
    };
    assert_eq!(
        reconcile_fork(&plan, BatchPhase::Pending, None, Some(exit)),
        Err(ForkError::Conflict)
    );
    let mut other_source = plan.source().clone();
    other_source.material_digest = ContentDigest::from_sha256([7; 32]);
    let exit = ForkReceipt {
        source: &other_source,
        ..receipt(&plan, HostOutcome::ExecutionExited { source })
    };
    assert_eq!(
        reconcile_fork(&plan, BatchPhase::Pending, None, Some(exit)),
        Err(ForkError::Conflict)
    );
    let exit = receipt(&plan, HostOutcome::ExecutionExited { source });
    for phase in [
        BatchPhase::Pending,
        BatchPhase::Ready,
        BatchPhase::CleaningUp,
    ] {
        assert_eq!(
            reconcile_fork(&plan, phase, None, Some(exit)),
            Ok(BatchDecision::FenceExecution { source })
        );
    }
}

#[test]
fn admission_rejects_over_budget_incompatible_or_ambiguous_placement() {
    let (key, request, valid) = fixture(4);
    for (admission, error) in [
        (
            ForkAdmission {
                available_branches: 3,
                ..valid.clone()
            },
            ForkError::Capacity,
        ),
        (
            ForkAdmission {
                available_managed_vms: 0,
                ..valid.clone()
            },
            ForkError::Capacity,
        ),
        (
            ForkAdmission {
                original_parent: OriginalParent::Uncertain,
                ..valid.clone()
            },
            ForkError::Conflict,
        ),
    ] {
        assert_eq!(
            plan_fork(&key, &request, None, || Ok(admission)),
            Err(error)
        );
    }
    for environment in [
        ForkEnvironment {
            trust_domain: "other-domain".try_into().unwrap(),
            ..valid.source.environment.clone()
        },
        ForkEnvironment {
            template_revision: "other-template".try_into().unwrap(),
            ..valid.source.environment.clone()
        },
        ForkEnvironment {
            owner: "other-tenant".try_into().unwrap(),
            ..valid.source.environment.clone()
        },
        ForkEnvironment {
            node: NodeIdentity {
                node_id: "other-host".try_into().unwrap(),
                ..valid.source.environment.node.clone()
            },
            ..valid.source.environment.clone()
        },
    ] {
        let mut wrong = valid.clone();
        wrong.placement.execution.environment = environment;
        assert_eq!(
            plan_fork(&key, &request, None, || Ok(wrong)),
            Err(ForkError::InvalidPlan)
        );
    }
    let mut invalid = valid.clone();
    invalid.placement.targets[1].port = invalid.placement.targets[0].port;
    assert_eq!(
        plan_fork(&key, &request, None, || Ok(invalid)),
        Err(ForkError::InvalidPlan)
    );
    let mut invalid = valid;
    invalid.placement.execution.session = invalid.source.original_session.clone();
    assert_eq!(
        plan_fork(&key, &request, None, || Ok(invalid)),
        Err(ForkError::Conflict)
    );
}

#[test]
fn reclaim_waits_for_last_branch_original_allocation_and_no_other_holds() {
    let (key, request, mut admission) = fixture(2);
    let managed = reserve(&key, &request, admission.clone());
    let empty = ParentHolds {
        reserved_branches: 0,
        unresolved_operations: 0,
        required_references: 0,
    };
    let execution = &managed.placement().execution;
    for holds in [
        ParentHolds {
            reserved_branches: 1,
            ..empty
        },
        ParentHolds {
            unresolved_operations: 1,
            ..empty
        },
        ParentHolds {
            required_references: 1,
            ..empty
        },
    ] {
        assert!(!can_reclaim_parent(&managed, &key, execution, holds));
    }
    let another_key = OperationKey {
        sequence: key.sequence.checked_next().unwrap(),
        ..key.clone()
    };
    assert!(!can_reclaim_parent(
        &managed,
        &another_key,
        execution,
        empty
    ));
    let later = ForkExecution {
        incarnation: execution.incarnation.checked_next().unwrap(),
        ..execution.clone()
    };
    assert!(!can_reclaim_parent(&managed, &key, &later, empty));
    assert!(can_reclaim_parent(&managed, &key, execution, empty));

    admission.placement.execution.session = admission.source.original_session.clone();
    admission.original_parent = OriginalParent::Running(admission.placement.execution.clone());
    admission.available_managed_vms = 0;
    let original = reserve(&key, &request, admission);
    assert!(!original.managed_parent());
    assert!(!can_reclaim_parent(
        &original,
        &key,
        &original.placement().execution,
        empty
    ));
}

#[test]
fn original_batch_record_reopens_after_failure_with_ports_still_reserved() {
    use crate::branch_batch::BranchBatchRecord;
    use sandproof_controller_service::application::branching::{
        PublicBranchBatchRequest, PublicBranchBatchResult,
    };

    let (key, request, admission) = fixture(4);
    let plan = reserve(&key, &request, admission);
    let identity = plan.batch_identity();
    let targets = &plan.placement().targets;
    let mut record = BranchBatchRecord::reserve(
        key.clone(),
        identity.clone(),
        PublicBranchBatchRequest {
            window: key.window,
            sequence: key.sequence,
            expected_version: 1,
            checkpoint: request.checkpoint,
            count: request.count,
        },
        targets.clone(),
        4,
    )
    .unwrap();
    assert_eq!(
        record.public_result().result,
        PublicBranchBatchResult::Pending {}
    );
    assert!(
        targets
            .iter()
            .all(|target| record.target(&target.sandbox).is_none())
    );

    let failure = receipt(
        &plan,
        HostOutcome::TargetFailed {
            ordinal: 2,
            reason: BranchStartFailure::GuestSetupFailed,
        },
    );
    let BatchDecision::BeginCleanup(reason) = reconcile_fork(
        &plan,
        BatchPhase::Pending,
        Some(&plan.placement().execution),
        Some(failure),
    )
    .unwrap() else {
        panic!("failure after two starts must record cleanup");
    };
    record.begin_cleanup(reason);
    let mut record: BranchBatchRecord =
        serde_json::from_slice(&serde_json::to_vec(&record).unwrap()).unwrap();
    assert_eq!(record.reserved(), 4);
    assert_eq!(
        record.public_result().result,
        PublicBranchBatchResult::CleaningUp {}
    );
    assert!(
        targets
            .iter()
            .all(|target| record.target(&target.sandbox).is_none())
    );

    let cleaned = receipt(&plan, HostOutcome::BatchCleaned);
    assert_eq!(
        reconcile_fork(&plan, BatchPhase::CleaningUp, None, Some(cleaned)),
        Ok(BatchDecision::ConfirmCleanup)
    );
    record.confirm_cleanup(&identity).unwrap();
    assert_eq!(record.reserved(), 0);
    assert_eq!(
        record.public_result().result,
        PublicBranchBatchResult::Failed { reason }
    );
}
