//! Background checkpoint dispatch through the existing durable center authority.

use crate::{
    CenterApplication, HostPort, TemplateProvider,
    business::SharedBusinessAuthority,
    checkpoint::{Allocation, CheckpointPlan, CheckpointReceipt, HostDisposition},
    checkpoint::{CheckpointRetirementHost, MaterialRetirement, MaterialRetirementReceipt},
};
use sandproof_api::PortError;
use sandproof_protocol::{
    checkpoint::{
        Action,
        host::{SaveAdoption, SaveDispatch, SaveIntent, SaveOutcome},
    },
    internal::NodeIdentity,
    lifecycle::{LifecycleAccessIdentity, OperationKey, PROTOCOL_VERSION},
};

/// The protected host adapter selects the endpoint registered to intent.node.
/// Successful outcomes come from that authenticated endpoint.
pub trait CheckpointSaveHost {
    /// # Errors
    /// A transport error leaves the operation unresolved at the center.
    fn send_save(&self, request: &SaveDispatch) -> Result<Option<SaveAdoption>, PortError>;

    /// # Errors
    /// Observes only the original operation. Absence and error are both
    /// insufficient to clear responsibility or authorize another send.
    fn observe_save(&self, request: &SaveDispatch) -> Result<Option<SaveAdoption>, PortError>;

    /// # Errors
    /// An unknown outcome preserves the original claim and storage responsibility.
    fn save_outcome(
        &self,
        request: &SaveDispatch,
        initial: bool,
    ) -> Result<Option<SaveOutcome>, PortError> {
        let result = if initial {
            self.send_save(request)?
        } else {
            self.observe_save(request)?
        };
        Ok(result.map(SaveOutcome::Adopted))
    }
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
        let Action::Checkpoint { expected, .. } = &intent.request.action else {
            return Err(PortError::Invalid);
        };
        let envelope = authority.snapshot()?;
        let parent = envelope
            .center
            .lifecycle_session(&intent.operation.owner, &expected.execution.session)
            .and_then(|record| {
                record
                    .operations()
                    .iter()
                    .map(sandproof_center_core::LifecycleOperationRecord::intent)
                    .find(|parent| parent.accepted_version == intent.lifecycle_version)
            })
            .ok_or(PortError::NotFound)?;
        let dispatch = SaveDispatch {
            parent: LifecycleAccessIdentity {
                protocol_version: PROTOCOL_VERSION,
                center: parent.center.clone(),
                node: parent.request.binding.node.clone(),
                session: parent.request.binding.session.clone(),
                operation: parent.request.binding.key.clone(),
                accepted_version: parent.accepted_version,
                incarnation: expected.execution.incarnation,
            },
            intent,
        };
        if !dispatch.valid() {
            return Err(PortError::Conflict);
        }
        let intent = &dispatch.intent;
        let Some(outcome) = host.save_outcome(&dispatch, initial)? else {
            return Ok(());
        };
        if !outcome.matches(intent) {
            return Err(PortError::Conflict);
        }
        let receipt = match outcome {
            SaveOutcome::Adopted(receipt) if receipt.physical_parents == plan.physical_parents => {
                receipt
            }
            SaveOutcome::Adopted(_) => return Err(PortError::Conflict),
            SaveOutcome::Cleanup(receipt) => {
                return authority.observe_checkpoint_save_cleanup(
                    &intent.node,
                    &receipt,
                    self.now()?,
                );
            }
        };
        authority.observe_checkpoint_operation(
            &intent.node,
            &CheckpointReceipt {
                plan,
                disposition: HostDisposition::Adopted {
                    manifest: receipt.manifest,
                    adoption: receipt.adoption,
                    reserved_bytes: receipt.reserved_bytes.get(),
                    physical_parents: receipt.physical_parents,
                },
            },
            self.now()?,
        )
    }
}

pub(crate) fn save_intent(plan: &CheckpointPlan) -> Result<SaveIntent, PortError> {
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
        physical_parents: plan.physical_parents.clone(),
    };
    if result.valid() {
        Ok(result)
    } else {
        Err(PortError::Invalid)
    }
}

impl CheckpointRetirementHost for crate::RegisteredHosts {
    fn retire_material(
        &self,
        permit: &MaterialRetirement,
    ) -> Result<Option<(NodeIdentity, MaterialRetirementReceipt)>, PortError> {
        let client = self.client(&permit.host)?;
        self.runtime
            .block_on(client.checkpoint_retirement(permit))
            .map(|receipt| receipt.map(|receipt| (client.node_identity().clone(), receipt)))
            .map_err(|_| PortError::OutcomeUnknown)
    }
}

impl<T: TemplateProvider> CenterApplication<SharedBusinessAuthority, crate::RegisteredHosts, T> {
    /// Advance one pending Save, Fork, Restore, or physical retirement.
    ///
    /// # Errors
    /// Unknown work is left in the original ledger for observation.
    pub async fn checkpoint_background_round(
        self: &std::sync::Arc<Self>,
        admission: &sandproof_api::admission::RequestAdmission,
        cursor: &mut usize,
    ) -> Result<(), PortError> {
        let Some(permit) = admission.try_acquire(sandproof_api::admission::RequestClass::Ordinary)
        else {
            return Ok(());
        };
        let application = std::sync::Arc::clone(self);
        let selected = *cursor;
        *cursor = cursor.wrapping_add(1);
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let authority = application
                .authority
                .lock()
                .map_err(|_| PortError::OutcomeUnknown)?
                .clone();
            let saves = authority.unfinished_checkpoint_saves()?;
            let forks = authority.unfinished_historical_forks()?;
            let restores = authority.pending_restore_preparations()?;
            let now = application.now()?;
            let retirements = authority.pending_checkpoint_material_retirements(now)?;
            let count = saves.len() + forks.len() + restores.len() + retirements.len();
            if count == 0 {
                return Ok(());
            }
            let index = selected % count;
            if let Some(save) = saves.get(index) {
                return application.drive_checkpoint_save(save, &application.hosts);
            }
            let index = index - saves.len();
            if let Some(fork) = forks.get(index) {
                return application.drive_historical_fork(fork, &application.hosts);
            }
            let index = index - forks.len();
            if let Some((key, node)) = restores.get(index) {
                return application
                    .drive_checkpoint_restore_preparation(node, key, &application.hosts)
                    .map(|_| ());
            }
            let key = &retirements[index - restores.len()];
            authority
                .drive_checkpoint_material_retirement_for_save(key, now, &application.hosts)
                .map(|_| ())
        })
        .await
        .map_err(|_| PortError::OutcomeUnknown)?
    }
}
