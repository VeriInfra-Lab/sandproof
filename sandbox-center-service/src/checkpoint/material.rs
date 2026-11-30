//! Center side of checkpoint reference and physical retirement accounting.

use super::{CheckpointLedger, Record, nonzero};
use sandproof_center_core::DecisionError;
pub use sandproof_controller_service::{
    CheckpointMaterialCutoff as MaterialCutoff,
    CheckpointMaterialRetired as MaterialRetirementReceipt,
    CheckpointMaterialRetirement as MaterialRetirement,
};
use sandproof_protocol::{
    ResourceId, TenantId,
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
#[serde(deny_unknown_fields)]
pub struct MaterialRetirementStatus {
    pub permit: MaterialRetirement,
    pub evidence: Option<ContentDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released_bytes: Option<u64>,
}

/// The protected adapter dispatches only to the registered host in the
/// permit. A receipt carries the independently authenticated responder.
pub trait CheckpointRetirementHost {
    /// # Errors
    /// Transport, filesystem, and `SQLite` uncertainty leave the center permit open.
    fn retire_material(
        &self,
        permit: &MaterialRetirement,
    ) -> Result<Option<(NodeIdentity, MaterialRetirementReceipt)>, sandproof_api::PortError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaterialRetirementProgress {
    Held,
    Settled,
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
            checkpoint: ResourceId::try_from(checkpoint.checkpoint.as_str()).ok()?,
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
                && match (retirement.evidence, retirement.released_bytes) {
                    (None, None) => true,
                    (Some(evidence), Some(released_bytes)) => {
                        self.adopted_bytes() == Some(released_bytes)
                            && MaterialRetirementReceipt {
                                retirement: retirement.permit.clone(),
                                released_bytes,
                            }
                            .digest()
                            .ok()
                                == Some(evidence)
                    }
                    _ => false,
                }
        })
    }
}

impl CheckpointLedger {
    fn has_material_references(
        &self,
        owner: &TenantId,
        checkpoint: &CheckpointId,
        adoption: ContentDigest,
    ) -> bool {
        self.find_checkpoint_reader(owner, checkpoint)
            || self.records.iter().any(|child| {
                child.plan.operation.owner == *owner
                    && child.holds_parents()
                    && child.plan.physical_parents.iter().any(|parent| {
                        parent.checkpoint == *checkpoint && parent.adoption == adoption
                    })
            })
    }

    pub(crate) fn pending_retirements(&self, now_ms: u64) -> Vec<OperationKey> {
        self.records
            .iter()
            .filter(|row| {
                if let Some(status) = &row.retirement {
                    return status.evidence.is_none();
                }
                row.saved().is_some_and(|(saved, _, adoption)| {
                    (row.deletion.is_some() || now_ms >= saved.checkpoint_expires_at_ms)
                        && !self.has_material_references(
                            &row.plan.operation.owner,
                            &saved.checkpoint,
                            adoption,
                        )
                })
            })
            .map(|row| row.plan.operation.clone())
            .collect()
    }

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
        self.begin_retirement_at(index, now_ms)
    }

    pub(crate) fn begin_retirement_for_save(
        &mut self,
        saving_operation: &OperationKey,
        now_ms: u64,
    ) -> Result<MaterialRetirement, DecisionError> {
        let index = self
            .records
            .iter()
            .position(|row| row.plan.operation == *saving_operation && row.saved().is_some())
            .ok_or(DecisionError::NotFound)?;
        self.begin_retirement_at(index, now_ms)
    }

    fn begin_retirement_at(
        &mut self,
        index: usize,
        now_ms: u64,
    ) -> Result<MaterialRetirement, DecisionError> {
        let row = &self.records[index];
        if let Some(retirement) = &row.retirement {
            return Ok(retirement.permit.clone());
        }
        let (saved, _, adoption) = row.saved().ok_or(DecisionError::NotFound)?;
        let permit = row
            .retirement_permit(now_ms)
            .ok_or(DecisionError::Conflict)?;
        if self.has_material_references(&row.plan.operation.owner, &saved.checkpoint, adoption) {
            return Err(DecisionError::Conflict);
        }
        self.records[index].retirement = Some(MaterialRetirementStatus {
            permit: permit.clone(),
            evidence: None,
            released_bytes: None,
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
        // The host releases the adopted byte count; Redis removes the
        // original safety upper bound only after that exact fact commits.
        if row.adopted_bytes() != Some(receipt.released_bytes) {
            return Err(DecisionError::Conflict);
        }
        let state = row.retirement.as_mut().ok_or(DecisionError::Conflict)?;
        let evidence = receipt.digest().map_err(|_| DecisionError::Invalid)?;
        if &state.permit.host != authenticated
            || state.permit != receipt.retirement
            || state.evidence.is_some_and(|original| original != evidence)
        {
            return Err(DecisionError::Conflict);
        }
        state.evidence = Some(evidence);
        state.released_bytes = Some(receipt.released_bytes);
        Ok(())
    }
}
