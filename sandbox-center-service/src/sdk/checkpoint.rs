//! Public checkpoint operations backed by the original Redis authority.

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
    pub writer_revision: Option<ResourceId>,
    pub scope: ResourceId,
    pub storage_bytes: NonZeroU64,
    pub historical_fork: Option<CheckpointHistoricalForkPolicy>,
    pub allow_restore: bool,
    pub allow_conditional_close: bool,
}

/// Protected, single-tenant history integration parameters.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointHistoricalForkPolicy {
    pub trust_domain: ResourceId,
    pub cold_create: sandproof_protocol::lifecycle::CreateParameters,
    /// Other immutable carrier revisions retained for already-published checkpoints.
    #[serde(default)]
    pub retained_cold_creates: Vec<sandproof_protocol::lifecycle::CreateParameters>,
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
        let result = self.submit_checkpoint_inner(&owner, &request);
        if result.is_ok() {
            self.application.wake_checkpoints();
        }
        result
    }

    fn checkpoint_operation(
        &self,
        owner: &str,
        window: RequestWindowId,
        sequence: RequestSequence,
    ) -> Result<OperationView, PortError> {
        let owner = tenant_id(owner)?;
        let view = self
            .application
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .query_checkpoint_operation(&owner, window, sequence, self.application.now()?)?;
        if matches!(
            view.outcome,
            sandproof_protocol::checkpoint::Outcome::Pending {}
                | sandproof_protocol::checkpoint::Outcome::Reconciling {}
                | sandproof_protocol::checkpoint::Outcome::CleaningUp {}
        ) {
            self.application.wake_checkpoints();
        }
        Ok(view)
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

impl<H: HostPort, T: TemplateProvider> CenterCheckpointPort<H, T> {
    fn submit_checkpoint_inner(
        &self,
        owner: &sandproof_protocol::TenantId,
        request: &Request,
    ) -> Result<Acceptance, PortError> {
        if (matches!(&request.action, Action::Close { .. }) && !self.policy.allow_conditional_close)
            || (matches!(request.action, Action::Restore { .. }) && !self.policy.allow_restore)
        {
            return self
                .application
                .authority
                .lock()
                .map_err(|_| PortError::OutcomeUnknown)?
                .replay_checkpoint_recovery(owner, request, self.application.now()?);
        }
        if matches!(request.action, Action::Close { .. }) {
            return self
                .application
                .authority
                .lock()
                .map_err(|_| PortError::OutcomeUnknown)?
                .accept_checkpoint_branch_close(owner, request, self.application.now()?);
        }
        if matches!(request.action, Action::Delete { .. }) {
            return self
                .application
                .authority
                .lock()
                .map_err(|_| PortError::OutcomeUnknown)?
                .logically_delete_checkpoint(owner, request, self.application.now()?);
        }
        if matches!(request.action, Action::Restore { .. }) {
            return self
                .application
                .authority
                .lock()
                .map_err(|_| PortError::OutcomeUnknown)?
                .accept_checkpoint_restore(owner, request, self.application.now()?);
        }
        if matches!(
            request.action,
            Action::Fork {
                source: sandproof_protocol::checkpoint::ForkSource::Checkpoint { .. },
                ..
            }
        ) {
            let policy = self
                .policy
                .historical_fork
                .as_ref()
                .ok_or(PortError::Conflict)?;
            let tenant = owner
                .as_str()
                .parse::<u64>()
                .map_err(|_| PortError::Invalid)?;
            let batch = format!(
                "hf-{:016x}-{:016x}-{:016x}",
                tenant,
                request.window.get(),
                request.sequence.get()
            );
            let provision = crate::business::HistoricalForkProvision {
                batch: batch.as_str().try_into().map_err(|_| PortError::Invalid)?,
                trust_domain: policy.trust_domain.clone(),
                cold_create: Some(policy.cold_create.clone()),
                retained_cold_creates: policy.retained_cold_creates.clone(),
            };
            return self
                .application
                .authority
                .lock()
                .map_err(|_| PortError::OutcomeUnknown)?
                .accept_historical_fork(owner, request, &provision, self.application.now()?);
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
            .accept_checkpoint_save_for_writer(
                owner,
                request,
                allocation,
                self.policy.writer_revision.as_ref(),
                self.application.now()?,
            )
    }

}

