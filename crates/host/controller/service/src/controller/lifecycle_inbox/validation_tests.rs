//! The original six certificate/private-owner regressions on current intents.
use super::*;
use crate::controller::{lifecycle_inbox::tests as fixture, tests_support as workflow_fixture};
use crate::{
    CrashInjector, CrashPoint, InternalAdmission, LifecycleWorkState, NeverCrash,
    templates::TemplateBinding,
};
use sandproof_protocol::lifecycle::{LifecycleWindowClose, TerminalStatus};

struct Stop(CrashPoint);
impl CrashInjector for Stop {
    fn hit(&mut self, point: CrashPoint) -> Result<(), JournalError> {
        if point == self.0 {
            Err(JournalError::InjectedCrash(point))
        } else {
            Ok(())
        }
    }
}
fn context() -> AuthenticatedCenterContext {
    let request = fixture::create("1", "session-a");
    AuthenticatedCenterContext::from_verified_peer_registration(
        request.center,
        request.request.binding.node,
    )
}
fn inputs() -> (AcceptedLifecycleIntent, InternalAdmission, Publication) {
    let mut admission = fixture::admission();
    let mut binding = admission.template.local.clone();
    let candidate_id = "a".repeat(32);
    binding.template_id = format!("tpl-{candidate_id}");
    binding.owner = Some(1);
    binding.kernel.path = "/center-metadata/kernel".into();
    binding.rootfs.path = "/center-metadata/rootfs".into();
    let value = Publication {
        candidate_id,
        binding,
        image_digest: format!("sha256:{}", "c".repeat(64)),
        free_bytes: 2048,
        min_free_bytes: 1024,
        state: PublicationState::Checking,
        checked: false,
        validation_sandbox: None,
        validation_certificate: None,
        failure: None,
    };
    admission
        .template
        .local
        .template_id
        .clone_from(&value.binding.template_id);
    admission.template.local.owner = Some(1);
    admission.template.local.kernel.path = "/protected-cache/kernel".into();
    admission.template.local.rootfs.path = "/protected-cache/rootfs".into();
    admission.template.registered = value.binding.clone();
    admission.template.digest = value.binding.canonical_digest().unwrap();
    let mut create = fixture::create("1", "session-a");
    let LifecycleOperation::Create {
        create: parameters, ..
    } = &mut create.request.operation
    else {
        panic!()
    };
    parameters.template_digest = admission.template.digest;
    parameters.options = serde_json::to_vec(&crate::CreateOptions {
        networking: Some(crate::CreateNetworking {
            allow_internet_access: Some(false),
            network: None,
        }),
        ..crate::CreateOptions::default()
    })
    .unwrap();
    (create, admission, value)
}
fn revision(create: &AcceptedLifecycleIntent) -> &ResourceId {
    let LifecycleOperation::Create {
        create: parameters, ..
    } = &create.request.operation
    else {
        panic!()
    };
    &parameters.template_revision
}
fn terminal(create: &AcceptedLifecycleIntent) -> TerminalLifecycleObservation {
    let mut request = fixture::destroy(create);
    request.request.binding.key.sequence = create
        .request
        .binding
        .key
        .sequence
        .get()
        .checked_add(1)
        .unwrap()
        .try_into()
        .unwrap();
    TerminalLifecycleObservation {
        request,
        status: TerminalStatus::Cleaned,
    }
}
fn finish(
    journal: &mut ControllerJournal,
    create: &AcceptedLifecycleIntent,
    admission: InternalAdmission,
    activate: bool,
) -> (InternalLocalBinding, TerminalLifecycleObservation) {
    journal
        .record_lifecycle_intent(create, &context(), &mut NeverCrash)
        .unwrap();
    let local = journal
        .admit_lifecycle_create(create, &context(), admission, &mut NeverCrash)
        .unwrap()
        .local
        .unwrap();
    if activate {
        crate::finish_admitted_create_timed(
            journal,
            local.sandbox,
            local.operation,
            &mut workflow_fixture::worker,
            &mut || Ok(20),
        )
        .unwrap();
    }
    let terminal = terminal(create);
    journal
        .record_lifecycle_intent(&terminal.request, &context(), &mut NeverCrash)
        .unwrap();
    if activate {
        crate::finish_accepted_kill(
            journal,
            local.sandbox,
            core::OperationId(2),
            &mut workflow_fixture::worker,
        )
        .unwrap();
    } else {
        crate::finish_compensating_create(
            journal,
            local.sandbox,
            local.operation,
            &mut workflow_fixture::worker,
        )
        .unwrap();
    }
    assert!(
        !journal
            .lifecycle_destroy_cleaned(&terminal.request, &context())
            .unwrap()
    );
    (local, terminal)
}
fn release(
    journal: &mut ControllerJournal,
    local: InternalLocalBinding,
    terminal: &TerminalLifecycleObservation,
) {
    let position = journal.host_slot_context(local.sandbox).unwrap().unwrap();
    journal
        .release_host_slot(position, |_| Ok(()), &mut NeverCrash)
        .unwrap();
    assert!(
        journal
            .lifecycle_destroy_cleaned(&terminal.request, &context())
            .unwrap()
    );
}
fn retire(journal: &mut ControllerJournal, terminal: &TerminalLifecycleObservation) {
    journal
        .confirm_lifecycle_terminal(terminal, &context(), &mut NeverCrash)
        .unwrap();
    journal
        .close_lifecycle_window(
            &LifecycleWindowClose {
                terminal: terminal.clone(),
            },
            &context(),
            &mut NeverCrash,
        )
        .unwrap();
}
fn successor(first: &AcceptedLifecycleIntent) -> AcceptedLifecycleIntent {
    let mut next = first.clone();
    next.retention.window = 2.try_into().unwrap();
    next.request.binding.session = "next-private-sandbox".try_into().unwrap();
    next.request.binding.key.window = 11.try_into().unwrap();
    next
}

#[test]
fn validation_original_success_and_no_activation_failure_require_exact_release() {
    for activate in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let mut journal = fixture::initialize(&path);
        let (create, admission, value) = inputs();
        let (local, terminal) = finish(&mut journal, &create, admission, activate);
        assert!(
            journal
                .lifecycle_validation_evidence(
                    &create,
                    &terminal,
                    revision(&create),
                    &value,
                    &context()
                )
                .is_err()
        );
        release(&mut journal, local, &terminal);
        let mut native = value.clone();
        native.binding = journal
            .create_options(local.sandbox)
            .unwrap()
            .template
            .unwrap();
        native.checked = activate;
        native.state = if activate {
            PublicationState::Ready
        } else {
            PublicationState::Failed
        };
        native.failure = (!activate).then_some(PublicationFailure::Interrupted);
        let original =
            evidence::make_certificate(&journal.world().unwrap(), &native, local.sandbox).unwrap();
        native.validation_certificate = Some(original.clone());
        evidence::validate_publication(&native).unwrap();
        let before = journal.world().unwrap();
        let changes = journal.journal.connection.total_changes();
        let result = journal
            .lifecycle_validation_evidence(
                &create,
                &terminal,
                revision(&create),
                &value,
                &context(),
            )
            .unwrap();
        let (mapping, certificate) = result.admitted().unwrap();
        assert_eq!(mapping.sandbox, local.sandbox);
        assert_eq!(mapping.create_operation, local.operation);
        assert_eq!(certificate.activation.is_some(), activate);
        assert_eq!(certificate, &original);
        assert_eq!(
            certificate.outcome,
            if activate {
                PublicationState::Ready
            } else {
                PublicationState::Failed
            }
        );
        assert_eq!(
            mapping.descriptor.kernel.path,
            std::path::Path::new("/protected-cache/kernel")
        );
        assert_eq!(certificate.binding, mapping.descriptor);
        result.validate_for(&create, &terminal, &value).unwrap();
        assert_eq!(journal.world().unwrap(), before);
        assert_eq!(journal.journal.connection.total_changes(), changes);
        drop(journal);
        let journal = fixture::open(&path);
        assert_eq!(
            journal
                .lifecycle_validation_evidence(
                    &create,
                    &terminal,
                    revision(&create),
                    &value,
                    &context()
                )
                .unwrap(),
            result
        );
    }
}

fn assert_wrong_validation_bindings(
    journal: &ControllerJournal,
    create: &AcceptedLifecycleIntent,
    terminal: &sandproof_protocol::lifecycle::TerminalLifecycleObservation,
    value: &Publication,
) {
    for index in 0..9 {
        let mut wrong = create.clone();
        match index {
            0 => wrong.request.binding.key.owner = "2".try_into().unwrap(),
            1 => wrong.request.binding.node.node_generation = 2.try_into().unwrap(),
            2 => wrong.request.binding.node.node_id = "wrong".try_into().unwrap(),
            3 => wrong.request.binding.session = "wrong".try_into().unwrap(),
            4 => wrong.request.binding.key.sequence = 9.try_into().unwrap(),
            5 => wrong.accepted_version = 2,
            6 => wrong.request.binding.key.window = 2.try_into().unwrap(),
            7 => wrong.retention.window = 2.try_into().unwrap(),
            _ => wrong.center.center = "foreign".try_into().unwrap(),
        }
        assert!(
            journal
                .lifecycle_validation_evidence(
                    &wrong,
                    terminal,
                    revision(create),
                    value,
                    &context()
                )
                .is_err()
        );
    }
    for index in 0..4 {
        let mut wrong = value.clone();
        match index {
            0 => wrong.binding.owner = Some(2),
            1 => wrong.binding.kernel.path = "/untrusted-do-not-open/remote".into(),
            2 => wrong.binding.rootfs.sha256 = "d".repeat(64),
            _ => wrong.checked = true,
        }
        assert!(
            journal
                .lifecycle_validation_evidence(
                    create,
                    terminal,
                    revision(create),
                    &wrong,
                    &context()
                )
                .is_err()
        );
    }
}

#[test]
fn validation_identity_descriptor_and_unknown_mapping_never_issue_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let mut journal = fixture::initialize(&dir.path().join("db"));
    let (create, admission, value) = inputs();
    journal
        .record_lifecycle_intent(&create, &context(), &mut NeverCrash)
        .unwrap();
    let empty_terminal = terminal(&create);
    assert!(
        journal
            .lifecycle_validation_evidence(
                &create,
                &empty_terminal,
                revision(&create),
                &value,
                &context()
            )
            .is_err()
    );
    journal
        .record_lifecycle_intent(&empty_terminal.request, &context(), &mut NeverCrash)
        .unwrap();
    let no_admission = journal
        .lifecycle_validation_evidence(
            &create,
            &empty_terminal,
            revision(&create),
            &value,
            &context(),
        )
        .unwrap();
    assert_eq!(no_admission.outcome, ValidationOutcome::NotAdmitted);
    assert!(no_admission.admitted().is_none());
    let mut create = create;
    create.request.binding.session = "validation-second".try_into().unwrap();
    create.retention.slot = 2;
    create.request.binding.key.sequence = 3.try_into().unwrap();
    let (local, terminal) = finish(&mut journal, &create, admission, true);
    release(&mut journal, local, &terminal);
    let before = journal.world().unwrap();
    let changes = journal.journal.connection.total_changes();
    assert_wrong_validation_bindings(&journal, &create, &terminal, &value);
    assert!(
        journal
            .lifecycle_validation_evidence(
                &create,
                &terminal,
                &"wrong-revision".try_into().unwrap(),
                &value,
                &context()
            )
            .is_err()
    );
    let mut foreign_center = create.center.clone();
    foreign_center.center = "foreign".try_into().unwrap();
    let foreign = AuthenticatedCenterContext::from_verified_peer_registration(
        foreign_center,
        create.request.binding.node.clone(),
    );
    assert!(
        journal
            .lifecycle_validation_evidence(&create, &terminal, revision(&create), &value, &foreign)
            .is_err()
    );
    let mut pending = terminal.clone();
    pending.status = TerminalStatus::Pending;
    assert!(
        journal
            .lifecycle_validation_evidence(&create, &pending, revision(&create), &value, &context())
            .is_err()
    );
    assert_eq!(journal.world().unwrap(), before);
    assert_eq!(journal.journal.connection.total_changes(), changes);
}

#[test]
fn validation_after_window_retirement_uses_original_native_owner_not_global_number() {
    let dir = tempfile::tempdir().unwrap();
    let mut journal = fixture::initialize(&dir.path().join("db"));
    let (first, admission, value) = inputs();
    let (local, terminal) = finish(&mut journal, &first, admission.clone(), true);
    release(&mut journal, local, &terminal);
    retire(&mut journal, &terminal);
    assert!(
        journal
            .lifecycle_validation_evidence(&first, &terminal, revision(&first), &value, &context())
            .is_err()
    );
    let next = successor(&first);
    let (local, terminal) = finish(&mut journal, &next, admission, true);
    assert_eq!(local.owner, core::TenantId(2));
    release(&mut journal, local, &terminal);
    let result = journal
        .lifecycle_validation_evidence(&next, &terminal, revision(&next), &value, &context())
        .unwrap();
    assert_eq!(next.request.binding.key.owner.as_str(), "1");
    let (mapping, certificate) = result.admitted().unwrap();
    assert_eq!(mapping.owner, 2);
    assert_eq!(mapping.descriptor.owner, Some(2));
    assert_eq!(certificate.owner, 2);
    assert_eq!(certificate.binding, mapping.descriptor);
}

#[test]
fn validation_encoding_exact_limit_succeeds_and_overflow_fails_before_full_buffer() {
    let value = vec!["finite"; 100];
    let ordinary = serde_json::to_vec(&value).unwrap();
    assert_eq!(
        evidence::encode_bounded(&value, ordinary.len()).unwrap(),
        ordinary
    );
    assert!(matches!(
        evidence::encode_bounded(&value, ordinary.len() - 1),
        Err(JournalError::MaintenanceCapacity)
    ));
}

#[test]
fn validation_without_admission_still_requires_the_original_restricted_create_options() {
    for index in 0..4 {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = fixture::initialize(&dir.path().join("db"));
        let (mut create, _, value) = inputs();
        let LifecycleOperation::Create {
            create: parameters, ..
        } = &mut create.request.operation
        else {
            panic!()
        };
        let mut options: crate::CreateOptions =
            serde_json::from_slice(&parameters.options).unwrap();
        match index {
            0 => {
                options
                    .env_vars
                    .insert("USER_INPUT".into(), "not-validation".into());
            }
            1 => {
                options
                    .metadata
                    .insert("user-input".into(), "not-validation".into());
            }
            2 => options.networking = None,
            _ => options.networking.as_mut().unwrap().allow_internet_access = Some(true),
        }
        parameters.options = serde_json::to_vec(&options).unwrap();
        journal
            .record_lifecycle_intent(&create, &context(), &mut NeverCrash)
            .unwrap();
        let terminal = terminal(&create);
        journal
            .record_lifecycle_intent(&terminal.request, &context(), &mut NeverCrash)
            .unwrap();
        assert!(
            journal
                .lifecycle_destroy_cleaned(&terminal.request, &context())
                .unwrap()
        );
        assert!(
            journal
                .lifecycle_validation_evidence(
                    &create,
                    &terminal,
                    revision(&create),
                    &value,
                    &context()
                )
                .is_err()
        );
    }
}

#[test]
fn private_template_across_windows_rejects_foreign_or_changed_global_binding_without_allocation() {
    let dir = tempfile::tempdir().unwrap();
    let mut journal = fixture::initialize(&dir.path().join("db"));
    let (first, admission, _) = inputs();
    let (local, terminal) = finish(&mut journal, &first, admission.clone(), true);
    release(&mut journal, local, &terminal);
    retire(&mut journal, &terminal);
    let next = successor(&first);
    journal
        .record_lifecycle_intent(&next, &context(), &mut NeverCrash)
        .unwrap();
    let before = journal.world().unwrap();
    let allocator = journal.next_sandbox_id().unwrap();
    for index in 0..4 {
        let mut changed = admission.clone();
        match index {
            0 => changed.template.local.owner = Some(2),
            1 => changed.template.local.revision = "r2".into(),
            2 => changed.template.local.kernel.sha256 = "d".repeat(64),
            _ => changed.template.registered.rootfs.path = "/changed-center-rootfs".into(),
        }
        assert!(
            journal
                .admit_lifecycle_create(&next, &context(), changed, &mut NeverCrash)
                .is_err()
        );
        assert_eq!(journal.world().unwrap(), before);
        assert_eq!(journal.next_sandbox_id().unwrap(), allocator);
    }
    let local = journal
        .admit_lifecycle_create(&next, &context(), admission, &mut NeverCrash)
        .unwrap()
        .local
        .unwrap();
    assert_eq!(local.owner, core::TenantId(2));
}

#[test]
fn private_template_global_binding_and_native_projection_commit_together_across_windows() {
    for point in [CrashPoint::BeforeCommit, CrashPoint::AfterCommit] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let mut journal = fixture::initialize(&path);
        let (first, admission, _) = inputs();
        let (local, terminal) = finish(&mut journal, &first, admission.clone(), true);
        release(&mut journal, local, &terminal);
        retire(&mut journal, &terminal);
        let next = successor(&first);
        journal
            .record_lifecycle_intent(&next, &context(), &mut NeverCrash)
            .unwrap();
        assert!(matches!(
            journal.admit_lifecycle_create(&next, &context(), admission.clone(), &mut Stop(point)),
            Err(crate::AdmissionError::Journal(JournalError::InjectedCrash(
                _
            )))
        ));
        drop(journal);
        let mut journal = fixture::open(&path);
        let attached = journal
            .lifecycle_work_state(&next, &context())
            .unwrap()
            .local;
        assert_eq!(attached.is_some(), point == CrashPoint::AfterCommit);
        let immutable: Vec<u8> = journal
            .journal
            .connection
            .query_row(
                "SELECT binding_json FROM admitted_templates WHERE template_id=?1",
                [&admission.template.local.template_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<TemplateBinding>(&immutable).unwrap(),
            admission.template.registered
        );
        fixture::refresh_epoch(&mut journal);
        let retry = journal
            .admit_lifecycle_create(&next, &context(), admission, &mut NeverCrash)
            .unwrap();
        let local = retry.local.unwrap();
        if let Some(original) = attached {
            assert_eq!(local, original);
        }
        assert_eq!(local.owner, core::TenantId(2));
        assert_eq!(
            journal
                .create_options(local.sandbox)
                .unwrap()
                .template
                .unwrap()
                .owner,
            Some(2)
        );
        assert_eq!(journal.world().unwrap().sandbox_records().len(), 2);
    }
}

fn whole_root_revision(
    intent: &mut AcceptedLifecycleIntent,
    admission: &mut InternalAdmission,
    revision: &str,
    rootfs_digest: char,
) {
    for binding in [
        &mut admission.template.local,
        &mut admission.template.registered,
    ] {
        binding.template_id = "wholecheckpoint".into();
        binding.revision = revision.into();
        binding.rootfs.sha256 = rootfs_digest.to_string().repeat(64);
    }
    admission.template.revision = format!("wholecheckpoint-{revision}").try_into().unwrap();
    admission.template.digest = admission.template.registered.canonical_digest().unwrap();
    let LifecycleOperation::Create { create, .. } = &mut intent.request.operation else {
        panic!()
    };
    create.template_revision = admission.template.revision.clone();
    create.template_digest = admission.template.digest;
}

#[test]
fn authenticated_wholecheckpoint_revisions_survive_reopen_and_reject_changed_binding() {
    for (first_revision, first_digest, next_revision, next_digest) in
        [("v6", 'b', "v7", 'c'), ("v7", 'c', "v6", 'b')]
    {
        for durable in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("db");
            let mut journal = fixture::initialize(&path);
            let (mut first, mut first_admission, _) = inputs();
            whole_root_revision(
                &mut first,
                &mut first_admission,
                first_revision,
                first_digest,
            );
            let (first_local, terminal) =
                finish(&mut journal, &first, first_admission.clone(), true);
            let first_options = journal.create_options(first_local.sandbox).unwrap();
            release(&mut journal, first_local, &terminal);
            retire(&mut journal, &terminal);

            let mut next = successor(&first);
            let mut next_admission = first_admission;
            whole_root_revision(&mut next, &mut next_admission, next_revision, next_digest);
            journal
                .record_lifecycle_intent(&next, &context(), &mut NeverCrash)
                .unwrap();
            crate::controller::transaction::fail_next_commit(durable);
            assert!(matches!(
                journal.admit_lifecycle_create(
                    &next,
                    &context(),
                    next_admission.clone(),
                    &mut NeverCrash
                ),
                Err(crate::AdmissionError::Journal(
                    JournalError::CommitUncertain(_)
                ))
            ));
            drop(journal);
            let mut journal = fixture::open(&path);
            fixture::refresh_epoch(&mut journal);
            let attached = journal
                .lifecycle_work_state(&next, &context())
                .unwrap()
                .local;
            assert_eq!(attached.is_some(), durable);
            assert_eq!(has_revision_table(&journal), durable);
            assert_eq!(
                journal.create_options(first_local.sandbox).unwrap(),
                first_options
            );
            let (next_local, terminal) = finish(&mut journal, &next, next_admission.clone(), true);
            if let Some(original) = attached {
                assert_eq!(next_local, original);
            }
            let next_options = journal.create_options(next_local.sandbox).unwrap();
            assert_eq!(
                next_options.template.as_ref().unwrap().revision,
                next_revision
            );
            let binding: Vec<u8> = journal
                .journal
                .connection
                .query_row(
                    "SELECT binding_json FROM admitted_lifecycle_template_revisions
                 WHERE template_id='wholecheckpoint' AND revision=?1",
                    [next_revision],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(
                binding,
                serde_json::to_vec(&next_admission.template.registered).unwrap()
            );
            release(&mut journal, next_local, &terminal);
            retire(&mut journal, &terminal);

            let mut changed = successor(&next);
            changed.retention.window = 3.try_into().unwrap();
            changed.request.binding.session = "changed-revision".try_into().unwrap();
            changed.request.binding.key.window = 12.try_into().unwrap();
            whole_root_revision(&mut changed, &mut next_admission, next_revision, 'd');
            journal
                .record_lifecycle_intent(&changed, &context(), &mut NeverCrash)
                .unwrap();
            let next_id = journal.next_sandbox_id().unwrap();
            assert!(matches!(
                journal.admit_lifecycle_create(
                    &changed,
                    &context(),
                    next_admission,
                    &mut NeverCrash
                ),
                Err(crate::AdmissionError::InvalidCreateOptions)
            ));
            assert_eq!(journal.next_sandbox_id().unwrap(), next_id);
            assert_eq!(
                journal.create_options(next_local.sandbox).unwrap(),
                next_options
            );
        }
    }
}

fn record_and_admit(
    journal: &mut ControllerJournal,
    intent: &AcceptedLifecycleIntent,
    admission: InternalAdmission,
) -> Result<LifecycleWorkState, crate::AdmissionError> {
    journal
        .record_lifecycle_intent(intent, &context(), &mut NeverCrash)
        .unwrap();
    journal.admit_lifecycle_create(intent, &context(), admission, &mut NeverCrash)
}

#[test]
fn registered_wholecheckpoint_revision_preserves_owner_and_trusted_binding() {
    for (original_owner, new_owner) in [
        (Some(1), Some(2)),
        (Some(1), None),
        (None, Some(2)),
        (None, None),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = fixture::initialize(&dir.path().join("db"));
        let mut first = fixture::create("1", "session-a");
        let mut first_admission = fixture::admission();
        first_admission.template.local.owner = original_owner;
        first_admission.template.registered.owner = original_owner;
        whole_root_revision(&mut first, &mut first_admission, "v6", 'b');
        assert!(
            record_and_admit(&mut journal, &first, first_admission)
                .unwrap()
                .local
                .is_some()
        );

        let mut next = fixture::create("2", "session-b");
        let mut new = fixture::admission();
        new.template.local.owner = new_owner;
        new.template.registered.owner = new_owner;
        whole_root_revision(&mut next, &mut new, "v7", 'c');
        assert!(
            new.validate_create_binding(
                match &next.request.operation {
                    LifecycleOperation::Create { create, .. } => create,
                    _ => panic!(),
                },
                &next.request.binding.key.owner
            )
            .is_ok()
        );
        let next_id = journal.next_sandbox_id().unwrap();
        let before = journal.world().unwrap();
        let mut wrong_digest = new.clone();
        wrong_digest.template.registered.rootfs.sha256 = "d".repeat(64);
        wrong_digest.template.local.rootfs.sha256 = "d".repeat(64);
        assert!(matches!(
            record_and_admit(&mut journal, &next, wrong_digest),
            Err(crate::AdmissionError::InvalidCreateOptions)
        ));
        assert_eq!(journal.next_sandbox_id().unwrap(), next_id);
        let accepted = journal.admit_lifecycle_create(&next, &context(), new, &mut NeverCrash);
        if original_owner == new_owner {
            assert!(accepted.unwrap().local.is_some());
        } else {
            assert!(matches!(
                accepted,
                Err(crate::AdmissionError::InvalidCreateOptions)
            ));
            assert_eq!(journal.next_sandbox_id().unwrap(), next_id);
            assert_eq!(journal.world().unwrap(), before);
            assert!(!has_revision_table(&journal));
        }
    }
}

fn has_revision_table(journal: &ControllerJournal) -> bool {
    journal
        .journal
        .connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table'
                           AND name='admitted_lifecycle_template_revisions')",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

fn fill_admission_rows(journal: &ControllerJournal, rows: u64) {
    let rows = i64::try_from(rows).expect("fixture row count must fit in an SQLite integer");
    let connection = &journal.journal.connection;
    connection
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS fixture_capacity_rows(id INTEGER PRIMARY KEY);
         DELETE FROM fixture_capacity_rows;",
        )
        .unwrap();
    connection
        .execute(
            "WITH RECURSIVE next(id) AS (
           SELECT 1 WHERE ?1 > 0 UNION ALL SELECT id+1 FROM next WHERE id < ?1
         ) INSERT INTO fixture_capacity_rows SELECT id FROM next",
            [rows],
        )
        .unwrap();
}

#[test]
fn registered_wholecheckpoint_revision_is_charged_to_sql_capacity_atomically() {
    use crate::controller::capacity;

    let control_dir = tempfile::tempdir().unwrap();
    let candidate_dir = tempfile::tempdir().unwrap();
    let control_path = control_dir.path().join("db");
    let candidate_path = candidate_dir.path().join("db");
    let mut control = fixture::initialize(&control_path);
    let mut candidate = fixture::initialize(&candidate_path);
    let mut v6 = fixture::create("1", "session-a");
    let mut v6_admission = fixture::admission();
    whole_root_revision(&mut v6, &mut v6_admission, "v6", 'b');
    for journal in [&mut control, &mut candidate] {
        assert!(
            record_and_admit(journal, &v6, v6_admission.clone())
                .unwrap()
                .local
                .is_some()
        );
    }

    let mut second_v6 = fixture::create("1", "session-b");
    second_v6.request.binding.key.window = 11.try_into().unwrap();
    whole_root_revision(&mut second_v6, &mut v6_admission, "v6", 'b');
    assert!(
        record_and_admit(&mut control, &second_v6, v6_admission.clone())
            .unwrap()
            .local
            .is_some()
    );
    let control_world = control.world().unwrap();
    let cap = capacity::config(&control.journal.connection)
        .unwrap()
        .unwrap();
    let (mut fits, mut exceeds) = (0, cap.max_sql_rows);
    while fits + 1 < exceeds {
        let rows = fits + (exceeds - fits) / 2;
        fill_admission_rows(&control, rows);
        match capacity::validate(&control.journal.connection, &control_world) {
            Ok(()) => fits = rows,
            Err(JournalError::MaintenanceCapacity) => exceeds = rows,
            Err(error) => panic!("unexpected capacity error: {error:?}"),
        }
    }
    assert!(fits > 0);
    fill_admission_rows(&control, fits);
    capacity::validate(&control.journal.connection, &control_world).unwrap();

    let mut v7 = second_v6;
    let mut v7_admission = v6_admission;
    whole_root_revision(&mut v7, &mut v7_admission, "v7", 'c');
    fill_admission_rows(&candidate, fits);
    candidate
        .record_lifecycle_intent(&v7, &context(), &mut NeverCrash)
        .unwrap();
    let before = candidate.world().unwrap();
    let next_id = candidate.next_sandbox_id().unwrap();
    assert!(matches!(
        candidate.admit_lifecycle_create(&v7, &context(), v7_admission.clone(), &mut NeverCrash),
        Err(crate::AdmissionError::Journal(
            JournalError::MaintenanceCapacity
        ))
    ));
    drop(candidate);

    let mut candidate = fixture::open(&candidate_path);
    fixture::refresh_epoch(&mut candidate);
    assert_eq!(candidate.world().unwrap(), before);
    assert_eq!(candidate.next_sandbox_id().unwrap(), next_id);
    assert!(!has_revision_table(&candidate));
    assert!(
        candidate
            .lifecycle_work_state(&v7, &context())
            .unwrap()
            .local
            .is_none()
    );
    fill_admission_rows(&candidate, fits - 1);
    assert!(
        candidate
            .admit_lifecycle_create(&v7, &context(), v7_admission, &mut NeverCrash)
            .unwrap()
            .local
            .is_some()
    );
    assert!(has_revision_table(&candidate));
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn no_prepare_receipt_requires_confirmed_destroy_and_open_checkpoint_history() {
    use sandproof_protocol::{
        checkpoint::{
            Action, Request, TargetExecution, TargetId, TargetPrecondition,
            restore::RestoreDispatch,
        },
        lifecycle::{ContentDigest, LifecycleAccessIdentity},
    };
    use std::os::unix::fs::DirBuilderExt as _;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("db");
    let materials = root.join("materials");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&materials)
        .unwrap();
    let mut journal = fixture::initialize(&path);
    let (create, admission, _) = inputs();
    journal
        .configure_checkpoint_materials(
            &materials,
            crate::HostCheckpointMaterialLimits {
                max_bytes: 1_048_576,
                max_checkpoints: 4,
            },
        )
        .unwrap();
    let (local, terminal) = finish(&mut journal, &create, admission, true);
    let carrier_binding = &create.request.binding;
    let LifecycleOperation::Create {
        target_incarnation, ..
    } = create.request.operation
    else {
        panic!();
    };
    let carrier = LifecycleAccessIdentity {
        protocol_version: carrier_binding.protocol_version,
        center: create.center.clone(),
        node: carrier_binding.node.clone(),
        session: carrier_binding.session.clone(),
        operation: carrier_binding.key.clone(),
        accepted_version: create.accepted_version,
        incarnation: target_incarnation,
    };
    let mut b = crate::controller::checkpoint_material::tests::plan("b", 1);
    b.operation = carrier.operation.clone();
    b.operation.sequence = 98.try_into().unwrap();
    b.source.node = carrier.node.clone();
    b.source.session = carrier.session.clone();
    b.source.incarnation = carrier.incarnation;
    b.template_revision = revision(&create).clone();
    assert_eq!(
        journal
            .reserve_checkpoint_materials(&materials, &b)
            .unwrap(),
        crate::HostCheckpointMaterialReservation::Accepted
    );
    crate::controller::checkpoint_material::tests::stage_test_inputs(&mut journal, &materials, &b);
    let adopted = journal.adopt_checkpoint_materials(&materials, &b).unwrap();
    let source = TargetExecution {
        session: carrier.session.clone(),
        incarnation: target_incarnation,
        target: TargetId::Original {
            session: carrier.session.clone(),
        },
        generation: 1.try_into().unwrap(),
    };
    let mut key = carrier_binding.key.clone();
    key.sequence = 99.try_into().unwrap();
    let dispatch = RestoreDispatch {
        operation: key.clone(),
        request: Request {
            protocol_version: sandproof_protocol::checkpoint::PROTOCOL_VERSION,
            window: key.window,
            sequence: key.sequence,
            action: Action::Restore {
                expected: TargetPrecondition {
                    execution: source.clone(),
                    version: 1,
                },
                checkpoint: "b".try_into().unwrap(),
            },
        },
        carrier,
        source_route: None,
        candidate: TargetExecution {
            generation: 2.try_into().unwrap(),
            ..source
        },
        template_revision: revision(&create).clone(),
        manifest: adopted.manifest_sha256,
        adoption: adopted.digest().unwrap(),
        original_prepare: ContentDigest::from_sha256([3; 32]),
    };
    let context = context();
    let observe = |journal: &ControllerJournal| {
        journal.restore_ended_before_prepare(&materials, &dispatch, &context)
    };
    assert_eq!(observe(&journal).unwrap(), None);
    release(&mut journal, local, &terminal);
    assert_eq!(observe(&journal).unwrap(), None);
    retire(&mut journal, &terminal);
    assert_eq!(observe(&journal).unwrap().as_ref(), Some(&terminal));

    drop(journal);

    let mut journal = fixture::open(&path);
    fixture::refresh_epoch(&mut journal);
    assert_eq!(observe(&journal).unwrap().as_ref(), Some(&terminal));
    assert!(matches!(
        journal.require_checkpoint_reader_destination(&dispatch.carrier, &context, 100),
        Err(JournalError::Conflict)
    ));
    // A material reader in the original ledger remains a blocker even
    // when the authenticated carrier has an independent terminal stamp.
    let mut previous = dispatch.clone();
    previous.operation.sequence = 97.try_into().unwrap();
    previous.request.sequence = previous.operation.sequence;
    let work = crate::CheckpointMaterialWork {
        operation: previous.operation.clone(),
        node: previous.carrier.node.clone(),
        material: crate::CheckpointMaterialBinding {
            checkpoint: b.checkpoint,
            manifest: previous.manifest,
            adoption: previous.adoption,
        },
        destination: Some(previous.carrier.clone()),
    };
    journal
        .with_checkpoint_reader(&materials, &work, |_| Ok(()))
        .unwrap();
    assert_eq!(
        journal
            .restore_ended_before_prepare(&materials, &previous, &context)
            .unwrap(),
        None
    );
    assert_eq!(observe(&journal).unwrap().as_ref(), Some(&terminal));
    assert_eq!(
        journal
            .retire_checkpoint_history(
                &materials,
                &crate::controller::checkpoint_material::CheckpointHistoryRetirement {
                    node: dispatch.carrier.node.clone(),
                    owner: key.owner,
                    closed_through: key.window,
                    operations: Vec::new(),
                }
            )
            .unwrap(),
        0
    );
    assert!(matches!(
        observe(&journal),
        Err(JournalError::ObsoleteReceipt)
    ));
}
