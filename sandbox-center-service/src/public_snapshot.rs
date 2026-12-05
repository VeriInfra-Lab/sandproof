//! Public visibility and lifecycle facts from ONE confirmed authority revision.
//! Internal validation objects retain ordinary lifecycle/cleanup responsibility,
//! but never grant a public token or appear in SDK queries/management.
use crate::PublicTemplate;
use crate::application::find;
use sandproof_api::PortError;
use sandproof_center_core::{CenterState, Sandbox};
use sandproof_protocol::{
    ResourceId, SandboxId, TenantId,
    checkpoint::{TargetExecution, TargetId, restore::RestoreRouteIdentity},
    lifecycle::LifecycleAccessIdentity,
};

/// The Restore facts used to select and recheck a lifecycle Renew probe.
#[derive(Clone, Debug)]
pub struct RenewalCheckpointView {
    pub(crate) fences: Vec<(TenantId, TargetExecution)>,
    pub(crate) routes: Vec<RestoreRouteIdentity>,
}

#[derive(Clone, Debug)]
pub struct PublicSnapshot {
    pub state: CenterState,
    pub checkpoint_fences: Vec<(TenantId, TargetExecution)>,
    pub restored_routes: Vec<RestoreRouteIdentity>,
    pub hidden_sandboxes: Vec<SandboxId>,
    pub branch_routes:
        Vec<sandproof_controller_service::application::branching::BranchAccessSelector>,
    /// Immutable bindings projected from the SAME confirmed envelope, not
    /// resolved again through a provider or a mutable alias during a query.
    pub templates: Vec<PublicTemplate>,
}
impl PublicSnapshot {
    pub(crate) fn restored_fenced(&self, route: &RestoreRouteIdentity) -> bool {
        restored_fenced(&self.checkpoint_fences, route)
    }

    pub(crate) fn checkpoint_fenced(
        &self,
        identity: &LifecycleAccessIdentity,
        branch: Option<&SandboxId>,
    ) -> bool {
        checkpoint_fenced(&self.checkpoint_fences, identity, branch)
    }
    /// # Errors
    /// Missing or changed original bindings never fall back to current aliases.
    pub fn bound_template(
        &self,
        revision: &ResourceId,
        digest: &[u8; 32],
    ) -> Result<&PublicTemplate, PortError> {
        self.templates
            .iter()
            .find(|template| template.revision() == revision && template.digest() == *digest)
            .ok_or(PortError::NotFound)
    }
    #[must_use]
    pub fn visible(&self, record: &Sandbox) -> bool {
        record.operations.first().is_some_and(|operation| {
            !self
                .hidden_sandboxes
                .contains(operation.intent().request.binding.session.as_protocol_id())
        })
    }
    /// # Errors
    /// Private validation objects and foreign owners are indistinguishable from
    /// absent public sandboxes, even when their original VM is already Ready.
    pub fn find(&self, tenant: &TenantId, sandbox: &SandboxId) -> Result<&Sandbox, PortError> {
        let record = find(&self.state, tenant, sandbox)?;
        if self.visible(record) {
            Ok(record)
        } else {
            Err(PortError::NotFound)
        }
    }
}

pub(crate) fn restored_fenced(
    fences: &[(TenantId, TargetExecution)],
    route: &RestoreRouteIdentity,
) -> bool {
    fences.iter().any(|(owner, source)| {
        *owner == route.operation.owner
            && source.session == route.execution.session
            && source.incarnation == route.execution.incarnation
            && source.target == route.execution.target
            && source.generation >= route.execution.generation
    })
}
pub(crate) fn checkpoint_fenced(
    fences: &[(TenantId, TargetExecution)],
    identity: &LifecycleAccessIdentity,
    branch: Option<&SandboxId>,
) -> bool {
    fences.iter().any(|(owner, execution)| {
        *owner == identity.operation.owner
            && execution.incarnation == identity.incarnation
            && execution.session == identity.session
            && match (&execution.target, branch) {
                (TargetId::Original { session }, None) => *session == identity.session,
                (TargetId::Branch { branch: target }, Some(branch)) => target == branch,
                _ => false,
            }
    })
}
