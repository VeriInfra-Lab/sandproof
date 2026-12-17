//! Original transaction/crash/frontier regressions on the current window API.
use super::*;
use crate::NeverCrash;
use crate::controller::{lifecycle_inbox::tests as fixture, transaction};
use crate::{InternalAdmission, InternalLocalBinding};
use sandbox_controller_core as core;
use sandproof_protocol::lifecycle::{
    AcceptedLifecycleIntent, LifecycleOperation, RetentionWindowId,
};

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
    let create = fixture::create("alpha", "session-a");
    AuthenticatedCenterContext::from_verified_peer_registration(
        create.center,
        create.request.binding.node,
    )
}
fn record_terminal(journal: &mut ControllerJournal) -> LifecycleWindowClose {
    let create = fixture::create("alpha", "session-a");
    journal
        .record_lifecycle_intent(&create, &context(), &mut NeverCrash)
        .unwrap();
    let destroy = fixture::destroy(&create);
    journal
        .record_lifecycle_intent(&destroy, &context(), &mut NeverCrash)
        .unwrap();
    assert!(
        journal
            .lifecycle_destroy_cleaned(&destroy, &context())
            .unwrap()
    );
    LifecycleWindowClose {
        terminal: TerminalLifecycleObservation {
            request: destroy,
            status: TerminalStatus::Cleaned,
        },
    }
}
fn inbox(journal: &ControllerJournal) -> super::super::model::Inbox {
    codec::load(&journal.journal.connection).unwrap().unwrap()
}

fn running_native(
    journal: &mut ControllerJournal,
    mut create: AcceptedLifecycleIntent,
    admission: InternalAdmission,
) -> (AcceptedLifecycleIntent, InternalLocalBinding) {
    let sandproof_protocol::lifecycle::LifecycleOperation::Create {
        create: parameters, ..
    } = &mut create.request.operation
    else {
        panic!()
    };
    parameters.template_digest = admission.template.digest;
    parameters
        .template_revision
        .clone_from(&admission.template.revision);
    journal
        .record_lifecycle_intent(&create, &context(), &mut NeverCrash)
        .unwrap();
    let local = journal
        .admit_lifecycle_create(&create, &context(), admission, &mut NeverCrash)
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
    (create, local)
}
fn clean_native(
    journal: &mut ControllerJournal,
    create: &AcceptedLifecycleIntent,
    local: InternalLocalBinding,
) -> LifecycleWindowClose {
    let destroy = fixture::destroy(create);
    journal
        .record_lifecycle_intent(&destroy, &context(), &mut NeverCrash)
        .unwrap();
    crate::finish_accepted_kill(
        journal,
        local.sandbox,
        core::OperationId(2),
        &mut crate::controller::tests_support::worker,
    )
    .unwrap();
    assert!(
        !journal
            .lifecycle_destroy_cleaned(&destroy, &context())
            .unwrap()
    );
    let position = journal.host_slot_context(local.sandbox).unwrap().unwrap();
    journal
        .release_host_slot(position, |_| Ok(()), &mut NeverCrash)
        .unwrap();
    assert!(
        journal
            .lifecycle_destroy_cleaned(&destroy, &context())
            .unwrap()
    );
    LifecycleWindowClose {
        terminal: TerminalLifecycleObservation {
            request: destroy,
            status: TerminalStatus::Cleaned,
        },
    }
}

#[test]
fn native_physical_release_evidence_cannot_be_replaced_by_a_saved_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let mut journal = fixture::initialize(&dir.path().join("db"));
    let (create, local) = running_native(
        &mut journal,
        fixture::create("1", "session-a"),
        fixture::admission(),
    );
    let close = clean_native(&mut journal, &create, local);
    journal
        .confirm_lifecycle_terminal(&close.terminal, &context(), &mut NeverCrash)
        .unwrap();
    journal
        .journal
        .connection
        .execute("DELETE FROM controller_release_witnesses", [])
        .unwrap();
    assert!(matches!(
        journal.close_lifecycle_window(&close, &context(), &mut NeverCrash),
        Err(JournalError::CorruptStore)
    ));
    let saved = inbox(&journal);
    assert_eq!(saved.lanes[0].retired_through, 0);
    assert_eq!(saved.sessions[0].confirmed_terminal, Some(close.terminal));
}

#[test]
fn active_native_registry_pin_vetoes_close_until_original_certificate_settlement() {
    use crate::template_registry::{Publication, PublicationState, RegistryConfig};
    let dir = tempfile::tempdir().unwrap();
    let mut journal = fixture::initialize(&dir.path().join("db"));
    let cfg = RegistryConfig {
        root: dir.path().join("registry"),
        max_templates_global: 2,
        max_templates_per_tenant: 2,
        max_artifact_bytes_global: 100_000,
        max_artifact_bytes_per_tenant: 100_000,
        validation_timeout_secs: 60,
    };
    journal.enable_template_registry(&cfg).unwrap();
    let mut admission = fixture::admission();
    admission.template.local.owner = Some(1);
    admission.template.local.template_id = format!("tpl-{}", "a".repeat(32));
    admission.template.registered = admission.template.local.clone();
    admission.template.digest = admission.template.registered.canonical_digest().unwrap();
    let (create, local) =
        running_native(&mut journal, fixture::create("1", "session-a"), admission);
    let close = clean_native(&mut journal, &create, local);
    journal
        .confirm_lifecycle_terminal(&close.terminal, &context(), &mut NeverCrash)
        .unwrap();
    let value = Publication {
        candidate_id: "a".repeat(32),
        binding: journal
            .create_options(local.sandbox)
            .unwrap()
            .template
            .unwrap(),
        image_digest: format!("sha256:{}", "a".repeat(64)),
        free_bytes: 500,
        min_free_bytes: 100,
        state: PublicationState::Checking,
        checked: false,
        validation_sandbox: None,
        validation_certificate: None,
        failure: None,
    };
    journal.begin_template_publication(&value, &cfg).unwrap();
    let tx = crate::controller::transaction::WorldTransaction::begin(
        &mut journal.journal.connection,
        &journal.committed_world,
    )
    .unwrap();
    crate::controller::registry::attach_validation(
        &tx,
        &value.candidate_id,
        1,
        local.sandbox,
        &value.binding,
    )
    .unwrap();
    tx.commit().unwrap();
    assert!(journal.host_slot_release_pinned(local.sandbox).unwrap());
    assert!(matches!(
        journal.close_lifecycle_window(&close, &context(), &mut NeverCrash),
        Err(JournalError::UnresolvedAction)
    ));
    assert_eq!(inbox(&journal).lanes[0].retired_through, 0);
    assert_eq!(
        journal
            .template_publication(1, &value.candidate_id)
            .unwrap()
            .unwrap()
            .validation_sandbox,
        Some(local.sandbox.0)
    );
    assert!(matches!(
        journal.mark_template_checked(1, &value.candidate_id),
        Err(JournalError::Conflict)
    ));
    journal.reconcile_template_publications(false).unwrap();
    assert!(!journal.host_slot_release_pinned(local.sandbox).unwrap());
    journal
        .close_lifecycle_window(&close, &context(), &mut NeverCrash)
        .unwrap();
    let settled = journal
        .template_publication(1, &value.candidate_id)
        .unwrap()
        .unwrap();
    assert!(settled.validation_sandbox.is_none());
    assert!(settled.validation_certificate.is_some());
    assert_eq!(settled.state, PublicationState::Failed);
    assert!(
        journal
            .world()
            .unwrap()
            .sandbox_record(local.sandbox)
            .is_some()
    );
}

#[test]
fn live_survivor_keeps_its_mapping_while_peer_native_metadata_retires_each_round() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut journal = fixture::initialize(&path);
    let (survivor, live) = running_native(
        &mut journal,
        fixture::create("1", "session-a"),
        fixture::admission(),
    );
    let mut old = None;
    for round in 1..=12 {
        let mut request = fixture::create("1", "session-b");
        request.request.binding.session = format!("peer-{round}").as_str().try_into().unwrap();
        request.retention.window = round.try_into().unwrap();
        request.request.binding.key.window = (20 + round).try_into().unwrap();
        let (create, local) = running_native(&mut journal, request, fixture::admission());
        assert_eq!(local.owner, live.owner);
        assert!(local.sandbox.0 > live.sandbox.0);
        let close = clean_native(&mut journal, &create, local);
        journal
            .confirm_lifecycle_terminal(&close.terminal, &context(), &mut NeverCrash)
            .unwrap();
        journal
            .close_lifecycle_window(&close, &context(), &mut NeverCrash)
            .unwrap();
        if let Some(old) = old {
            assert!(matches!(
                journal.close_lifecycle_window(&old, &context(), &mut NeverCrash),
                Err(JournalError::Conflict)
            ));
        }
        old = Some(close);
        let candidates = journal.retirement_candidates().unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].sandbox, local.sandbox);
        journal
            .retire_reclaimed(local.sandbox, 700_000, |_| Ok(()), &mut NeverCrash)
            .unwrap();
        let world = journal.world().unwrap();
        assert_eq!(world.sandbox_records().len(), 1);
        assert_eq!(
            world.sandbox_record(live.sandbox).unwrap().phase,
            core::Phase::Running
        );
        assert_eq!(
            journal
                .lifecycle_work_state(&survivor, &context())
                .unwrap()
                .local,
            Some(live)
        );
        let saved = inbox(&journal);
        assert_eq!(saved.sessions.len(), 1);
        assert_eq!(saved.owners.len(), 1);
        assert_eq!(saved.lanes.len(), 2);
        assert_eq!(saved.lanes[0].retired_through, 0);
        assert_eq!(saved.lanes[1].retired_through, round);
        assert!((serde_json::to_vec(&saved).unwrap().len() as u64) < saved.config.required_bytes());
        drop(journal);
        journal = fixture::open(&path);
        fixture::refresh_epoch(&mut journal);
    }
}

#[test]
fn terminal_confirmation_known_crashes_preserve_exact_stamp_or_refuse_close() {
    for point in [CrashPoint::BeforeCommit, CrashPoint::AfterCommit] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let mut journal = fixture::initialize(&path);
        let close = record_terminal(&mut journal);
        assert!(matches!(
            journal.confirm_lifecycle_terminal(&close.terminal, &context(), &mut Stop(point)),
            Err(JournalError::InjectedCrash(_))
        ));
        drop(journal);
        let mut journal = fixture::open(&path);
        let confirmed = inbox(&journal).sessions[0].confirmed_terminal.clone();
        assert_eq!(confirmed.is_some(), point == CrashPoint::AfterCommit);
        if point == CrashPoint::BeforeCommit {
            assert!(matches!(
                journal.close_lifecycle_window(&close, &context(), &mut NeverCrash),
                Err(JournalError::UnresolvedAction)
            ));
        } else {
            assert_eq!(confirmed, Some(close.terminal.clone()));
        }
        journal
            .confirm_lifecycle_terminal(&close.terminal, &context(), &mut NeverCrash)
            .unwrap();
        assert!(
            journal
                .close_lifecycle_window(&close, &context(), &mut NeverCrash)
                .unwrap()
                .matches(&close)
        );
    }
}

#[test]
fn unknown_confirmation_commit_reopens_both_outcomes_under_the_same_full_key() {
    for durable in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let mut journal = fixture::initialize(&path);
        let close = record_terminal(&mut journal);
        transaction::fail_next_commit(durable);
        assert!(matches!(
            journal.confirm_lifecycle_terminal(&close.terminal, &context(), &mut NeverCrash),
            Err(JournalError::CommitUncertain(_))
        ));
        drop(journal);
        let mut journal = fixture::open(&path);
        assert_eq!(
            inbox(&journal).sessions[0].confirmed_terminal.is_some(),
            durable
        );
        journal
            .confirm_lifecycle_terminal(&close.terminal, &context(), &mut NeverCrash)
            .unwrap();
        assert!(
            journal
                .close_lifecycle_window(&close, &context(), &mut NeverCrash)
                .unwrap()
                .matches(&close)
        );
    }
}

#[test]
fn close_known_crashes_keep_original_confirmation_or_replay_the_exact_retired_stamp() {
    for point in [CrashPoint::BeforeCommit, CrashPoint::AfterCommit] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let mut journal = fixture::initialize(&path);
        let close = record_terminal(&mut journal);
        journal
            .confirm_lifecycle_terminal(&close.terminal, &context(), &mut NeverCrash)
            .unwrap();
        assert!(matches!(
            journal.close_lifecycle_window(&close, &context(), &mut Stop(point)),
            Err(JournalError::InjectedCrash(_))
        ));
        drop(journal);
        let mut journal = fixture::open(&path);
        let saved = inbox(&journal);
        assert_eq!(saved.sessions.is_empty(), point == CrashPoint::AfterCommit);
        assert_eq!(
            saved.lanes[0].retired_through,
            u64::from(point == CrashPoint::AfterCommit)
        );
        if point == CrashPoint::BeforeCommit {
            assert_eq!(
                saved.sessions[0].confirmed_terminal,
                Some(close.terminal.clone())
            );
        }
        assert!(
            journal
                .close_lifecycle_window(&close, &context(), &mut NeverCrash)
                .unwrap()
                .matches(&close)
        );
        assert!(
            journal
                .close_lifecycle_window(&close, &context(), &mut NeverCrash)
                .unwrap()
                .matches(&close)
        );
    }
}

#[test]
fn unknown_close_commit_does_not_mint_a_new_window_or_acknowledge_another_request() {
    for durable in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let mut journal = fixture::initialize(&path);
        let close = record_terminal(&mut journal);
        journal
            .confirm_lifecycle_terminal(&close.terminal, &context(), &mut NeverCrash)
            .unwrap();
        transaction::fail_next_commit(durable);
        assert!(matches!(
            journal.close_lifecycle_window(&close, &context(), &mut NeverCrash),
            Err(JournalError::CommitUncertain(_))
        ));
        drop(journal);
        let mut journal = fixture::open(&path);
        assert_eq!(inbox(&journal).sessions.is_empty(), durable);
        let mut wrong = close.clone();
        wrong.terminal.request.request.binding.key.sequence = 9.try_into().unwrap();
        assert!(
            journal
                .close_lifecycle_window(&wrong, &context(), &mut NeverCrash)
                .is_err()
        );
        assert!(
            journal
                .close_lifecycle_window(&close, &context(), &mut NeverCrash)
                .unwrap()
                .matches(&close)
        );
        assert_eq!(
            inbox(&journal).lanes[0].current_window,
            Some(2.try_into().unwrap())
        );
    }
}

#[test]
fn restored_confirmation_and_frontier_must_match_the_complete_original_result() {
    let dir = tempfile::tempdir().unwrap();
    let mut journal = fixture::initialize(&dir.path().join("db"));
    let close = record_terminal(&mut journal);
    journal
        .confirm_lifecycle_terminal(&close.terminal, &context(), &mut NeverCrash)
        .unwrap();
    let original = inbox(&journal);
    let mut wrong = original.clone();
    wrong.lanes[0].retired_through = 1;
    assert!(matches!(wrong.validate(), Err(JournalError::CorruptStore)));
    let mut wrong = original.clone();
    wrong.sessions[0]
        .confirmed_terminal
        .as_mut()
        .unwrap()
        .status = TerminalStatus::Pending;
    assert!(matches!(wrong.validate(), Err(JournalError::CorruptStore)));
    let mut wrong = original.clone();
    wrong.sessions[0]
        .confirmed_terminal
        .as_mut()
        .unwrap()
        .request
        .request
        .binding
        .key
        .sequence = 99.try_into().unwrap();
    assert!(matches!(wrong.validate(), Err(JournalError::CorruptStore)));
    let mut missing = serde_json::to_value(&original).unwrap();
    missing.as_object_mut().unwrap().remove("lanes");
    assert!(serde_json::from_value::<super::super::model::Inbox>(missing).is_err());
    let mut missing = serde_json::to_value(&original).unwrap();
    missing["sessions"][0]
        .as_object_mut()
        .unwrap()
        .remove("confirmed_terminal");
    let unconfirmed: super::super::model::Inbox = serde_json::from_value(missing).unwrap();
    assert!(unconfirmed.sessions[0].confirmed_terminal.is_none());
    codec::save(&journal.journal.connection, &unconfirmed).unwrap();
    assert!(matches!(
        journal.close_lifecycle_window(&close, &context(), &mut NeverCrash),
        Err(JournalError::UnresolvedAction)
    ));
}

#[test]
fn foreign_or_changed_close_cannot_mutate_the_original_confirmed_window() {
    let dir = tempfile::tempdir().unwrap();
    let mut journal = fixture::initialize(&dir.path().join("db"));
    let close = record_terminal(&mut journal);
    journal
        .confirm_lifecycle_terminal(&close.terminal, &context(), &mut NeverCrash)
        .unwrap();
    let before = inbox(&journal);
    for index in 0..5 {
        let mut wrong = close.clone();
        match index {
            0 => wrong.terminal.request.request.binding.key.owner = "foreign".try_into().unwrap(),
            1 => wrong.terminal.request.retention.window = 2.try_into().unwrap(),
            2 => wrong.terminal.request.request.binding.session = "foreign".try_into().unwrap(),
            3 => wrong.terminal.request.accepted_version = 99,
            _ => wrong.terminal.status = TerminalStatus::Pending,
        }
        assert!(
            journal
                .close_lifecycle_window(&wrong, &context(), &mut NeverCrash)
                .is_err()
        );
        assert_eq!(inbox(&journal), before);
    }
}

#[test]
fn exhausted_retention_lanes_never_wrap_and_advertise_no_fresh_logical_capacity() {
    let dir = tempfile::tempdir().unwrap();
    let mut journal = fixture::initialize(&dir.path().join("db"));
    let close = record_terminal(&mut journal);
    journal
        .confirm_lifecycle_terminal(&close.terminal, &context(), &mut NeverCrash)
        .unwrap();
    journal
        .close_lifecycle_window(&close, &context(), &mut NeverCrash)
        .unwrap();
    let mut boundary = inbox(&journal);
    for lane in &mut boundary.lanes {
        let mut stamp = close.terminal.clone();
        stamp.request.retention.slot = lane.slot;
        if lane.slot == 2 {
            stamp.request.request.binding.key.owner = "beta".try_into().unwrap();
            stamp.request.request.binding.session = "past-b".try_into().unwrap();
        }
        stamp.request.request.binding.key.window = (u64::MAX - 1).try_into().unwrap();
        stamp.request.retention.window = (u64::MAX - 1).try_into().unwrap();
        lane.retired_through = u64::MAX - 1;
        lane.current_window = Some(u64::MAX.try_into().unwrap());
        lane.last_retired = Some(stamp);
    }
    // Finite overflow-boundary fixture; not a claim to have executed 2^64 uses.
    codec::save(&journal.journal.connection, &boundary).unwrap();
    for slot in 1..=boundary.config.max_sessions {
        let mut request = if slot == 1 {
            fixture::create("alpha", "session-a")
        } else {
            fixture::create("beta", "session-b")
        };
        request.retention.slot = slot;
        request.request.binding.session =
            format!("last-session-{slot}").as_str().try_into().unwrap();
        request.retention.window = RetentionWindowId::try_from(u64::MAX).unwrap();
        request.request.binding.key.window = u64::MAX.try_into().unwrap();
        journal
            .record_lifecycle_intent(&request, &context(), &mut NeverCrash)
            .unwrap();
        let request = fixture::destroy(&request);
        journal
            .record_lifecycle_intent(&request, &context(), &mut NeverCrash)
            .unwrap();
        let terminal = TerminalLifecycleObservation {
            request,
            status: TerminalStatus::Cleaned,
        };
        journal
            .confirm_lifecycle_terminal(&terminal, &context(), &mut NeverCrash)
            .unwrap();
        journal
            .close_lifecycle_window(
                &LifecycleWindowClose { terminal },
                &context(),
                &mut NeverCrash,
            )
            .unwrap();
    }
    assert!(
        inbox(&journal)
            .lanes
            .iter()
            .all(|lane| lane.current_window.is_none() && lane.retired_through == u64::MAX)
    );
    assert_eq!(
        journal
            .lifecycle_available_instances(context().expected_node())
            .unwrap(),
        0
    );
    let fresh: AcceptedLifecycleIntent = fixture::create("alpha", "session-a");
    assert!(
        journal
            .record_lifecycle_intent(&fresh, &context(), &mut NeverCrash)
            .is_err()
    );
}

#[test]
fn unknown_release_pins_native_work_and_native_retirement_preserves_unconfirmed_window() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut journal = fixture::initialize(&path);
    let (create, local) = running_native(
        &mut journal,
        fixture::create("alpha", "session-a"),
        fixture::admission(),
    );
    let destroy = fixture::destroy(&create);
    let close = LifecycleWindowClose {
        terminal: TerminalLifecycleObservation {
            request: destroy.clone(),
            status: TerminalStatus::Cleaned,
        },
    };
    assert!(matches!(
        journal.close_lifecycle_window(&close, &context(), &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
    journal
        .record_lifecycle_intent(&destroy, &context(), &mut NeverCrash)
        .unwrap();
    crate::finish_accepted_kill(
        &mut journal,
        local.sandbox,
        core::OperationId(2),
        &mut crate::controller::tests_support::worker,
    )
    .unwrap();
    assert!(
        !journal
            .lifecycle_destroy_cleaned(&destroy, &context())
            .unwrap()
    );
    assert!(matches!(
        journal.close_lifecycle_window(&close, &context(), &mut NeverCrash),
        Err(JournalError::UnresolvedAction)
    ));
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
    assert!(
        !journal
            .lifecycle_destroy_cleaned(&destroy, &context())
            .unwrap()
    );
    assert!(matches!(
        journal.close_lifecycle_window(&close, &context(), &mut NeverCrash),
        Err(JournalError::UnresolvedAction)
    ));
    assert!(journal.retirement_candidates().unwrap().is_empty());
    assert_eq!(inbox(&journal).lanes[0].retired_through, 0);
    journal
        .release_host_slot(position, |_| Ok(()), &mut NeverCrash)
        .unwrap();
    assert!(
        journal
            .lifecycle_destroy_cleaned(&destroy, &context())
            .unwrap()
    );
    assert!(matches!(
        journal.close_lifecycle_window(&close, &context(), &mut NeverCrash),
        Err(JournalError::UnresolvedAction)
    ));
    assert_native_retirement_preserves_unconfirmed_window(
        journal, &path, &destroy, close, local, position,
    );
}

fn assert_native_retirement_preserves_unconfirmed_window(
    mut journal: ControllerJournal,
    path: &std::path::Path,
    destroy: &AcceptedLifecycleIntent,
    close: LifecycleWindowClose,
    local: InternalLocalBinding,
    position: crate::HostSlotContext,
) {
    // Native details may retire before the center confirms its SDK window,
    // but only with the original release and a durable, request-bound receipt.
    let candidates = journal.retirement_candidates().unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].sandbox, local.sandbox);
    assert_eq!(candidates[0].owner, local.owner);
    assert_eq!(candidates[0].operation, core::OperationId(2));
    assert_eq!(candidates[0].release.unwrap().context, position);
    let original = journal.lifecycle_work_state(destroy, &context()).unwrap();
    assert_eq!(&original.intent, destroy);
    assert_eq!(original.local, Some(local));
    assert_eq!(original.local_operation, Some(core::OperationId(2)));
    assert!(original.current && original.terminal);
    let before = inbox(&journal);
    assert_eq!(before.lanes[0].retired_through, 0);
    journal
        .retire_reclaimed(
            local.sandbox,
            700_000,
            |candidate| {
                assert_eq!(candidate, &candidates[0]);
                Ok(())
            },
            &mut NeverCrash,
        )
        .unwrap();
    assert!(
        journal
            .world()
            .unwrap()
            .sandbox_record(local.sandbox)
            .is_none()
    );
    let saved = inbox(&journal);
    assert_eq!(saved.sessions.len(), 1);
    assert_eq!(saved.sessions[0].entries, before.sessions[0].entries);
    assert_eq!(saved.sessions[0].local, Some(local));
    assert!(saved.sessions[0].native_retirement.is_some());
    assert!(saved.sessions[0].confirmed_terminal.is_none());
    assert_eq!(saved.lanes, before.lanes);
    assert_eq!(saved.owners, before.owners);
    drop(journal);
    let mut journal = fixture::open(path);
    fixture::refresh_epoch(&mut journal);
    assert_eq!(inbox(&journal), saved);
    assert_eq!(
        journal.lifecycle_work_state(destroy, &context()).unwrap(),
        original
    );
    assert_eq!(
        journal
            .record_lifecycle_intent(destroy, &context(), &mut NeverCrash)
            .unwrap(),
        original
    );
    assert!(
        journal
            .lifecycle_destroy_cleaned(destroy, &context())
            .unwrap()
    );
    assert!(matches!(
        journal.close_lifecycle_window(&close, &context(), &mut NeverCrash),
        Err(JournalError::UnresolvedAction)
    ));
    assert!(journal.retirement_candidates().unwrap().is_empty());
    assert_eq!(inbox(&journal), saved);
    assert_eq!(
        journal
            .confirm_lifecycle_terminal(&close.terminal, &context(), &mut NeverCrash)
            .unwrap()
            .result,
        close.terminal
    );
    let closed = journal
        .close_lifecycle_window(&close, &context(), &mut NeverCrash)
        .unwrap();
    assert_eq!(closed.terminal, close.terminal);
    assert_eq!(closed.retired_through, destroy.retention.window);
    assert_eq!(
        journal
            .close_lifecycle_window(&close, &context(), &mut NeverCrash)
            .unwrap(),
        closed
    );
    let saved = inbox(&journal);
    assert!(saved.sessions.is_empty());
    assert_eq!(saved.lanes[0].retired_through, closed.retired_through.get());
    assert_eq!(saved.lanes[0].last_retired, Some(close.terminal));
}

#[test]
fn retired_create_history_survives_reopen_only_for_the_original_request_until_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut journal = fixture::initialize(&path);
    let (create, local) = running_native(
        &mut journal,
        fixture::create("alpha", "session-a"),
        fixture::admission(),
    );
    let close = clean_native(&mut journal, &create, local);
    let retained_at = 700_000;
    journal
        .retire_reclaimed(local.sandbox, retained_at, |_| Ok(()), &mut NeverCrash)
        .unwrap();
    let world = journal.world().unwrap();
    assert!(world.sandbox_record(local.sandbox).is_none());
    let key = core::OperationKey {
        sandbox: local.sandbox,
        operation: local.operation,
    };
    assert!(world.operation_record(key).is_none());
    let expires_at = world
        .maintenance_state()
        .unwrap()
        .retained_result(key)
        .unwrap()
        .expires_at;
    assert!(expires_at > retained_at);
    drop(journal);
    let mut journal = fixture::open(&path);
    fixture::refresh_epoch(&mut journal);
    let view = journal
        .lifecycle_ready_candidate::<crate::controller::tests_support::TestHostEvidence>(
            &create,
            &context(),
            i64::try_from(expires_at - 1).unwrap(),
        )
        .unwrap()
        .view;
    assert_eq!(
        view.historical_result,
        Some(core::OperationResult::Running(1))
    );
    assert_eq!(view.readiness, crate::CreateReadiness::NotCurrent);
    assert_eq!(view.current_request, close.terminal.request);
    assert!(view.native.is_none());
    assert_retired_request_authorization(&journal, &create, local, expires_at);
    assert_eq!(
        journal
            .expire_retained(expires_at - 1, &mut NeverCrash)
            .unwrap(),
        0
    );
    assert!(
        journal
            .expire_retained(expires_at, &mut NeverCrash)
            .unwrap()
            > 0
    );
    drop(journal);
    let mut journal = fixture::open(&path);
    fixture::refresh_epoch(&mut journal);
    let view = journal
        .lifecycle_ready_candidate::<crate::controller::tests_support::TestHostEvidence>(
            &create,
            &context(),
            i64::try_from(expires_at).unwrap(),
        )
        .unwrap()
        .view;
    assert_eq!(view.historical_result, None);
    assert_eq!(view.readiness, crate::CreateReadiness::NotCurrent);
    assert!(
        journal
            .lifecycle_destroy_cleaned(&close.terminal.request, &context())
            .unwrap()
    );
}

fn assert_retired_request_authorization(
    journal: &ControllerJournal,
    create: &AcceptedLifecycleIntent,
    local: InternalLocalBinding,
    expires_at: u64,
) {
    let world = journal.world().unwrap();
    assert!(matches!(
        core::handle_query(
            &world,
            core::QueryRequest {
                actor: core::Actor::Tenant(core::TenantId(local.owner.0 + 1)),
                sandbox: local.sandbox,
                operation: local.operation,
            }
        ),
        Err(core::Reject::Unauthorized)
    ));
    let mut other_owner = create.clone();
    other_owner.request.binding.key.owner = "beta".try_into().unwrap();
    let mut other_parameters = create.clone();
    let LifecycleOperation::Create {
        create: parameters, ..
    } = &mut other_parameters.request.operation
    else {
        panic!()
    };
    parameters.timeout_ms += 1;
    for changed in [other_owner, other_parameters] {
        assert!(matches!(
            journal
                .lifecycle_ready_candidate::<crate::controller::tests_support::TestHostEvidence>(
                    &changed,
                    &context(),
                    i64::try_from(expires_at - 1).unwrap(),
                ),
            Err(JournalError::Conflict)
        ));
    }
}

#[test]
fn owner_and_native_high_water_survive_an_empty_world_after_each_retirement() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut journal = fixture::initialize(&path);
    for round in 1..=3 {
        let mut create = fixture::create("alpha", "session-a");
        create.request.binding.session = format!("completed-{round}").as_str().try_into().unwrap();
        create.request.binding.key.window = (10 + round).try_into().unwrap();
        create.retention.window = round.try_into().unwrap();
        let (create, local) = running_native(&mut journal, create, fixture::admission());
        assert_eq!(local.owner, core::TenantId(round));
        assert_eq!(local.sandbox, core::SandboxId(round));
        let close = clean_native(&mut journal, &create, local);
        journal
            .confirm_lifecycle_terminal(&close.terminal, &context(), &mut NeverCrash)
            .unwrap();
        journal
            .close_lifecycle_window(&close, &context(), &mut NeverCrash)
            .unwrap();
        journal
            .retire_reclaimed(local.sandbox, 700_000, |_| Ok(()), &mut NeverCrash)
            .unwrap();
        assert!(journal.world().unwrap().sandbox_records().is_empty());
        assert_eq!(
            journal.next_sandbox_id().unwrap(),
            core::SandboxId(round + 1)
        );
        let saved = inbox(&journal);
        assert!(saved.owners.is_empty() && saved.sessions.is_empty());
        assert_eq!(saved.owner_high_water, round);
        assert_eq!(saved.lanes[0].retired_through, round);
        drop(journal);
        journal = fixture::open(&path);
        fixture::refresh_epoch(&mut journal);
        assert_eq!(inbox(&journal).owner_high_water, round);
    }
}

#[test]
fn foreign_sql_writer_cannot_acknowledge_or_advance_an_original_confirmed_window() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut journal = fixture::initialize(&path);
    let close = record_terminal(&mut journal);
    journal
        .confirm_lifecycle_terminal(&close.terminal, &context(), &mut NeverCrash)
        .unwrap();
    let before = inbox(&journal);
    let external = rusqlite::Connection::open(&path).unwrap();
    external
        .execute("CREATE TABLE foreign_writer(id INTEGER)", [])
        .unwrap();
    assert!(matches!(
        journal.close_lifecycle_window(&close, &context(), &mut NeverCrash),
        Err(JournalError::CorruptStore)
    ));
    assert_eq!(inbox(&journal), before);
    assert_eq!(before.lanes[0].retired_through, 0);
    assert_eq!(
        before.sessions[0].confirmed_terminal.as_ref(),
        Some(&close.terminal)
    );
}

fn fill_history_and_record_destroy(
    journal: &mut ControllerJournal,
    create: &AcceptedLifecycleIntent,
    incarnation: sandproof_protocol::lifecycle::IncarnationId,
) -> AcceptedLifecycleIntent {
    use sandproof_protocol::lifecycle::{ExpectedSession, LifecycleOperation};
    let mut last = create.clone();
    for version in 2..=7 {
        let mut renew = create.clone();
        renew.accepted_version = version;
        renew.request.binding.expected = ExpectedSession::Version(version - 1);
        renew.request.binding.key.sequence = (u64::MAX - 8 + version).try_into().unwrap();
        renew.request.operation = LifecycleOperation::Renew {
            incarnation,
            end_at_ms: 60_020 + i64::try_from(version).unwrap() * 100,
            extend_only: true,
        };
        journal
            .record_lifecycle_intent(&renew, &context(), &mut NeverCrash)
            .unwrap();
        journal
            .apply_lifecycle_renew(&renew, &context(), 20, &mut NeverCrash)
            .unwrap();
        last = renew;
    }
    assert_eq!(inbox(journal).sessions[0].entries.len(), 7);
    let mut extra = last.clone();
    extra.accepted_version = 8;
    extra.request.binding.expected = ExpectedSession::Version(7);
    extra.request.binding.key.sequence = u64::MAX.try_into().unwrap();
    assert!(matches!(
        journal.record_lifecycle_intent(&extra, &context(), &mut NeverCrash),
        Err(JournalError::Conflict)
    ));
    assert_eq!(
        journal
            .record_lifecycle_intent(&last, &context(), &mut NeverCrash)
            .unwrap()
            .intent,
        last
    );
    extra.request.operation = LifecycleOperation::Destroy {};
    journal
        .record_lifecycle_intent(&extra, &context(), &mut NeverCrash)
        .unwrap();
    assert_eq!(inbox(journal).sessions[0].entries.len(), 8);
    extra
}

#[test]
fn full_operation_history_preserves_destroy_confirmation_and_recent_stamp_capacity() {
    use sandproof_protocol::lifecycle::LifecycleOperation;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut journal = fixture::initialize(&path);
    let mut create = fixture::create("alpha", "session-a");
    create.request.binding.key.window = u64::MAX.try_into().unwrap();
    create.request.binding.key.sequence = (u64::MAX - 7).try_into().unwrap();
    let LifecycleOperation::Create {
        create: parameters,
        target_incarnation,
    } = &mut create.request.operation
    else {
        panic!()
    };
    let incarnation = *target_incarnation;
    let mut options = crate::CreateOptions::default();
    options
        .metadata
        .insert("long-value".into(), "x".repeat(600));
    parameters.options = options.encoded().unwrap();
    let (create, local) = running_native(&mut journal, create, fixture::admission());
    let extra = fill_history_and_record_destroy(&mut journal, &create, incarnation);
    crate::finish_accepted_kill(
        &mut journal,
        local.sandbox,
        core::OperationId(2),
        &mut crate::controller::tests_support::worker,
    )
    .unwrap();
    let position = journal.host_slot_context(local.sandbox).unwrap().unwrap();
    journal
        .release_host_slot(position, |_| Ok(()), &mut NeverCrash)
        .unwrap();
    let close = LifecycleWindowClose {
        terminal: TerminalLifecycleObservation {
            request: extra,
            status: TerminalStatus::Cleaned,
        },
    };
    journal
        .confirm_lifecycle_terminal(&close.terminal, &context(), &mut NeverCrash)
        .unwrap();
    let confirmed = inbox(&journal);
    assert!(
        (serde_json::to_vec(&confirmed).unwrap().len() as u64) <= confirmed.config.required_bytes()
    );
    journal
        .close_lifecycle_window(&close, &context(), &mut NeverCrash)
        .unwrap();
    let retired = inbox(&journal);
    assert_eq!(
        retired.lanes[0].last_retired.as_ref(),
        Some(&close.terminal)
    );
    assert!(
        (serde_json::to_vec(&retired).unwrap().len() as u64) <= retired.config.required_bytes()
    );
    drop(journal);
    let mut journal = fixture::open(&path);
    assert!(
        journal
            .close_lifecycle_window(&close, &context(), &mut NeverCrash)
            .unwrap()
            .matches(&close)
    );
}

#[test]
fn retained_stamps_cannot_alias_a_live_session_or_full_operation_key() {
    let dir = tempfile::tempdir().unwrap();
    let mut journal = fixture::initialize(&dir.path().join("db"));
    let close = record_terminal(&mut journal);
    journal
        .confirm_lifecycle_terminal(&close.terminal, &context(), &mut NeverCrash)
        .unwrap();
    journal
        .close_lifecycle_window(&close, &context(), &mut NeverCrash)
        .unwrap();
    let peer = fixture::create("beta", "session-b");
    journal
        .record_lifecycle_intent(&peer, &context(), &mut NeverCrash)
        .unwrap();
    let original = inbox(&journal);
    let mut wrong = original.clone();
    wrong.lanes[0]
        .last_retired
        .as_mut()
        .unwrap()
        .request
        .request
        .binding
        .session = peer.request.binding.session.clone();
    assert!(matches!(wrong.validate(), Err(JournalError::CorruptStore)));
    let mut wrong = original.clone();
    wrong.lanes[0]
        .last_retired
        .as_mut()
        .unwrap()
        .request
        .request
        .binding
        .key = peer.request.binding.key.clone();
    assert!(matches!(wrong.validate(), Err(JournalError::CorruptStore)));
    for reuse_session in [false, true] {
        let mut next = fixture::create("alpha", "fresh-session");
        next.retention.window = 2.try_into().unwrap();
        if reuse_session {
            next.request.binding.session = close.terminal.request.request.binding.session.clone();
        } else {
            next.request.binding.key = close.terminal.request.request.binding.key.clone();
        }
        assert!(matches!(
            journal.record_lifecycle_intent(&next, &context(), &mut NeverCrash),
            Err(JournalError::Conflict)
        ));
        assert_eq!(inbox(&journal), original);
    }
}

#[cfg(unix)]
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one full native-retirement trace with two original preparation orders"
)]
fn fenced_restore_closes_only_the_original_reader_after_native_retirement() {
    use crate::{
        CheckpointMaterialBinding, CheckpointMaterialWork, HostCheckpointMaterialLimits,
        application::{CheckpointPreparation, CheckpointPreparationDomain},
        capture::SourceProcessIdentity,
        controller::{PreparationBinding, RestoreFenceStatus, checkpoint_material},
    };
    use sandproof_protocol::{
        checkpoint::{
            Action, Request, TargetExecution, TargetId, TargetPrecondition,
            restore::RestoreDispatch,
        },
        lifecycle::{ContentDigest, LifecycleAccessIdentity},
    };
    use std::os::unix::fs::DirBuilderExt as _;

    for phase in ["fenced", "unissued", "dispatched", "prepared", "rollback"] {
        let issued = matches!(phase, "dispatched" | "prepared" | "rollback");
        let settle_dispatched = matches!(phase, "dispatched" | "prepared");
        let prepared = (phase == "prepared").then(|| ContentDigest::from_sha256([42; 32]));
        let expect_retirement = phase == "fenced" || settle_dispatched;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("db");
        let material = root.join("materials");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&material)
            .unwrap();
        let mut journal = fixture::initialize(&path);
        journal
            .configure_checkpoint_materials(
                &material,
                HostCheckpointMaterialLimits {
                    max_checkpoints: 4,
                    max_bytes: 1_048_576,
                },
            )
            .unwrap();
        let (create, local) = running_native(
            &mut journal,
            fixture::create("1", "session-a"),
            fixture::admission(),
        );
        let LifecycleOperation::Create {
            target_incarnation,
            create: template,
        } = &create.request.operation
        else {
            unreachable!()
        };
        let route = LifecycleAccessIdentity {
            protocol_version: sandproof_protocol::lifecycle::PROTOCOL_VERSION,
            center: create.center.clone(),
            node: create.request.binding.node.clone(),
            session: create.request.binding.session.clone(),
            operation: create.request.binding.key.clone(),
            accepted_version: create.accepted_version,
            incarnation: *target_incarnation,
        };
        let context = context();
        let carrier = journal
            .require_checkpoint_reader_destination(&route, &context, 21)
            .unwrap();
        let mut b = checkpoint_material::tests::plan("b", 98);
        b.operation = route.operation.clone();
        b.operation.sequence = 98.try_into().unwrap();
        b.source.node = route.node.clone();
        b.source.session = route.session.clone();
        b.source.incarnation = route.incarnation;
        b.template_revision = template.template_revision.clone();
        journal.reserve_checkpoint_materials(&material, &b).unwrap();
        checkpoint_material::tests::stage_test_inputs(&mut journal, &material, &b);
        let adopted = journal.adopt_checkpoint_materials(&material, &b).unwrap();
        let mut operation = route.operation.clone();
        operation.sequence = 99.try_into().unwrap();
        let source = TargetExecution {
            session: route.session.clone(),
            incarnation: route.incarnation,
            target: TargetId::Original {
                session: route.session.clone(),
            },
            generation: 1.try_into().unwrap(),
        };
        let dispatch = RestoreDispatch {
            operation: operation.clone(),
            carrier: route.clone(),
            source_route: None,
            request: Request {
                protocol_version: sandproof_protocol::checkpoint::PROTOCOL_VERSION,
                window: operation.window,
                sequence: operation.sequence,
                action: Action::Restore {
                    expected: TargetPrecondition {
                        execution: source.clone(),
                        version: 1,
                    },
                    checkpoint: "b".try_into().unwrap(),
                },
            },
            candidate: TargetExecution {
                generation: 2.try_into().unwrap(),
                ..source
            },
            template_revision: b.template_revision.clone(),
            manifest: adopted.manifest_sha256,
            adoption: adopted.digest().unwrap(),
            original_prepare: ContentDigest::from_sha256([5; 32]),
        };
        let work = CheckpointMaterialWork {
            operation,
            node: route.node.clone(),
            destination: Some(route.clone()),
            material: CheckpointMaterialBinding {
                checkpoint: b.checkpoint.clone(),
                manifest: dispatch.manifest,
                adoption: dispatch.adoption,
            },
        };
        let original = CheckpointPreparation {
            domain: CheckpointPreparationDomain::Restore,
            restore_branch: None,
            source_route: None,
            reader: work.clone(),
            original_prepare: dispatch.original_prepare,
            runtime_id: "vm-c".try_into().unwrap(),
            runtime_generation: carrier.generation().try_into().unwrap(),
            candidate_plans: vec![ContentDigest::from_sha256([6; 32])],
        };
        let process = SourceProcessIdentity {
            pid: 1234,
            start_time_ticks: 5678,
            boot_id: "fixture-boot".into(),
        };
        let binding = PreparationBinding {
            original: &original,
            carrier: &carrier,
            process: &process,
            branch: None,
        };
        let hold = ContentDigest::from_sha256([7; 32]);
        assert_eq!(
            journal
                .bind_checkpoint_restore_fence(&material, &binding, Some(hold), None)
                .unwrap(),
            RestoreFenceStatus::Closed
        );
        if phase != "fenced" {
            journal
                .claim_checkpoint_preparation(&material, &binding, None)
                .unwrap();
        }
        if issued {
            assert!(
                journal
                    .permit_checkpoint_prepare(&binding, 0, &original.candidate_plans[0])
                    .unwrap()
            );
        }

        if let Some(evidence) = prepared {
            journal
                .record_checkpoint_preparation(&binding, vec![Some(evidence)])
                .unwrap();
        }
        if phase == "rollback" {
            journal
                .record_checkpoint_restore_refusal(&binding, ContentDigest::from_sha256([43; 32]))
                .unwrap();
        }
        let mut independent_reader = work;
        independent_reader.operation.sequence = 100.try_into().unwrap();
        independent_reader.destination = None;
        journal
            .with_checkpoint_reader(&material, &independent_reader, |_| Ok(()))
            .unwrap();

        if phase == "dispatched" {
            // An existing v1 journal can still retire its old dispatch when
            // optional checkpoint configuration has not run on restart.
            journal
                .journal
                .connection
                .execute("DROP TABLE host_checkpoint_restore_dispatched_exit", [])
                .unwrap();
        }
        let close = clean_native(&mut journal, &create, local);
        let reserved_bytes = adopted.reserved_bytes;
        let project = |input: &crate::FencedRestorePlanInput| {
            assert_eq!(input.runtime_id, original.runtime_id);
            assert_eq!(input.generation, original.runtime_generation);
            assert_eq!(input.scope, b.scope);
            assert_eq!(input.material_budget.get(), reserved_bytes);
            Ok(original.clone())
        };
        let finish_dispatched =
            |journal: &mut ControllerJournal, dispatch: &RestoreDispatch, expected| {
                journal.finish_dispatched_restore_after_terminal(
                    &material,
                    dispatch,
                    (&close.terminal, expected),
                    &context,
                    project,
                    &mut NeverCrash,
                )
            };
        let finish_unprepared = |journal: &mut ControllerJournal, dispatch: &RestoreDispatch| {
            journal.finish_fenced_restore_after_terminal(
                &material,
                dispatch,
                &close.terminal,
                &context,
                project,
                &mut NeverCrash,
            )
        };
        let finish = |journal: &mut ControllerJournal, dispatch: &RestoreDispatch| {
            if settle_dispatched {
                finish_dispatched(journal, dispatch, prepared).map(|result| {
                    result.map(|receipt| {
                        assert_eq!(receipt.prepared, prepared);
                        receipt.settlement
                    })
                })
            } else {
                finish_unprepared(journal, dispatch)
            }
        };
        for before_retire in [true, false] {
            assert_eq!(finish_unprepared(&mut journal, &dispatch).unwrap(), None);
            assert_eq!(
                finish_dispatched(&mut journal, &dispatch, prepared).unwrap(),
                None
            );
            if before_retire {
                journal
                    .confirm_lifecycle_terminal(&close.terminal, &context, &mut NeverCrash)
                    .unwrap();
            }
        }
        if settle_dispatched {
            assert!(matches!(
                journal.retire_reclaimed(
                    local.sandbox,
                    700_000,
                    |_| Err(crate::WorkerTransportError::ReplyLost),
                    &mut NeverCrash,
                ),
                Err(JournalError::UnresolvedAction)
            ));
            assert_eq!(
                finish_dispatched(&mut journal, &dispatch, prepared).unwrap(),
                None
            );
        }
        if expect_retirement {
            assert!(matches!(
                journal.close_lifecycle_window(&close, &context, &mut NeverCrash),
                Err(JournalError::UnresolvedAction)
            ));
        }
        journal
            .retire_reclaimed(local.sandbox, 700_000, |_| Ok(()), &mut NeverCrash)
            .unwrap();
        journal
            .close_lifecycle_window(&close, &context, &mut NeverCrash)
            .unwrap();
        if phase != "fenced" {
            assert_eq!(finish_unprepared(&mut journal, &dispatch).unwrap(), None);
        }
        let operation_key = serde_json::to_vec(&dispatch.operation).unwrap();
        let reader_finished = |journal: &ControllerJournal, operation: &[u8]| -> bool {
            journal
                .journal
                .connection
                .query_row(
                    "SELECT finished FROM host_checkpoint_material_reader WHERE operation=?1",
                    [operation],
                    |row| row.get(0),
                )
                .unwrap()
        };
        if !expect_retirement {
            assert_eq!(
                finish_dispatched(&mut journal, &dispatch, None).unwrap(),
                None
            );
            assert!(!reader_finished(&journal, &operation_key));
            continue;
        }
        if settle_dispatched {
            assert!(matches!(
                finish_dispatched(
                    &mut journal,
                    &dispatch,
                    Some(ContentDigest::from_sha256([44; 32]))
                ),
                Err(JournalError::Conflict)
            ));
            assert!(matches!(
                journal.record_checkpoint_preparation(
                    &binding,
                    vec![Some(ContentDigest::from_sha256([45; 32]))]
                ),
                Err(JournalError::Conflict)
            ));
            assert!(
                !journal
                    .permit_checkpoint_prepare(&binding, 0, &original.candidate_plans[0])
                    .unwrap()
            );
        } else {
            assert_eq!(
                finish_dispatched(&mut journal, &dispatch, None).unwrap(),
                None
            );
        }
        assert!(!reader_finished(&journal, &operation_key));
        let mut changed = dispatch.clone();
        changed.original_prepare = ContentDigest::from_sha256([8; 32]);
        assert!(matches!(
            finish(&mut journal, &changed),
            Err(JournalError::Conflict)
        ));
        changed = dispatch.clone();
        changed.template_revision = "other-revision".try_into().unwrap();
        assert!(matches!(
            finish(&mut journal, &changed),
            Err(JournalError::Conflict)
        ));
        let wrong_private_plan = |input: &crate::FencedRestorePlanInput| {
            let mut wrong = project(input)?;
            wrong.candidate_plans[0] = ContentDigest::from_sha256([9; 32]);
            Ok(wrong)
        };
        if settle_dispatched {
            assert!(matches!(
                journal.finish_dispatched_restore_after_terminal(
                    &material,
                    &dispatch,
                    (&close.terminal, prepared),
                    &context,
                    wrong_private_plan,
                    &mut NeverCrash,
                ),
                Err(JournalError::Conflict)
            ));
        } else {
            assert!(matches!(
                journal.finish_fenced_restore_after_terminal(
                    &material,
                    &dispatch,
                    &close.terminal,
                    &context,
                    wrong_private_plan,
                    &mut NeverCrash,
                ),
                Err(JournalError::Conflict)
            ));
        }
        transaction::fail_next_commit(true);
        assert!(matches!(
            finish(&mut journal, &dispatch),
            Err(JournalError::CommitUncertain(_))
        ));
        drop(journal);

        let mut journal = fixture::open(&path);
        fixture::refresh_epoch(&mut journal);
        let receipt = finish(&mut journal, &dispatch).unwrap().unwrap();
        assert_eq!(receipt.terminal, close.terminal);
        assert_eq!(receipt.reader.operation, dispatch.operation);
        assert_eq!(receipt.reader.manifest, adopted.manifest_sha256);
        assert!(reader_finished(&journal, &operation_key));
        assert!(!reader_finished(
            &journal,
            &serde_json::to_vec(&independent_reader.operation).unwrap()
        ));
        if settle_dispatched {
            assert_eq!(
                finish_dispatched(&mut journal, &dispatch, None).unwrap(),
                Some(crate::DispatchedRestoreTerminalReceipt {
                    settlement: receipt.clone(),
                    prepared,
                })
            );
        }
        assert_eq!(
            finish(&mut journal, &dispatch).unwrap().as_ref(),
            Some(&receipt)
        );
        assert!(
            journal
                .checkpoint_restore_ingress_closed(carrier.sandbox(), carrier.generation())
                .unwrap()
        );
        assert!(
            journal
                .require_checkpoint_reader_destination(&route, &context, 21)
                .is_err()
        );
        assert_eq!(
            journal.checkpoint_material_status(&material, &b).unwrap(),
            Some(crate::HostCheckpointMaterialStatus::Adopted(Box::new(
                adopted
            )))
        );
        assert_eq!(
            journal
                .retire_checkpoint_history(
                    &material,
                    &checkpoint_material::CheckpointHistoryRetirement {
                        node: route.node.clone(),
                        owner: dispatch.operation.owner.clone(),
                        closed_through: dispatch.operation.window,
                        operations: vec![dispatch.operation.clone()],
                    },
                )
                .unwrap(),
            1
        );
        assert!(matches!(
            finish(&mut journal, &dispatch),
            Err(JournalError::ObsoleteReceipt)
        ));
    }
}
