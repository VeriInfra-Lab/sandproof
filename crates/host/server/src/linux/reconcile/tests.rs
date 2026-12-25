use super::super::{
    config::{NativeSettings, application_config},
    test_support::{resolve, settings},
};
use super::*;
use sandbox_controller_core::maintenance::slots::{HostBinding, HostSlotId};
use sandproof_controller_service::WorkerTransportError;
use sandproof_controller_service::application::host_slot_requires_launch_options;
use sandproof_node::HostObservation;
use std::{fs, path::PathBuf};

struct CredentialScratch(PathBuf);

impl Drop for CredentialScratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn credential_scratch() -> CredentialScratch {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = std::env::temp_dir().join(format!(
        "sandproof-credential-restart-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&directory).unwrap();
    CredentialScratch(directory)
}

fn context(vm: u64, previous: Option<u64>) -> HostSlotContext {
    HostSlotContext {
        position: HostSlotId(0),
        expected_previous: previous.map(core::VmId),
        binding: HostBinding {
            owner: core::TenantId(1),
            sandbox: core::SandboxId(vm),
            generation: 1,
            vm: core::VmId(vm),
            network: core::NetSlotId(vm),
        },
    }
}

fn audit(
    durable: &[(HostSlotContext, HostSlotPhase)],
    observed: &[(HostSlotContext, HostSlotPhase)],
) -> Result<(), Box<dyn Error>> {
    audit_host_slot_contexts(durable, observed, |_| true)
}

#[test]
fn startup_reopens_only_terminal_fence_without_any_launch_dispatch() {
    use sandproof_controller_service::{NeverCrash, kill};
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = std::env::temp_dir().join(format!(
        "sandproof-cancel-binding-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&directory).unwrap();
    let scratch = Scratch(directory);
    let config: NativeSettings = serde_json::from_value(settings()).unwrap();
    let bounded = resolve(settings());
    for claimed_opening_fence in [false, true] {
        let database = scratch.0.join(format!("{claimed_opening_fence}.db"));
        let mut journal = ControllerJournal::open_complete(
            &database,
            &config.namespace,
            bounded.clone(),
            config.maintenance.clone().unwrap(),
            0,
        )
        .unwrap();
        journal
            .admit_create(
                core::CreateRequest {
                    actor: core::Actor::Tenant(core::TenantId(1)),
                    owner: core::TenantId(1),
                    sandbox: core::SandboxId(1),
                    workspace: core::FsId(1),
                    file_policy: core::FilePolicyRef {
                        digest: core::PolicyDigest(1),
                    },
                    policy: core::NetworkPolicy::DenyAll,
                    operation: core::OperationId(1),
                },
                0,
                60,
                1024,
                application_config(&config, 1024).unwrap().limits,
                &mut NeverCrash,
            )
            .unwrap();
        if claimed_opening_fence {
            assert!(matches!(
                journal
                    .dispatch_next::<HostObservation, _>(
                        &mut |_| Err(WorkerTransportError::ConnectionLost),
                        &mut NeverCrash
                    )
                    .unwrap(),
                sandproof_controller_service::DispatchResult::OutcomeUnknown { .. }
            ));
        }
        assert!(
            kill::<HostObservation, _>(
                &mut journal,
                core::KillRequest {
                    actor: core::Actor::Tenant(core::TenantId(1)),
                    sandbox: core::SandboxId(1),
                    operation: core::OperationId(2),
                },
                &mut |_| Err(WorkerTransportError::ConnectionLost)
            )
            .is_err()
        );
        drop(journal);
        let journal = ControllerJournal::open_complete(
            &database,
            &config.namespace,
            bounded.clone(),
            config.maintenance.clone().unwrap(),
            1,
        )
        .unwrap();
        let world = journal.world().unwrap();
        let durable = journal.host_slot_inventory().unwrap();
        assert_eq!(durable.len(), 1);
        let audit = audit_host_slot_contexts(&durable, &[], |context| {
            can_install_host_slot_binding(&world, context.binding.sandbox)
        });
        assert_eq!(audit.is_ok(), !claimed_opening_fence);
        assert_eq!(journal.next_sandbox_id().unwrap().0, 2);
        let record = world.sandbox_record(core::SandboxId(1)).unwrap();
        assert!(record.current_vm.is_none());
        if !claimed_opening_fence {
            assert!(record.terminal);
            assert_eq!(record.phase, core::Phase::Revoking);
        }
    }
}

#[test]
fn startup_never_reconstructs_a_binding_after_host_work_was_claimed() {
    use HostSlotPhase::{Free, Occupied};
    let first = context(0, None);
    let second = context(1, Some(0));
    assert!(audit_host_slot_contexts(&[(first, Occupied)], &[], |_| false).is_err());
    assert!(audit_host_slot_contexts(&[(second, Occupied)], &[(first, Free)], |_| false).is_err());
    assert!(
        audit_host_slot_contexts(&[(second, Occupied)], &[(second, Occupied)], |_| false).is_ok()
    );
}

#[test]
fn startup_accepts_only_precise_bind_and_release_transaction_lag() {
    use HostSlotPhase::{Free, Occupied, Releasing};
    let first = context(0, None);
    assert!(audit(&[(first, Occupied)], &[]).is_ok());
    for phase in [Occupied, Releasing, Free] {
        assert!(audit(&[(first, phase)], &[(first, phase)]).is_ok());
    }
    for phase in [Occupied, Releasing, Free] {
        assert!(audit(&[(first, Releasing)], &[(first, phase)]).is_ok());
    }
    let second = context(1, Some(0));
    assert!(audit(&[(second, Occupied)], &[(first, Free)]).is_ok());
    assert!(audit(&[(second, Occupied)], &[]).is_err());
    assert!(audit(&[(second, Occupied)], &[(first, Occupied)]).is_err());
    assert!(audit(&[(second, Occupied)], &[(first, Releasing)]).is_err());
    assert!(audit(&[(second, Free)], &[(second, Releasing)]).is_err());
    assert!(audit(&[(second, Free)], &[]).is_err());
    assert!(audit(&[(second, Releasing)], &[]).is_err());
    assert!(audit(&[(second, Occupied)], &[(second, Releasing)]).is_err());
    assert!(audit(&[], &[(first, Free)]).is_err());
}

#[test]
fn startup_rejects_context_corruption_duplicates_and_stale_rebinding() {
    use HostSlotPhase::{Free, Occupied, Releasing};
    let old = context(1, None);
    let fresh = context(2, Some(1));
    for altered in [
        HostSlotContext {
            expected_previous: Some(core::VmId(99)),
            ..fresh
        },
        HostSlotContext {
            binding: HostBinding {
                owner: core::TenantId(2),
                ..fresh.binding
            },
            ..fresh
        },
        HostSlotContext {
            binding: HostBinding {
                network: core::NetSlotId(99),
                ..fresh.binding
            },
            ..fresh
        },
    ] {
        for phase in [Occupied, Releasing, Free] {
            assert!(audit(&[(fresh, phase)], &[(altered, phase)]).is_err());
        }
    }
    assert!(audit(&[(context(0, Some(1)), Occupied)], &[(old, Free)]).is_err());
    assert!(audit(&[(context(1, Some(1)), Occupied)], &[(old, Free)]).is_err());
    assert!(audit(&[(fresh, Occupied)], &[(fresh, Occupied); 2]).is_err());
    assert!(audit(&[(fresh, Occupied); 2], &[(fresh, Occupied)]).is_err());
    let same_vm = HostSlotContext {
        position: HostSlotId(1),
        ..fresh
    };
    assert!(audit(&[(fresh, Occupied), (same_vm, Occupied)], &[]).is_err());
}

#[test]
fn startup_only_isolates_typed_leaf_faults_with_the_original_generation() {
    for fault in [
        CredentialFault::Missing,
        CredentialFault::Unreadable,
        CredentialFault::Malformed,
        CredentialFault::TokenHashMismatch,
        CredentialFault::OriginalDigestMismatch,
    ] {
        assert_eq!(
            audit_launch_credential_binding(
                Some((7, [3; 32])),
                7,
                || panic!("original registration must not fall back to launch permission"),
                |digest| {
                    assert_eq!(digest, &[3; 32]);
                    Ok(LaunchCredentialStatus::Unavailable(fault))
                },
            )
            .unwrap(),
            Some(fault)
        );
    }
    assert!(
        audit_launch_credential_binding(
            Some((7, [3; 32])),
            8,
            || panic!("generation corruption must not fall back"),
            |_| panic!("generation corruption must be rejected before credential inspection"),
        )
        .is_err()
    );
}

#[test]
fn startup_credential_exceptions_never_swallow_authority_errors_or_missing_bindings() {
    assert!(
        audit_launch_credential_binding(
            Some((7, [3; 32])),
            7,
            || panic!("has original registration"),
            |_| Err("untrusted parent or changed launch configuration".into()),
        )
        .is_err()
    );
    for readable in [
        Ok(false),
        Err("malformed credential without original index".into()),
    ] {
        assert!(
            audit_launch_credential_binding(
                None,
                7,
                || readable,
                |_| panic!("missing original index cannot permit a local exception"),
            )
            .is_err()
        );
    }
    assert_eq!(
        audit_launch_credential_binding(
            None,
            7,
            || Ok(true),
            |_| panic!("no original digest exists"),
        )
        .unwrap(),
        None
    );
}

#[test]
fn a_bad_target_does_not_turn_an_intact_peer_into_a_startup_failure() {
    let statuses = [
        LaunchCredentialStatus::Unavailable(CredentialFault::Malformed),
        LaunchCredentialStatus::Intact,
    ];
    let faults = statuses
        .into_iter()
        .map(|status| {
            audit_launch_credential_binding(
                Some((1, [9; 32])),
                1,
                || panic!("original registration already available"),
                |_| Ok(status),
            )
        })
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(faults, [Some(CredentialFault::Malformed), None]);
}

fn settings_with_result_graphs(sandboxes: u64) -> serde_json::Value {
    let mut value = settings();
    let operations = value["maintenance"]["max_operations_per_sandbox"]
        .as_u64()
        .unwrap();
    // Each admitted instance reserves its entire N=8 result graph, even while
    // its original Create is pending/unknown: two instances need 16, not 10.
    value["bounded_host"]["maintenance"]["max_retained_results"] =
        serde_json::json!(sandboxes * operations);
    value
}

#[test]
fn reopening_with_a_local_credential_fault_preserves_the_original_unknown_occupancy() {
    use sandproof_controller_service::NeverCrash;
    const SANDBOXES: u64 = 2;
    let directory = credential_scratch();
    let database = directory.0.join("controller.db");
    let value = settings_with_result_graphs(SANDBOXES);
    let config: NativeSettings = serde_json::from_value(value.clone()).unwrap();
    let bounded = resolve(value);
    let mut journal = ControllerJournal::open_complete(
        &database,
        &config.namespace,
        bounded.clone(),
        config.maintenance.clone().unwrap(),
        0,
    )
    .unwrap();
    for id in 1..=SANDBOXES {
        journal
            .admit_create(
                core::CreateRequest {
                    actor: core::Actor::Tenant(core::TenantId(1)),
                    owner: core::TenantId(1),
                    sandbox: core::SandboxId(id),
                    workspace: core::FsId(id),
                    file_policy: core::FilePolicyRef {
                        digest: core::PolicyDigest(1),
                    },
                    policy: core::NetworkPolicy::DenyAll,
                    operation: core::OperationId(id),
                },
                0,
                60,
                1024,
                application_config(&config, 1024).unwrap().limits,
                &mut NeverCrash,
            )
            .unwrap();
        journal
            .register_data_credential(
                core::SandboxId(id),
                1,
                [u8::try_from(id).unwrap(); 32],
                &mut NeverCrash,
            )
            .unwrap();
    }
    assert!(matches!(
        journal
            .dispatch_next::<HostObservation, _>(
                &mut |_| Err(WorkerTransportError::ConnectionLost),
                &mut NeverCrash,
            )
            .unwrap(),
        sandproof_controller_service::DispatchResult::OutcomeUnknown { .. }
    ));
    let before = journal.world().unwrap();
    let slots = journal.host_slot_inventory().unwrap();
    let unknown = journal.uncertain_actions().unwrap();
    drop(journal);
    let journal = ControllerJournal::open_complete(
        &database,
        &config.namespace,
        bounded,
        config.maintenance.clone().unwrap(),
        1,
    )
    .unwrap();
    for (id, status, fault) in [
        (
            1,
            LaunchCredentialStatus::Unavailable(CredentialFault::Missing),
            Some(CredentialFault::Missing),
        ),
        (2, LaunchCredentialStatus::Intact, None),
    ] {
        assert_eq!(
            audit_launch_credential_binding(
                journal
                    .original_data_credential(core::SandboxId(id))
                    .unwrap(),
                1,
                || panic!("original credential remains registered after restart"),
                |_| Ok(status),
            )
            .unwrap(),
            fault
        );
        assert_eq!(
            journal
                .original_data_credential(core::SandboxId(id))
                .unwrap(),
            Some((1, [u8::try_from(id).unwrap(); 32]))
        );
    }
    assert_eq!(journal.world().unwrap(), before);
    assert_eq!(journal.host_slot_inventory().unwrap(), slots);
    assert_eq!(journal.uncertain_actions().unwrap(), unknown);
}

#[test]
#[allow(clippy::too_many_lines, reason = "end-to-end reopen regression test")]
fn startup_launch_options_includes_releasing_durable_slot_while_physical_is_occupied() {
    use HostSlotPhase::{Free, Occupied, Releasing};
    use sandproof_controller_service::{HostEvidence, NeverCrash, finish_admitted_create, kill};
    use sandproof_protocol::{ResourceEvidence, ResourceRef, WorkOutcome, WorkReceipt};

    #[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    struct TestEvidence {
        resource: ResourceRef,
        command: core::Command,
    }
    impl ResourceEvidence for TestEvidence {
        fn resource(&self) -> &ResourceRef {
            &self.resource
        }
    }
    impl HostEvidence for TestEvidence {
        fn validates(&self, command: &core::Command) -> bool {
            &self.command == command
        }
    }
    let mut worker = |action: &WorkAction<core::EffectId>| -> Result<WorkReceipt<TestEvidence>, WorkerTransportError> {
        Ok(WorkReceipt {
            identity: action.identity.clone(),
            outcome: WorkOutcome::ObservedSuccess(TestEvidence {
                resource: action.identity.resource.clone(),
                command: action.command.command().clone(),
            }),
        })
    };

    // 1. Exhaustive truth table for pure guard `host_slot_requires_launch_options`.
    for durable in [Occupied, Releasing, Free] {
        for observed in [None, Some(Occupied), Some(Releasing), Some(Free)] {
            let expected =
                matches!(durable, Occupied | Releasing) && matches!(observed, Some(Occupied));
            assert_eq!(
                host_slot_requires_launch_options(durable, observed),
                expected,
                "durable={durable:?} observed={observed:?}"
            );
        }
    }

    // 2. Real SQLite reopen crash scenario: durable committed `Releasing` via
    //    `release_host_slot` (`BeginRelease`) before SIGKILL, while physical host
    //    slot is still `Occupied` (`t = 5.40 s` mid-pause crash window).
    let directory = credential_scratch();
    let database = directory.0.join("releasing-restart.db");
    let value = settings();
    let config: NativeSettings = serde_json::from_value(value.clone()).unwrap();
    let bounded = resolve(value);
    let sandbox = core::SandboxId(1);
    let slot_context = {
        let mut journal = ControllerJournal::open_complete(
            &database,
            &config.namespace,
            bounded.clone(),
            config.maintenance.clone().unwrap(),
            0,
        )
        .unwrap();
        journal
            .admit_create(
                core::CreateRequest {
                    actor: core::Actor::Tenant(core::TenantId(1)),
                    owner: core::TenantId(1),
                    sandbox,
                    workspace: core::FsId(1),
                    file_policy: core::FilePolicyRef {
                        digest: core::PolicyDigest(1),
                    },
                    policy: core::NetworkPolicy::DenyAll,
                    operation: core::OperationId(1),
                },
                0,
                60,
                1024,
                application_config(&config, 1024).unwrap().limits,
                &mut NeverCrash,
            )
            .unwrap();
        finish_admitted_create(&mut journal, sandbox, core::OperationId(1), &mut worker).unwrap();
        kill(
            &mut journal,
            core::KillRequest {
                actor: core::Actor::Tenant(core::TenantId(1)),
                sandbox,
                operation: core::OperationId(2),
            },
            &mut worker,
        )
        .unwrap();
        let (slot_context, phase) = journal.host_slot_inventory().unwrap()[0];
        assert_eq!(phase, Occupied);
        // Simulate SIGKILL right after durable `BeginRelease` commits and before
        // physical host-slot release finishes.
        assert!(
            journal
                .release_host_slot(
                    slot_context,
                    |_| Err(WorkerTransportError::ConnectionLost),
                    &mut NeverCrash,
                )
                .is_err()
        );
        slot_context
    };

    // Reopen fresh journal from disk and verify cold-start audit + launch options.
    let reopened = ControllerJournal::open_complete(
        &database,
        &config.namespace,
        bounded,
        config.maintenance.unwrap(),
        1,
    )
    .unwrap();
    let durable = reopened.host_slot_inventory().unwrap();
    assert_eq!(durable, vec![(slot_context, Releasing)]);

    let physical_occupied = vec![(slot_context, Occupied)];
    audit_host_slot_contexts(&durable, &physical_occupied, |_| false).unwrap();

    let launches = startup_launch_options(&durable, &physical_occupied, |id| {
        Ok(reopened.create_options(id)?)
    })
    .unwrap();
    assert_eq!(
        launches.len(),
        1,
        "(durable=Releasing, physical=Occupied) must supply launch options to inventory_with_launch_options"
    );
    let (launch_context, launch_options) = launches.get(&sandbox).unwrap();
    assert_eq!(*launch_context, slot_context);
    assert_eq!(*launch_options, reopened.create_options(sandbox).unwrap());

    // Once the physical host slot has moved to Releasing or Free, inventory_with
    // skips it via `retiring`, so startup_launch_options must omit it without
    // even querying create_options.
    for physical_phase in [Releasing, Free] {
        let observed = vec![(slot_context, physical_phase)];
        audit_host_slot_contexts(&durable, &observed, |_| false).unwrap();
        let launches = startup_launch_options(&durable, &observed, |_| {
            panic!("retired/free physical slot must not query create_options")
        })
        .unwrap();
        assert!(launches.is_empty());
    }
}

#[test]
fn startup_inventory_pure_decisions_cover_all_wal_lag_and_audit_branches() {
    use HostSlotPhase::{Free, Occupied, Releasing};
    let first = context(1, None);
    let second = context(2, Some(1));
    let other_pos = HostSlotContext {
        position: HostSlotId(1),
        ..second
    };

    // Uniqueness and ownership classifiers.
    assert_eq!(
        classify_slot_record_uniqueness(true, true),
        SlotRecordUniqueness::Unique
    );
    for (p, v) in [(false, true), (true, false), (false, false)] {
        assert_eq!(
            classify_slot_record_uniqueness(p, v),
            SlotRecordUniqueness::DuplicatePositionOrVmId
        );
    }
    assert_eq!(
        classify_observed_slot_ownership(true),
        ObservedSlotOwnership::MatchedDurable
    );
    assert_eq!(
        classify_observed_slot_ownership(false),
        ObservedSlotOwnership::OrphanObserved
    );

    // Context-pair admission across all 6 legal WAL lag pairs and rejections.
    assert_eq!(
        audit_host_slot_context_pair(first, Occupied, None, true),
        ContextPairAdmission::AdmitFreshInstall
    );
    assert_eq!(
        audit_host_slot_context_pair(first, Occupied, None, false),
        ContextPairAdmission::RejectInstallForbidden
    );
    assert_eq!(
        audit_host_slot_context_pair(second, Occupied, None, true),
        ContextPairAdmission::RejectBindingMismatch
    );
    assert_eq!(
        audit_host_slot_context_pair(second, Occupied, Some((first, Free)), true),
        ContextPairAdmission::AdmitRebindAfterFree
    );
    assert_eq!(
        audit_host_slot_context_pair(other_pos, Occupied, Some((first, Free)), true),
        ContextPairAdmission::RejectBindingMismatch
    );
    assert_eq!(
        audit_host_slot_context_pair(context(1, Some(1)), Occupied, Some((first, Free)), true),
        ContextPairAdmission::RejectNonMonotoneVmId
    );
    assert_eq!(
        audit_host_slot_context_pair(second, Occupied, Some((first, Free)), false),
        ContextPairAdmission::RejectInstallForbidden
    );
    assert_eq!(
        audit_host_slot_context_pair(first, Occupied, Some((first, Occupied)), false),
        ContextPairAdmission::AdmitExactMatch
    );
    assert_eq!(
        audit_host_slot_context_pair(first, Releasing, Some((first, Occupied)), false),
        ContextPairAdmission::AdmitReleaseLagOccupied
    );
    for retiring in [Releasing, Free] {
        assert_eq!(
            audit_host_slot_context_pair(first, Releasing, Some((first, retiring)), false),
            ContextPairAdmission::AdmitReleaseLagRetiring
        );
    }
    assert_eq!(
        audit_host_slot_context_pair(first, Free, Some((first, Free)), false),
        ContextPairAdmission::AdmitFreeTombstone
    );
    for (dp, op) in [
        (Occupied, Some(Releasing)),
        (Releasing, None),
        (Free, None),
        (Free, Some(Occupied)),
        (Free, Some(Releasing)),
    ] {
        assert_eq!(
            audit_host_slot_context_pair(first, dp, op.map(|p| (first, p)), true),
            ContextPairAdmission::RejectInvalidPhaseLag
        );
    }

    // Launch-option action agrees with `host_slot_requires_launch_options` everywhere.
    for durable in [Occupied, Releasing, Free] {
        for observed in [None, Some(Occupied), Some(Releasing), Some(Free)] {
            let expected = if host_slot_requires_launch_options(durable, observed) {
                StartupSlotLaunchAction::IncludeLaunchOptions
            } else {
                StartupSlotLaunchAction::SkipSlot
            };
            assert_eq!(startup_slot_launch_action(durable, observed), expected);
        }
    }
}

fn base_observed_slot_audit_input() -> ObservedSlotAuditInput {
    ObservedSlotAuditInput {
        sandbox_phase: core::Phase::Running,
        helper_pending: false,
        prepare_flags: ObservedPrepareFlags {
            aborted_unlaunched: false,
            failed_prepare_reclaimed: false,
        },
        claim_present: false,
        process_state: ObservedProcessState::Stopped,
        resources: ObservedPhysicalResources {
            has_network: false,
            has_disk: false,
            has_cgroup: false,
        },
        uncertain_prepare: UncertainPrepareStatus::NotQueried,
        vm_record: Some(ObservedVmRecordAudit {
            identity_matches: true,
            reclaimed: false,
        }),
        network_record: Some(ObservedNetworkRecordAudit {
            identity_matches: true,
            reclaimed: false,
        }),
    }
}

#[test]
fn audit_observed_slot_state_covers_all_audit_and_lazy_query_branches() {
    let base = base_observed_slot_audit_input();
    assert_eq!(
        audit_observed_slot_state(base),
        ObservedSlotAuditAction::Accept
    );
    assert_eq!(
        audit_observed_slot_state(ObservedSlotAuditInput {
            helper_pending: true,
            process_state: ObservedProcessState::LiveOrUnknown,
            sandbox_phase: core::Phase::Destroyed,
            ..base
        }),
        ObservedSlotAuditAction::AcceptHelperPending
    );
    assert_eq!(
        audit_observed_slot_state(ObservedSlotAuditInput {
            prepare_flags: ObservedPrepareFlags {
                aborted_unlaunched: true,
                failed_prepare_reclaimed: false,
            },
            process_state: ObservedProcessState::Stopped,
            ..base
        }),
        ObservedSlotAuditAction::RejectFailedPrepareResidue
    );
    let claim_missing_proc = ObservedSlotAuditInput {
        claim_present: true,
        process_state: ObservedProcessState::Absent,
        ..base
    };
    assert_eq!(
        audit_observed_slot_state(claim_missing_proc),
        ObservedSlotAuditAction::RequireCurrentUncertainPrepare
    );
    assert_eq!(
        audit_observed_slot_state(ObservedSlotAuditInput {
            uncertain_prepare: UncertainPrepareStatus::Matched,
            ..claim_missing_proc
        }),
        ObservedSlotAuditAction::Accept
    );
    assert_eq!(
        audit_observed_slot_state(ObservedSlotAuditInput {
            uncertain_prepare: UncertainPrepareStatus::Absent,
            ..claim_missing_proc
        }),
        ObservedSlotAuditAction::RejectClaimWithoutProcess
    );
    assert_eq!(
        audit_observed_slot_state(ObservedSlotAuditInput {
            sandbox_phase: core::Phase::Destroyed,
            ..claim_missing_proc
        }),
        ObservedSlotAuditAction::RejectClaimWithoutProcess
    );
}

#[test]
fn audit_observed_slot_state_covers_vm_network_and_destroyed_branches() {
    let base = base_observed_slot_audit_input();
    assert_eq!(
        audit_observed_slot_state(ObservedSlotAuditInput {
            vm_record: Some(ObservedVmRecordAudit {
                identity_matches: false,
                reclaimed: false,
            }),
            ..base
        }),
        ObservedSlotAuditAction::RejectVmIdentityMismatch
    );
    assert_eq!(
        audit_observed_slot_state(ObservedSlotAuditInput {
            vm_record: Some(ObservedVmRecordAudit {
                identity_matches: true,
                reclaimed: true,
            }),
            resources: ObservedPhysicalResources {
                has_disk: true,
                ..base.resources
            },
            ..base
        }),
        ObservedSlotAuditAction::RejectReclaimedVmResidue
    );
    assert_eq!(
        audit_observed_slot_state(ObservedSlotAuditInput {
            network_record: Some(ObservedNetworkRecordAudit {
                identity_matches: false,
                reclaimed: false,
            }),
            ..base
        }),
        ObservedSlotAuditAction::RejectNetworkIdentityMismatch
    );
    assert_eq!(
        audit_observed_slot_state(ObservedSlotAuditInput {
            network_record: Some(ObservedNetworkRecordAudit {
                identity_matches: true,
                reclaimed: true,
            }),
            resources: ObservedPhysicalResources {
                has_network: true,
                ..base.resources
            },
            ..base
        }),
        ObservedSlotAuditAction::RejectReclaimedNetworkResidue
    );
    assert_eq!(
        audit_observed_slot_state(ObservedSlotAuditInput {
            sandbox_phase: core::Phase::Destroyed,
            process_state: ObservedProcessState::LiveOrUnknown,
            ..base
        }),
        ObservedSlotAuditAction::RejectDestroyedLiveVm
    );
}
