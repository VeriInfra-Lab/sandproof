//! Real restore actions consume the original journal claim, not a fabricated
//! Tokio stub or a manifest found on disk. No snapshot load is retried here.
use super::capture_profile::ProtectedCaptureProfile;
use super::{
    HostObservation, LinuxWorker, NodeResult, ObservedResult, SlotBinding, WorkAction, core,
};
use crate::ProtectedHostEpochSource;
use sandbox_runtime::{LoadedSnapshotObservation, LoadedSnapshotState};
#[path = "restore_listener.rs"]
mod restore_listener;
use restore_listener::ListenerBinding;
use sandproof_controller_service::capture::{
    BranchInstallEvidence, RestoreActivationPermit, RestoreCandidateExitObservation,
    RestoreWorkRequest, SourceProcessIdentity,
};

// Called only after checking the original private activation permission. It
// also serves recovery of that same permitted candidate; no startup or load is
// dispatched here, and an observation-only call never enters this function.
fn finish_permitted_activation(
    before: &LoadedSnapshotObservation,
    activate: impl FnOnce() -> NodeResult<LoadedSnapshotObservation>,
    initialize: impl FnOnce() -> NodeResult<()>,
    confirm: impl FnOnce() -> NodeResult<LoadedSnapshotObservation>,
) -> NodeResult<LoadedSnapshotObservation> {
    if before.state == LoadedSnapshotState::Exited {
        return Err("original restore candidate exited".into());
    }
    let activated = activate()?;
    if activated.process != before.process || activated.state != LoadedSnapshotState::Running {
        return Err("restore activation changed its original candidate".into());
    }
    initialize()?;
    let after = confirm()?;
    if after.process != before.process || after.state != LoadedSnapshotState::Running {
        return Err("restore authorization changed its original candidate".into());
    }
    Ok(after)
}

// Both activation and its observation-only recovery require fresh guest
// readiness on the same loaded candidate and the same generation credential.
fn verify_restore_guest_readiness_once(
    already_verified: &std::cell::Cell<bool>,
    probe: impl FnOnce() -> NodeResult<String>,
) -> NodeResult<()> {
    if already_verified.get() {
        return Ok(());
    }
    if probe()? != "200" {
        return Err("restore activation/current guest credential not observed".into());
    }
    already_verified.set(true);
    Ok(())
}

fn confirm_restore_authorization(
    original: &LoadedSnapshotObservation,
    mut observe: impl FnMut() -> NodeResult<LoadedSnapshotObservation>,
    verify_services: impl FnOnce(&sandbox_runtime::RuntimeProcessIdentity) -> NodeResult<()>,
    credential_is_current: impl FnOnce() -> NodeResult<bool>,
) -> NodeResult<LoadedSnapshotObservation> {
    let running = observe()?;
    if running.process != original.process || running.state != LoadedSnapshotState::Running {
        return Err("restore activation original candidate not observed Running".into());
    }
    verify_services(&running.process)?;
    if observe()? != running || !credential_is_current()? {
        return Err("restore candidate or credential changed while checking guest services".into());
    }
    Ok(running)
}

fn confirm_running_credential_once(
    original: &LoadedSnapshotObservation,
    observe: impl FnOnce() -> NodeResult<LoadedSnapshotObservation>,
    credential_is_current: impl FnOnce() -> NodeResult<bool>,
) -> NodeResult<LoadedSnapshotObservation> {
    let running = observe()?;
    if running.process != original.process
        || running.state != LoadedSnapshotState::Running
        || !credential_is_current()?
    {
        return Err("restore candidate or credential changed after activation".into());
    }
    Ok(running)
}

// A published parent's observation is never a branch installation receipt.
fn finish_restore_activation_observation(
    observe_parent_only: bool,
    parent: impl FnOnce() -> NodeResult<LoadedSnapshotObservation>,
    branches: impl FnOnce(&LoadedSnapshotObservation) -> NodeResult<Option<BranchInstallEvidence>>,
) -> NodeResult<ObservedResult> {
    let observed = parent()?;
    let branch_install = if observe_parent_only {
        None
    } else {
        branches(&observed)?.map(Box::new)
    };
    Ok(ObservedResult::Activated {
        pid: observed.process.pid,
        start_ticks: observed.process.start_time_ticks,
        boot_id: observed.process.boot_id,
        branch_install,
    })
}

fn read_restore_branch_install(
    context: &RestoreContext<'_>,
    listener: Option<&ListenerBinding>,
    after: &LoadedSnapshotObservation,
    confirm: impl FnOnce() -> NodeResult<LoadedSnapshotObservation>,
) -> NodeResult<Option<BranchInstallEvidence>> {
    let (Some(listener), Some(plan)) = (listener, context.work.branch_install()) else {
        return Ok(None);
    };
    let evidence =
        listener.branch_install(plan, true, context.work.branch_revocations(), |request| {
            context
                .runtime
                .query_checkpoint_control(&context.name, &after.process, request)
                .map_err(Into::into)
        })?;
    if confirm()? != *after {
        return Err("restore candidate changed during branch proof".into());
    }
    Ok(Some(evidence))
}

// The original core queues ApplyFilePolicy AFTER ActivateVm. Observe only that
// same running candidate; checking the disk neither activates nor pauses it.
fn observe_running_file_policy(
    before: &LoadedSnapshotObservation,
    disk: impl FnOnce() -> NodeResult<ObservedResult>,
    confirm: impl FnOnce() -> NodeResult<LoadedSnapshotObservation>,
) -> NodeResult<ObservedResult> {
    if before.state != LoadedSnapshotState::Running {
        return Err("restore file policy requires the activated candidate".into());
    }
    let result = disk()?;
    if confirm()? != *before {
        return Err("restore candidate changed while checking disk".into());
    }
    Ok(result)
}

// A readonly probe reports preparation/network facts, not activation authority.
// Once the same loaded candidate runs, those facts remain observable; executing
// load/network work still requires Paused. The caller has checked intent,
// manifest/work binding and original process before reaching this state check.
fn require_loaded_candidate(
    observed: LoadedSnapshotObservation,
    observe_only: bool,
) -> NodeResult<LoadedSnapshotObservation> {
    match (observed.state, observe_only) {
        (LoadedSnapshotState::Paused, _) | (LoadedSnapshotState::Running, true) => Ok(observed),
        _ => Err("restore candidate state does not allow this operation".into()),
    }
}

// Observe only through Runtime's original loaded-record/boot/pidfd checks.
// A physical exit does not establish the service's MayHaveExecuted marker.
fn observe_confirmed_restore_exit(
    mut observe: impl FnMut() -> NodeResult<LoadedSnapshotObservation>,
) -> NodeResult<Option<sandbox_runtime::RuntimeProcessIdentity>> {
    let before = observe()?;
    if before.state != LoadedSnapshotState::Exited {
        return Ok(None);
    }
    before.process.validate_fields()?;
    if observe()? != before {
        return Err("original restore exit changed during observation".into());
    }
    Ok(Some(before.process))
}

fn readonly_restore_prepare(command: &core::Command, observe_only: bool) -> bool {
    observe_only
        && matches!(
            command,
            core::Command::PrepareVm {
                source: Some(_),
                ..
            }
        )
}

fn readonly_prepare_fence_matches(fence: super::Fence, epoch: core::Epoch) -> bool {
    epoch != 0
        && (super::decisions::fence_matches(fence, epoch, false)
            || fence.terminal && fence.epoch >= epoch)
}

// This consumes only observations; it cannot load, activate, rewrite a fence,
// acknowledge an outbox action or release a material obligation.
fn observe_prepared_under_fence(
    epoch: core::Epoch,
    mut fence: impl FnMut() -> NodeResult<super::Fence>,
    mut observe: impl FnMut() -> NodeResult<LoadedSnapshotObservation>,
) -> NodeResult<LoadedSnapshotObservation> {
    let original_fence = fence()?;
    if !readonly_prepare_fence_matches(original_fence, epoch) {
        return Err("original restore preparation fence differs".into());
    }
    let original = require_loaded_candidate(observe()?, true)?;
    original.process.validate_fields()?;
    let confirmed = require_loaded_candidate(observe()?, true)?;
    if confirmed != original || fence()? != original_fence {
        return Err(
            "original restore preparation or current fence changed during observation".into(),
        );
    }
    Ok(original)
}

fn scope(
    action: &WorkAction<core::EffectId>,
    work: &RestoreWorkRequest,
    namespace: &str,
    workspace_vm: Option<core::VmId>,
) -> NodeResult<(core::SandboxId, core::Epoch, core::Generation, core::VmId)> {
    scope_target(
        action,
        work.committed().seal_action(),
        work.operation(),
        work.generation(),
        namespace,
        workspace_vm,
    )
}

// Same source/target checks as the opaque original work; exposed only inside
// this module so deterministic regressions need not fabricate a journal claim.
fn scope_target(
    action: &WorkAction<core::EffectId>,
    seal: &WorkAction<core::EffectId>,
    operation: core::OperationId,
    target_generation: core::Generation,
    namespace: &str,
    workspace_vm: Option<core::VmId>,
) -> NodeResult<(core::SandboxId, core::Epoch, core::Generation, core::VmId)> {
    let source_command = seal.command.command();
    let core::Command::SealSnapshot {
        sandbox: original_sandbox,
        snapshot,
        manifest,
        ..
    } = source_command
    else {
        return Err("restore lacks original sealed native mapping".into());
    };
    let (sandbox, epoch, generation, vm) = match action.command.command() {
        core::Command::PrepareVm {
            sandbox,
            epoch,
            generation,
            vm,
            source: Some(source),
            ..
        } => {
            if source.snapshot != *snapshot || source.manifest != *manifest {
                return Err("restore Prepare differs from original full snapshot mapping".into());
            }
            (*sandbox, *epoch, *generation, *vm)
        }
        core::Command::ApplyFilePolicy {
            sandbox,
            epoch,
            generation,
            ..
        } => (
            *sandbox,
            *epoch,
            *generation,
            workspace_vm.ok_or("restore file policy missing current VM")?,
        ),
        core::Command::ConfigureNetwork {
            sandbox,
            epoch,
            generation,
            vm,
            ..
        }
        | core::Command::ActivateVm {
            sandbox,
            epoch,
            generation,
            vm,
        } => (*sandbox, *epoch, *generation, *vm),
        _ => return Err("action is not the original restore chain".into()),
    };
    if sandbox != *original_sandbox
        || generation != target_generation
        || action.identity.operation.as_str()
            != format!("op-{namespace}-{}-{}", sandbox.0, operation.0)
        || action.identity.owner != seal.identity.owner
    {
        return Err("restore target operation, sandbox or generation differs".into());
    }
    Ok((sandbox, epoch, generation, vm))
}

struct RestoreContext<'a> {
    runtime: sandbox_runtime::Runtime,
    name: String,
    sandbox: core::SandboxId,
    generation: core::Generation,
    vm: core::VmId,
    manifest: [u8; 32],
    protected_boot_plan: Option<[u8; 32]>,
    work_digest: sandproof_protocol::lifecycle::ContentDigest,
    action: &'a WorkAction<core::EffectId>,
    work: &'a RestoreWorkRequest,
    provider: &'a ProtectedHostEpochSource,
    profile: &'a ProtectedCaptureProfile,
}
impl RestoreContext<'_> {
    fn observe(&self) -> NodeResult<sandbox_runtime::LoadedSnapshotObservation> {
        Ok(self.runtime.observe_loaded_snapshot(
            &self.name,
            self.manifest,
            *self.work_digest.as_bytes(),
        )?)
    }
    fn paused(&self) -> NodeResult<sandbox_runtime::LoadedSnapshotObservation> {
        require_loaded_candidate(self.observe()?, false)
    }
}

fn bind_restored_listener(
    context: &RestoreContext<'_>,
    process: &sandbox_runtime::RuntimeProcessIdentity,
    listener: &ListenerBinding,
) -> NodeResult<()> {
    let exchange = |request: &[u8]| {
        context
            .runtime
            .bind_checkpoint_control(&context.name, process, request)
            .map_err(Into::into)
    };
    listener.bind(exchange)?;
    if let Some(plan) = context.work.branch_install() {
        listener.branch_install(plan, false, &[], exchange)?;
    }
    Ok(())
}

impl LinuxWorker {
    fn restore_runtime(
        &self,
        provider: &ProtectedHostEpochSource,
        work: &RestoreWorkRequest,
        sandbox: core::SandboxId,
        generation: core::Generation,
        vm: core::VmId,
    ) -> NodeResult<(sandbox_runtime::Runtime, Option<[u8; 32]>)> {
        let runtime_config = self.runtime_config(sandbox, vm)?;
        let launch = self.secret(sandbox, generation)?;
        let protected = self.persistent_unload_parent(&launch)?;
        if protected != work.branch_install().is_some() {
            return Err("whole-VM restore requires the original protected installation".into());
        }
        if protected
            && !launch
                .restore_target
                .as_ref()
                .map(|target| target.matches_work(work))
                .transpose()?
                .unwrap_or(false)
        {
            return Err("restore credential lacks the original persisted source and target".into());
        }
        let check_boot_pin = runtime_config.workcheckpoint_legacy_mmio
            || self
                .config
                .hot_fanout_template
                .as_ref()
                .is_some_and(|pin| pin.checkpoint_bootstrap);
        let runtime = sandbox_runtime::Runtime::for_existing(runtime_config)?;
        let protected_boot_plan = if check_boot_pin {
            self.require_checkpoint_snapshot_pin(&launch)?
                .then(|| self.require_restore_compatibility(provider, work, &runtime, &launch))
                .transpose()?
        } else {
            None
        };
        Ok((runtime, protected_boot_plan))
    }

    fn require_restore_compatibility(
        &self,
        provider: &ProtectedHostEpochSource,
        work: &RestoreWorkRequest,
        runtime: &sandbox_runtime::Runtime,
        launch: &super::GuestSecret,
    ) -> NodeResult<[u8; 32]> {
        let template = launch
            .boot_template()?
            .ok_or("restore lacks original sealed template")?;
        self.validate_template(&template)?;
        let source = work.source();
        let boot = runtime.boot_plan_digest()?;
        let expected = super::full_capture::expected_compatibility(
            &template,
            boot,
            provider.original_tool_digest(
                &source.node,
                &source.host_bootstrap,
                self.host_bootstrap_inputs(),
            )?,
            source.host_bootstrap.policy,
        )?;
        if work.committed().work().compatibility != expected {
            return Err("restore full profile differs from protected current runtime".into());
        }
        Ok(boot)
    }

    pub(crate) fn reconfirm_restore_branch_cleanup(
        &self,
        provider: &ProtectedHostEpochSource,
        profile: &ProtectedCaptureProfile,
        cleanup: &sandproof_controller_service::capture::BranchCleanupWork,
    ) -> NodeResult<sandproof_controller_service::application::branching::BranchResumeMemberReceipt>
    {
        let action = cleanup.action();
        let work = cleanup.restore();
        self.validate_action(action)?;
        let (sandbox, epoch, generation, vm) = scope(action, work, &self.config.namespace, None)?;
        self.require_fence(sandbox, epoch, false)?;
        super::capture::require_source_binding(&work.committed().work().pause, work.source())?;
        profile.require_original_source(work.source())?;
        provider.observe_original(
            &work.source().node,
            &work.source().host_bootstrap,
            self.host_bootstrap_inputs(),
        )?;
        let position = self.physical_slot_for_vm(vm)?;
        let slot = self.runtime_host_slot(position, vm)?;
        // A target branch is already fenced in SQL. A shared control gate
        // keeps sibling streams running while protecting the target process.
        let _gate = slot.helper_gate.try_acquire_shared(Some(&slot))?;
        let secret = self.secret(sandbox, generation)?;
        self.require_hot_fanout_pin(&secret)?
            .ok_or("missing protected restore branch listener")?;
        let (runtime, _) = self.restore_runtime(provider, work, sandbox, generation, vm)?;
        let name = self.vm_name(vm);
        let digest = work.binding_digest()?;
        let manifest = *work.committed().manifest_digest().as_bytes();
        let observe = || runtime.observe_loaded_snapshot(&name, manifest, *digest.as_bytes());
        let original = observe()?;
        if original.state != LoadedSnapshotState::Running {
            return Err("branch cleanup requires the original running target".into());
        }
        let plan = work
            .branch_install()
            .ok_or("branch cleanup has no original installation")?;
        let listener = ListenerBinding::for_restore(work, action, &digest)?;
        let exchange = |request: &[u8]| {
            runtime
                .exchange_hot_fanout_control(
                    &name,
                    &original.process,
                    request,
                    std::time::Duration::from_secs(8),
                )
                .map_err(Into::into)
        };
        listener.observe(exchange)?;
        let item = cleanup.item();
        if !slot
            .helper_gate
            .branch_route_drained(&slot, item.member.effective_port())?
        {
            return Err("revoked branch relay has not drained".into());
        }
        let observed = if let Ok(receipt) = listener.reconfirm_branch(plan, item, true, exchange) {
            receipt
        } else {
            let effected = listener.reconfirm_branch(plan, item, false, exchange)?;
            let observed = listener.reconfirm_branch(plan, item, true, exchange)?;
            if observed != effected {
                return Err("branch cleanup evidence changed on readback".into());
            }
            observed
        };
        listener.observe(exchange)?;
        if observe()? != original || self.secret(sandbox, generation)? != secret {
            return Err("branch cleanup target changed during exchange".into());
        }
        self.require_fence(sandbox, epoch, false)?;
        self.validate_action(action)?;
        provider.observe_original(
            &work.source().node,
            &work.source().host_bootstrap,
            self.host_bootstrap_inputs(),
        )?;
        Ok(observed)
    }

    pub(crate) fn observe_restore_exit(
        &self,
        provider: &ProtectedHostEpochSource,
        profile: &ProtectedCaptureProfile,
        action: &WorkAction<core::EffectId>,
        work: &RestoreWorkRequest,
    ) -> NodeResult<Option<RestoreCandidateExitObservation>> {
        if !matches!(action.command.command(), core::Command::ActivateVm { .. }) {
            return Err("restore exit requires the original activation action".into());
        }
        self.validate_action(action)?;
        let (sandbox, epoch, _, vm) = scope(action, work, &self.config.namespace, None)?;
        super::capture::require_source_binding(&work.committed().work().pause, work.source())?;
        profile.require_original_source(work.source())?;
        provider.observe_original(
            &work.source().node,
            &work.source().host_bootstrap,
            self.host_bootstrap_inputs(),
        )?;
        self.require_fence(sandbox, epoch, false)?;
        let runtime = self.runtime(sandbox, vm)?;
        let name = self.vm_name(vm);
        let work_binding = work.binding_digest()?;
        let process = observe_confirmed_restore_exit(|| {
            runtime
                .observe_loaded_snapshot(
                    &name,
                    *work.committed().manifest_digest().as_bytes(),
                    *work_binding.as_bytes(),
                )
                .map_err(Into::into)
        })?;
        self.require_fence(sandbox, epoch, false)?;
        self.validate_action(action)?;
        provider.observe_original(
            &work.source().node,
            &work.source().host_bootstrap,
            self.host_bootstrap_inputs(),
        )?;
        Ok(process.map(|process| RestoreCandidateExitObservation {
            action: action.clone(),
            work_binding,
            process: SourceProcessIdentity {
                pid: process.pid,
                start_time_ticks: process.start_time_ticks,
                boot_id: process.boot_id,
            },
        }))
    }

    pub(crate) fn restore_action(
        &self,
        provider: &ProtectedHostEpochSource,
        profile: &ProtectedCaptureProfile,
        action: &WorkAction<core::EffectId>,
        work: &RestoreWorkRequest,
        activation: Option<&RestoreActivationPermit>,
        observe_only: bool,
    ) -> NodeResult<HostObservation> {
        self.validate_action(action)?;
        let workspace_vm = if let core::Command::ApplyFilePolicy {
            sandbox,
            generation,
            ..
        } = action.command.command()
        {
            Some(self.vm_for_workspace(*sandbox, *generation)?)
        } else {
            None
        };
        let (sandbox, epoch, generation, vm) =
            scope(action, work, &self.config.namespace, workspace_vm)?;
        super::capture::require_source_binding(&work.committed().work().pause, work.source())?;
        profile.require_original_source(work.source())?;
        provider.observe_original(
            &work.source().node,
            &work.source().host_bootstrap,
            self.host_bootstrap_inputs(),
        )?;
        if !readonly_restore_prepare(action.command.command(), observe_only) {
            self.require_fence(sandbox, epoch, false)?;
        }
        let (runtime, protected_boot_plan) =
            self.restore_runtime(provider, work, sandbox, generation, vm)?;
        let context = RestoreContext {
            runtime,
            name: self.vm_name(vm),
            sandbox,
            generation,
            vm,
            manifest: *work.committed().manifest_digest().as_bytes(),
            protected_boot_plan,
            work_digest: work.binding_digest()?,
            action,
            work,
            provider,
            profile,
        };
        let result = match action.command.command() {
            core::Command::PrepareVm { slot, .. } => {
                self.restore_prepare(&context, *slot, observe_only)?
            }
            core::Command::ConfigureNetwork { slot, policy, .. } => {
                self.restore_network(&context, *slot, policy, observe_only)?
            }
            core::Command::ApplyFilePolicy { policy, .. } => {
                self.restore_file_policy(&context, *policy)?
            }
            core::Command::ActivateVm { .. } => {
                self.restore_activate(&context, activation, observe_only)?
            }
            _ => return Err("unsupported restore action".into()),
        };
        if !readonly_restore_prepare(action.command.command(), observe_only) {
            self.require_fence(sandbox, epoch, false)?;
        }
        self.validate_action(action)?;
        provider.observe_original(
            &work.source().node,
            &work.source().host_bootstrap,
            self.host_bootstrap_inputs(),
        )?;
        Ok(HostObservation {
            resource: action.identity.resource.clone(),
            command: action.command.command().clone(),
            result,
        })
    }

    fn restore_prepare(
        &self,
        context: &RestoreContext<'_>,
        slot: core::NetSlotId,
        observe_only: bool,
    ) -> NodeResult<ObservedResult> {
        let observed = if observe_only {
            self.require_slot(context.sandbox, context.generation, context.vm, slot)?;
            observe_prepared_under_fence(
                context.action.identity.epoch,
                || self.fence(context.sandbox),
                || context.observe(),
            )?
        } else {
            let launch = self.secret(context.sandbox, context.generation)?;
            if context.protected_boot_plan.is_none() {
                self.require_restore_compatibility(
                    context.provider,
                    context.work,
                    &context.runtime,
                    &launch,
                )?;
            }
            let stored = super::full_capture::observe_committed_capture(
                context.profile,
                context.work.committed(),
            )?;
            self.write_node_json(
                &self.slot_path(slot),
                &SlotBinding {
                    owner: context.action.identity.owner.clone(),
                    sandbox: context.sandbox,
                    generation: context.generation,
                    vm: context.vm,
                    slot,
                },
            )?;
            context.runtime.load_paused_snapshot(
                &context.name,
                stored.bundle(),
                &context.profile.layout,
                context.manifest,
                *context.work_digest.as_bytes(),
                sandbox_runtime::SnapshotRestoreOptions {
                    timeout: context.profile.api_timeout,
                    track_dirty_pages: self.config.enable_memory_diff,
                    protected_boot_plan: context.protected_boot_plan,
                },
            )?
        };
        let observed = require_loaded_candidate(observed, observe_only)?;
        Ok(ObservedResult::Prepared {
            pid: observed.process.pid,
            start_ticks: observed.process.start_time_ticks,
            boot_id: observed.process.boot_id,
        })
    }

    fn restore_network(
        &self,
        context: &RestoreContext<'_>,
        slot: core::NetSlotId,
        policy: &core::NetworkPolicy,
        observe_only: bool,
    ) -> NodeResult<ObservedResult> {
        let before = if observe_only {
            require_loaded_candidate(context.observe()?, true)?
        } else {
            context.paused()?
        };
        if !observe_only && !matches!(policy, core::NetworkPolicy::DenyAll) {
            context
                .runtime
                .configure_ipv4_uplink(&context.name, policy)?;
        }
        let result = self.observe_network_after_candidate(
            context.sandbox,
            context.generation,
            context.vm,
            slot,
            policy,
        )?;
        if context.observe()? != before {
            return Err("restore candidate changed while configuring network".into());
        }
        Ok(result)
    }

    fn restore_file_policy(
        &self,
        context: &RestoreContext<'_>,
        policy: core::FilePolicyRef,
    ) -> NodeResult<ObservedResult> {
        if policy.digest != self.config.file_policy_digest {
            return Err("restore file policy differs".into());
        }
        let before = context.observe()?;
        observe_running_file_policy(
            &before,
            || self.observe_private_disk_after_candidate(context.sandbox, context.generation),
            || context.observe(),
        )
    }

    fn restore_activate(
        &self,
        context: &RestoreContext<'_>,
        activation: Option<&RestoreActivationPermit>,
        observe_only: bool,
    ) -> NodeResult<ObservedResult> {
        let before = context.observe()?;
        let secret = self.secret(context.sandbox, context.generation)?;
        let listener = self
            .require_hot_fanout_pin(&secret)?
            .map(|_| {
                ListenerBinding::for_restore(context.work, context.action, &context.work_digest)
            })
            .transpose()?;
        let branch_install = context.work.branch_install();
        if context.work.observe_parent_only() && !observe_only {
            return Err("parent observation does not authorize restore activation".into());
        }
        if branch_install.is_some() && listener.is_none() {
            return Err("branch restore requires the protected target listener".into());
        }
        let file_access_verified = std::cell::Cell::new(false);
        let confirm = || {
            // When activation already verified guest file access and no branch
            // listener is active, avoid a redundant back-to-back observe()
            // roundtrip with no service check in between.
            if !observe_only && listener.is_none() && file_access_verified.get() {
                return confirm_running_credential_once(
                    &before,
                    || context.observe(),
                    || Ok(self.secret(context.sandbox, context.generation)? == secret),
                );
            }
            confirm_restore_authorization(
                &before,
                || context.observe(),
                |process| {
                    verify_restore_guest_readiness_once(&file_access_verified, || {
                        self.guest_file_status(&context.name, &secret.token)
                    })?;
                    if let Some(listener) = &listener {
                        listener.observe(|request| {
                            context
                                .runtime
                                .query_checkpoint_control(&context.name, process, request)
                                .map_err(Into::into)
                        })?;
                    }
                    Ok(())
                },
                || Ok(self.secret(context.sandbox, context.generation)? == secret),
            )
        };
        let read_parent = || {
            let after = if observe_only {
                confirm()?
            } else {
                let permit =
                    activation.ok_or("restore activation lacks durable MayHaveExecuted permit")?;
                if permit.action() != context.action
                    || permit.work_binding() != &context.work_digest
                {
                    return Err(
                        "restore activation permit differs from original action/work".into(),
                    );
                }
                finish_permitted_activation(
                    &before,
                    || {
                        context
                            .runtime
                            .activate_loaded_snapshot(
                                &context.name,
                                context.manifest,
                                *context.work_digest.as_bytes(),
                                &before.process,
                            )
                            .map_err(Into::into)
                    },
                    // RAM already contains the template process. Only rotate
                    // authorization; never dispatch startup a second time.
                    || {
                        self.initialize_guest_authorization(&context.name, &secret)?;
                        file_access_verified.set(true);
                        if let Some(listener) = &listener {
                            bind_restored_listener(context, &before.process, listener)?;
                        }
                        Ok(())
                    },
                    confirm,
                )?
            };
            #[cfg(debug_assertions)]
            if !observe_only && Self::restore_activation_gate(context, &after, &secret.token)? {
                file_access_verified.set(false);
                confirm()?;
            }
            Ok(after)
        };
        finish_restore_activation_observation(
            context.work.observe_parent_only(),
            read_parent,
            |after| read_restore_branch_install(context, listener.as_ref(), after, confirm),
        )
    }

    #[cfg(debug_assertions)]
    fn restore_activation_gate(
        context: &RestoreContext<'_>,
        after: &LoadedSnapshotObservation,
        token: &str,
    ) -> NodeResult<bool> {
        use std::{fs::File, os::unix::fs::MetadataExt};
        let Some(gate) = crate::adapter::faults::RestoreActivationGate::configured(context.action)?
        else {
            return Ok(false);
        };
        let path = std::path::Path::new("/run/netns").join(&context.name);
        sandbox_runtime::check_trusted_path(&path)?;
        let expected_inode = context.runtime.observe_recorded_network(&context.name)?;
        let namespace = File::from(rustix::fs::open(
            &path,
            rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )?);
        let actual = namespace.metadata()?;
        let process_namespace =
            File::open(format!("/proc/{}/ns/net", after.process.pid))?.metadata()?;
        if actual.ino() != expected_inode
            || (actual.dev(), actual.ino()) != (process_namespace.dev(), process_namespace.ino())
            || context.observe()?.process != after.process
        {
            return Err("restore gate candidate or original namespace differs".into());
        }
        gate.wait(
            context.action,
            &context.name,
            &after.process,
            &namespace,
            token,
        )?;
        let current = std::fs::symlink_metadata(path)?;
        if (current.dev(), current.ino()) != (actual.dev(), actual.ino()) {
            return Err("restore gate namespace changed while waiting".into());
        }
        Ok(true)
    }
}

#[cfg(test)]
#[path = "restore_activation_tests.rs"]
mod activation_tests;

#[cfg(test)]
#[path = "restore_prepare_observation_tests.rs"]
mod prepare_observation_tests;

#[cfg(test)]
mod restore_perf_tests {
    use super::*;
    use sandbox_runtime::RuntimeProcessIdentity;
    use std::cell::Cell;

    #[test]
    fn single_observe_credential_confirm_avoids_duplicate_vmm_roundtrip() {
        let running = LoadedSnapshotObservation {
            process: RuntimeProcessIdentity {
                pid: 42,
                start_time_ticks: 99,
                boot_id: "00000000-0000-0000-0000-000000000001".into(),
            },
            state: LoadedSnapshotState::Running,
        };
        let calls = Cell::new(0);
        let confirmed = confirm_running_credential_once(
            &running,
            || {
                calls.set(calls.get() + 1);
                Ok(running.clone())
            },
            || Ok(true),
        )
        .unwrap();
        assert_eq!(confirmed, running);
        assert_eq!(calls.get(), 1);

        // Rotated credential or exited candidate still fails closed.
        assert!(
            confirm_running_credential_once(&running, || Ok(running.clone()), || Ok(false))
                .is_err()
        );
        let mut exited = running.clone();
        exited.state = LoadedSnapshotState::Exited;
        assert!(confirm_running_credential_once(&running, || Ok(exited), || Ok(true)).is_err());
    }
}
