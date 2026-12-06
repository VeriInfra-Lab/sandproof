use super::*;

#[test]
fn before_admission_query_matches_the_whole_intent_and_returns_the_create() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let (mut journal, _) = ready(&path);
    let intent = unload();
    let context = v3::context();
    assert_eq!(
        journal
            .lifecycle_unload_before_admission_origin(&intent, &context)
            .unwrap(),
        None
    );
    journal
        .close_lifecycle_unload_before_admission(&intent, &context, 10, &mut NeverCrash)
        .unwrap();
    drop(journal);
    let journal = v3::open(&path);
    assert_eq!(
        journal
            .lifecycle_unload_before_admission_origin(&intent, &context)
            .unwrap(),
        Some(v3::request())
    );

    let mut other_capture = intent.clone();
    let LifecycleOperation::Unload { capture, .. } = &mut other_capture.request.operation else {
        unreachable!()
    };
    *capture = CaptureId::try_from(9).unwrap();
    other_capture.validate(&context).unwrap();
    assert!(matches!(
        journal.lifecycle_unload_before_admission_origin(&other_capture, &context),
        Err(JournalError::Conflict)
    ));

    let mut missing = intent;
    missing.request.binding.key.sequence = 9.try_into().unwrap();
    missing.validate(&context).unwrap();
    assert!(matches!(
        journal.lifecycle_unload_before_admission_origin(&missing, &context),
        Err(JournalError::Conflict)
    ));
}

#[test]
fn before_admission_query_returns_the_latest_resume_only_while_current() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, resume) = material_quota::resumed_with_scene_budget(&dir.path().join("db"));
    let intent = material_quota::next_unload(&resume, 2);
    let context = v3::context();
    close_before(&mut journal, &resume, &intent);
    assert_eq!(
        journal
            .lifecycle_unload_before_admission_origin(&intent, &context)
            .unwrap(),
        Some(resume)
    );
    let next = material_quota::next_unload(&intent, 3);
    journal
        .record_lifecycle_intent(&next, &context, &mut NeverCrash)
        .unwrap();
    let old = journal.lifecycle_work_state(&intent, &context).unwrap();
    assert!(!old.current && !old.terminal);
    assert!(
        journal
            .lifecycle_original_continued_result(&intent, &context)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        journal
            .lifecycle_unload_before_admission_origin(&intent, &context)
            .unwrap(),
        None
    );
}

#[test]
fn before_admission_query_skips_a_current_after_capture_result() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, resume) = material_quota::resumed_with_scene_budget(&dir.path().join("db"));
    let intent = material_quota::next_unload(&resume, 2);
    let context = v3::context();
    material_quota::continue_explicit_no_request(&mut journal, &intent);
    let state = journal.lifecycle_work_state(&intent, &context).unwrap();
    assert!(state.current && !state.terminal);
    assert!(
        journal
            .lifecycle_original_continued_result(&intent, &context)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        journal
            .lifecycle_unload_before_admission_origin(&intent, &context)
            .unwrap(),
        None
    );
}

#[test]
fn before_admission_query_reports_world_and_missing_inbox_before_bad_envelope() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut journal = v3::open(&path);
    let mut invalid = unload();
    invalid.accepted_version = 0;
    let context = v3::context();
    assert!(invalid.validate(&context).is_err());
    assert!(matches!(
        journal.lifecycle_unload_before_admission_origin(&invalid, &context),
        Err(JournalError::UnsupportedStore)
    ));

    let open_tx = journal.journal.connection.unchecked_transaction().unwrap();
    assert!(matches!(
        journal.lifecycle_unload_before_admission_origin(&invalid, &context),
        Err(JournalError::CorruptStore)
    ));
    open_tx.rollback().unwrap();
    journal
        .initialize_lifecycle_inbox(v3::config(), config(), &mut NeverCrash)
        .unwrap();
    assert!(matches!(
        journal.lifecycle_unload_before_admission_origin(&invalid, &context),
        Err(JournalError::Conflict)
    ));
}
