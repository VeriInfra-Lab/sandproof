//! On the restored target, drain only the branch revoked by the center.
use super::{ApplicationError, ControllerApplication, ControllerHost, core, map_journal};
use crate::{
    JournalError,
    application::branching::{BranchRelayPort, BranchResumeCleanup, BranchResumeCleanupReceipt},
};
use sandproof_protocol::lifecycle::{AuthenticatedCenterContext, LifecycleOperation};
use std::sync::Arc;

impl<H: ControllerHost> ControllerApplication<H> {
    /// Reconfirm the same member on the original acknowledged Resume target.
    /// # Errors
    /// Unknown progress, changed authorization and an undrained member retain work.
    pub fn reconfirm_recorded_branch_cleanup(
        &self,
        request: &BranchResumeCleanup,
        context: &AuthenticatedCenterContext,
    ) -> Result<Option<BranchResumeCleanupReceipt>, ApplicationError> {
        let LifecycleOperation::Resume {
            target_incarnation, ..
        } = request.resume.request.operation
        else {
            return Err(ApplicationError::Conflict);
        };
        {
            let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            let state = inner
                .journal
                .lifecycle_work_state(&request.resume, context)
                .map_err(map_journal)?;
            let sandbox = state.local.ok_or(ApplicationError::OutcomeUnknown)?.sandbox;
            let staged = inner.journal.stage_branch_cleanup(request, context);
            if (staged.is_ok() || matches!(staged, Err(JournalError::CommitUncertain(_))))
                && let Some(pin) = inner
                    .branch_data_pins
                    .get(&sandbox.0)
                    .and_then(|pins| pins.get(request.member.target.sandbox.as_str()))
                && pin.matches_restored_member(&request.member, target_incarnation)
            {
                pin.revoke();
            }
            staged.map_err(map_journal)?;
        }

        let Some(_session) = self.acquire_lifecycle_session(&request.resume, context)? else {
            return Ok(None);
        };
        let (work, host) = {
            let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            let Some(work) = inner
                .journal
                .branch_cleanup_work(request, context)
                .map_err(map_journal)?
            else {
                return inner
                    .journal
                    .observed_branch_cleanup(request, context)
                    .map_err(map_journal);
            };
            let sandbox = work.action().command.command().sandbox();
            if inner
                .branch_data_pins
                .get(&sandbox.0)
                .and_then(|pins| pins.get(request.member.target.sandbox.as_str()))
                .is_some_and(|pin| {
                    !pin.matches_restored_member(&request.member, target_incarnation)
                        || !pin.routes_dropped()
                })
            {
                return Err(ApplicationError::Busy);
            }
            (work, Arc::clone(&inner.host))
        };
        let core::Command::ActivateVm {
            sandbox,
            generation,
            vm,
            ..
        } = *work.action().command.command()
        else {
            return Err(ApplicationError::OutcomeUnknown);
        };
        let port = BranchRelayPort::new(request.member.target.port.get())
            .ok_or(ApplicationError::OutcomeUnknown)?;
        if !host.branch_data_gate_drained(sandbox, vm, generation, port)? {
            return Err(ApplicationError::Busy);
        }
        let observed = host.reconfirm_lifecycle_branch_cleanup(&work)?;
        if observed.member != request.member {
            return Err(ApplicationError::OutcomeUnknown);
        }
        let receipt = BranchResumeCleanupReceipt {
            cleanup: request.clone(),
            removed: observed.durable_outcome,
        };
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        inner
            .journal
            .finish_branch_cleanup(&receipt, context, &work)
            .map_err(map_journal)?;
        if let Some(pins) = inner.branch_data_pins.get_mut(&sandbox.0) {
            pins.retain(|_, pin| !pin.matches_restored_member(&request.member, target_incarnation));
        }
        Ok(Some(receipt))
    }
}
