//! Decisions for one training batch. Persist transitions in the center authority
//! before dispatch or publication. Guest observations require trusted transport
//! and a current parent check at the caller.
mod frozen;
mod restored;
pub(crate) use frozen::{FrozenBranches, ResumeInstall};
use sandproof_controller_service::application::branching::{
    BranchAccessSelector, BranchBatchIdentity, BranchControlAction, BranchRelayPort,
    BranchResumeSelection, BranchSnapshot, BranchSnapshotMember, BranchStartFailure, BranchTarget,
    MAX_HOT_FANOUT_BRANCHES, PublicBranchBatch, PublicBranchBatchRequest, PublicBranchBatchResult,
    valid_ready_targets,
};
use sandproof_protocol::{
    ResourceId, SandboxId, TenantId,
    checkpoint::restore::RestoreRouteIdentity,
    lifecycle::{ContentDigest, IncarnationId, LifecycleOperation, OperationKey, SessionId},
};
use serde::{Deserialize, Serialize};
mod close;
use close::CheckpointClose;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BatchError {
    Identity,
    Conflict,
    Capacity,
    InvalidTargets,
    WrongPhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum BranchPhase {
    Active,
    Revoking,
    Released,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
enum State {
    Pending {},
    Ready { branches: Vec<BranchPhase> },
    CleaningUp { reason: BranchStartFailure },
    Failed { reason: BranchStartFailure },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BranchBatchRecord {
    operation: OperationKey,
    request: PublicBranchBatchRequest,
    identity: BranchBatchIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original_incarnation: Option<IncarnationId>,
    plan: Vec<BranchTarget>,
    state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_exit: Option<ContentDigest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    checkpoint_closes: Vec<CheckpointClose>,
    // Current bindings confirmed by a whole-machine Resume. The original
    // allocation and the Restore activation receipt remain immutable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    resumed_restores: Vec<RestoreRouteIdentity>,
}

impl BranchBatchRecord {
    pub(crate) fn reserve(
        operation: OperationKey,
        identity: BranchBatchIdentity,
        request: PublicBranchBatchRequest,
        plan: Vec<BranchTarget>,
        available: usize,
    ) -> Result<Self, BatchError> {
        if operation.window != request.window
            || operation.sequence != request.sequence
            || identity.checkpoint != request.checkpoint
        {
            return Err(BatchError::Identity);
        }
        if usize::from(request.count.get()) > available {
            return Err(BatchError::Capacity);
        }
        if !valid_ready_targets(&plan, &plan, request.count)
            || !plan
                .iter()
                .all(|target| target.sandbox.as_str().starts_with("branch-"))
        {
            return Err(BatchError::InvalidTargets);
        }
        Ok(Self {
            operation,
            request,
            identity,
            original_incarnation: None,
            plan,
            state: State::Pending {},
            parent_exit: None,
            checkpoint_closes: Vec::new(),
            resumed_restores: Vec::new(),
        })
    }

    /// Check the full request before checking current parent phase or capacity.
    pub(crate) fn replay(
        &self,
        operation: &OperationKey,
        parent: &SessionId,
        request: &PublicBranchBatchRequest,
    ) -> Result<Option<PublicBranchBatch>, BatchError> {
        if &self.operation != operation {
            return Ok(None);
        }
        if &self.identity.parent != parent || &self.request != request {
            return Err(BatchError::Conflict);
        }
        Ok(Some(self.public_result()))
    }

    pub(crate) fn publish(
        &mut self,
        identity: &BranchBatchIdentity,
        observed: &[BranchTarget],
    ) -> Result<(), BatchError> {
        self.require_identity(identity)?;
        if self.parent_exit.is_some() || !matches!(self.state, State::Pending {}) {
            return Err(BatchError::WrongPhase);
        }
        if !valid_ready_targets(&self.plan, observed, self.request.count) {
            return Err(BatchError::InvalidTargets);
        }
        self.state = State::Ready {
            branches: vec![BranchPhase::Active; self.plan.len()],
        };
        Ok(())
    }

    pub(crate) fn begin_cleanup(&mut self, reason: BranchStartFailure) {
        if self.parent_exit.is_none()
            && matches!(self.state, State::Pending {} | State::Ready { .. })
        {
            self.state = State::CleaningUp { reason };
        }
    }

    pub(crate) fn begin_historical_material_cleanup(&mut self) -> Result<(), BatchError> {
        if self.parent_exit.is_some() || !matches!(self.state, State::Pending {}) {
            return Err(BatchError::WrongPhase);
        }
        self.begin_cleanup(BranchStartFailure::CheckpointUnavailable);
        Ok(())
    }

    /// Call after physical cleanup (or an authoritative observation of the
    /// original VM's loss). A timeout or absent PID list is insufficient.
    pub(crate) fn confirm_cleanup(
        &mut self,
        identity: &BranchBatchIdentity,
    ) -> Result<(), BatchError> {
        self.require_identity(identity)?;
        if self.parent_exit.is_some() {
            return Err(BatchError::WrongPhase);
        }
        let (State::CleaningUp { reason } | State::Failed { reason }) = self.state else {
            return Err(BatchError::WrongPhase);
        };
        self.state = State::Failed { reason };
        self.resumed_restores.clear();
        Ok(())
    }

    pub(crate) fn begin_release(&mut self, sandbox: &SandboxId) -> Result<(), BatchError> {
        let branch = self.branch_mut(sandbox)?;
        if *branch == BranchPhase::Active {
            *branch = BranchPhase::Revoking;
        }
        Ok(())
    }

    pub(crate) fn confirm_release(
        &mut self,
        identity: &BranchBatchIdentity,
        sandbox: &SandboxId,
    ) -> Result<(), BatchError> {
        self.require_identity(identity)?;
        let branch = self.branch_mut(sandbox)?;
        if *branch == BranchPhase::Active {
            return Err(BatchError::WrongPhase);
        }
        *branch = BranchPhase::Released;
        self.forget_resumed_restore(sandbox);
        Ok(())
    }

    /// Final authorization also rechecks owning tenant, parent incarnation and
    /// lifetime in the same authoritative view.
    pub(crate) fn target(&self, sandbox: &SandboxId) -> Option<&BranchTarget> {
        if self.parent_exit.is_some() {
            return None;
        }
        let State::Ready { branches } = &self.state else {
            return None;
        };
        let index = self
            .plan
            .iter()
            .position(|target| &target.sandbox == sandbox)?;
        (branches.get(index) == Some(&BranchPhase::Active)).then(|| &self.plan[index])
    }

    pub(crate) fn reserved(&self) -> usize {
        match &self.state {
            State::Pending {} | State::CleaningUp { .. } => self.plan.len(),
            State::Ready { branches } => branches
                .iter()
                .filter(|phase| **phase != BranchPhase::Released)
                .count(),
            State::Failed { .. } => 0,
        }
    }

    pub(crate) fn public_result(&self) -> PublicBranchBatch {
        let result = match self.state {
            _ if self.parent_exit.is_some() && self.reserved() != 0 => {
                PublicBranchBatchResult::CleaningUp {}
            }
            State::Pending {} => PublicBranchBatchResult::Pending {},
            State::CleaningUp { .. } => PublicBranchBatchResult::CleaningUp {},
            State::Ready { .. } if self.reserved() == 0 => PublicBranchBatchResult::Retired {},
            State::Ready { .. } => PublicBranchBatchResult::Ready {
                branches: self
                    .plan
                    .iter()
                    .map(|target| target.sandbox.clone())
                    .collect(),
            },
            State::Failed { reason } => PublicBranchBatchResult::Failed { reason },
        };
        PublicBranchBatch {
            operation: self.operation.clone(),
            parent: self.identity.parent.clone(),
            result,
        }
    }

    pub(crate) fn next_action(&self) -> Option<BranchControlAction> {
        self.next_action_except(|_| false)
    }

    pub(crate) fn next_action_except(
        &self,
        excluded: impl Fn(&SandboxId) -> bool,
    ) -> Option<BranchControlAction> {
        if self.parent_exit.is_some() {
            return None;
        }
        match &self.state {
            State::Pending {} => Some(BranchControlAction::Start {}),
            State::CleaningUp { .. } => Some(BranchControlAction::Release { branch: None }),
            State::Ready { branches } => {
                if let Some((target, _)) = self.plan.iter().zip(branches).find(|(target, phase)| {
                    **phase == BranchPhase::Revoking && !excluded(&target.sandbox)
                }) {
                    return Some(BranchControlAction::Release {
                        branch: Some(target.sandbox.clone()),
                    });
                }
                branches
                    .contains(&BranchPhase::Active)
                    .then_some(BranchControlAction::Observe {})
            }
            State::Failed { .. } => None,
        }
    }

    pub(crate) fn recorded_plan(&self) -> (&OperationKey, &BranchBatchIdentity, &[BranchTarget]) {
        (&self.operation, &self.identity, &self.plan)
    }

    pub(crate) fn matches_original_identity(&self, identity: &BranchBatchIdentity) -> bool {
        self.identity.parent == identity.parent
            && self.identity.checkpoint == identity.checkpoint
            && self.identity.batch == identity.batch
            && self
                .original_incarnation
                .unwrap_or(self.identity.incarnation)
                == identity.incarnation
    }

    pub(crate) fn names_branch(&self, id: &SandboxId) -> bool {
        self.plan.iter().any(|target| &target.sandbox == id)
    }

    fn holds(&self, target: &BranchTarget) -> bool {
        match &self.state {
            State::Pending {} | State::CleaningUp { .. } => true,
            State::Ready { branches } => self
                .plan
                .iter()
                .position(|planned| planned == target)
                .and_then(|index| branches.get(index))
                .is_some_and(|phase| *phase != BranchPhase::Released),
            State::Failed { .. } => false,
        }
    }

    fn is_valid(&self) -> bool {
        self.plan
            .iter()
            .all(|target| target.sandbox.as_str().starts_with("branch-"))
            && self.operation.window == self.request.window
            && self.operation.sequence == self.request.sequence
            && self.identity.checkpoint == self.request.checkpoint
            && self
                .original_incarnation
                .is_none_or(|original| original.get() < self.identity.incarnation.get())
            && self
                .parent_exit
                .is_none_or(|source| *source.as_bytes() != [0; 32])
            && valid_ready_targets(&self.plan, &self.plan, self.request.count)
            && self.closes_valid()
            && self.resumed_restores_valid()
            && match &self.state {
                State::Ready { branches } => branches.len() == self.plan.len(),
                _ => true,
            }
    }

    fn same_execution(
        &self,
        owner: &TenantId,
        parent: &SessionId,
        incarnation: IncarnationId,
    ) -> bool {
        &self.operation.owner == owner
            && &self.identity.parent == parent
            && self.identity.incarnation == incarnation
    }

    pub(crate) fn require_identity(
        &self,
        identity: &BranchBatchIdentity,
    ) -> Result<(), BatchError> {
        if &self.identity != identity {
            return Err(BatchError::Identity);
        }
        Ok(())
    }

    fn branch_mut(&mut self, sandbox: &SandboxId) -> Result<&mut BranchPhase, BatchError> {
        if self.parent_exit.is_some() {
            return Err(BatchError::WrongPhase);
        }
        let State::Ready { branches } = &mut self.state else {
            return Err(BatchError::WrongPhase);
        };
        let index = self
            .plan
            .iter()
            .position(|target| &target.sandbox == sandbox)
            .ok_or(BatchError::Identity)?;
        branches.get_mut(index).ok_or(BatchError::Identity)
    }
}

/// All live reservations and retained batch results occupy bounded storage.
/// The caller must save this with the parent record in the same commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BranchBatchLedger {
    limits: BranchBatchLimits,
    templates: Vec<ResourceId>,
    batches: Vec<BranchBatchRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    frozen: Vec<FrozenBranches>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchBatchLimits {
    pub max_batches: u16,
    pub max_branches_per_vm: u16,
    pub first_port: u16,
}

impl BranchBatchLimits {
    fn contains(self, port: u16) -> bool {
        port.checked_sub(self.first_port)
            .is_some_and(|index| index < self.max_branches_per_vm)
    }

    fn is_valid(self) -> bool {
        self.max_batches > 0
            && (1..=MAX_HOT_FANOUT_BRANCHES).contains(&self.max_branches_per_vm)
            && self.first_port > 0
            && self
                .first_port
                .checked_add(self.max_branches_per_vm - 1)
                .is_some()
            && BranchRelayPort::new(self.first_port).is_some()
            && self
                .first_port
                .checked_add(self.max_branches_per_vm - 1)
                .and_then(BranchRelayPort::new)
                .is_some()
    }
}

impl BranchBatchLedger {
    pub(crate) fn limits(&self) -> BranchBatchLimits {
        self.limits
    }

    pub(crate) fn templates(&self) -> &[ResourceId] {
        &self.templates
    }

    pub(crate) fn append_template(&mut self, revision: ResourceId) {
        self.templates.push(revision);
    }

    pub(crate) fn required_bytes(&self) -> usize {
        let max_members = usize::from(self.limits.max_branches_per_vm);
        let branch_records =
            usize::from(self.limits.max_batches).saturating_mul(max_members * 384 + 2048);
        // Charge room for the full frozen membership at the acceptance CAS.
        let routes = self
            .batches
            .iter()
            .map(|batch| batch.resumed_restores.len())
            .sum::<usize>();
        let frozen_routes = self
            .frozen
            .iter()
            .flat_map(|row| row.snapshot.members())
            .filter(|member| member.restored.is_some())
            .count();
        branch_records
            .saturating_add((routes + frozen_routes).saturating_mul(2048))
            .saturating_add(
                self.frozen
                    .len()
                    .saturating_mul(max_members * 2048 + 10 * 1024),
            )
    }

    pub(crate) fn new(
        limits: BranchBatchLimits,
        templates: Vec<ResourceId>,
    ) -> Result<Self, BatchError> {
        if !limits.is_valid() || !valid_templates(&templates) {
            return Err(BatchError::Capacity);
        }
        Ok(Self {
            limits,
            templates,
            batches: Vec::new(),
            frozen: Vec::new(),
        })
    }

    pub(crate) fn available_ports(
        &self,
        parent: &SessionId,
        count: usize,
    ) -> Result<Vec<u16>, BatchError> {
        let ports: Vec<_> = (0..self.limits.max_branches_per_vm)
            .map(|offset| self.limits.first_port + offset)
            .filter(|port| !self.holds_port(parent, *port))
            .take(count)
            .collect();
        if ports.len() != count {
            return Err(BatchError::Capacity);
        }
        Ok(ports)
    }

    pub(crate) fn holds_port(&self, parent: &SessionId, port: u16) -> bool {
        self.batches.iter().any(|batch| {
            &batch.identity.parent == parent
                && batch.plan.iter().any(|target| {
                    batch.holds(target)
                        && (target.port.get() == port
                            || batch
                                .resumed_restore(&target.sandbox)
                                .is_some_and(|route| route.port.get() == port))
                })
        })
    }

    pub(crate) fn start(
        &mut self,
        operation: OperationKey,
        identity: BranchBatchIdentity,
        request: PublicBranchBatchRequest,
        plan: Vec<BranchTarget>,
    ) -> Result<PublicBranchBatch, BatchError> {
        if let Some(original) = self.find(&operation) {
            return original
                .replay(&operation, &identity.parent, &request)?
                .ok_or(BatchError::Conflict);
        }
        if self.has_close_key(&operation) {
            return Err(BatchError::Conflict);
        }
        if self.parent_exited(&operation.owner, &identity.parent, identity.incarnation) {
            return Err(BatchError::Conflict);
        }
        if self.batches.len() >= usize::from(self.limits.max_batches) {
            return Err(BatchError::Capacity);
        }
        if !plan
            .iter()
            .all(|target| self.limits.contains(target.port.get()))
        {
            return Err(BatchError::InvalidTargets);
        }
        let used = self
            .batches
            .iter()
            .filter(|batch| batch.identity.parent == identity.parent)
            .map(BranchBatchRecord::reserved)
            .sum::<usize>();
        let available = usize::from(self.limits.max_branches_per_vm).saturating_sub(used);
        let batch = BranchBatchRecord::reserve(operation, identity, request, plan, available)?;
        if self
            .batches
            .iter()
            .any(|original| conflicts(original, &batch))
        {
            return Err(BatchError::Conflict);
        }
        let result = batch.public_result();
        self.batches.push(batch);
        Ok(result)
    }

    pub(crate) fn find(&self, operation: &OperationKey) -> Option<&BranchBatchRecord> {
        self.batches
            .iter()
            .find(|batch| &batch.operation == operation)
    }

    pub(crate) fn find_mut(&mut self, operation: &OperationKey) -> Option<&mut BranchBatchRecord> {
        self.batches
            .iter_mut()
            .find(|batch| &batch.operation == operation)
    }

    /// Retired public windows are permanent rejection frontiers. Keep any
    /// unresolved work and current-window result independent of record age.
    pub(crate) fn retire_closed(&mut self, now_ms: u64, is_closed: impl Fn(&OperationKey) -> bool) {
        self.batches.retain(|batch| {
            batch.parent_exit.is_some()
                || batch.reserved() != 0
                || self.frozen.iter().any(|row| row.holds(&batch.operation))
                || !is_closed(&batch.operation)
                || batch.retains_close(now_ms, &is_closed)
        });
    }

    pub(crate) fn parent_exited(
        &self,
        owner: &TenantId,
        session: &SessionId,
        incarnation: IncarnationId,
    ) -> bool {
        self.batches.iter().any(|batch| {
            batch.parent_exit.is_some() && batch.same_execution(owner, session, incarnation)
        })
    }

    /// Record the exit once for every batch in the exact parent execution.
    /// Keep each batch's existing per-port holds all the way to parent release.
    pub(crate) fn fence_parent_exit(
        &mut self,
        operation: &OperationKey,
        identity: &BranchBatchIdentity,
        targets: &[BranchTarget],
        source: ContentDigest,
    ) -> Result<(), BatchError> {
        let original = self.find(operation).ok_or(BatchError::Identity)?;
        original.require_identity(identity)?;
        if original.plan != targets || *source.as_bytes() == [0; 32] {
            return Err(BatchError::Conflict);
        }
        let same_execution = |batch: &BranchBatchRecord| {
            batch.same_execution(&operation.owner, &identity.parent, identity.incarnation)
        };
        if self
            .batches
            .iter()
            .filter(|batch| same_execution(batch))
            .any(|batch| batch.parent_exit.is_some_and(|original| original != source))
        {
            return Err(BatchError::Conflict);
        }
        for batch in self
            .batches
            .iter_mut()
            .filter(|batch| same_execution(batch))
        {
            batch.parent_exit = Some(source);
        }
        Ok(())
    }

    pub(crate) fn blocks_parent_unload(&self, parent: &SessionId) -> bool {
        self.batches
            .iter()
            .any(|batch| &batch.identity.parent == parent && batch.reserved() != 0)
    }

    pub(crate) fn batches(&self) -> &[BranchBatchRecord] {
        &self.batches
    }

    pub(crate) fn find_branch_mut(
        &mut self,
        owner: &sandproof_protocol::TenantId,
        id: &SandboxId,
    ) -> Option<&mut BranchBatchRecord> {
        self.batches
            .iter_mut()
            .find(|batch| &batch.operation.owner == owner && batch.names_branch(id))
    }

    pub(crate) fn retire_cleaned_parents(&mut self, center: &sandproof_center_core::CenterState) {
        self.frozen.retain(|row| {
            let binding = &row.snapshot.unload().request.binding;
            center
                .lifecycle_session(&binding.key.owner, &binding.session)
                .is_some_and(|parent| !parent.released())
        });
        for batch in &mut self.batches {
            if (batch.reserved() != 0 || batch.parent_exit.is_some())
                && center
                    .lifecycle_session(&batch.operation.owner, &batch.identity.parent)
                    .is_some_and(sandproof_center_core::Sandbox::released)
            {
                batch.parent_exit = None;
                if batch.reserved() != 0 {
                    batch.state = State::Failed {
                        reason: BranchStartFailure::ParentEnded,
                    };
                    batch.resumed_restores.clear();
                }
            }
        }
    }

    pub(crate) fn observe_branch_snapshot(
        &self,
        unload: &sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        incarnation: IncarnationId,
    ) -> Result<BranchSnapshot, BatchError> {
        let source = &unload.request.binding;
        let mut members = Vec::new();
        for record in &self.batches {
            if !record.same_execution(&source.key.owner, &source.session, incarnation)
                || record.reserved() == 0
            {
                continue;
            }
            if record.parent_exit.is_some() {
                return Err(BatchError::WrongPhase);
            }
            let State::Ready { branches } = &record.state else {
                return Err(BatchError::WrongPhase);
            };
            for (target, phase) in record.plan.iter().zip(branches) {
                match phase {
                    BranchPhase::Released => (),
                    BranchPhase::Revoking => return Err(BatchError::WrongPhase),
                    BranchPhase::Active => members.push(BranchSnapshotMember {
                        selector: BranchAccessSelector {
                            batch: record.identity.clone(),
                            operation: record.operation.clone(),
                            branch: target.sandbox.clone(),
                        },
                        target: target.clone(),
                        restored: None,
                    }),
                }
            }
        }
        BranchSnapshot::from_observation(unload, members).ok_or(BatchError::Identity)
    }

    pub(crate) fn select_resumed_branches(
        &self,
        snapshot: &BranchSnapshot,
        target_incarnation: IncarnationId,
        unexpired: bool,
    ) -> Result<BranchResumeSelection, BatchError> {
        let source = &snapshot.unload().request.binding;
        let LifecycleOperation::Unload {
            source_incarnation, ..
        } = snapshot.unload().request.operation
        else {
            return Err(BatchError::Identity);
        };
        for record in &self.batches {
            if !record.same_execution(&source.key.owner, &source.session, source_incarnation)
                || record.reserved() == 0
            {
                continue;
            }
            let State::Ready { branches } = &record.state else {
                return Err(BatchError::WrongPhase);
            };
            if record.plan.iter().zip(branches).any(|(target, phase)| {
                *phase != BranchPhase::Released
                    && !snapshot.members().iter().any(|member| {
                        member.selector.operation == record.operation && member.target == *target
                    })
            }) {
                return Err(BatchError::Identity);
            }
        }
        let mut selection = BranchResumeSelection {
            target_incarnation,
            retained: Vec::new(),
            discard: Vec::new(),
        };
        for member in snapshot.members() {
            let row = self
                .find(&member.selector.operation)
                .ok_or(BatchError::Identity)?;
            row.require_identity(&member.selector.batch)?;
            let original = row
                .plan
                .iter()
                .find(|target| target.sandbox == member.selector.branch)
                .ok_or(BatchError::Identity)?;
            if original != &member.target {
                return Err(BatchError::Identity);
            }
            if unexpired && row.target(&member.selector.branch).is_some() {
                selection.retained.push(member.clone());
            } else {
                selection.discard.push(member.clone());
            }
        }
        Ok(selection)
    }

    pub(crate) fn active_routes(&self) -> Vec<BranchAccessSelector> {
        let mut routes = Vec::new();
        for batch in &self.batches {
            if batch.parent_exit.is_some() || self.shields_frozen_batch(&batch.operation) {
                continue;
            }
            let State::Ready { branches } = &batch.state else {
                continue;
            };
            routes.extend(
                batch
                    .plan
                    .iter()
                    .zip(branches)
                    .filter(|(_, phase)| **phase == BranchPhase::Active)
                    .map(|(target, _)| BranchAccessSelector {
                        batch: batch.identity.clone(),
                        operation: batch.operation.clone(),
                        branch: target.sandbox.clone(),
                    }),
            );
        }
        routes
    }

    pub(crate) fn is_valid(&self) -> bool {
        self.limits.is_valid()
            && valid_templates(&self.templates)
            && self.batches.len() <= usize::from(self.limits.max_batches)
            && self.frozen.len() <= usize::from(self.limits.max_batches)
            && self.frozen.iter().enumerate().all(|(index, row)| {
                let binding = &row.snapshot.unload().request.binding;
                row.valid()
                    && row.snapshot.members().len() <= usize::from(self.limits.max_branches_per_vm)
                    && self.frozen[..index]
                        .iter()
                        .all(|earlier| !earlier.owns(&binding.key.owner, &binding.session))
            })
            && self.batches.iter().enumerate().all(|(index, batch)| {
                batch.is_valid()
                    && batch
                        .plan
                        .iter()
                        .all(|target| self.limits.contains(target.port.get()))
                    && self.batches[..index].iter().all(|original| {
                        !conflicts(original, batch)
                            && (!batch.same_execution(
                                &original.operation.owner,
                                &original.identity.parent,
                                original.identity.incarnation,
                            ) || batch.parent_exit == original.parent_exit)
                    })
            })
    }
}

fn valid_templates(templates: &[ResourceId]) -> bool {
    !templates.is_empty()
        && templates
            .iter()
            .enumerate()
            .all(|(index, template)| !templates[..index].contains(template))
}

fn conflicts(a: &BranchBatchRecord, b: &BranchBatchRecord) -> bool {
    a.operation == b.operation
        || b.has_close_key(&a.operation)
        || a.close_keys()
            .any(|key| key == b.operation || b.has_close_key(&key))
        || a.identity.batch == b.identity.batch
        || a.plan.iter().any(|left| {
            b.plan.iter().any(|right| {
                left.sandbox == right.sandbox
                    || (a.identity.parent == b.identity.parent
                        && left.port == right.port
                        && a.holds(left)
                        && b.holds(right))
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU16;

    #[test]
    fn deployment_capacity_fits_the_native_guest_limit() {
        let mut limits = BranchBatchLimits {
            max_batches: 16,
            max_branches_per_vm: MAX_HOT_FANOUT_BRANCHES,
            first_port: BranchRelayPort::FIRST,
        };
        assert!(limits.is_valid());
        limits.max_branches_per_vm += 1;
        assert!(!limits.is_valid());
    }

    fn batch() -> BranchBatchRecord {
        let request: PublicBranchBatchRequest = serde_json::from_value(serde_json::json!({
            "window": 1, "sequence": 2, "expected_version": 3,
            "checkpoint": "checkpoint-a", "count": 2
        }))
        .unwrap();
        BranchBatchRecord::reserve(
            OperationKey {
                deployment: "deployment".try_into().unwrap(),
                owner: "tenant-a".try_into().unwrap(),
                window: request.window,
                sequence: request.sequence,
            },
            BranchBatchIdentity {
                parent: "parent-a".try_into().unwrap(),
                incarnation: 3.try_into().unwrap(),
                checkpoint: "checkpoint-a".try_into().unwrap(),
                batch: "batch-a".try_into().unwrap(),
            },
            request,
            vec![
                BranchTarget {
                    sandbox: "branch-a".try_into().unwrap(),
                    port: NonZeroU16::new(31_000).unwrap(),
                },
                BranchTarget {
                    sandbox: "branch-b".try_into().unwrap(),
                    port: NonZeroU16::new(31_001).unwrap(),
                },
            ],
            2,
        )
        .unwrap()
    }

    #[test]
    fn snapshot_resume_keeps_only_captured_active_unexpired_members() {
        let mut ledger = BranchBatchLedger::new(
            BranchBatchLimits {
                max_batches: 4,
                max_branches_per_vm: 3,
                first_port: 31_000,
            },
            vec!["template-a".try_into().unwrap()],
        )
        .unwrap();
        let first = batch();
        let accepted: sandproof_protocol::lifecycle::AcceptedLifecycleIntent =
            serde_json::from_value(serde_json::json!({
                "request": {
                    "binding": {
                        "protocol_version": sandproof_protocol::lifecycle::PROTOCOL_VERSION,
                        "node": {"deployment_id":"deployment","node_id":"node","node_generation":1},
                        "session":"parent-a",
                        "key":{"deployment":"deployment","owner":"tenant-a","window":1,"sequence":5},
                        "expected":{"state":"version","version":3}
                    },
                    "operation":{"kind":"unload","source_incarnation":3,"capture":1}
                },
                "accepted_version":4,
                "center":{"deployment":"deployment","center":"center"},
                "retention":{"slot":1,"window":1}
            })).unwrap();
        let op = first.operation.clone();
        let id = first.identity.clone();
        let plan = first.plan.clone();
        ledger
            .start(op.clone(), id.clone(), first.request, plan.clone())
            .unwrap();
        assert!(
            ledger
                .observe_branch_snapshot(&accepted, id.incarnation)
                .is_err()
        );
        ledger.find_mut(&op).unwrap().publish(&id, &plan).unwrap();
        let snapshot = ledger
            .observe_branch_snapshot(&accepted, id.incarnation)
            .unwrap();
        assert_eq!(snapshot.members().len(), 2);
        let target = 4.try_into().unwrap();
        let incomplete =
            BranchSnapshot::from_observation(&accepted, vec![snapshot.members()[1].clone()])
                .unwrap();
        assert!(matches!(
            ledger.select_resumed_branches(&incomplete, target, true),
            Err(BatchError::Identity)
        ));
        assert_eq!(
            ledger
                .select_resumed_branches(&snapshot, target, true)
                .unwrap()
                .retained,
            snapshot.members()
        );
        ledger
            .find_mut(&op)
            .unwrap()
            .begin_release(&plan[0].sandbox)
            .unwrap();
        assert!(
            ledger
                .observe_branch_snapshot(&accepted, id.incarnation)
                .is_err()
        );
        let selected = ledger
            .select_resumed_branches(&snapshot, target, true)
            .unwrap();
        assert_eq!(selected.retained, snapshot.members()[1..]);
        assert_eq!(selected.discard, snapshot.members()[..1]);
        ledger
            .find_mut(&op)
            .unwrap()
            .confirm_release(&id, &plan[0].sandbox)
            .unwrap();
        assert_eq!(
            ledger
                .select_resumed_branches(&snapshot, target, true)
                .unwrap(),
            selected
        );
        let expired = ledger
            .select_resumed_branches(&snapshot, target, false)
            .unwrap();
        assert!(expired.retained.is_empty());
        assert_eq!(expired.discard, snapshot.members());
    }

    #[test]
    fn parent_exit_fences_every_sibling_without_reclaiming_their_actual_ports() {
        let mut ledger = BranchBatchLedger::new(
            BranchBatchLimits {
                max_batches: 4,
                max_branches_per_vm: 3,
                first_port: 31_000,
            },
            vec!["template-a".try_into().unwrap()],
        )
        .unwrap();
        let first = batch();
        let op = first.operation.clone();
        let id = first.identity.clone();
        let plan = first.plan.clone();
        ledger
            .start(op.clone(), id.clone(), first.request.clone(), plan.clone())
            .unwrap();
        let ready = ledger.find_mut(&op).unwrap();
        ready.publish(&id, &plan).unwrap();
        ready.begin_release(&plan[0].sandbox).unwrap();
        ready.confirm_release(&id, &plan[0].sandbox).unwrap();
        let next_op = OperationKey {
            sequence: 3.try_into().unwrap(),
            ..op.clone()
        };
        let next_id = BranchBatchIdentity {
            batch: "batch-b".try_into().unwrap(),
            ..id.clone()
        };
        let next_request = PublicBranchBatchRequest {
            sequence: next_op.sequence,
            count: NonZeroU16::new(1).unwrap(),
            ..first.request
        };
        let replacement = BranchTarget {
            sandbox: "branch-replacement".try_into().unwrap(),
            port: plan[0].port,
        };
        ledger
            .start(
                next_op.clone(),
                next_id.clone(),
                next_request,
                vec![replacement.clone()],
            )
            .unwrap();
        assert_eq!(ledger.available_ports(&id.parent, 1), Ok(vec![31_002]));
        let source = ContentDigest::from_sha256([4; 32]);
        assert_eq!(
            ledger.fence_parent_exit(&op, &id, &plan[..1], source),
            Err(BatchError::Conflict)
        );
        assert_eq!(ledger.active_routes().len(), 1);
        ledger.fence_parent_exit(&op, &id, &plan, source).unwrap();
        assert!(ledger.is_valid());
        assert!(ledger.active_routes().is_empty());
        assert!(ledger.parent_exited(&op.owner, &id.parent, id.incarnation));
        assert_eq!(ledger.available_ports(&id.parent, 1), Ok(vec![31_002]));
        assert!(ledger.blocks_parent_unload(&id.parent));
        for key in [&op, &next_op] {
            let original = ledger.find(key).unwrap();
            assert_eq!(original.reserved(), 1);
            assert_eq!(
                original.public_result().result,
                PublicBranchBatchResult::CleaningUp {}
            );
            assert!(original.next_action().is_none());
        }
        assert_eq!(
            ledger
                .find_mut(&next_op)
                .unwrap()
                .publish(&next_id, &[replacement]),
            Err(BatchError::WrongPhase)
        );
        let saved: BranchBatchLedger =
            serde_json::from_slice(&serde_json::to_vec(&ledger).unwrap()).unwrap();
        assert_eq!(saved, ledger);
    }

    #[test]
    fn partial_fanout_charges_capacity_until_exact_cleanup() {
        let mut batch = batch();
        let id = batch.identity.clone();
        let wrong = BranchBatchIdentity {
            incarnation: 4.try_into().unwrap(),
            ..id.clone()
        };
        let plan = batch.plan.clone();
        assert_eq!(
            batch.publish(&id, &plan[..1]),
            Err(BatchError::InvalidTargets)
        );
        assert!(batch.target(&plan[0].sandbox).is_none());
        batch.begin_cleanup(BranchStartFailure::GuestSetupFailed);
        assert_eq!(batch.reserved(), 2);
        assert_eq!(batch.confirm_cleanup(&wrong), Err(BatchError::Identity));
        assert_eq!(batch.publish(&id, &plan), Err(BatchError::WrongPhase));
        batch.confirm_cleanup(&id).unwrap();
        assert_eq!(batch.reserved(), 0);
        assert_eq!(
            batch.public_result().result,
            PublicBranchBatchResult::Failed {
                reason: BranchStartFailure::GuestSetupFailed
            }
        );
    }

    #[test]
    fn released_branch_remains_in_original_response_but_loses_access() {
        let mut batch = batch();
        let id = batch.identity.clone();
        let plan = batch.plan.clone();
        batch.publish(&id, &plan).unwrap();
        let published = batch.public_result();
        let a = &plan[0].sandbox;
        let b = &plan[1].sandbox;
        assert_eq!(batch.target(a), Some(&plan[0]));
        assert_eq!(batch.confirm_release(&id, a), Err(BatchError::WrongPhase));
        batch.begin_release(a).unwrap();
        assert!(batch.target(a).is_none());
        assert_eq!(batch.target(b), Some(&plan[1]));
        assert_eq!(batch.reserved(), 2);
        batch.confirm_release(&id, a).unwrap();
        assert_eq!(batch.reserved(), 1);
        assert_eq!(
            batch
                .replay(&batch.operation, &id.parent, &batch.request)
                .unwrap(),
            Some(published)
        );
        let different = PublicBranchBatchRequest {
            count: NonZeroU16::new(1).unwrap(),
            ..batch.request.clone()
        };
        assert_eq!(
            batch.replay(&batch.operation, &id.parent, &different),
            Err(BatchError::Conflict)
        );
    }

    #[test]
    fn zero_active_routes_do_not_release_unsettled_parent_work() {
        let mut ledger = BranchBatchLedger::new(
            BranchBatchLimits {
                max_batches: 4,
                max_branches_per_vm: 3,
                first_port: 31_000,
            },
            vec!["template-a".try_into().unwrap()],
        )
        .unwrap();
        let original = batch();
        let parent = &original.identity.parent;
        assert!(!ledger.blocks_parent_unload(parent));
        ledger
            .start(
                original.operation.clone(),
                original.identity.clone(),
                original.request.clone(),
                original.plan.clone(),
            )
            .unwrap();
        assert!(ledger.active_routes().is_empty());
        assert!(ledger.blocks_parent_unload(parent));

        ledger
            .find_mut(&original.operation)
            .unwrap()
            .begin_cleanup(BranchStartFailure::GuestSetupFailed);
        let saved = serde_json::to_vec(&ledger).unwrap();
        let mut reopened: BranchBatchLedger = serde_json::from_slice(&saved).unwrap();
        assert!(reopened.active_routes().is_empty());
        assert!(reopened.blocks_parent_unload(parent));
        reopened
            .find_mut(&original.operation)
            .unwrap()
            .confirm_cleanup(&original.identity)
            .unwrap();
        assert!(reopened.active_routes().is_empty());
        assert!(!reopened.blocks_parent_unload(parent));
    }

    #[test]
    fn active_ports_remain_reserved_until_cleanup_and_old_ids_are_not_reused() {
        let mut ledger = BranchBatchLedger::new(
            BranchBatchLimits {
                max_batches: 4,
                max_branches_per_vm: 3,
                first_port: 31_000,
            },
            vec!["template-a".try_into().unwrap()],
        )
        .unwrap();
        let first = batch();
        let second_op = OperationKey {
            sequence: 3.try_into().unwrap(),
            ..first.operation.clone()
        };
        let second_identity = BranchBatchIdentity {
            batch: "batch-b".try_into().unwrap(),
            ..first.identity.clone()
        };
        let second_request = PublicBranchBatchRequest {
            sequence: second_op.sequence,
            count: NonZeroU16::new(1).unwrap(),
            ..first.request.clone()
        };
        let second = BranchTarget {
            sandbox: "branch-c".try_into().unwrap(),
            port: first.plan[0].port,
        };
        ledger
            .start(
                first.operation.clone(),
                first.identity.clone(),
                first.request.clone(),
                first.plan.clone(),
            )
            .unwrap();
        assert!(ledger.blocks_parent_unload(&first.identity.parent));
        let submit = |ledger: &mut BranchBatchLedger| {
            ledger.start(
                second_op.clone(),
                second_identity.clone(),
                second_request.clone(),
                vec![second.clone()],
            )
        };
        assert_eq!(submit(&mut ledger), Err(BatchError::Conflict));
        {
            let record = ledger.find_mut(&first.operation).unwrap();
            record.begin_cleanup(BranchStartFailure::GuestSetupFailed);
        }
        assert_eq!(submit(&mut ledger), Err(BatchError::Conflict));
        ledger
            .find_mut(&first.operation)
            .unwrap()
            .confirm_cleanup(&first.identity)
            .unwrap();
        assert!(!ledger.blocks_parent_unload(&first.identity.parent));
        assert!(submit(&mut ledger).is_ok());
        assert!(ledger.is_valid());
        let bytes = serde_json::to_vec(&ledger).unwrap();
        let reopened: BranchBatchLedger = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reopened, ledger);
        assert!(reopened.blocks_parent_unload(&first.identity.parent));
    }
}

#[cfg(test)]
mod checkpoint_close_tests {
    use super::*;
    use sandproof_protocol::checkpoint::{
        Action, PROTOCOL_VERSION, Request, TargetExecution, TargetId, TargetPrecondition,
    };
    use std::num::NonZeroU64;

    #[test]
    fn original_close_replays_only_the_incarnation_accepted_before_sibling_resume() {
        let limits = BranchBatchLimits {
            max_batches: 1,
            max_branches_per_vm: 2,
            first_port: BranchRelayPort::FIRST,
        };
        let mut ledger = BranchBatchLedger::new(limits, vec!["base".try_into().unwrap()]).unwrap();
        let operation = OperationKey {
            deployment: "test".try_into().unwrap(),
            owner: "1".try_into().unwrap(),
            window: 1.try_into().unwrap(),
            sequence: 1.try_into().unwrap(),
        };
        let identity = BranchBatchIdentity {
            parent: "sandbox-1".try_into().unwrap(),
            incarnation: 1.try_into().unwrap(),
            checkpoint: "b".try_into().unwrap(),
            batch: "fork-1".try_into().unwrap(),
        };
        let targets = (0..2)
            .map(|index| BranchTarget {
                sandbox: format!("branch-{index}").as_str().try_into().unwrap(),
                port: (limits.first_port + index).try_into().unwrap(),
            })
            .collect::<Vec<_>>();
        ledger
            .start(
                operation.clone(),
                identity.clone(),
                PublicBranchBatchRequest {
                    window: operation.window,
                    sequence: operation.sequence,
                    expected_version: 1,
                    checkpoint: identity.checkpoint.clone(),
                    count: 2.try_into().unwrap(),
                },
                targets.clone(),
            )
            .unwrap();
        let batch = ledger.find_mut(&operation).unwrap();
        batch.publish(&identity, &targets).unwrap();
        let key = OperationKey {
            sequence: 2.try_into().unwrap(),
            ..operation.clone()
        };
        let expected = TargetPrecondition {
            execution: TargetExecution {
                target: TargetId::Branch {
                    branch: targets[0].sandbox.clone(),
                },
                session: identity.parent.clone(),
                incarnation: identity.incarnation,
                generation: 2.try_into().unwrap(),
            },
            version: 2,
        };
        batch
            .close_checkpoint_branch(&key, &targets[0].sandbox, &expected, 100)
            .unwrap();
        batch
            .confirm_release(&identity, &targets[0].sandbox)
            .unwrap();
        // The same ledger keeps the still-active sibling across parent Resume.
        batch.preserve_legacy_close_incarnations();
        batch.original_incarnation = Some(identity.incarnation);
        batch.identity.incarnation = 2.try_into().unwrap();
        assert!(ledger.is_valid());

        let original = Request {
            protocol_version: PROTOCOL_VERSION,
            window: key.window,
            sequence: key.sequence,
            action: Action::Close {
                expected: expected.clone(),
            },
        };
        assert_eq!(
            ledger.replay_checkpoint_close(&key, &original, 10),
            Ok(true)
        );
        let mut changed = expected;
        changed.execution.incarnation = 2.try_into().unwrap();
        assert_eq!(
            ledger.replay_checkpoint_close(
                &key,
                &Request {
                    action: Action::Close { expected: changed },
                    ..original
                },
                10
            ),
            Err(sandproof_center_core::DecisionError::Conflict)
        );
    }

    #[test]
    fn close_results_use_the_original_batch_bound_and_survive_its_old_window() {
        let count = MAX_HOT_FANOUT_BRANCHES;
        let limits = BranchBatchLimits {
            max_batches: 1,
            max_branches_per_vm: count,
            first_port: BranchRelayPort::FIRST,
        };
        let mut ledger = BranchBatchLedger::new(limits, vec!["base".try_into().unwrap()]).unwrap();
        let operation = OperationKey {
            deployment: "d".repeat(128).as_str().try_into().unwrap(),
            owner: "t".repeat(128).as_str().try_into().unwrap(),
            window: (u64::MAX - 1).try_into().unwrap(),
            sequence: u64::MAX.try_into().unwrap(),
        };
        let identity = BranchBatchIdentity {
            parent: "s".repeat(128).as_str().try_into().unwrap(),
            incarnation: u64::MAX.try_into().unwrap(),
            checkpoint: "c".repeat(128).as_str().try_into().unwrap(),
            batch: "b".repeat(128).as_str().try_into().unwrap(),
        };
        let request = PublicBranchBatchRequest {
            window: operation.window,
            sequence: operation.sequence,
            expected_version: u64::MAX,
            checkpoint: identity.checkpoint.clone(),
            count: count.try_into().unwrap(),
        };
        let targets: Vec<_> = (0..count)
            .map(|ordinal| BranchTarget {
                sandbox: format!("branch-{ordinal:02}-{}", "x".repeat(118))
                    .as_str()
                    .try_into()
                    .unwrap(),
                port: (limits.first_port + ordinal).try_into().unwrap(),
            })
            .collect();
        ledger
            .start(
                operation.clone(),
                identity.clone(),
                request,
                targets.clone(),
            )
            .unwrap();
        let batch = ledger.find_mut(&operation).unwrap();
        batch.publish(&identity, &targets).unwrap();
        for (ordinal, target) in targets.iter().enumerate() {
            let key = OperationKey {
                window: u64::MAX.try_into().unwrap(),
                sequence: (u64::MAX - ordinal as u64).try_into().unwrap(),
                ..operation.clone()
            };
            let expected = TargetPrecondition {
                execution: TargetExecution {
                    target: TargetId::Branch {
                        branch: target.sandbox.clone(),
                    },
                    session: identity.parent.clone(),
                    incarnation: identity.incarnation,
                    generation: NonZeroU64::MAX,
                },
                version: u64::MAX,
            };
            batch
                .close_checkpoint_branch(&key, &target.sandbox, &expected, u64::MAX)
                .unwrap();
            batch.confirm_release(&identity, &target.sandbox).unwrap();
        }
        assert!(ledger.is_valid());
        assert!(serde_json::to_vec(&ledger).unwrap().len() <= ledger.required_bytes());
        let key = OperationKey {
            window: u64::MAX.try_into().unwrap(),
            ..operation.clone()
        };
        let old = ledger.checkpoint_close_view(&key, u64::MAX - 1).unwrap();
        ledger.retire_closed(u64::MAX - 1, |_| true);
        assert_eq!(ledger.checkpoint_close_view(&key, u64::MAX - 1), Some(old));
        let wrong = Request {
            protocol_version: PROTOCOL_VERSION,
            window: key.window,
            sequence: key.sequence,
            action: Action::Delete {
                checkpoint: "checkpoint".try_into().unwrap(),
            },
        };
        assert_eq!(
            ledger.replay_checkpoint_close(&key, &wrong, u64::MAX - 1),
            Err(sandproof_center_core::DecisionError::Conflict)
        );
        ledger.retire_closed(u64::MAX, |key| key.window == operation.window);
        assert!(ledger.has_close_key(&key));
        ledger.retire_closed(u64::MAX, |_| true);
        assert!(!ledger.has_close_key(&key));
    }
}
