//! Synchronous decision after a blocking check, before touching the request or relay.

pub(super) enum Completion<Grant, Observation, Error> {
    Granted(Grant),
    ObservationPending(Observation),
    Application(Error),
    JoinFailed,
}

pub(super) enum Decision<Grant, Observation, Error> {
    Grant(Grant),
    WaitForObservation(Observation),
    RejectLate,
    RejectObservation,
    Application(Error),
    JoinFailed,
}

pub(super) fn decide<Grant, Observation, Error>(
    completion: Completion<Grant, Observation, Error>,
    initial: bool,
    expired: bool,
    same_observation: bool,
) -> Decision<Grant, Observation, Error> {
    match completion {
        Completion::Granted(grant) => {
            if expired {
                Decision::RejectLate
            } else {
                Decision::Grant(grant)
            }
        }
        Completion::ObservationPending(original) => {
            if initial && !expired && same_observation {
                Decision::WaitForObservation(original)
            } else {
                Decision::RejectObservation
            }
        }
        Completion::Application(error) => Decision::Application(error),
        Completion::JoinFailed => Decision::JoinFailed,
    }
}
