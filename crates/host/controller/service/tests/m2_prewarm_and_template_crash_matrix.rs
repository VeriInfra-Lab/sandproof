#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]
//! Deterministic M2 Linux crash-matrix & invariant tests for:
//! 1. `TemplateSnapshotCreate` fast-create + Cycle-0 Diff Pause across all
//!    `BeforeCommand` / `AfterCommand` and `host_slot_release` cuts with real
//!    `SQLite` WAL close/reopen and `audit_host_slot_context_pair` /
//!    `startup_slot_launch_action` cold-start inventory checks.
//! 2. Prewarm startup disjointness (`allow_artifact_retirement`),
//!    `inspect_template_snapshot_bundle` tamper/unsealed rejection, and all 6
//!    legal WAL lag shapes in `audit_host_slot_context_pair`.
//! 3. Full `slots=1, retention_slots=1` black-box iron triangle
//!    (`create -> pause -> SQLite reopen -> resume -> destroy -> slot Free`)
//!    with zero deadlock.
//! 4. Base template retirement refusal (`retire_capture_material` /
//!    `allow_artifact_retirement`) and tamper rejection leaving all 4 base
//!    template files byte-identical on disk.
//!
//! Note: `sandproof-node` is not a dev-dependency of
//! `sandproof-controller-service`; `sandproof-node`'s `prewarm_pool` and
//! `inventory` tests live in `crates/host/node/src/linux/{prewarm_pool,inventory}.rs`.

#[allow(
    dead_code,
    reason = "shared lifecycle application fixture serves several integration tests"
)]
#[path = "support/lifecycle_application.rs"]
mod local;

use local::fixture::{State, TestClock, TestEpoch, TestHost};
use sandbox_controller_core::{self as core, maintenance::slots::HostSlotPhase};
use sandbox_runtime::{
    RuntimeError, TEMPLATE_MANIFEST_FILE, TemplateBundleInspection, TemplateSnapshotManifest,
    allow_artifact_retirement, check_trusted_path_for_owner, inspect_template_snapshot_bundle,
    open_and_inspect_template_snapshot_bundle, snapshot_store::SnapshotStore,
};
use sandproof_controller_service::{
    ControllerJournal, HostEvidence, HostSlotContext, NeverCrash, WorkerTransportError,
    application::{
        ApplicationConfig, ApplicationError, Clock, ControllerApplication, DataRelay, HostCapacity,
        HostSlots, LaunchConfiguration, TemplateArtifacts, WorkEvidence, WorkExecution,
        WorkRecovery, can_install_host_slot_binding, host_slot_requires_launch_options,
    },
    capture::{
        CaptureMaterialRetirementRequest, CaptureRequestEndObservation, CaptureRequestEndOutcome,
        CaptureWorkerBinding, CommittedCaptureExpectation, FullCaptureLaunchPermit,
        FullCaptureResult, FullCaptureWorkRequest, MaterialRetirementObservation,
        MaterialRetirementPermit, OriginalContinueExitObservation, OriginalContinuePermit,
        OriginalContinueWorkRequest, PauseWorkRequest, PreparedFullCapture, RawSourceObservation,
        RestoreActivationPermit, RestoreCandidateExitObservation, RestoreWorkRequest,
        SourceObservationRequirement, SourceProcessIdentity,
    },
    physical_storage::{PhysicalPool, PhysicalStorageProfile},
    startup_inventory::{
        ContextPairAdmission, StartupSlotLaunchAction, audit_host_slot_context_pair,
        startup_slot_launch_action,
    },
    template_registry::CandidateVerification,
    templates::TemplateBinding,
};
use sandproof_protocol::{
    ResourceEvidence, ResourceRef, WorkAction, WorkOutcome, WorkReceipt,
    lifecycle::{
        AcceptedLifecycleIntent, ContentDigest, CurrentResumeReadiness, ExpectedSession,
        LifecycleOperation, LifecycleWindowClose, TerminalLifecycleObservation, TerminalStatus,
        UnloadOutcome, VmCompatibility, WritableDrive,
    },
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::AtomicI64, mpsc},
    time::Duration,
};

const PAYLOAD: &[u8] = b"verinest-m2-cycle0-diff-payload-v1";
const MANIFEST_DIGEST: [u8; 32] = [88; 32];
const NAMESPACE: &str = "0123456789abcdef";

const BASE_STATE_FILE: &str = "base-state.bin";
const BASE_MEMORY_FILE: &str = "base-mem.bin";
const BASE_ROOTFS_FILE: &str = "base-rootfs.ext4";
const BASE_TEMPLATE_FILES: [&str; 4] = [
    BASE_STATE_FILE,
    BASE_MEMORY_FILE,
    BASE_ROOTFS_FILE,
    TEMPLATE_MANIFEST_FILE,
];

const TEMPLATE_VCPUS: u8 = 2;
const TEMPLATE_MEMORY_MIB: u32 = 16;
const TEMPLATE_STATE_BYTES: u64 = 4096;
const TEMPLATE_MEMORY_BYTES: u64 = 16 * 1_048_576;
const TEMPLATE_DISK_BYTES: u64 = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommandCut {
    PrepareVm,
    ActivateVm,
    FreezeVm,
    SealSnapshot,
    CommitSnapshot,
    PostCommitStopVm,
    PostCommitCleanupVm,
    PostCommitCleanupSlot,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CutPoint {
    #[default]
    None,
    BeforeCommand(CommandCut),
    AfterCommand(CommandCut),
    HostSlotBeforeBeginPhysicalRelease,
    HostSlotAfterBeginPhysicalRelease,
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

#[derive(Clone)]
struct TemplateBundleSpec {
    dir: PathBuf,
    owner: u32,
    kernel_sha256: String,
    rootfs_sha256: String,
}

impl TemplateBundleSpec {
    fn inspect(&self) -> TemplateBundleInspection {
        inspect_template_snapshot_bundle(
            &self.dir,
            self.owner,
            TEMPLATE_VCPUS,
            TEMPLATE_MEMORY_MIB,
            &self.kernel_sha256,
            &self.rootfs_sha256,
        )
    }

    fn assert_valid(&self, context: &str) {
        assert_eq!(
            self.inspect(),
            TemplateBundleInspection {
                vcpus_match: true,
                memory_match: true,
                kernel_digest_match: true,
                rootfs_digest_match: true,
                stamps_valid: true,
            },
            "{context}: base template bundle inspection must pass"
        );
    }
}

#[derive(Default)]
#[allow(clippy::struct_excessive_bools, reason = "physical simulation flags")]
struct MatrixState {
    active_cut: CutPoint,
    cut_fired: bool,
    template: Option<TemplateBundleSpec>,
    fast_created_from_template: bool,
    track_dirty_pages: bool,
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
    physical_slot_context: Option<HostSlotContext>,
    physical_slot_phase: Option<HostSlotPhase>,
    current_vm_id: Option<core::VmId>,
    sealed_capture_action: Option<WorkAction<core::EffectId>>,
    user_payload_bytes: Vec<u8>,
    sealed_payload_bytes: Option<Vec<u8>>,
    committed_payload_bytes: Option<Vec<u8>>,
}

impl MatrixState {
    fn new(cut: CutPoint, template: Option<TemplateBundleSpec>) -> Self {
        Self {
            active_cut: cut,
            template,
            user_payload_bytes: PAYLOAD.to_vec(),
            ..Self::default()
        }
    }

    fn set_cut(&mut self, cut: CutPoint) {
        self.active_cut = cut;
        self.cut_fired = false;
    }

    fn take_before(&mut self, cut: CommandCut) -> bool {
        if self.active_cut == CutPoint::BeforeCommand(cut) {
            self.active_cut = CutPoint::None;
            self.cut_fired = true;
            true
        } else {
            false
        }
    }

    fn take_after(&mut self, cut: CommandCut) -> bool {
        if self.active_cut == CutPoint::AfterCommand(cut) {
            self.active_cut = CutPoint::None;
            self.cut_fired = true;
            true
        } else {
            false
        }
    }

    fn take_slot_cut(&mut self, cut: CutPoint) -> bool {
        if self.active_cut == cut {
            self.active_cut = CutPoint::None;
            self.cut_fired = true;
            true
        } else {
            false
        }
    }

    fn reset_incarnation_flags(&mut self) {
        self.physical_open_fence = false;
        self.physical_terminal_fence = false;
        self.physical_prepared = false;
        self.physical_networked = false;
        self.physical_file_policy = false;
        self.physical_activated = false;
        self.physical_frozen = false;
        self.physical_sealed = false;
        self.physical_committed = false;
        self.physical_vm_stopped = false;
        self.physical_abort_prepared = false;
        self.reclaimed_aborted_prepare = false;
        self.physical_vm_cleaned = false;
        self.physical_slot_closed = false;
    }

    fn mark_command_executed(&mut self, command: &core::Command) {
        match command {
            core::Command::InstallFence {
                terminal: false, ..
            } => self.physical_open_fence = true,
            core::Command::InstallFence { terminal: true, .. } => {
                self.physical_terminal_fence = true;
            }
            core::Command::PrepareVm { source, .. } => {
                if source.is_none()
                    && let Some(template) = &self.template
                {
                    template.assert_valid("TemplateSnapshotCreate PrepareVm");
                    self.fast_created_from_template = true;
                    self.track_dirty_pages = true;
                }
                self.physical_prepared = true;
            }
            core::Command::ConfigureNetwork { .. } => self.physical_networked = true,
            core::Command::ApplyFilePolicy { .. } => self.physical_file_policy = true,
            core::Command::ActivateVm { .. } => self.physical_activated = true,
            core::Command::FreezeVm { .. } => self.physical_frozen = true,
            core::Command::SealSnapshot { .. } => {
                if self.template.is_some() {
                    assert!(
                        self.fast_created_from_template && self.track_dirty_pages,
                        "Cycle-0 Diff Pause must run with dirty-page tracking enabled"
                    );
                }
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

fn classify_command(command: &core::Command) -> Option<CommandCut> {
    match command {
        core::Command::PrepareVm { .. } => Some(CommandCut::PrepareVm),
        core::Command::ActivateVm { .. } => Some(CommandCut::ActivateVm),
        core::Command::FreezeVm { .. } => Some(CommandCut::FreezeVm),
        core::Command::SealSnapshot { .. } => Some(CommandCut::SealSnapshot),
        core::Command::CommitSnapshot { .. } => Some(CommandCut::CommitSnapshot),
        core::Command::StopVm { .. } => Some(CommandCut::PostCommitStopVm),
        core::Command::CleanupVm { .. } => Some(CommandCut::PostCommitCleanupVm),
        core::Command::CleanupSlot { .. } => Some(CommandCut::PostCommitCleanupSlot),
        core::Command::InstallFence { .. }
        | core::Command::ConfigureNetwork { .. }
        | core::Command::ApplyFilePolicy { .. }
        | core::Command::AbortPrepare { .. } => None,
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
        st.sealed_capture_action = Some(self.action.clone());
        if st.take_after(CommandCut::SealSnapshot) {
            return FullCaptureResult::UnknownCapture;
        }
        FullCaptureResult::Captured(MatrixHost::receipt(&self.action, None))
    }
}

struct MatrixHost {
    base: TestHost,
    matrix: Arc<Mutex<MatrixState>>,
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

    fn execute_with_cuts(
        &self,
        action: &WorkAction<core::EffectId>,
        source: Option<SourceProcessIdentity>,
    ) -> Result<WorkReceipt<MatrixEvidence>, WorkerTransportError> {
        let cut = classify_command(action.command.command());
        let mut st = self.matrix.lock().unwrap();
        if let Some(cmd_cut) = cut
            && st.take_before(cmd_cut)
        {
            return Err(WorkerTransportError::ConnectionLost);
        }
        st.mark_command_executed(action.command.command());
        if let Some(cmd_cut) = cut
            && st.take_after(cmd_cut)
        {
            return Err(WorkerTransportError::ReplyLost);
        }
        Ok(Self::receipt(action, source))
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
        if matches!(
            action.command.command(),
            core::Command::StopVm { .. }
                | core::Command::CleanupVm { .. }
                | core::Command::CleanupSlot { .. }
        ) && committed.is_none()
        {
            return Err(WorkerTransportError::ConnectionLost);
        }
        self.execute_with_cuts(action, None)
    }

    fn execute_lifecycle_restore_action(
        &self,
        action: &WorkAction<core::EffectId>,
        _work: &RestoreWorkRequest,
        activation: Option<&RestoreActivationPermit>,
    ) -> Result<WorkReceipt<Self::Evidence>, WorkerTransportError> {
        let is_activate = matches!(action.command.command(), core::Command::ActivateVm { .. });
        if is_activate && activation.is_none() {
            return Err(WorkerTransportError::ConnectionLost);
        }
        let source = self.base.0.lock().unwrap().source.clone();
        self.execute_with_cuts(action, source)
    }

    fn execute_lifecycle_original_continue(
        &self,
        action: &WorkAction<core::EffectId>,
        work: &OriginalContinueWorkRequest,
        permit: &OriginalContinuePermit,
    ) -> Result<WorkReceipt<Self::Evidence>, WorkerTransportError> {
        if permit.action() != action
            || permit.work_binding()
                != &work
                    .binding_digest()
                    .map_err(|_| WorkerTransportError::ConnectionLost)?
        {
            return Err(WorkerTransportError::ConnectionLost);
        }
        self.execute(action)
    }

    fn execute(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<WorkReceipt<Self::Evidence>, WorkerTransportError> {
        let source = self.base.0.lock().unwrap().source.clone();
        self.execute_with_cuts(action, source)
    }

    fn retire_lifecycle_material(
        &self,
        request: &CaptureMaterialRetirementRequest,
        plan: &[u8],
        _permit: &MaterialRetirementPermit,
    ) -> Result<MaterialRetirementObservation, ApplicationError> {
        let work_binding = request
            .binding_digest()
            .map_err(|_| ApplicationError::Invalid)?;
        let plan_binding = ContentDigest::from_sha256(Sha256::digest(plan).into());
        Ok(MaterialRetirementObservation {
            work_binding,
            plan_binding,
        })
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

    fn observe_lifecycle_restore_action(
        &self,
        action: &WorkAction<core::EffectId>,
        _work: &RestoreWorkRequest,
    ) -> Option<WorkReceipt<Self::Evidence>> {
        let st = self.matrix.lock().unwrap();
        st.is_command_observed(action.command.command()).then(|| {
            let source = self.base.0.lock().unwrap().source.clone();
            Self::receipt(action, source)
        })
    }

    fn prepare_lifecycle_material_retirement(
        &self,
        _request: &CaptureMaterialRetirementRequest,
    ) -> Result<Vec<u8>, ApplicationError> {
        Ok(b"m2-template-material-retirement-plan".to_vec())
    }

    fn observe_lifecycle_original_continue(
        &self,
        action: &WorkAction<core::EffectId>,
        _work: &OriginalContinueWorkRequest,
    ) -> Option<WorkReceipt<Self::Evidence>> {
        self.observe(action)
    }

    fn observe_lifecycle_capture_request_end(
        &self,
        action: &WorkAction<core::EffectId>,
        full: &FullCaptureWorkRequest,
        source: &SourceObservationRequirement,
        worker: &CaptureWorkerBinding,
    ) -> Option<CaptureRequestEndObservation> {
        if self.matrix.lock().unwrap().sealed_capture_action.as_ref() != Some(action) {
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
        let mut st = self.matrix.lock().unwrap();
        if st.current_vm_id != Some(context.binding.vm) {
            st.reset_incarnation_flags();
            st.current_vm_id = Some(context.binding.vm);
        }
        st.physical_slot_context = Some(*context);
        st.physical_slot_phase = Some(HostSlotPhase::Occupied);
        Ok(())
    }

    fn release_host_slot(&self, context: &HostSlotContext) -> Result<(), ApplicationError> {
        {
            let mut st = self.matrix.lock().unwrap();
            if st.take_slot_cut(CutPoint::HostSlotBeforeBeginPhysicalRelease) {
                return Err(ApplicationError::Busy);
            }
        }
        self.base.release_host_slot(context)?;
        let mut st = self.matrix.lock().unwrap();
        st.physical_slot_context = Some(*context);
        st.physical_slot_phase = Some(HostSlotPhase::Free);
        if st.take_slot_cut(CutPoint::HostSlotAfterBeginPhysicalRelease) {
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

fn trusted_tempdir() -> tempfile::TempDir {
    let euid = fs::metadata("/proc/self").unwrap().uid();
    for var in ["XDG_RUNTIME_DIR", "HOME", "CARGO_TARGET_TMPDIR"] {
        let Some(value) = std::env::var_os(var) else {
            continue;
        };
        let base = PathBuf::from(value);
        if base.is_dir() && check_trusted_path_for_owner(&base, euid).is_ok() {
            let dir = tempfile::Builder::new()
                .prefix(".sp-m2-test-")
                .tempdir_in(&base)
                .unwrap();
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
            return dir;
        }
    }
    panic!("no trusted directory found in XDG_RUNTIME_DIR, HOME, or CARGO_TARGET_TMPDIR");
}

fn write_readonly_file(path: &Path, len: u64, marker: &[u8], mode: u32) {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    file.write_all(marker).unwrap();
    file.set_len(len).unwrap();
    file.sync_all().unwrap();
    drop(file);
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn write_template_manifest(dir: &Path, manifest: &TemplateSnapshotManifest, mode: u32) {
    let bytes = serde_json::to_vec_pretty(manifest).unwrap();
    let path = dir.join(TEMPLATE_MANIFEST_FILE);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(&bytes).unwrap();
    file.sync_all().unwrap();
    drop(file);
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
}

fn build_sealed_template_dir(parent: &Path, name: &str, sealed: bool) -> TemplateBundleSpec {
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).unwrap();
    let dir = parent.join(name);
    fs::create_dir(&dir).unwrap();
    let owner = parent.metadata().unwrap().uid();
    let kernel_sha256 = "a".repeat(64);
    let rootfs_sha256 = "b".repeat(64);

    write_readonly_file(
        &dir.join(BASE_STATE_FILE),
        TEMPLATE_STATE_BYTES,
        b"VERINEST-STATE",
        0o400,
    );
    let state_bytes = fs::read(dir.join(BASE_STATE_FILE)).unwrap();
    let state_sha256 = hex_32(Sha256::digest(&state_bytes).into());
    write_readonly_file(
        &dir.join(BASE_MEMORY_FILE),
        TEMPLATE_MEMORY_BYTES,
        b"VERINEST-MEM",
        0o400,
    );
    let memory_bytes = fs::read(dir.join(BASE_MEMORY_FILE)).unwrap();
    let memory_sha256 = hex_32(Sha256::digest(&memory_bytes).into());
    write_readonly_file(
        &dir.join(BASE_ROOTFS_FILE),
        TEMPLATE_DISK_BYTES,
        b"VERINEST-DISK",
        0o400,
    );
    let disk_bytes = fs::read(dir.join(BASE_ROOTFS_FILE)).unwrap();
    let disk_sha256 = hex_32(Sha256::digest(&disk_bytes).into());
    let manifest = TemplateSnapshotManifest {
        version: 1,
        vcpu_count: TEMPLATE_VCPUS,
        memory_mib: TEMPLATE_MEMORY_MIB,
        kernel_sha256: kernel_sha256.clone(),
        rootfs_sha256: rootfs_sha256.clone(),
        state_bytes: TEMPLATE_STATE_BYTES,
        memory_bytes: TEMPLATE_MEMORY_BYTES,
        disk_bytes: TEMPLATE_DISK_BYTES,
        tenant_free_sealed: sealed,
        state_sha256: Some(state_sha256),
        memory_sha256: Some(memory_sha256),
        disk_sha256: Some(disk_sha256),
    };
    write_template_manifest(&dir, &manifest, 0o400);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();

    TemplateBundleSpec {
        dir,
        owner,
        kernel_sha256,
        rootfs_sha256,
    }
}

fn snapshot_template_digests(dir: &Path) -> [[u8; 32]; 4] {
    let mut digests = [[0_u8; 32]; 4];
    for (idx, name) in BASE_TEMPLATE_FILES.iter().enumerate() {
        let bytes = fs::read(dir.join(name)).unwrap();
        let hash = Sha256::digest(&bytes);
        digests[idx].copy_from_slice(&hash);
    }
    digests
}

fn assert_template_untouched(spec: &TemplateBundleSpec, before: &[[u8; 32]; 4], context: &str) {
    spec.assert_valid(context);
    let after = snapshot_template_digests(&spec.dir);
    assert_eq!(
        &after, before,
        "{context}: all 4 base template files must remain byte-identical on disk"
    );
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

fn open_app_with_limits(
    db: &Path,
    base: Arc<Mutex<State>>,
    matrix: Arc<Mutex<MatrixState>>,
    provision: bool,
    slots: u64,
    retention_slots: u16,
) -> ControllerApplication<MatrixHost> {
    let reserve = local::CLEANUP_BYTES + 1000;
    let host_cfg =
        local::fixture::complete_fixture::host(db, NAMESPACE, slots, 2 * 1024 * 1024, reserve);
    let mut journal =
        ControllerJournal::open_complete(db, NAMESPACE, host_cfg, local::maintenance(), 0).unwrap();
    if provision {
        let mut inbox = local::config();
        inbox.max_sessions = retention_slots;
        journal
            .initialize_lifecycle_inbox(inbox, local::source_limits(), &mut NeverCrash)
            .unwrap();
    }
    let app_config = ApplicationConfig {
        public_ipv4_enabled: false,
        limits: sandproof_controller_service::AdmissionLimits {
            max_active_global: slots,
            max_active_per_tenant: slots,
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
        },
        app_config,
    )
    .with_clock(Arc::new(TestClock(AtomicI64::new(10))) as Arc<dyn Clock>)
}

fn verify_cold_start_inventory_contract(
    db: &Path,
    slots: u64,
    physical_slot_context: Option<HostSlotContext>,
    physical_slot_phase: Option<HostSlotPhase>,
    cut: CutPoint,
) {
    let reserve = local::CLEANUP_BYTES + 1000;
    let host_cfg =
        local::fixture::complete_fixture::host(db, NAMESPACE, slots, 2 * 1024 * 1024, reserve);
    let journal =
        ControllerJournal::open_complete(db, NAMESPACE, host_cfg, local::maintenance(), 0).unwrap();
    let world = journal.world().unwrap();
    let durable = journal.host_slot_inventory().unwrap();
    let observed = physical_slot_context.zip(physical_slot_phase);

    for (durable_ctx, durable_phase) in durable {
        let can_install = can_install_host_slot_binding(&world, durable_ctx.binding.sandbox);
        let admission =
            audit_host_slot_context_pair(durable_ctx, durable_phase, observed, can_install);
        assert!(
            matches!(
                admission,
                ContextPairAdmission::AdmitFreshInstall
                    | ContextPairAdmission::AdmitRebindAfterFree
                    | ContextPairAdmission::AdmitExactMatch
                    | ContextPairAdmission::AdmitReleaseLagOccupied
                    | ContextPairAdmission::AdmitReleaseLagRetiring
                    | ContextPairAdmission::AdmitFreeTombstone
            ),
            "{cut:?}: cold-start inventory must admit (durable=({durable_ctx:?}, {durable_phase:?}), observed={observed:?}, can_install={can_install}), got {admission:?}"
        );
        let launch_action = startup_slot_launch_action(durable_phase, physical_slot_phase);
        let expected_action =
            if host_slot_requires_launch_options(durable_phase, physical_slot_phase) {
                StartupSlotLaunchAction::IncludeLaunchOptions
            } else {
                StartupSlotLaunchAction::SkipSlot
            };
        assert_eq!(
            launch_action, expected_action,
            "{cut:?}: startup_slot_launch_action mismatch for ({durable_phase:?}, {physical_slot_phase:?})"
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

fn assert_all_slots_free(db: &Path, slots: u64, context_label: &str) {
    let reserve = local::CLEANUP_BYTES + 1000;
    let host_cfg =
        local::fixture::complete_fixture::host(db, NAMESPACE, slots, 2 * 1024 * 1024, reserve);
    let journal =
        ControllerJournal::open_complete(db, NAMESPACE, host_cfg, local::maintenance(), 0).unwrap();
    assert!(
        journal
            .host_slot_inventory()
            .unwrap()
            .iter()
            .all(|(_, p)| *p == HostSlotPhase::Free),
        "{context_label}: zero leaked host slots required"
    );
}

fn assert_base_template_never_retired() {
    assert!(!allow_artifact_retirement(true, true));
    assert!(!allow_artifact_retirement(true, false));
}

#[allow(clippy::too_many_lines, reason = "create-path crash matrix loop")]
fn run_create_cuts_with_cycle0_pause() {
    for cmd in [CommandCut::PrepareVm, CommandCut::ActivateVm] {
        for cut in [CutPoint::BeforeCommand(cmd), CutPoint::AfterCommand(cmd)] {
            let dir = trusted_tempdir();
            let tpl_root = dir.path().join("templates");
            fs::create_dir(&tpl_root).unwrap();
            let tpl = build_sealed_template_dir(&tpl_root, "base-py", true);
            let tpl_digests = snapshot_template_digests(&tpl.dir);

            let db = dir.path().join("controller.db");
            let base = base_state();
            let matrix = Arc::new(Mutex::new(MatrixState::new(cut, Some(tpl.clone()))));
            let create = local::request();
            let context = local::context();
            {
                let app =
                    open_app_with_limits(&db, Arc::clone(&base), Arc::clone(&matrix), true, 64, 2);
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
                "{cut:?}: create cut must actually fire"
            );
            let (phys_ctx, phys_phase) = {
                let st = matrix.lock().unwrap();
                (st.physical_slot_context, st.physical_slot_phase)
            };
            verify_cold_start_inventory_contract(&db, 64, phys_ctx, phys_phase, cut);

            let reopened =
                open_app_with_limits(&db, Arc::clone(&base), Arc::clone(&matrix), false, 64, 2);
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
            let work_state = reopened.lifecycle_work_state(&create, &context).unwrap();
            let sandbox = work_state.local.map(|b| b.sandbox);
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
            let phase =
                sandbox.and_then(|id| journal.world().unwrap().sandbox_record(id).map(|r| r.phase));
            drop(journal);
            assert!(
                matches!(phase, Some(core::Phase::Running | core::Phase::Destroyed)),
                "{cut:?}: Create must converge to Running or Destroyed, got {phase:?}"
            );
            if phase == Some(core::Phase::Destroyed) {
                assert_all_slots_free(&db, 64, &format!("{cut:?} destroyed create"));
            } else {
                let app =
                    open_app_with_limits(&db, Arc::clone(&base), Arc::clone(&matrix), false, 64, 2);
                app.establish_lifecycle_host_epoch().unwrap();
                let unload = prepare_unload(&app, &base, &create);
                assert!(
                    app.advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node)
                        .unwrap()
                );
                let obs = app.observe_lifecycle_unloaded(&unload, &context).unwrap();
                assert!(
                    obs.outcome.unloaded().is_some(),
                    "{cut:?}: post-create Cycle-0 Diff Pause must reach Unloaded"
                );
                assert_eq!(
                    matrix.lock().unwrap().committed_payload_bytes.as_deref(),
                    Some(PAYLOAD),
                    "{cut:?}: post-create Pause must commit 0 B data loss"
                );
                drop(app);
                assert_all_slots_free(&db, 64, &format!("{cut:?} post-create pause"));
            }
            assert_base_template_never_retired();
            assert_template_untouched(&tpl, &tpl_digests, &format!("{cut:?}"));
        }
    }
}

#[allow(clippy::too_many_lines, reason = "cycle-0 pause crash matrix loop")]
fn run_cycle0_pause_cuts() {
    let mut pause_cuts = Vec::new();
    for cmd in [
        CommandCut::FreezeVm,
        CommandCut::SealSnapshot,
        CommandCut::CommitSnapshot,
        CommandCut::PostCommitStopVm,
        CommandCut::PostCommitCleanupVm,
        CommandCut::PostCommitCleanupSlot,
    ] {
        pause_cuts.push(CutPoint::BeforeCommand(cmd));
        pause_cuts.push(CutPoint::AfterCommand(cmd));
    }
    pause_cuts.push(CutPoint::HostSlotBeforeBeginPhysicalRelease);
    pause_cuts.push(CutPoint::HostSlotAfterBeginPhysicalRelease);

    for cut in pause_cuts {
        let dir = trusted_tempdir();
        let tpl_root = dir.path().join("templates");
        fs::create_dir(&tpl_root).unwrap();
        let tpl = build_sealed_template_dir(&tpl_root, "base-py", true);
        let tpl_digests = snapshot_template_digests(&tpl.dir);

        let db = dir.path().join("controller.db");
        let base = base_state();
        let matrix = Arc::new(Mutex::new(MatrixState::new(
            CutPoint::None,
            Some(tpl.clone()),
        )));
        let create = local::request();
        let context = local::context();
        let unload;
        {
            let app =
                open_app_with_limits(&db, Arc::clone(&base), Arc::clone(&matrix), true, 64, 2);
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
            matrix.lock().unwrap().set_cut(cut);
            unload = prepare_unload(&app, &base, &create);
            let _ = app.advance_recorded_lifecycle_unload(&unload, &unload.request.binding.node);
        }
        assert!(
            matrix.lock().unwrap().cut_fired,
            "{cut:?}: fault cut must actually fire during Cycle-0 Diff Pause"
        );
        let (phys_ctx, phys_phase) = {
            let st = matrix.lock().unwrap();
            (st.physical_slot_context, st.physical_slot_phase)
        };
        verify_cold_start_inventory_contract(&db, 64, phys_ctx, phys_phase, cut);

        let reopened =
            open_app_with_limits(&db, Arc::clone(&base), Arc::clone(&matrix), false, 64, 2);
        reopened.establish_lifecycle_host_epoch().unwrap();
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
        let pre_commit_before_effect = matches!(
            cut,
            CutPoint::BeforeCommand(
                CommandCut::FreezeVm | CommandCut::SealSnapshot | CommandCut::CommitSnapshot
            )
        );
        if pre_commit_before_effect {
            // Under NoUnsafeRedispatch, an unconfirmed pre-effect FreezeVm /
            // SealSnapshot / CommitSnapshot must never be blindly re-dispatched
            // or forged as Unloaded; source data remains untouched.
            assert!(
                matches!(
                    obs.outcome,
                    UnloadOutcome::Pending | UnloadOutcome::OriginalContinued { .. }
                ),
                "{cut:?}: pre-effect pre-commit cut must remain Pending or OriginalContinued, got {:?}",
                obs.outcome
            );
            drop(st);
            drop(reopened);
        } else if cut == CutPoint::AfterCommand(CommandCut::SealSnapshot) {
            // When SealSnapshot reply is lost after the worker completes (HTTP 204)
            // without committing the manifest, fail-live preserves the source VM
            // as OriginalContinued (or Unloaded if the receipt reconciled first).
            assert!(
                obs.outcome.unloaded().is_some() || obs.outcome.continued().is_some(),
                "{cut:?}: must converge to Paused(Unloaded) or fail-live OriginalContinued, got {:?}",
                obs.outcome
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
                drop(st);
                drop(reopened);
                assert_all_slots_free(&db, 64, &format!("{cut:?} unloaded pause"));
            } else {
                drop(st);
                drop(reopened);
            }
        } else {
            assert!(
                obs.outcome.unloaded().is_some(),
                "{cut:?}: post-effect / post-commit cut must converge to Paused(Unloaded), got {:?}",
                obs.outcome
            );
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
            drop(st);
            drop(reopened);
            assert_all_slots_free(&db, 64, &format!("{cut:?} unloaded pause"));
        }
        assert_base_template_never_retired();
        assert_template_untouched(&tpl, &tpl_digests, &format!("{cut:?}"));
    }
}

#[test]
fn template_cycle0_diff_pause_before_and_after_execute_cuts_preserve_base_and_data() {
    assert_base_template_never_retired();
    run_create_cuts_with_cycle0_pause();
    run_cycle0_pause_cuts();
}

fn assert_untrusted_tmp_bundle_fails_closed(owner: u32) {
    if !Path::new("/tmp").is_dir() {
        return;
    }
    let untrusted_tmp = tempfile::Builder::new()
        .prefix("sp-m2-untrusted-")
        .tempdir_in("/tmp")
        .unwrap();
    if check_trusted_path_for_owner(untrusted_tmp.path(), owner).is_err() {
        let untrusted = build_sealed_template_dir(untrusted_tmp.path(), "untrusted", true);
        assert_eq!(
            untrusted.inspect(),
            TemplateBundleInspection {
                vcpus_match: false,
                memory_match: false,
                kernel_digest_match: false,
                rootfs_digest_match: false,
                stamps_valid: false,
            },
            "bundle under untrusted /tmp ancestor must fail closed"
        );
    }
}

fn assert_template_bundle_validation_cases() {
    let tmp = trusted_tempdir();
    let valid = build_sealed_template_dir(tmp.path(), "valid", true);
    valid.assert_valid("valid sealed bundle");
    assert_untrusted_tmp_bundle_fails_closed(valid.owner);

    let mismatch = inspect_template_snapshot_bundle(
        &valid.dir,
        valid.owner,
        TEMPLATE_VCPUS + 1,
        TEMPLATE_MEMORY_MIB * 2,
        &"9".repeat(64),
        &"8".repeat(64),
    );
    assert_eq!(
        mismatch,
        TemplateBundleInspection {
            vcpus_match: false,
            memory_match: false,
            kernel_digest_match: false,
            rootfs_digest_match: false,
            stamps_valid: true,
        }
    );

    let unsealed = build_sealed_template_dir(tmp.path(), "unsealed", false);
    assert!(!unsealed.inspect().stamps_valid);

    for missing_file in BASE_TEMPLATE_FILES {
        let dir_name = format!("missing-{missing_file}");
        let spec = build_sealed_template_dir(tmp.path(), &dir_name, true);
        fs::set_permissions(&spec.dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_file(spec.dir.join(missing_file)).unwrap();
        fs::set_permissions(&spec.dir, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(
            !spec.inspect().stamps_valid,
            "removing {missing_file} must fail template inspection"
        );
    }

    for modified_file in [BASE_STATE_FILE, BASE_MEMORY_FILE, BASE_ROOTFS_FILE] {
        let dir_name = format!("modified-{modified_file}");
        let spec = build_sealed_template_dir(tmp.path(), &dir_name, true);
        fs::set_permissions(&spec.dir, fs::Permissions::from_mode(0o700)).unwrap();
        let target = spec.dir.join(modified_file);
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&target, b"tampered-len").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o400)).unwrap();
        fs::set_permissions(&spec.dir, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(
            !spec.inspect().stamps_valid,
            "modifying {modified_file} must fail template inspection"
        );
    }

    assert_b6_template_tamper_and_integrity_cases(tmp.path());
}

fn assert_b6_template_tamper_and_integrity_cases(root: &Path) {
    // Same-length 1-byte bitflip on any of the 3 artifacts must fail validation.
    for artifact in [BASE_STATE_FILE, BASE_MEMORY_FILE, BASE_ROOTFS_FILE] {
        let same_len_corrupt =
            build_sealed_template_dir(root, &format!("same-len-corrupt-{artifact}"), true);
        fs::set_permissions(&same_len_corrupt.dir, fs::Permissions::from_mode(0o700)).unwrap();
        let path = same_len_corrupt.dir.join(artifact);
        let mut bytes = fs::read(&path).unwrap();
        bytes[0] ^= 0xff;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&path, &bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        fs::set_permissions(&same_len_corrupt.dir, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(
            !same_len_corrupt.inspect().stamps_valid,
            "same-length 1-byte corruption on {artifact} must fail template inspection"
        );
        assert!(
            open_and_inspect_template_snapshot_bundle(
                &same_len_corrupt.dir,
                same_len_corrupt.owner,
                TEMPLATE_VCPUS,
                TEMPLATE_MEMORY_MIB,
                &same_len_corrupt.kernel_sha256,
                &same_len_corrupt.rootfs_sha256,
            )
            .is_err(),
            "same-length 1-byte corruption on {artifact} must fail open_and_inspect"
        );
        fs::set_permissions(&same_len_corrupt.dir, fs::Permissions::from_mode(0o700)).unwrap();
    }

    // Missing state_sha256, memory_sha256, or disk_sha256 in template-manifest.json must fail closed.
    for missing_digest in ["state_sha256", "memory_sha256", "disk_sha256"] {
        let spec =
            build_sealed_template_dir(root, &format!("missing-digest-{missing_digest}"), true);
        fs::set_permissions(&spec.dir, fs::Permissions::from_mode(0o700)).unwrap();
        let manifest_path = spec.dir.join(TEMPLATE_MANIFEST_FILE);
        let mut manifest: TemplateSnapshotManifest =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        match missing_digest {
            "state_sha256" => manifest.state_sha256 = None,
            "memory_sha256" => manifest.memory_sha256 = None,
            "disk_sha256" => manifest.disk_sha256 = None,
            _ => unreachable!(),
        }
        fs::set_permissions(&manifest_path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(
            &manifest_path,
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        fs::set_permissions(&manifest_path, fs::Permissions::from_mode(0o400)).unwrap();
        fs::set_permissions(&spec.dir, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(
            !spec.inspect().stamps_valid,
            "missing {missing_digest} must fail template inspection"
        );
        fs::set_permissions(&spec.dir, fs::Permissions::from_mode(0o700)).unwrap();
    }

    assert_b6_template_permissions_and_swap_cases(root);
}

fn assert_b6_template_permissions_and_swap_cases(root: &Path) {
    for bad_file_mode in [0o444_u32, 0o600_u32, 0o620_u32] {
        let writable_file =
            build_sealed_template_dir(root, &format!("bad-file-mode-{bad_file_mode:o}"), true);
        fs::set_permissions(&writable_file.dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(
            writable_file.dir.join(BASE_MEMORY_FILE),
            fs::Permissions::from_mode(bad_file_mode),
        )
        .unwrap();
        fs::set_permissions(&writable_file.dir, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(
            !writable_file.inspect().stamps_valid,
            "file mode {bad_file_mode:o} must fail BundleIntegrity"
        );
        fs::set_permissions(&writable_file.dir, fs::Permissions::from_mode(0o700)).unwrap();
    }

    for bad_dir_mode in [0o555_u32, 0o700_u32, 0o720_u32] {
        let writable_dir =
            build_sealed_template_dir(root, &format!("bad-dir-mode-{bad_dir_mode:o}"), true);
        fs::set_permissions(&writable_dir.dir, fs::Permissions::from_mode(bad_dir_mode)).unwrap();
        assert_eq!(
            writable_dir.inspect(),
            TemplateBundleInspection {
                vcpus_match: false,
                memory_match: false,
                kernel_digest_match: false,
                rootfs_digest_match: false,
                stamps_valid: false,
            },
            "dir mode {bad_dir_mode:o} must fail BundleIntegrity"
        );
        fs::set_permissions(&writable_dir.dir, fs::Permissions::from_mode(0o700)).unwrap();
    }

    // Hardlink nlink == 2 on any template artifact must fail BundleIntegrity.
    let hardlinked = build_sealed_template_dir(root, "hardlinked", true);
    fs::set_permissions(&hardlinked.dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::hard_link(
        hardlinked.dir.join(BASE_ROOTFS_FILE),
        root.join("extra-rootfs-link"),
    )
    .unwrap();
    fs::set_permissions(&hardlinked.dir, fs::Permissions::from_mode(0o500)).unwrap();
    assert!(!hardlinked.inspect().stamps_valid);
    fs::set_permissions(&hardlinked.dir, fs::Permissions::from_mode(0o700)).unwrap();

    // Open-once handle remains valid and pinned even if the path is swapped afterwards.
    let active_parent = root.join("swap-parent");
    fs::create_dir(&active_parent).unwrap();
    let swappable = build_sealed_template_dir(&active_parent, "bundle", true);
    let opened = open_and_inspect_template_snapshot_bundle(
        &swappable.dir,
        swappable.owner,
        TEMPLATE_VCPUS,
        TEMPLATE_MEMORY_MIB,
        &swappable.kernel_sha256,
        &swappable.rootfs_sha256,
    )
    .unwrap();
    assert!(opened.inspection().stamps_valid);
    let tampered = build_sealed_template_dir(&active_parent, "tampered-swap", true);
    fs::set_permissions(&tampered.dir, fs::Permissions::from_mode(0o700)).unwrap();
    let t_mem = tampered.dir.join(BASE_MEMORY_FILE);
    let mut t_bytes = fs::read(&t_mem).unwrap();
    t_bytes[0] ^= 0xff;
    fs::set_permissions(&t_mem, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&t_mem, &t_bytes).unwrap();
    fs::set_permissions(&t_mem, fs::Permissions::from_mode(0o400)).unwrap();
    fs::set_permissions(&tampered.dir, fs::Permissions::from_mode(0o500)).unwrap();
    let old_dir = active_parent.join("old-bundle");
    fs::rename(&swappable.dir, &old_dir).unwrap();
    fs::rename(&tampered.dir, &swappable.dir).unwrap();
    assert!(
        open_and_inspect_template_snapshot_bundle(
            &swappable.dir,
            swappable.owner,
            TEMPLATE_VCPUS,
            TEMPLATE_MEMORY_MIB,
            &swappable.kernel_sha256,
            &swappable.rootfs_sha256,
        )
        .is_err(),
        "swapped tampered bundle at original path must fail fresh open"
    );
    assert!(opened.inspection().stamps_valid);
    assert_eq!(opened.manifest().memory_bytes, TEMPLATE_MEMORY_BYTES);
    fs::set_permissions(&old_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&swappable.dir, fs::Permissions::from_mode(0o700)).unwrap();
}

#[allow(clippy::too_many_lines, reason = "6-case WAL lag admission table")]
fn assert_wal_lag_admission_cases() {
    let ctx = |vm: u64, expected_previous: Option<u64>| HostSlotContext {
        position: core::maintenance::slots::HostSlotId(0),
        expected_previous: expected_previous.map(core::VmId),
        binding: core::maintenance::slots::HostBinding {
            owner: core::TenantId(1),
            sandbox: core::SandboxId(1),
            generation: 1,
            vm: core::VmId(vm),
            network: core::NetSlotId(0),
        },
    };
    let first = ctx(1, None);
    let rebound = ctx(2, Some(1));

    let legal_cases = [
        (
            first,
            HostSlotPhase::Occupied,
            None,
            true,
            ContextPairAdmission::AdmitFreshInstall,
            StartupSlotLaunchAction::SkipSlot,
        ),
        (
            rebound,
            HostSlotPhase::Occupied,
            Some((first, HostSlotPhase::Free)),
            true,
            ContextPairAdmission::AdmitRebindAfterFree,
            StartupSlotLaunchAction::SkipSlot,
        ),
        (
            first,
            HostSlotPhase::Occupied,
            Some((first, HostSlotPhase::Occupied)),
            false,
            ContextPairAdmission::AdmitExactMatch,
            StartupSlotLaunchAction::IncludeLaunchOptions,
        ),
        (
            first,
            HostSlotPhase::Releasing,
            Some((first, HostSlotPhase::Occupied)),
            false,
            ContextPairAdmission::AdmitReleaseLagOccupied,
            StartupSlotLaunchAction::IncludeLaunchOptions,
        ),
        (
            first,
            HostSlotPhase::Releasing,
            Some((first, HostSlotPhase::Releasing)),
            false,
            ContextPairAdmission::AdmitReleaseLagRetiring,
            StartupSlotLaunchAction::SkipSlot,
        ),
        (
            first,
            HostSlotPhase::Releasing,
            Some((first, HostSlotPhase::Free)),
            false,
            ContextPairAdmission::AdmitReleaseLagRetiring,
            StartupSlotLaunchAction::SkipSlot,
        ),
        (
            first,
            HostSlotPhase::Free,
            Some((first, HostSlotPhase::Free)),
            false,
            ContextPairAdmission::AdmitFreeTombstone,
            StartupSlotLaunchAction::SkipSlot,
        ),
    ];

    for (durable, durable_phase, observed, can_install, expected_admission, expected_launch) in
        legal_cases
    {
        assert_eq!(
            audit_host_slot_context_pair(durable, durable_phase, observed, can_install),
            expected_admission
        );
        assert_eq!(
            startup_slot_launch_action(durable_phase, observed.map(|(_, p)| p)),
            expected_launch
        );
    }

    assert_eq!(
        audit_host_slot_context_pair(first, HostSlotPhase::Occupied, None, false),
        ContextPairAdmission::RejectInstallForbidden
    );
    assert_eq!(
        audit_host_slot_context_pair(
            ctx(1, Some(1)),
            HostSlotPhase::Occupied,
            Some((first, HostSlotPhase::Free)),
            true
        ),
        ContextPairAdmission::RejectNonMonotoneVmId
    );
    assert_eq!(
        audit_host_slot_context_pair(
            first,
            HostSlotPhase::Free,
            Some((first, HostSlotPhase::Occupied)),
            false
        ),
        ContextPairAdmission::RejectInvalidPhaseLag
    );
}

#[test]
fn prewarm_startup_disjointness_and_base_template_pin_regression() {
    assert!(!allow_artifact_retirement(false, false));
    assert!(allow_artifact_retirement(false, true));
    assert!(!allow_artifact_retirement(true, false));
    assert!(!allow_artifact_retirement(true, true));

    assert_template_bundle_validation_cases();
    assert_wal_lag_admission_cases();
}

#[allow(clippy::too_many_lines, reason = "end-to-end slots=1 iron triangle")]
fn run_slots_1_iron_triangle(
    db_worker: &Path,
    base_worker: &Arc<Mutex<State>>,
    matrix_worker: &Arc<Mutex<MatrixState>>,
    tpl_worker: &TemplateBundleSpec,
    tpl_digests: &[[u8; 32]; 4],
) {
    let create = local::request();
    let context = local::context();
    let node = create.request.binding.node.clone();

    // 1. Create on slots=1, retention_slots=1.
    let app = open_app_with_limits(
        db_worker,
        Arc::clone(base_worker),
        Arc::clone(matrix_worker),
        true,
        1,
        1,
    );
    app.record_lifecycle_intent(&create, &context).unwrap();
    app.establish_lifecycle_host_epoch().unwrap();
    let created = app
        .advance_lifecycle_create_with_verification(
            &create,
            &context,
            Some(local::fixture::template()),
            local::fixture::compute(),
            None,
        )
        .unwrap();
    let sandbox = created.local.unwrap().sandbox;
    assert_eq!(
        app.internal_free_resources(&node, local::fixture::compute())
            .unwrap()
            .1
            .instances,
        0
    );

    // 2. Cycle-0 Diff Pause (Unload) frees the single execution slot while
    //    retaining the single retention slot.
    let unload = prepare_unload(&app, base_worker, &create);
    assert!(
        app.advance_recorded_lifecycle_unload(&unload, &node)
            .unwrap()
    );
    let unloaded = app.observe_lifecycle_unloaded(&unload, &context).unwrap();
    assert!(unloaded.outcome.unloaded().is_some());
    assert_eq!(
        matrix_worker
            .lock()
            .unwrap()
            .committed_payload_bytes
            .as_deref(),
        Some(PAYLOAD)
    );
    drop(app);
    assert_all_slots_free(db_worker, 1, "after Cycle-0 Diff Pause on slots=1");

    // 3. SQLite reopen + Resume on the same slots=1, retention_slots=1 host.
    let reopened = open_app_with_limits(
        db_worker,
        Arc::clone(base_worker),
        Arc::clone(matrix_worker),
        false,
        1,
        1,
    );
    reopened.establish_lifecycle_host_epoch().unwrap();
    let _ = reopened.recover_on_startup();

    let mut resume = unload.clone();
    resume.accepted_version = 3;
    resume.request.binding.expected = ExpectedSession::Version(2);
    resume.request.binding.key.sequence = 3.try_into().unwrap();
    resume.request.operation = LifecycleOperation::Resume {
        source_incarnation: 101.try_into().unwrap(),
        capture: 1.try_into().unwrap(),
        target_incarnation: 102.try_into().unwrap(),
        manifest_digest: ContentDigest::from_sha256(MANIFEST_DIGEST),
    };
    reopened.record_lifecycle_intent(&resume, &context).unwrap();
    assert!(
        reopened
            .advance_recorded_lifecycle_resume(&resume, &node, local::fixture::compute())
            .unwrap()
    );
    let resume_obs = reopened
        .observe_lifecycle_resume(&resume, &context)
        .unwrap();
    assert!(
        matches!(
            resume_obs.readiness,
            CurrentResumeReadiness::Observed { .. }
        ),
        "expected Observed readiness after Resume, got {:?}",
        resume_obs.readiness
    );
    assert_eq!(
        matrix_worker
            .lock()
            .unwrap()
            .committed_payload_bytes
            .as_deref(),
        Some(PAYLOAD)
    );

    drop(reopened);

    let reserve = local::CLEANUP_BYTES + 1000;
    let host_cfg =
        local::fixture::complete_fixture::host(db_worker, NAMESPACE, 1, 2 * 1024 * 1024, reserve);
    let mid_journal = ControllerJournal::open_complete(
        db_worker,
        NAMESPACE,
        host_cfg.clone(),
        local::maintenance(),
        0,
    )
    .unwrap();
    let mid_world = mid_journal.world().unwrap();
    let mid_row = mid_world.sandbox_record(sandbox).unwrap();
    assert_eq!(mid_row.phase, core::Phase::Running);
    assert_eq!(mid_row.generation, 2);
    assert!(mid_row.durable_snapshot.is_some());
    drop(mid_journal);

    let reopened = open_app_with_limits(
        db_worker,
        Arc::clone(base_worker),
        Arc::clone(matrix_worker),
        false,
        1,
        1,
    );
    reopened.establish_lifecycle_host_epoch().unwrap();
    let _ = reopened.recover_on_startup();

    // 4. Destroy + verify slot Free and zero leaks.
    let mut destroy = resume;
    destroy.accepted_version = 4;
    destroy.request.binding.expected = ExpectedSession::Version(3);
    destroy.request.binding.key.sequence = 4.try_into().unwrap();
    destroy.request.operation = LifecycleOperation::Destroy {};
    reopened
        .record_lifecycle_intent(&destroy, &context)
        .unwrap();
    let _ = reopened.accept_due_work();
    assert!(reopened.advance_current_workflow(sandbox).unwrap());
    assert_eq!(reopened.maintain().unwrap().retired_sandboxes, 1);
    assert!(
        reopened
            .lifecycle_destroy_cleaned(&destroy, &context)
            .unwrap()
    );
    assert!(reopened.pending_workflows().unwrap().is_empty());
    let cleaned = TerminalLifecycleObservation {
        request: destroy,
        status: TerminalStatus::Cleaned,
    };
    reopened
        .confirm_lifecycle_terminal(&cleaned, &context)
        .unwrap();
    reopened
        .close_lifecycle_window(&LifecycleWindowClose { terminal: cleaned }, &context)
        .unwrap();
    assert_eq!(
        reopened
            .internal_free_resources(&node, local::fixture::compute())
            .unwrap()
            .1
            .instances,
        1
    );
    drop(reopened);

    let journal =
        ControllerJournal::open_complete(db_worker, NAMESPACE, host_cfg, local::maintenance(), 0)
            .unwrap();
    let world = journal.world().unwrap();
    assert!(world.sandbox_record(sandbox).is_none());
    assert!(journal.lifecycle_source_work(&node).unwrap().is_empty());
    assert!(journal.uncertain_actions().unwrap().is_empty());
    drop(journal);
    assert_all_slots_free(db_worker, 1, "after Destroy on slots=1");
    assert_template_untouched(tpl_worker, tpl_digests, "slots=1 iron triangle");
}

#[test]
fn slots_1_retention_1_cycle0_template_pause_resume_destroy_no_deadlock() {
    let dir = trusted_tempdir();
    let tpl_root = dir.path().join("templates");
    fs::create_dir(&tpl_root).unwrap();
    let tpl = build_sealed_template_dir(&tpl_root, "base-py", true);
    let tpl_digests = snapshot_template_digests(&tpl.dir);
    let db = dir.path().join("controller.db");
    let base = base_state();
    let matrix = Arc::new(Mutex::new(MatrixState::new(
        CutPoint::None,
        Some(tpl.clone()),
    )));

    let (done_tx, done_rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        run_slots_1_iron_triangle(&db, &base, &matrix, &tpl, &tpl_digests);
        done_tx.send(()).unwrap();
    });

    done_rx
        .recv_timeout(Duration::from_secs(15))
        .expect("slots=1 retention=1 Cycle-0 template->pause->reopen->resume->destroy deadlocked");
    handle.join().unwrap();
}

#[test]
fn template_bundle_tamper_refused_and_never_retires_base() {
    assert_base_template_never_retired();

    let tmp = trusted_tempdir();
    let tpl_root = tmp.path().join("templates");
    fs::create_dir(&tpl_root).unwrap();
    let sealed_tpl = build_sealed_template_dir(&tpl_root, "base-py", true);
    let before_digests = snapshot_template_digests(&sealed_tpl.dir);
    sealed_tpl.assert_valid("initial sealed template");

    // When running as root, test `SnapshotStore::retire_capture_material`
    // directly against a store containing each of the 4 base template artifact
    // names (works on ext4/tmpfs without requiring XFS).
    let store_dir = tmp.path().join("snapshot-store");
    fs::create_dir(&store_dir).unwrap();
    fs::set_permissions(&store_dir, fs::Permissions::from_mode(0o700)).unwrap();
    match SnapshotStore::open(&store_dir) {
        Ok(store) => {
            for (idx, artifact) in BASE_TEMPLATE_FILES.iter().enumerate() {
                let key = [0x30_u8.wrapping_add(u8::try_from(idx).unwrap()); 32];
                let stage = store.begin(key).unwrap();
                drop(stage);
                let plan = store.capture_retirement_plan(key).unwrap();
                let stage_path = store_dir.join(format!("staging-{}", hex_32(key)));
                write_readonly_file(&stage_path.join(artifact), 64, b"protected-base", 0o400);
                let err = store.retire_capture_material(&plan).unwrap_err();
                assert!(
                    matches!(
                        err,
                        RuntimeError::IdentityMismatch("base template artifact cannot be retired")
                    ),
                    "expected base template retirement refusal for {artifact}, got {err:?}"
                );
                assert!(stage_path.join(artifact).exists());
            }
        }
        Err(RuntimeError::IdentityMismatch("snapshot store requires root controller")) => {
            // Non-root test run: `SnapshotStore::open` enforces euid == 0.
            // Continue validating `allow_artifact_retirement` and tamper detection
            // on the sealed base template directory below.
        }
        Err(other) => panic!("unexpected SnapshotStore::open error: {other:?}"),
    }

    // Tampering with any of the 4 base template files in an isolated copy must
    // fail `inspect_template_snapshot_bundle` cleanly, while the original
    // sealed base template files remain byte-identical on disk.
    for artifact in BASE_TEMPLATE_FILES {
        let copy = build_sealed_template_dir(&tpl_root, &format!("tamper-{artifact}"), true);
        fs::set_permissions(&copy.dir, fs::Permissions::from_mode(0o700)).unwrap();
        let target = copy.dir.join(artifact);
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&target, b"tampered-artifact-bytes").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o400)).unwrap();
        fs::set_permissions(&copy.dir, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(
            !copy.inspect().stamps_valid,
            "tampering {artifact} must fail template inspection"
        );
    }

    assert_template_untouched(
        &sealed_tpl,
        &before_digests,
        "after retirement refusal and tamper checks",
    );
}

fn hex_32(bytes: [u8; 32]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(64);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}
