//! Center side of checkpoint reference and physical retirement accounting.

use super::{Allocation, CheckpointLedger, CheckpointPlan, Record, nonzero, source};
use crate::business::RegistryMetadata;
use sandproof_center_core::{CenterState, DecisionError};
pub use sandproof_controller_service::{
    CheckpointMaterialCutoff as MaterialCutoff,
    CheckpointMaterialRetired as MaterialRetirementReceipt,
    CheckpointMaterialRetirement as MaterialRetirement,
};
use sandproof_internal::cache::CacheAvailability;
pub use sandproof_protocol::checkpoint::host::{MaterialKind, MaterialParent};
use sandproof_protocol::{
    ResourceId, TenantId,
    checkpoint::CheckpointId,
    internal::NodeIdentity,
    lifecycle::{ContentDigest, OperationKey},
};
use serde::{Deserialize, Serialize};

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

fn digest_matches_hex(digest: ContentDigest, hex: &str) -> bool {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    hex.len() == 64
        && hex
            .as_bytes()
            .chunks_exact(2)
            .zip(digest.into_bytes())
            .all(|(text, byte)| {
                text.eq_ignore_ascii_case(&[
                    DIGITS[usize::from(byte >> 4)],
                    DIGITS[usize::from(byte & 15)],
                ])
            })
}

impl CheckpointLedger {
    /// Check only the original node's remaining material and work. Its original
    /// parent edges and held readers retain the source Save rows in this ledger.
    pub(crate) fn cache_retirement_blocked(
        &self,
        center: &CenterState,
        metadata: &RegistryMetadata,
        cache: &CacheAvailability,
        retiring_rootfs: &str,
    ) -> bool {
        self.records.iter().any(|row| {
            let plan = &row.plan;
            if plan.host != cache.node
                || (row.settled()
                    && !row.reader_held()
                    && !row.source_retirement_pending()
                    && (row.saved().is_none() || row.physically_retired()))
            {
                return false;
            }
            let material = match &plan.allocation {
                Allocation::Save { .. } => row.adopted_whole_root.or(row.expected_whole_root),
                _ if row.reader_held() => self
                    .original_reader_save(plan)
                    .and_then(|saved| saved.adopted_whole_root.or(saved.expected_whole_root)),
                _ => self.whole_root_material(&plan.template_revision),
            };
            Self::cache_used_by_version(center, metadata, cache, retiring_rootfs, plan, material)
        })
    }

    /// A new plan may only use dependencies still available on its selected host.
    pub(crate) fn uses_cutoff_cache(
        &self,
        center: &CenterState,
        metadata: &RegistryMetadata,
        cache: &CacheAvailability,
        plan: &CheckpointPlan,
    ) -> bool {
        plan.host == cache.node
            && metadata
                .artifact_binding(&cache.revision, &cache.digest)
                .map_or(true, |binding| {
                    let material = if plan.input_adoption.is_some() {
                        self.original_reader_save(plan).and_then(|saved| {
                            saved.adopted_whole_root.or(saved.expected_whole_root)
                        })
                    } else {
                        self.whole_root_material(&plan.template_revision)
                    };
                    Self::cache_used_by_version(
                        center,
                        metadata,
                        cache,
                        &binding.rootfs.sha256,
                        plan,
                        material,
                    )
                })
    }

    fn original_reader_save(&self, plan: &CheckpointPlan) -> Option<&Record> {
        let checkpoint = source(&plan.request.action)?;
        self.records.iter().find(|saved| {
            saved.plan.host == plan.host
                && saved.plan.operation.owner == plan.operation.owner
                && saved.saved().is_some_and(|(original, manifest, adoption)| {
                    original.checkpoint == *checkpoint
                        && plan.input_manifest == Some(manifest)
                        && plan.input_adoption == Some(adoption)
                })
        })
    }

    fn cache_used_by_version(
        center: &CenterState,
        metadata: &RegistryMetadata,
        cache: &CacheAvailability,
        retiring_rootfs: &str,
        plan: &CheckpointPlan,
        material: Option<sandproof_protocol::checkpoint::host::WholeRootSaveMaterial>,
    ) -> bool {
        if plan.template_revision == cache.revision {
            return true;
        }
        let Some(material) = material else {
            // An old same-node row without bound version provenance cannot
            // attest that its file layer has an independent base.
            return true;
        };
        if material.template.as_bytes() == &cache.digest {
            return true;
        }
        metadata
            .artifact_binding(&plan.template_revision, material.template.as_bytes())
            .map_or(true, |own| {
                if !digest_matches_hex(material.base, &own.rootfs.sha256) {
                    return true;
                }
                // A byte-identical base is independent only if this exact
                // revision has its own authorized replica on the same node.
                digest_matches_hex(material.base, retiring_rootfs)
                    && !center.nodes().iter().any(|node| {
                        node.identity == plan.host
                            && node.templates.iter().any(|available| {
                                available.revision == plan.template_revision
                                    && &available.digest == material.template.as_bytes()
                            })
                    })
            })
    }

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
