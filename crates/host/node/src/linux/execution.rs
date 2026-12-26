//! Mutations and their adjacent original physical preconditions.
use super::{
    Duration, ENVD_URL, Fence, File, HostObservation, HotFanoutTemplate, Instant, LinuxWorker,
    NodeResult, Observation, ObservedResult, RuntimeError, SlotBinding, Stdio, UnknownReason,
    VmState, WorkAction, WorkOutcome, WorkReceipt, WorkerTransportError, check_trusted_path, core,
    decisions, fence_can_advance, fs, node_staging, thread,
};
#[path = "initial_listener.rs"]
mod initial_listener;
use initial_listener::InitialBinding;
use sandproof_controller_service::application::fault::{FaultContext, FaultRecord, FaultStage};
use std::{
    error::Error,
    fmt::{self, Write as _},
    io::{self, Read as _, Write},
    time::{SystemTime, UNIX_EPOCH},
};

fn generate_entropy_seed_hex() -> NodeResult<String> {
    let mut bytes = [0_u8; 32];
    let mut urandom = File::open("/dev/urandom")?;
    urandom.read_exact(&mut bytes)?;
    let mut hex = String::with_capacity(64);
    for byte in bytes {
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

fn current_unix_ms() -> NodeResult<u64> {
    let duration = SystemTime::now().duration_since(UNIX_EPOCH)?;
    Ok(u64::try_from(duration.as_millis())?)
}

const DONOR_PROBE: &[u8] = br#"{"operation":"probe"}"#;
const DONOR_ATTEMPT: Duration = Duration::from_secs(2);
const DONOR_POLL: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ActivationCheck {
    ActionIdentity,
    Fence,
    SlotBinding,
    RunningVm,
    GuestCredential,
    EnvdHealth,
    EnvdInit,
    EnvdFileAccess,
    TemplatePin,
    DonorProbe,
    InitialRuntime,
    WorkspaceRegistration,
    TemplateStartup,
    SourceIdentity,
}

#[derive(Debug)]
struct ActivationFault {
    check: ActivationCheck,
    source: Box<dyn Error>,
    guest_http_status: Option<u16>,
}

impl fmt::Display for ActivationFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "guest activation check failed: {:?}", self.check)
    }
}

impl Error for ActivationFault {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.source.as_ref())
    }
}

pub(super) trait ActivationResult<T> {
    fn during(self, check: ActivationCheck) -> NodeResult<T>;
}

impl<T, E: Into<Box<dyn Error>>> ActivationResult<T> for Result<T, E> {
    fn during(self, check: ActivationCheck) -> NodeResult<T> {
        self.map_err(|source| activation_error(check, source.into()))
    }
}

pub(super) fn activation_error(check: ActivationCheck, source: Box<dyn Error>) -> Box<dyn Error> {
    Box::new(ActivationFault {
        check,
        source,
        guest_http_status: None,
    })
}

pub(super) fn guest_status_error(check: ActivationCheck, status: &str) -> Box<dyn Error> {
    let guest_http_status = status
        .parse::<u16>()
        .ok()
        .filter(|code| status.len() == 3 && (100..=599).contains(code));
    Box::new(ActivationFault {
        check,
        source: "guest HTTP check failed".into(),
        guest_http_status,
    })
}

pub(crate) fn emit_work_fault(
    stage: FaultStage,
    context: FaultContext,
    error: &(dyn Error + 'static),
) -> FaultRecord {
    let record = crate::fault::project(stage, context, error);
    if let Some(activation) = error.downcast_ref::<ActivationFault>() {
        let _ = write_activation_fault(std::io::stderr().lock(), &record, activation);
    } else {
        record.emit();
    }
    record
}

fn write_activation_fault(
    mut output: impl Write,
    record: &FaultRecord,
    activation: &ActivationFault,
) -> std::io::Result<()> {
    writeln!(
        output,
        "{record} activation_check={:?} guest_http_status={:?}",
        activation.check, activation.guest_http_status
    )
}

/// One execution's receipt and payload-free diagnostic. No shared error slot is
/// overwritten when independent sandboxes execute concurrently.
#[derive(Debug)]
pub struct ExecutionReport {
    pub receipt: WorkReceipt<HostObservation>,
    pub diagnostic: Option<sandproof_controller_service::application::fault::FaultRecord>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct HotCheckpointReply {
    status: String,
    checkpoint_id: String,
    max_branches: u8,
}

fn require_hot_checkpoint(reply: &[u8], pin: &HotFanoutTemplate) -> NodeResult<()> {
    let checkpoint: HotCheckpointReply = serde_json::from_slice(reply)?;
    if checkpoint.status != "checkpoint_ready"
        || checkpoint.checkpoint_id != pin.checkpoint_id
        || checkpoint.max_branches != pin.max_branches
    {
        return Err(RuntimeError::IdentityMismatch("approved hot fan-out checkpoint").into());
    }
    Ok(())
}

fn startup_remaining(deadline: Instant) -> NodeResult<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(RuntimeError::TimedOut("original checkpoint Create deadline").into());
    }
    Ok(remaining)
}

fn wait_for_original_donor(
    pin: &HotFanoutTemplate,
    deadline: Instant,
    mut probe: impl FnMut(Duration) -> NodeResult<Vec<u8>>,
) -> NodeResult<()> {
    loop {
        match probe(startup_remaining(deadline)?.min(DONOR_ATTEMPT)) {
            Ok(reply) => {
                startup_remaining(deadline)?;
                return require_hot_checkpoint(&reply, pin);
            }
            Err(error)
                if matches!(
                    error.downcast_ref::<RuntimeError>(),
                    Some(RuntimeError::Io(io))
                        if matches!(io.kind(), io::ErrorKind::UnexpectedEof
                            | io::ErrorKind::ConnectionRefused
                            | io::ErrorKind::ConnectionReset
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut)
                ) =>
            {
                thread::sleep(startup_remaining(deadline)?.min(DONOR_POLL));
            }
            Err(error) => return Err(error),
        }
    }
}

impl LinuxWorker {
    /// Execute one already claimed action. Any physical uncertainty becomes an
    /// Unknown receipt, never a fabricated success or an automatic retry.
    /// The caller coordinates actions for the same sandbox; sharing this worker
    /// does not grant permission to execute a second action for that sandbox.
    /// # Errors
    /// The current in-process worker transport is infallible; the result type
    /// remains aligned with the controller's fallible worker interface.
    pub fn execute(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<WorkReceipt<HostObservation>, WorkerTransportError> {
        Ok(self.execute_diagnosed(action).receipt)
    }

    /// Execute through the same physical path and return this call's diagnostic.
    /// A diagnostic reports uncertainty, never permission to repeat an effect.
    #[must_use]
    pub fn execute_diagnosed(&self, action: &WorkAction<core::EffectId>) -> ExecutionReport {
        let (outcome, diagnostic) = match self.perform(action) {
            Ok(evidence) => (WorkOutcome::ObservedSuccess(evidence), None),
            Err(error) => {
                let fault = emit_work_fault(
                    sandproof_controller_service::application::fault::FaultStage::Execute,
                    sandproof_controller_service::application::fault::FaultContext::action(action),
                    error.as_ref(),
                );
                (
                    WorkOutcome::Unknown {
                        reason: UnknownReason::ObservationUnavailable,
                        last_observation: None,
                    },
                    Some(fault),
                )
            }
        };
        ExecutionReport {
            receipt: WorkReceipt {
                identity: action.identity.clone(),
                outcome,
            },
            diagnostic,
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "closed V1 command dispatch keeps each physical precondition adjacent to its exact observation"
    )]
    pub(super) fn perform(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> NodeResult<HostObservation> {
        let command = action.command.command();
        if matches!(command, core::Command::ActivateVm { .. }) {
            self.validate_action(action)
                .during(ActivationCheck::ActionIdentity)?;
        } else {
            self.validate_action(action)?;
        }
        let result = match command {
            core::Command::InstallFence {
                sandbox,
                epoch,
                terminal,
            } => {
                let path = self.fence_path(*sandbox);
                let next = Fence {
                    epoch: *epoch,
                    terminal: *terminal,
                };
                if path.exists() {
                    let prior = self.fence(*sandbox)?;
                    if !fence_can_advance(prior, next) {
                        return Err("stale or reopened host fence".into());
                    }
                    if prior == next {
                        self.sync_node_record(&path)?;
                    } else {
                        self.replace_node_json(&path, &next)?;
                    }
                } else {
                    self.write_node_json(&path, &next)?;
                }
                ObservedResult::Fence(self.fence(*sandbox)?)
            }
            core::Command::PrepareVm {
                sandbox,
                epoch,
                generation,
                vm,
                slot,
                source,
            } => {
                if source.is_some() {
                    return Err("snapshot restore is outside V1".into());
                }
                let secret = self.secret(*sandbox, *generation)?;
                if secret.restore_target.is_some() {
                    return Err("restored credential cannot authorize a cold boot".into());
                }
                let hot_parent = self.require_hot_fanout_pin(&secret)?;
                let template = secret.template.as_ref();
                if let Some(template) = template {
                    self.validate_template(template)?;
                }
                self.vm_uid(*vm)?;
                self.require_fence(*sandbox, *epoch, false)?;
                let binding = SlotBinding {
                    owner: action.identity.owner.clone(),
                    sandbox: *sandbox,
                    generation: *generation,
                    vm: *vm,
                    slot: *slot,
                };
                self.write_node_json(&self.slot_path(*slot), &binding)?;
                let runtime = self.runtime(*sandbox, *vm)?;
                let name = self.vm_name(*vm);
                let mut verified_bundle: Option<sandbox_runtime::VerifiedTemplateBundle> = None;
                let inspection = match (
                    hot_parent.is_some(),
                    self.config.template_snapshot_dir.as_deref(),
                ) {
                    (false, Some(template_dir)) => {
                        let (kernel_sha256, rootfs_sha256) = self.image_sha256_digests()?;
                        match sandbox_runtime::open_and_inspect_template_snapshot_bundle(
                            template_dir,
                            0,
                            self.config.vcpu_count,
                            self.config.memory_mib,
                            &kernel_sha256,
                            &rootfs_sha256,
                        ) {
                            Ok(bundle) => {
                                let info = bundle.inspection();
                                verified_bundle = Some(bundle);
                                Some(info)
                            }
                            Err(_) => Some(sandbox_runtime::TemplateBundleInspection::failed()),
                        }
                    }
                    _ => None,
                };
                prepare_vm_launch(
                    hot_parent,
                    self.config.template_snapshot_dir.as_deref(),
                    inspection,
                    self.config.enable_memory_diff,
                    || {
                        let template = template.ok_or("missing sealed hot fan-out template")?;
                        Ok(runtime.launch_hot_fanout_verified(&name, |disk| {
                            self.verify_cold_rootfs(&template.rootfs, disk)
                        })?)
                    },
                    |_template_dir, track_dirty_pages| {
                        let bundle = verified_bundle
                            .ok_or("missing verified template bundle for fast create")?;
                        let started = Instant::now();
                        let claimed_shell = self.prewarm_pool.claim_prewarm_shell();
                        let handoff = claimed_shell.as_ref().map(|shell| {
                            sandbox_runtime::PrewarmedNetworkHandoff {
                                source_netns: shell.netns_name.clone(),
                                expected_inode: shell.netns_inode,
                                expected_device: shell.netns_device,
                            }
                        });
                        let result = runtime.create_from_verified_template_snapshot_with_handoff(
                            &name,
                            &bundle,
                            None,
                            track_dirty_pages,
                            true,
                            Duration::from_secs(30),
                            handoff.as_ref(),
                        );
                        match result {
                            Ok(loaded) => {
                                if let Some(shell) = claimed_shell.as_ref() {
                                    self.prewarm_pool.retire_claimed_shell(shell);
                                }
                                if sandbox_runtime::timing_log_enabled() {
                                    eprintln!(
                                        "[sandproof-timing] stage=prepare_template vm={name} prewarmed={} elapsed_ms={:.3}",
                                        handoff.is_some(),
                                        started.elapsed().as_secs_f64() * 1_000.0
                                    );
                                }
                                Ok(loaded)
                            }
                            Err(err) => {
                                if let Some(shell) = claimed_shell.as_ref() {
                                    self.prewarm_pool.retire_claimed_shell(shell);
                                }
                                Err(err.into())
                            }
                        }
                    },
                    || {
                        Ok(runtime.launch_verified(&name, |disk| match template {
                            Some(template) => self.verify_cold_rootfs(&template.rootfs, disk),
                            None => Ok(()),
                        })?)
                    },
                    |observation| self.source_boot_id(*sandbox, *vm, observation),
                )?
            }
            core::Command::AbortPrepare {
                sandbox,
                epoch,
                generation,
                vm,
                slot,
            } => {
                self.require_fence(*sandbox, *epoch, true)?;
                self.ensure_prepare_slot(
                    &action.identity.owner,
                    *sandbox,
                    *generation,
                    *vm,
                    *slot,
                )?;
                let name = self.vm_name(*vm);
                let runtime = self.runtime(*sandbox, *vm)?;
                match runtime.observe(&name) {
                    Err(RuntimeError::MissingRecord) => {
                        self.reclaim_aborted_prepare(*sandbox, *generation, *vm, *slot)?;
                    }
                    Ok(Observation {
                        state: VmState::Stopped,
                        ..
                    }) => {
                        self.reclaim_stopped_prepare(*sandbox, *generation, *vm, *slot)?;
                    }
                    Ok(_) => {
                        // Runtime::stop uses a pidfd and the durable process
                        // start identity; no name-only or PID-only signal.
                        if runtime.stop(&name)?.state != VmState::Stopped {
                            return Err("exact VM exit not observed".into());
                        }
                        self.reclaim_stopped_prepare(*sandbox, *generation, *vm, *slot)?;
                    }
                    Err(error) => return Err(error.into()),
                }
                self.observe_aborted_prepare(*sandbox, *epoch, *generation, *vm, *slot)?
            }
            core::Command::ConfigureNetwork {
                sandbox,
                epoch,
                generation,
                vm,
                slot,
                policy,
            } => {
                self.require_fence(*sandbox, *epoch, false)?;
                self.require_slot(*sandbox, *generation, *vm, *slot)?;
                self.running(*sandbox, *vm)?;
                if !matches!(policy, core::NetworkPolicy::DenyAll) {
                    self.runtime(*sandbox, *vm)?
                        .configure_ipv4_uplink(&self.vm_name(*vm), policy)?;
                }
                self.observe_network(*sandbox, *epoch, *generation, *vm, *slot, policy)?
            }
            core::Command::ApplyFilePolicy {
                sandbox,
                epoch,
                generation,
                policy,
                ..
            } => self.observe_file_policy(*sandbox, *epoch, *generation, *policy)?,
            core::Command::ActivateVm {
                sandbox,
                epoch,
                generation,
                vm,
            } => {
                let after = self.complete_guest_activation(*sandbox, *epoch, *generation, *vm)?;
                ObservedResult::Activated {
                    pid: after.pid,
                    start_ticks: after.start_time_ticks,
                    boot_id: self
                        .source_boot_id(*sandbox, *vm, &after)
                        .during(ActivationCheck::SourceIdentity)?,
                    branch_install: None,
                }
            }
            core::Command::StopVm {
                sandbox,
                epoch,
                generation,
                vm,
            } => {
                self.require_fence(*sandbox, *epoch, true)?;
                if self.vm_for_workspace(*sandbox, *generation)? != *vm {
                    return Err("stop VM binding mismatch".into());
                }
                let observation = self.runtime(*sandbox, *vm)?.stop(&self.vm_name(*vm))?;
                if observation.state != VmState::Stopped {
                    return Err("VM stop not observed".into());
                }
                ObservedResult::Stopped {
                    pid: observation.pid,
                    start_ticks: observation.start_time_ticks,
                }
            }
            core::Command::CleanupVm { .. } => {
                self.reclaim_incomplete_cleanup(action)?;
                ObservedResult::VmCleaned
            }
            core::Command::CleanupSlot {
                sandbox,
                generation,
                slot,
            } => self.observe_closed_slot(*sandbox, *generation, *slot)?,
            _ => return Err("command is outside the V1 host executor".into()),
        };
        Ok(HostObservation {
            resource: action.identity.resource.clone(),
            command: command.clone(),
            result,
        })
    }

    pub(super) fn complete_guest_activation(
        &self,
        sandbox: core::SandboxId,
        epoch: core::Epoch,
        generation: core::Generation,
        vm: core::VmId,
    ) -> NodeResult<Observation> {
        self.require_fence(sandbox, epoch, false)
            .during(ActivationCheck::Fence)?;
        let binding = self
            .binding_for_workspace(sandbox, generation)
            .during(ActivationCheck::SlotBinding)?;
        if binding.vm != vm {
            return Err(activation_error(
                ActivationCheck::SlotBinding,
                "activation VM binding mismatch".into(),
            ));
        }
        let before = self
            .running(sandbox, vm)
            .during(ActivationCheck::RunningVm)?;
        self.initialize_guest(&binding, epoch)?;
        self.start_template_once(sandbox, vm, &before)
            .during(ActivationCheck::TemplateStartup)?;
        let after = self
            .running(sandbox, vm)
            .during(ActivationCheck::RunningVm)?;
        if !decisions::process_identity_matches(&before, &after) {
            return Err(activation_error(
                ActivationCheck::SourceIdentity,
                "VM changed while initializing guest service".into(),
            ));
        }
        Ok(after)
    }

    fn initialize_guest(&self, binding: &SlotBinding, epoch: core::Epoch) -> NodeResult<()> {
        let name = self.vm_name(binding.vm);
        let secret = self
            .secret_for_vm(binding.sandbox, binding.vm)
            .during(ActivationCheck::GuestCredential)?;
        if secret.restore_target.is_some() {
            return Err("restored credential cannot initialize a cold workspace".into());
        }
        self.initialize_guest_authorization(&name, &secret)?;
        if let Some(pin) = self
            .require_hot_fanout_pin(&secret)
            .during(ActivationCheck::TemplatePin)?
        {
            let runtime = self
                .runtime(binding.sandbox, binding.vm)
                .during(ActivationCheck::SourceIdentity)?;
            let identity = runtime
                .source_process_identity(&name)
                .during(ActivationCheck::SourceIdentity)?;
            if pin.checkpoint_bootstrap {
                let deadline = Self::checkpoint_startup_deadline(&secret)
                    .during(ActivationCheck::DonorProbe)?;
                let exchange = |request: &[u8], timeout: Duration| -> NodeResult<Vec<u8>> {
                    self.require_fence(binding.sandbox, epoch, false)?;
                    if self.binding_for_workspace(binding.sandbox, binding.generation)? != *binding
                        || self.require_hot_fanout_pin(
                            &self.secret(binding.sandbox, binding.generation)?,
                        )? != Some(pin)
                    {
                        return Err(RuntimeError::IdentityMismatch(
                            "original checkpoint slot or pin changed",
                        )
                        .into());
                    }
                    Ok(runtime.exchange_hot_fanout_control(
                        &name,
                        &identity,
                        request,
                        timeout.min(startup_remaining(deadline)?),
                    )?)
                };
                wait_for_original_donor(pin, deadline, |timeout| exchange(DONOR_PROBE, timeout))
                    .during(ActivationCheck::DonorProbe)?;
                let initial = Self::initial_binding(&name, binding.generation, pin)
                    .during(ActivationCheck::InitialRuntime)?;
                // The protected registration may start its original unit.
                let exchange = |request: &[u8]| exchange(request, Duration::from_secs(9));
                initial
                    .confirm(true, exchange)
                    .during(ActivationCheck::InitialRuntime)?;
                Self::confirm_workspace(&initial, &secret, pin, true, exchange)
                    .during(ActivationCheck::WorkspaceRegistration)?;
            } else {
                let reply = runtime
                    .exchange_hot_fanout_control(&name, &identity, DONOR_PROBE, DONOR_ATTEMPT)
                    .during(ActivationCheck::DonorProbe)?;
                require_hot_checkpoint(&reply, pin).during(ActivationCheck::DonorProbe)?;
            }
        }
        Ok(())
    }

    fn checkpoint_startup_deadline(secret: &super::GuestSecret) -> NodeResult<Instant> {
        let deadline_ms = secret
            .workspace
            .as_ref()
            .and_then(|workspace| workspace.startup_deadline_ms)
            .ok_or("original checkpoint Create deadline is missing")?;
        let monotonic = Instant::now();
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?;
        let remaining = Duration::from_millis(deadline_ms.get())
            .checked_sub(now)
            .filter(|remaining| !remaining.is_zero())
            .ok_or(RuntimeError::TimedOut(
                "original checkpoint Create deadline",
            ))?;
        monotonic
            .checked_add(remaining)
            .ok_or_else(|| "original checkpoint Create deadline exceeds clock range".into())
    }

    // Continuation checks a pre-existing listener without binding a new identity.
    pub(super) fn verify_guest_checkpoint_control(
        &self,
        runtime: &sandbox_runtime::Runtime,
        name: &str,
        identity: &sandbox_runtime::RuntimeProcessIdentity,
        secret: &super::GuestSecret,
    ) -> NodeResult<()> {
        let Some(pin) = self.require_hot_fanout_pin(secret)? else {
            return Ok(());
        };
        let reply = runtime.observe_checkpoint_control(name, identity)?;
        require_hot_checkpoint(&reply, pin)
    }

    pub(super) fn observe_initial_guest_binding(
        &self,
        binding: &SlotBinding,
        secret: &super::GuestSecret,
        before: &Observation,
    ) -> NodeResult<()> {
        if let Some(pin) = self
            .require_hot_fanout_pin(secret)
            .during(ActivationCheck::TemplatePin)?
            && pin.checkpoint_bootstrap
        {
            let name = self.vm_name(binding.vm);
            let runtime = self
                .runtime(binding.sandbox, binding.vm)
                .during(ActivationCheck::SourceIdentity)?;
            let identity = runtime
                .source_process_identity(&name)
                .during(ActivationCheck::SourceIdentity)?;
            let initial = Self::initial_binding(&name, binding.generation, pin)
                .during(ActivationCheck::InitialRuntime)?;
            let exchange = |request: &[u8]| {
                runtime
                    .exchange_hot_fanout_control(&name, &identity, request, Duration::from_secs(2))
                    .map_err(Into::into)
            };
            initial
                .confirm(false, exchange)
                .during(ActivationCheck::InitialRuntime)?;
            Self::confirm_workspace(&initial, secret, pin, false, exchange)
                .during(ActivationCheck::WorkspaceRegistration)?;
            let after = self
                .running(binding.sandbox, binding.vm)
                .during(ActivationCheck::RunningVm)?;
            if !decisions::process_identity_matches(before, &after) {
                return Err(activation_error(
                    ActivationCheck::SourceIdentity,
                    "VM changed while observing initial guest runtime".into(),
                ));
            }
        }
        Ok(())
    }

    fn initial_binding<'a>(
        name: &'a str,
        generation: core::Generation,
        pin: &'a HotFanoutTemplate,
    ) -> NodeResult<InitialBinding<'a>> {
        Ok(InitialBinding {
            runtime_id: name,
            generation: generation.try_into()?,
            checkpoint_id: &pin.checkpoint_id,
        })
    }

    fn confirm_workspace(
        initial: &InitialBinding<'_>,
        secret: &super::GuestSecret,
        pin: &HotFanoutTemplate,
        may_install: bool,
        exchange: impl FnMut(&[u8]) -> NodeResult<Vec<u8>>,
    ) -> NodeResult<()> {
        initial.confirm_workspace(
            secret
                .workspace
                .as_ref()
                .ok_or("original Create workspace is missing")?,
            pin.checkpoint_scope
                .as_ref()
                .ok_or("protected workspace scope is missing")?,
            may_install,
            exchange,
        )
    }

    // Both callers obtain this exact immutable generation record from the
    // original VM binding. Restore keeps the same value for its final check.
    pub(super) fn initialize_guest_authorization(
        &self,
        name: &str,
        secret: &super::GuestSecret,
    ) -> NodeResult<()> {
        let total_started = Instant::now();
        let deadline = total_started + Duration::from_secs(30);
        let mut poll_index: u32 = 0;
        loop {
            let status = self
                .guest_status(name, "GET", "/health", None)
                .during(ActivationCheck::EnvdHealth)?;
            if status == "204" {
                break;
            }
            if Instant::now() >= deadline {
                return Err(guest_status_error(ActivationCheck::EnvdHealth, &status));
            }
            let backoff_ms = if poll_index < 40 {
                5
            } else if poll_index < 80 {
                25
            } else {
                100
            };
            poll_index = poll_index.saturating_add(1);
            thread::sleep(Duration::from_millis(backoff_ms));
        }
        let health_elapsed = total_started.elapsed();

        let init_started = Instant::now();
        let startup = secret
            .template
            .as_ref()
            .and_then(|value| value.startup.as_ref());
        let timestamp_unix_ms = current_unix_ms().during(ActivationCheck::EnvdInit)?;
        let entropy_seed_hex = generate_entropy_seed_hex().during(ActivationCheck::EnvdInit)?;
        let init = crate::startup::init_payload_with_reseed(
            &secret.token,
            &secret.env_vars,
            startup,
            Some(timestamp_unix_ms),
            Some(&entropy_seed_hex),
        );
        let body = serde_json::to_vec(&init).during(ActivationCheck::EnvdInit)?;
        let status = self
            .guest_status(name, "POST", "/init", Some(&body))
            .during(ActivationCheck::EnvdInit)?;
        if status != "204" {
            return Err(guest_status_error(ActivationCheck::EnvdInit, &status));
        }
        let init_elapsed = init_started.elapsed();

        // A debug-only crash window after envd accepted the request but
        // before the host can record authenticated readiness.
        #[cfg(debug_assertions)]
        if std::env::var("SANDPROOF_TEST_EXIT_AFTER_GUEST_INIT")
            .ok()
            .as_deref()
            == Some("activate_vm")
        {
            std::process::exit(88);
        }
        let file_started = Instant::now();
        self.require_guest_file_access(name, &secret.token)?;
        if sandbox_runtime::timing_log_enabled() {
            eprintln!(
                "[sandproof-timing] stage=activate_guest vm={name} health_polls={poll_index} health_ms={:.3} init_ms={:.3} file_ms={:.3} total_ms={:.3}",
                health_elapsed.as_secs_f64() * 1_000.0,
                init_elapsed.as_secs_f64() * 1_000.0,
                file_started.elapsed().as_secs_f64() * 1_000.0,
                total_started.elapsed().as_secs_f64() * 1_000.0,
            );
        }
        Ok(())
    }

    pub(super) fn require_guest_file_access(&self, name: &str, token: &str) -> NodeResult<()> {
        let status = self
            .guest_file_status(name, token)
            .during(ActivationCheck::EnvdFileAccess)?;
        if status != "200" {
            return Err(guest_status_error(ActivationCheck::EnvdFileAccess, &status));
        }
        Ok(())
    }

    /// Intent is durable before dispatch. Recovery reuses confirmed dispatch,
    /// never repeats an unknown one. Start confirmation is not app readiness.
    pub(super) fn start_template_once(
        &self,
        sandbox: core::SandboxId,
        vm: core::VmId,
        observation: &Observation,
    ) -> NodeResult<()> {
        let secret = self.secret_for_vm(sandbox, vm)?;
        let Some(template) = secret.template else {
            return Ok(());
        };
        let Some(startup) = &template.startup else {
            return Ok(());
        };
        if startup.argv.is_empty() {
            return Ok(());
        }
        let path = self
            .config
            .state_dir
            .join("startup")
            .join(format!("{}.json", self.vm_name(vm)));
        let mut expected = crate::startup::StartupRecord {
            sandbox: sandbox.0,
            vm: vm.0,
            vmm_pid: observation.pid,
            start_ticks: observation.start_time_ticks,
            template: template.clone(),
            env_vars: secret.env_vars,
            guest_pid: None,
        };
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                check_trusted_path(&path)?;
                self.sync_node_record(&path)?;
                let stored: crate::startup::StartupRecord =
                    crate::json_file::from_reader(File::open(&path)?)?;
                return stored.confirmed_for(&expected);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        self.write_node_json(&path, &expected)?;
        let pid = self.dispatch_startup(&self.vm_name(vm), &secret.token, startup)?;
        #[cfg(debug_assertions)]
        if std::env::var("SANDPROOF_TEST_EXIT_AFTER_TEMPLATE_START")
            .ok()
            .as_deref()
            == Some("activate_vm")
        {
            std::process::exit(88);
        }
        expected.guest_pid = Some(pid);
        self.replace_node_json(&path, &expected)
    }

    pub(super) fn dispatch_startup(
        &self,
        name: &str,
        token: &str,
        startup: &sandproof_controller_service::templates::TemplateStartup,
    ) -> NodeResult<u32> {
        // Neither the credential nor tenant argv enters host process argv.
        // Bodies are retired by the exact per-incarnation manifest.
        let payload = crate::startup::start_request(startup)?;
        let durable_path = self
            .config
            .state_dir
            .join("startup")
            .join(format!("{name}.request"));
        node_staging::write(&self.config, &durable_path, &payload, false)?;
        let (gate, mut command) = self.namespace_command(name)?;
        command
            .args([
                "netns",
                "exec",
                name,
                "/usr/bin/curl",
                "-q",
                "--noproxy",
                "*",
                "-fsN",
                "--max-time",
                "5",
                "-K",
                "-",
                "-H",
                "Content-Type: application/connect+json",
                "-H",
                "Connect-Protocol-Version: 1",
                "--data-binary",
            ])
            .arg(format!("@{}", durable_path.display()))
            .arg(format!("{ENVD_URL}/process.Process/Start"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut child = self.spawn_namespace_command(name, &gate, &mut command)?;
        let output = child.exchange_until(
            format!("header = \"X-Access-Token: {token}\"\n").as_bytes(),
            sandbox_runtime::HelperLimits {
                stdout_bytes: 64 * 1024,
                ..sandbox_runtime::HelperLimits::CONTROL
            },
            crate::startup::first_frame_complete,
        )?;
        // envd deliberately detaches child lifetime from the HTTP stream.
        // Close the observation stream; never send a guest termination here.
        // Tracked launch execs curl in the recorded SAME PID; stopping this
        // exact child cannot orphan a supervisor's separate descendant.
        gate.finish_tracked()?;
        crate::startup::read_started(std::io::Cursor::new(output.stdout))
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "keeps launch selection explicit and testable"
)]
fn prepare_vm_launch(
    hot_parent: Option<&HotFanoutTemplate>,
    template_snapshot_dir: Option<&std::path::Path>,
    inspection: Option<sandbox_runtime::TemplateBundleInspection>,
    enable_memory_diff: bool,
    launch_hot_fanout: impl FnOnce() -> NodeResult<Observation>,
    launch_template_snapshot: impl FnOnce(
        &std::path::Path,
        bool,
    ) -> NodeResult<sandbox_runtime::LoadedSnapshotObservation>,
    launch_cold: impl FnOnce() -> NodeResult<Observation>,
    source_boot_id: impl FnOnce(&Observation) -> NodeResult<String>,
) -> NodeResult<ObservedResult> {
    let (vcpus_match, memory_match, kernel_digest_match, rootfs_digest_match, stamps_valid) =
        inspection.map_or((false, false, false, false, false), |info| {
            (
                info.vcpus_match,
                info.memory_match,
                info.kernel_digest_match,
                info.rootfs_digest_match,
                info.stamps_valid,
            )
        });
    match super::prewarm_pool::decide_template_fast_create_eligibility(
        template_snapshot_dir.is_some(),
        hot_parent.is_some(),
        vcpus_match,
        memory_match,
        kernel_digest_match,
        rootfs_digest_match,
        stamps_valid,
    ) {
        super::prewarm_pool::TemplateCreateEligibility::UseTemplateFastCreate => {
            let template_dir =
                template_snapshot_dir.ok_or("missing template_snapshot_dir for fast create")?;
            let loaded = launch_template_snapshot(template_dir, enable_memory_diff)?;
            if loaded.state != sandbox_runtime::LoadedSnapshotState::Running
                || loaded.process.pid == 0
                || loaded.process.start_time_ticks == 0
            {
                return Err("VM has not entered running state".into());
            }
            return Ok(ObservedResult::Prepared {
                pid: loaded.process.pid,
                start_ticks: loaded.process.start_time_ticks,
                boot_id: loaded.process.boot_id,
            });
        }
        super::prewarm_pool::TemplateCreateEligibility::FallbackColdBoot => {}
    }
    let observation = if hot_parent.is_some() {
        launch_hot_fanout()?
    } else {
        launch_cold()?
    };
    if observation.state != VmState::VmmRunning
        || observation.pid == 0
        || observation.start_time_ticks == 0
    {
        return Err("VM has not entered running state".into());
    }
    Ok(ObservedResult::Prepared {
        pid: observation.pid,
        start_ticks: observation.start_time_ticks,
        boot_id: source_boot_id(&observation)?,
    })
}

#[cfg(test)]
mod hot_checkpoint_tests {
    use super::*;
    use sandproof_controller_service::application::fault::FaultKind;
    use std::{
        io::Read,
        net::{TcpListener, TcpStream},
        os::unix::net::{UnixListener, UnixStream},
    };

    #[test]
    fn activation_fault_retains_the_failed_check_and_only_safe_source_fields() {
        for (stage, error, kind, code, check, guest_status) in [
            (
                FaultStage::Observe,
                guest_status_error(ActivationCheck::EnvdFileAccess, "401"),
                FaultKind::HostInvariant,
                None,
                ActivationCheck::EnvdFileAccess,
                Some(401),
            ),
            (
                FaultStage::Execute,
                activation_error(
                    ActivationCheck::DonorProbe,
                    RuntimeError::Io(std::io::Error::from_raw_os_error(111)).into(),
                ),
                FaultKind::Io,
                Some(111),
                ActivationCheck::DonorProbe,
                None,
            ),
            (
                FaultStage::Observe,
                activation_error(
                    ActivationCheck::InitialRuntime,
                    "private initial reply".into(),
                ),
                FaultKind::HostInvariant,
                None,
                ActivationCheck::InitialRuntime,
                None,
            ),
            (
                FaultStage::Execute,
                guest_status_error(ActivationCheck::WorkspaceRegistration, "private status"),
                FaultKind::HostInvariant,
                None,
                ActivationCheck::WorkspaceRegistration,
                None,
            ),
        ] {
            let record = crate::fault::project(stage, FaultContext::default(), error.as_ref());
            assert_eq!((record.kind, record.code), (kind, code));
            let activation = error.downcast_ref::<ActivationFault>().unwrap();
            assert_eq!(activation.check, check);
            assert_eq!(activation.guest_http_status, guest_status);
            let mut line = Vec::new();
            write_activation_fault(&mut line, &record, activation).unwrap();
            let line = String::from_utf8(line).unwrap();
            assert!(line.contains(&format!("stage={stage:?}")));
            assert!(line.contains(&format!("activation_check={check:?}")));
            assert!(line.contains(&format!("guest_http_status={guest_status:?}")));
            assert!(!line.contains("private"));
        }
    }

    #[test]
    fn positive_guest_probe_binds_exact_checkpoint_and_capacity() {
        let pin = HotFanoutTemplate {
            descriptor_digest: [1; 32],
            checkpoint_id: "warm-1".into(),
            max_branches: 8,
            checkpoint_bootstrap: false,
            checkpoint_scope: None,
        };
        assert!(
            require_hot_checkpoint(
                br#"{"status":"checkpoint_ready","checkpoint_id":"warm-1","max_branches":8}"#,
                &pin,
            )
            .is_ok()
        );
        for reply in [
            br#"{"status":"unavailable","checkpoint_id":"warm-1","max_branches":8}"#.as_slice(),
            br#"{"status":"checkpoint_ready","checkpoint_id":"warm-0","max_branches":8}"#,
            br#"{"status":"checkpoint_ready","checkpoint_id":"warm-1","max_branches":7}"#,
            br#"{"status":"checkpoint_ready","checkpoint_id":"warm-1","max_branches":8,"extra":1}"#,
        ] {
            assert!(require_hot_checkpoint(reply, &pin).is_err());
        }
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
    fn eager_envd_and_delayed_donor_keep_the_original_activate() {
        let envd = TcpListener::bind("127.0.0.1:0").unwrap();
        let envd_address = envd.local_addr().unwrap();
        let ready = thread::spawn(move || {
            let (mut socket, _) = envd.accept().unwrap();
            let mut request = [0; b"GET /health HTTP/1.0\r\n\r\n".len()];
            socket.read_exact(&mut request).unwrap();
            assert_eq!(&request, b"GET /health HTTP/1.0\r\n\r\n");
            socket
                .write_all(b"HTTP/1.0 204 No Content\r\n\r\n")
                .unwrap();
        });
        let mut client = TcpStream::connect(envd_address).unwrap();
        client.write_all(b"GET /health HTTP/1.0\r\n\r\n").unwrap();
        let mut health = String::new();
        client.read_to_string(&mut health).unwrap();
        ready.join().unwrap();
        assert_eq!(health, "HTTP/1.0 204 No Content\r\n\r\n");

        let pin = HotFanoutTemplate {
            descriptor_digest: [1; 32],
            checkpoint_id: "workspace-start".into(),
            max_branches: 4,
            checkpoint_bootstrap: true,
            checkpoint_scope: Some("training-workspace".try_into().unwrap()),
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("donor");
        let listener = UnixListener::bind(&path).unwrap();
        let binding = InitialBinding {
            runtime_id: "vm-990a86273577bb04-0",
            generation: 1.try_into().unwrap(),
            checkpoint_id: &pin.checkpoint_id,
        };
        let expected_binding = serde_json::to_value(&binding).unwrap();
        let worker = thread::spawn(move || {
            let mut bound = false;
            for (index, expected) in [
                "probe",
                "probe",
                "probe",
                "checkpoint_observe_initial_runtime",
                "checkpoint_bind_initial_runtime",
                "checkpoint_observe_initial_runtime",
            ]
            .into_iter()
            .enumerate()
            {
                let (mut socket, _) = listener.accept().unwrap();
                let mut connect = [0; 12];
                socket.read_exact(&mut connect).unwrap();
                assert_eq!(&connect, b"CONNECT 770\n");
                if index < 2 {
                    continue;
                }
                socket.write_all(b"OK 1\n").unwrap();
                let mut len = [0; 4];
                socket.read_exact(&mut len).unwrap();
                let mut request = vec![0; u32::from_be_bytes(len) as usize];
                socket.read_exact(&mut request).unwrap();
                let request: serde_json::Value = serde_json::from_slice(&request).unwrap();
                assert_eq!(request["operation"], expected);
                let response = if expected == "probe" {
                    serde_json::json!({
                        "status": "checkpoint_ready", "checkpoint_id": "workspace-start",
                        "max_branches": 4
                    })
                } else {
                    assert_eq!(request["binding"], expected_binding);
                    if expected == "checkpoint_bind_initial_runtime" {
                        assert!(!bound);
                        bound = true;
                    }
                    serde_json::json!({
                        "version": 1, "binding": expected_binding,
                        "status": if bound { "bound" } else { "unbound" }
                    })
                };
                let response = serde_json::to_vec(&response).unwrap();
                socket
                    .write_all(&u32::try_from(response.len()).unwrap().to_be_bytes())
                    .unwrap();
                socket.write_all(&response).unwrap();
            }
        });
        let exchange = |request: &[u8], timeout| -> NodeResult<Vec<u8>> {
            let mut socket = UnixStream::connect(&path)?;
            socket.set_read_timeout(Some(timeout))?;
            socket.write_all(b"CONNECT 770\n")?;
            let mut acknowledgement = [0; 5];
            socket
                .read_exact(&mut acknowledgement)
                .map_err(RuntimeError::Io)?;
            assert_eq!(&acknowledgement, b"OK 1\n");
            socket.write_all(&u32::try_from(request.len())?.to_be_bytes())?;
            socket.write_all(request)?;
            let mut len = [0; 4];
            socket.read_exact(&mut len)?;
            let mut response = vec![0; u32::from_be_bytes(len) as usize];
            socket.read_exact(&mut response)?;
            Ok(response)
        };
        // The old single exchange reproduces the original VM startup ordering failure.
        let first = exchange(DONOR_PROBE, DONOR_ATTEMPT).unwrap_err();
        assert!(
            matches!(first.downcast_ref::<RuntimeError>(), Some(RuntimeError::Io(err))
            if err.kind() == io::ErrorKind::UnexpectedEof)
        );
        let deadline = Instant::now() + DONOR_ATTEMPT;
        wait_for_original_donor(&pin, deadline, |timeout| exchange(DONOR_PROBE, timeout)).unwrap();
        binding
            .confirm(true, |request| {
                exchange(request, startup_remaining(deadline)?)
            })
            .unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn donor_probe_refuses_bad_pin_changed_identity_and_expired_window() {
        let pin = HotFanoutTemplate {
            descriptor_digest: [1; 32],
            checkpoint_id: "workspace-start".into(),
            max_branches: 4,
            checkpoint_bootstrap: true,
            checkpoint_scope: Some("training-workspace".try_into().unwrap()),
        };
        let deadline = Instant::now() + DONOR_ATTEMPT;
        let mut attempts = 0;
        assert!(
            wait_for_original_donor(&pin, deadline, |_| {
                attempts += 1;
                Ok(
                    br#"{"status":"checkpoint_ready","checkpoint_id":"other","max_branches":4}"#
                        .to_vec(),
                )
            })
            .is_err()
        );
        assert_eq!(attempts, 1);
        assert!(
            wait_for_original_donor(&pin, deadline, |_| {
                attempts += 1;
                Err(RuntimeError::IdentityMismatch("test original VM changed").into())
            })
            .is_err()
        );
        assert_eq!(attempts, 2);
        assert!(
            wait_for_original_donor(&pin, Instant::now(), |_| {
                panic!("no probe may start after the accepted deadline");
            })
            .is_err()
        );
    }
}

#[cfg(test)]
mod template_snapshot_prepare_tests {
    use super::*;
    use sandbox_runtime::{LoadedSnapshotObservation, LoadedSnapshotState, RuntimeProcessIdentity};
    use std::path::Path;

    fn running_observation() -> Observation {
        Observation {
            resource_id: "vm-0123456789abcdef-1".into(),
            state: VmState::VmmRunning,
            pid: 101,
            start_time_ticks: 202,
        }
    }

    fn loaded_running() -> LoadedSnapshotObservation {
        LoadedSnapshotObservation {
            process: RuntimeProcessIdentity {
                pid: 303,
                start_time_ticks: 404,
                boot_id: "00000000-0000-0000-0000-000000000002".into(),
            },
            state: LoadedSnapshotState::Running,
        }
    }

    fn matching_inspection() -> sandbox_runtime::TemplateBundleInspection {
        sandbox_runtime::TemplateBundleInspection {
            vcpus_match: true,
            memory_match: true,
            kernel_digest_match: true,
            rootfs_digest_match: true,
            stamps_valid: true,
        }
    }

    #[test]
    fn template_snapshot_dir_selects_fast_create_with_enable_memory_diff() {
        let template_dir = Path::new("/var/lib/sandproof/template-snap");
        for track_dirty in [false, true] {
            let mut captured_dir = None;
            let mut captured_dirty = None;
            let result = prepare_vm_launch(
                None,
                Some(template_dir),
                Some(matching_inspection()),
                track_dirty,
                || panic!("hot fan-out must not run"),
                |dir, dirty| {
                    captured_dir = Some(dir.to_path_buf());
                    captured_dirty = Some(dirty);
                    Ok(loaded_running())
                },
                || panic!("cold boot must not run when template_snapshot_dir is set"),
                |_| panic!("template snapshot uses loaded.process.boot_id directly"),
            )
            .unwrap();
            assert_eq!(captured_dir.as_deref(), Some(template_dir));
            assert_eq!(captured_dirty, Some(track_dirty));
            assert_eq!(
                result,
                ObservedResult::Prepared {
                    pid: 303,
                    start_ticks: 404,
                    boot_id: "00000000-0000-0000-0000-000000000002".into(),
                }
            );
        }
    }

    #[test]
    fn template_snapshot_failure_or_non_running_state_does_not_fall_back_to_cold_boot() {
        let untrusted = tempfile::tempdir().unwrap();
        let err = prepare_vm_launch(
            None,
            Some(untrusted.path()),
            Some(matching_inspection()),
            true,
            || panic!("hot fan-out must not run"),
            |dir, _| Ok(check_trusted_path(dir).map(|()| loaded_running())?),
            || panic!("cold boot must never run as fallback when template_snapshot_dir fails"),
            |_| panic!("source_boot_id must not run"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("symlink") || err.to_string().contains("non-root"));

        for bad in [
            LoadedSnapshotObservation {
                state: LoadedSnapshotState::Paused,
                ..loaded_running()
            },
            LoadedSnapshotObservation {
                state: LoadedSnapshotState::Exited,
                ..loaded_running()
            },
            LoadedSnapshotObservation {
                process: RuntimeProcessIdentity {
                    pid: 0,
                    ..loaded_running().process
                },
                ..loaded_running()
            },
            LoadedSnapshotObservation {
                process: RuntimeProcessIdentity {
                    start_time_ticks: 0,
                    ..loaded_running().process
                },
                ..loaded_running()
            },
        ] {
            assert!(
                prepare_vm_launch(
                    None,
                    Some(Path::new("/var/lib/sandproof/template-snap")),
                    Some(matching_inspection()),
                    true,
                    || panic!("hot fan-out must not run"),
                    |_, _| Ok(bad),
                    || panic!("cold boot must not run"),
                    |_| panic!("source_boot_id must not run"),
                )
                .is_err()
            );
        }
    }

    #[test]
    fn none_template_snapshot_dir_uses_cold_boot_and_hot_parent_takes_precedence() {
        let cold = prepare_vm_launch(
            None,
            None,
            None,
            false,
            || panic!("hot fan-out must not run"),
            |_, _| panic!("template snapshot must not run when template_snapshot_dir is None"),
            || Ok(running_observation()),
            |_| Ok("boot-cold".into()),
        )
        .unwrap();
        assert_eq!(
            cold,
            ObservedResult::Prepared {
                pid: 101,
                start_ticks: 202,
                boot_id: "boot-cold".into(),
            }
        );

        let pin = HotFanoutTemplate {
            descriptor_digest: [7; 32],
            checkpoint_id: "warm-0".into(),
            max_branches: 4,
            checkpoint_bootstrap: false,
            checkpoint_scope: None,
        };
        let hot = prepare_vm_launch(
            Some(&pin),
            Some(Path::new("/var/lib/sandproof/template-snap")),
            Some(matching_inspection()),
            true,
            || Ok(running_observation()),
            |_, _| panic!("template snapshot must not run when hot_parent is present"),
            || panic!("cold boot must not run when hot_parent is present"),
            |_| Ok("boot-hot".into()),
        )
        .unwrap();
        assert_eq!(
            hot,
            ObservedResult::Prepared {
                pid: 101,
                start_ticks: 202,
                boot_id: "boot-hot".into(),
            }
        );
    }

    #[test]
    fn template_bundle_mismatch_falls_back_to_cold_boot() {
        let template_dir = Path::new("/var/lib/sandproof/template-snap");
        for mismatch in [
            sandbox_runtime::TemplateBundleInspection {
                vcpus_match: false,
                ..matching_inspection()
            },
            sandbox_runtime::TemplateBundleInspection {
                memory_match: false,
                ..matching_inspection()
            },
            sandbox_runtime::TemplateBundleInspection {
                kernel_digest_match: false,
                ..matching_inspection()
            },
            sandbox_runtime::TemplateBundleInspection {
                rootfs_digest_match: false,
                ..matching_inspection()
            },
            sandbox_runtime::TemplateBundleInspection {
                stamps_valid: false,
                ..matching_inspection()
            },
        ] {
            let cold = prepare_vm_launch(
                None,
                Some(template_dir),
                Some(mismatch),
                true,
                || panic!("hot fan-out must not run"),
                |_, _| panic!("mismatched template bundle must fall back to cold boot"),
                || Ok(running_observation()),
                |_| Ok("boot-fallback".into()),
            )
            .unwrap();
            assert_eq!(
                cold,
                ObservedResult::Prepared {
                    pid: 101,
                    start_ticks: 202,
                    boot_id: "boot-fallback".into(),
                }
            );
        }
    }

    #[test]
    fn generate_entropy_seed_hex_and_timestamp_are_unique_and_nonzero() {
        let first = generate_entropy_seed_hex().unwrap();
        let second = generate_entropy_seed_hex().unwrap();
        assert_eq!(first.len(), 64);
        assert_eq!(second.len(), 64);
        assert!(
            first
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        );
        assert!(
            second
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        );
        assert_ne!(first, second);
        let ts = current_unix_ms().unwrap();
        assert!(ts > 0);
    }
}
