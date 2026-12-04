use super::{HotFanoutTemplate, LinuxWorker, core};
use sandbox_runtime::{OriginalPauseObservation, Runtime, RuntimeProcessIdentity};
use sandproof_controller_service::application::{
    ApplicationError,
    branching::{BranchProviderReply, BranchProviderRequest},
};
use sandproof_controller_service::capture::SourceProcessIdentity;
use sandproof_protocol::ResourceId;
use std::time::Duration;

/// Connection factory restricted to the protected socket of one original VM.
pub struct NativeBranchControl {
    runtime: Runtime,
    vm: String,
    process: Option<RuntimeProcessIdentity>,
}

impl NativeBranchControl {
    /// Identifier used by the protected guest listener for this VMM.
    #[must_use]
    pub fn runtime_id(&self) -> &str {
        &self.vm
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
            process: Some(original),
        })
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
            process,
        }))
    }
}
