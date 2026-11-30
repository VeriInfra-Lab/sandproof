//! Advance the exact Redis plan through an authenticated host adapter.
use crate::{
    CenterApplication, HostPort, TemplateProvider,
    business::{HistoricalForkObservation, SharedBusinessAuthority},
    checkpoint::CheckpointPlan,
};
use sandproof_api::PortError;
use sandproof_protocol::{
    checkpoint::{Action, ForkSource, Outcome, host::ForkReadIntent},
    internal::NodeIdentity,
    lifecycle::{LifecycleAccessIdentity, OperationKey},
};

pub struct HistoricalHostReceipt {
    pub authenticated_node: NodeIdentity,
    pub original: CheckpointPlan,
    pub observation: HistoricalForkObservation,
}

pub enum HistoricalHostWork<'a> {
    Prepare(&'a ForkReadIntent),
    Observe,
    Activate,
    Discard,
}

/// The implementation selects the registered endpoint and verifies its
/// authenticated identity, native carrier, and protected local journal.
/// Activate and Discard reconcile one original host plan idempotently.
pub trait HistoricalForkHost {
    /// # Errors
    /// An unknown transport or journal result keeps the original responsibility.
    fn drive_fork(
        &self,
        original: &CheckpointPlan,
        work: HistoricalHostWork<'_>,
    ) -> Result<Option<HistoricalHostReceipt>, PortError>;
}

impl<H: HostPort, T: TemplateProvider> CenterApplication<SharedBusinessAuthority, H, T> {
    /// Drive one persisted fork. The preparation permission from Redis is
    /// consumed at most once. Uncertain sends are followed by observation.
    ///
    /// # Errors
    /// Unknown or conflicting evidence cannot publish or release a batch.
    pub fn drive_historical_fork(
        &self,
        operation: &OperationKey,
        host: &impl HistoricalForkHost,
    ) -> Result<(), PortError> {
        let authority = self
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .clone();
        let now = self.now()?;
        let (plan, initial) = match authority.claim_historical_fork_dispatch(operation, now) {
            Ok(plan) => (plan, true),
            Err(PortError::Conflict) => (authority.checkpoint_reconciliation(operation)?, false),
            Err(error) => return Err(error),
        };
        let claim;
        let work = if initial {
            let destination = authority.historical_fork_destination(&plan, now)?;
            claim = read_intent(&plan, destination)?;
            HistoricalHostWork::Prepare(&claim)
        } else {
            match authority
                .query_checkpoint_operation(
                    &operation.owner,
                    operation.window,
                    operation.sequence,
                    now,
                )?
                .outcome
            {
                Outcome::CleaningUp {} => HistoricalHostWork::Discard,
                Outcome::Reconciling {} => {
                    match authority.checkpoint_activation_decision(operation) {
                        Ok(planned) if planned == plan => HistoricalHostWork::Activate,
                        Ok(_) => return Err(PortError::Conflict),
                        Err(PortError::NotFound) => HistoricalHostWork::Observe,
                        Err(error) => return Err(error),
                    }
                }
                _ => return Ok(()),
            }
        };
        let Some(reply) = host.drive_fork(&plan, work)? else {
            return Ok(());
        };
        if reply.original != plan {
            return Err(PortError::Conflict);
        }
        authority.observe_historical_fork(
            &reply.authenticated_node,
            &plan,
            &reply.observation,
            self.now()?,
        )
    }
}

fn read_intent(
    plan: &CheckpointPlan,
    destination: LifecycleAccessIdentity,
) -> Result<ForkReadIntent, PortError> {
    let history = plan.historical.as_ref().ok_or(PortError::Invalid)?;
    let Action::Fork {
        source: ForkSource::Checkpoint { checkpoint },
        ..
    } = &plan.request.action
    else {
        return Err(PortError::Invalid);
    };
    Ok(ForkReadIntent {
        destination,
        reader: plan.operation.clone(),
        checkpoint: checkpoint.clone(),
        captured: history.captured.clone(),
        node: plan.host.clone(),
        template_revision: plan.template_revision.clone(),
        scope: history.scope.clone(),
        manifest: plan.input_manifest.ok_or(PortError::Invalid)?,
        adoption: plan.input_adoption.ok_or(PortError::Invalid)?,
    })
}
