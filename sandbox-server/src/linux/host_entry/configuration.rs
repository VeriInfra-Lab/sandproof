//! Protected typed host settings. SDK credentials and public routes are absent.
use super::super::config::{DeploymentContract, NativeSettings};
use sandproof_api::admission::RequestAdmissionLimits;
use sandproof_controller_service::LifecycleInboxConfig;
use sandproof_controller_service::capture::SourceObservationConfig;
use sandproof_controller_service::physical_storage::PhysicalTemplateCache;
use sandproof_host_service::DriverConfig;
use sandproof_internal::Limits;
use serde::Deserialize;
use std::{error::Error, net::SocketAddr, path::PathBuf, time::Duration};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HostConfig {
    pub(super) native: NativeSettings,
    pub(super) inbox: LifecycleInboxConfig,
    pub(super) protected_bootstrap_path: PathBuf,
    pub(super) source_observation: SourceObservationConfig,
    pub(super) capture: sandproof_node::ProtectedCaptureSettings,
    pub(super) internal: InternalSettings,
    pub(super) template_cache: PhysicalTemplateCache,
    pub(super) artifact_source: ArtifactSource,
    pub(super) checkpoint_save: Option<CheckpointSaveFile>,
    pub(super) checkpoint_preparation: Option<CheckpointPreparationFile>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckpointSaveFile {
    pub root: PathBuf,
    pub revision: sandproof_protocol::ResourceId,
    pub scope: sandproof_protocol::ResourceId,
    pub template: sandproof_protocol::lifecycle::ContentDigest,
    pub tool: sandproof_protocol::lifecycle::ContentDigest,
    pub native_pin: sandproof_protocol::ResourceId,
    pub local_descriptor_digest: sandproof_protocol::lifecycle::ContentDigest,
    pub max_checkpoints: std::num::NonZeroU32,
    pub max_bytes: std::num::NonZeroU64,
    pub stream_timeout_ms: std::num::NonZeroU64,
    pub isolated_validation: sandproof_protocol::checkpoint::host::IsolatedSaveValidation,
    #[serde(default)]
    pub historical_fork: bool,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckpointPreparationFile {
    pub(super) root: PathBuf,
    pub(super) stream_timeout_ms: std::num::NonZeroU64,
    #[serde(default)]
    pub(super) readers: Vec<sandproof_controller_service::CheckpointCarrierReader>,
    #[serde(default)]
    pub(super) material_versions: Vec<sandproof_controller_service::CheckpointMaterialVersion>,
}

impl CheckpointPreparationFile {
    fn matches_whole_root_writer(&self, saved: &CheckpointSaveFile) -> bool {
        use sandproof_controller_service::CheckpointMaterialFormat;

        let descriptor = saved.isolated_validation.descriptor_digest;
        self.root == saved.root
            && saved.template == descriptor
            && self.material_versions.iter().any(|version| {
                version.format == CheckpointMaterialFormat::WholeRootV1
                    && version.key.template_revision == saved.revision
                    && version.key.template == descriptor
                    && version.key.scope == saved.scope
                    && version.key.tool == saved.tool
                    && self.readers.iter().any(|reader| {
                        reader.revision == saved.revision
                            && reader.descriptor == descriptor
                            && reader.runtime == version.writer_runtime
                    })
            })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ArtifactSource {
    address: SocketAddr,
    server_name: String,
    tls: super::tls::ArtifactTlsFiles,
    max_connections: usize,
    handshake_timeout_ms: u64,
    request_timeout_ms: u64,
    download_timeout_ms: u64,
    idle_timeout_ms: u64,
}
impl ArtifactSource {
    fn validate(&self, cache: &PhysicalTemplateCache) -> Result<(), Box<dyn Error>> {
        self.tls.validate()?;
        self.limits()?;
        if self.address.port() == 0
            || self.address.ip().is_unspecified()
            || self.server_name.is_empty()
            || self.server_name.len() > 253
            || self.max_connections < usize::try_from(cache.max_downloads)?
            || self.idle_timeout_ms == 0
            || self.idle_timeout_ms > self.download_timeout_ms
            || self.download_timeout_ms > 86_400_000
        {
            return Err("invalid protected artifact source".into());
        }
        Ok(())
    }
    fn limits(&self) -> Result<Limits, Box<dyn Error>> {
        Ok(Limits::new(
            self.max_connections,
            Duration::from_millis(self.handshake_timeout_ms),
            Duration::from_millis(self.request_timeout_ms),
        )?)
    }
    pub(super) fn client(
        &self,
        node: sandproof_protocol::internal::NodeIdentity,
    ) -> Result<sandproof_internal::ArtifactClient, Box<dyn Error>> {
        Ok(sandproof_internal::ArtifactClient::new(
            self.tls.load()?,
            self.address,
            self.server_name.clone(),
            node,
            self.limits()?,
            Duration::from_millis(self.download_timeout_ms),
            Duration::from_millis(self.idle_timeout_ms),
        )?)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InternalSettings {
    pub(super) bind: SocketAddr,
    pub(super) max_connections: usize,
    handshake_timeout_ms: u64,
    request_timeout_ms: u64,
    pub(super) tls: super::tls::TlsFiles,
}
impl InternalSettings {
    pub(super) fn limits(&self) -> Result<Limits, Box<dyn Error>> {
        Ok(Limits::new(
            self.max_connections,
            Duration::from_millis(self.handshake_timeout_ms),
            Duration::from_millis(self.request_timeout_ms),
        )?)
    }
}

impl HostConfig {
    fn validate_capture(&self, contract: &DeploymentContract) -> Result<(), Box<dyn Error>> {
        self.capture.validate()?;
        let material = &self.capture.material_project;
        let store = self.capture.layout_parent.join("s");
        let profile = contract
            .bounded
            .physical_storage
            .as_ref()
            .ok_or("missing physical profile")?;
        if self.capture.layout_parent.join("v") != self.native.chroot_base
            || self.source_observation.max_material_bytes != material.hard_bytes
            || self.source_observation.max_disk_bytes < self.capture.disk_copy_bytes
            || !profile.service_data.iter().any(|entry| {
                entry.root == store
                    && entry.owner_uid == 0
                    && entry.on_demand_capture == (profile.pools.len() == 1)
                    && entry.peak_bytes == material.hard_bytes
                    && entry.inode_budget == material.hard_inodes
            })
        {
            return Err(
                "capture layout and material limits must match the exact snapshot project".into(),
            );
        }
        Ok(())
    }

    pub(super) fn validate_static(
        &self,
    ) -> Result<(DeploymentContract, DriverConfig), Box<dyn Error>> {
        if self.checkpoint_save.as_ref().is_some_and(|saved| {
            saved.isolated_validation.deployment != self.inbox.node.deployment_id
                || self.native.hot_fanout.as_ref().is_none_or(|configured| {
                    !configured.templates().any(|pin| {
                        pin.descriptor_digest == saved.local_descriptor_digest.into_bytes()
                            && pin.checkpoint_id == saved.native_pin.as_str()
                            && pin.checkpoint_scope.as_ref() == Some(&saved.scope)
                    })
                })
                || (saved.historical_fork
                    && self
                        .checkpoint_preparation
                        .as_ref()
                        .is_none_or(|preparation| preparation.root != saved.root))
                || (saved.scope.as_str() == sandproof_protocol::checkpoint::host::WHOLE_ROOT_SCOPE
                    && self
                        .checkpoint_preparation
                        .as_ref()
                        .is_none_or(|preparation| !preparation.matches_whole_root_writer(saved)))
                || !saved.root.is_absolute()
                || saved.stream_timeout_ms.get() > 86_400_000
        }) {
            return Err("invalid isolated checkpoint validation registration".into());
        }
        if self
            .checkpoint_preparation
            .as_ref()
            .is_some_and(|preparation| {
                !preparation.root.is_absolute() || preparation.stream_timeout_ms.get() > 86_400_000
            })
        {
            return Err("invalid protected checkpoint preparation configuration".into());
        }
        if let (Some(save), Some(preparation)) =
            (&self.checkpoint_save, &self.checkpoint_preparation)
            && save.root != preparation.root
        {
            return Err(
                "checkpoint save and preparation must use the original material root".into(),
            );
        }
        let contract = DeploymentContract::validate(&self.native)?;
        self.template_cache.validate()?;
        if self.template_cache.max_entries > 256
            || contract
                .bounded
                .physical_storage
                .as_ref()
                .and_then(|p| p.template_cache(&self.native.namespace).ok())
                != Some(&self.template_cache)
        {
            return Err("host cache must match the original physical reservation".into());
        }
        self.artifact_source.validate(&self.template_cache)?;
        self.validate_capture(&contract)?;
        if !self.inbox.valid()
            || u64::from(self.inbox.max_operations_per_session)
                > contract.maintenance.max_operations_per_sandbox
            || !self.protected_bootstrap_path.is_absolute()
            || !self.source_observation.valid()
            || self.inbox.required_bytes()
                > contract
                    .maintenance
                    .capacity
                    .as_ref()
                    .ok_or("missing original capacity reservation")?
                    .max_sql_value_bytes
        {
            return Err("invalid or unreserved host inbox".into());
        }
        self.internal.limits()?;
        if self.internal.max_connections <= contract.transfers.max_transfers {
            return Err(
                "internal connections must retain management headroom beyond transfers".into(),
            );
        }
        self.data_requests(&contract).validate()?;
        self.internal.tls.validate()?;
        let driver = DriverConfig {
            node: self.inbox.node.clone(),
            compute: self
                .native
                .templates
                .as_ref()
                .ok_or("missing original cache")?
                .compute_limits,
            interval: Duration::from_secs(self.native.expiry_scan_seconds),
        };
        driver
            .validate()
            .map_err(|_| "invalid original reconciliation settings")?;
        Ok((contract, driver))
    }
    pub(super) fn data_requests(&self, contract: &DeploymentContract) -> RequestAdmissionLimits {
        RequestAdmissionLimits {
            max_pending_requests: self.internal.max_connections,
            control_reserve: self.internal.max_connections - contract.transfers.max_transfers,
        }
    }
}
