//! Current branch route projections installed by a whole-machine Resume.
use super::{BranchBatchLedger, BranchBatchRecord, BranchTarget};
use sandproof_controller_service::application::branching::{BranchAccessSelector, BranchRelayPort};
use sandproof_protocol::{
    SandboxId, TenantId,
    checkpoint::{TargetExecution, TargetId, restore::RestoreRouteIdentity},
};

fn names(route: &RestoreRouteIdentity, sandbox: &SandboxId) -> bool {
    matches!(&route.execution.target, TargetId::Branch { branch } if branch == sandbox)
}

impl BranchBatchRecord {
    pub(crate) fn resumed_restore(&self, sandbox: &SandboxId) -> Option<&RestoreRouteIdentity> {
        self.resumed_restores
            .iter()
            .find(|route| names(route, sandbox))
    }

    pub(super) fn remember_resumed_restore(
        &mut self,
        sandbox: &SandboxId,
        route: RestoreRouteIdentity,
    ) {
        self.forget_resumed_restore(sandbox);
        self.resumed_restores.push(route);
    }

    pub(super) fn forget_resumed_restore(&mut self, sandbox: &SandboxId) {
        self.resumed_restores.retain(|route| !names(route, sandbox));
    }

    pub(super) fn resumed_restores_valid(&self) -> bool {
        self.resumed_restores.len() <= self.plan.len()
            && self
                .resumed_restores
                .iter()
                .enumerate()
                .all(|(index, route)| {
                    let TargetId::Branch { branch } = &route.execution.target else {
                        return false;
                    };
                    route.execution.incarnation == self.identity.incarnation
                        && self.original_incarnation.is_some()
                        && route.execution.session == self.identity.parent
                        && route.matches_branch_source(&route.execution, &self.operation)
                        && BranchRelayPort::new(route.port.get()).is_some()
                        && self
                            .plan
                            .iter()
                            .find(|target| target.sandbox == *branch)
                            .is_some_and(|target| self.holds(target))
                        && !self
                            .plan
                            .iter()
                            .any(|target| self.holds(target) && target.port == route.port)
                        && !self.resumed_restores[..index]
                            .iter()
                            .any(|other| other.port == route.port || names(other, branch))
                })
    }

    pub(crate) fn effective_target(&self, sandbox: &SandboxId) -> Option<BranchTarget> {
        let mut target = self.target(sandbox)?.clone();
        if let Some(route) = self.resumed_restore(sandbox) {
            target.port = route.port;
        }
        Some(target)
    }
}

impl BranchBatchLedger {
    pub(crate) fn resumed_for_member(
        &self,
        selector: &BranchAccessSelector,
    ) -> Option<&RestoreRouteIdentity> {
        let batch = self.find(&selector.operation)?;
        (batch.recorded_plan().1 == &selector.batch)
            .then(|| batch.resumed_restore(&selector.branch))
            .flatten()
    }

    pub(crate) fn resumed_for_execution(
        &self,
        owner: &TenantId,
        execution: &TargetExecution,
    ) -> Option<&RestoreRouteIdentity> {
        let TargetId::Branch { branch } = &execution.target else {
            return None;
        };
        let batch = self.find_branch(owner, branch)?;
        let route = batch.resumed_restore(branch)?;
        (route.execution.incarnation == execution.incarnation
            && route.execution.session == execution.session)
            .then_some(route)
    }

    pub(crate) fn active_resumed_restores(&self) -> impl Iterator<Item = &RestoreRouteIdentity> {
        self.batches.iter().filter(|batch| !self.shields_frozen_batch(&batch.operation))
            .flat_map(|batch| batch.resumed_restores.iter().filter(move |route| {
                matches!(&route.execution.target, TargetId::Branch { branch } if batch.target(branch).is_some())
            }))
    }
}
