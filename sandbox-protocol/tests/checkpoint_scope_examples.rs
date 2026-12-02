use sandproof_protocol::checkpoint::{
    Acceptance, Action, Checkpoint, Completion, OperationView, Outcome, Request, SaveMethod,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("checkpoint_scope_examples.json")).unwrap()
}

fn round_trip<T: DeserializeOwned + Serialize>(value: &Value) -> T {
    let decoded: T = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(&decoded).unwrap(), *value);
    decoded
}

#[test]
fn checkpoint_scopes_share_the_original_wire_without_relabeling_old_material() {
    let example = fixture();
    let request: Request = round_trip(&example["save"]);
    let Action::Checkpoint { expected, .. } = request.action else {
        panic!("expected a save request");
    };
    let accepted: Acceptance = round_trip(&example["accepted"]);
    let saved: OperationView = round_trip(&example["whole_root"]);
    let Outcome::Ready {
        completion: Completion::Saved { checkpoint },
    } = saved.outcome
    else {
        panic!("expected a published checkpoint");
    };
    let old: Checkpoint = round_trip(&example["legacy"]);
    assert_eq!(request.protocol_version, 1);
    assert_eq!(saved.operation, accepted.operation);
    assert_eq!(saved.operation.sequence, request.sequence);
    assert_eq!(saved.operation.window, request.window);
    assert_eq!(checkpoint.captured, expected.execution);
    assert_eq!(checkpoint.scope.as_str(), "training-whole-root-v1");
    assert_eq!(old.scope.as_str(), "training-workspace");
    assert_ne!(checkpoint.template_revision, old.template_revision);
    assert_eq!(checkpoint.save_method, SaveMethod::Physical);
    assert_eq!(old.save_method, SaveMethod::Physical);

    let mut wrong = example["save"].clone();
    wrong["action"]["scope"] = json!("training-whole-root-v1");
    assert!(serde_json::from_value::<Request>(wrong).is_err());
}

#[test]
fn unresolved_and_failed_scope_examples_expose_no_checkpoint() {
    let example = fixture();
    let accepted: Acceptance = round_trip(&example["accepted"]);
    for sample in [
        "reconciling",
        "cleaning_up",
        "capture_failed",
        "unsupported_scope",
    ] {
        let value = &example[sample];
        let view: OperationView = round_trip(value);
        assert_eq!(view.operation, accepted.operation);
        let mut invalid = value.clone();
        invalid["outcome"]["completion"] = example["whole_root"]["outcome"]["completion"].clone();
        assert!(serde_json::from_value::<OperationView>(invalid).is_err());
    }
    let restore: Request = round_trip(&example["restore"]);
    let Action::Restore { checkpoint, .. } = restore.action else {
        panic!("expected a restore request");
    };
    assert_eq!(
        json!(checkpoint),
        example["whole_root"]["outcome"]["completion"]["checkpoint"]["checkpoint"]
    );
    let unavailable: OperationView = round_trip(&example["restore_unavailable"]);
    assert_eq!(unavailable.operation.sequence, restore.sequence);
    assert_eq!(unavailable.operation.window, restore.window);
    assert!(matches!(unavailable.outcome, Outcome::Failed { .. }));
}
