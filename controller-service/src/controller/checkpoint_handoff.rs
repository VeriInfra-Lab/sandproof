//! Checkpoint dispatcher adapter for the original durable journal.

use crate::{
    CheckpointMaterialKind, CheckpointMaterialTarget, ControllerJournal, HostCheckpointAdoption,
    HostCheckpointMaterialPlan, HostCheckpointMaterialReservation, HostCheckpointMaterialStatus,
    JournalError,
};
use sandproof_protocol::checkpoint::{
    Action, TargetId,
    host::{MaterialKind, MaterialParent, SaveAdoption, SaveIntent, WHOLE_ROOT_SCOPE},
};
use std::{io::Read, path::Path};

impl ControllerJournal {
    /// Consume the original initial-send permission with a locally verified
    /// capture plan and its bounded streams. The caller must authenticate the
    /// intent and validate the live execution, template and material source.
    ///
    /// # Errors
    /// Rejects changed or over-budget inputs. A previous unsealed registration
    /// stays unresolved, since a writer may have produced private bytes.
    pub fn receive_verified_checkpoint_save(
        &mut self,
        root: &Path,
        intent: &SaveIntent,
        plan: &HostCheckpointMaterialPlan,
        inputs: &mut [&mut dyn Read],
    ) -> Result<Option<SaveAdoption>, JournalError> {
        verify_save_plan(intent, plan)?;
        match self.reserve_checkpoint_materials(root, plan)? {
            HostCheckpointMaterialReservation::Accepted => {
                self.stage_checkpoint_materials(root, plan, inputs)?;
            }
            HostCheckpointMaterialReservation::Existing(HostCheckpointMaterialStatus::Reserved) => {
                return Ok(None);
            }
            HostCheckpointMaterialReservation::Existing(_) => {}
        }
        self.adopt_checkpoint_materials(root, plan)?
            .for_save(intent, plan)
            .map(Some)
    }

    /// Observe the exact original plan. A durable seal may finish the original
    /// adoption. Missing or unsealed work carries no new write permission.
    ///
    /// # Errors
    /// Returns original journal failures or rejects mismatched evidence.
    pub fn observe_verified_checkpoint_save(
        &mut self,
        root: &Path,
        intent: &SaveIntent,
        plan: &HostCheckpointMaterialPlan,
    ) -> Result<Option<SaveAdoption>, JournalError> {
        verify_save_plan(intent, plan)?;
        match self.checkpoint_material_status(root, plan)? {
            Some(
                HostCheckpointMaterialStatus::Sealed | HostCheckpointMaterialStatus::Adopted(_),
            ) => self
                .adopt_checkpoint_materials(root, plan)?
                .for_save(intent, plan)
                .map(Some),
            None | Some(HostCheckpointMaterialStatus::Reserved) => Ok(None),
        }
    }
}

pub(super) fn verify_save_plan(
    intent: &SaveIntent,
    plan: &HostCheckpointMaterialPlan,
) -> Result<(), JournalError> {
    let Action::Checkpoint { expected, .. } = &intent.request.action else {
        return Err(JournalError::InvalidHostEvidence);
    };
    let execution = &expected.execution;
    let target_matches = match (&execution.target, &plan.source.target) {
        (TargetId::Original { .. }, CheckpointMaterialTarget::Root) => true,
        (TargetId::Branch { branch }, CheckpointMaterialTarget::Branch { sandbox }) => {
            branch == sandbox
        }
        _ => false,
    };
    if !intent.valid()
        || plan.operation != intent.operation
        || plan.checkpoint.as_str() != intent.checkpoint.as_str()
        || plan.source.node != intent.node
        || plan.source.session != execution.session
        || !target_matches
        || plan.source.incarnation != execution.incarnation
        || plan.source.generation != execution.generation
        || plan.template_revision != intent.template_revision
        || plan.scope != intent.scope
        || physical_parents(plan)? != intent.physical_parents
        || plan.accepted_request != serde_json::to_vec(intent)?
    {
        return Err(JournalError::InvalidHostEvidence);
    }
    let bytes = plan
        .files
        .iter()
        .try_fold(0_u64, |sum, file| sum.checked_add(file.bytes.get()));
    if !bytes.is_some_and(|total| (1..=intent.storage_bytes.get()).contains(&total)) {
        return Err(JournalError::MaintenanceCapacity);
    }
    Ok(())
}

pub(super) fn physical_parents(
    plan: &HostCheckpointMaterialPlan,
) -> Result<Vec<MaterialParent>, JournalError> {
    plan.physical_parents
        .iter()
        .map(|parent| {
            Ok(MaterialParent {
                checkpoint: parent
                    .checkpoint
                    .as_str()
                    .try_into()
                    .map_err(|_| JournalError::InvalidHostEvidence)?,
                adoption: parent.receipt_sha256,
                kind: match parent.kind {
                    CheckpointMaterialKind::ProcessImage => MaterialKind::ProcessImage,
                    CheckpointMaterialKind::FileLayer => MaterialKind::FileLayer,
                },
            })
        })
        .collect()
}

impl HostCheckpointAdoption {
    /// Project the parent graph from the manifest bound by the original adoption.
    /// # Errors
    /// Refuses a different intent, receipt identity, manifest or byte budget.
    pub fn for_save(
        &self,
        intent: &SaveIntent,
        plan: &HostCheckpointMaterialPlan,
    ) -> Result<SaveAdoption, JournalError> {
        verify_save_plan(intent, plan)?;
        if self.operation != plan.operation
            || self.checkpoint != plan.checkpoint
            || self.source != plan.source
            || self.manifest_sha256 != plan.manifest_sha256()?
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        let reserved_bytes = self
            .reserved_bytes
            .try_into()
            .map_err(|_| JournalError::InvalidHostEvidence)?;
        if reserved_bytes > intent.storage_bytes {
            return Err(JournalError::InvalidHostEvidence);
        }
        if intent.scope.as_str() == WHOLE_ROOT_SCOPE && plan.whole_root_material.is_none() {
            return Err(JournalError::InvalidHostEvidence);
        }
        Ok(SaveAdoption {
            intent: intent.clone(),
            manifest: self.manifest_sha256,
            adoption: self.digest()?,
            reserved_bytes,
            physical_parents: physical_parents(plan)?,
            whole_root_material: plan.whole_root_material,
        })
    }
}
