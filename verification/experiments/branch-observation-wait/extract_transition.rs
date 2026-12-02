#[path = "../../../sandbox-host-service/src/data_gateway/pre_dispatch.rs"]
mod pre_dispatch;

use pre_dispatch::{Completion, Decision};

pub fn transition_result(outcome: u8, initial: bool, expired: bool, same_observation: bool) -> u8 {
    let completion = match outcome {
        0 => Completion::Granted(11u8),
        1 => Completion::ObservationPending(12u8),
        2 => Completion::Application(13u8),
        _ => Completion::JoinFailed,
    };
    match pre_dispatch::decide(completion, initial, expired, same_observation) {
        Decision::Grant(payload)
        | Decision::WaitForObservation(payload)
        | Decision::Application(payload) => payload,
        Decision::RejectLate => 1,
        Decision::RejectObservation => 2,
        Decision::JoinFailed => 3,
    }
}

#[test]
fn unexpired_grant_only() {
    for initial in [false, true] {
        for same in [false, true] {
            assert_eq!(transition_result(0, initial, false, same), 11);
            assert_eq!(
                transition_result(0, initial, true, same),
                1,
                "late grant escaped"
            );
        }
    }
}

#[test]
fn exact_initial_observation_only() {
    for initial in [false, true] {
        for expired in [false, true] {
            for same in [false, true] {
                let expected = if initial && !expired && same { 12 } else { 2 };
                assert_eq!(
                    transition_result(1, initial, expired, same),
                    expected,
                    "invalid observation retried"
                );
            }
        }
    }
}

#[test]
fn failures_preserve_variant_and_payload() {
    for initial in [false, true] {
        for expired in [false, true] {
            for same in [false, true] {
                assert_eq!(transition_result(2, initial, expired, same), 13);
                assert_eq!(transition_result(3, initial, expired, same), 3);
            }
        }
    }
}
