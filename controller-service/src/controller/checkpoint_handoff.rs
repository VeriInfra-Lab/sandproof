//! Checkpoint dispatcher adapter for the original durable journal.

use crate::{
    CheckpointMaterialTarget, ControllerJournal, HostCheckpointAdoption,
    HostCheckpointMaterialPlan, HostCheckpointMaterialReservation, HostCheckpointMaterialStatus,
    JournalError,
};
use sandproof_protocol::checkpoint::{
    Action, TargetId,
    host::{SaveAdoption, SaveIntent},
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
        save_adoption(intent, &self.adopt_checkpoint_materials(root, plan)?).map(Some)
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
            ) => save_adoption(intent, &self.adopt_checkpoint_materials(root, plan)?).map(Some),
            None | Some(HostCheckpointMaterialStatus::Reserved) => Ok(None),
        }
    }
}

fn verify_save_plan(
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
        || !plan.physical_parents.is_empty()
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

fn save_adoption(
    intent: &SaveIntent,
    receipt: &HostCheckpointAdoption,
) -> Result<SaveAdoption, JournalError> {
    let reserved_bytes = receipt
        .reserved_bytes
        .try_into()
        .map_err(|_| JournalError::InvalidHostEvidence)?;
    Ok(SaveAdoption {
        intent: intent.clone(),
        manifest: receipt.manifest_sha256,
        adoption: receipt.digest()?,
        reserved_bytes,
    })
}
