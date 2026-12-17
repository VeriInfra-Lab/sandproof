use super::*;
use crate::lifecycle::{
    CenterIdentity, ExpectedSession, OperationBinding, OperationKey, RetentionBinding,
};
#[path = "../../tests/support/lifecycle.rs"]
mod fixture;

fn create() -> AcceptedLifecycleIntent {
    let node = fixture::node("host-a");
    AcceptedLifecycleIntent {
        center: CenterIdentity {
            deployment: node.deployment_id.clone(),
            center: "center".try_into().unwrap(),
        },
        retention: RetentionBinding {
            slot: 1,
            window: 1.try_into().unwrap(),
        },
        accepted_version: 1,
        request: crate::lifecycle::LifecycleRequest {
            binding: OperationBinding {
                protocol_version: crate::lifecycle::PROTOCOL_VERSION,
                node: node.clone(),
                session: "sandbox-1".try_into().unwrap(),
                key: OperationKey {
                    deployment: node.deployment_id,
                    owner: "1".try_into().unwrap(),
                    window: 1.try_into().unwrap(),
                    sequence: 1.try_into().unwrap(),
                },
                expected: ExpectedSession::Absent,
            },
            operation: LifecycleOperation::Create {
                create: fixture::binding(),
                target_incarnation: 1.try_into().unwrap(),
            },
        },
    }
}

fn refused(original: &AcceptedLifecycleIntent) -> CreateObservation {
    CreateObservation {
        request: original.clone(),
        current_request: original.clone(),
        historical_create_succeeded: false,
        readiness: CurrentCreateReadiness::Refused {
            reason: CreateRefusalReason::Capacity,
        },
    }
}

#[test]
fn refusal_is_bound_to_complete_original_create_without_historical_success() {
    let original = create();
    let view = refused(&original);
    assert!(view.matches_request(&original));
    let bytes = serde_json::to_vec(&view).unwrap();
    assert_eq!(
        serde_json::from_slice::<CreateObservation>(&bytes).unwrap(),
        view
    );
    let mut changed = view.clone();
    let LifecycleOperation::Create { create, .. } = &mut changed.request.request.operation else {
        unreachable!()
    };
    create.options.push(b' ');
    assert!(!changed.matches_request(&original));
    changed = view.clone();
    changed.historical_create_succeeded = true;
    assert!(!changed.matches_request(&original));
    changed = view;
    changed.current_request.request.binding.key.owner = "2".try_into().unwrap();
    assert!(!changed.matches_request(&original));
}

#[test]
fn original_refusal_survives_only_its_later_complete_destroy() {
    let original = create();
    let mut view = refused(&original);
    view.current_request.request.operation = LifecycleOperation::Destroy {};
    view.current_request.request.binding.expected = ExpectedSession::Version(1);
    view.current_request.request.binding.key.sequence = 2.try_into().unwrap();
    view.current_request.accepted_version = 2;
    assert!(view.matches_request(&original));
    let destroy = view.current_request.clone();
    view.current_request.request.binding.key = original.request.binding.key.clone();
    assert!(!view.matches_request(&original));
    view.current_request = destroy.clone();
    view.current_request.accepted_version = 3;
    assert!(!view.matches_request(&original));
    view.current_request = destroy;
    view.current_request.request.operation = LifecycleOperation::Renew {
        incarnation: 1.try_into().unwrap(),
        end_at_ms: 1100,
        extend_only: false,
    };
    assert!(!view.matches_request(&original));
}

#[test]
fn continued_unload_observation_keeps_original_create_and_exact_current_incarnation() {
    let original = create();
    let mut current = original.clone();
    current.accepted_version = 2;
    current.request.binding.expected = ExpectedSession::Version(1);
    current.request.binding.key.sequence = 2.try_into().unwrap();
    current.request.operation = LifecycleOperation::Unload {
        source_incarnation: 1.try_into().unwrap(),
        capture: 1.try_into().unwrap(),
    };
    let mut view = CreateObservation {
        request: original.clone(),
        current_request: current,
        historical_create_succeeded: true,
        readiness: CurrentCreateReadiness::Observed {
            facts: CurrentReadyFacts {
                started_at_ms: 1,
                startup_deadline_ms: 1000,
                observed_at_ms: 2,
                end_at_ms: 101,
                max_end_at_ms: 501,
            },
        },
    };
    assert!(view.matches_request(&original));
    view.current_request.request.operation = LifecycleOperation::Unload {
        source_incarnation: 2.try_into().unwrap(),
        capture: 1.try_into().unwrap(),
    };
    assert!(!view.matches_request(&original));
    view.current_request.request.operation = LifecycleOperation::Unload {
        source_incarnation: 1.try_into().unwrap(),
        capture: 1.try_into().unwrap(),
    };
    view.historical_create_succeeded = false;
    assert!(!view.matches_request(&original));
    view.historical_create_succeeded = true;
    view.current_request.request.binding.key.owner = "other".try_into().unwrap();
    assert!(!view.matches_request(&original));
}

#[test]
#[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
fn h12_create_observation_enforces_all_six_guards() {
    let original = create();
    let mut renew_current = original.clone();
    renew_current.accepted_version = 2;
    renew_current.request.binding.expected = ExpectedSession::Version(1);
    renew_current.request.binding.key.sequence = 2.try_into().unwrap();
    renew_current.request.operation = LifecycleOperation::Renew {
        incarnation: 2.try_into().unwrap(),
        end_at_ms: 1100,
        extend_only: false,
    };

    // 1. Renew targeting a different incarnation must be rejected for NotRunning | Expired | Pending.
    for readiness in [
        CurrentCreateReadiness::NotRunning,
        CurrentCreateReadiness::Expired,
        CurrentCreateReadiness::Pending,
    ] {
        let view = CreateObservation {
            request: original.clone(),
            current_request: renew_current.clone(),
            historical_create_succeeded: true,
            readiness,
        };
        assert!(!view.matches_request(&original));
    }

    // 2. Reused key (!current_key_differs) must be rejected for Renew and fallback NotCurrent.
    let mut reused_renew = renew_current.clone();
    reused_renew.request.operation = LifecycleOperation::Renew {
        incarnation: 1.try_into().unwrap(),
        end_at_ms: 1100,
        extend_only: false,
    };
    reused_renew.request.binding.key = original.request.binding.key.clone();
    assert!(
        !CreateObservation {
            request: original.clone(),
            current_request: reused_renew,
            historical_create_succeeded: true,
            readiness: CurrentCreateReadiness::Pending,
        }
        .matches_request(&original)
    );

    let mut reused_destroy = original.clone();
    reused_destroy.accepted_version = 2;
    reused_destroy.request.binding.expected = ExpectedSession::Version(1);
    reused_destroy.request.operation = LifecycleOperation::Destroy {};
    assert!(
        !CreateObservation {
            request: original.clone(),
            current_request: reused_destroy,
            historical_create_succeeded: true,
            readiness: CurrentCreateReadiness::NotCurrent,
        }
        .matches_request(&original)
    );

    // 3. Invalid original request must be rejected for non-Refused readiness too.
    let mut bad_original = original.clone();
    let LifecycleOperation::Create { create, .. } = &mut bad_original.request.operation else {
        unreachable!()
    };
    create.timeout_ms = 0;
    assert!(
        !CreateObservation {
            request: bad_original.clone(),
            current_request: bad_original.clone(),
            historical_create_succeeded: false,
            readiness: CurrentCreateReadiness::Pending,
        }
        .matches_request(&bad_original)
    );

    // 4. Mismatched expected_accepted_version for original or current must be rejected.
    let mut bad_orig_ver = original.clone();
    bad_orig_ver.accepted_version = 2;
    assert!(
        !CreateObservation {
            request: bad_orig_ver.clone(),
            current_request: bad_orig_ver.clone(),
            historical_create_succeeded: false,
            readiness: CurrentCreateReadiness::Pending,
        }
        .matches_request(&bad_orig_ver)
    );

    let mut bad_cur_ver = original.clone();
    bad_cur_ver.accepted_version = 2;
    bad_cur_ver.request.binding.expected = ExpectedSession::Version(5);
    bad_cur_ver.request.binding.key.sequence = 2.try_into().unwrap();
    bad_cur_ver.request.operation = LifecycleOperation::Destroy {};
    assert!(
        !CreateObservation {
            request: original.clone(),
            current_request: bad_cur_ver,
            historical_create_succeeded: false,
            readiness: CurrentCreateReadiness::NotCurrent,
        }
        .matches_request(&original)
    );

    // 5. Invalid original_retention must be rejected.
    for slot in [0, 4097] {
        let mut bad_ret = original.clone();
        bad_ret.retention.slot = slot;
        assert!(
            !CreateObservation {
                request: bad_ret.clone(),
                current_request: bad_ret.clone(),
                historical_create_succeeded: false,
                readiness: CurrentCreateReadiness::Pending,
            }
            .matches_request(&bad_ret)
        );
    }

    // 6. Unload + Observed must bind startup_deadline_ms and started_at_ms + max_lifetime_ms.
    let mut unload_current = original.clone();
    unload_current.accepted_version = 2;
    unload_current.request.binding.expected = ExpectedSession::Version(1);
    unload_current.request.binding.key.sequence = 2.try_into().unwrap();
    unload_current.request.operation = LifecycleOperation::Unload {
        source_incarnation: 1.try_into().unwrap(),
        capture: 1.try_into().unwrap(),
    };
    for (startup_deadline_ms, max_end_at_ms) in [(999, 501), (1000, 502)] {
        assert!(
            !CreateObservation {
                request: original.clone(),
                current_request: unload_current.clone(),
                historical_create_succeeded: true,
                readiness: CurrentCreateReadiness::Observed {
                    facts: CurrentReadyFacts {
                        started_at_ms: 1,
                        startup_deadline_ms,
                        observed_at_ms: 2,
                        end_at_ms: 101,
                        max_end_at_ms,
                    },
                },
            }
            .matches_request(&original)
        );
    }
}
