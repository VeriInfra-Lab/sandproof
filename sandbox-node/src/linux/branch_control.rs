use super::{HotFanoutTemplate, LinuxWorker, NodeResult, core};
use sandbox_runtime::{OriginalPauseObservation, Runtime, RuntimeProcessIdentity};
use sandproof_controller_service::HostSlotContext;
use sandproof_controller_service::application::{
    ApplicationError,
    branching::{BranchProviderReply, BranchProviderRequest},
};
use sandproof_controller_service::capture::{
    BranchFreezeReceipt, BranchFreezeRequest, SourceObservationRequirement, SourceProcessIdentity,
};
use sandproof_protocol::ResourceId;
use std::time::Duration;

/// Connection factory restricted to the protected socket of one original VM.
pub struct NativeBranchControl {
    runtime: Runtime,
    vm: String,
    generation: core::Generation,
    process: Option<RuntimeProcessIdentity>,
}

impl NativeBranchControl {
    /// Identifier used by the protected guest listener for this VMM.
    #[must_use]
    pub fn runtime_id(&self) -> &str {
        &self.vm
    }

    /// Freeze or read back the exact roster over the original protected gate.
    /// # Errors
    /// A changed source process, generation, or nonmatching reply is unknown.
    fn exchange_whole_vm_branch_freeze(
        &self,
        request: &BranchFreezeRequest,
        expected_source: &SourceProcessIdentity,
        observe_only: bool,
    ) -> Result<BranchFreezeReceipt, ApplicationError> {
        let process = self
            .process
            .as_ref()
            .filter(|process| {
                process.pid == expected_source.pid
                    && process.start_time_ticks == expected_source.start_time_ticks
                    && process.boot_id == expected_source.boot_id
                    && self.vm == request.source_runtime_id.as_str()
                    && self.generation == request.source_generation
            })
            .ok_or(ApplicationError::OutcomeUnknown)?;
        let operation = if observe_only {
            "checkpoint_observe_whole_vm_branches"
        } else {
            "checkpoint_freeze_whole_vm_branches"
        };
        let body = serde_json::to_vec(&serde_json::json!({
            "operation": operation, "version": 1, "freeze": request,
        }))
        .map_err(|_| ApplicationError::OutcomeUnknown)?;
        let reply = self
            .runtime
            .exchange_hot_fanout_control(&self.vm, process, &body, Duration::from_secs(8))
            .map_err(|_| ApplicationError::OutcomeUnknown)?;
        let receipt: BranchFreezeReceipt =
            serde_json::from_slice(&reply).map_err(|_| ApplicationError::OutcomeUnknown)?;
        if !receipt.confirms(request) {
            return Err(ApplicationError::OutcomeUnknown);
        }
        Ok(receipt)
    }

    /// Connect a material export or import to the original protected VMM.
    ///
    /// # Errors
    /// Unavailable provenance or transport failure preserves the original work.
    pub fn open_checkpoint_material(
        &self,
        request: &[u8],
        timeout: Duration,
    ) -> Result<sandbox_runtime::HotFanoutMaterialStream, ApplicationError> {
        let original = self
            .process
            .as_ref()
            .ok_or(ApplicationError::OutcomeUnknown)?;
        self.runtime
            .open_hot_fanout_material(&self.vm, original, request, timeout)
            .map_err(|_| ApplicationError::OutcomeUnknown)
    }

    /// Exchange a checkpoint control frame within the caller's original deadline.
    ///
    /// # Errors
    /// Requires the original process and protected socket to remain available.
    pub fn exchange_checkpoint(
        &self,
        bytes: &[u8],
        timeout: Duration,
    ) -> Result<Vec<u8>, ApplicationError> {
        let process = self
            .process
            .as_ref()
            .ok_or(ApplicationError::OutcomeUnknown)?;
        self.runtime
            .exchange_hot_fanout_control(&self.vm, process, bytes, timeout)
            .map_err(|_| ApplicationError::OutcomeUnknown)
    }

    /// Exchange the original guest request and signal a complete frame write.
    ///
    /// # Errors
    /// A timeout, replacement or failed exchange gives no outcome evidence.
    pub fn exchange_branch_guest_with_send(
        &self,
        bytes: &[u8],
        on_sent: impl FnOnce(),
    ) -> Result<Vec<u8>, ApplicationError> {
        let process = self
            .process
            .as_ref()
            .ok_or(ApplicationError::OutcomeUnknown)?;
        self.runtime
            .exchange_hot_fanout_control_with_send(
                &self.vm,
                process,
                bytes,
                Duration::from_secs(8),
                on_sent,
            )
            .map_err(|_| ApplicationError::OutcomeUnknown)
    }

    /// The caller retains the original helper gate throughout this exchange.
    /// # Errors
    /// A timeout, replacement or failed exchange gives no outcome evidence.
    pub fn exchange(
        &self,
        request: BranchProviderRequest<'_>,
    ) -> Result<BranchProviderReply, ApplicationError> {
        match request {
            BranchProviderRequest::Guest(bytes) => self
                .exchange_checkpoint(bytes, Duration::from_secs(8))
                .map(BranchProviderReply::Guest),
            BranchProviderRequest::ConfirmParentExit(expected) => {
                let expected = RuntimeProcessIdentity {
                    pid: expected.pid,
                    start_time_ticks: expected.start_time_ticks,
                    boot_id: expected.boot_id.clone(),
                };
                match self
                    .runtime
                    .observe_original_pause_state(&self.vm, &expected)
                {
                    Ok(OriginalPauseObservation::Exited) => Ok(BranchProviderReply::ParentExited),
                    _ => Err(ApplicationError::OutcomeUnknown),
                }
            }
        }
    }
}

pub(super) struct BranchPinRequirement<'a> {
    checkpoint: &'a ResourceId,
    scope: Option<&'a ResourceId>,
    descriptor: Option<[u8; 32]>,
}

impl<'a> BranchPinRequirement<'a> {
    pub(super) fn save(checkpoint: &'a ResourceId, descriptor: [u8; 32]) -> Self {
        Self {
            checkpoint,
            scope: None,
            descriptor: Some(descriptor),
        }
    }

    pub(super) fn matches(&self, pin: &HotFanoutTemplate) -> bool {
        pin.checkpoint_id == self.checkpoint.as_str()
            && self
                .scope
                .is_none_or(|scope| pin.checkpoint_scope.as_ref() == Some(scope))
            && self
                .descriptor
                .is_none_or(|digest| pin.descriptor_digest == digest)
    }
}

impl LinuxWorker {
    pub(crate) fn checkpoint_candidate_control(
        &self,
        sandbox: core::SandboxId,
        vm: core::VmId,
        generation: core::Generation,
        source: &SourceProcessIdentity,
    ) -> Result<NativeBranchControl, ApplicationError> {
        let runtime = self
            .runtime(sandbox, vm)
            .map_err(|_| ApplicationError::OutcomeUnknown)?;
        let vm = self.vm_name(vm);
        let original = RuntimeProcessIdentity {
            pid: source.pid,
            start_time_ticks: source.start_time_ticks,
            boot_id: source.boot_id.clone(),
        };
        let current = runtime
            .source_process_identity(&vm)
            .map_err(|_| ApplicationError::OutcomeUnknown)?;
        if current != original {
            return Err(ApplicationError::OutcomeUnknown);
        }
        Ok(NativeBranchControl {
            runtime,
            vm,
            generation,
            process: Some(original),
        })
    }

    pub(crate) fn lifecycle_branch_freeze(
        &self,
        provider: &crate::ProtectedHostEpochSource,
        context: &HostSlotContext,
        request: &BranchFreezeRequest,
        source: &SourceObservationRequirement,
        observe_only: bool,
    ) -> NodeResult<BranchFreezeReceipt> {
        if request.source_runtime_id != source.resource.id
            || request.source_work_sha256 != source.work_binding
            || request.capture.operation.node != source.node
            || *context != self.original_source_context(&source.resource)?
            || context.binding.generation != request.source_generation
        {
            return Err("whole-VM branch freeze source differs".into());
        }
        let binding = context.binding;
        let secret = self.secret(binding.sandbox, binding.generation)?;
        if !self.persistent_unload_parent(&secret)? {
            return Err("whole-VM branch freeze requires the original protected parent".into());
        }
        let slot = self.runtime_host_slot(context.position, binding.vm)?;
        let _gate = slot.helper_gate.try_acquire(Some(&slot))?;
        provider.observe_original(
            &source.node,
            &source.host_bootstrap,
            self.host_bootstrap_inputs(),
        )?;
        if *context != self.original_source_context(&source.resource)? {
            return Err("whole-VM branch freeze slot changed".into());
        }
        let runtime = self.runtime(binding.sandbox, binding.vm)?;
        let control = NativeBranchControl {
            process: Some(crate::source_observation::expected_source(source)?),
            runtime,
            vm: self.vm_name(binding.vm),
            generation: binding.generation,
        };
        control
            .exchange_whole_vm_branch_freeze(request, &source.source, observe_only)
            .map_err(|_| "whole-VM branch freeze was not confirmed".into())
    }

    pub(crate) fn prepare_branch_control(
        &self,
        sandbox: core::SandboxId,
        vm: core::VmId,
        generation: core::Generation,
        checkpoint: &ResourceId,
        count: usize,
        checkpoint_scope: Option<&ResourceId>,
    ) -> Result<Option<NativeBranchControl>, ApplicationError> {
        self.open_branch_control(
            sandbox,
            vm,
            generation,
            &BranchPinRequirement {
                checkpoint,
                scope: checkpoint_scope,
                descriptor: None,
            },
            count,
        )
    }

    pub(crate) fn prepare_checkpoint_save_control(
        &self,
        sandbox: core::SandboxId,
        vm: core::VmId,
        generation: core::Generation,
        checkpoint: &ResourceId,
        descriptor: [u8; 32],
    ) -> Result<Option<NativeBranchControl>, ApplicationError> {
        self.open_branch_control(
            sandbox,
            vm,
            generation,
            &BranchPinRequirement::save(checkpoint, descriptor),
            1,
        )
    }

    fn open_branch_control(
        &self,
        sandbox: core::SandboxId,
        vm: core::VmId,
        generation: core::Generation,
        requirement: &BranchPinRequirement<'_>,
        count: usize,
    ) -> Result<Option<NativeBranchControl>, ApplicationError> {
        let template = self
            .hot_fanout_template_for_generation(sandbox, generation)
            .map_err(|_| ApplicationError::OutcomeUnknown)?;
        let Some(template) = template.filter(|pin| requirement.matches(pin)) else {
            return Ok(None);
        };
        if count > usize::from(template.max_branches) {
            return Err(ApplicationError::QuotaExceeded);
        }
        let runtime = self
            .runtime(sandbox, vm)
            .map_err(|_| ApplicationError::OutcomeUnknown)?;
        let vm = self.vm_name(vm);
        let process = runtime.source_process_identity(&vm).ok();
        Ok(Some(NativeBranchControl {
            runtime,
            vm,
            generation,
            process,
        }))
    }
}
