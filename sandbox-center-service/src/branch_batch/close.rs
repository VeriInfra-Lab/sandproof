//! Public checkpoint Close receipts belong to their original branch batch.
use super::{BatchError, BranchBatchLedger, BranchBatchRecord, BranchPhase, State};
use sandproof_center_core::DecisionError;
use sandproof_protocol::{
    SandboxId, TenantId,
    checkpoint::{
        Action, Completion, OperationView, Outcome, PROTOCOL_VERSION, Request, TargetExecution,
        TargetId, TargetPrecondition,
    },
    lifecycle::{IncarnationId, OperationKey, RequestSequence, RequestWindowId},
};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

// The batch supplies the deployment, owner, session, incarnation and branch
// identity. The ordinal attaches one Close result to an already reserved slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckpointClose {
    ordinal: u16,
    window: RequestWindowId,
    sequence: RequestSequence,
    version: u64,
    generation: NonZeroU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    incarnation: Option<IncarnationId>,
    expires_at_ms: u64,
}

impl CheckpointClose {
    fn key(&self, batch: &BranchBatchRecord) -> OperationKey {
        OperationKey {
            deployment: batch.operation.deployment.clone(),
            owner: batch.operation.owner.clone(),
            window: self.window,
            sequence: self.sequence,
        }
    }

    fn branch<'a>(&self, batch: &'a BranchBatchRecord) -> Option<&'a SandboxId> {
        Some(&batch.plan.get(usize::from(self.ordinal))?.sandbox)
    }

    fn request(&self, batch: &BranchBatchRecord) -> Option<Request> {
        Some(Request {
            protocol_version: PROTOCOL_VERSION,
            window: self.window,
            sequence: self.sequence,
            action: Action::Close {
                expected: TargetPrecondition {
                    execution: TargetExecution {
                        target: TargetId::Branch {
                            branch: self.branch(batch)?.clone(),
                        },
                        session: batch.identity.parent.clone(),
                        incarnation: self.incarnation.or_else(|| {
                            batch
                                .original_incarnation
                                .is_none()
                                .then_some(batch.identity.incarnation)
                        })?,
                        generation: self.generation,
                    },
                    version: self.version,
                },
            },
        })
    }
}

impl BranchBatchRecord {
    pub(crate) fn close_checkpoint_branch(
        &mut self,
        key: &OperationKey,
        branch: &SandboxId,
        expected: &TargetPrecondition,
        expires_at_ms: u64,
    ) -> Result<(), BatchError> {
        let ordinal = self
            .plan
            .iter()
            .position(|target| &target.sandbox == branch)
            .and_then(|index| u16::try_from(index).ok())
            .ok_or(BatchError::Identity)?;
        let close = CheckpointClose {
            ordinal,
            window: key.window,
            sequence: key.sequence,
            version: expected.version,
            generation: expected.execution.generation,
            incarnation: Some(expected.execution.incarnation),
            expires_at_ms,
        };
        let Some(Request {
            action: Action::Close { expected: original },
            ..
        }) = close.request(self)
        else {
            return Err(BatchError::Identity);
        };
        if close.key(self) != *key
            || &original != expected
            || expected.version == 0
            || expires_at_ms == 0
        {
            return Err(BatchError::Identity);
        }
        if key == &self.operation || self.has_close_key(key) {
            return Err(BatchError::Conflict);
        }
        if self.target(branch).is_none() {
            return Err(BatchError::WrongPhase);
        }
        self.begin_release(branch)?;
        self.checkpoint_closes.push(close);
        Ok(())
    }

    // Before the first known migration, the batch still proves the source
    // incarnation of legacy Close records. Already migrated legacy records
    // lack that evidence and cannot be made to replay under a different parent.
    pub(super) fn preserve_legacy_close_incarnations(&mut self) {
        if self.original_incarnation.is_none() {
            for close in &mut self.checkpoint_closes {
                close.incarnation.get_or_insert(self.identity.incarnation);
            }
        }
    }

    pub(super) fn close_keys(&self) -> impl Iterator<Item = OperationKey> + '_ {
        self.checkpoint_closes.iter().map(|close| close.key(self))
    }

    pub(super) fn has_close_key(&self, key: &OperationKey) -> bool {
        self.close_keys().any(|original| &original == key)
    }

    pub(super) fn retains_close(
        &self,
        now_ms: u64,
        is_closed: impl Fn(&OperationKey) -> bool,
    ) -> bool {
        self.checkpoint_closes
            .iter()
            .any(|close| now_ms < close.expires_at_ms || !is_closed(&close.key(self)))
    }

    pub(super) fn closes_valid(&self) -> bool {
        self.checkpoint_closes
            .iter()
            .enumerate()
            .all(|(index, close)| {
                self.plan.get(usize::from(close.ordinal)).is_some()
                    && close.version != 0
                    && close.expires_at_ms != 0
                    && close.incarnation.is_none_or(|incarnation| {
                        incarnation.get() <= self.identity.incarnation.get()
                            && self
                                .original_incarnation
                                .is_none_or(|origin| origin.get() <= incarnation.get())
                    })
                    && close.key(self) != self.operation
                    && !self.checkpoint_closes[..index]
                        .iter()
                        .any(|old| old.ordinal == close.ordinal || old.key(self) == close.key(self))
                    && match &self.state {
                        State::Pending {} => false,
                        State::Ready { branches } => matches!(
                            branches.get(usize::from(close.ordinal)),
                            Some(BranchPhase::Revoking | BranchPhase::Released)
                        ),
                        State::CleaningUp { .. } | State::Failed { .. } => true,
                    }
            })
    }
}

impl BranchBatchLedger {
    fn checkpoint_close(
        &self,
        key: &OperationKey,
    ) -> Option<(&BranchBatchRecord, &CheckpointClose)> {
        self.batches.iter().find_map(|batch| {
            let close = batch
                .checkpoint_closes
                .iter()
                .find(|close| close.key(batch) == *key)?;
            Some((batch, close))
        })
    }

    pub(crate) fn has_close_key(&self, key: &OperationKey) -> bool {
        self.checkpoint_close(key).is_some()
    }

    pub(crate) fn close_keys(&self) -> impl Iterator<Item = OperationKey> + '_ {
        self.batches.iter().flat_map(BranchBatchRecord::close_keys)
    }

    pub(crate) fn replay_checkpoint_close(
        &self,
        key: &OperationKey,
        input: &Request,
        now_ms: u64,
    ) -> Result<bool, DecisionError> {
        let Some((batch, close)) = self.checkpoint_close(key) else {
            return Ok(false);
        };
        if close.request(batch).as_ref() != Some(input) {
            return Err(DecisionError::Conflict);
        }
        if now_ms >= close.expires_at_ms {
            return Err(DecisionError::NotFound);
        }
        Ok(true)
    }

    pub(crate) fn checkpoint_close_view(
        &self,
        key: &OperationKey,
        now_ms: u64,
    ) -> Option<OperationView> {
        let (batch, close) = self.checkpoint_close(key)?;
        if now_ms >= close.expires_at_ms {
            return None;
        }
        Some(OperationView {
            operation: key.clone(),
            outcome: Outcome::Ready {
                completion: Completion::Closed {
                    branch: close.branch(batch)?.clone(),
                },
            },
            result_expires_at_ms: Some(close.expires_at_ms),
        })
    }

    pub(crate) fn find_branch(
        &self,
        owner: &TenantId,
        branch: &SandboxId,
    ) -> Option<&BranchBatchRecord> {
        self.batches
            .iter()
            .find(|batch| &batch.operation.owner == owner && batch.names_branch(branch))
    }
}
