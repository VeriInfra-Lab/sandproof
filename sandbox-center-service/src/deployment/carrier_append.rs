use super::CenterAssemblyInputs;
use crate::{CheckpointSavePolicy, business::RegistryMetadata};
use sandproof_center_store::{
    RedisLedger, StoreError, WriterLease, authority::AuthorityState, business::BusinessEnvelope,
};
use sandproof_protocol::{ResourceId, checkpoint::host::WHOLE_ROOT_SCOPE};
use serde::Serialize;

/// A durable acknowledgement from the original Redis authority.
#[derive(Debug, Serialize)]
pub struct CarrierAppendReceipt {
    pub added: ResourceId,
    pub revision: u64,
    pub already_registered: bool,
}

fn appended_carrier<'a>(
    previous: &'a CheckpointSavePolicy,
    desired: &'a CheckpointSavePolicy,
) -> Option<(&'a ResourceId, &'a ResourceId)> {
    let old_history = previous.historical_fork.as_ref()?;
    let new_history = desired.historical_fork.as_ref()?;
    let (added, retained) = new_history.retained_cold_creates.split_last()?;
    let writer = previous.writer_revision.as_ref()?;
    (previous.writer_revision == desired.writer_revision
        && previous.scope.as_str() == WHOLE_ROOT_SCOPE
        && previous.scope == desired.scope
        && previous.storage_bytes == desired.storage_bytes
        && previous.allow_restore == desired.allow_restore
        && previous.allow_conditional_close == desired.allow_conditional_close
        && old_history.trust_domain == new_history.trust_domain
        && old_history.cold_create == new_history.cold_create
        && retained == old_history.retained_cold_creates.as_slice())
    .then_some((writer, &added.template_revision))
}

impl CenterAssemblyInputs {
    /// Offline protected provisioning for one new retained whole-root identity.
    /// The selected writer remains unchanged until a separate ordinary restart.
    ///
    /// # Errors
    /// Rejects a changed deployment, capacity, old registration or non-append
    /// delta. An unknown write must be reconciled by repeating the exact inputs.
    pub fn append_checkpoint_carrier(
        self,
        desired: &Self,
    ) -> Result<CarrierAppendReceipt, StoreError> {
        let (writer, added) = self
            .checkpoint_save
            .as_ref()
            .zip(desired.checkpoint_save.as_ref())
            .and_then(|(previous, desired)| appended_carrier(previous, desired))
            .ok_or(StoreError::Configuration)?;
        let previous_center = &self.provisioning.center;
        let desired_center = &desired.provisioning.center;
        if self.redis_endpoint != desired.redis_endpoint
            || self.store != desired.store
            || self.writer_root != desired.writer_root
            || !previous_center.registration_matches(desired_center)
            || !desired_center.registration_matches(previous_center)
        {
            return Err(StoreError::Configuration);
        }
        let expected = &self.provisioning.metadata;
        let expanded = &desired.provisioning.metadata;
        // Check the original and desired protected inputs even on retry.
        expected
            .append_whole_root_registration(expanded, writer, added)
            .map_err(|_| StoreError::Configuration)?;
        let lease = WriterLease::acquire(&self.writer_root, previous_center.deployment().clone())?;
        let (mut ledger, observed) = RedisLedger::<BusinessEnvelope<RegistryMetadata>>::open(
            self.redis_endpoint,
            self.store,
            lease,
        )?;
        let original = observed.state();
        if !original.center.registration_matches(previous_center) {
            return Err(StoreError::Conflict);
        }
        let already_registered = original.metadata.registration_matches(expanded);
        let committed = if already_registered {
            // Reaffirm the exact original payload, including all live records.
            ledger.reaffirm(&observed)?
        } else {
            if !original.metadata.registration_matches(expected) {
                return Err(StoreError::Conflict);
            }
            let next = BusinessEnvelope {
                center: original.center.clone(),
                metadata: original
                    .metadata
                    .append_whole_root_registration(expanded, writer, added)
                    .map_err(|_| StoreError::Conflict)?,
            };
            if next.required_block_bytes() > ledger.max_block_bytes() {
                return Err(StoreError::Capacity);
            }
            ledger.commit(&observed, &next)?
        };
        Ok(CarrierAppendReceipt {
            added: added.clone(),
            revision: committed.revision().get(),
            already_registered,
        })
    }
}
