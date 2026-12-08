//! Protected center-only assembly inputs. No listener, Redis initialization,
//! VM execution or placeholder template/build provider is installed here.
use crate::business::{MetadataBudget, RegistryMetadata, TemplateRegistration};
use crate::{CenterConfig, NodeObservationPolicy, PublicTemplate, RegisteredHost};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use sandproof_api::{
    ApiCredential,
    admission::{RequestAdmission, RequestAdmissionLimits},
};
use sandproof_center_core::LifecycleWindow;
use sandproof_center_core::{Bounds, CenterState, NodeRegistration, TenantBudget};
use sandproof_center_store::{
    ControlState, RedisEndpoint, StoreConfig, authority::AuthorityState, business::BusinessEnvelope,
};
use sandproof_controller_service::{
    DEFAULT_TIMEOUT_SECS, template_registry::RegistryConfig, templates::TemplateCatalog,
};
use sandproof_data_transport::TransferLimits;
use sandproof_internal::{
    CertificatePin, ClientTls, InternalClient, Limits, RegisteredEndpoint, TlsIdentity,
    check_protected_directory, read_protected,
};
use sandproof_protocol::DeploymentId;
use sandproof_protocol::checkpoint::host::WHOLE_ROOT_SCOPE;
use sandproof_protocol::lifecycle::{CenterId, CenterIdentity, RequestWindowId};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    net::{SocketAddr, SocketAddrV4},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const CONFIG_BYTES: usize = 1024 * 1024;
const TLS_FILE_BYTES: usize = 64 * 1024;
mod artifacts;
mod builds;
mod carrier_append;
pub use artifacts::{ArtifactAssembly, ArtifactPeer};
pub use builds::PrivateBuildBoundary;
pub use carrier_append::CarrierAppendReceipt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssemblyError {
    ProtectedInput,
    InvalidConfiguration,
    InvalidTls,
    IncompleteTemplateRegistration,
    InvalidPublicBoundary,
}
impl AssemblyError {
    /// A fixed diagnostic category without configuration, paths or credentials.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProtectedInput => "protected center input rejected",
            Self::InvalidConfiguration => "invalid center deployment configuration",
            Self::InvalidTls => "invalid registered center TLS material",
            Self::IncompleteTemplateRegistration => "incomplete trusted template registration",
            Self::InvalidPublicBoundary => "invalid public center boundary",
        }
    }
}
impl std::fmt::Display for AssemblyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}
impl std::error::Error for AssemblyError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialFile {
    tenant: u64,
    secret: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RedisFile {
    address: SocketAddrV4,
    username: String,
    password: String,
    max_block_bytes: usize,
    memory_bytes: u64,
    operation_timeout_ms: u64,
    writer_root: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TlsFile {
    certificate_chain_der: Vec<PathBuf>,
    private_key_der: PathBuf,
    trusted_roots_der: Vec<PathBuf>,
    max_connections: usize,
    handshake_timeout_ms: u64,
    request_timeout_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeFile {
    registration: NodeRegistration,
    address: SocketAddr,
    server_name: String,
    peer_certificates_der: Vec<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BranchingFile {
    limits: crate::BranchBatchLimits,
    template_revisions: Vec<sandproof_protocol::ResourceId>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckpointSaveFile {
    limits: crate::checkpoint::CheckpointLimits,
    #[serde(default)]
    owner_retention: Vec<crate::checkpoint::CheckpointOwnerRetention>,
    revision: sandproof_protocol::ResourceId,
    scope: sandproof_protocol::ResourceId,
    storage_bytes: std::num::NonZeroU64,
    isolated_validation: sandproof_protocol::checkpoint::host::IsolatedSaveValidation,
    #[serde(default)]
    whole_root_material: Option<sandproof_protocol::checkpoint::host::WholeRootSaveMaterial>,
    historical_fork: Option<crate::CheckpointHistoricalForkPolicy>,
    #[serde(default)]
    allow_restore: bool,
    #[serde(default)]
    allow_conditional_close: bool,
    #[serde(default)]
    registered_whole_root: Option<RegisteredWholeRoot>,
    #[serde(default)]
    registered_whole_roots: Vec<RegisteredWholeRoot>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegisteredWholeRoot {
    #[serde(default)]
    whole_machine_tool: Option<sandproof_protocol::lifecycle::ContentDigest>,
    revision: sandproof_protocol::ResourceId,
    material: sandproof_protocol::checkpoint::host::WholeRootSaveMaterial,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeploymentFile {
    deployment_id: DeploymentId,
    center_id: CenterId,
    bind: SocketAddr,
    domain: String,
    credentials: Vec<CredentialFile>,
    data_token_key: PathBuf,
    max_timeout_secs: u64,
    max_lifetime_secs: u64,
    startup_timeout_secs: u64,
    reply_timeout_ms: u64,
    poll_interval_ms: u64,
    expiry_scan_ms: u64,
    node_observation: NodeObservationPolicy,
    public_ipv4_enabled: bool,
    request_admission: RequestAdmissionLimits,
    data_transfer: TransferLimits,
    redis: RedisFile,
    tls: TlsFile,
    bounds: Bounds,
    tenants: Vec<TenantBudget>,
    nodes: Vec<NodeFile>,
    template_registry: RegistryConfig,
    metadata_budget: MetadataBudget,
    #[serde(deserialize_with = "explicit_private_builds")]
    private_builds: Option<builds::PrivateBuildFile>,
    #[serde(deserialize_with = "explicit_private_boundary")]
    private_build_boundary: Option<builds::PrivateBoundaryFile>,
    templates: TemplateCatalog,
    template_registrations: Vec<TemplateRegistration>,
    artifact_service: artifacts::ArtifactFile,
    branching: Option<BranchingFile>,
    checkpoint_save: Option<CheckpointSaveFile>,
    #[serde(default)]
    whole_machine_branch_lifecycle: bool,
}

/// Validated ingredients only. No `Debug`/`Serialize` exposes user/Redis keys.
/// The complete mutable template publication/build provider and remote data
/// gateway remain mandatory dependencies of the executable assembly.
pub struct CenterAssemblyInputs {
    pub application: CenterConfig,
    pub branching_enabled: bool,
    pub whole_machine_branch_lifecycle:
        Vec<sandproof_protocol::checkpoint::host::IsolatedSaveValidation>,
    pub checkpoint_save: Option<crate::CheckpointSavePolicy>,
    pub bind: SocketAddr,
    pub credentials: Vec<ApiCredential>,
    pub admission: Arc<RequestAdmission>,
    pub transfers: TransferLimits,
    pub token_key: Vec<u8>,
    pub redis_endpoint: RedisEndpoint,
    pub store: StoreConfig,
    pub writer_root: PathBuf,
    /// An initial registration for EXPLICIT provisioning, not a recovery state.
    /// Attaching an existing deployment must check its own Redis authority.
    pub provisioning: BusinessEnvelope<RegistryMetadata>,
    pub hosts: Vec<RegisteredHost>,
    pub expiry_scan_interval: Duration,
    pub node_observation: NodeObservationPolicy,
    pub artifacts: ArtifactAssembly,
    pub private_build_boundary: Option<PrivateBuildBoundary>,
}

fn certificate(path: &Path, owner: u32) -> Result<CertificateDer<'static>, AssemblyError> {
    read_protected(path, owner, TLS_FILE_BYTES)
        .map(CertificateDer::from)
        .map_err(|_| AssemblyError::ProtectedInput)
}

fn certificates(
    paths: &[PathBuf],
    owner: u32,
) -> Result<Vec<CertificateDer<'static>>, AssemblyError> {
    if paths.is_empty() || paths.len() > 4 {
        return Err(AssemblyError::InvalidTls);
    }
    paths.iter().map(|path| certificate(path, owner)).collect()
}

fn clients(
    file: &TlsFile,
    nodes: &[NodeFile],
    owner: u32,
) -> Result<Vec<RegisteredHost>, AssemblyError> {
    let chain = certificates(&file.certificate_chain_der, owner)?;
    let roots = certificates(&file.trusted_roots_der, owner)?;
    let key = PrivateKeyDer::try_from(
        read_protected(&file.private_key_der, owner, TLS_FILE_BYTES)
            .map_err(|_| AssemblyError::ProtectedInput)?,
    )
    .map_err(|_| AssemblyError::InvalidTls)?;
    let limits = Limits::new(
        file.max_connections,
        Duration::from_millis(file.handshake_timeout_ms),
        Duration::from_millis(file.request_timeout_ms),
    )
    .map_err(|_| AssemblyError::InvalidTls)?;
    let mut registered_pins = Vec::new();
    let center_pin = CertificatePin::from_certificate(&chain[0]);
    nodes
        .iter()
        .map(|node| {
            if node.peer_certificates_der.is_empty() || node.peer_certificates_der.len() > 2 {
                return Err(AssemblyError::InvalidTls);
            }
            let mut pins = Vec::new();
            for path in &node.peer_certificates_der {
                let pin = CertificatePin::from_certificate(&certificate(path, owner)?);
                if pin == center_pin || registered_pins.contains(&pin) || pins.contains(&pin) {
                    return Err(AssemblyError::InvalidTls);
                }
                pins.push(pin);
            }
            registered_pins.extend(pins.iter().copied());
            let tls = ClientTls::new(
                TlsIdentity {
                    chain: chain.clone(),
                    private_key: key.clone_key(),
                },
                roots.clone(),
                pins,
            )
            .map_err(|_| AssemblyError::InvalidTls)?;
            let endpoint = RegisteredEndpoint::new(
                node.address,
                node.server_name.clone(),
                node.registration.identity.clone(),
            )
            .map_err(|_| AssemblyError::InvalidConfiguration)?;
            Ok(RegisteredHost {
                identity: node.registration.identity.clone(),
                client: InternalClient::new(tls, endpoint, limits),
            })
        })
        .collect()
}

fn application_config(file: &DeploymentFile) -> Result<CenterConfig, AssemblyError> {
    let invalid = || AssemblyError::InvalidConfiguration;
    if !file.bind.ip().is_loopback()
        || file.bind.port() == 0
        || file.max_timeout_secs < DEFAULT_TIMEOUT_SECS
        || file.expiry_scan_ms == 0
        || file.expiry_scan_ms > 86_400_000
        || file.credentials.is_empty()
        || file.credentials.len() > usize::from(file.bounds.max_sandboxes)
        || file.nodes.is_empty()
        || !file
            .nodes
            .iter()
            .any(|node| node.registration.role == sandproof_center_core::NodeRole::Runtime)
        || file.nodes.len() > usize::from(file.bounds.max_nodes)
        || file.nodes.iter().any(|node| {
            node.registration.healthy_until_ms != 0
                || node.registration.free
                    != sandproof_protocol::internal::lifecycle::Resources::ZERO
                || !node.registration.templates.is_empty()
        })
        || file.bounds.operations_per_sandbox < 4
        || file
            .nodes
            .iter()
            .map(|n| n.address)
            .collect::<BTreeSet<_>>()
            .len()
            != file.nodes.len()
        || !file.template_registry.is_valid()
        || file.tls.max_connections <= file.data_transfer.max_transfers
    {
        return Err(invalid());
    }
    let application = CenterConfig {
        domain: file.domain.clone(),
        max_timeout_secs: file.max_timeout_secs,
        max_lifetime_secs: file.max_lifetime_secs,
        startup_timeout_secs: file.startup_timeout_secs,
        reply_timeout: Duration::from_millis(file.reply_timeout_ms),
        poll_interval: Duration::from_millis(file.poll_interval_ms),
        public_ipv4_enabled: file.public_ipv4_enabled,
    };
    application.validate().map_err(|_| invalid())?;
    Ok(application)
}

fn validate_templates(
    entries: &[TemplateRegistration],
    catalog: &TemplateCatalog,
    nodes: &[NodeFile],
    max_templates: usize,
) -> Result<(), AssemblyError> {
    if !crate::business::validate_static_catalog(catalog)
        || entries.len() != catalog.templates.len()
        || entries.len() > max_templates
    {
        return Err(AssemblyError::IncompleteTemplateRegistration);
    }
    let templates: Vec<_> = entries
        .iter()
        .map(|t| {
            let binding = t
                .binding(catalog)
                .ok_or(sandproof_api::PortError::Invalid)?;
            PublicTemplate::from_binding(binding.clone(), t.revision.clone())
        })
        .collect::<Result<_, _>>()
        .map_err(|_| AssemblyError::IncompleteTemplateRegistration)?;
    if templates
        .iter()
        .map(|t| t.revision().as_str())
        .collect::<BTreeSet<_>>()
        .len()
        != templates.len()
        || nodes.iter().any(|n| {
            n.registration.templates.iter().any(|t| {
                !templates
                    .iter()
                    .any(|known| known.revision() == &t.revision && known.digest() == t.digest)
            })
        })
    {
        return Err(AssemblyError::IncompleteTemplateRegistration);
    }
    Ok(())
}

fn lifecycle_registration(
    center: CenterIdentity,
    bounds: Bounds,
    nodes: &[NodeFile],
    tenants: Vec<TenantBudget>,
) -> Result<CenterState, AssemblyError> {
    let windows = tenants
        .iter()
        .map(|tenant| {
            Ok(LifecycleWindow {
                owner: tenant.tenant.clone(),
                window: RequestWindowId::try_from(1)
                    .map_err(|_| AssemblyError::InvalidConfiguration)?,
            })
        })
        .collect::<Result<Vec<_>, AssemblyError>>()?;
    CenterState::new(
        center.deployment.clone(),
        bounds,
        nodes.iter().map(|node| node.registration.clone()).collect(),
        tenants,
        center,
        windows,
    )
    .map_err(|_| AssemblyError::InvalidConfiguration)
}

fn data_token_key(path: &Path, owner: u32) -> Result<Vec<u8>, AssemblyError> {
    let key = read_protected(path, owner, 4096).map_err(|_| AssemblyError::ProtectedInput)?;
    if key.len() < 32 {
        return Err(AssemblyError::InvalidConfiguration);
    }
    Ok(key)
}

impl CenterAssemblyInputs {
    /// Load root/service-account-protected configuration and DER TLS material.
    /// The center cannot accept host `database`, jailer, UID or VM configuration;
    /// it does not infer defaults from a missing host mode or silently initialize.
    /// # Errors
    /// Fails closed on unsafe files, unknown fields, contradictory bounds,
    /// incomplete immutable template bindings, credentials or peer registration.
    pub fn load(path: &Path, owner_uid: u32) -> Result<Self, AssemblyError> {
        let bytes = read_protected(path, owner_uid, CONFIG_BYTES)
            .map_err(|_| AssemblyError::ProtectedInput)?;
        let file: DeploymentFile =
            serde_json::from_slice(&bytes).map_err(|_| AssemblyError::InvalidConfiguration)?;
        Self::validate(file, owner_uid)
    }

    fn validate(file: DeploymentFile, owner: u32) -> Result<Self, AssemblyError> {
        let invalid = || AssemblyError::InvalidConfiguration;
        let application = application_config(&file)?;
        let private_build_boundary = private_boundary(&file, owner)?;
        let private_builds = resolve_private_builds(&file)?;
        file.node_observation
            .validate(Duration::from_millis(file.expiry_scan_ms))
            .map_err(|_| invalid())?;
        let artifacts = artifacts::load(
            &file.artifact_service,
            &file.nodes,
            &file.template_registry,
            owner,
        )?;
        if artifacts.bind == file.bind
            || file.nodes.iter().any(|node| node.address == artifacts.bind)
        {
            return Err(invalid());
        }
        file.data_transfer.validate().map_err(|_| invalid())?;
        let admission = RequestAdmission::new(file.request_admission).map_err(|_| invalid())?;
        validate_checkpoint_isolation(&file)?;
        let credentials = credentials(file.credentials, &file.tenants)?;
        let token_key = data_token_key(&file.data_token_key, owner)?;
        let registration = lifecycle_registration(
            CenterIdentity {
                deployment: file.deployment_id.clone(),
                center: file.center_id,
            },
            file.bounds,
            &file.nodes,
            file.tenants,
        )?;
        let store = StoreConfig::new(
            file.deployment_id,
            file.redis.max_block_bytes,
            file.redis.memory_bytes,
            Duration::from_millis(file.redis.operation_timeout_ms),
        )
        .map_err(|_| invalid())?;
        if registration.required_authority_bytes() > file.redis.max_block_bytes {
            return Err(invalid());
        }
        let redis_endpoint =
            RedisEndpoint::new(file.redis.address, file.redis.username, file.redis.password)
                .map_err(|_| invalid())?;
        check_protected_directory(&file.redis.writer_root, owner)
            .map_err(|_| AssemblyError::ProtectedInput)?;
        check_registry_directories(&file.template_registry, owner)?;
        let (metadata, branching_enabled) = registry_metadata(
            file.templates,
            file.template_registrations,
            file.template_registry,
            file.metadata_budget,
            private_builds,
            file.branching,
            &file.nodes,
        )?;
        let (metadata, checkpoint_save, whole_machine_branch_lifecycle) = checkpoint_registration(
            metadata,
            file.checkpoint_save,
            file.whole_machine_branch_lifecycle,
            branching_enabled,
        )?;
        let provisioning = BusinessEnvelope {
            center: registration,
            metadata,
        };
        // Provisioning and recovery use exactly the same whole-envelope bound.
        // Static descriptors cannot silently bypass future validation receipts.
        if !provisioning.is_valid()
            || provisioning.required_block_bytes() > file.redis.max_block_bytes
        {
            return Err(invalid());
        }
        let hosts = clients(&file.tls, &file.nodes, owner)?;
        Ok(Self {
            application,
            branching_enabled,
            whole_machine_branch_lifecycle,
            checkpoint_save,
            bind: file.bind,
            credentials,
            admission,
            transfers: file.data_transfer,
            token_key,
            redis_endpoint,
            store,
            writer_root: file.redis.writer_root,
            provisioning,
            hosts,
            expiry_scan_interval: Duration::from_millis(file.expiry_scan_ms),
            node_observation: file.node_observation,
            artifacts,
            private_build_boundary,
        })
    }
}

fn resolve_private_builds(
    file: &DeploymentFile,
) -> Result<Option<crate::business::PrivateBuildConfig>, AssemblyError> {
    file.private_builds
        .as_ref()
        .map(|build| {
            build.resolve(
                &file.templates,
                &file.template_registrations,
                file.credentials[0].tenant,
            )
        })
        .transpose()
}

fn validate_checkpoint_isolation(file: &DeploymentFile) -> Result<(), AssemblyError> {
    if let Some(saved) = &file.checkpoint_save {
        let grant = &saved.isolated_validation;
        let tenant = grant.tenant.to_string();
        if grant.deployment != file.deployment_id
            || !matches!(file.credentials.as_slice(), [credential] if credential.tenant == grant.tenant.get())
            || !matches!(file.tenants.as_slice(), [budget] if budget.tenant.as_str() == tenant)
            || !file.bind.ip().is_loopback()
            || (saved.allow_conditional_close && file.branching.is_none())
            || saved.historical_fork.as_ref().is_some_and(|history| {
                file.branching.as_ref().is_none_or(|branching| {
                    std::iter::once(&history.cold_create)
                        .chain(&history.retained_cold_creates)
                        .any(|carrier| {
                            !branching
                                .template_revisions
                                .contains(&carrier.template_revision)
                        })
                })
            })
        {
            return Err(AssemblyError::InvalidConfiguration);
        }
    }
    Ok(())
}

fn invalid_historical_carriers(saved: &CheckpointSaveFile, metadata: &RegistryMetadata) -> bool {
    let grant = &saved.isolated_validation;
    saved.historical_fork.as_ref().is_some_and(|profile| {
        let mut revisions = std::collections::HashSet::new();
        let mut carriers =
            std::iter::once(&profile.cold_create).chain(&profile.retained_cold_creates);
        profile.retained_cold_creates.len() > 31
            || !carriers.clone().any(|carrier| {
                carrier.template_revision == saved.revision
                    && &carrier.template_digest == grant.descriptor_digest.as_bytes()
            })
            || carriers.any(|carrier| {
                !revisions.insert(&carrier.template_revision)
                    || carrier.startup_timeout_ms == 0
                    || carrier.timeout_ms == 0
                    || carrier.timeout_ms > carrier.max_lifetime_ms
                    || !metadata
                        .artifact_binding(&carrier.template_revision, &carrier.template_digest)
                        .is_ok_and(|binding| binding.owner == Some(grant.tenant.get()))
            })
    })
}

type CheckpointRegistration = (
    RegistryMetadata,
    Option<crate::CheckpointSavePolicy>,
    Vec<sandproof_protocol::checkpoint::host::IsolatedSaveValidation>,
);

fn registered_whole_roots(
    saved: &mut CheckpointSaveFile,
) -> Result<Vec<RegisteredWholeRoot>, AssemblyError> {
    let invalid = || AssemblyError::InvalidConfiguration;
    let mut registered = std::mem::take(&mut saved.registered_whole_roots);
    if let Some(single) = saved.registered_whole_root.take() {
        if !registered.is_empty() {
            return Err(invalid());
        }
        registered.push(single);
    }
    let descriptor_digest = saved.isolated_validation.descriptor_digest;
    match (saved.scope.as_str(), saved.whole_root_material.take()) {
        (WHOLE_ROOT_SCOPE, Some(material)) if material.template == descriptor_digest => {
            if registered.is_empty() {
                registered.push(RegisteredWholeRoot {
                    revision: saved.revision.clone(),
                    material,
                    whole_machine_tool: None,
                });
            } else if !registered
                .iter()
                .any(|entry| entry.revision == saved.revision && entry.material == material)
            {
                return Err(invalid());
            }
        }
        (_, None) if crate::checkpoint::legacy_workspace_scope(&saved.scope) => {}
        _ => return Err(invalid()),
    }
    Ok(registered)
}

fn checkpoint_registration(
    metadata: RegistryMetadata,
    checkpoint: Option<CheckpointSaveFile>,
    whole_machine_enabled: bool,
    branching_enabled: bool,
) -> Result<CheckpointRegistration, AssemblyError> {
    let duplicates = metadata.repeated_static_revisions();
    let Some(mut saved) = checkpoint else {
        return if duplicates.is_empty() && !whole_machine_enabled {
            Ok((metadata, None, Vec::new()))
        } else {
            Err(AssemblyError::InvalidConfiguration)
        };
    };
    let grant = &saved.isolated_validation;
    let descriptor = metadata
        .artifact_binding(&saved.revision, grant.descriptor_digest.as_bytes())
        .map_err(|_| AssemblyError::InvalidConfiguration)?;
    if saved.storage_bytes.get() > saved.limits.max_storage_bytes_per_owner
        || descriptor.owner != Some(grant.tenant.get())
        || invalid_historical_carriers(&saved, &metadata)
    {
        return Err(AssemblyError::InvalidConfiguration);
    }
    let mut templates = saved.historical_fork.as_ref().map_or_else(
        || vec![saved.revision.clone()],
        |profile| {
            std::iter::once(&profile.cold_create)
                .chain(&profile.retained_cold_creates)
                .map(|carrier| carrier.template_revision.clone())
                .collect()
        },
    );
    templates.sort_unstable_by(|lhs, rhs| lhs.as_str().cmp(rhs.as_str()));
    let invalid = || AssemblyError::InvalidConfiguration;
    let registered = registered_whole_roots(&mut saved)?;
    let grant = &saved.isolated_validation;
    // Repeated public IDs are reserved for one isolated whole-root family.
    if !duplicates.is_empty()
        && (saved.scope.as_str() != WHOLE_ROOT_SCOPE
            || !duplicates
                .iter()
                .any(|(revision, _)| revision == &saved.revision)
            || duplicates.iter().any(|(revision, template_id)| {
                template_id != &descriptor.template_id
                    || !registered.iter().any(|entry| &entry.revision == revision)
            }))
    {
        return Err(invalid());
    }
    let mut whole_machine = Vec::new();
    let registrations = registered
        .into_iter()
        .map(|entry| {
            if !metadata
                .artifact_binding(&entry.revision, entry.material.template.as_bytes())
                .is_ok_and(|binding| binding.owner == Some(grant.tenant.get()))
            {
                return Err(invalid());
            }
            if let Some(tool) = entry.whole_machine_tool {
                if tool != entry.material.tool
                    || saved.scope.as_str() != WHOLE_ROOT_SCOPE
                    || !branching_enabled
                    || saved.historical_fork.is_none()
                    || !templates.contains(&entry.revision)
                {
                    return Err(invalid());
                }
                if whole_machine_enabled {
                    whole_machine.push(
                        sandproof_protocol::checkpoint::host::IsolatedSaveValidation {
                            deployment: grant.deployment.clone(),
                            tenant: grant.tenant,
                            descriptor_digest: entry.material.template,
                        },
                    );
                }
            }
            Ok((entry.revision, entry.material))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if whole_machine_enabled && whole_machine.is_empty() {
        return Err(invalid());
    }
    let metadata = metadata
        .with_registered_checkpoint_versions(
            saved.limits,
            templates,
            registrations,
            saved.owner_retention,
        )
        .map_err(|_| invalid())?;
    Ok((
        metadata,
        Some(crate::CheckpointSavePolicy {
            writer_revision: Some(saved.revision),
            scope: saved.scope,
            storage_bytes: saved.storage_bytes,
            historical_fork: saved.historical_fork,
            allow_restore: saved.allow_restore,
            allow_conditional_close: saved.allow_conditional_close,
        }),
        whole_machine,
    ))
}

fn registry_metadata(
    templates: TemplateCatalog,
    registrations: Vec<TemplateRegistration>,
    registry: RegistryConfig,
    budget: MetadataBudget,
    private_builds: Option<crate::business::PrivateBuildConfig>,
    branching: Option<BranchingFile>,
    nodes: &[NodeFile],
) -> Result<(RegistryMetadata, bool), AssemblyError> {
    validate_templates(
        &registrations,
        &templates,
        nodes,
        registry.max_templates_global,
    )?;
    let invalid = || AssemblyError::InvalidConfiguration;
    if branching.as_ref().is_some_and(|branching| {
        branching.template_revisions.iter().any(|revision| {
            !registrations
                .iter()
                .any(|known| &known.revision == revision)
        })
    }) {
        return Err(invalid());
    }
    let metadata =
        RegistryMetadata::new(templates, registrations, registry, budget, private_builds)
            .map_err(|_| invalid())?;
    match branching {
        Some(config) => metadata
            .with_branch_batches(config.limits, config.template_revisions)
            .map(|metadata| (metadata, true))
            .map_err(|_| invalid()),
        None => Ok((metadata, false)),
    }
}

fn explicit_private_builds<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<builds::PrivateBuildFile>, D::Error> {
    Option::deserialize(input)
}
fn explicit_private_boundary<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<builds::PrivateBoundaryFile>, D::Error> {
    Option::deserialize(input)
}
fn private_boundary(
    file: &DeploymentFile,
    owner: u32,
) -> Result<Option<PrivateBuildBoundary>, AssemblyError> {
    if file.private_builds.is_some() != file.private_build_boundary.is_some() {
        return Err(AssemblyError::InvalidConfiguration);
    }
    let value = file
        .private_build_boundary
        .as_ref()
        .map(|boundary| builds::load(boundary, owner))
        .transpose()?;
    if value.as_ref().is_some_and(|boundary| {
        [boundary.bind, boundary.backend_address]
            .iter()
            .any(|address| {
                *address == file.bind
                    || *address == file.artifact_service.bind
                    || file.nodes.iter().any(|node| node.address == *address)
            })
    }) {
        return Err(AssemblyError::InvalidConfiguration);
    }
    Ok(value)
}

fn credentials(
    input: Vec<CredentialFile>,
    tenants: &[TenantBudget],
) -> Result<Vec<ApiCredential>, AssemblyError> {
    let credentials: Vec<_> = input
        .into_iter()
        .map(|c| ApiCredential {
            tenant: c.tenant.to_string(),
            secret: c.secret,
        })
        .collect();
    sandproof_api::validate_credentials(&credentials)
        .map_err(|_| AssemblyError::InvalidConfiguration)?;
    if credentials
        .iter()
        .any(|c| c.tenant == "0" || !tenants.iter().any(|t| t.tenant.as_str() == c.tenant))
    {
        return Err(AssemblyError::InvalidConfiguration);
    }
    Ok(credentials)
}

fn check_registry_directories(registry: &RegistryConfig, owner: u32) -> Result<(), AssemblyError> {
    for directory in [
        &registry.root,
        &registry.root.join("inbox"),
        &registry.root.join("artifacts"),
    ] {
        check_protected_directory(directory, owner).map_err(|_| AssemblyError::ProtectedInput)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
