//! Public save, logical delete and reads backed by the original Redis authority.

use crate::{
    CenterApplication, HostPort, TemplateProvider, application::tenant_id,
    business::SharedBusinessAuthority, checkpoint::Allocation,
};
use sandproof_api::{PortError, checkpoint::CheckpointPort};
use sandproof_protocol::{
    ResourceId,
    checkpoint::{Acceptance, Action, Checkpoint, CheckpointId, OperationView, Request},
    lifecycle::{RequestSequence, RequestWindowId},
};
use std::{num::NonZeroU64, sync::Arc};

/// Protected save plan defaults for the deployment's validated workspace
/// scope. The byte reservation must cover the whole worst-case capture.
pub struct CheckpointSavePolicy {
    pub scope: ResourceId,
    pub storage_bytes: NonZeroU64,
}

/// Mounted with the original checkpoint ledger and the matching capture driver.
pub struct CenterCheckpointPort<H: HostPort, T: TemplateProvider> {
    application: Arc<CenterApplication<SharedBusinessAuthority, H, T>>,
    policy: CheckpointSavePolicy,
}

impl<H: HostPort, T: TemplateProvider> CenterCheckpointPort<H, T> {
    #[must_use]
    pub const fn new(
        application: Arc<CenterApplication<SharedBusinessAuthority, H, T>>,
        policy: CheckpointSavePolicy,
    ) -> Self {
        Self {
            application,
            policy,
        }
    }
}

impl<H: HostPort, T: TemplateProvider> CheckpointPort for CenterCheckpointPort<H, T> {
    fn submit_checkpoint_operation(
        &self,
        owner: &str,
        request: Request,
    ) -> Result<Acceptance, PortError> {
        let owner = tenant_id(owner)?;
        if matches!(&request.action, Action::Delete { .. }) {
            return self
                .application
                .authority
                .lock()
                .map_err(|_| PortError::OutcomeUnknown)?
                .logically_delete_checkpoint(&owner, &request, self.application.now()?);
        }
        if !matches!(request.action, Action::Checkpoint { .. }) {
            return Err(PortError::Conflict);
        }
        // Each owner has a canonical positive integer identity and a durable
        // non-reused window/sequence pair in this deployment. An allocation
        // proposed for a replay names the same B as the original proposal.
        let checkpoint = format!(
            "cp-{}-{:016x}-{:016x}",
            owner.as_str(),
            request.window.get(),
            request.sequence.get()
        );
        let allocation = Allocation::Save {
            checkpoint: checkpoint
                .as_str()
                .try_into()
                .map_err(|_| PortError::Invalid)?,
            scope: self.policy.scope.clone(),
            storage_bytes: self.policy.storage_bytes.get(),
        };
        self.application
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .accept_checkpoint_operation(&owner, &request, allocation, self.application.now()?)
    }

    fn checkpoint_operation(
        &self,
        owner: &str,
        window: RequestWindowId,
        sequence: RequestSequence,
    ) -> Result<OperationView, PortError> {
        let owner = tenant_id(owner)?;
        self.application
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .query_checkpoint_operation(&owner, window, sequence, self.application.now()?)
    }

    fn checkpoint(&self, owner: &str, checkpoint: CheckpointId) -> Result<Checkpoint, PortError> {
        let owner = tenant_id(owner)?;
        self.application
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .query_checkpoint(&owner, &checkpoint, self.application.now()?)
    }
}
