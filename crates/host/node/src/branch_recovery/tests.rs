use super::*;
use sandproof_protocol::checkpoint::{TargetExecution, TargetId};
use sandproof_protocol::internal::PositiveCounter;

fn generation(value: u64) -> NonZeroU64 {
    NonZeroU64::new(value).unwrap()
}

fn plan() -> RecoveryPlan {
    let deployment: sandproof_protocol::DeploymentId = "deployment".try_into().unwrap();
    RecoveryPlan {
        key: OperationKey {
            deployment: deployment.clone(),
            owner: "owner".try_into().unwrap(),
            window: 1.try_into().unwrap(),
            sequence: 7.try_into().unwrap(),
        },
        node: NodeIdentity {
            deployment_id: deployment,
            node_id: "node".try_into().unwrap(),
            node_generation: PositiveCounter::try_from(1).unwrap(),
        },
        source: TargetPrecondition {
            execution: TargetExecution {
                session: "parent".try_into().unwrap(),
                incarnation: 2.try_into().unwrap(),
                target: TargetId::Branch {
                    branch: "target".try_into().unwrap(),
                },
                generation: generation(4),
            },
            version: 9,
        },
        checkpoint: "checkpoint".try_into().unwrap(),
        candidate_generation: generation(5),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    Admission(AdmissionRejection),
    Freeze,
    Prepare,
    DecisionUnavailable,
    SelectionDeclined,
    LoseDecisionReply,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Error {
    ReplyLost,
    StaleWorker,
}

// The fixture models separate physical effects and a durable position so
// restart/replay assertions do not infer route or process state from a phase.
struct Fixture {
    progress: RecoveryProgress,
    fault: Option<Fault>,
    effects: Vec<RecoveryAction>,
    source: Option<Workload>,
    candidate: Option<Workload>,
    route: Option<Selection>,
    sibling: Workload,
    reserved: bool,
    old_authorization: bool,
    decision: Option<Selection>,
    decisions: usize,
    builds: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Workload {
    pid: u32,
    start_ticks: u64,
    counter: u32,
    offset: u32,
    marker: &'static str,
    frozen: bool,
}

impl Workload {
    fn advance(&mut self) {
        assert!(!self.frozen);
        self.counter += 1;
        self.offset += 1;
    }
}

const C: Workload = Workload {
    pid: 42,
    start_ticks: 401,
    counter: 20,
    offset: 20,
    marker: "twenty",
    frozen: false,
};

const B: Workload = Workload {
    pid: 57,
    start_ticks: 527,
    counter: 12,
    offset: 12,
    marker: "twelve",
    frozen: true,
};

impl Fixture {
    fn new(fault: Option<Fault>) -> Self {
        Self {
            progress: RecoveryProgress::new(plan()).unwrap(),
            fault,
            effects: Vec::new(),
            source: Some(C),
            candidate: None,
            route: Some(Selection::Source),
            sibling: C,
            reserved: false,
            old_authorization: true,
            decision: None,
            decisions: 0,
            builds: 0,
        }
    }

    fn poll(&mut self) -> Result<RecoveryProgress, ReconcileError<Error>> {
        // Every poll creates a fresh driver and re-reads the original key.
        let key = self.progress.plan().key.clone();
        reconcile_once(self, &key)
    }

    fn until(&mut self, action: RecoveryAction) {
        for _ in 0..16 {
            if self.progress.next_action() == Some(action) {
                return;
            }
            self.poll().unwrap();
        }
        panic!("never reached {action:?}");
    }

    fn resolve_selection(&mut self, prefer: Selection) -> Result<ActionOutcome, Error> {
        assert!(self.reserved && self.route.is_none());
        if let Some(selected) = self.decision {
            return Ok(ActionOutcome::Decided(selected));
        }
        if self.fault == Some(Fault::DecisionUnavailable) {
            return Ok(ActionOutcome::Unknown);
        }
        let selected = if self.fault == Some(Fault::SelectionDeclined) {
            Selection::Source
        } else {
            prefer
        };
        self.decisions += 1;
        self.decision = Some(selected);
        if self.fault == Some(Fault::LoseDecisionReply) {
            // Redis committed, while the host has not recorded receipt.
            return Err(Error::ReplyLost);
        }
        Ok(ActionOutcome::Decided(selected))
    }

    fn apply_effect(&mut self, action: RecoveryAction) -> Result<ActionOutcome, Error> {
        use ActionOutcome as O;
        use RecoveryAction as A;
        Ok(match action {
            A::VerifyAndReserve => {
                if let Some(Fault::Admission(reason)) = self.fault {
                    O::Rejected(reason)
                } else {
                    self.reserved = true;
                    O::Confirmed
                }
            }
            A::CloseRoutes => {
                assert!(self.reserved);
                assert!(self.candidate.is_none());
                self.route = None;
                O::Confirmed
            }
            A::DrainAndFreezeSource => {
                assert!(self.route.is_none());
                self.source.as_mut().unwrap().frozen = true;
                if self.fault == Some(Fault::Freeze) {
                    O::FreezeFailed
                } else {
                    O::Confirmed
                }
            }
            A::PrepareCandidate => {
                assert!(self.reserved && self.route.is_none());
                assert!(self.source.unwrap().frozen);
                self.candidate = Some(B);
                self.builds += 1;
                if self.fault == Some(Fault::Prepare) {
                    O::PreparationFailed
                } else {
                    O::Confirmed
                }
            }
            A::ResolveSelection { prefer } => self.resolve_selection(prefer)?,
            A::DiscardCandidate => {
                assert_eq!(self.decisions, 1);
                assert!(self.route.is_none());
                self.candidate = None;
                O::Confirmed
            }
            A::ContinueSource => {
                assert!(self.route.is_none() && self.candidate.is_none());
                let original = self.source.as_mut().unwrap();
                assert_eq!((original.pid, original.start_ticks), (C.pid, C.start_ticks));
                original.frozen = false;
                O::Confirmed
            }
            A::PublishSource => {
                assert!(self.route.is_none() && self.candidate.is_none());
                assert_eq!(self.source, Some(C));
                self.route = Some(Selection::Source);
                O::Confirmed
            }
            A::FenceSource => {
                assert_eq!(self.decisions, 1);
                assert!(self.route.is_none());
                self.old_authorization = false;
                O::Confirmed
            }
            A::ActivateCandidate => {
                assert!(self.route.is_none() && !self.old_authorization);
                assert!(self.source.unwrap().frozen);
                self.candidate.as_mut().unwrap().frozen = false;
                O::Confirmed
            }
            A::PublishCandidate => {
                assert!(self.route.is_none() && !self.old_authorization);
                assert!(self.source.unwrap().frozen && !self.candidate.unwrap().frozen);
                self.route = Some(Selection::Candidate);
                O::Confirmed
            }
            A::RetireSource => {
                assert_eq!(self.route, Some(Selection::Candidate));
                self.source = None;
                O::Confirmed
            }
            A::SettleReservations => {
                match self.route {
                    Some(Selection::Source) => assert!(self.candidate.is_none()),
                    Some(Selection::Candidate) => assert!(self.source.is_none()),
                    None => panic!("settled before publishing"),
                }
                self.reserved = false;
                O::Confirmed
            }
        })
    }

    fn finish(&mut self) -> RecoveryResult {
        for _ in 0..16 {
            let progress = self.poll().unwrap();
            if progress.next_action().is_none() {
                return progress.result();
            }
        }
        panic!("operation never finished");
    }
}

impl RecoveryBackend for Fixture {
    type Error = Error;

    fn load(&mut self, _: &OperationKey) -> Result<RecoveryProgress, Self::Error> {
        Ok(self.progress.clone())
    }

    fn reconcile(
        &mut self,
        expected: &RecoveryProgress,
        action: RecoveryAction,
    ) -> Result<RecoveryProgress, Self::Error> {
        if expected != &self.progress || Some(action) != expected.next_action() {
            return Err(Error::StaleWorker);
        }
        self.effects.push(action);
        let outcome = self.apply_effect(action)?;
        self.progress = expected
            .with_receipt(&RecoveryReceipt {
                expected: expected.clone(),
                action,
                outcome,
            })
            .unwrap();
        Ok(self.progress.clone())
    }
}

#[test]
fn admission_rejections_leave_source_untouched() {
    for reason in [
        AdmissionRejection::StaleTarget,
        AdmissionRejection::CheckpointUnreadable,
        AdmissionRejection::IncompatibleCheckpoint,
        AdmissionRejection::CoexistenceBudget,
    ] {
        let mut backend = Fixture::new(Some(Fault::Admission(reason)));
        assert_eq!(backend.finish(), RecoveryResult::Rejected(reason));
        assert_eq!(backend.effects, [RecoveryAction::VerifyAndReserve]);
        assert_eq!(backend.route, Some(Selection::Source));
        assert_eq!(backend.source, Some(C));
        assert!(!backend.reserved);
    }
}

#[test]
fn preparation_failure_discards_partial_candidate_and_original_source_continues() {
    let mut backend = Fixture::new(Some(Fault::Prepare));
    assert_eq!(
        backend.finish(),
        RecoveryResult::Failed(RecoveryFailure::PreparationFailed)
    );
    assert_eq!(backend.route, Some(Selection::Source));
    assert!(backend.candidate.is_none() && !backend.reserved);
    let original = backend.source.as_mut().unwrap();
    original.advance();
    assert_eq!(
        *original,
        Workload {
            counter: 21,
            offset: 21,
            ..C
        }
    );
    assert_eq!(backend.sibling, C);
    assert!(!backend.effects.contains(&RecoveryAction::RetireSource));
}

#[test]
fn freeze_failure_and_declined_selection_resume_source() {
    for (fault, reason, builds) in [
        (Fault::Freeze, RecoveryFailure::FreezeFailed, 0),
        (
            Fault::SelectionDeclined,
            RecoveryFailure::SelectionDeclined,
            1,
        ),
    ] {
        let mut backend = Fixture::new(Some(fault));
        assert_eq!(backend.finish(), RecoveryResult::Failed(reason));
        assert_eq!(backend.route, Some(Selection::Source));
        assert_eq!(backend.source, Some(C));
        assert_eq!(backend.builds, builds);
        assert!(backend.candidate.is_none() && !backend.reserved);
        assert!(backend.old_authorization);
    }
}

#[test]
fn unknown_decision_never_publishes_or_discards_either_side() {
    for prefer in [Selection::Source, Selection::Candidate] {
        let fault = (prefer == Selection::Source).then_some(Fault::Prepare);
        let mut backend = Fixture::new(fault);
        let action = RecoveryAction::ResolveSelection { prefer };
        backend.until(action);
        backend.fault = Some(Fault::DecisionUnavailable);
        let original = backend.progress.clone();
        let effects_before = backend.effects.len();
        for _ in 0..3 {
            assert_eq!(backend.poll().unwrap(), original);
            assert_eq!(backend.route, None);
            assert!(backend.reserved && backend.source.unwrap().frozen);
            assert_eq!(backend.candidate, Some(B));
            assert_eq!(backend.decisions, 0);
        }
        assert_eq!(&backend.effects[effects_before..], [action; 3]);
    }
}

#[test]
fn lost_commit_reply_replays_once_and_switches_only_after_old_route_fence() {
    use RecoveryAction as A;
    let mut backend = Fixture::new(Some(Fault::LoseDecisionReply));
    let decide = A::ResolveSelection {
        prefer: Selection::Candidate,
    };
    backend.until(decide);
    assert_eq!(
        backend.poll(),
        Err(ReconcileError::Backend(Error::ReplyLost))
    );
    assert_eq!(backend.route, None);
    assert!(backend.reserved && backend.source.unwrap().frozen);
    assert_eq!(backend.progress.next_action(), Some(decide));
    assert_eq!(backend.decision, Some(Selection::Candidate));
    assert_eq!(backend.poll().unwrap().next_action(), Some(A::FenceSource));
    assert_eq!(backend.finish(), RecoveryResult::Restored(generation(5)));
    assert_eq!(
        backend.effects,
        [
            A::VerifyAndReserve,
            A::CloseRoutes,
            A::DrainAndFreezeSource,
            A::PrepareCandidate,
            decide,
            decide,
            A::FenceSource,
            A::ActivateCandidate,
            A::PublishCandidate,
            A::RetireSource,
            A::SettleReservations,
        ]
    );
    assert_eq!(backend.finish(), RecoveryResult::Restored(generation(5)));
    assert_eq!((backend.builds, backend.decisions), (1, 1));
    assert_eq!(backend.route, Some(Selection::Candidate));
    assert!(backend.source.is_none() && !backend.old_authorization && !backend.reserved);
    let candidate = backend.candidate.as_mut().unwrap();
    candidate.advance();
    assert_eq!(
        *candidate,
        Workload {
            counter: 13,
            offset: 13,
            frozen: false,
            ..B
        }
    );
    assert_eq!(backend.sibling, C);
}

#[test]
fn stale_workers_and_wrong_operation_receipts_cannot_progress() {
    use RecoveryAction as A;
    let mut backend = Fixture::new(None);
    backend.until(A::PrepareCandidate);
    let old = backend.progress.clone();
    backend.poll().unwrap();
    assert_eq!(
        backend.reconcile(&old, A::PrepareCandidate),
        Err(Error::StaleWorker)
    );
    assert_eq!(backend.builds, 1);
    let late = RecoveryReceipt {
        expected: old,
        action: A::PrepareCandidate,
        outcome: ActionOutcome::PreparationFailed,
    };
    assert_eq!(
        backend.progress.with_receipt(&late),
        Err(RecoveryError::StaleReceipt)
    );

    let mut foreign = backend.progress.clone();
    foreign.plan.key.sequence = 8.try_into().unwrap();
    let receipt = RecoveryReceipt {
        expected: foreign,
        action: A::ResolveSelection {
            prefer: Selection::Candidate,
        },
        outcome: ActionOutcome::Decided(Selection::Candidate),
    };
    assert_eq!(
        backend.progress.with_receipt(&receipt),
        Err(RecoveryError::StaleReceipt)
    );
    assert_eq!(
        reconcile_once(&mut backend, &receipt.expected.plan.key),
        Err(ReconcileError::WrongOperation)
    );
    assert!(backend.route.is_none());
}

#[test]
fn unsafe_receipt_order_cannot_grant_publish_or_retire() {
    use ActionOutcome as O;
    use RecoveryAction as A;
    for fault in [None, Some(Fault::Prepare)] {
        let mut backend = Fixture::new(fault);
        backend.until(A::PrepareCandidate);
        for outcome in [
            O::Decided(Selection::Candidate),
            O::Decided(Selection::Source),
        ] {
            let receipt = RecoveryReceipt {
                expected: backend.progress.clone(),
                action: A::PrepareCandidate,
                outcome,
            };
            assert_eq!(
                backend.progress.with_receipt(&receipt),
                Err(RecoveryError::UnexpectedOutcome)
            );
        }
        backend.poll().unwrap();
        let receipt = RecoveryReceipt {
            expected: backend.progress.clone(),
            action: A::PublishCandidate,
            outcome: O::Confirmed,
        };
        assert_eq!(
            backend.progress.with_receipt(&receipt),
            Err(RecoveryError::UnexpectedOutcome)
        );
        if fault.is_some() {
            let receipt = RecoveryReceipt {
                expected: backend.progress.clone(),
                action: A::ResolveSelection {
                    prefer: Selection::Source,
                },
                outcome: O::Decided(Selection::Candidate),
            };
            assert_eq!(
                backend.progress.with_receipt(&receipt),
                Err(RecoveryError::UnexpectedOutcome)
            );
        }
        assert!(backend.route.is_none() && backend.reserved);
    }
}

#[test]
fn original_and_candidate_generations_must_be_distinct_and_in_order() {
    let mut invalid = plan();
    for candidate in [generation(3), invalid.source.execution.generation] {
        invalid.candidate_generation = candidate;
        assert_eq!(
            RecoveryProgress::new(invalid.clone()),
            Err(RecoveryError::InvalidCandidateGeneration)
        );
    }
}

#[test]
fn confirmed_target_end_never_reopens_either_route() {
    for fault in [None, Some(Fault::Prepare)] {
        let mut backend = Fixture::new(fault);
        let decision = RecoveryAction::ResolveSelection {
            prefer: if fault.is_some() {
                Selection::Source
            } else {
                Selection::Candidate
            },
        };
        backend.until(decision);

        let original = backend.progress.clone();
        let ended = original
            .with_receipt(&RecoveryReceipt {
                expected: original.clone(),
                action: decision,
                outcome: ActionOutcome::TargetEnded,
            })
            .unwrap();
        backend.progress = ended;
        let previous = backend.effects.len();
        assert_eq!(backend.finish(), RecoveryResult::TargetEnded);
        assert_eq!(backend.effects.len(), previous);
        assert_eq!(backend.route, None);
    }
}
