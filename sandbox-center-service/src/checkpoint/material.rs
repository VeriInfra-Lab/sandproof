//! Center side of checkpoint reference and physical retirement accounting.

use super::{CheckpointLedger, Record, nonzero};
use sandproof_center_core::DecisionError;
use sandproof_protocol::{
    TenantId,
    checkpoint::CheckpointId,
    internal::NodeIdentity,
    lifecycle::{ContentDigest, OperationKey},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialKind {
    ProcessImage,
    FileLayer,
}

/// The same three fields as the host's physical edge. A provenance parent
/// without physical backing is not an edge in this list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialParent {
    pub checkpoint: CheckpointId,
    pub adoption: ContentDigest,
    pub kind: MaterialKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MaterialCutoff {
    Deleted { operation: OperationKey },
    Expired { at_ms: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialRetirement {
    pub saving_operation: OperationKey,
    pub host: NodeIdentity,
    pub checkpoint: CheckpointId,
    pub manifest: ContentDigest,
    pub adoption: ContentDigest,
    pub cutoff: MaterialCutoff,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialRetirementReceipt {
    pub retirement: MaterialRetirement,
    pub evidence: ContentDigest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialRetirementStatus {
    pub permit: MaterialRetirement,
    pub evidence: Option<ContentDigest>,
}

pub(super) fn valid_parents(parents: &[MaterialParent]) -> bool {
    parents.len() <= 8
        && parents.iter().enumerate().all(|(index, parent)| {
            nonzero(parent.adoption)
                && !parents[..index].iter().any(|previous| {
                    previous.checkpoint == parent.checkpoint && previous.kind == parent.kind
                })
        })
}

impl Record {
    pub(super) fn physically_retired(&self) -> bool {
        self.retirement
            .as_ref()
            .is_some_and(|state| state.evidence.is_some())
    }

    pub(super) fn holds_parents(&self) -> bool {
        !self.cleaned() && !self.physically_retired()
    }

    fn retirement_permit(&self, now_ms: u64) -> Option<MaterialRetirement> {
        let (checkpoint, manifest, adoption) = self.saved()?;
        let cutoff = match &self.deletion {
            Some(deletion) => MaterialCutoff::Deleted {
                operation: deletion.operation.clone(),
            },
            None if now_ms >= checkpoint.checkpoint_expires_at_ms => MaterialCutoff::Expired {
                at_ms: checkpoint.checkpoint_expires_at_ms,
            },
            None => return None,
        };
        Some(MaterialRetirement {
            saving_operation: self.plan.operation.clone(),
            host: self.plan.host.clone(),
            checkpoint: checkpoint.checkpoint,
            manifest,
            adoption,
            cutoff,
        })
    }

    pub(super) fn valid_retirement(&self) -> bool {
        self.retirement.as_ref().is_none_or(|retirement| {
            let time = match retirement.permit.cutoff {
                MaterialCutoff::Expired { at_ms } => at_ms,
                MaterialCutoff::Deleted { .. } => 0,
            };
            // A later logical deletion is refused while a retirement is open.
            self.retirement_permit(time).as_ref() == Some(&retirement.permit)
                && retirement.evidence.is_none_or(nonzero)
        })
    }
}

impl CheckpointLedger {
    pub(crate) fn begin_retirement(
        &mut self,
        owner: &TenantId,
        checkpoint: &CheckpointId,
        now_ms: u64,
    ) -> Result<MaterialRetirement, DecisionError> {
        let index = self
            .records
            .iter()
            .position(|row| {
                row.plan.operation.owner == *owner
                    && row
                        .saved()
                        .is_some_and(|(saved, _, _)| saved.checkpoint == *checkpoint)
            })
            .ok_or(DecisionError::NotFound)?;
        let row = &self.records[index];
        if let Some(retirement) = &row.retirement {
            return Ok(retirement.permit.clone());
        }
        let permit = row
            .retirement_permit(now_ms)
            .ok_or(DecisionError::Conflict)?;
        if self.find_checkpoint_reader(owner, checkpoint)
            || self.records.iter().any(|child| {
                child.plan.operation.owner == *owner
                    && child.holds_parents()
                    && child.plan.physical_parents.iter().any(|parent| {
                        parent.checkpoint == *checkpoint && parent.adoption == permit.adoption
                    })
            })
        {
            return Err(DecisionError::Conflict);
        }
        self.records[index].retirement = Some(MaterialRetirementStatus {
            permit: permit.clone(),
            evidence: None,
        });
        Ok(permit)
    }

    pub(crate) fn confirm_retirement(
        &mut self,
        authenticated: &NodeIdentity,
        receipt: &MaterialRetirementReceipt,
    ) -> Result<(), DecisionError> {
        let row = self
            .find_mut(&receipt.retirement.saving_operation)
            .ok_or(DecisionError::NotFound)?;
        let state = row.retirement.as_mut().ok_or(DecisionError::Conflict)?;
        if &state.permit.host != authenticated
            || state.permit != receipt.retirement
            || !nonzero(receipt.evidence)
            || state
                .evidence
                .is_some_and(|original| original != receipt.evidence)
        {
            return Err(DecisionError::Conflict);
        }
        state.evidence = Some(receipt.evidence);
        Ok(())
    }
}
