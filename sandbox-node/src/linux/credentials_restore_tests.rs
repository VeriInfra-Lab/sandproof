//! The real SQLite Resume claim feeds the node's original credential decision.
use super::{GuestSecret, HotFanoutTemplate, launch_secret, launch_targets};
use sandbox_controller_core as core;
use sandproof_controller_service::{
    JournalError, NeverCrash, application::LifecycleLaunchTarget, capture::SourceProcessIdentity,
};
use sandproof_protocol::lifecycle::{
    AcceptedLifecycleIntent, ContentDigest, ExpectedSession, LifecycleOperation,
};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

#[allow(
    dead_code,
    reason = "shared durable capture fixture includes terminal cases"
)]
#[path = "../../../controller-service/tests/support/lifecycle_application.rs"]
mod current;
use current::fixture as local;
#[allow(dead_code, reason = "only original Unload preparation is needed here")]
#[path = "../../../sandbox-host-service/tests/driver/material_fixture.rs"]
mod material;

fn source() -> Arc<Mutex<local::State>> {
    Arc::new(Mutex::new(local::State {
        epoch: local::TestEpoch::Matching,
        source: Some(SourceProcessIdentity {
            pid: 1234,
            start_time_ticks: 5678,
            boot_id: "fixture-boot".into(),
        }),
        ..local::State::default()
    }))
}

#[test]
fn sqlite_resume_target_enters_the_node_without_granting_a_cold_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("controller.db");
    let (mut journal, _, unload) = material::unloaded(&db, &source());
    let mut resume = unload;
    resume.accepted_version = 3;
    resume.request.binding.expected = ExpectedSession::Version(2);
    resume.request.binding.key.sequence = 3.try_into().unwrap();
    resume.request.operation = LifecycleOperation::Resume {
        source_incarnation: 101.try_into().unwrap(),
        target_incarnation: 102.try_into().unwrap(),
        capture: 1.try_into().unwrap(),
        manifest_digest: ContentDigest::from_sha256([88; 32]),
    };
    journal
        .record_lifecycle_intent(&resume, &current::context(), &mut NeverCrash)
        .unwrap();
    let admitted = journal
        .admit_lifecycle_resume(
            &resume,
            &current::context(),
            10,
            current::limits(),
            local::compute(),
            &mut NeverCrash,
        )
        .unwrap()
        .local
        .unwrap();
    drop(journal);
    let journal = current::open(&db);
    let key = core::OperationKey {
        sandbox: admitted.sandbox,
        operation: admitted.operation,
    };
    let launch = journal.lifecycle_launch_target(key).unwrap();
    let LifecycleLaunchTarget::Resume(restore) = &launch else {
        panic!("the saved Resume must retain its original credential purpose");
    };
    let original = current::request();
    assert_eq!(
        restore.original_workspace().create,
        original.request.binding.key
    );
    assert_eq!(
        restore.original_workspace().session,
        original.request.binding.session
    );
    let work = journal
        .lifecycle_restore_work(&resume, &current::context())
        .unwrap();
    assert!(restore.matches_work(&work).unwrap());
    assert!(matches!(
        journal.lifecycle_launch_target(core::OperationKey {
            sandbox: admitted.sandbox,
            operation: core::OperationId(1),
        }),
        Err(JournalError::Conflict)
    ));

    let pin = HotFanoutTemplate {
        descriptor_digest: [3; 32],
        checkpoint_id: "workspace-start".into(),
        max_branches: 2,
        checkpoint_bootstrap: true,
        checkpoint_scope: Some("training-whole-root-v1".try_into().unwrap()),
    };
    assert_eq!(
        launch_targets(Some(&pin), &launch, 2).unwrap(),
        (None, Some(restore))
    );
    assert!(launch_targets(Some(&pin), &launch, 1).is_err());
    assert!(launch_targets(Some(&pin), &LifecycleLaunchTarget::Unmanaged, 2).is_err());
    let cold = LifecycleLaunchTarget::Create(restore.original_workspace().clone());
    assert_eq!(
        launch_targets(Some(&pin), &cold, 1).unwrap(),
        (Some(restore.original_workspace()), None),
    );
    assert_eq!(launch_targets(None, &launch, 2).unwrap(), (None, None));
    let options = journal.create_options(admitted.sandbox).unwrap();
    let cold_record = launch_secret(Some(&pin), &cold, 1, &"a".repeat(64), &options).unwrap();
    let record = launch_secret(Some(&pin), &launch, 2, &"b".repeat(64), &options).unwrap();
    let saved: GuestSecret = serde_json::from_slice(&serde_json::to_vec(&record).unwrap()).unwrap();
    assert_eq!(saved, record);
    assert_ne!(cold_record.sha512, saved.sha512);
    assert!(saved.workspace.is_none());
    assert_eq!(saved.restore_target.as_ref(), Some(restore));
    let mut changed = serde_json::to_value(saved.restore_target.unwrap()).unwrap();
    changed["work_binding"] = serde_json::to_value(ContentDigest::from_sha256([1; 32])).unwrap();
    let wrong: sandproof_controller_service::capture::RestoreLaunchTarget =
        serde_json::from_value(changed).unwrap();
    assert!(!wrong.matches_work(&work).unwrap());
}
