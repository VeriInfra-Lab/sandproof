use sandproof_protocol::checkpoint::{
    Acceptance, Action, Completion, OperationView, Outcome, Request, TargetId, TargetPrecondition,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("checkpoint_examples.json")).unwrap()
}

fn round_trip<T: DeserializeOwned + Serialize>(value: &Value) -> T {
    let decoded: T = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(&decoded).unwrap(), *value);
    decoded
}

#[test]
fn checkpoint_examples_round_trip_original_keys_and_outcomes() {
    for exchanges in fixture()["cases"].as_object().unwrap().values() {
        for exchange in exchanges.as_array().unwrap() {
            let request = &exchange["request"];
            let response = &exchange["response"];
            let request_key = if request["method"] == "POST" {
                let input: Request = round_trip(&request["body"]);
                (input.window.get(), input.sequence.get())
            } else {
                let path = request["path"].as_str().unwrap();
                let mut segments = path.rsplit('/');
                let sequence = segments.next().unwrap().parse().unwrap();
                let window = segments.next().unwrap().parse().unwrap();
                (window, sequence)
            };
            let operation = match response["status"].as_u64() {
                Some(202) => round_trip::<Acceptance>(&response["body"]).operation,
                Some(200) => round_trip::<OperationView>(&response["body"]).operation,
                _ => continue,
            };
            assert_eq!(
                (operation.window.get(), operation.sequence.get()),
                request_key
            );
        }
    }
}

#[test]
fn restore_reuses_the_target_and_fork_preserves_the_source() {
    let sample = fixture();
    let cases = &sample["cases"];
    let original: TargetPrecondition = round_trip(&sample["before"]["current"]);
    let saved = round_trip::<OperationView>(&cases["save_B"][2]["response"]["body"]);
    let restored = round_trip::<OperationView>(&cases["restore_original"][1]["response"]["body"]);
    let forked = round_trip::<OperationView>(&cases["fork_B"][1]["response"]["body"]);
    let Outcome::Ready {
        completion: Completion::Saved { checkpoint },
    } = saved.outcome
    else {
        panic!("expected a published checkpoint");
    };
    let Outcome::Ready {
        completion: Completion::Restored { current },
    } = restored.outcome
    else {
        panic!("expected a restored target");
    };
    let Outcome::Ready {
        completion: Completion::Forked { branches },
    } = forked.outcome
    else {
        panic!("expected a published branch");
    };

    assert_eq!(checkpoint.captured, original.execution);
    assert_eq!(current.execution.target, original.execution.target);
    assert_eq!(current.execution.session, original.execution.session);
    assert_eq!(
        current.execution.incarnation,
        original.execution.incarnation
    );
    assert!(current.execution.generation > original.execution.generation);
    assert!(current.version > original.version);
    assert_eq!(sample["before"]["derived_branches"], 0);
    assert_eq!(sample["after_restore"]["derived_branches"], 0);
    assert_eq!(sample["after_fork"]["derived_branches"], 1);
    assert_eq!(
        sample["after_fork"]["source_step"],
        sample["before"]["source_step"]
    );
    assert_eq!(
        sample["after_restore"]["source_step"],
        sample["checkpoint_step"]
    );
    assert_eq!(sample["after_fork"]["current"], sample["before"]["current"]);
    assert_eq!(branches.len(), 1);
    assert!(matches!(
        branches[0].execution.target,
        TargetId::Branch { .. }
    ));
    assert_ne!(branches[0].execution.target, original.execution.target);
    assert_ne!(
        saved.result_expires_at_ms,
        Some(checkpoint.checkpoint_expires_at_ms)
    );
    assert_ne!(
        sample["instance_expires_at_ms"],
        json!(checkpoint.checkpoint_expires_at_ms)
    );

    let replay = &cases["replay_restore"];
    assert_eq!(replay[0]["request"], replay[3]["request"]);
    assert_eq!(replay[2]["response"], replay[4]["response"]);
    assert_eq!(
        replay[4]["response"],
        cases["restore_original"][1]["response"]
    );
}

#[test]
fn checkpoint_requests_reject_client_identity_and_invalid_positive_fields() {
    let sample = fixture();
    let save = &sample["cases"]["save_B"][0]["request"]["body"];
    for (field, value) in [
        ("owner", json!("another-tenant")),
        ("deployment", json!("another-deployment")),
        ("window", json!(0)),
        ("sequence", json!(0)),
    ] {
        let mut bad = save.clone();
        bad[field] = value;
        assert!(serde_json::from_value::<Request>(bad).is_err(), "{field}");
    }
    let mut bad = save.clone();
    bad["action"]["expected"]["execution"]["generation"] = json!(0);
    assert!(serde_json::from_value::<Request>(bad).is_err());
    let mut bad = save.clone();
    bad["action"]["retention_ms"] = json!(0);
    assert!(serde_json::from_value::<Request>(bad).is_err());
    let mut omitted = save.clone();
    omitted["action"]
        .as_object_mut()
        .unwrap()
        .remove("retention_ms");
    let omitted: Request = serde_json::from_value(omitted).unwrap();
    assert_eq!(omitted, round_trip(save));

    // The ledger must compare an existing key before applying version admission.
    let mut later = save.clone();
    later["protocol_version"] = json!(2);
    let later: Request = round_trip(&later);
    assert_ne!(later, omitted);
    assert!(matches!(later.action, Action::Checkpoint { .. }));
}

#[test]
fn checkpoint_display_keeps_template_device_runtime_and_retention_separate() {
    use sandproof_protocol::checkpoint::{CheckpointPage, TargetView};

    let sample = fixture();
    let target: TargetView = round_trip(&sample["target_view"]);
    let page: CheckpointPage = round_trip(&sample["checkpoint_list"]["body"]);
    assert!(target.vsock_configured);
    assert_eq!(target.active_branches, 0);
    let [saved] = page.items.as_slice() else {
        panic!("expected one published checkpoint");
    };
    assert_eq!(saved.captured, target.current.execution);
    assert_eq!(saved.template_revision, target.template_revision);
    assert_eq!(
        Some(&saved.scope),
        target.capabilities.checkpoint_scope.as_ref()
    );
    assert_ne!(
        target.instance_expires_at_ms,
        saved.checkpoint_expires_at_ms
    );
    assert!(page.next_cursor.is_none());
}
