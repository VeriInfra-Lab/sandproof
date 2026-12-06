//! Dispatch admitted whole-machine branch work from the original durable inbox.
use crate::lifecycle_dispatch::{CurrentObservationError, time_left};
use crate::{AuthorityPort, CenterApplication, HostPort, TemplateProvider};
use sandproof_api::PortError;
use sandproof_internal::frozen_lifecycle::{FrozenLifecycleCall, FrozenLifecycleReply};
use sandproof_protocol::lifecycle::{
    AcceptedLifecycleIntent, CurrentResumeReadiness, LifecycleOperation, SessionId,
};
use sandproof_protocol::{TenantId, checkpoint::host::IsolatedSaveValidation};
use std::time::Instant;

pub(crate) fn matches_frozen_create(
    scope: &IsolatedSaveValidation,
    owner: &TenantId,
    original: &AcceptedLifecycleIntent,
) -> bool {
    owner.as_str().parse::<u64>().ok() == Some(scope.tenant.get())
        && original.center.deployment == scope.deployment
        && matches!(&original.request.operation, LifecycleOperation::Create {create, ..}
            if &create.template_digest == scope.descriptor_digest.as_bytes())
}

impl<A: AuthorityPort, H: HostPort, T: TemplateProvider> CenterApplication<A, H, T> {
    pub(super) fn uses_frozen_branch_lifecycle(
        &self,
        owner: &TenantId,
        session: &SessionId,
    ) -> Result<bool, PortError> {
        if !self
            .whole_machine_branch_lifecycle
            .iter()
            .any(|scope| owner.as_str().parse::<u64>().ok() == Some(scope.tenant.get()))
        {
            return Ok(false);
        }
        let state = self.snapshot()?;
        let original = state
            .lifecycle_session(owner, session)
            .and_then(|record| record.operations().first())
            .ok_or(PortError::NotFound)?
            .intent();
        Ok(self
            .whole_machine_branch_lifecycle
            .iter()
            .any(|scope| matches_frozen_create(scope, owner, original)))
    }

    /// None selects ordinary work. A pending protected operation never falls back.
    pub(super) fn reconcile_frozen_lifecycle(
        &self,
        intent: &AcceptedLifecycleIntent,
        deadline: Instant,
    ) -> Result<Option<bool>, PortError> {
        if !matches!(
            intent.request.operation,
            LifecycleOperation::Unload { .. } | LifecycleOperation::Resume { .. }
        ) {
            return Ok(None);
        }
        let Some(authority) = self
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .frozen_lifecycle_authority()
        else {
            return Ok(None);
        };
        let node = &intent.request.binding.node;
        if matches!(intent.request.operation, LifecycleOperation::Unload { .. }) {
            let Some(roster) = authority.persisted_frozen_unload(intent)? else {
                return Ok(None);
            };
            let call = FrozenLifecycleCall::Unload(roster);
            let Ok(reply) = self.hosts.frozen_lifecycle(&call, time_left(deadline)?) else {
                return Ok(Some(false));
            };
            if !reply.matches(&call) {
                return Ok(Some(false));
            }
            let FrozenLifecycleReply::Unload(Some(receipt)) = reply else {
                return Ok(Some(false));
            };
            time_left(deadline)?;
            return pending(authority.confirm_frozen_branch_unload(node, &receipt, self.now()?));
        }
        if !authority.has_frozen_resume(intent)? {
            return Ok(None);
        }
        match authority.branch_resume_publication(node, intent) {
            Ok(Some(_)) => return Ok(Some(true)),
            Ok(None) => {}
            Err(PortError::Conflict | PortError::NotFound) => return Ok(Some(false)),
            Err(error) => return Err(error),
        }
        let permit = match authority.branch_resume_permit(node, intent, self.now()?) {
            Ok(permit) => permit,
            Err(PortError::Conflict | PortError::NotFound) => return Ok(Some(false)),
            Err(error) => return Err(error),
        };
        let call = FrozenLifecycleCall::Resume(permit);
        let Ok(reply) = self.hosts.frozen_lifecycle(&call, time_left(deadline)?) else {
            return Ok(Some(false));
        };
        if !reply.matches(&call) {
            return Ok(Some(false));
        }
        if let Some(work) = authority
            .branch_resume_cleanup_work(node, intent)?
            .into_iter()
            .next()
        {
            if let Ok(Some(receipt)) = self
                .hosts
                .branch_resume_cleanup(&work, time_left(deadline)?)
                && receipt.cleanup == work
            {
                time_left(deadline)?;
                pending(authority.confirm_branch_resume_cleanup(node, &receipt))?;
            }
            // Reread installation and the current selection after physical removal.
            return Ok(Some(false));
        }
        let FrozenLifecycleReply::Resume(Some(receipt)) = reply else {
            return Ok(Some(false));
        };
        match self.current_resume_observation_before(intent, deadline) {
            Ok(view) if matches!(view.readiness, CurrentResumeReadiness::Observed { .. }) => {}
            Err(CurrentObservationError::Shared(error)) => return Err(error),
            _ => return Ok(Some(false)),
        }
        time_left(deadline)?;
        pending(authority.confirm_branch_resume_selected(
            node,
            &receipt,
            &receipt.restored_routes,
            || self.now(),
        ))
    }
}

fn pending(result: Result<(), PortError>) -> Result<Option<bool>, PortError> {
    match result {
        Ok(()) => Ok(Some(true)),
        Err(PortError::Conflict | PortError::NotFound | PortError::Busy) => Ok(Some(false)),
        Err(error) => Err(error),
    }
}
