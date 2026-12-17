//! Host capabilities use application errors, never HTTP types.
use super::{ApplicationError, branching::BranchRelayPort};
use crate::{
    CreateOptions, HostEvidence, HostSaveBacking, HostSlotContext, WorkerTransportError,
    template_registry::CandidateVerification, templates::TemplateBinding,
};
use sandbox_controller_core as core;
use sandproof_protocol::{WorkAction, WorkReceipt};
use serde::{Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;

mod branch_parent_seal {
    pub trait Sealed {}

    #[cfg(feature = "durable")]
    impl Sealed for super::super::HostBranchParent {}
}

/// Native execution identity already resolved by the authenticated host journal.
/// The node only reads this identity and cannot supply another implementation.
pub trait HostBranchParentIdentity: branch_parent_seal::Sealed {
    fn sandbox(&self) -> core::SandboxId;
    fn vm(&self) -> core::VmId;
    fn generation(&self) -> core::Generation;
}

#[cfg(feature = "durable")]
impl HostBranchParentIdentity for super::HostBranchParent {
    fn sandbox(&self) -> core::SandboxId {
        self.sandbox()
    }

    fn vm(&self) -> core::VmId {
        self.vm()
    }

    fn generation(&self) -> core::Generation {
        self.generation()
    }
}

/// Original authority for the host's new-generation credential record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LifecycleLaunchTarget {
    Unmanaged,
    Create(sandproof_protocol::checkpoint::host::InitialWorkspaceTarget),
    Resume(crate::capture::RestoreLaunchTarget),
}

/// A secret-bearing assignment for the protected native listener only.
/// It has no Debug, serialization or public response projection.
pub struct RestoreSdkAssignment {
    port: BranchRelayPort,
    credential: String,
}

impl RestoreSdkAssignment {
    #[cfg(all(feature = "durable", unix))]
    #[must_use]
    pub(crate) const fn new(port: BranchRelayPort, credential: String) -> Self {
        Self { port, credential }
    }

    #[must_use]
    pub const fn port(&self) -> BranchRelayPort {
        self.port
    }

    #[must_use]
    pub fn credential(&self) -> &str {
        &self.credential
    }
}

/// Shared receipt evidence type; this grants neither execution nor observation.
pub trait WorkEvidence {
    type Evidence: HostEvidence + Serialize + DeserializeOwned + PartialEq + Send;
}

/// Execute only controller-claimed work; transport loss remains unknown.
pub trait WorkExecution: WorkEvidence {
    /// Reconfirm exact revoked members on the already activated target.
    /// # Errors
    /// Unverifiable transport, process, gate or guest cleanup retains the work.
    fn reconfirm_lifecycle_branch_cleanup(
        &self,
        _work: &crate::capture::BranchCleanupWork,
    ) -> Result<super::branching::BranchResumeMemberReceipt, ApplicationError> {
        Err(ApplicationError::OutcomeUnknown)
    }

    /// Use the exact protected source and original slot gate for a saved freeze.
    /// # Errors
    /// Unknown or unsupported physical work remains owned by the original Unload.
    fn exchange_lifecycle_branch_freeze(
        &self,
        _slot: &HostSlotContext,
        _request: &crate::capture::BranchFreezeRequest,
        _source: &crate::capture::SourceObservationRequirement,
        _observe_only: bool,
    ) -> Result<crate::capture::BranchFreezeReceipt, ApplicationError> {
        Err(ApplicationError::OutcomeUnknown)
    }

    /// Continue only the same original VM under the exact saved end fact and
    /// confirmed original dispatch. The provider must match the whole action
    /// and work digest, recheck the same PID/boot, policies and authorization,
    /// and never load a snapshot, initialize a guest or allocate a successor.
    /// # Errors
    /// Any uncertain action or physical prerequisite remains unknown.
    fn execute_lifecycle_original_continue(
        &self,
        _action: &WorkAction<core::EffectId>,
        _work: &crate::capture::OriginalContinueWorkRequest,
        _permit: &crate::capture::OriginalContinuePermit,
    ) -> Result<WorkReceipt<Self::Evidence>, WorkerTransportError> {
        Err(WorkerTransportError::ConnectionLost)
    }
    /// Delete only the exact saved physical plan authorized by the journal.
    /// Partial failure remains unknown and retains this same plan and charge.
    /// # Errors
    /// Unsupported providers, changed files or missing permission refuse.
    fn retire_lifecycle_material(
        &self,
        _request: &crate::capture::CaptureMaterialRetirementRequest,
        _plan: &[u8],
        _permit: &crate::capture::MaterialRetirementPermit,
    ) -> Result<crate::capture::MaterialRetirementObservation, ApplicationError> {
        Err(ApplicationError::Invalid)
    }

    /// Load paused or activate only the original durably claimed candidate.
    /// Activation requires the permit obtained after recording `MayHaveExecuted`.
    /// # Errors
    /// An unknown effect retains the same candidate and material obligation.
    fn execute_lifecycle_restore_action(
        &self,
        _action: &WorkAction<core::EffectId>,
        _work: &crate::capture::RestoreWorkRequest,
        _activation: Option<&crate::capture::RestoreActivationPermit>,
    ) -> Result<WorkReceipt<Self::Evidence>, WorkerTransportError> {
        Err(WorkerTransportError::ConnectionLost)
    }

    /// Propose protected local capture parameters; this performs no Pause/Full.
    /// The caller identifies whether the original Unload has a durable roster.
    /// # Errors
    /// Missing configuration or physical envelope refuses capture admission.
    fn propose_lifecycle_full(
        &self,
        _pause: &crate::capture::PauseWorkRequest,
        _source: &crate::capture::SourceObservationRequirement,
        _has_frozen_roster: bool,
    ) -> Result<crate::capture::FullCaptureWorkRequest, ApplicationError> {
        Err(ApplicationError::Busy)
    }

    /// Prepare an owned helper, retaining its closed start gate.
    /// # Errors
    /// No permit or implicit retry is produced on preparation failure.
    fn prepare_lifecycle_capture_worker(
        &self,
        _action: &WorkAction<core::EffectId>,
        _full: &crate::capture::FullCaptureWorkRequest,
        _source: &crate::capture::SourceObservationRequirement,
    ) -> Result<Box<dyn crate::capture::PreparedFullCapture<Self::Evidence>>, ApplicationError>
    {
        Err(ApplicationError::Busy)
    }

    /// Execute the original claimed Pause/Commit/Stop against its saved source.
    /// # Errors
    /// Unknown work remains durable; this method must never reissue Full.
    fn execute_lifecycle_capture_action(
        &self,
        _action: &WorkAction<core::EffectId>,
        _full: &crate::capture::FullCaptureWorkRequest,
        _source: &crate::capture::SourceObservationRequirement,
        _worker: Option<&crate::capture::CaptureWorkerBinding>,
        _committed: Option<&crate::capture::CommittedCaptureExpectation>,
    ) -> Result<WorkReceipt<Self::Evidence>, WorkerTransportError> {
        Err(WorkerTransportError::ConnectionLost)
    }

    /// # Errors
    /// Transport loss must remain unknown, never an implicit retry.
    fn execute(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<WorkReceipt<Self::Evidence>, WorkerTransportError>;
}

/// Local authority to observe an exact Create compensation whose opening fence
/// was never dispatched. Constructed only from the original controller journal.
pub struct AbortUnlaunchedPermit(pub(crate) WorkAction<core::EffectId>);

impl AbortUnlaunchedPermit {
    #[must_use]
    pub fn matches(&self, action: &WorkAction<core::EffectId>) -> bool {
        &self.0 == action
    }
}

/// Observe or reconcile exact previously dispatched work, never arbitrary replay.
pub trait WorkRecovery: WorkEvidence {
    /// Prove the original slot is empty under its physical gate after the
    /// controller established that launch dispatch was impossible.
    fn observe_unlaunched_abort(
        &self,
        _action: &WorkAction<core::EffectId>,
        _permit: &AbortUnlaunchedPermit,
    ) -> Option<WorkReceipt<Self::Evidence>> {
        None
    }

    /// Observe the original terminal Stop, writer exit and exact helper gate
    /// drain. No VM/API command or material deletion is permitted; the existing
    /// gate protocol may reclaim a dead-helper marker. Missing facts stay None.
    fn observe_lifecycle_terminated_capture(
        &self,
        _work: &crate::capture::TerminatedCaptureWorkRequest,
    ) -> Option<crate::capture::TerminatedCaptureObservation> {
        None
    }
    /// Read only the original candidate. This may not PATCH, retry Full,
    /// initialize a guest, or turn a current Running GET into a new permission.
    fn observe_lifecycle_original_continue(
        &self,
        _action: &WorkAction<core::EffectId>,
        _work: &crate::capture::OriginalContinueWorkRequest,
    ) -> Option<WorkReceipt<Self::Evidence>> {
        None
    }
    /// Positively observe exit of the same successfully continued VM. The
    /// provider binds the complete action/work and exact original process,
    /// rechecks the continuation's own fence and protected occupied identity,
    /// and performs no PATCH, load, guest initialization, stop or cleanup.
    /// None covers alive, unknown, unsupported or refused observations. The
    /// controller separately rechecks the current full Unload authority.
    fn observe_lifecycle_original_continue_exit(
        &self,
        action: &WorkAction<core::EffectId>,
        work: &crate::capture::OriginalContinueWorkRequest,
    ) -> Option<crate::capture::OriginalContinueExitObservation>;

    /// Read an exact bounded physical plan without creating or deleting files.
    /// An old source VMM may already be absent; current CPU/boot readiness is
    /// not a substitute for the original file and native execution identities.
    /// # Errors
    /// Unknown, substituted, oversized or unsupported material refuses a plan.
    fn prepare_lifecycle_material_retirement(
        &self,
        _request: &crate::capture::CaptureMaterialRetirementRequest,
    ) -> Result<Vec<u8>, ApplicationError> {
        Err(ApplicationError::Invalid)
    }

    /// Observe the exact durable worker result and actual original worker exit.
    /// Only an explicit tagged record proves no request; death, EOF, missing
    /// records, disconnection and timeout alone must return None.
    fn observe_lifecycle_capture_request_end(
        &self,
        _action: &WorkAction<core::EffectId>,
        _full: &crate::capture::FullCaptureWorkRequest,
        _source: &crate::capture::SourceObservationRequirement,
        _worker: &crate::capture::CaptureWorkerBinding,
    ) -> Option<crate::capture::CaptureRequestEndObservation> {
        None
    }

    /// Observe the same persisted restore; this must not load another VMM.
    fn observe_lifecycle_restore_action(
        &self,
        _action: &WorkAction<core::EffectId>,
        _work: &crate::capture::RestoreWorkRequest,
    ) -> Option<WorkReceipt<Self::Evidence>> {
        None
    }

    /// Positively observe the exact original activated candidate's exit.
    /// The provider must bind the full action and work digest to the same
    /// PID/start/boot and recheck the original protected identities. This may
    /// not load, activate, stop, reclaim or clear a pin. None covers alive,
    /// unknown, unsupported and refused observations; it never means death.
    fn observe_lifecycle_restore_exit(
        &self,
        action: &WorkAction<core::EffectId>,
        work: &crate::capture::RestoreWorkRequest,
    ) -> Option<crate::capture::RestoreCandidateExitObservation>;

    /// Observe the same persisted capture attempt without starting another Full.
    fn observe_lifecycle_capture_action(
        &self,
        _action: &WorkAction<core::EffectId>,
        _full: &crate::capture::FullCaptureWorkRequest,
        _source: &crate::capture::SourceObservationRequirement,
        _worker: Option<&crate::capture::CaptureWorkerBinding>,
        _committed: Option<&crate::capture::CommittedCaptureExpectation>,
    ) -> Option<WorkReceipt<Self::Evidence>> {
        None
    }

    /// Observe the native activation through the exact installed checkpoint listener.
    fn observe_checkpoint_lifecycle_activation(
        &self,
        _action: &WorkAction<core::EffectId>,
        _assignment: &RestoreSdkAssignment,
    ) -> Option<WorkReceipt<Self::Evidence>> {
        None
    }

    /// Observe an already dispatched action without performing it again.
    /// `None` means the physical outcome is still unknown and must stay so.
    fn observe(&self, action: &WorkAction<core::EffectId>) -> Option<WorkReceipt<Self::Evidence>>;

    /// Reclaim an incomplete, already dispatched `PrepareVm` only after the
    /// controller has matched it to the durable owner and resource plan.
    /// A live or unobservable VM must remain untouched. The adapter records
    /// exact physical evidence before `observe` may return a final failure.
    /// # Errors
    /// Ambiguous or foreign resources remain unresolved; no retry follows.
    fn reclaim_incomplete_prepare(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError>;

    /// Reconcile an exact current network action without assuming a lost
    /// acknowledgement means no host effect occurred.
    /// # Errors
    /// Ambiguous or foreign network resources remain unresolved.
    fn reclaim_incomplete_network(
        &self,
        _action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        Err(ApplicationError::Busy)
    }

    /// Repeat only the identical, already-dispatched guest initialization
    /// after the controller has matched its current create and sealed VM plan.
    /// The host must use the persisted credential/configuration and verify
    /// the same running VM before and after the request.
    /// # Errors
    /// An unreadable guest, changed VM or conflicting configuration stays unknown.
    fn reclaim_incomplete_activation(
        &self,
        _action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        Err(ApplicationError::Busy)
    }

    /// Complete only the current operation's terminal fence after a lost
    /// acknowledgement; it may not reopen an older execution gate.
    /// # Errors
    /// Ambiguous or stale fence state remains unresolved.
    fn reclaim_incomplete_terminal_fence(
        &self,
        _action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        Err(ApplicationError::Busy)
    }

    /// Complete the original opening fence only while the controller's
    /// matching create is current. The host must reject a terminal-to-open
    /// transition even if its earlier receipt was lost.
    /// # Errors
    /// A stale or unobservable fence remains unresolved.
    fn reclaim_incomplete_open_fence(
        &self,
        _action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        Err(ApplicationError::Busy)
    }

    /// Finish an already-dispatched stop for the current terminal operation.
    /// This may signal only the exact recorded process; it is not permission
    /// to re-dispatch arbitrary uncertain host commands.
    /// # Errors
    /// An unverified process or incomplete stop remains unresolved.
    fn reclaim_incomplete_stop(
        &self,
        _action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        Err(ApplicationError::Busy)
    }

    /// Resume only a dispatched, plan-matched `AbortPrepare` under the
    /// terminal fence. The host verifies the original process identity.
    /// # Errors
    /// An ambiguous or live resource remains unresolved.
    fn reclaim_incomplete_abort_prepare(
        &self,
        _action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        Err(ApplicationError::Busy)
    }

    /// Finish exact, already-dispatched cleanup after proving the recorded
    /// VM is stopped. This may remove only resources owned by that VM.
    /// # Errors
    /// Ambiguous or live resources remain unresolved.
    fn reclaim_incomplete_cleanup(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError>;
}

/// Bind and release exact durable physical positions.
pub trait HostSlots {
    /// Called under the original exclusive capture gate, before guest I/O.
    /// # Errors
    /// Unknown or unsupported evidence does not grant future settlement.
    fn register_checkpoint_save_backing(
        &self,
        _context: &HostSlotContext,
    ) -> Result<Option<HostSaveBacking>, ApplicationError> {
        Ok(None)
    }

    /// Complete the original release and, if available, return the persisted
    /// exact backing-removal proof for the same slot.
    /// # Errors
    /// An unconfirmed original release remains unknown.
    fn release_host_slot_with_save_backing(
        &self,
        context: &HostSlotContext,
    ) -> Result<Option<HostSaveBacking>, ApplicationError> {
        self.release_host_slot(context)?;
        Ok(None)
    }

    /// Retire the original unloaded running position after SQL material custody.
    /// # Errors
    /// Missing exact source exit, worker drain or protected material refuses.
    fn release_lifecycle_host_slot(
        &self,
        _context: &HostSlotContext,
        _full: &crate::capture::FullCaptureWorkRequest,
        _source: &crate::capture::SourceObservationRequirement,
        _committed: &crate::capture::CommittedCaptureExpectation,
    ) -> Result<(), ApplicationError> {
        Err(ApplicationError::Busy)
    }

    /// Persist or validate the exact controller-committed physical position.
    /// A missing/prior binding may be installed only before any host dispatch,
    /// or for terminal pre-launch cleanup whose only dispatched action was a
    /// terminal fence. No potentially launched VM may acquire a new binding.
    /// # Errors
    /// Unsupported bounded mode or ambiguous identity must fail closed.
    fn bind_host_slot(
        &self,
        _context: &HostSlotContext,
        _allow_install: bool,
    ) -> Result<(), ApplicationError> {
        Err(ApplicationError::Busy)
    }

    /// Complete the durable exact release and prove physical absence. Called
    /// only after the controller committed Releasing and local routes drained.
    /// # Errors
    /// Unknown cleanup or stale identity keeps the physical position unavailable.
    fn release_host_slot(&self, _context: &HostSlotContext) -> Result<(), ApplicationError> {
        Err(ApplicationError::Busy)
    }
}

/// Own gated data connections and their exact drain observations.
pub trait DataRelay {
    /// Acquire a shared durable host-helper gate before a data relay can be
    /// spawned. The descriptor must retain its lock across explicit child FD
    /// inheritance; dropping it must never issue an explicit unlock.
    /// # Errors
    /// A changed binding or unavailable gate refuses the route.
    fn acquire_data_gate(
        &self,
        _sandbox: core::SandboxId,
        _vm: core::VmId,
        _generation: core::Generation,
    ) -> Result<Option<std::fs::File>, ApplicationError> {
        Ok(None)
    }

    /// Hold the exclusive native gate for capture. Existing shared relays
    /// must have exited, and later relays cannot enter before release.
    /// # Errors
    /// Refuses a stale or busy original VMM.
    fn acquire_checkpoint_gate(
        &self,
        _sandbox: core::SandboxId,
        _vm: core::VmId,
        _generation: core::Generation,
    ) -> Result<Option<std::fs::File>, ApplicationError> {
        Ok(None)
    }

    /// Reserve a bounded durable route cell and record the exact child process
    /// before releasing its start gate. The program is selected by the trusted
    /// adapter, never by the HTTP caller.
    /// # Errors
    /// Capacity or uncertain child identity refuses the new relay.
    fn spawn_data_relay(
        &self,
        _sandbox: core::SandboxId,
        _vm: core::VmId,
        _generation: core::Generation,
        _control: bool,
    ) -> Result<std::process::Child, ApplicationError> {
        Err(ApplicationError::Busy)
    }

    /// Start the tracked relay for a separately authorized planned branch.
    /// # Errors
    /// Unknown or unsupported targets refuse without launching parent envd.
    fn spawn_branch_data_relay(
        &self,
        _sandbox: core::SandboxId,
        _vm: core::VmId,
        _generation: core::Generation,
        _port: BranchRelayPort,
        _control: bool,
    ) -> Result<std::process::Child, ApplicationError> {
        Err(ApplicationError::Busy)
    }

    /// Observe exact durable branch relay absence after application revocation.
    /// # Errors
    /// Unknown or unsupported observations cannot release the planned port.
    fn branch_data_gate_drained(
        &self,
        _sandbox: core::SandboxId,
        _vm: core::VmId,
        _generation: core::Generation,
        _port: BranchRelayPort,
    ) -> Result<bool, ApplicationError> {
        Ok(false)
    }

    /// Check the durable route cells for the carrier's own listener after
    /// ingress is closed. Independently authorized sibling routes may stay live.
    /// # Errors
    /// A changed context or unknown unclassified route prevents drain.
    fn restore_original_data_drained(
        &self,
        _context: &HostSlotContext,
    ) -> Result<bool, ApplicationError> {
        Ok(false)
    }

    /// Resolve an earlier unknown relay exit after every local pin has dropped.
    /// # Errors
    /// Refuses changed identity; false leaves the position unavailable.
    fn data_gate_drained(&self, _context: &HostSlotContext) -> Result<bool, ApplicationError> {
        Ok(false)
    }
}

/// Observe deployment storage and network readiness before admission.
pub trait HostCapacity {
    /// Read only the exact source using bounded GET and file reads. No pause,
    /// capture, stop, repair, permission change or replacement process lookup.
    /// Returned raw bytes are not a full compatibility or resource certificate.
    /// # Errors
    /// Any missing/changed/unknown fact leaves the original work unresolved.
    fn observe_lifecycle_source(
        &self,
        _requirement: &crate::capture::SourceObservationRequirement,
    ) -> Result<crate::capture::RawSourceObservation, WorkerTransportError> {
        Err(WorkerTransportError::ConnectionLost)
    }

    /// Read the original protected registration and actual current host. This
    /// runs outside any SQL transaction; echoed fields are not an observation.
    /// # Errors
    /// Missing/unverifiable payload or changed host must fail closed.
    fn observe_host_epoch(
        &self,
        _requirement: &crate::capture::HostEpochRequirement,
    ) -> Result<crate::capture::HostEpochObservation, WorkerTransportError> {
        Err(WorkerTransportError::ConnectionLost)
    }

    /// # Errors
    /// Rejects an unavailable physical disk observation.
    fn available_disk_bytes(&self) -> Result<u64, ApplicationError>;

    /// # Errors
    /// Refuses an unreadable, mismatched or inactive snapshot volume.
    fn lifecycle_capture_space(
        &self,
        _profile: &crate::physical_storage::PhysicalStorageProfile,
        _pool: &crate::physical_storage::PhysicalPool,
    ) -> Result<crate::physical_storage::CaptureSpace, ApplicationError> {
        Err(ApplicationError::Busy)
    }

    /// Fresh trusted host CPU and available memory observation. Diagnostic
    /// adapters without this capability explicitly refuse node-health reports.
    /// # Errors
    /// Missing or malformed host observations do not become free capacity.
    fn available_compute(&self) -> Result<(u64, u64), ApplicationError> {
        Err(ApplicationError::Busy)
    }

    /// Validate the immutable deployment-wide activation lease and current
    /// inode capacity. A local free-space observation alone is insufficient.
    /// # Errors
    /// Adapters without a validated shared profile must refuse full mode.
    fn validate_physical_storage(
        &self,
        _profile: &crate::physical_storage::PhysicalStorageProfile,
        _pool: &crate::physical_storage::PhysicalPool,
    ) -> Result<(), ApplicationError> {
        Err(ApplicationError::Busy)
    }

    /// Read-only host readiness check before admitting a public IPv4 VM.
    /// # Errors
    /// Treat an unreadable forwarding state as unavailable, not permitted.
    fn public_ipv4_ready(&self) -> Result<bool, ApplicationError> {
        Ok(false)
    }
}

/// Persist and verify the admitted guest configuration and original credential.
pub trait LaunchConfiguration {
    /// # Errors
    /// A host credential creation failure leaves the admitted create pending.
    fn put_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        token: &str,
    ) -> Result<(), ApplicationError>;

    /// Return false only when no credential was ever stored. A malformed or
    /// unreadable credential must be an error, not permission to replace it.
    /// # Errors
    /// Refuses to classify an untrusted or corrupt host credential as absent.
    fn has_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
    ) -> Result<bool, ApplicationError>;

    /// # Errors
    /// Missing credentials cannot be replaced by a new token on connect.
    fn token_for(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
    ) -> Result<String, ApplicationError>;

    /// Persist the exact guest initialization environment with its credential
    /// before a VM can be reserved. Hosts without this capability reject
    /// nonempty input instead of silently dropping it.
    /// # Errors
    /// Any uncertain credential write blocks launch until observation.
    fn put_launch_config(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        token: &str,
        env_vars: &BTreeMap<String, String>,
    ) -> Result<(), ApplicationError> {
        if !env_vars.is_empty() {
            return Err(ApplicationError::Invalid);
        }
        self.put_secret(sandbox, generation, token)
    }

    /// A present credential with different initialization data is not a
    /// valid recovery candidate for the admitted create.
    /// # Errors
    /// Rejects an unreadable or mismatched launch configuration.
    fn has_launch_config(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        env_vars: &BTreeMap<String, String>,
    ) -> Result<bool, ApplicationError> {
        if !env_vars.is_empty() {
            return Err(ApplicationError::Invalid);
        }
        self.has_secret(sandbox, generation)
    }

    /// Persist the exact admitted template alongside the one-time launch credential.
    /// # Errors
    /// Unknown writes stay pending; no replacement template is permitted.
    fn put_bound_launch_config(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        token: &str,
        options: &CreateOptions,
    ) -> Result<(), ApplicationError> {
        if options.template.is_some() {
            return Err(ApplicationError::Invalid);
        }
        self.put_launch_config(sandbox, generation, token, &options.env_vars)
    }

    /// # Errors
    /// Recovery must match the full persisted descriptor, not resolve its alias again.
    fn has_bound_launch_config(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        options: &CreateOptions,
    ) -> Result<bool, ApplicationError> {
        if options.template.is_some() {
            return Err(ApplicationError::Invalid);
        }
        self.has_launch_config(sandbox, generation, &options.env_vars)
    }

    /// Store the native launch credential for the exact trusted launch target.
    /// # Errors
    /// Refuses an invalid or conflicting original launch configuration.
    fn put_lifecycle_launch_config(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        token: &str,
        options: &CreateOptions,
        _target: &LifecycleLaunchTarget,
    ) -> Result<(), ApplicationError> {
        self.put_bound_launch_config(sandbox, generation, token, options)
    }

    /// # Errors
    /// Refuses a changed original launch configuration.
    fn has_lifecycle_launch_config(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        options: &CreateOptions,
        _target: &LifecycleLaunchTarget,
    ) -> Result<bool, ApplicationError> {
        self.has_bound_launch_config(sandbox, generation, options)
    }
}

/// Validate immutable template artifacts; independent of lifecycle execution.
pub trait TemplateArtifacts {
    /// Validate trusted template artifacts before accepting any create intent.
    /// # Errors
    /// An adapter without multi-template support must reject, not use base.
    fn validate_template(&self, _template: &TemplateBinding) -> Result<(), ApplicationError> {
        Err(ApplicationError::Invalid)
    }

    /// Optionally reuse this process's registry hash checks after sealing.
    /// This is only a cache hint; `validate_template` remains mandatory.
    fn cache_candidate_verification(
        &self,
        _template: &TemplateBinding,
        _verification: &CandidateVerification,
    ) {
    }
}

/// Assembly constraint: one shared host, with short internal metadata locks.
/// Individual helpers depend on their actual capability, not this aggregate.
pub trait ControllerHost:
    WorkExecution
    + WorkRecovery
    + HostSlots
    + DataRelay
    + HostCapacity
    + LaunchConfiguration
    + TemplateArtifacts
    + Send
    + Sync
    + 'static
{
}
impl<T> ControllerHost for T where
    T: WorkExecution
        + WorkRecovery
        + HostSlots
        + DataRelay
        + HostCapacity
        + LaunchConfiguration
        + TemplateArtifacts
        + Send
        + Sync
        + Sync
        + 'static
{
}
