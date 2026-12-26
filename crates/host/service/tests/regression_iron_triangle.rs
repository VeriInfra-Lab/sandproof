//! Black-box iron-triangle regression suite on `HostLifecycle` with real `SQLite`:
//! 1. `slots=1, retention_slots=1` full `Create -> Pause -> Resume -> Destroy`;
//! 2. Idle paused scheduler does not busy-spin;
//! 3. Window rotation reuses a single retention lane across `SQLite` reopen.
#[allow(
    dead_code,
    reason = "shared original application fixture serves several executables"
)]
#[path = "../../controller/service/tests/support/lifecycle_application.rs"]
mod local;

use local::fixture::{State, TestClock, TestEpoch, TestHost};
use sandbox_controller_core::{self as core, maintenance::slots::HostSlotPhase};
use sandproof_controller_service::{
    ControllerJournal, HostEvidence, HostSlotContext, InternalTemplate, NeverCrash,
    WorkerTransportError,
    application::{
        ApplicationConfig, ApplicationError, Clock, ControllerApplication, DataRelay, HostCapacity,
        HostSlots, LaunchConfiguration, TemplateArtifacts, WorkEvidence, WorkExecution,
        WorkRecovery,
    },
    capture::{
        CaptureRequestEndObservation, CaptureRequestEndOutcome, CaptureWorkerBinding,
        CommittedCaptureExpectation, FullCaptureLaunchPermit, FullCaptureResult,
        FullCaptureWorkRequest, OriginalContinueExitObservation, OriginalContinueWorkRequest,
        PauseWorkRequest, PreparedFullCapture, RawSourceObservation, RestoreActivationPermit,
        RestoreCandidateExitObservation, RestoreWorkRequest, SourceObservationRequirement,
        SourceProcessIdentity,
    },
    physical_storage::{PhysicalPool, PhysicalStorageProfile},
    template_registry::CandidateVerification,
    templates::TemplateBinding,
};
use sandproof_host_service::{DriveReport, DriverConfig, HostLifecycle, TemplateSource};
use sandproof_internal::LifecycleReceiver;
use sandproof_protocol::{
    ResourceEvidence, ResourceRef, WorkAction, WorkOutcome, WorkReceipt,
    internal::lifecycle::CreateBinding,
    lifecycle::{
        AcceptedLifecycleIntent, ContentDigest, ExpectedSession, LifecycleOperation,
        LifecycleWindowClose, TerminalLifecycleObservation, TerminalStatus, VmCompatibility,
        WritableDrive,
    },
};
use std::{
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicI64},
    time::Duration,
};

const NS: &str = "0123456789abcdef";
const MANIFEST_DIGEST: [u8; 32] = [77; 32];

struct Templates;
impl TemplateSource for Templates {
    fn bound(&self, binding: &CreateBinding) -> Result<InternalTemplate, ApplicationError> {
        let original = local::fixture::template();
        if binding.template_revision != original.revision
            || binding.template_digest != original.digest
        {
            return Err(ApplicationError::NotFound);
        }
        Ok(original)
    }
}

fn driver_config(interval: Duration) -> DriverConfig {
    DriverConfig {
        node: local::config().node,
        compute: local::fixture::compute(),
        interval,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct IronEvidence {
    resource: ResourceRef,
    command: core::Command,
    source: Option<SourceProcessIdentity>,
}

impl ResourceEvidence for IronEvidence {
    fn resource(&self) -> &ResourceRef {
        &self.resource
    }
}

impl HostEvidence for IronEvidence {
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
        self.capture_manifest_digest(command).map(|_| 4096)
    }
}

#[derive(Default)]
struct IronState {
    physical_sealed: bool,
    observed_slots: Vec<HostSlotPhase>,
}

struct IronPreparedCapture {
    action: WorkAction<core::EffectId>,
    binding: CaptureWorkerBinding,
    state: Arc<Mutex<IronState>>,
}

impl PreparedFullCapture<IronEvidence> for IronPreparedCapture {
    fn binding(&self) -> CaptureWorkerBinding {
        self.binding.clone()
    }

    fn release(
        self: Box<Self>,
        _permit: FullCaptureLaunchPermit,
    ) -> FullCaptureResult<IronEvidence> {
        self.state.lock().unwrap().physical_sealed = true;
        FullCaptureResult::Captured(IronHost::receipt(&self.action, None))
    }
}

struct IronHost {
    base: TestHost,
    state: Arc<Mutex<IronState>>,
}

impl IronHost {
    fn receipt(
        action: &WorkAction<core::EffectId>,
        source: Option<SourceProcessIdentity>,
    ) -> WorkReceipt<IronEvidence> {
        WorkReceipt {
            identity: action.identity.clone(),
            outcome: WorkOutcome::ObservedSuccess(IronEvidence {
                resource: action.identity.resource.clone(),
                command: action.command.command().clone(),
                source,
            }),
        }
    }
}

impl WorkEvidence for IronHost {
    type Evidence = IronEvidence;
}

impl WorkExecution for IronHost {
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
        Ok(Box::new(IronPreparedCapture {
            action: action.clone(),
            binding,
            state: Arc::clone(&self.state),
        }))
    }

    fn execute_lifecycle_capture_action(
        &self,
        action: &WorkAction<core::EffectId>,
        _full: &FullCaptureWorkRequest,
        _source: &SourceObservationRequirement,
        _worker: Option<&CaptureWorkerBinding>,
        _committed: Option<&CommittedCaptureExpectation>,
    ) -> Result<WorkReceipt<Self::Evidence>, WorkerTransportError> {
        Ok(Self::receipt(action, None))
    }

    fn execute_lifecycle_restore_action(
        &self,
        action: &WorkAction<core::EffectId>,
        _work: &RestoreWorkRequest,
        _activation: Option<&RestoreActivationPermit>,
    ) -> Result<WorkReceipt<Self::Evidence>, WorkerTransportError> {
        let source = self.base.0.lock().unwrap().source.clone();
        Ok(Self::receipt(action, source))
    }

    fn retire_lifecycle_material(
        &self,
        request: &sandproof_controller_service::capture::CaptureMaterialRetirementRequest,
        plan: &[u8],
        _permit: &sandproof_controller_service::capture::MaterialRetirementPermit,
    ) -> Result<
        sandproof_controller_service::capture::MaterialRetirementObservation,
        ApplicationError,
    > {
        use sha2::{Digest, Sha256};
        Ok(
            sandproof_controller_service::capture::MaterialRetirementObservation {
                work_binding: request
                    .binding_digest()
                    .map_err(|_| ApplicationError::Invalid)?,
                plan_binding: ContentDigest::from_sha256(Sha256::digest(plan).into()),
            },
        )
    }

    fn execute(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<WorkReceipt<Self::Evidence>, WorkerTransportError> {
        let source = self.base.0.lock().unwrap().source.clone();
        Ok(Self::receipt(action, source))
    }
}

impl WorkRecovery for IronHost {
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
        if !self.state.lock().unwrap().physical_sealed {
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
        _committed: Option<&CommittedCaptureExpectation>,
    ) -> Option<WorkReceipt<Self::Evidence>> {
        Some(Self::receipt(action, None))
    }

    fn prepare_lifecycle_material_retirement(
        &self,
        _request: &sandproof_controller_service::capture::CaptureMaterialRetirementRequest,
    ) -> Result<Vec<u8>, ApplicationError> {
        Ok(b"iron-triangle-material-plan".to_vec())
    }

    fn observe_lifecycle_restore_action(
        &self,
        action: &WorkAction<core::EffectId>,
        _work: &RestoreWorkRequest,
    ) -> Option<WorkReceipt<Self::Evidence>> {
        let source = self.base.0.lock().unwrap().source.clone();
        Some(Self::receipt(action, source))
    }

    fn observe(&self, action: &WorkAction<core::EffectId>) -> Option<WorkReceipt<Self::Evidence>> {
        let source = self.base.0.lock().unwrap().source.clone();
        Some(Self::receipt(action, source))
    }

    fn reclaim_incomplete_prepare(
        &self,
        _action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        Ok(())
    }

    fn reclaim_incomplete_cleanup(
        &self,
        _action: &WorkAction<core::EffectId>,
    ) -> Result<(), ApplicationError> {
        Ok(())
    }
}

impl HostSlots for IronHost {
    fn bind_host_slot(
        &self,
        context: &HostSlotContext,
        may_install: bool,
    ) -> Result<(), ApplicationError> {
        self.base.bind_host_slot(context, may_install)?;
        self.state
            .lock()
            .unwrap()
            .observed_slots
            .push(HostSlotPhase::Occupied);
        Ok(())
    }

    fn release_host_slot(&self, context: &HostSlotContext) -> Result<(), ApplicationError> {
        self.base.release_host_slot(context)?;
        self.state
            .lock()
            .unwrap()
            .observed_slots
            .push(HostSlotPhase::Free);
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

impl DataRelay for IronHost {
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

impl HostCapacity for IronHost {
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

impl LaunchConfiguration for IronHost {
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

impl TemplateArtifacts for IronHost {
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

fn open_single_slot_app(
    db: &Path,
    base: Arc<Mutex<State>>,
    iron: Arc<Mutex<IronState>>,
    provision: bool,
) -> Arc<ControllerApplication<IronHost>> {
    let reserve = local::CLEANUP_BYTES + 1000;
    let mut inbox = local::config();
    inbox.max_sessions = 1;
    let host_cfg = local::fixture::complete_fixture::host(db, NS, 1, 2 * 1024 * 1024, reserve);
    let mut journal =
        ControllerJournal::open_complete(db, NS, host_cfg, local::maintenance(), 0).unwrap();
    if provision {
        journal
            .initialize_lifecycle_inbox(inbox, local::source_limits(), &mut NeverCrash)
            .unwrap();
    }
    let app_config = ApplicationConfig {
        public_ipv4_enabled: false,
        limits: sandproof_controller_service::AdmissionLimits {
            max_active_global: 1,
            max_active_per_tenant: 1,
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
    let app = Arc::new(
        ControllerApplication::new(
            journal,
            IronHost {
                base: TestHost(base),
                state: iron,
            },
            app_config,
        )
        .with_clock(Arc::new(TestClock(AtomicI64::new(10))) as Arc<dyn Clock>),
    );
    app.establish_lifecycle_host_epoch().unwrap();
    app
}

fn prepare_unload(
    app: &ControllerApplication<IronHost>,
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

fn assert_all_slots_free(db: &Path) {
    let reserve = local::CLEANUP_BYTES + 1000;
    let host_cfg = local::fixture::complete_fixture::host(db, NS, 1, 2 * 1024 * 1024, reserve);
    let journal =
        ControllerJournal::open_complete(db, NS, host_cfg, local::maintenance(), 0).unwrap();
    assert!(
        journal
            .host_slot_inventory()
            .unwrap()
            .iter()
            .all(|(_, phase)| *phase == HostSlotPhase::Free),
        "all physical host slots must be Free"
    );
}

async fn drive_until_advanced(host: &HostLifecycle<IronHost>, cfg: &DriverConfig) -> DriveReport {
    let mut report = DriveReport::default();
    for _ in 0..4 {
        report = host
            .drive_once(cfg.clone(), Arc::new(Templates))
            .await
            .unwrap();
        if report.advanced > 0 || report.unavailable == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    report
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "full single-slot host lifecycle test"
)]
async fn iron_triangle_one_slot_one_retention_lane_full_create_pause_resume_destroy() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("controller.db");
    let base = base_state();
    let iron = Arc::new(Mutex::new(IronState::default()));
    let app = open_single_slot_app(&db, Arc::clone(&base), Arc::clone(&iron), true);
    let host = HostLifecycle::new(Arc::clone(&app));
    let ctx = local::context();
    let cfg = driver_config(Duration::from_millis(100));

    // Create -> Running on slots=1, retention_slots=1.
    let create = local::request();
    host.record_lifecycle(create.clone(), ctx.clone())
        .await
        .unwrap();
    drive_until_advanced(&host, &cfg).await;

    // Pause / Unload -> Unloaded.
    let unload = prepare_unload(&app, &base, &create);
    drive_until_advanced(&host, &cfg).await;
    let unloaded = app.observe_lifecycle_unloaded(&unload, &ctx).unwrap();
    assert!(unloaded.outcome.unloaded().is_some());
    assert!(
        app.lifecycle_pending_unloads(&cfg.node).unwrap().is_empty(),
        "paused sandbox must not stay pending unload"
    );

    // While paused on slots=1, retention_slots=1:
    // free.instances == 0 (all retention lanes occupied), but free_execution_slots == 1.
    let (_, free, free_exec_slots) = host
        .free_capacity(cfg.node.clone(), cfg.compute)
        .await
        .unwrap();
    assert_eq!(free.instances, 0);
    assert_eq!(free_exec_slots, 1);

    // Resume -> Running.
    let mut resume = create.clone();
    resume.accepted_version = 3;
    resume.request.binding.expected = ExpectedSession::Version(2);
    resume.request.binding.key.sequence = 3.try_into().unwrap();
    resume.request.operation = LifecycleOperation::Resume {
        source_incarnation: 101.try_into().unwrap(),
        capture: 1.try_into().unwrap(),
        manifest_digest: ContentDigest::from_sha256(MANIFEST_DIGEST),
        target_incarnation: 102.try_into().unwrap(),
    };
    host.record_lifecycle(resume.clone(), ctx.clone())
        .await
        .unwrap();
    drive_until_advanced(&host, &cfg).await;
    assert!(
        app.lifecycle_pending_resumes(&cfg.node).unwrap().is_empty(),
        "resumed sandbox must complete pending resume"
    );

    // Destroy -> Cleaned -> confirm_terminal -> close_window.
    let mut destroy = create.clone();
    destroy.accepted_version = 4;
    destroy.request.binding.expected = ExpectedSession::Version(3);
    destroy.request.binding.key.sequence = 4.try_into().unwrap();
    destroy.request.operation = LifecycleOperation::Destroy {};
    host.record_lifecycle(destroy.clone(), ctx.clone())
        .await
        .unwrap();
    let cleaned = TerminalLifecycleObservation {
        request: destroy,
        status: TerminalStatus::Cleaned,
    };
    let mut obs = host
        .observe_terminal(cleaned.request.clone(), ctx.clone())
        .await
        .unwrap();
    for _ in 0..3 {
        if obs == cleaned {
            break;
        }
        host.drive_once(cfg.clone(), Arc::new(Templates))
            .await
            .unwrap();
        obs = host
            .observe_terminal(cleaned.request.clone(), ctx.clone())
            .await
            .unwrap();
    }
    assert_eq!(obs, cleaned);
    assert!(
        host.confirm_terminal(cleaned.clone(), ctx.clone())
            .await
            .unwrap()
            .matches(&cleaned)
    );
    let close = LifecycleWindowClose { terminal: cleaned };
    assert!(
        host.close_window(close.clone(), ctx)
            .await
            .unwrap()
            .matches(&close)
    );
    drop((host, app));
    assert_all_slots_free(&db);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iron_triangle_idle_paused_scheduler_does_not_busy_spin() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("controller.db");
    let base = base_state();
    let iron = Arc::new(Mutex::new(IronState::default()));
    let app = open_single_slot_app(&db, Arc::clone(&base), Arc::clone(&iron), true);
    let host = HostLifecycle::new(Arc::clone(&app));
    let ctx = local::context();
    let cfg = driver_config(Duration::from_millis(200));

    let create = local::request();
    host.record_lifecycle(create.clone(), ctx.clone())
        .await
        .unwrap();
    drive_until_advanced(&host, &cfg).await;
    let unload = prepare_unload(&app, &base, &create);
    drive_until_advanced(&host, &cfg).await;
    assert!(
        app.observe_lifecycle_unloaded(&unload, &ctx)
            .unwrap()
            .outcome
            .unloaded()
            .is_some()
    );

    let scans_before = host.scan_count();
    let (stop, shutdown) = tokio::sync::watch::channel(false);
    let driver_host = host.clone();
    let driver_cfg = cfg.clone();
    let task = tokio::spawn(async move {
        driver_host
            .run_driver(driver_cfg, Arc::new(Templates), shutdown)
            .await
    });
    tokio::time::sleep(Duration::from_millis(350)).await;
    let scans_after = host.scan_count();
    stop.send(true).unwrap();
    task.await.unwrap().unwrap();

    assert!(
        scans_after.saturating_sub(scans_before) <= 3,
        "idle paused scheduler busy-spun: before={scans_before}, after={scans_after}"
    );
    assert_eq!(host.active_work(), 0);
    assert_eq!(
        host.drive_once(cfg, Arc::new(Templates)).await.unwrap(),
        DriveReport {
            scanned: 0,
            advanced: 0,
            unavailable: 0,
        }
    );
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "window rotation across SQLite reopen"
)]
async fn iron_triangle_window_rotation_reuses_single_retention_lane_across_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("controller.db");
    let base = base_state();
    let iron = Arc::new(Mutex::new(IronState::default()));
    let ctx = local::context();
    let cfg = driver_config(Duration::from_millis(100));
    let session1 = local::request();
    let close;
    {
        let app = open_single_slot_app(&db, Arc::clone(&base), Arc::clone(&iron), true);
        let host = HostLifecycle::new(Arc::clone(&app));
        host.record_lifecycle(session1.clone(), ctx.clone())
            .await
            .unwrap();
        drive_until_advanced(&host, &cfg).await;
        let mut destroy = session1.clone();
        destroy.accepted_version = 2;
        destroy.request.binding.expected = ExpectedSession::Version(1);
        destroy.request.binding.key.sequence = 2.try_into().unwrap();
        destroy.request.operation = LifecycleOperation::Destroy {};
        host.record_lifecycle(destroy.clone(), ctx.clone())
            .await
            .unwrap();
        let cleaned = TerminalLifecycleObservation {
            request: destroy,
            status: TerminalStatus::Cleaned,
        };
        let mut obs = host
            .observe_terminal(cleaned.request.clone(), ctx.clone())
            .await
            .unwrap();
        for _ in 0..3 {
            if obs == cleaned {
                break;
            }
            host.drive_once(cfg.clone(), Arc::new(Templates))
                .await
                .unwrap();
            obs = host
                .observe_terminal(cleaned.request.clone(), ctx.clone())
                .await
                .unwrap();
        }
        assert_eq!(obs, cleaned);
        assert!(
            host.confirm_terminal(cleaned.clone(), ctx.clone())
                .await
                .unwrap()
                .matches(&cleaned)
        );
        close = LifecycleWindowClose { terminal: cleaned };
        assert!(
            host.close_window(close.clone(), ctx.clone())
                .await
                .unwrap()
                .matches(&close)
        );
    }

    // Reopen SQLite: old window 1 Create is refused; rotated window 2 succeeds.
    let reopened_app = open_single_slot_app(&db, Arc::clone(&base), Arc::clone(&iron), false);
    let reopened_host = HostLifecycle::new(Arc::clone(&reopened_app));
    assert!(
        reopened_host
            .close_window(close.clone(), ctx.clone())
            .await
            .unwrap()
            .matches(&close)
    );
    assert!(
        reopened_host
            .record_lifecycle(session1.clone(), ctx.clone())
            .await
            .is_err(),
        "retired window 1 Create must be rejected after reopen"
    );

    let mut rotated_session = session1;
    rotated_session.request.binding.session = "session-rotated".try_into().unwrap();
    rotated_session.request.binding.key.sequence = 3.try_into().unwrap();
    rotated_session.request.binding.key.owner = "account-beta".try_into().unwrap();
    rotated_session.retention.window = 2.try_into().unwrap();
    reopened_host
        .record_lifecycle(rotated_session.clone(), ctx.clone())
        .await
        .unwrap();
    drive_until_advanced(&reopened_host, &cfg).await;

    let mut rotated_destroy = rotated_session;
    rotated_destroy.accepted_version = 2;
    rotated_destroy.request.binding.expected = ExpectedSession::Version(1);
    rotated_destroy.request.binding.key.sequence = 4.try_into().unwrap();
    rotated_destroy.request.operation = LifecycleOperation::Destroy {};
    reopened_host
        .record_lifecycle(rotated_destroy.clone(), ctx.clone())
        .await
        .unwrap();
    for _ in 0..3 {
        if reopened_host
            .observe_terminal(rotated_destroy.clone(), ctx.clone())
            .await
            .unwrap()
            .status
            == TerminalStatus::Cleaned
        {
            break;
        }
        reopened_host
            .drive_once(cfg.clone(), Arc::new(Templates))
            .await
            .unwrap();
    }
    assert_eq!(
        reopened_host
            .observe_terminal(rotated_destroy, ctx)
            .await
            .unwrap()
            .status,
        TerminalStatus::Cleaned
    );
    drop((reopened_host, reopened_app));
    assert_all_slots_free(&db);
}
