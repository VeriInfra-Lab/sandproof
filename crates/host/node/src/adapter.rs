//! Host worker adaptation and deterministic debug-only fault boundaries.

use crate::fault::{busy, project};
use crate::{HostObservation, LinuxWorker, PhysicalProfileLease, ProtectedHostEpochSource};
use sandbox_controller_core as core;
use sandproof_controller_service::application::branching::BranchRelayPort;
use sandproof_controller_service::application::fault::{FaultContext, FaultStage};
use sandproof_controller_service::application::{
    ApplicationError, DataRelay, HostBranchParentIdentity, HostCapacity, HostSlots,
    LaunchConfiguration, TemplateArtifacts, WorkEvidence, WorkExecution, WorkRecovery,
};
use sandproof_controller_service::{
    CreateOptions, HostSlotContext, WorkerTransportError, template_registry::CandidateVerification,
    templates::TemplateBinding,
};
use sandproof_protocol::{ResourceId, WorkAction, WorkReceipt};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

fn step_timing_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("SANDPROOF_STEP_TIMING").is_some())
}

const fn command_variant_name(command: &core::Command) -> &'static str {
    match command {
        core::Command::InstallFence { .. } => "InstallFence",
        core::Command::PrepareVm { .. } => "PrepareVm",
        core::Command::ConfigureNetwork { .. } => "ConfigureNetwork",
        core::Command::ActivateVm { .. } => "ActivateVm",
        core::Command::FreezeVm { .. } => "FreezeVm",
        core::Command::ApplyFilePolicy { .. } => "ApplyFilePolicy",
        core::Command::SealSnapshot { .. } => "SealSnapshot",
        core::Command::CommitSnapshot { .. } => "CommitSnapshot",
        core::Command::StopVm { .. } => "StopVm",
        core::Command::AbortPrepare { .. } => "AbortPrepare",
        core::Command::CleanupVm { .. } => "CleanupVm",
        core::Command::CleanupSlot { .. } => "CleanupSlot",
    }
}

fn time_command<T>(command: &core::Command, run: impl FnOnce() -> T) -> T {
    if !step_timing_enabled() {
        return run();
    }
    let started = Instant::now();
    let result = run();
    let elapsed_ms = started.elapsed().as_secs_f64() * 1_000.0;
    eprintln!(
        "[sandproof-step-timing] cmd={} elapsed_ms={elapsed_ms:.3}",
        command_variant_name(command),
    );
    result
}
#[cfg(debug_assertions)]
pub(crate) mod faults;

/// Production adapter: one worker, physical lease and trusted relay executable.
pub struct NodeHost {
    worker: Arc<LinuxWorker>,
    physical_storage: Arc<PhysicalProfileLease>,
    relay_executable: std::path::PathBuf,
    host_epoch_source: Option<ProtectedHostEpochSource>,
    capture_profile: Option<Arc<crate::linux::ProtectedCaptureProfile>>,
}
impl NodeHost {
    /// The relay executable is selected only by trusted service assembly.
    #[must_use]
    pub fn new(
        worker: LinuxWorker,
        physical_storage: PhysicalProfileLease,
        relay_executable: std::path::PathBuf,
    ) -> Self {
        Self::from_shared_worker(Arc::new(worker), physical_storage, relay_executable)
    }

    /// Construct from a shared `Arc<LinuxWorker>` so callers (e.g. background
    /// prewarm replenishers) can share the same worker instance.
    #[must_use]
    pub fn from_shared_worker(
        worker: Arc<LinuxWorker>,
        physical_storage: PhysicalProfileLease,
        relay_executable: std::path::PathBuf,
    ) -> Self {
        Self {
            worker,
            physical_storage: Arc::new(physical_storage),
            relay_executable,
            host_epoch_source: None,
            capture_profile: None,
        }
    }
    /// Select only the original protected registration path. This does not
    /// establish an epoch; every bootstrap invocation checks its declared fields.
    #[must_use]
    pub fn with_host_epoch_source(mut self, source: ProtectedHostEpochSource) -> Self {
        self.host_epoch_source = Some(source);
        self
    }
}

impl NodeHost {
    /// Pin the registered VM's protected checkpoint before native branch work.
    /// The caller independently holds its original native management gate.
    /// # Errors
    /// Unknown provenance, source identity or configured capacity refuses.
    pub fn prepare_branch_control(
        &self,
        sandbox: core::SandboxId,
        vm: core::VmId,
        generation: core::Generation,
        checkpoint: &ResourceId,
        count: usize,
    ) -> Result<Option<crate::NativeBranchControl>, ApplicationError> {
        self.worker
            .prepare_branch_control(sandbox, vm, generation, checkpoint, count, None)
    }

    /// Open a Save transport only for the descriptor approved for the original generation.
    /// # Errors
    /// Unavailable provenance or the original host limits refuse preparation.
    pub fn prepare_checkpoint_save_control(
        &self,
        parent: &impl HostBranchParentIdentity,
        checkpoint: &ResourceId,
        descriptor: [u8; 32],
    ) -> Result<Option<crate::NativeBranchControl>, ApplicationError> {
        self.worker.prepare_checkpoint_save_control(
            parent.sandbox(),
            parent.vm(),
            parent.generation(),
            checkpoint,
            descriptor,
        )
    }

    /// Bind a historical read to both the approved local pin and B's original scope.
    /// # Errors
    /// An unavailable or mismatched original carrier refuses all branch preparation.
    pub fn prepare_historical_branch_control(
        &self,
        parent: &impl HostBranchParentIdentity,
        checkpoint: &ResourceId,
        scope: &ResourceId,
        count: usize,
    ) -> Result<Option<crate::NativeBranchControl>, ApplicationError> {
        self.worker.prepare_branch_control(
            parent.sandbox(),
            parent.vm(),
            parent.generation(),
            checkpoint,
            count,
            Some(scope),
        )
    }

    /// Format the protected VM name shared with the guest boot configuration.
    #[must_use]
    pub fn checkpoint_runtime_id(namespace: &str, vm: core::VmId) -> String {
        format!("vm-{namespace}-{}", vm.0)
    }

    /// Connect only to the VMM selected independently from its original
    /// committed Prepare/Activate receipts. The application retains the exact
    /// native generation's helper gate throughout the exchange.
    ///
    /// # Errors
    /// Refuses an absent, replaced or otherwise unverifiable source process.
    pub fn checkpoint_candidate_control(
        &self,
        carrier: &impl HostBranchParentIdentity,
        source: &sandproof_controller_service::capture::SourceProcessIdentity,
    ) -> Result<crate::NativeBranchControl, ApplicationError> {
        self.worker.checkpoint_candidate_control(
            carrier.sandbox(),
            carrier.vm(),
            carrier.generation(),
            source,
        )
    }

    /// Pause only the source of an already committed and claimed `FreezeVm`.
    /// The service independently binds the full external operation to this
    /// native action and supplies the requirement from the original saved work.
    /// # Errors
    /// Any failure may follow a physical Pause. Keep the original work/VM;
    /// never translate the error into no effect, retry or Stop permission.
    pub fn pause_original(
        &self,
        action: &WorkAction<core::EffectId>,
        request: &sandproof_controller_service::capture::PauseWorkRequest,
        original_source: &sandproof_controller_service::capture::SourceObservationRequirement,
    ) -> Result<HostObservation, Box<dyn std::error::Error>> {
        self.worker.pause_original(
            self.host_epoch_source
                .as_ref()
                .ok_or("missing original protected bootstrap source")?,
            action,
            request,
            original_source,
        )
    }

    /// Stop only the original Unload source after V5 has definitely committed
    /// material adoption and claimed this exact Stop action. This adapter does
    /// not establish that SQL condition or release any physical position.
    /// # Errors
    /// Any error retains the same source/action responsibility, including a
    /// possible signal followed by an unavailable exit observation.
    pub fn stop_unload_source(
        &self,
        action: &WorkAction<core::EffectId>,
        full: &sandproof_controller_service::capture::FullCaptureWorkRequest,
        source: &sandproof_controller_service::capture::SourceObservationRequirement,
    ) -> Result<HostObservation, Box<dyn std::error::Error>> {
        self.worker.stop_capture_source(
            self.host_epoch_source
                .as_ref()
                .ok_or("missing original protected bootstrap source")?,
            action,
            full,
            source,
            false,
        )
    }

    /// Observe the same original Stop without resending a signal. This does
    /// not prove helper drain or authorize Free; original retirement remains
    /// independently required after the Stop receipt is durably accepted.
    /// # Errors
    /// A live, replaced or unobservable original source remains unknown.
    pub fn observe_unload_source_stopped(
        &self,
        action: &WorkAction<core::EffectId>,
        full: &sandproof_controller_service::capture::FullCaptureWorkRequest,
        source: &sandproof_controller_service::capture::SourceObservationRequirement,
    ) -> Result<HostObservation, Box<dyn std::error::Error>> {
        self.worker.stop_capture_source(
            self.host_epoch_source
                .as_ref()
                .ok_or("missing original protected bootstrap source")?,
            action,
            full,
            source,
            true,
        )
    }

    /// Observe the same original Pause without reissuing PATCH or Full.
    /// A current Paused observation does not prove a prior Full worker ended.
    /// # Errors
    /// Running, exited, foreign and unknown sources remain unresolved here;
    /// no cleanup, resource refund or Stop permission follows.
    pub fn observe_pause_original(
        &self,
        action: &WorkAction<core::EffectId>,
        request: &sandproof_controller_service::capture::PauseWorkRequest,
        original_source: &sandproof_controller_service::capture::SourceObservationRequirement,
    ) -> Result<HostObservation, Box<dyn std::error::Error>> {
        self.worker.observe_pause_original(
            self.host_epoch_source
                .as_ref()
                .ok_or("missing original protected bootstrap source")?,
            action,
            request,
            original_source,
        )
    }
}

impl NodeHost {
    /// Assemble the one adapter-held profile from protected server settings and
    /// the ORIGINAL journal epoch. This only reopens an existing layout; it
    /// never creates a new layout or takes settings from an incoming work DTO.
    /// Copy caps do not grant a durable claim, reservation or permission to run.
    /// # Errors
    /// Missing/changed protected source, epoch or layout refuses assembly.
    pub fn with_capture_settings(
        mut self,
        settings: &crate::ProtectedCaptureSettings,
        original: &sandproof_controller_service::capture::HostEpochRequirement,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let provider = self
            .host_epoch_source
            .as_ref()
            .ok_or("missing original protected bootstrap source")?;
        self.capture_profile = Some(Arc::new(crate::linux::ProtectedCaptureProfile::assemble(
            &self.worker,
            provider,
            settings,
            original,
        )?));
        Ok(self)
    }

    /// Propose parameters from the original sealed source and local profile.
    /// The service must persist/check its original plan and budgets before
    /// dispatching any physical Full. This proposal is never a permission.
    /// # Errors
    /// Missing profile, incompatible source or unknown facts remain errors.
    pub fn prepare_full_capture(
        &self,
        pause: &sandproof_controller_service::capture::PauseWorkRequest,
        original: &sandproof_controller_service::capture::SourceObservationRequirement,
        has_frozen_roster: bool,
    ) -> Result<
        sandproof_controller_service::capture::FullCaptureWorkRequest,
        Box<dyn std::error::Error>,
    > {
        self.worker.prepare_full_capture(
            self.host_epoch_source
                .as_ref()
                .ok_or("missing original protected bootstrap source")?,
            self.capture_profile
                .as_ref()
                .ok_or("protected Full profile not assembled")?,
            pause,
            original,
            Some(has_frozen_roster),
        )
    }

    /// Prepare one waiting child for an already claimed original Full.
    /// Save its exact process/job under the original work before any release.
    /// No Full socket is opened by preparation or EOF/cancellation.
    /// # Errors
    /// Preparation failures retain original work/material/process responsibility.
    pub fn prepare_capture_worker(
        &self,
        action: &WorkAction<core::EffectId>,
        request: &sandproof_controller_service::capture::FullCaptureWorkRequest,
        original: &sandproof_controller_service::capture::SourceObservationRequirement,
    ) -> Result<crate::PreparedCaptureWorker, Box<dyn std::error::Error>> {
        self.worker.prepare_capture_worker(
            self.host_epoch_source
                .as_ref()
                .ok_or("missing original protected bootstrap source")?,
            self.capture_profile
                .as_ref()
                .ok_or("protected Full profile not assembled")?,
            action,
            request,
            original,
            &self.relay_executable,
        )
    }
}

impl NodeHost {
    /// Reopen only the original journal's committed material expectation.
    /// This does not consult an old position, launch credential or live VMM.
    /// The journal provider is not implemented yet; this API grants no load,
    /// delete, pin, access or resource-release permission.
    /// # Errors
    /// Missing protected profile, wrong epoch, altered or incomplete bytes
    /// remain errors. No physical lifecycle action or repair follows.
    pub fn observe_committed_capture(
        &self,
        expected: &sandproof_controller_service::capture::CommittedCaptureExpectation,
    ) -> Result<crate::full_snapshot::CheckedStoredCapture, Box<dyn std::error::Error>> {
        crate::linux::observe_committed_capture(
            self.capture_profile
                .as_ref()
                .ok_or("protected Full profile not assembled")?,
            expected,
        )
    }
}

fn restore_action_receipt(
    action: &WorkAction<core::EffectId>,
    observation: Result<HostObservation, Box<dyn std::error::Error>>,
) -> Result<WorkReceipt<HostObservation>, WorkerTransportError> {
    let outcome = match observation {
        Ok(observed) => sandproof_protocol::WorkOutcome::ObservedSuccess(observed),
        Err(error) => {
            project(
                FaultStage::Execute,
                FaultContext::action(action),
                error.as_ref(),
            )
            .emit();
            sandproof_protocol::WorkOutcome::Unknown {
                reason: sandproof_protocol::UnknownReason::ObservationUnavailable,
                last_observation: None,
            }
        }
    };
    let result = Ok(WorkReceipt {
        identity: action.identity.clone(),
        outcome,
    });
    #[cfg(debug_assertions)]
    faults::after_execute(action, &result);
    result
}

fn capture_action_receipt(
    action: &WorkAction<core::EffectId>,
    observation: Result<HostObservation, Box<dyn std::error::Error>>,
) -> Result<WorkReceipt<HostObservation>, WorkerTransportError> {
    let outcome = match observation {
        Ok(value) => sandproof_protocol::WorkOutcome::ObservedSuccess(value),
        Err(error) => {
            project(
                FaultStage::Observe,
                FaultContext::action(action),
                error.as_ref(),
            )
            .emit();
            if matches!(action.command.command(), core::Command::FreezeVm { .. })
                && error
                    .downcast_ref::<crate::linux::PauseNotStarted>()
                    .is_some()
            {
                // Only this live invocation's pre-request failure supplies this
                // fact. Lost replies and post-request errors remain Unknown.
                sandproof_protocol::WorkOutcome::DefinitiveFailure {
                    code: sandproof_protocol::FailureCode::ResourceUnavailable,
                    retryable: true,
                    partial: None,
                }
            } else {
                sandproof_protocol::WorkOutcome::Unknown {
                    reason: sandproof_protocol::UnknownReason::ObservationUnavailable,
                    last_observation: None,
                }
            }
        }
    };
    let result = Ok(WorkReceipt {
        identity: action.identity.clone(),
        outcome,
    });
    // The actual Pause/Commit/Stop has returned. This cut is before the
    // original journal receives the result, never permission to execute it.
    #[cfg(debug_assertions)]
    faults::after_execute(action, &result);
    result
}

impl WorkEvidence for NodeHost {
    type Evidence = HostObservation;
}
impl WorkExecution for NodeHost {
    fn reconfirm_lifecycle_branch_cleanup(
        &self,
        work: &sandproof_controller_service::capture::BranchCleanupWork,
    ) -> Result<
        sandproof_controller_service::application::branching::BranchResumeMemberReceipt,
        ApplicationError,
    > {
        self.worker
            .reconfirm_restore_branch_cleanup(
                self.host_epoch_source
                    .as_ref()
                    .ok_or(ApplicationError::OutcomeUnknown)?,
                self.capture_profile
                    .as_ref()
                    .ok_or(ApplicationError::OutcomeUnknown)?,
                work,
            )
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::Observe,
                    FaultContext::action(work.action()),
                )
            })
    }

    fn exchange_lifecycle_branch_freeze(
        &self,
        slot: &HostSlotContext,
        request: &sandproof_controller_service::capture::BranchFreezeRequest,
        source: &sandproof_controller_service::capture::SourceObservationRequirement,
        observe_only: bool,
    ) -> Result<sandproof_controller_service::capture::BranchFreezeReceipt, ApplicationError> {
        self.worker
            .lifecycle_branch_freeze(
                self.host_epoch_source
                    .as_ref()
                    .ok_or(ApplicationError::OutcomeUnknown)?,
                slot,
                request,
                source,
                observe_only,
            )
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::Observe,
                    FaultContext::slot(slot),
                )
            })
    }

    fn retire_lifecycle_material(
        &self,
        request: &sandproof_controller_service::capture::CaptureMaterialRetirementRequest,
        plan: &[u8],
        permit: &sandproof_controller_service::capture::MaterialRetirementPermit,
    ) -> Result<
        sandproof_controller_service::capture::MaterialRetirementObservation,
        ApplicationError,
    > {
        let profile = self
            .capture_profile
            .as_ref()
            .ok_or(ApplicationError::Invalid)?;
        let observation = self
            .worker
            .retire_material(profile, request, plan, permit)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::Execute,
                    FaultContext::instance(request.sandbox(), None),
                )
            })?;
        // Only an actual completed physical deletion reaches this boundary.
        // The original journal has not received or settled the observation.
        #[cfg(debug_assertions)]
        faults::after_material_delete(request, plan, &observation).map_err(|error| {
            busy(
                error.as_ref(),
                FaultStage::Execute,
                FaultContext::instance(request.sandbox(), None),
            )
        })?;
        Ok(observation)
    }

    fn execute_lifecycle_original_continue(
        &self,
        action: &WorkAction<core::EffectId>,
        work: &sandproof_controller_service::capture::OriginalContinueWorkRequest,
        permit: &sandproof_controller_service::capture::OriginalContinuePermit,
    ) -> Result<WorkReceipt<Self::Evidence>, WorkerTransportError> {
        time_command(action.command.command(), || {
            #[cfg(debug_assertions)]
            faults::before_execute(action);
            restore_action_receipt(
                action,
                self.original_continue_observation(action, work, Some(permit), false),
            )
        })
    }

    fn execute_lifecycle_restore_action(
        &self,
        action: &WorkAction<core::EffectId>,
        work: &sandproof_controller_service::capture::RestoreWorkRequest,
        activation: Option<&sandproof_controller_service::capture::RestoreActivationPermit>,
    ) -> Result<WorkReceipt<Self::Evidence>, WorkerTransportError> {
        time_command(action.command.command(), || {
            #[cfg(debug_assertions)]
            faults::before_execute(action);
            restore_action_receipt(
                action,
                self.restore_action_observation(action, work, activation, false),
            )
        })
    }

    fn execute_lifecycle_capture_action(
        &self,
        action: &WorkAction<core::EffectId>,
        full: &sandproof_controller_service::capture::FullCaptureWorkRequest,
        source: &sandproof_controller_service::capture::SourceObservationRequirement,
        worker: Option<&sandproof_controller_service::capture::CaptureWorkerBinding>,
        committed: Option<&sandproof_controller_service::capture::CommittedCaptureExpectation>,
    ) -> Result<WorkReceipt<Self::Evidence>, WorkerTransportError> {
        time_command(action.command.command(), || {
            #[cfg(debug_assertions)]
            faults::before_execute(action);
            capture_action_receipt(
                action,
                self.capture_action_observation(action, full, source, worker, committed, false),
            )
        })
    }

    fn propose_lifecycle_full(
        &self,
        pause: &sandproof_controller_service::capture::PauseWorkRequest,
        source: &sandproof_controller_service::capture::SourceObservationRequirement,
        has_frozen_roster: bool,
    ) -> Result<sandproof_controller_service::capture::FullCaptureWorkRequest, ApplicationError>
    {
        self.prepare_full_capture(pause, source, has_frozen_roster)
            .map_err(|_| ApplicationError::Busy)
    }

    fn prepare_lifecycle_capture_worker(
        &self,
        action: &WorkAction<core::EffectId>,
        full: &sandproof_controller_service::capture::FullCaptureWorkRequest,
        source: &sandproof_controller_service::capture::SourceObservationRequirement,
    ) -> Result<
        Box<dyn sandproof_controller_service::capture::PreparedFullCapture<Self::Evidence>>,
        ApplicationError,
    > {
        let prepared = self
            .prepare_capture_worker(action, full, source)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::Observe,
                    FaultContext::action(action),
                )
            })?;
        let binding = prepared
            .worker_binding()
            .map_err(|_| ApplicationError::Busy)?;
        let provider = ProtectedHostEpochSource::at(
            self.host_epoch_source
                .as_ref()
                .ok_or(ApplicationError::Busy)?
                .original_path()
                .to_path_buf(),
        )
        .map_err(|_| ApplicationError::Busy)?;
        Ok(Box::new(PreparedNodeCapture {
            worker: Arc::clone(&self.worker),
            _physical_storage: Arc::clone(&self.physical_storage),
            provider,
            profile: Arc::clone(
                self.capture_profile
                    .as_ref()
                    .ok_or(ApplicationError::Busy)?,
            ),
            prepared,
            binding,
        }))
    }

    fn execute(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<WorkReceipt<Self::Evidence>, WorkerTransportError> {
        time_command(action.command.command(), || {
            #[cfg(debug_assertions)]
            faults::before_execute(action);
            let result = self.worker.execute(action);
            #[cfg(debug_assertions)]
            faults::after_execute(action, &result);
            result
        })
    }
}

impl WorkRecovery for NodeHost {
    fn observe_unlaunched_abort(
        &self,
        action: &WorkAction<core::EffectId>,
        permit: &sandproof_controller_service::application::AbortUnlaunchedPermit,
    ) -> Option<WorkReceipt<Self::Evidence>> {
        match self.worker.observe_unlaunched_abort(action, permit) {
            Ok(receipt) => Some(receipt),
            Err(error) => {
                crate::linux::emit_work_fault(
                    FaultStage::Observe,
                    FaultContext::action(action),
                    error.as_ref(),
                );
                None
            }
        }
    }

    fn prepare_lifecycle_material_retirement(
        &self,
        request: &sandproof_controller_service::capture::CaptureMaterialRetirementRequest,
    ) -> Result<Vec<u8>, ApplicationError> {
        let profile = self
            .capture_profile
            .as_ref()
            .ok_or(ApplicationError::Invalid)?;
        self.worker
            .prepare_material_retirement(profile, request)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::Observe,
                    FaultContext::instance(request.sandbox(), None),
                )
            })
    }

    fn observe_lifecycle_capture_request_end(
        &self,
        action: &WorkAction<core::EffectId>,
        full: &sandproof_controller_service::capture::FullCaptureWorkRequest,
        source: &sandproof_controller_service::capture::SourceObservationRequirement,
        worker: &sandproof_controller_service::capture::CaptureWorkerBinding,
    ) -> Option<sandproof_controller_service::capture::CaptureRequestEndObservation> {
        self.worker
            .recover_full_request_end(
                self.host_epoch_source.as_ref()?,
                self.capture_profile.as_ref()?,
                action,
                full,
                source,
                worker,
            )
            .ok()
    }

    fn observe_lifecycle_terminated_capture(
        &self,
        work: &sandproof_controller_service::capture::TerminatedCaptureWorkRequest,
    ) -> Option<sandproof_controller_service::capture::TerminatedCaptureObservation> {
        self.worker
            .observe_terminated_capture(self.host_epoch_source.as_ref()?, work)
            .ok()
    }

    fn observe_lifecycle_original_continue(
        &self,
        action: &WorkAction<core::EffectId>,
        work: &sandproof_controller_service::capture::OriginalContinueWorkRequest,
    ) -> Option<WorkReceipt<Self::Evidence>> {
        self.original_continue_observation(action, work, None, true)
            .ok()
            .map(|observed| WorkReceipt {
                identity: action.identity.clone(),
                outcome: sandproof_protocol::WorkOutcome::ObservedSuccess(observed),
            })
    }

    fn observe_lifecycle_restore_action(
        &self,
        action: &WorkAction<core::EffectId>,
        work: &sandproof_controller_service::capture::RestoreWorkRequest,
    ) -> Option<WorkReceipt<Self::Evidence>> {
        self.restore_action_observation(action, work, None, true)
            .inspect_err(|error| {
                project(
                    FaultStage::Observe,
                    FaultContext::action(action),
                    error.as_ref(),
                )
                .emit();
            })
            .ok()
            .map(|observed| WorkReceipt {
                identity: action.identity.clone(),
                outcome: sandproof_protocol::WorkOutcome::ObservedSuccess(observed),
            })
    }

    fn observe_lifecycle_original_continue_exit(
        &self,
        action: &WorkAction<core::EffectId>,
        work: &sandproof_controller_service::capture::OriginalContinueWorkRequest,
    ) -> Option<sandproof_controller_service::capture::OriginalContinueExitObservation> {
        self.worker
            .observe_original_continue_exit(self.host_epoch_source.as_ref()?, action, work)
            .inspect_err(|error| {
                project(
                    FaultStage::Observe,
                    FaultContext::action(action),
                    error.as_ref(),
                )
                .emit();
            })
            .ok()
            .flatten()
    }

    fn observe_lifecycle_restore_exit(
        &self,
        action: &WorkAction<core::EffectId>,
        work: &sandproof_controller_service::capture::RestoreWorkRequest,
    ) -> Option<sandproof_controller_service::capture::RestoreCandidateExitObservation> {
        self.worker
            .observe_restore_exit(
                self.host_epoch_source.as_ref()?,
                self.capture_profile.as_ref()?,
                action,
                work,
            )
            .inspect_err(|error| {
                project(
                    FaultStage::Observe,
                    FaultContext::action(action),
                    error.as_ref(),
                )
                .emit();
            })
            .ok()
            .flatten()
    }

    fn observe_lifecycle_capture_action(
        &self,
        action: &WorkAction<core::EffectId>,
        full: &sandproof_controller_service::capture::FullCaptureWorkRequest,
        source: &sandproof_controller_service::capture::SourceObservationRequirement,
        worker: Option<&sandproof_controller_service::capture::CaptureWorkerBinding>,
        committed: Option<&sandproof_controller_service::capture::CommittedCaptureExpectation>,
    ) -> Option<WorkReceipt<Self::Evidence>> {
        self.capture_action_observation(action, full, source, worker, committed, true)
            .ok()
            .map(|value| WorkReceipt {
                identity: action.identity.clone(),
                outcome: sandproof_protocol::WorkOutcome::ObservedSuccess(value),
            })
    }

    fn observe_checkpoint_lifecycle_activation(
        &self,
        action: &WorkAction<core::EffectId>,
        assignment: &sandproof_controller_service::application::RestoreSdkAssignment,
    ) -> Option<WorkReceipt<Self::Evidence>> {
        match self
            .worker
            .observe_checkpoint_activation(action, assignment)
        {
            Ok(receipt) => Some(receipt),
            Err(error) => {
                crate::linux::emit_work_fault(
                    FaultStage::Observe,
                    FaultContext::action(action),
                    error.as_ref(),
                );
                None
            }
        }
    }

    fn observe(&self, action: &WorkAction<core::EffectId>) -> Option<WorkReceipt<Self::Evidence>> {
        match self.worker.observe_action(action) {
            Ok(receipt) => Some(receipt),
            Err(error) => {
                crate::linux::emit_work_fault(
                    FaultStage::Observe,
                    FaultContext::action(action),
                    error.as_ref(),
                );
                None
            }
        }
    }

    fn reclaim_incomplete_prepare(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        #[cfg(debug_assertions)]
        if faults::refuse_reclaim(action, "SANDPROOF_TEST_FAIL_RECLAIM_PREPARE_SANDBOX") {
            // Refuse only this sandbox's compensating observation. The
            // original PrepareVm remains unknown; no launch is replayed.
            return Err(ApplicationError::Busy);
        }
        self.worker
            .reclaim_incomplete_prepare(action)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::Reclaim,
                    FaultContext::action(action),
                )
            })
    }

    fn reclaim_incomplete_network(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        self.worker
            .reclaim_incomplete_network(action)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::Reclaim,
                    FaultContext::action(action),
                )
            })
    }

    fn reclaim_incomplete_activation(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        self.worker
            .reclaim_incomplete_activation(action)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::Reclaim,
                    FaultContext::action(action),
                )
            })
    }

    fn reclaim_incomplete_terminal_fence(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        self.worker
            .reclaim_incomplete_terminal_fence(action)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::Reclaim,
                    FaultContext::action(action),
                )
            })
    }

    fn reclaim_incomplete_open_fence(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        self.worker
            .reclaim_incomplete_open_fence(action)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::Reclaim,
                    FaultContext::action(action),
                )
            })
    }

    fn reclaim_incomplete_stop(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        #[cfg(debug_assertions)]
        if faults::refuse_reclaim(action, "SANDPROOF_TEST_FAIL_RECLAIM_STOP_SANDBOX") {
            // Test-only refusal before host I/O. The old stop remains
            // unknown, so another sandbox must still be able to recover.
            return Err(ApplicationError::Busy);
        }
        self.worker
            .reclaim_incomplete_stop(action)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::Reclaim,
                    FaultContext::action(action),
                )
            })
    }

    fn reclaim_incomplete_abort_prepare(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        self.worker
            .reclaim_incomplete_abort_prepare(action)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::Reclaim,
                    FaultContext::action(action),
                )
            })
    }

    fn reclaim_incomplete_cleanup(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        self.worker
            .reclaim_incomplete_cleanup(action)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::Reclaim,
                    FaultContext::action(action),
                )
            })
    }
}

impl HostSlots for NodeHost {
    fn register_checkpoint_save_backing(
        &self,
        context: &HostSlotContext,
    ) -> Result<Option<sandproof_controller_service::HostSaveBacking>, ApplicationError> {
        Ok(self.worker.register_checkpoint_save_backing(context).ok())
    }

    fn release_host_slot_with_save_backing(
        &self,
        context: &HostSlotContext,
    ) -> Result<Option<sandproof_controller_service::HostSaveBacking>, ApplicationError> {
        #[cfg(debug_assertions)]
        faults::before_host_slot_release();
        let backing = self
            .worker
            .release_host_slot_with_save_backing(context)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::ReleaseSlot,
                    FaultContext::slot(context),
                )
            })?;
        #[cfg(debug_assertions)]
        faults::after_host_slot_release();
        Ok(backing)
    }

    fn release_lifecycle_host_slot(
        &self,
        context: &HostSlotContext,
        full: &sandproof_controller_service::capture::FullCaptureWorkRequest,
        source: &sandproof_controller_service::capture::SourceObservationRequirement,
        committed: &sandproof_controller_service::capture::CommittedCaptureExpectation,
    ) -> Result<(), ApplicationError> {
        if committed.work() != full {
            return Err(ApplicationError::Busy);
        }
        let provider = self
            .host_epoch_source
            .as_ref()
            .ok_or(ApplicationError::Busy)?;
        provider
            .observe_original(
                &source.node,
                &source.host_bootstrap,
                self.worker.host_bootstrap_inputs(),
            )
            .map_err(|_| ApplicationError::Busy)?;
        self.observe_committed_capture(committed)
            .map_err(|_| ApplicationError::Busy)?;
        #[cfg(debug_assertions)]
        faults::before_host_slot_release();
        self.worker
            .release_unload_host_slot(context, full, source, committed.seal_action())
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::ReleaseSlot,
                    FaultContext::slot(context),
                )
            })?;
        #[cfg(debug_assertions)]
        faults::after_host_slot_release();
        Ok(())
    }

    fn bind_host_slot(
        &self,
        context: &HostSlotContext,
        allow_install: bool,
    ) -> Result<(), ApplicationError> {
        self.worker
            .bind_host_slot(context, allow_install)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::BindSlot,
                    FaultContext::slot(context),
                )
            })
    }

    fn release_host_slot(&self, context: &HostSlotContext) -> Result<(), ApplicationError> {
        #[cfg(debug_assertions)]
        faults::before_host_slot_release();
        self.worker.release_host_slot(context).map_err(|error| {
            busy(
                error.as_ref(),
                FaultStage::ReleaseSlot,
                FaultContext::slot(context),
            )
        })?;
        #[cfg(debug_assertions)]
        faults::after_host_slot_release();
        Ok(())
    }
}

fn relay_launch_error(
    error: &(dyn std::error::Error + 'static),
    sandbox: core::SandboxId,
    vm: core::VmId,
    generation: core::Generation,
) -> ApplicationError {
    project(
        FaultStage::Relay,
        FaultContext {
            vm: Some(vm.0),
            generation: Some(generation),
            ..FaultContext::instance(sandbox, None)
        },
        error,
    )
    .emit();
    if error
        .downcast_ref::<crate::RouteCapacityExceeded>()
        .is_some()
    {
        ApplicationError::QuotaExceeded
    } else if matches!(
        error.downcast_ref::<sandbox_runtime::RuntimeError>(),
        Some(sandbox_runtime::RuntimeError::HelperGateBusy)
    ) {
        ApplicationError::DataGateBusy
    } else {
        ApplicationError::Busy
    }
}

impl DataRelay for NodeHost {
    fn acquire_checkpoint_gate(
        &self,
        sandbox: core::SandboxId,
        vm: core::VmId,
        generation: core::Generation,
    ) -> Result<Option<std::fs::File>, ApplicationError> {
        self.worker
            .acquire_checkpoint_gate(sandbox, vm, generation)
            .map(Some)
            .map_err(|error| {
                if matches!(
                    error.downcast_ref::<sandbox_runtime::RuntimeError>(),
                    Some(sandbox_runtime::RuntimeError::HelperGateBusy)
                ) {
                    ApplicationError::DataGateBusy
                } else {
                    ApplicationError::Busy
                }
            })
    }

    fn acquire_data_gate(
        &self,
        sandbox: core::SandboxId,
        vm: core::VmId,
        generation: core::Generation,
    ) -> Result<Option<std::fs::File>, ApplicationError> {
        self.worker
            .acquire_data_gate(sandbox, vm, generation)
            .map(Some)
            .map_err(|error| {
                project(
                    FaultStage::DataGate,
                    FaultContext {
                        vm: Some(vm.0),
                        generation: Some(generation),
                        ..FaultContext::instance(sandbox, None)
                    },
                    error.as_ref(),
                )
                .emit();
                if matches!(
                    error.downcast_ref::<sandbox_runtime::RuntimeError>(),
                    Some(sandbox_runtime::RuntimeError::HelperGateBusy)
                ) {
                    ApplicationError::DataGateBusy
                } else {
                    ApplicationError::Busy
                }
            })
    }

    fn spawn_data_relay(
        &self,
        sandbox: core::SandboxId,
        vm: core::VmId,
        generation: core::Generation,
        control: bool,
    ) -> Result<std::process::Child, ApplicationError> {
        self.worker
            .spawn_data_relay(sandbox, vm, generation, control, &self.relay_executable)
            .map_err(|error| relay_launch_error(error.as_ref(), sandbox, vm, generation))
    }

    fn spawn_branch_data_relay(
        &self,
        sandbox: core::SandboxId,
        vm: core::VmId,
        generation: core::Generation,
        port: BranchRelayPort,
        control: bool,
    ) -> Result<std::process::Child, ApplicationError> {
        self.worker
            .spawn_branch_data_relay(
                sandbox,
                vm,
                generation,
                port,
                control,
                &self.relay_executable,
            )
            .map_err(|error| relay_launch_error(error.as_ref(), sandbox, vm, generation))
    }

    fn branch_data_gate_drained(
        &self,
        sandbox: core::SandboxId,
        vm: core::VmId,
        generation: core::Generation,
        port: BranchRelayPort,
    ) -> Result<bool, ApplicationError> {
        self.worker
            .branch_data_gate_drained(sandbox, vm, generation, port)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::DataGate,
                    FaultContext {
                        vm: Some(vm.0),
                        generation: Some(generation),
                        ..FaultContext::instance(sandbox, None)
                    },
                )
            })
    }

    fn restore_original_data_drained(
        &self,
        context: &HostSlotContext,
    ) -> Result<bool, ApplicationError> {
        self.worker
            .restore_original_data_drained(context)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::DataGate,
                    FaultContext::slot(context),
                )
            })
    }

    fn data_gate_drained(&self, context: &HostSlotContext) -> Result<bool, ApplicationError> {
        self.worker.data_gate_drained(context).map_err(|error| {
            busy(
                error.as_ref(),
                FaultStage::DataGate,
                FaultContext::slot(context),
            )
        })
    }
}

impl HostCapacity for NodeHost {
    fn observe_host_epoch(
        &self,
        requirement: &sandproof_controller_service::capture::HostEpochRequirement,
    ) -> Result<sandproof_controller_service::capture::HostEpochObservation, WorkerTransportError>
    {
        let result = self
            .host_epoch_source
            .as_ref()
            .ok_or(sandbox_runtime::RuntimeError::InvalidConfiguration(
                "protected bootstrap source missing",
            ))
            .and_then(|source| source.observe(requirement, self.worker.host_bootstrap_inputs()));
        result.map_err(|error| {
            project(FaultStage::Observe, FaultContext::default(), &error).emit();
            WorkerTransportError::ConnectionLost
        })
    }
    fn observe_lifecycle_source(
        &self,
        requirement: &sandproof_controller_service::capture::SourceObservationRequirement,
    ) -> Result<sandproof_controller_service::capture::RawSourceObservation, WorkerTransportError>
    {
        crate::source_observation::observe(
            &self.worker,
            self.host_epoch_source.as_ref(),
            requirement,
        )
        .map_err(|error| {
            project(FaultStage::Observe, FaultContext::default(), error.as_ref()).emit();
            WorkerTransportError::ConnectionLost
        })
    }
    fn available_compute(&self) -> Result<(u64, u64), ApplicationError> {
        crate::host_capacity::available_compute().map_err(|error| {
            busy(
                error.as_ref(),
                FaultStage::PhysicalStorage,
                FaultContext::default(),
            )
        })
    }
    fn available_disk_bytes(&self) -> Result<u64, ApplicationError> {
        self.worker.available_disk_bytes().map_err(|error| {
            busy(
                error.as_ref(),
                FaultStage::DiskCapacity,
                FaultContext::default(),
            )
        })
    }

    fn lifecycle_capture_space(
        &self,
        profile: &sandproof_controller_service::physical_storage::PhysicalStorageProfile,
        pool: &sandproof_controller_service::physical_storage::PhysicalPool,
    ) -> Result<sandproof_controller_service::physical_storage::CaptureSpace, ApplicationError>
    {
        self.physical_storage
            .capture_space(profile, pool)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::PhysicalStorage,
                    FaultContext::default(),
                )
            })
    }

    fn validate_physical_storage(
        &self,
        profile: &sandproof_controller_service::physical_storage::PhysicalStorageProfile,
        pool: &sandproof_controller_service::physical_storage::PhysicalPool,
    ) -> Result<(), ApplicationError> {
        self.physical_storage
            .validate_admission(profile, pool)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::PhysicalStorage,
                    FaultContext::default(),
                )
            })
    }

    fn public_ipv4_ready(&self) -> Result<bool, ApplicationError> {
        std::fs::read_to_string("/proc/sys/net/ipv4/ip_forward")
            .map(|value| value.trim() == "1")
            .map_err(|error| busy(&error, FaultStage::PublicIpv4, FaultContext::default()))
    }
}

impl LaunchConfiguration for NodeHost {
    fn put_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        token: &str,
    ) -> Result<(), ApplicationError> {
        self.worker
            .put_secret(sandbox, generation, token)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::PutCredential,
                    FaultContext::instance(sandbox, None),
                )
            })
    }

    fn has_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
    ) -> Result<bool, ApplicationError> {
        self.worker
            .has_secret(sandbox, generation)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::CheckCredential,
                    FaultContext::instance(sandbox, None),
                )
            })
    }

    fn token_for(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
    ) -> Result<String, ApplicationError> {
        self.worker.token_for(sandbox, generation).map_err(|error| {
            busy(
                error.as_ref(),
                FaultStage::ReadCredential,
                FaultContext::instance(sandbox, None),
            )
        })
    }

    fn put_launch_config(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        token: &str,
        env_vars: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), ApplicationError> {
        self.worker
            .put_launch_secret(sandbox, generation, token, env_vars)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::PutCredential,
                    FaultContext::instance(sandbox, None),
                )
            })
    }

    fn has_launch_config(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        env_vars: &std::collections::BTreeMap<String, String>,
    ) -> Result<bool, ApplicationError> {
        self.worker
            .has_launch_secret(sandbox, generation, env_vars)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::CheckCredential,
                    FaultContext::instance(sandbox, None),
                )
            })
    }

    fn put_bound_launch_config(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        token: &str,
        options: &CreateOptions,
    ) -> Result<(), ApplicationError> {
        self.worker
            .put_bound_launch_secret(sandbox, generation, token, options)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::PutCredential,
                    FaultContext::instance(sandbox, None),
                )
            })
    }

    fn has_bound_launch_config(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        options: &CreateOptions,
    ) -> Result<bool, ApplicationError> {
        self.worker
            .has_bound_launch_secret(sandbox, generation, options)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::CheckCredential,
                    FaultContext::instance(sandbox, None),
                )
            })
    }

    fn put_lifecycle_launch_config(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        token: &str,
        options: &CreateOptions,
        target: &sandproof_controller_service::application::LifecycleLaunchTarget,
    ) -> Result<(), ApplicationError> {
        self.worker
            .put_lifecycle_launch_secret(sandbox, generation, token, options, target)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::PutCredential,
                    FaultContext::instance(sandbox, None),
                )
            })
    }

    fn has_lifecycle_launch_config(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        options: &CreateOptions,
        target: &sandproof_controller_service::application::LifecycleLaunchTarget,
    ) -> Result<bool, ApplicationError> {
        self.worker
            .has_lifecycle_launch_secret(sandbox, generation, options, target)
            .map_err(|error| {
                busy(
                    error.as_ref(),
                    FaultStage::CheckCredential,
                    FaultContext::instance(sandbox, None),
                )
            })
    }
}

impl TemplateArtifacts for NodeHost {
    fn validate_template(&self, template: &TemplateBinding) -> Result<(), ApplicationError> {
        self.worker.validate_template(template).map_err(|error| {
            busy(
                error.as_ref(),
                FaultStage::TemplateValidation,
                FaultContext::default(),
            )
        })
    }

    fn cache_candidate_verification(
        &self,
        template: &TemplateBinding,
        verification: &CandidateVerification,
    ) {
        self.worker
            .cache_candidate_verification(template, verification);
    }
}

// This owner retains the original host lease/profile and the SAME closed child
// across the SQL commit callback. Dropping it drops only that owned child;
// the durable witness, Full reservation and source responsibilities remain.
struct PreparedNodeCapture {
    worker: Arc<LinuxWorker>,
    _physical_storage: Arc<PhysicalProfileLease>,
    provider: ProtectedHostEpochSource,
    profile: Arc<crate::linux::ProtectedCaptureProfile>,
    prepared: crate::PreparedCaptureWorker,
    binding: sandproof_controller_service::capture::CaptureWorkerBinding,
}
impl sandproof_controller_service::capture::PreparedFullCapture<HostObservation>
    for PreparedNodeCapture
{
    fn binding(&self) -> sandproof_controller_service::capture::CaptureWorkerBinding {
        self.binding.clone()
    }

    fn release(
        self: Box<Self>,
        permit: sandproof_controller_service::capture::FullCaptureLaunchPermit,
    ) -> sandproof_controller_service::capture::FullCaptureResult<HostObservation> {
        #[cfg(debug_assertions)]
        {
            let selected: Result<bool, Box<dyn std::error::Error>> = (|| {
                let Some(gate) = faults::CaptureCancelGate::configured(permit.action())? else {
                    return Ok(false);
                };
                self.prepared.require_launch_permit(&permit)?;
                gate.wait(&permit)?;
                Ok(true)
            })();
            if !matches!(selected, Ok(false)) {
                if let Err(error) = selected {
                    project(
                        FaultStage::Observe,
                        FaultContext::action(permit.action()),
                        error.as_ref(),
                    )
                    .emit();
                }
                // Close only this original Ready child's release pipe. Its
                // own durable NoRequest and actual exit must be observed by
                // the original service; this result asserts neither fact.
                self.prepared.cancel();
                return sandproof_controller_service::capture::FullCaptureResult::UnknownCapture;
            }
        }
        #[cfg(debug_assertions)]
        faults::before_execute(permit.action());
        #[cfg(debug_assertions)]
        let original_action = permit.action().clone();
        let command = step_timing_enabled().then(|| permit.action().command.command().clone());
        let started = command.as_ref().map(|_| Instant::now());
        let result = self.worker.execute_prepared_full_capture(
            &self.provider,
            &self.profile,
            self.prepared,
            permit,
        );
        if let (Some(command), Some(started)) = (command.as_ref(), started) {
            let elapsed_ms = started.elapsed().as_secs_f64() * 1_000.0;
            eprintln!(
                "[sandproof-step-timing] cmd={} elapsed_ms={elapsed_ms:.3}",
                command_variant_name(command),
            );
        }
        #[cfg(debug_assertions)]
        if let sandproof_controller_service::capture::FullCaptureResult::Captured(receipt) = &result
        {
            // Actual bundle readback and original worker completion already
            // happened; V5 has not received/adopted this receipt yet.
            faults::after_execute(&original_action, &Ok(receipt.clone()));
        }
        result
    }
}

impl NodeHost {
    fn capture_action_observation(
        &self,
        action: &WorkAction<core::EffectId>,
        full: &sandproof_controller_service::capture::FullCaptureWorkRequest,
        source: &sandproof_controller_service::capture::SourceObservationRequirement,
        worker: Option<&sandproof_controller_service::capture::CaptureWorkerBinding>,
        committed: Option<&sandproof_controller_service::capture::CommittedCaptureExpectation>,
        observe_only: bool,
    ) -> Result<HostObservation, Box<dyn std::error::Error>> {
        match action.command.command() {
            core::Command::FreezeVm { .. } => {
                if observe_only {
                    self.observe_pause_original(action, &full.pause, source)
                } else {
                    self.pause_original(action, &full.pause, source)
                }
            }
            core::Command::SealSnapshot { .. } if observe_only => {
                self.worker.recover_completed_full(
                    self.host_epoch_source
                        .as_ref()
                        .ok_or("missing original protected bootstrap source")?,
                    self.capture_profile
                        .as_ref()
                        .ok_or("protected Full profile not assembled")?,
                    action,
                    full,
                    source,
                    worker.ok_or("missing original persisted Full worker")?,
                )
            }
            core::Command::CommitSnapshot { .. } => self.worker.observe_capture_commit(
                self.host_epoch_source
                    .as_ref()
                    .ok_or("missing original protected bootstrap source")?,
                self.capture_profile
                    .as_ref()
                    .ok_or("protected Full profile not assembled")?,
                action,
                full,
                source,
                committed.ok_or("missing durable original Seal expectation")?,
            ),
            core::Command::StopVm { .. } => {
                if observe_only {
                    self.observe_unload_source_stopped(action, full, source)
                } else {
                    self.stop_unload_source(action, full, source)
                }
            }
            core::Command::CleanupVm { .. } | core::Command::CleanupSlot { .. } => {
                let expected = committed.ok_or("missing original adopted capture expectation")?;
                if expected.work() != full {
                    return Err("Unload cleanup differs from original saved Full".into());
                }
                self.worker.cleanup_capture_source(
                    self.host_epoch_source
                        .as_ref()
                        .ok_or("missing protected bootstrap source")?,
                    self.capture_profile
                        .as_ref()
                        .ok_or("protected Full profile not assembled")?,
                    action,
                    source,
                    expected,
                    observe_only,
                )
            }
            // A gate-exited helper or existing bundle cannot establish that an
            // interrupted Firecracker Full writer ended. Never redispatch Full.
            _ => Err("capture action has no confirmed physical observation".into()),
        }
    }
}

impl NodeHost {
    fn original_continue_observation(
        &self,
        action: &WorkAction<core::EffectId>,
        work: &sandproof_controller_service::capture::OriginalContinueWorkRequest,
        permit: Option<&sandproof_controller_service::capture::OriginalContinuePermit>,
        observe_only: bool,
    ) -> Result<HostObservation, Box<dyn std::error::Error>> {
        self.worker.original_continue_action(
            self.host_epoch_source
                .as_ref()
                .ok_or("missing protected original-continuation bootstrap")?,
            action,
            work,
            permit,
            observe_only,
        )
    }

    fn restore_action_observation(
        &self,
        action: &WorkAction<core::EffectId>,
        work: &sandproof_controller_service::capture::RestoreWorkRequest,
        activation: Option<&sandproof_controller_service::capture::RestoreActivationPermit>,
        observe_only: bool,
    ) -> Result<HostObservation, Box<dyn std::error::Error>> {
        self.worker.restore_action(
            self.host_epoch_source
                .as_ref()
                .ok_or("missing protected restore bootstrap")?,
            self.capture_profile
                .as_ref()
                .ok_or("missing protected restore profile")?,
            action,
            work,
            activation,
            observe_only,
        )
    }
}

#[cfg(test)]
#[path = "adapter/restore_receipt_tests.rs"]
mod restore_receipt_tests;

#[cfg(test)]
#[path = "adapter/capture_receipt_tests.rs"]
mod capture_receipt_tests;

#[cfg(test)]
#[path = "adapter/fault_matrix_tests.rs"]
mod fault_matrix_tests;
