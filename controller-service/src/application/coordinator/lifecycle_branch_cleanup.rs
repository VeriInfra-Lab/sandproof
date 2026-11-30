//! On the restored target, drain only the branches revoked by the center.
use super::{ApplicationError, ControllerApplication, ControllerHost, Inner, core, map_journal};
use crate::{
    JournalError,
    application::branching::{BranchRelayPort, BranchResumePermit, BranchSnapshotMember},
};
use sandproof_protocol::{
    internal::NodeIdentity,
    lifecycle::{AuthenticatedCenterContext, IncarnationId},
};
use std::sync::Arc;

fn revoke_members<H: ControllerHost>(
    inner: &Inner<H>,
    sandbox: core::SandboxId,
    incarnation: IncarnationId,
    members: &[BranchSnapshotMember],
) {
    if let Some(handles) = inner.branch_data_pins.get(&sandbox.0) {
        for member in members {
            if let Some(pin) = handles.get(member.target.sandbox.as_str())
                && pin.matches_restored_member(member, incarnation)
            {
                pin.revoke();
            }
        }
    }
}

impl<H: ControllerHost> ControllerApplication<H> {
    pub(super) fn stage_lifecycle_branch_cleanup(
        &self,
        permit: &BranchResumePermit,
        node: &NodeIdentity,
    ) -> Result<(AuthenticatedCenterContext, BranchResumePermit), ApplicationError> {
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        let context = inner
            .journal
            .recorded_lifecycle_context(&permit.resume, node)
            .map_err(map_journal)?;
        let state = inner
            .journal
            .lifecycle_work_state(&permit.resume, &context)
            .map_err(map_journal)?;
        let sandbox = state.local.ok_or(ApplicationError::OutcomeUnknown)?.sandbox;
        match inner.journal.stage_branch_cleanup(permit, &context) {
            Ok((original, revoked)) => {
                revoke_members(
                    &inner,
                    sandbox,
                    permit.selection.target_incarnation,
                    &revoked,
                );
                Ok((context, original))
            }
            Err(error) => {
                if matches!(error, JournalError::CommitUncertain(_)) {
                    revoke_members(
                        &inner,
                        sandbox,
                        permit.selection.target_incarnation,
                        &permit.selection.discard,
                    );
                }
                Err(map_journal(error))
            }
        }
    }

    pub(super) fn drive_lifecycle_branch_cleanup(
        &self,
        permit: &BranchResumePermit,
        context: &AuthenticatedCenterContext,
    ) -> Result<bool, ApplicationError> {
        let Some(_session) = self.acquire_lifecycle_session(&permit.resume, context)? else {
            return Ok(false);
        };
        let (work, host) = {
            let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            let Some(work) = inner
                .journal
                .branch_cleanup_work(permit, context)
                .map_err(map_journal)?
            else {
                return Ok(false);
            };
            let sandbox = work.action().command.command().sandbox();
            if inner.branch_data_pins.get(&sandbox.0).is_some_and(|pins| {
                work.items().iter().any(|item| {
                    pins.get(item.member.target.sandbox.as_str())
                        .is_some_and(|pin| {
                            !pin.matches_restored_member(
                                &item.member,
                                permit.selection.target_incarnation,
                            ) || !pin.drained()
                        })
                })
            }) {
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
        for item in work.items() {
            let port = BranchRelayPort::new(item.member.target.port.get())
                .ok_or(ApplicationError::OutcomeUnknown)?;
            if !host.branch_data_gate_drained(sandbox, vm, generation, port)? {
                return Err(ApplicationError::Busy);
            }
        }

        let receipts = host.reconfirm_lifecycle_branch_cleanup(&work)?;
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        inner
            .journal
            .finish_branch_cleanup(permit, context, &work, receipts)
            .map_err(map_journal)?;
        if let Some(pins) = inner.branch_data_pins.get_mut(&sandbox.0) {
            pins.retain(|_, pin| {
                !work.items().iter().any(|item| {
                    pin.matches_restored_member(&item.member, permit.selection.target_incarnation)
                })
            });
        }
        Ok(true)
    }
}
