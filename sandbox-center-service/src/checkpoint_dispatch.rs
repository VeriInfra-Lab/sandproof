//! Single-step save dispatch through the existing durable center authority.

use crate::{
    CenterApplication, HostPort, TemplateProvider,
    business::SharedBusinessAuthority,
    checkpoint::{Allocation, CheckpointPlan, CheckpointReceipt, HostDisposition},
};
use sandproof_api::PortError;
use sandproof_protocol::{
    checkpoint::host::{SaveAdoption, SaveIntent},
    lifecycle::OperationKey,
};

/// The protected host adapter selects the endpoint registered to intent.node.
/// Successful outcomes come from that authenticated endpoint.
pub trait CheckpointSaveHost {
    /// # Errors
    /// A transport error leaves the operation unresolved at the center.
    fn send_save(&self, intent: &SaveIntent) -> Result<Option<SaveAdoption>, PortError>;

    /// # Errors
    /// Observes only the original operation. Absence and error are both
    /// insufficient to clear responsibility or authorize another send.
    fn observe_save(&self, intent: &SaveIntent) -> Result<Option<SaveAdoption>, PortError>;
}

impl<H: HostPort, T: TemplateProvider> CenterApplication<SharedBusinessAuthority, H, T> {
    /// Advance one known save key using the original persisted plan.
    ///
    /// # Errors
    /// Fenced or absent authority, mismatched host evidence and unknown
    /// transport errors do not publish a checkpoint.
    pub fn drive_checkpoint_save(
        &self,
        key: &OperationKey,
        host: &impl CheckpointSaveHost,
    ) -> Result<(), PortError> {
        let authority = self
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .clone();
        let (plan, initial) = match authority.claim_checkpoint_save_dispatch(key) {
            Ok(plan) => (plan, true),
            Err(PortError::Conflict) => (authority.checkpoint_reconciliation(key)?, false),
            Err(error) => return Err(error),
        };
        let intent = save_intent(&plan)?;
        let receipt = if initial {
            host.send_save(&intent)?
        } else {
            host.observe_save(&intent)?
        };
        let Some(receipt) = receipt else {
            return Ok(());
        };
        if receipt.intent != intent || receipt.reserved_bytes > intent.storage_bytes {
            return Err(PortError::Conflict);
        }
        authority.observe_checkpoint_operation(
            &intent.node,
            &CheckpointReceipt {
                plan,
                disposition: HostDisposition::Adopted {
                    manifest: receipt.manifest,
                    adoption: receipt.adoption,
                    reserved_bytes: receipt.reserved_bytes.get(),
                },
            },
            self.now()?,
        )
    }
}

fn save_intent(plan: &CheckpointPlan) -> Result<SaveIntent, PortError> {
    let Allocation::Save {
        checkpoint,
        scope,
        storage_bytes,
    } = &plan.allocation
    else {
        return Err(PortError::Invalid);
    };
    let result = SaveIntent {
        operation: plan.operation.clone(),
        request: plan.request.clone(),
        node: plan.host.clone(),
        checkpoint: checkpoint.clone(),
        template_revision: plan.template_revision.clone(),
        scope: scope.clone(),
        storage_bytes: (*storage_bytes)
            .try_into()
            .map_err(|_| PortError::Invalid)?,
        lifecycle_version: plan.lifecycle_version.ok_or(PortError::Invalid)?,
        checkpoint_expires_at_ms: plan.checkpoint_expires_at_ms.ok_or(PortError::Invalid)?,
    };
    if result.valid() {
        Ok(result)
    } else {
        Err(PortError::Invalid)
    }
}
