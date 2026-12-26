use super::CenterAssemblyInputs;
use crate::{CheckpointSavePolicy, business::RegistryMetadata};
use sandproof_center_core::DecisionError;
use sandproof_center_store::{
    RedisLedger, StoreError, WriterLease,
    authority::{AuthorityError, AuthorityState, CenterAuthority},
    business::BusinessEnvelope,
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
    /// Protected offline decision for a non-default retained carrier's local copy.
    ///
    /// # Errors
    /// Requires the original writer lease, exact registration, and no live references.
    pub fn cutoff_checkpoint_cache(
        self,
        item: &sandproof_internal::cache::CacheAvailability,
    ) -> Result<(), &'static str> {
        let policy = self
            .checkpoint_save
            .as_ref()
            .ok_or("checkpoint policy unavailable")?;
        if policy.scope.as_str() != WHOLE_ROOT_SCOPE
            || policy.writer_revision.as_ref() == Some(&item.revision)
            || !policy.historical_fork.as_ref().is_some_and(|history| {
                std::iter::once(&history.cold_create)
                    .chain(&history.retained_cold_creates)
                    .any(|carrier| {
                        carrier.template_revision == item.revision
                            && carrier.template_digest == item.digest
                    })
            })
            || !self.provisioning.center.nodes().iter().any(|node| {
                node.identity == item.node
                    && !node
                        .templates
                        .iter()
                        .any(|row| row.revision == item.revision)
            })
        {
            return Err("retirement requires a non-default carrier and a dynamic local cache");
        }
        let lease = WriterLease::acquire(
            &self.writer_root,
            self.provisioning.center.deployment().clone(),
        )
        .map_err(|_| "center writer lease unavailable")?;
        let (ledger, observed) = RedisLedger::<BusinessEnvelope<RegistryMetadata>>::open(
            self.redis_endpoint,
            self.store,
            lease,
        )
        .map_err(|_| "original center authority unavailable")?;
        if !observed
            .state()
            .center
            .registration_matches(&self.provisioning.center)
            || !observed
                .state()
                .metadata
                .registration_matches(&self.provisioning.metadata)
        {
            return Err("original center registration does not match protected configuration");
        }
        let authority = sandproof_center_store::authority::CenterAuthority::attach(ledger)
            .map_err(|_| "center authority confirmation unknown")?;
        crate::business::SharedBusinessAuthority::new(authority)
            .cutoff_checkpoint_cache(item)
            .map_err(|error| match error {
                sandproof_api::PortError::OutcomeUnknown => {
                    "cache cutoff outcome unknown; repeat original request"
                }
                sandproof_api::PortError::QuotaExceeded => {
                    "cache cutoff exceeds center ledger capacity"
                }
                _ => "cache cutoff refused or references remain",
            })
    }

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
        let revision = if already_registered {
            // Reaffirm the exact verified snapshot through CenterAuthority::attach_observed
            // so attachment bounds, fencing checks, and the CAS revision pin all hold.
            let authority = CenterAuthority::attach_observed(ledger, &observed).map_err(
                |error| match error {
                    AuthorityError::Store(store) => store,
                    AuthorityError::Decision(DecisionError::Capacity) => StoreError::Capacity,
                    AuthorityError::Decision(_) => StoreError::Conflict,
                    AuthorityError::RecoveryRequired => StoreError::WriteFenced,
                },
            )?;
            authority.revision().map_err(|_| StoreError::WriteFenced)?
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
            ledger.commit(&observed, &next)?.revision().get()
        };
        Ok(CarrierAppendReceipt {
            added: added.clone(),
            revision,
            already_registered,
        })
    }
}
