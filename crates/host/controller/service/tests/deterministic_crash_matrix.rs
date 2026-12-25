//! Deterministic crash-injection matrix covering all 12 `core::Command`
//! variants (`BeforeCommand` / `AfterCommand`) plus the two `host_slot`
//! release boundaries (`AfterBeginRelease` / `BeforeConfirmRelease`) with
//! real `SQLite` close/reopen and cold-start inventory contract checks.
#[allow(
    dead_code,
    reason = "shared original application fixture serves several executables"
)]
#[path = "support/lifecycle_application.rs"]
mod local;

use local::fixture::{State, TestClock, TestEpoch, TestHost};
use sandbox_controller_core::{self as core, maintenance::slots::HostSlotPhase};
use sandproof_controller_service::{
    ControllerJournal, HostEvidence, HostSlotContext, NeverCrash, WorkerTransportError,
    application::{
        ApplicationConfig, ApplicationError, Clock, ControllerApplication, DataRelay, HostCapacity,
        HostSlots, LaunchConfiguration, TemplateArtifacts, WorkEvidence, WorkExecution,
        WorkRecovery, host_slot_requires_launch_options,
    },
    capture::{
        CaptureRequestEndObservation, CaptureRequestEndOutcome, CaptureWorkerBinding,
        CommittedCaptureExpectation, FullCaptureLaunchPermit, FullCaptureResult,
        FullCaptureWorkRequest, OriginalContinueExitObservation, OriginalContinueWorkRequest,
        PauseWorkRequest, PreparedFullCapture, RawSourceObservation,
        RestoreCandidateExitObservation, RestoreWorkRequest, SourceObservationRequirement,
        SourceProcessIdentity,
    },
    physical_storage::{PhysicalPool, PhysicalStorageProfile},
    template_registry::CandidateVerification,
    templates::TemplateBinding,
};
use sandproof_protocol::{
    ResourceEvidence, ResourceRef, WorkAction, WorkOutcome, WorkReceipt,
    lifecycle::{
        AcceptedLifecycleIntent, ContentDigest, ExpectedSession, LifecycleOperation,
        VmCompatibility, WritableDrive,
    },
};
use std::{
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicI64},
};

const PAYLOAD: &[u8] = b"verinest-deterministic-crash-matrix-payload-v1";
const MANIFEST_DIGEST: [u8; 32] = [88; 32];
const NAMESPACE: &str = "0123456789abcdef";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommandCut {
    OpenFence,
    PrepareVm,
    ConfigureNetwork,
    ApplyFilePolicy,
    ActivateVm,
    FreezeVm,
    SealSnapshot,
    CommitSnapshot,
    PostCommitStopVm,
    PostCommitCleanupVm,
    PostCommitCleanupSlot,
    AbortPrepare,
    TerminalFence,
    TerminalStopVm,
    TerminalCleanupVm,
    TerminalCleanupSlot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CutPoint {
    BeforeCommand(CommandCut),
    AfterCommand(CommandCut),
    HostSlotAfterBeginRelease,
    HostSlotBeforeConfirmRelease,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct MatrixEvidence {
    resource: ResourceRef,
    command: core::Command,
    source: Option<SourceProcessIdentity>,
}

impl ResourceEvidence for MatrixEvidence {
    fn resource(&self) -> &ResourceRef {
        &self.resource
    }
}

impl HostEvidence for MatrixEvidence {
    fn validates(&self, command: &core::Command) -> bool {
        &self.command == command
    }

    fn source_process_identity(
        &self,
        command: &core::Command,
        resource: &ResourceRef,
    ) -> Option<SourceProcessIdentity> {
        (self.command == *command
            && self.resource == *resource
            && matches!(
                command,
                core::Command::PrepareVm { .. } | core::Command::ActivateVm { .. }
            ))
        .then(|| self.source.clone())
        .flatten()
    }

    fn capture_manifest_digest(&self, command: &core::Command) -> Option<ContentDigest> {
        (self.command == *command
            && matches!(
                command,
                core::Command::SealSnapshot { .. } | core::Command::CommitSnapshot { .. }
            ))
        .then_some(ContentDigest::from_sha256(MANIFEST_DIGEST))
    }

    fn capture_material_bytes(&self, command: &core::Command) -> Option<u64> {
        self.capture_manifest_digest(command)
            .map(|_| PAYLOAD.len() as u64)
    }
}

#[derive(Default)]
#[allow(clippy::struct_excessive_bools, reason = "physical simulation flags")]
struct MatrixState {
    active_cut: Option<CutPoint>,
    cut_fired: bool,
    physical_open_fence: bool,
    physical_terminal_fence: bool,
    physical_prepared: bool,
    physical_networked: bool,
    physical_file_policy: bool,
    physical_activated: bool,
    physical_frozen: bool,
    physical_sealed: bool,
    physical_committed: bool,
    physical_vm_stopped: bool,
    physical_abort_prepared: bool,
    reclaimed_aborted_prepare: bool,
    physical_vm_cleaned: bool,
    physical_slot_closed: bool,
    physical_slot_phase: Option<HostSlotPhase>,
    fail_prepare_for_abort: bool,
    user_payload_bytes: Vec<u8>,
    sealed_payload_bytes: Option<Vec<u8>>,
    committed_payload_bytes: Option<Vec<u8>>,
}

impl MatrixState {
    fn new(cut: CutPoint) -> Self {
        Self {
            active_cut: Some(cut),
            user_payload_bytes: PAYLOAD.to_vec(),
            ..Self::default()
        }
    }

    fn take_before(&mut self, cut: CommandCut) -> bool {
        if self.active_cut == Some(CutPoint::BeforeCommand(cut)) {
            self.active_cut = None;
            self.cut_fired = true;
            true
        } else {
            false
        }
    }

    fn take_after(&mut self, cut: CommandCut) -> bool {
        if self.active_cut == Some(CutPoint::AfterCommand(cut)) {
            self.active_cut = None;
            self.cut_fired = true;
            true
        } else {
            false
        }
    }

    fn take_slot_cut(&mut self, cut: CutPoint) -> bool {
        if self.active_cut == Some(cut) {
            self.active_cut = None;
            self.cut_fired = true;
            true
        } else {
            false
        }
    }

    fn mark_command_executed(&mut self, command: &core::Command) {
        match command {
            core::Command::InstallFence {
                terminal: false, ..
            } => self.physical_open_fence = true,
            core::Command::InstallFence { terminal: true, .. } => {
                self.physical_terminal_fence = true;
            }
            core::Command::PrepareVm { .. } => self.physical_prepared = true,
            core::Command::ConfigureNetwork { .. } => self.physical_networked = true,
            core::Command::ApplyFilePolicy { .. } => self.physical_file_policy = true,
            core::Command::ActivateVm { .. } => self.physical_activated = true,
            core::Command::FreezeVm { .. } => self.physical_frozen = true,
            core::Command::SealSnapshot { .. } => {
                self.physical_sealed = true;
                self.sealed_payload_bytes = Some(self.user_payload_bytes.clone());
            }
            core::Command::CommitSnapshot { .. } => {
                self.physical_committed = true;
                self.committed_payload_bytes = self.sealed_payload_bytes.clone();
            }
            core::Command::StopVm { .. } => self.physical_vm_stopped = true,
            core::Command::AbortPrepare { .. } => self.physical_abort_prepared = true,
            core::Command::CleanupVm { .. } => self.physical_vm_cleaned = true,
            core::Command::CleanupSlot { .. } => self.physical_slot_closed = true,
        }
    }

    fn is_command_observed(&self, command: &core::Command) -> bool {
        match command {
            core::Command::InstallFence {
                terminal: false, ..
            } => self.physical_open_fence,
            core::Command::InstallFence { terminal: true, .. } => self.physical_terminal_fence,
            core::Command::PrepareVm { .. } => self.physical_prepared,
            core::Command::ConfigureNetwork {
                policy: core::NetworkPolicy::DenyAll,
                ..
            } => self.physical_prepared || self.physical_networked,
            core::Command::ConfigureNetwork {
                policy: core::NetworkPolicy::Ipv4 { .. } | core::NetworkPolicy::StaticAllowlist(_),
                ..
            } => self.physical_networked,
            core::Command::ApplyFilePolicy { .. } => {
                self.physical_prepared || self.physical_file_policy
            }
            core::Command::ActivateVm { .. } => self.physical_activated,
            core::Command::FreezeVm { .. } => self.physical_frozen,
            core::Command::SealSnapshot { .. } => self.physical_sealed,
            core::Command::CommitSnapshot { .. } => self.physical_committed,
            core::Command::StopVm { .. } => self.physical_vm_stopped,
            core::Command::AbortPrepare { .. } => self.physical_abort_prepared,
            core::Command::CleanupVm { .. } => self.physical_vm_cleaned,
            core::Command::CleanupSlot { .. } => self.physical_slot_closed,
        }
    }
}

fn classify_generic_command(command: &core::Command, terminal_phase: bool) -> CommandCut {
    match command {
        core::Command::InstallFence {
            terminal: false, ..
        } => CommandCut::OpenFence,
        core::Command::InstallFence { terminal: true, .. } => CommandCut::TerminalFence,
        core::Command::PrepareVm { .. } => CommandCut::PrepareVm,
        core::Command::ConfigureNetwork { .. } => CommandCut::ConfigureNetwork,
        core::Command::ApplyFilePolicy { .. } => CommandCut::ApplyFilePolicy,
        core::Command::ActivateVm { .. } => CommandCut::ActivateVm,
        core::Command::FreezeVm { .. } => CommandCut::FreezeVm,
        core::Command::SealSnapshot { .. } => CommandCut::SealSnapshot,
        core::Command::CommitSnapshot { .. } => CommandCut::CommitSnapshot,
        core::Command::AbortPrepare { .. } => CommandCut::AbortPrepare,
        core::Command::StopVm { .. } => {
            if terminal_phase {
                CommandCut::TerminalStopVm
            } else {
                CommandCut::PostCommitStopVm
            }
        }
        core::Command::CleanupVm { .. } => {
            if terminal_phase {
                CommandCut::TerminalCleanupVm
            } else {
                CommandCut::PostCommitCleanupVm
            }
        }
        core::Command::CleanupSlot { .. } => {
            if terminal_phase {
                CommandCut::TerminalCleanupSlot
            } else {
                CommandCut::PostCommitCleanupSlot
            }
        }
    }
}

struct MatrixPreparedCapture {
    action: WorkAction<core::EffectId>,
    binding: CaptureWorkerBinding,
    matrix: Arc<Mutex<MatrixState>>,
}

impl PreparedFullCapture<MatrixEvidence> for MatrixPreparedCapture {
    fn binding(&self) -> CaptureWorkerBinding {
        self.binding.clone()
    }

    fn release(
        self: Box<Self>,
        _permit: FullCaptureLaunchPermit,
    ) -> FullCaptureResult<MatrixEvidence> {
        let mut st = self.matrix.lock().unwrap();
        if st.take_before(CommandCut::SealSnapshot) {
            return FullCaptureResult::UnknownCapture;
        }
        st.mark_command_executed(self.action.command.command());
        if st.take_after(CommandCut::SealSnapshot) {
            return FullCaptureResult::UnknownCapture;
        }
        FullCaptureResult::Captured(MatrixHost::receipt(&self.action, None))
    }
}

struct MatrixHost {
    base: TestHost,
    matrix: Arc<Mutex<MatrixState>>,
    terminal_mode: bool,
}

impl MatrixHost {
    fn receipt(
        action: &WorkAction<core::EffectId>,
        source: Option<SourceProcessIdentity>,
    ) -> WorkReceipt<MatrixEvidence> {
        WorkReceipt {
            identity: action.identity.clone(),
            outcome: WorkOutcome::ObservedSuccess(MatrixEvidence {
                resource: action.identity.resource.clone(),
                command: action.command.command().clone(),
                source,
            }),
        }
    }
}

impl WorkEvidence for MatrixHost {
    type Evidence = MatrixEvidence;
}

impl WorkExecution for MatrixHost {
    fn propose_lifecycle_full(
        &self,
        pause: &PauseWorkRequest,
        source: &SourceObservationRequirement,
        has_frozen_roster: bool,
    ) -> Result<FullCaptureWorkRequest, ApplicationError> {
        self.base
            .propose_lifecycle_full(pause, source, has_frozen_roster)
    }

    fn prepare_lifecycle_capture_worker(
        &self,
        action: &WorkAction<core::EffectId>,
        _full: &FullCaptureWorkRequest,
        _source: &SourceObservationRequirement,
    ) -> Result<Box<dyn PreparedFullCapture<Self::Evidence>>, ApplicationError> {
        let binding = CaptureWorkerBinding::new(
            SourceProcessIdentity {
                pid: 2235,
                start_time_ticks: 6679,
                boot_id: "fixture-boot".into(),
            },
            ContentDigest::from_sha256([5; 32]),
        )
        .map_err(|_| ApplicationError::Busy)?;
        Ok(Box::new(MatrixPreparedCapture {
            action: action.clone(),
            binding,
            matrix: Arc::clone(&self.matrix),
        }))
    }

    fn execute_lifecycle_capture_action(
        &self,
        action: &WorkAction<core::EffectId>,
        _full: &FullCaptureWorkRequest,
        _source: &SourceObservationRequirement,
        _worker: Option<&CaptureWorkerBinding>,
        committed: Option<&CommittedCaptureExpectation>,
    ) -> Result<WorkReceipt<Self::Evidence>, WorkerTransportError> {
        let cut = classify_generic_command(action.command.command(), false);
        let mut st = self.matrix.lock().unwrap();
        if matches!(
            action.command.command(),
            core::Command::StopVm { .. }
                | core::Command::CleanupVm { .. }
                | core::Command::CleanupSlot { .. }
        ) && committed.is_none()
        {
            return Err(WorkerTransportError::ConnectionLost);
        }
        if st.take_before(cut) {
            return Err(WorkerTransportError::ConnectionLost);
        }
        st.mark_command_executed(action.command.command());
        if st.take_after(cut) {
            return Err(WorkerTransportError::ReplyLost);
        }
        Ok(Self::receipt(action, None))
    }

    fn execute(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<WorkReceipt<Self::Evidence>, WorkerTransportError> {
        let cut = classify_generic_command(action.command.command(), self.terminal_mode);
        let mut st = self.matrix.lock().unwrap();
        if st.fail_prepare_for_abort
            && matches!(action.command.command(), core::Command::PrepareVm { .. })
        {
            st.fail_prepare_for_abort = false;
            return Ok(WorkReceipt {
                identity: action.identity.clone(),
                outcome: WorkOutcome::DefinitiveFailure {
                    code: sandproof_protocol::FailureCode::PolicyRejected,
                    retryable: false,
                    partial: None,
                },
            });
        }
        if st.take_before(cut) {
            return Err(WorkerTransportError::ConnectionLost);
        }
        st.mark_command_executed(action.command.command());
        if st.take_after(cut) {
            return Err(WorkerTransportError::ReplyLost);
        }
        drop(st);
        let source = self.base.0.lock().unwrap().source.clone();
        Ok(Self::receipt(action, source))
    }
}

impl WorkRecovery for MatrixHost {
    fn observe_lifecycle_original_continue_exit(
        &self,
        action: &WorkAction<core::EffectId>,
        work: &OriginalContinueWorkRequest,
    ) -> Option<OriginalContinueExitObservation> {
        self.base
            .observe_lifecycle_original_continue_exit(action, work)
    }

    fn observe_lifecycle_restore_exit(
        &self,
        action: &WorkAction<core::EffectId>,
        work: &RestoreWorkRequest,
    ) -> Option<RestoreCandidateExitObservation> {
        self.base.observe_lifecycle_restore_exit(action, work)
    }

    fn observe_lifecycle_capture_request_end(
        &self,
        action: &WorkAction<core::EffectId>,
        full: &FullCaptureWorkRequest,
        source: &SourceObservationRequirement,
        worker: &CaptureWorkerBinding,
    ) -> Option<CaptureRequestEndObservation> {
        if !self.matrix.lock().unwrap().physical_sealed {
            return None;
        }
        Some(CaptureRequestEndObservation {
            action: action.clone(),
            full_work_binding: full.binding_digest().ok()?,
            worker: worker.clone(),
            source: source.source.clone(),
            outcome: CaptureRequestEndOutcome::Returned { http_status: 204 },
        })
    }

    fn observe_lifecycle_capture_action(
        &self,
        action: &WorkAction<core::EffectId>,
        _full: &FullCaptureWorkRequest,
        _source: &SourceObservationRequirement,
        _worker: Option<&CaptureWorkerBinding>,
        committed: Option<&CommittedCaptureExpectation>,
    ) -> Option<WorkReceipt<Self::Evidence>> {
        let st = self.matrix.lock().unwrap();
        let command = action.command.command();
        if matches!(
            command,
            core::Command::StopVm { .. }
                | core::Command::CleanupVm { .. }
                | core::Command::CleanupSlot { .. }
        ) && committed.is_none()
        {
            return None;
        }
        st.is_command_observed(command)
            .then(|| Self::receipt(action, None))
    }

    fn observe(&self, action: &WorkAction<core::EffectId>) -> Option<WorkReceipt<Self::Evidence>> {
        let st = self.matrix.lock().unwrap();
        let command = action.command.command();
        if matches!(command, core::Command::PrepareVm { .. })
            && !st.physical_prepared
            && st.reclaimed_aborted_prepare
        {
            return Some(WorkReceipt {
                identity: action.identity.clone(),
                outcome: WorkOutcome::DefinitiveFailure {
                    code: sandproof_protocol::FailureCode::PolicyRejected,
                    retryable: false,
                    partial: None,
                },
            });
        }
        st.is_command_observed(command).then(|| {
            let source = self.base.0.lock().unwrap().source.clone();
            Self::receipt(action, source)
        })
    }

    fn reclaim_incomplete_open_fence(
        &self,
        _action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        self.matrix.lock().unwrap().physical_open_fence = true;
        Ok(())
    }

    fn reclaim_incomplete_prepare(
        &self,
        _action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        let mut st = self.matrix.lock().unwrap();
        if !st.physical_prepared {
            st.reclaimed_aborted_prepare = true;
            st.physical_abort_prepared = true;
            st.physical_vm_cleaned = true;
            st.physical_slot_closed = true;
        }
        Ok(())
    }

    fn reclaim_incomplete_network(
        &self,
        _action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        self.matrix.lock().unwrap().physical_networked = true;
        Ok(())
    }

    fn reclaim_incomplete_activation(
        &self,
        _action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        self.matrix.lock().unwrap().physical_activated = true;
        Ok(())
    }

    fn reclaim_incomplete_terminal_fence(
        &self,
        _action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        self.matrix.lock().unwrap().physical_terminal_fence = true;
        Ok(())
    }

    fn reclaim_incomplete_stop(
        &self,
        _action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        self.matrix.lock().unwrap().physical_vm_stopped = true;
        Ok(())
    }

    fn reclaim_incomplete_abort_prepare(
        &self,
        _action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        self.matrix.lock().unwrap().physical_abort_prepared = true;
        Ok(())
    }

    fn reclaim_incomplete_cleanup(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        if !matches!(action.command.command(), core::Command::CleanupVm { .. }) {
            return Err(ApplicationError::Busy);
        }
        self.matrix.lock().unwrap().physical_vm_cleaned = true;
        Ok(())
    }
}

impl HostSlots for MatrixHost {
    fn bind_host_slot(
        &self,
        context: &HostSlotContext,
        may_install: bool,
    ) -> Result<(), ApplicationError> {
        self.base.bind_host_slot(context, may_install)?;
        self.matrix.lock().unwrap().physical_slot_phase = Some(HostSlotPhase::Occupied);
        Ok(())
    }

    fn release_host_slot(&self, context: &HostSlotContext) -> Result<(), ApplicationError> {
        {
            let mut st = self.matrix.lock().unwrap();
            if st.take_slot_cut(CutPoint::HostSlotAfterBeginRelease) {
                return Err(ApplicationError::Busy);
            }
        }
        self.base.release_host_slot(context)?;
        let mut st = self.matrix.lock().unwrap();
        st.physical_slot_phase = Some(HostSlotPhase::Free);
        if st.take_slot_cut(CutPoint::HostSlotBeforeConfirmRelease) {
            return Err(ApplicationError::Busy);
        }
        Ok(())
    }

    fn release_lifecycle_host_slot(
        &self,
        context: &HostSlotContext,
        _full: &FullCaptureWorkRequest,
        _source: &SourceObservationRequirement,
        _committed: &CommittedCaptureExpectation,
    ) -> Result<(), ApplicationError> {
        self.release_host_slot(context)
    }
}

impl DataRelay for MatrixHost {
    fn acquire_data_gate(
        &self,
        sandbox: core::SandboxId,
        vm: core::VmId,
        generation: core::Generation,
    ) -> Result<Option<std::fs::File>, ApplicationError> {
        self.base.acquire_data_gate(sandbox, vm, generation)
    }

    fn acquire_checkpoint_gate(
        &self,
        sandbox: core::SandboxId,
        vm: core::VmId,
        generation: core::Generation,
    ) -> Result<Option<std::fs::File>, ApplicationError> {
        self.base.acquire_checkpoint_gate(sandbox, vm, generation)
    }

    fn data_gate_drained(&self, context: &HostSlotContext) -> Result<bool, ApplicationError> {
        self.base.data_gate_drained(context)
    }
}

impl HostCapacity for MatrixHost {
    fn observe_lifecycle_source(
        &self,
        requirement: &SourceObservationRequirement,
    ) -> Result<RawSourceObservation, WorkerTransportError> {
        self.base.observe_lifecycle_source(requirement)
    }

    fn observe_host_epoch(
        &self,
        requirement: &sandproof_controller_service::capture::HostEpochRequirement,
    ) -> Result<sandproof_controller_service::capture::HostEpochObservation, WorkerTransportError>
    {
        self.base.observe_host_epoch(requirement)
    }

    fn available_disk_bytes(&self) -> Result<u64, ApplicationError> {
        self.base.available_disk_bytes()
    }

    fn available_compute(&self) -> Result<(u64, u64), ApplicationError> {
        self.base.available_compute()
    }

    fn validate_physical_storage(
        &self,
        profile: &PhysicalStorageProfile,
        pool: &PhysicalPool,
    ) -> Result<(), ApplicationError> {
        self.base.validate_physical_storage(profile, pool)
    }
}

impl LaunchConfiguration for MatrixHost {
    fn put_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        secret: &str,
    ) -> Result<(), ApplicationError> {
        self.base.put_secret(sandbox, generation, secret)
    }

    fn has_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
    ) -> Result<bool, ApplicationError> {
        self.base.has_secret(sandbox, generation)
    }

    fn token_for(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
    ) -> Result<String, ApplicationError> {
        self.base.token_for(sandbox, generation)
    }

    fn put_bound_launch_config(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        secret: &str,
        options: &sandproof_controller_service::CreateOptions,
    ) -> Result<(), ApplicationError> {
        self.base
            .put_bound_launch_config(sandbox, generation, secret, options)
    }

    fn has_bound_launch_config(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        options: &sandproof_controller_service::CreateOptions,
    ) -> Result<bool, ApplicationError> {
        self.base
            .has_bound_launch_config(sandbox, generation, options)
    }
}

impl TemplateArtifacts for MatrixHost {
    fn validate_template(&self, template: &TemplateBinding) -> Result<(), ApplicationError> {
        self.base.validate_template(template)
    }

    fn cache_candidate_verification(
        &self,
        template: &TemplateBinding,
        verification: &CandidateVerification,
    ) {
        self.base
            .cache_candidate_verification(template, verification);
    }
}

fn base_state() -> Arc<Mutex<State>> {
    Arc::new(Mutex::new(State {
        epoch: TestEpoch::Matching,
        source: Some(SourceProcessIdentity {
            pid: 1234,
            start_time_ticks: 5678,
            boot_id: "fixture-boot".into(),
        }),
        ..State::default()
    }))
}

fn open_app(
    db: &Path,
    base: Arc<Mutex<State>>,
    matrix: Arc<Mutex<MatrixState>>,
    provision: bool,
    terminal_mode: bool,
) -> ControllerApplication<MatrixHost> {
    let reserve = local::CLEANUP_BYTES + 1000;
    let host_cfg =
        local::fixture::complete_fixture::host(db, NAMESPACE, 64, 2 * 1024 * 1024, reserve);
    let mut journal =
        ControllerJournal::open_complete(db, NAMESPACE, host_cfg, local::maintenance(), 0).unwrap();
    if provision {
        journal
            .initialize_lifecycle_inbox(local::config(), local::source_limits(), &mut NeverCrash)
            .unwrap();
    }
    let app_config = ApplicationConfig {
        public_ipv4_enabled: false,
        limits: sandproof_controller_service::AdmissionLimits {
            max_active_global: 64,
            max_active_per_tenant: 64,
            max_disk_bytes_global: reserve + 2 * 1024 * 1024,
            max_disk_bytes_per_tenant: 2 * 1024 * 1024,
            cleanup_reserve_bytes: reserve,
            max_timeout_secs: 300,
            max_lifetime_secs: 300,
            startup_timeout_secs: 300,
        },
        disk_bytes: 4096,
        file_policy_digest: core::PolicyDigest(1),
        cpu_count: 1,
        memory_mb: 128,
        disk_size_mb: 1,
        envd_version: "fixed-envd".into(),
        domain: "example.invalid".into(),
    };
    ControllerApplication::new(
        journal,
        MatrixHost {
            base: TestHost(base),
            matrix,
            terminal_mode,
        },
        app_config,
    )
    .with_clock(Arc::new(TestClock(AtomicI64::new(10))) as Arc<dyn Clock>)
}

fn verify_cold_start_inventory_contract(
    db: &Path,
    physical_slot_phase: Option<HostSlotPhase>,
    cut: CutPoint,
) {
    let reserve = local::CLEANUP_BYTES + 1000;
    let host_cfg =
        local::fixture::complete_fixture::host(db, NAMESPACE, 64, 2 * 1024 * 1024, reserve);
    let journal =
        ControllerJournal::open_complete(db, NAMESPACE, host_cfg, local::maintenance(), 0).unwrap();
    let durable = journal.host_slot_inventory().unwrap();
    for (_, durable_phase) in durable {
        let valid_pair = matches!(
            (durable_phase, physical_slot_phase),
            (
                HostSlotPhase::Occupied,
                None | Some(HostSlotPhase::Occupied | HostSlotPhase::Free)
            ) | (
                HostSlotPhase::Releasing,
                Some(HostSlotPhase::Occupied | HostSlotPhase::Releasing | HostSlotPhase::Free)
            ) | (HostSlotPhase::Free, Some(HostSlotPhase::Free))
        );
        assert!(
            valid_pair,
            "{cut:?}: unexpected (durable={durable_phase:?}, physical={physical_slot_phase:?})"
        );
        assert_eq!(
            host_slot_requires_launch_options(durable_phase, physical_slot_phase),
            physical_slot_phase == Some(HostSlotPhase::Occupied),
            "{cut:?}: launch option predicate mismatch for ({durable_phase:?}, {physical_slot_phase:?})"
        );
    }
}

fn prepare_unload(
    app: &ControllerApplication<MatrixHost>,
    base: &Mutex<State>,
    create: &AcceptedLifecycleIntent,
) -> AcceptedLifecycleIntent {
    let context = local::context();
    let mut unload = create.clone();
    unload.accepted_version = 2;
    unload.request.binding.expected = ExpectedSession::Version(1);
    unload.request.binding.key.sequence = 2.try_into().unwrap();
    unload.request.operation = LifecycleOperation::Unload {
        source_incarnation: 101.try_into().unwrap(),
        capture: 1.try_into().unwrap(),
    };
    app.record_lifecycle_intent(&unload, &context).unwrap();
    let question = app
        .prepare_lifecycle_source_work(&unload, &context)
        .unwrap();
    base.lock().unwrap().source_probe = Some(Box::new(|r| {
        Ok(RawSourceObservation {
            work_binding: r.work_binding,
            resource: r.resource.clone(),
            source: r.source.clone(),
            configuration: br#"{"vcpu_count":1}"#.to_vec(),
            executable_sha256: [11; 32],
            kernel_sha256: [12; 32],
            kernel_bytes: 100,
            disk_bytes: 4096,
        })
    }));
    let source = app
        .observe_lifecycle_source_work(&question.work, &context)
        .unwrap();
    base.lock().unwrap().full_proposal = Some(FullCaptureWorkRequest {
        pause: source.work.pause_request().unwrap(),
        compatibility: VmCompatibility {
            snapshot_format: 1,
            tool: ContentDigest::from_sha256([1; 32]),
            cpu: ContentDigest::from_sha256([2; 32]),
            devices: ContentDigest::from_sha256([3; 32]),
            image_configuration: ContentDigest::from_sha256([4; 32]),
            writable_drives: vec![WritableDrive {
                drive_id: "rootfs".try_into().unwrap(),
                jail_relative_path: "rootfs.ext4".into(),
            }],
        },
        state_bytes: 4096,
        memory_bytes: 4096,
        disk_bytes: 4096,
        api_timeout_ms: 1000,
        worker_timeout_ms: 1000,
    });
    unload
}

#[test]
#[allow(clippy::too_many_lines, reason = "create-path crash matrix loop")]
fn create_path_before_and_after_execute_cuts_converge_without_leaks() {
    let commands = [
        CommandCut::OpenFence,
        CommandCut::PrepareVm,
        CommandCut::ConfigureNetwork,
        CommandCut::ApplyFilePolicy,
        CommandCut::ActivateVm,
    ];
    for cmd in commands {
        for cut in [CutPoint::BeforeCommand(cmd), CutPoint::AfterCommand(cmd)] {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("controller.db");
            let base = base_state();
            let matrix = Arc::new(Mutex::new(MatrixState::new(cut)));
            let create = local::request();
            let context = local::context();
            {
                let app = open_app(&db, Arc::clone(&base), Arc::clone(&matrix), true, false);
                app.record_lifecycle_intent(&create, &context).unwrap();
                app.establish_lifecycle_host_epoch().unwrap();
                let _ = app.advance_lifecycle_create_with_verification(
                    &create,
                    &context,
                    Some(local::fixture::template()),
                    local::fixture::compute(),
                    None,
                );
            }
            assert!(
                matrix.lock().unwrap().cut_fired,
                "{cut:?}: fault cut must actually fire during Create"
            );
            let physical_phase = matrix.lock().unwrap().physical_slot_phase;
            verify_cold_start_inventory_contract(&db, physical_phase, cut);

            let reopened = open_app(&db, Arc::clone(&base), Arc::clone(&matrix), false, false);
            reopened.establish_lifecycle_host_epoch().unwrap();
            let _ = reopened.recover_on_startup();
            for _ in 0..4 {
                let _ = reopened.advance_lifecycle_create_with_verification(
                    &create,
                    &context,
                    Some(local::fixture::template()),
                    local::fixture::compute(),
                    None,
                );
                if let Ok(work) = reopened.lifecycle_work_state(&create, &context)
                    && let Some(local_binding) = work.local
                {
                    let _ = reopened.advance_current_workflow(local_binding.sandbox);
                }
            }
            drop(reopened);
            let reserve = local::CLEANUP_BYTES + 1000;
            let host_cfg = local::fixture::complete_fixture::host(
                &db,
                NAMESPACE,
                64,
                2 * 1024 * 1024,
                reserve,
            );
            let journal =
                ControllerJournal::open_complete(&db, NAMESPACE, host_cfg, local::maintenance(), 0)
                    .unwrap();
            let world = journal.world().unwrap();
            let work_state = {
                drop(journal);
                let check_app = open_app(&db, Arc::clone(&base), Arc::clone(&matrix), false, false);
                check_app.lifecycle_work_state(&create, &context).unwrap()
            };
            let phase = work_state
                .local
                .as_ref()
                .and_then(|b| world.sandbox_record(b.sandbox))
                .map(|r| r.phase);
            assert!(
                matches!(phase, Some(core::Phase::Running | core::Phase::Destroyed)),
                "{cut:?}: Create must converge to Running or Destroyed, got {phase:?}"
            );
            if phase == Some(core::Phase::Destroyed) {
                let host_cfg = local::fixture::complete_fixture::host(
                    &db,
                    NAMESPACE,
                    64,
                    2 * 1024 * 1024,
                    reserve,
                );
                let journal = ControllerJournal::open_complete(
                    &db,
                    NAMESPACE,
                    host_cfg,
                    local::maintenance(),
                    0,
                )
                .unwrap();
                assert!(
                    journal
                        .host_slot_inventory()
                        .unwrap()
                        .iter()
                        .all(|(_, p)| *p == HostSlotPhase::Free),
                    "{cut:?}: Destroyed Create must leave zero occupied host slots"
                );
            }
        }
    }
}

#[test]
fn pause_unload_path_before_and_after_execute_cuts_preserve_data_and_free_slot() {
    let mut cuts = Vec::new();
    for cmd in [
        CommandCut::FreezeVm,
        CommandCut::SealSnapshot,
        CommandCut::CommitSnapshot,
        CommandCut::PostCommitStopVm,
        CommandCut::PostCommitCleanupVm,
        CommandCut::PostCommitCleanupSlot,
    ] {
        cuts.push(CutPoint::BeforeCommand(cmd));
        cuts.push(CutPoint::AfterCommand(cmd));
    }
    cuts.push(CutPoint::HostSlotAfterBeginRelease);
    cuts.push(CutPoint::HostSlotBeforeConfirmRelease);

    for cut in cuts {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("controller.db");
        let base = base_state();
        let matrix = Arc::new(Mutex::new(MatrixState::new(cut)));
        let create = local::request();
        let context = local::context();
        let unload;
        {
            let app = open_app(&db, Arc::clone(&base), Arc::clone(&matrix), true, false);
            app.record_lifecycle_intent(&create, &context).unwrap();
            app.establish_lifecycle_host_epoch().unwrap();
            app.advance_lifecycle_create_with_verification(
                &create,
                &context,
                Some(local::fixture::template()),
                local::fixture::compute(),
                None,
            )
            .unwrap();
            unload = prepare_unload(&app, &base, &create);
            let _ = app.advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node);
        }
        assert!(
            matrix.lock().unwrap().cut_fired,
            "{cut:?}: fault cut must actually fire during Pause/Unload"
        );
        let physical_phase = matrix.lock().unwrap().physical_slot_phase;
        verify_cold_start_inventory_contract(&db, physical_phase, cut);

        let reopened = open_app(&db, Arc::clone(&base), Arc::clone(&matrix), false, false);
        let _ = reopened.recover_on_startup();
        for _ in 0..4 {
            let res =
                reopened.advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node);
            if matches!(res, Ok(true)) {
                break;
            }
        }
        let obs = reopened
            .observe_lifecycle_unloaded(&unload, &context)
            .unwrap();
        let st = matrix.lock().unwrap();
        assert_eq!(
            st.user_payload_bytes, PAYLOAD,
            "{cut:?}: source payload must never be corrupted"
        );
        if obs.outcome.unloaded().is_some() {
            assert_eq!(
                st.committed_payload_bytes.as_deref(),
                Some(PAYLOAD),
                "{cut:?}: Unloaded outcome must have exact 0 B loss committed snapshot bytes"
            );
            assert!(
                reopened
                    .lifecycle_pending_unloads(&unload.request.binding.node)
                    .unwrap()
                    .is_empty(),
                "{cut:?}: completed Unload must not stay pending"
            );
        }
    }
}

fn run_abort_prepare_cut(cut: CutPoint) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("controller.db");
    let base = base_state();
    let mut initial = MatrixState::new(cut);
    initial.fail_prepare_for_abort = true;
    let matrix = Arc::new(Mutex::new(initial));
    let create = local::request();
    let context = local::context();
    let sandbox_id;
    {
        let app = open_app(&db, Arc::clone(&base), Arc::clone(&matrix), true, true);
        app.record_lifecycle_intent(&create, &context).unwrap();
        app.establish_lifecycle_host_epoch().unwrap();
        let _ = app.advance_lifecycle_create_with_verification(
            &create,
            &context,
            Some(local::fixture::template()),
            local::fixture::compute(),
            None,
        );
        sandbox_id = app
            .lifecycle_work_state(&create, &context)
            .unwrap()
            .local
            .unwrap()
            .sandbox;
    }
    assert!(
        matrix.lock().unwrap().cut_fired,
        "{cut:?}: AbortPrepare cut must actually fire"
    );
    let physical_phase = matrix.lock().unwrap().physical_slot_phase;
    verify_cold_start_inventory_contract(&db, physical_phase, cut);

    let reopened = open_app(&db, Arc::clone(&base), Arc::clone(&matrix), false, true);
    let _ = reopened.recover_on_startup();
    for _ in 0..4 {
        let _ = reopened.accept_due_work();
        let _ = reopened.advance_current_workflow(sandbox_id);
    }
    assert!(
        reopened.pending_workflows().unwrap().is_empty(),
        "{cut:?}: zero leaked workflows after AbortPrepare recovery"
    );
    drop(reopened);
    let reserve = local::CLEANUP_BYTES + 1000;
    let host_cfg =
        local::fixture::complete_fixture::host(&db, NAMESPACE, 64, 2 * 1024 * 1024, reserve);
    let journal =
        ControllerJournal::open_complete(&db, NAMESPACE, host_cfg, local::maintenance(), 0)
            .unwrap();
    assert!(
        journal.uncertain_actions().unwrap().is_empty(),
        "{cut:?}: zero uncertain actions after AbortPrepare recovery"
    );
    assert!(
        journal
            .host_slot_inventory()
            .unwrap()
            .iter()
            .all(|(_, p)| *p == HostSlotPhase::Free),
        "{cut:?}: zero occupied host slots after AbortPrepare recovery"
    );
}

#[test]
fn abort_prepare_and_terminal_destroy_cuts_converge_with_zero_leaked_resources() {
    for cut in [
        CutPoint::BeforeCommand(CommandCut::AbortPrepare),
        CutPoint::AfterCommand(CommandCut::AbortPrepare),
    ] {
        run_abort_prepare_cut(cut);
    }
    let cuts = [
        CutPoint::BeforeCommand(CommandCut::TerminalFence),
        CutPoint::AfterCommand(CommandCut::TerminalFence),
        CutPoint::BeforeCommand(CommandCut::TerminalStopVm),
        CutPoint::AfterCommand(CommandCut::TerminalStopVm),
        CutPoint::BeforeCommand(CommandCut::TerminalCleanupVm),
        CutPoint::AfterCommand(CommandCut::TerminalCleanupVm),
        CutPoint::BeforeCommand(CommandCut::TerminalCleanupSlot),
        CutPoint::AfterCommand(CommandCut::TerminalCleanupSlot),
        CutPoint::HostSlotAfterBeginRelease,
        CutPoint::HostSlotBeforeConfirmRelease,
    ];
    for cut in cuts {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("controller.db");
        let base = base_state();
        let matrix = Arc::new(Mutex::new(MatrixState::new(cut)));
        let create = local::request();
        let context = local::context();
        let mut destroy = create.clone();
        destroy.accepted_version = 2;
        destroy.request.binding.expected = ExpectedSession::Version(1);
        destroy.request.binding.key.sequence = 2.try_into().unwrap();
        destroy.request.operation = LifecycleOperation::Destroy {};
        let sandbox_id;
        {
            let app = open_app(&db, Arc::clone(&base), Arc::clone(&matrix), true, false);
            app.record_lifecycle_intent(&create, &context).unwrap();
            app.establish_lifecycle_host_epoch().unwrap();
            let work = app
                .advance_lifecycle_create_with_verification(
                    &create,
                    &context,
                    Some(local::fixture::template()),
                    local::fixture::compute(),
                    None,
                )
                .unwrap();
            sandbox_id = work.local.unwrap().sandbox;
            drop(app);
            let term_app = open_app(&db, Arc::clone(&base), Arc::clone(&matrix), false, true);
            term_app
                .record_lifecycle_intent(&destroy, &context)
                .unwrap();
            let _ = term_app.accept_due_work();
            let _ = term_app.advance_current_workflow(sandbox_id);
        }
        assert!(
            matrix.lock().unwrap().cut_fired,
            "{cut:?}: terminal Destroy cut must actually fire"
        );
        let physical_phase = matrix.lock().unwrap().physical_slot_phase;
        verify_cold_start_inventory_contract(&db, physical_phase, cut);

        let reopened = open_app(&db, Arc::clone(&base), Arc::clone(&matrix), false, true);
        let _ = reopened.recover_on_startup();
        for _ in 0..4 {
            let _ = reopened.accept_due_work();
            let _ = reopened.advance_current_workflow(sandbox_id);
        }
        assert!(
            reopened
                .lifecycle_destroy_cleaned(&destroy, &context)
                .unwrap(),
            "{cut:?}: terminal Destroy must converge to Cleaned after recovery"
        );
        assert!(
            reopened.pending_workflows().unwrap().is_empty(),
            "{cut:?}: zero leaked workflows after Destroy recovery"
        );
        drop(reopened);
        let reserve = local::CLEANUP_BYTES + 1000;
        let host_cfg =
            local::fixture::complete_fixture::host(&db, NAMESPACE, 64, 2 * 1024 * 1024, reserve);
        let journal =
            ControllerJournal::open_complete(&db, NAMESPACE, host_cfg, local::maintenance(), 0)
                .unwrap();
        assert!(
            journal.uncertain_actions().unwrap().is_empty(),
            "{cut:?}: zero uncertain actions after Destroy recovery"
        );
        assert!(
            journal
                .host_slot_inventory()
                .unwrap()
                .iter()
                .all(|(_, p)| *p == HostSlotPhase::Free),
            "{cut:?}: zero occupied host slots after Destroy recovery"
        );
    }
}
