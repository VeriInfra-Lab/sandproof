//! Pure bounded template metadata and lifecycle cross-reference checks.
use super::private_builds::{PrivateBuildConfig, PrivateBuilds};
use super::publication::GlobalPublication;
use crate::checkpoint::{CheckpointLedger, CheckpointLimits, CheckpointOwnerRetention};
use crate::{BranchBatchLimits, PublicTemplate, branch_batch::BranchBatchLedger};
use sandproof_api::PortError;
use sandproof_center_core::{CenterState, LanePhase};
use sandproof_center_store::business::BusinessMetadata;
use sandproof_controller_service::{
    CreateOptions, JournalError,
    template_registry::{
        MAX_VALIDATION_CERTIFICATE_BYTES, Publication, RegistryConfig, state::RegistryState,
    },
    templates::{TemplateBinding, TemplateCatalog},
};
use sandproof_internal::lifecycle::REQUEST_BODY_BYTES;
use sandproof_protocol::lifecycle::{
    AcceptedLifecycleIntent, LifecycleOperation, TERMINAL_RESULT_BODY_BYTES,
};
use sandproof_protocol::{
    ResourceId, TenantId,
    internal::lifecycle::{CreateBinding, Resources},
};
use serde::{Deserialize, Serialize};

/// Explicit engineering certificate limit, not a public request parameter.
/// The final record separately reserves the protocol's entire create-request
/// and terminal-response upper bounds, three bounded descriptors, certificate
/// bytes and framing BEFORE acceptance. Oversized evidence cannot become Ready.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetadataBudget {
    pub max_certificate_bytes: usize,
}
impl MetadataBudget {
    fn is_valid(&self) -> bool {
        (CreateOptions::MAX_ENCODED_BYTES..=MAX_VALIDATION_CERTIFICATE_BYTES)
            .contains(&self.max_certificate_bytes)
    }
    fn record_bytes(&self) -> usize {
        CreateOptions::MAX_ENCODED_BYTES
            .saturating_mul(3)
            .saturating_add(self.max_certificate_bytes)
            .saturating_add(REQUEST_BODY_BYTES)
            .saturating_add(TERMINAL_RESULT_BODY_BYTES)
            .saturating_add(16 * 1024)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateRegistration {
    pub revision: ResourceId,
    pub template_id: String,
}

impl TemplateRegistration {
    pub(crate) fn binding<'a>(&self, catalog: &'a TemplateCatalog) -> Option<&'a TemplateBinding> {
        let mut family = catalog
            .templates
            .iter()
            .filter(|row| row.template_id == self.template_id);
        let first = family.next()?;
        let Some(second) = family.next() else {
            return Some(first);
        };
        [first, second]
            .into_iter()
            .chain(family)
            .find(|row| self.revision.as_str() == format!("{}-{}", row.template_id, row.revision))
    }
}

pub(crate) fn validate_static_catalog(catalog: &TemplateCatalog) -> bool {
    let mut versions = std::collections::BTreeSet::new();
    let mut names = std::collections::BTreeMap::new();
    if catalog.templates.len() > 256
        || catalog.templates.iter().any(|row| {
            let owner = names.entry(&row.template_id).or_insert(row.owner);
            *owner != row.owner
                || !versions.insert((&row.template_id, &row.revision))
                || !row.is_valid()
        })
    {
        return false;
    }
    let mut representatives = catalog.clone();
    representatives
        .templates
        .retain(|row| names.remove(&row.template_id).is_some());
    representatives.validate().is_ok()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryMetadata {
    pub(super) catalog: TemplateCatalog,
    pub(super) registrations: Vec<TemplateRegistration>,
    pub(super) registry: RegistryState<GlobalPublication>,
    budget: MetadataBudget,
    pub(super) private_builds: Option<PrivateBuilds>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) branch_batches: Option<BranchBatchLedger>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) checkpoints: Option<CheckpointLedger>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) cache_cutoffs: Vec<sandproof_internal::cache::CacheAvailability>,
}

impl RegistryMetadata {
    /// True when the original Redis authority has permanently withdrawn this
    /// revision's node-local cache, independent of the global template record.
    #[must_use]
    pub fn cache_is_cut_off(
        &self,
        node: &sandproof_protocol::internal::NodeIdentity,
        revision: &ResourceId,
    ) -> bool {
        self.cache_cutoffs
            .iter()
            .any(|row| &row.node == node && &row.revision == revision)
    }

    /// Read the exact durable cutoff for a previously registered local copy.
    #[must_use]
    pub fn cache_cutoff(&self, item: &sandproof_internal::cache::CacheAvailability) -> bool {
        self.cache_cutoffs.contains(item)
    }

    /// Attaching a deployment preserves dynamic records, windows and cache
    /// facts. Only the immutable protected registration is compared here.
    #[must_use]
    pub fn registration_matches(&self, registration: &Self) -> bool {
        self.structurally_valid()
            && registration.structurally_valid()
            && self.protected_configuration().is_ok_and(|current| {
                registration
                    .protected_configuration()
                    .is_ok_and(|expected| current == expected)
            })
    }
    fn protected_configuration(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(&(
            &self.catalog,
            &self.registrations,
            self.registry.config(),
            &self.budget,
            self.private_build_config(),
            self.branch_batches
                .as_ref()
                .map(|ledger| (ledger.limits(), ledger.templates())),
            self.checkpoints
                .as_ref()
                .map(CheckpointLedger::protected_configuration),
        ))
    }

    // Construct the only permitted delta from the live metadata. In
    // particular, none of the desired provisioning's empty histories is used.
    pub(crate) fn append_whole_root_registration(
        &self,
        desired: &Self,
        previous_writer: &ResourceId,
        added: &ResourceId,
    ) -> Result<Self, PortError> {
        if self.registrations.iter().any(|row| &row.revision == added) {
            return Err(PortError::Conflict);
        }
        let old = self
            .registrations
            .iter()
            .find(|row| &row.revision == previous_writer)
            .ok_or(PortError::Conflict)?;
        let row = desired
            .registrations
            .iter()
            .find(|row| &row.revision == added && row.template_id == old.template_id)
            .ok_or(PortError::Conflict)?;
        let binding = row.binding(&desired.catalog).ok_or(PortError::Conflict)?;
        if old
            .binding(&self.catalog)
            .and_then(|previous| previous.owner)
            != binding.owner
            || binding.owner.is_none()
        {
            return Err(PortError::Conflict);
        }
        let mut next = self.clone();
        next.catalog.templates.push(binding.clone());
        next.registrations.push(row.clone());
        next.branch_batches
            .as_mut()
            .ok_or(PortError::Conflict)?
            .append_template(added.clone());
        next.checkpoints
            .as_mut()
            .ok_or(PortError::Conflict)?
            .append_whole_root_from(
                desired.checkpoints.as_ref().ok_or(PortError::Conflict)?,
                added,
            )
            .map_err(|_| PortError::Conflict)?;
        if !next.registration_matches(desired) {
            return Err(PortError::Conflict);
        }
        Ok(next)
    }
    /// Internal validation remains hidden even after its active pin settles.
    /// This projection is taken from the SAME envelope as the public state.
    #[must_use]
    pub fn private_sandboxes(&self) -> Vec<sandproof_protocol::SandboxId> {
        self.registry
            .records()
            .iter()
            .filter_map(|record| {
                record
                    .validation
                    .as_ref()
                    .map(|link| link.create.request.binding.session.as_protocol_id().clone())
            })
            .chain(self.private_builds.iter().flat_map(|builds| {
                builds.anchors.iter().map(|anchor| {
                    anchor
                        .original_create
                        .request
                        .binding
                        .session
                        .as_protocol_id()
                        .clone()
                })
            }))
            .chain(self.checkpoints.iter().flat_map(|ledger| {
                ledger.managed_parents().map(|history| {
                    history
                        .batch
                        .placement()
                        .execution
                        .session
                        .as_protocol_id()
                        .clone()
                })
            }))
            .collect()
    }
    /// # Errors
    /// Requires exact protected static registrations and explicit final budget.
    pub fn new(
        catalog: TemplateCatalog,
        registrations: Vec<TemplateRegistration>,
        config: RegistryConfig,
        budget: MetadataBudget,
        private_builds: Option<PrivateBuildConfig>,
    ) -> Result<Self, PortError> {
        let value = Self {
            catalog,
            registrations,
            registry: RegistryState::new(config).map_err(|_| PortError::Invalid)?,
            budget,
            private_builds: private_builds.map(PrivateBuilds::new).transpose()?,
            branch_batches: None,
            checkpoints: None,
            cache_cutoffs: Vec::new(),
        };
        if !value.structurally_valid() {
            return Err(PortError::Invalid);
        }
        Ok(value)
    }
    pub(crate) fn repeated_static_revisions(&self) -> Vec<(ResourceId, String)> {
        let mut counts = std::collections::BTreeMap::new();
        for row in &self.catalog.templates {
            *counts.entry(&row.template_id).or_insert(0usize) += 1;
        }
        self.registrations
            .iter()
            .filter(|entry| {
                counts
                    .get(&entry.template_id)
                    .is_some_and(|count| *count > 1)
            })
            .map(|entry| (entry.revision.clone(), entry.template_id.clone()))
            .collect()
    }

    pub(super) fn has_branch_key(&self, key: &sandproof_protocol::lifecycle::OperationKey) -> bool {
        self.branch_batches
            .as_ref()
            .is_some_and(|ledger| ledger.find(key).is_some() || ledger.has_close_key(key))
    }

    pub(super) fn current_restore_routes(
        &self,
        center: &sandproof_center_core::CenterState,
    ) -> Vec<sandproof_protocol::checkpoint::restore::RestoreRouteIdentity> {
        let mut routes = self
            .checkpoints
            .as_ref()
            .map_or_else(Vec::new, |ledger| ledger.restored_routes(center));
        if let Some(batches) = self.branch_batches.as_ref() {
            for resumed in batches.active_resumed_restores() {
                let same_target =
                    |route: &sandproof_protocol::checkpoint::restore::RestoreRouteIdentity| {
                        route.operation.owner == resumed.operation.owner
                            && route.operation.deployment == resumed.operation.deployment
                            && route.execution.incarnation == resumed.execution.incarnation
                            && route.execution.session == resumed.execution.session
                            && route.execution.target == resumed.execution.target
                    };
                if !routes.iter().any(|route| {
                    same_target(route) && route.execution.generation >= resumed.execution.generation
                }) {
                    routes.retain(|route| !same_target(route));
                    routes.push(resumed.clone());
                }
            }
        }
        routes
    }

    pub(super) fn checkpoint_blocks_session(
        &self,
        owner: &sandproof_protocol::TenantId,
        session: &sandproof_protocol::lifecycle::SessionId,
    ) -> bool {
        self.checkpoints
            .as_ref()
            .is_some_and(|ledger| ledger.blocks_session(owner, session))
    }

    pub(super) fn has_training_key(
        &self,
        key: &sandproof_protocol::lifecycle::OperationKey,
    ) -> bool {
        self.has_branch_key(key)
            || self
                .checkpoints
                .as_ref()
                .is_some_and(|ledger| ledger.has_key(key))
    }

    /// Explicitly provision persistence for trusted training templates.
    ///
    /// # Errors
    /// Unregistered templates, invalid capacity and repeated provisioning are refused.
    pub fn with_checkpoints(
        self,
        limits: CheckpointLimits,
        templates: Vec<ResourceId>,
    ) -> Result<Self, PortError> {
        self.with_checkpoint_owner_retention(limits, templates, Vec::new())
    }

    /// Explicitly provision checkpoint persistence with per-owner material deadlines.
    /// Owners without an override use the deployment defaults. The owner must
    /// be registered on the attached center and overrides cannot raise its cap.
    ///
    /// # Errors
    /// Refuses unregistered templates, invalid policies and repeat provisioning.
    pub fn with_checkpoint_owner_retention(
        mut self,
        limits: CheckpointLimits,
        templates: Vec<ResourceId>,
        owner_retention: Vec<CheckpointOwnerRetention>,
    ) -> Result<Self, PortError> {
        if self.checkpoints.is_some() {
            return Err(PortError::Conflict);
        }
        if !templates.iter().all(|revision| {
            self.registrations
                .iter()
                .any(|entry| &entry.revision == revision)
        }) {
            return Err(PortError::Invalid);
        }
        self.checkpoints = Some(
            CheckpointLedger::new(limits, templates, owner_retention)
                .map_err(|_| PortError::Invalid)?,
        );
        Ok(self)
    }

    /// Register one standard whole-root writer in the original protected ledger.
    ///
    /// # Errors
    /// Rejects an unverified descriptor, kernel, base image or material identity.
    pub fn with_standard_whole_root_checkpoints(
        self,
        limits: CheckpointLimits,
        revision: ResourceId,
        material: sandproof_protocol::checkpoint::host::WholeRootSaveMaterial,
    ) -> Result<Self, PortError> {
        self.with_registered_checkpoint_versions(
            limits,
            vec![revision.clone()],
            vec![(revision, material)],
            Vec::new(),
        )
    }

    pub(crate) fn with_registered_checkpoint_versions(
        self,
        limits: CheckpointLimits,
        templates: Vec<ResourceId>,
        registrations: Vec<(
            ResourceId,
            sandproof_protocol::checkpoint::host::WholeRootSaveMaterial,
        )>,
        owner_retention: Vec<CheckpointOwnerRetention>,
    ) -> Result<Self, PortError> {
        const MEMCG_KERNEL: &str =
            "389fe460c1fafe67ad8af33be30e96ef23c5e85cd6462049f28c85ddb833499e";
        const MEMCG_KERNEL_BYTES: u64 = 45_435_440;
        for (revision, material) in &registrations {
            let descriptor = self.artifact_binding(revision, material.template.as_bytes())?;
            if !templates.contains(revision)
                || !material.valid()
                || descriptor.kernel.sha256 != MEMCG_KERNEL
                || descriptor.kernel.size_bytes != MEMCG_KERNEL_BYTES
                || descriptor
                    .rootfs
                    .sha256
                    .as_bytes()
                    .chunks_exact(2)
                    .zip(material.base.as_bytes())
                    .any(|(pair, byte)| {
                        const HEX: &[u8; 16] = b"0123456789abcdef";
                        pair != [HEX[usize::from(*byte >> 4)], HEX[usize::from(*byte & 15)]]
                    })
            {
                return Err(PortError::Invalid);
            }
        }
        let mut metadata =
            self.with_checkpoint_owner_retention(limits, templates, owner_retention)?;
        metadata
            .checkpoints
            .as_mut()
            .ok_or(PortError::Conflict)?
            .register_whole_roots(registrations)
            .map_err(|_| PortError::Invalid)?;
        Ok(metadata)
    }

    /// Explicitly provision bounded training metadata with the original center state.
    /// # Errors
    /// Rejects impossible capacity or port ranges.
    pub fn with_branch_batches(
        mut self,
        limits: BranchBatchLimits,
        templates: Vec<ResourceId>,
    ) -> Result<Self, PortError> {
        if self.branch_batches.is_some() {
            return Err(PortError::Conflict);
        }
        self.branch_batches =
            Some(BranchBatchLedger::new(limits, templates).map_err(|_| PortError::Invalid)?);
        Ok(self)
    }
    #[must_use]
    pub fn registry(&self) -> &RegistryState<GlobalPublication> {
        &self.registry
    }
    pub(super) fn validation_tenant(
        &self,
        record: &GlobalPublication,
        binding: &CreateBinding,
    ) -> Result<TenantId, PortError> {
        let public =
            PublicTemplate::from_binding(record.value.binding.clone(), record.revision.clone())?;
        if binding.template_revision != *public.revision()
            || binding.template_digest != public.digest()
        {
            return Err(PortError::Conflict);
        }
        let shape = public.resources();
        let options: CreateOptions =
            serde_json::from_slice(&binding.options).map_err(|_| PortError::Invalid)?;
        if !binding.is_valid()
            || binding.resources
                != (Resources {
                    instances: 1,
                    cpu: u64::from(shape.cpu_count),
                    memory_bytes: shape.host_memory_bytes,
                    disk_bytes: shape.disk_bytes,
                })
            || options.validate().is_err()
            || options.template.is_some()
            || !options.env_vars.is_empty()
            || !options.metadata.is_empty()
            || !options.networking.as_ref().is_some_and(|network| {
                network.allow_internet_access == Some(false) && network.network.is_none()
            })
            || binding.timeout_ms != self.registry.config().validation_timeout_secs * 1000
        {
            return Err(PortError::Invalid);
        }
        record
            .value
            .binding
            .owner
            .ok_or(PortError::Invalid)?
            .to_string()
            .try_into()
            .map_err(|_| PortError::Invalid)
    }
    pub(super) fn request_fits(request: &AcceptedLifecycleIntent) -> bool {
        serde_json::to_vec(request).is_ok_and(|bytes| bytes.len() <= REQUEST_BODY_BYTES)
    }
    fn validation_valid(&self, entry: &GlobalPublication, center: &CenterState) -> bool {
        let Some(link) = &entry.validation else {
            return true;
        };
        let original = &link.create;
        let binding = &original.request.binding;
        if &binding.node.deployment_id != center.deployment()
            || &original.center != center.center_identity()
        {
            return false;
        }
        let Some(lane) = center.lane(&binding.node, original.retention.slot) else {
            return false;
        };
        if link.settlement.is_none()
            && lane.phase() == LanePhase::ClosePending
            && lane.current().map(sandproof_center_store::Revision::get)
                == Some(original.retention.window.get())
        {
            return false;
        }
        // Find the unique logical session first. Changed live owner/node must
        // not be treated as absence by comparing only an expected whole packet.
        let live = center.sandboxes().iter().find(|record| {
            record
                .operations()
                .first()
                .is_some_and(|first| first.intent().request.binding.session == binding.session)
        });
        if let Some(saved) = &link.settlement {
            if !saved.is_valid_for(link)
                || (live.is_none() && lane.retired_through() < original.retention.window.get())
            {
                return false;
            }
            let LifecycleOperation::Create { create, .. } = &original.request.operation else {
                return false;
            };
            if !self
                .validation_tenant(entry, create)
                .is_ok_and(|tenant| tenant == original.request.binding.key.owner)
            {
                return false;
            }
            return live.is_none_or(|record| {
                record
                    .operations()
                    .first()
                    .is_some_and(|first| first.intent() == original)
                    && record.operations().last().is_some_and(|last| {
                        super::publication::terminal_request(original, &saved.cleaned).as_ref()
                            == Some(last.intent())
                            && last.terminal() == Some(&saved.cleaned)
                    })
                    && (saved.admission != super::ValidationAdmission::NotAdmitted
                        || record.terminal_confirmation.as_ref() == Some(&saved.cleaned))
            });
        }
        let Some(record) = live else {
            return false;
        };
        let Some(first) = record.operations().first() else {
            return false;
        };
        let LifecycleOperation::Create { create, .. } = &first.intent().request.operation else {
            return false;
        };
        first.intent() == original
            && self
                .validation_tenant(entry, create)
                .is_ok_and(|tenant| tenant == binding.key.owner)
    }
    fn structurally_valid(&self) -> bool {
        if !validate_static_catalog(&self.catalog)
            || !self.budget.is_valid()
            || !self.registry.is_valid()
            || self.registrations.len() != self.catalog.templates.len()
            || self
                .branch_batches
                .as_ref()
                .is_some_and(|batches| !batches.is_valid())
            || self
                .private_builds
                .as_ref()
                .is_some_and(|builds| !builds.config.valid())
        {
            return false;
        }
        for (index, registration) in self.registrations.iter().enumerate() {
            if self.registrations[..index]
                .iter()
                .any(|old| old.revision == registration.revision)
                || !registration.binding(&self.catalog).is_some_and(|template| {
                    PublicTemplate::from_binding(template.clone(), registration.revision.clone())
                        .is_ok()
                })
            {
                return false;
            }
        }
        if self.catalog.templates.iter().any(|binding| {
            !self
                .registrations
                .iter()
                .any(|row| row.binding(&self.catalog) == Some(binding))
        }) {
            return false;
        }
        for (index, entry) in self.registry.records().iter().enumerate() {
            if self.registry.records()[..index]
                .iter()
                .any(|old| old.revision == entry.revision)
                || self.registrations.iter().any(|old| {
                    old.revision == entry.revision
                        || old.template_id == entry.value.binding.template_id
                })
                || !serde_json::to_vec(entry)
                    .is_ok_and(|bytes| bytes.len() <= self.budget.record_bytes())
                || entry
                    .value
                    .validation_certificate
                    .as_ref()
                    .is_some_and(|certificate| {
                        !serde_json::to_vec(certificate)
                            .is_ok_and(|bytes| bytes.len() <= self.budget.max_certificate_bytes)
                    })
                || entry.validation.as_ref().is_some_and(|link| {
                    !Self::request_fits(&link.create)
                        || link.settlement.as_ref().is_some_and(|saved| {
                            !serde_json::to_vec(&saved.cleaned)
                                .is_ok_and(|bytes| bytes.len() <= TERMINAL_RESULT_BODY_BYTES)
                        })
                })
            {
                return false;
            }
        }
        true
    }
    pub(super) fn begin(
        &self,
        value: Publication,
        revision: ResourceId,
    ) -> Result<Self, PortError> {
        let mut next = self.clone();
        next.registry = self
            .registry
            .begin(GlobalPublication {
                value,
                revision,
                validation: None,
            })
            .map_err(|error| registry_error(&error))?
            .ok_or(PortError::QuotaExceeded)?;
        if !next.structurally_valid() {
            return Err(PortError::Invalid);
        }
        Ok(next)
    }
    pub(super) fn replace(&self, record: GlobalPublication) -> Result<Self, PortError> {
        let mut next = self.clone();
        next.registry = self
            .registry
            .replace(record)
            .map_err(|error| registry_error(&error))?;
        if !next.structurally_valid() {
            return Err(PortError::Invalid);
        }
        Ok(next)
    }
}
impl RegistryMetadata {
    fn has_conflicting_branch_close_keys(&self, center: &CenterState) -> bool {
        self.branch_batches.as_ref().is_some_and(|batches| {
            batches.close_keys().any(|key| {
                &key.deployment != center.deployment()
                    || center.has_lifecycle_key(&key)
                    || self
                        .checkpoints
                        .as_ref()
                        .is_none_or(|checkpoints| checkpoints.has_key(&key))
            })
        })
    }

    pub(super) fn reconcile_historical_branch_executions(&mut self) {
        if let (Some(batches), Some(checkpoints)) = (&self.branch_batches, &mut self.checkpoints) {
            for batch in batches.batches() {
                checkpoints.reconcile_historical_executions(batch);
            }
        }
    }
}
impl BusinessMetadata for RegistryMetadata {
    fn with_center(&self, center: &CenterState) -> Self {
        let mut next = self.clone();
        if let Some(batches) = &mut next.branch_batches {
            batches.retire_cleaned_parents(center);
        }
        next.reconcile_historical_branch_executions();
        next.private_builds = self
            .private_builds
            .as_ref()
            .map(|builds| builds.retire(center));
        next
    }
    fn is_valid_for(&self, center: &CenterState) -> bool {
        if !self.structurally_valid() || !self.private_valid_for(center) {
            return false;
        }
        // A cutoff permanently occupies one pair from the original node and
        // protected static revision registrations. The Redis byte budget
        // separately limits the space these exact receipts can consume.
        let mut cutoff_keys = std::collections::BTreeSet::new();
        if self.cache_cutoffs.len()
            > center
                .nodes()
                .len()
                .saturating_mul(self.registrations.len())
            || self.cache_cutoffs.iter().any(|row| {
                !cutoff_keys.insert((row.node.node_id.as_str(), row.revision.as_str()))
                    || !self
                        .registrations
                        .iter()
                        .any(|entry| entry.revision == row.revision)
                    || self.artifact_binding(&row.revision, &row.digest).is_err()
                    || !center.nodes().iter().any(|node| {
                        node.identity == row.node
                            && !node
                                .templates
                                .iter()
                                .any(|template| template.revision == row.revision)
                    })
            })
        {
            return false;
        }
        if self
            .branch_batches
            .as_ref()
            .is_some_and(|batches| !batches.valid_frozen_for(center))
        {
            return false;
        }
        if self.checkpoints.as_ref().is_some_and(|ledger| {
            !ledger.valid_for(center)
                || self.branch_batches.as_ref().is_some_and(|batches| {
                    batches.batches().iter().any(|batch| {
                        ledger.has_key(batch.recorded_plan().0)
                            && !ledger.shares_historical_batch(batch)
                    })
                })
        }) {
            return false;
        }
        if self.has_conflicting_branch_close_keys(center) {
            return false;
        }
        if center.nodes().iter().any(|node| {
            node.templates.iter().any(|available| {
                self.artifact_binding(&available.revision, &available.digest)
                    .is_err()
            })
        }) {
            return false;
        }
        if self.catalog.templates.iter().any(|binding| {
            !self
                .registrations
                .iter()
                .any(|row| row.binding(&self.catalog) == Some(binding))
        }) {
            return false;
        }
        for (index, entry) in self.registry.records().iter().enumerate() {
            let Some(link) = &entry.validation else {
                continue;
            };
            for old in &self.registry.records()[..index] {
                let Some(previous) = &old.validation else {
                    continue;
                };
                if previous.create == link.create {
                    return false;
                }
                if previous.create.request.binding.node == link.create.request.binding.node
                    && let (Some(a), Some(b)) = (&previous.local, &link.local)
                    && (a.sandbox == b.sandbox
                        || (previous.create.request.binding.key.owner
                            != link.create.request.binding.key.owner
                            && a.owner == b.owner)
                        || (previous.create.request.binding.key.owner
                            == link.create.request.binding.key.owner
                            && a.owner != b.owner
                            && !validation_retired(previous, center)
                            && !validation_retired(link, center)))
                {
                    return false;
                }
            }
        }
        self.registry
            .records()
            .iter()
            .all(|entry| self.validation_valid(entry, center))
    }
    fn required_block_bytes(&self) -> usize {
        // Immutable config is charged exactly plus serialization framing.
        let configuration = self
            .protected_configuration()
            .map_or(usize::MAX, |bytes| bytes.len());
        configuration
            .saturating_add(self.cache_cutoffs.len().saturating_mul(1024))
            .saturating_add(
                self.private_builds
                    .as_ref()
                    .map_or(0, PrivateBuilds::required_bytes),
            )
            .saturating_add(
                self.branch_batches
                    .as_ref()
                    .map_or(0, BranchBatchLedger::required_bytes),
            )
            .saturating_add(
                self.checkpoints
                    .as_ref()
                    .map_or(0, CheckpointLedger::required_bytes),
            )
            .saturating_add(8192)
            .saturating_add(
                self.registry
                    .config()
                    .max_templates_global
                    .saturating_mul(self.budget.record_bytes()),
            )
            .saturating_add(256 * 512)
    }
}
// The original inbox reclaims a tenant mapping after its last window retires.
// A later mapping may use a fresh monotonic local owner. Keep live mappings
// stable and never allow two global tenants to share a historical local owner;
// only exact settled window retirement can end the former equality obligation.
fn validation_retired(link: &super::ValidationLink, center: &CenterState) -> bool {
    link.settlement.is_some()
        && center
            .lane(
                &link.create.request.binding.node,
                link.create.retention.slot,
            )
            .is_some_and(|lane| lane.retired_through() >= link.create.retention.window.get())
        && !center.sandboxes().iter().any(|sandbox| {
            sandbox.operations.first().is_some_and(|first| {
                first.intent().request.binding.session == link.create.request.binding.session
            })
        })
}
fn registry_error(error: &JournalError) -> PortError {
    match error {
        JournalError::Conflict => PortError::Conflict,
        _ => PortError::OutcomeUnknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_global_request_and_terminal_response_have_separate_future_reservations() {
        let budget = MetadataBudget {
            max_certificate_bytes: CreateOptions::MAX_ENCODED_BYTES,
        };
        assert!(budget.is_valid());
        assert_eq!(
            budget.record_bytes(),
            3 * CreateOptions::MAX_ENCODED_BYTES
                + budget.max_certificate_bytes
                + REQUEST_BODY_BYTES
                + TERMINAL_RESULT_BODY_BYTES
                + 16 * 1024
        );
        for max_certificate_bytes in [
            0,
            CreateOptions::MAX_ENCODED_BYTES - 1,
            16 * 1024 * 1024 + 1,
        ] {
            assert!(
                !MetadataBudget {
                    max_certificate_bytes
                }
                .is_valid()
            );
        }
    }
}
