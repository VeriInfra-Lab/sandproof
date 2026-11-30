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
use std::{error::Error, fmt, io::Write};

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

fn guest_status_error(check: ActivationCheck, status: &str) -> Box<dyn Error> {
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
                let observation = if hot_parent.is_some() {
                    let template = template.ok_or("missing sealed hot fan-out template")?;
                    runtime.launch_hot_fanout_verified(&name, |disk| {
                        self.verify_cold_rootfs(&template.rootfs, disk)
                    })?
                } else {
                    runtime.launch_verified(&name, |disk| match template {
                        Some(template) => self.verify_cold_rootfs(&template.rootfs, disk),
                        None => Ok(()),
                    })?
                };
                if observation.state != VmState::VmmRunning
                    || observation.pid == 0
                    || observation.start_time_ticks == 0
                {
                    return Err("VM has not entered running state".into());
                }
                ObservedResult::Prepared {
                    pid: observation.pid,
                    start_ticks: observation.start_time_ticks,
                    boot_id: self.source_boot_id(*sandbox, *vm, &observation)?,
                }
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
        self.initialize_guest(&binding)?;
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

    fn initialize_guest(&self, binding: &SlotBinding) -> NodeResult<()> {
        let name = self.vm_name(binding.vm);
        let secret = self
            .secret_for_vm(binding.sandbox, binding.vm)
            .during(ActivationCheck::GuestCredential)?;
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
            let reply = runtime
                .exchange_hot_fanout_control(
                    &name,
                    &identity,
                    br#"{"operation":"probe"}"#,
                    Duration::from_secs(2),
                )
                .during(ActivationCheck::DonorProbe)?;
            require_hot_checkpoint(&reply, pin).during(ActivationCheck::DonorProbe)?;
            if pin.checkpoint_bootstrap {
                let initial = Self::initial_binding(&name, binding.generation, pin)
                    .during(ActivationCheck::InitialRuntime)?;
                let exchange = |request: &[u8]| {
                    runtime
                        .exchange_hot_fanout_control(
                            &name,
                            &identity,
                            request,
                            // The protected registration may start its original unit.
                            Duration::from_secs(9),
                        )
                        .map_err(Into::into)
                };
                initial
                    .confirm(true, exchange)
                    .during(ActivationCheck::InitialRuntime)?;
                Self::confirm_workspace(&initial, &secret, pin, true, exchange)
                    .during(ActivationCheck::WorkspaceRegistration)?;
            }
        }
        Ok(())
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
        let deadline = Instant::now() + Duration::from_secs(30);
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
            thread::sleep(Duration::from_millis(100));
        }
        let startup = secret
            .template
            .as_ref()
            .and_then(|value| value.startup.as_ref());
        let init = crate::startup::init_payload(&secret.token, &secret.env_vars, startup);
        let body = serde_json::to_vec(&init).during(ActivationCheck::EnvdInit)?;
        let status = self
            .guest_status(name, "POST", "/init", Some(&body))
            .during(ActivationCheck::EnvdInit)?;
        if status != "204" {
            return Err(guest_status_error(ActivationCheck::EnvdInit, &status));
        }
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
        self.require_guest_file_access(name, &secret.token)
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

#[cfg(test)]
mod hot_checkpoint_tests {
    use super::*;
    use sandproof_controller_service::application::fault::FaultKind;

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
}
