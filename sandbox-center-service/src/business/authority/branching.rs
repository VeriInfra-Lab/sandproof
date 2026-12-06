use super::{Envelope, SharedBusinessAuthority, to_authority};
use crate::{application::authority_error, branch_batch::BatchError, projection::live};
use sandproof_api::PortError;
use sandproof_center_core::DecisionError;
use sandproof_controller_service::application::branching::{
    BranchBatchIdentity, BranchControlAction, BranchControlReply, BranchControlRequest,
    BranchControlStatus, BranchResumeSelection, BranchSnapshot, BranchStartFailure, BranchTarget,
    PublicBranchBatch, PublicBranchBatchRequest,
};
use sandproof_protocol::{
    ResourceId, SandboxId, TenantId,
    lifecycle::{
        AcceptedLifecycleIntent, ContentDigest, IncarnationId, LifecycleOperation, OperationKey,
        RequestSequence, RequestWindowId, SessionId,
    },
};

impl SharedBusinessAuthority {
    /// Reserve the complete host plan in the same authority that admits Unload.
    /// The caller selects the plan from protected template and host configuration.
    /// # Errors
    /// Unknown storage, a foreign parent, a stale window/VM or insufficient
    /// capacity cannot authorize a new batch.
    pub fn reserve_branch_batch(
        &self,
        owner: &TenantId,
        parent: SessionId,
        request: PublicBranchBatchRequest,
        batch: ResourceId,
        now_ms: u64,
    ) -> Result<PublicBranchBatch, PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        authority.snapshot_envelope().map_err(authority_error)?;
        authority
            .decide(|current| {
                let operation = OperationKey {
                    deployment: current.center.deployment().clone(),
                    owner: owner.clone(),
                    window: request.window,
                    sequence: request.sequence,
                };
                if current.center.has_lifecycle_key(&operation)
                    || current
                        .metadata
                        .checkpoints
                        .as_ref()
                        .is_some_and(|ledger| ledger.has_key(&operation))
                {
                    return Err(DecisionError::Conflict.into());
                }
                let mut next = current.clone();
                let ledger = next
                    .metadata
                    .branch_batches
                    .as_mut()
                    .ok_or(DecisionError::Unavailable)?;
                if let Some(original) = ledger.find(&operation) {
                    let result = original
                        .replay(&operation, &parent, &request)
                        .map_err(map_error)?
                        .ok_or(DecisionError::Conflict)?;
                    return Ok((next, result));
                }
                if current.metadata.checkpoint_blocks_session(owner, &parent) {
                    return Err(DecisionError::Conflict.into());
                }
                if current.center.public_request_window(owner)? != Some(request.window) {
                    return Err(DecisionError::Stale.into());
                }
                let incarnation = live_incarnation(
                    current,
                    owner,
                    &parent,
                    now_ms,
                    Some(request.expected_version),
                )
                .map_err(to_authority)?;
                let parent_record = current
                    .center
                    .lifecycle_session(owner, &parent)
                    .ok_or(DecisionError::NotFound)?;
                if ledger.parent_exited(owner, &parent, incarnation) {
                    return Err(DecisionError::Conflict.into());
                }
                let original = parent_record
                    .operations()
                    .first()
                    .ok_or(DecisionError::NotFound)?
                    .intent();
                let LifecycleOperation::Create { create, .. } = &original.request.operation else {
                    return Err(DecisionError::NotFound.into());
                };
                if !ledger.templates().contains(&create.template_revision) {
                    return Err(DecisionError::Invalid.into());
                }
                let identity = BranchBatchIdentity {
                    parent,
                    incarnation,
                    checkpoint: request.checkpoint.clone(),
                    batch,
                };
                ledger.retire_closed(now_ms, |original| branch_window_retired(current, original));
                let ports = ledger
                    .available_ports(&identity.parent, usize::from(request.count.get()))
                    .map_err(map_error)?;
                let plan = branch_plan(&identity.batch, ports)?;
                if current
                    .metadata
                    .checkpoints
                    .as_ref()
                    .is_some_and(|checkpoints| {
                        plan.iter().any(|target| {
                            checkpoints.names_branch(&target.sandbox)
                                || checkpoints.holds_branch_port(&identity.parent, target.port)
                        })
                    })
                {
                    return Err(DecisionError::Conflict.into());
                }
                let result = ledger
                    .start(operation, identity, request, plan)
                    .map_err(map_error)?;
                Ok((next, result))
            })
            .map_err(authority_error)
    }

    /// # Errors
    /// Foreign or unknown handles are not visible, even when still occupied.
    pub fn query_branch_batch(
        &self,
        owner: &TenantId,
        parent: &SessionId,
        window: RequestWindowId,
        sequence: RequestSequence,
    ) -> Result<PublicBranchBatch, PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let current = authority.snapshot_envelope().map_err(authority_error)?;
        let operation = OperationKey {
            deployment: current.center.deployment().clone(),
            owner: owner.clone(),
            window,
            sequence,
        };
        let record = current
            .metadata
            .branch_batches
            .as_ref()
            .and_then(|ledger| ledger.find(&operation))
            .ok_or(PortError::NotFound)?;
        let result = record.public_result();
        if &result.parent != parent {
            return Err(PortError::NotFound);
        }
        Ok(result)
    }

    /// # Errors
    /// Only a complete matching observation for the current live VM can publish.
    pub fn publish_branch_batch(
        &self,
        operation: &OperationKey,
        identity: &BranchBatchIdentity,
        targets: &[BranchTarget],
        now_ms: u64,
    ) -> Result<(), PortError> {
        self.change_branch_batch(operation, None, |current, record| {
            if current
                .metadata
                .checkpoints
                .as_ref()
                .is_some_and(|checkpoints| checkpoints.shares_historical_batch(record))
            {
                return Err(PortError::Conflict);
            }
            require_parent(current, &operation.owner, identity, now_ms, None)?;
            record.publish(identity, targets).map_err(port_error)
        })
    }

    /// # Errors
    /// Unknown authority or a different batch cannot record cleanup intent.
    pub fn begin_branch_batch_cleanup(
        &self,
        operation: &OperationKey,
        identity: &BranchBatchIdentity,
        reason: BranchStartFailure,
    ) -> Result<(), PortError> {
        self.change_branch_batch(operation, None, |_, record| {
            record.require_identity(identity).map_err(port_error)?;
            record.begin_cleanup(reason);
            Ok(())
        })
    }

    /// # Errors
    /// Cleanup must name the original batch and follow recorded cleanup intent.
    pub fn confirm_branch_batch_cleanup(
        &self,
        operation: &OperationKey,
        identity: &BranchBatchIdentity,
    ) -> Result<(), PortError> {
        self.change_branch_batch(operation, None, |_, record| {
            record.confirm_cleanup(identity).map_err(port_error)
        })
    }

    /// # Errors
    /// The original authorization and the individual branch must still exist.
    pub fn begin_branch_release(
        &self,
        operation: &OperationKey,
        identity: &BranchBatchIdentity,
        sandbox: &SandboxId,
    ) -> Result<(), PortError> {
        self.change_branch_batch(operation, Some(sandbox), |_, record| {
            record.require_identity(identity).map_err(port_error)?;
            record.begin_release(sandbox).map_err(port_error)
        })
    }

    /// # Errors
    /// Requires the previously revoked original branch and exact batch identity.
    pub fn confirm_branch_release(
        &self,
        operation: &OperationKey,
        identity: &BranchBatchIdentity,
        sandbox: &SandboxId,
    ) -> Result<(), PortError> {
        self.change_branch_batch(operation, Some(sandbox), |_, record| {
            if record.resumed_restore(sandbox).is_some() {
                return Err(PortError::Conflict);
            }
            record
                .confirm_release(identity, sandbox)
                .map_err(port_error)
        })
    }

    /// Persist branch revocation before emitting a physical release request.
    /// # Errors
    /// Missing, foreign or not-yet-published branches cannot be revoked here.
    pub fn revoke_branch(&self, owner: &TenantId, sandbox: &SandboxId) -> Result<(), PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        authority.snapshot_envelope().map_err(authority_error)?;
        authority
            .decide(|current| {
                let mut next = current.clone();
                let batches = next
                    .metadata
                    .branch_batches
                    .as_mut()
                    .ok_or(DecisionError::NotFound)?;
                let record = batches
                    .find_branch_mut(owner, sandbox)
                    .ok_or(DecisionError::NotFound)?;
                record.begin_release(sandbox).map_err(map_error)?;
                batches.append_resume_close(owner, sandbox);
                Ok((next, ()))
            })
            .map_err(authority_error)
    }

    /// Take a finite work projection from the same confirmed lifecycle envelope.
    /// # Errors
    /// Unknown authority cannot supply a work list.
    pub fn pending_branch_work(&self, now_ms: u64) -> Result<Vec<BranchControlRequest>, PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let current = authority.snapshot_envelope().map_err(authority_error)?;
        let Some(ledger) = &current.metadata.branch_batches else {
            return Ok(Vec::new());
        };
        Ok(ledger
            .batches()
            .iter()
            .filter_map(|record| {
                let (operation, batch, targets) = record.recorded_plan();
                let action = record.next_action_except(|branch| {
                    ledger.shields_resume_close(operation, Some(branch))
                })?;
                // Preparing, activating and failure cleanup use the protected
                // checkpoint driver. Published branches share observation and release.
                if matches!(
                    &action,
                    BranchControlAction::Start {} | BranchControlAction::Release { branch: None }
                ) && current
                    .metadata
                    .checkpoints
                    .as_ref()
                    .is_some_and(|ledger| ledger.shares_historical_batch(record))
                {
                    return None;
                }
                if matches!(action, BranchControlAction::Observe {})
                    && ledger.shields_resume_close(operation, None)
                {
                    return None;
                }
                let parent = current
                    .center
                    .lifecycle_session(&operation.owner, &batch.parent)?;
                let route =
                    crate::projection::route_for_record(&current.center, parent, now_ms).ok()?;
                (route.identity.incarnation == batch.incarnation
                    && current
                        .center
                        .node_is_reachable(&route.identity.node, now_ms))
                .then(|| BranchControlRequest {
                    parent: route.identity,
                    operation: operation.clone(),
                    batch: batch.clone(),
                    targets: targets.to_vec(),
                    action,
                })
            })
            .collect())
    }

    /// Accept a matching authenticated host result against the latest envelope.
    /// # Errors
    /// Unknown transactions or a changed original plan never acknowledge an effect.
    pub fn observe_branch_work(
        &self,
        request: &BranchControlRequest,
        reply: &BranchControlReply,
        now_ms: u64,
    ) -> Result<(), PortError> {
        if !reply.matches(request) {
            return Err(PortError::Conflict);
        }
        match (&request.action, reply.status) {
            (_, BranchControlStatus::ParentExited { source }) => {
                self.fence_exited_branch_parent(request, source)
            }
            (_, BranchControlStatus::Pending {} | BranchControlStatus::CleaningUp {}) => Ok(()),
            (BranchControlAction::Start {}, BranchControlStatus::Ready {}) => self
                .publish_branch_batch(&request.operation, &request.batch, &request.targets, now_ms),
            (
                action @ (BranchControlAction::Start {} | BranchControlAction::Observe {}),
                BranchControlStatus::Failed { reason },
            ) => self.change_branch_batch(&request.operation, None, |_, record| {
                record
                    .require_identity(&request.batch)
                    .map_err(port_error)?;
                let allowed = if matches!(action, BranchControlAction::Start {}) {
                    record.next_action().as_ref() == Some(action)
                } else {
                    record.reserved() != 0 && reason == BranchStartFailure::GuestSetupFailed
                };
                if !allowed {
                    return Err(PortError::Conflict);
                }
                record.begin_cleanup(reason);
                record.confirm_cleanup(&request.batch).map_err(port_error)
            }),
            (
                BranchControlAction::Release {
                    branch: Some(branch),
                },
                BranchControlStatus::Released {},
            ) => self.change_branch_batch_observing_release(
                &request.operation,
                Some(branch),
                Some(request),
                |_, record| {
                    record
                        .confirm_release(&request.batch, branch)
                        .map_err(port_error)
                },
            ),
            (BranchControlAction::Release { branch: None }, BranchControlStatus::Released {}) => {
                self.confirm_branch_batch_cleanup(&request.operation, &request.batch)
            }
            _ => Err(PortError::Conflict),
        }
    }

    fn fence_exited_branch_parent(
        &self,
        request: &BranchControlRequest,
        source: ContentDigest,
    ) -> Result<(), PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        authority.snapshot_envelope().map_err(authority_error)?;
        authority
            .decide(|current| {
                let parent = current
                    .center
                    .lifecycle_session(&request.operation.owner, &request.batch.parent)
                    .ok_or(DecisionError::NotFound)?;
                require_exit_execution(parent, request)?;
                let original = parent.operations().first().ok_or(DecisionError::NotFound)?;
                let LifecycleOperation::Create { create, .. } =
                    &original.intent().request.operation
                else {
                    return Err(DecisionError::NotFound.into());
                };
                current
                    .metadata
                    .artifact_binding(&create.template_revision, &create.template_digest)
                    .map_err(to_authority)?;
                let mut next = current.clone();
                let ledger = next
                    .metadata
                    .branch_batches
                    .as_mut()
                    .ok_or(DecisionError::NotFound)?;
                if !ledger.templates().contains(&create.template_revision) {
                    return Err(DecisionError::Conflict.into());
                }
                ledger
                    .fence_parent_exit(&request.operation, &request.batch, &request.targets, source)
                    .map_err(map_error)?;
                Ok((next, ()))
            })
            .map_err(authority_error)
    }

    /// # Errors
    /// Returns only an active branch under an exactly matched live parent.
    pub fn authorized_branch_target(
        &self,
        operation: &OperationKey,
        identity: &BranchBatchIdentity,
        sandbox: &SandboxId,
        now_ms: u64,
    ) -> Result<BranchTarget, PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let current = authority.snapshot_envelope().map_err(authority_error)?;
        require_parent(&current, &operation.owner, identity, now_ms, None)?;
        if current.metadata.checkpoints.as_ref().is_some_and(|checkpoints| {
            checkpoints.route_fences().iter().any(|(owner, execution)| {
                *owner == operation.owner && execution.session == identity.parent
                    && execution.incarnation == identity.incarnation
                    && matches!(&execution.target, sandproof_protocol::checkpoint::TargetId::Branch { branch } if branch == sandbox)
            })
        }) {
            return Err(PortError::Busy);
        }
        let record = current
            .metadata
            .branch_batches
            .as_ref()
            .and_then(|ledger| ledger.find(operation))
            .ok_or(PortError::NotFound)?;
        record.require_identity(identity).map_err(port_error)?;
        record.effective_target(sandbox).ok_or(PortError::NotFound)
    }

    /// Observe published branch membership for the exact accepted Unload.
    /// The original acceptance transaction must still carry any future
    /// capability to admit active branches. This read cannot supply it.
    /// # Errors
    /// Stale, foreign and unfinished work cannot produce a freeze observation.
    pub fn observe_lifecycle_branch_snapshot(
        &self,
        unload: &AcceptedLifecycleIntent,
    ) -> Result<BranchSnapshot, PortError> {
        let LifecycleOperation::Unload {
            source_incarnation, ..
        } = unload.request.operation
        else {
            return Err(PortError::Conflict);
        };
        let binding = &unload.request.binding;
        let current = self.snapshot()?;
        let parent = current
            .center
            .lifecycle_session(&binding.key.owner, &binding.session)
            .ok_or(PortError::NotFound)?;
        if parent.phase() != sandproof_center_core::SessionPhase::Unloading
            || parent
                .operations()
                .last()
                .is_none_or(|row| row.intent() != unload)
        {
            return Err(PortError::Conflict);
        }
        let ledger = current
            .metadata
            .branch_batches
            .as_ref()
            .ok_or(PortError::Conflict)?;
        if let Some(row) = ledger.frozen_unload(unload) {
            return Ok(row.snapshot.clone());
        }
        super::branch_restore::observe_current_branch_snapshot(&current, unload, source_incarnation)
            .map_err(|error| authority_error(error.into()))
    }

    /// Recheck captured identities against the original current Resume and
    /// stored branch revocations. This selection cannot grant a data route.
    /// # Errors
    /// Unknown ledger state or a changed source, manifest or destination
    /// refuse the entire selection.
    pub fn observe_lifecycle_branch_resume(
        &self,
        snapshot: &BranchSnapshot,
        resume: &AcceptedLifecycleIntent,
        now_ms: u64,
    ) -> Result<BranchResumeSelection, PortError> {
        super::branch_restore::select_branches(&self.snapshot()?, snapshot, resume, now_ms)
            .map_err(|error| authority_error(error.into()))
    }

    fn change_branch_batch(
        &self,
        operation: &OperationKey,
        branch: Option<&SandboxId>,
        change: impl FnOnce(
            &Envelope,
            &mut crate::branch_batch::BranchBatchRecord,
        ) -> Result<(), PortError>,
    ) -> Result<(), PortError> {
        self.change_branch_batch_observing_release(operation, branch, None, change)
    }

    fn change_branch_batch_observing_release(
        &self,
        operation: &OperationKey,
        branch: Option<&SandboxId>,
        release: Option<&BranchControlRequest>,
        change: impl FnOnce(
            &Envelope,
            &mut crate::branch_batch::BranchBatchRecord,
        ) -> Result<(), PortError>,
    ) -> Result<(), PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        authority.snapshot_envelope().map_err(authority_error)?;
        authority
            .decide(|current| {
                let mut next = current.clone();
                let batches = next
                    .metadata
                    .branch_batches
                    .as_mut()
                    .ok_or(DecisionError::NotFound)?;
                if batches.shields_frozen_batch(operation)
                    || batches.shields_resume_close(operation, branch)
                {
                    return Err(DecisionError::Conflict.into());
                }
                let record = batches.find_mut(operation).ok_or(DecisionError::NotFound)?;
                if let Some(branch) = branch
                    && let Some(resumed) = record.resumed_restore(branch)
                    && let Some(request) = release
                    && (request.targets.as_slice() != record.recorded_plan().2
                        || request.parent.incarnation != resumed.execution.incarnation
                        || current
                            .center
                            .lifecycle_session(&operation.owner, &request.batch.parent)
                            .is_none_or(|parent| require_exit_execution(parent, request).is_err()))
                {
                    return Err(DecisionError::Conflict.into());
                }
                change(current, record).map_err(to_authority)?;
                if let Some(checkpoints) = &mut next.metadata.checkpoints {
                    checkpoints.reconcile_historical_executions(record);
                    if let Some(request) = release
                        && record.recorded_plan().2 == request.targets.as_slice()
                        && current
                            .center
                            .lifecycle_session(&operation.owner, &request.batch.parent)
                            .is_some_and(|parent| require_exit_execution(parent, request).is_ok())
                    {
                        checkpoints.retain_save_branch_release(request);
                    }
                }
                Ok((next, ()))
            })
            .map_err(authority_error)
    }
}

fn branch_window_retired(current: &Envelope, operation: &OperationKey) -> bool {
    !current
        .metadata
        .checkpoints
        .as_ref()
        .is_some_and(|checkpoints| checkpoints.retains_historical_batch(operation))
        && current
            .center
            .public_request_window(&operation.owner)
            .is_ok_and(|window| window.is_none_or(|window| window.get() > operation.window.get()))
}

pub(super) fn branch_plan(
    batch: &ResourceId,
    ports: Vec<u16>,
) -> Result<Vec<BranchTarget>, DecisionError> {
    ports
        .into_iter()
        .enumerate()
        .map(|(ordinal, port)| {
            let sandbox = format!("branch-{}-{ordinal}", batch.as_str())
                .try_into()
                .map_err(|_| DecisionError::Invalid)?;
            let port = port.try_into().map_err(|_| DecisionError::Invalid)?;
            Ok(BranchTarget { sandbox, port })
        })
        .collect()
}

fn require_exit_execution(
    parent: &sandproof_center_core::Sandbox,
    request: &BranchControlRequest,
) -> Result<(), DecisionError> {
    let origin = parent
        .current_execution_origin()
        .ok_or(DecisionError::Conflict)?;
    let (LifecycleOperation::Create {
        target_incarnation: incarnation,
        ..
    }
    | LifecycleOperation::Resume {
        target_incarnation: incarnation,
        ..
    }) = origin.request.operation
    else {
        return Err(DecisionError::Conflict);
    };
    let route = &request.parent;
    let binding = &origin.request.binding;
    if parent.released()
        || !request.matches_node(&binding.node)
        || route.incarnation != incarnation
        || route.center != origin.center
        || route.session != binding.session
        || route.operation.owner != binding.key.owner
        || route.accepted_version < origin.accepted_version
    {
        return Err(DecisionError::Conflict);
    }
    // Renew can advance the route without replacing the execution. Match the
    // exact in-flight route against its persisted operation, then fence only
    // the original execution, even if a newer lease now describes it.
    if parent.operations().iter().any(|operation| {
        let accepted = operation.intent();
        let original = &accepted.request.binding;
        let accepted_incarnation = match accepted.request.operation {
            LifecycleOperation::Create {
                target_incarnation, ..
            }
            | LifecycleOperation::Resume {
                target_incarnation, ..
            } => target_incarnation,
            LifecycleOperation::Renew { incarnation, .. } => incarnation,
            LifecycleOperation::Unload {
                source_incarnation, ..
            } if operation
                .unloaded()
                .and_then(|observation| observation.outcome.continued())
                .is_some() =>
            {
                source_incarnation
            }
            _ => return false,
        };
        accepted.accepted_version == route.accepted_version
            && accepted.center == route.center
            && original.node == route.node
            && original.session == route.session
            && original.key == route.operation
            && accepted_incarnation == route.incarnation
    }) {
        Ok(())
    } else {
        Err(DecisionError::Conflict)
    }
}

fn require_parent(
    current: &Envelope,
    owner: &TenantId,
    identity: &BranchBatchIdentity,
    now_ms: u64,
    expected_version: Option<u64>,
) -> Result<(), PortError> {
    if live_branch_incarnation(current, owner, &identity.parent, now_ms, expected_version)?
        == identity.incarnation
    {
        Ok(())
    } else {
        Err(PortError::Conflict)
    }
}

pub(super) fn live_incarnation(
    current: &Envelope,
    owner: &TenantId,
    session: &SessionId,
    now_ms: u64,
    expected_version: Option<u64>,
) -> Result<IncarnationId, PortError> {
    if current
        .metadata
        .private_sandboxes()
        .contains(session.as_protocol_id())
    {
        return Err(PortError::NotFound);
    }
    live_carrier_incarnation(current, owner, session, now_ms, expected_version)
}

pub(super) fn live_branch_incarnation(
    current: &Envelope,
    owner: &TenantId,
    session: &SessionId,
    now_ms: u64,
    expected_version: Option<u64>,
) -> Result<IncarnationId, PortError> {
    if current
        .metadata
        .checkpoints
        .as_ref()
        .is_some_and(|checkpoints| {
            checkpoints.managed_parents().any(|history| {
                let carrier = &history.batch.placement().execution;
                &carrier.session == session && &carrier.environment.owner == owner
            })
        })
    {
        return live_carrier_incarnation(current, owner, session, now_ms, expected_version);
    }
    live_incarnation(current, owner, session, now_ms, expected_version)
}

fn live_carrier_incarnation(
    current: &Envelope,
    owner: &TenantId,
    session: &SessionId,
    now_ms: u64,
    expected_version: Option<u64>,
) -> Result<IncarnationId, PortError> {
    let parent = current
        .center
        .lifecycle_session(owner, session)
        .ok_or(PortError::NotFound)?;
    let origin = parent
        .current_execution_origin()
        .ok_or(PortError::Conflict)?;
    if !live(parent, now_ms)
        || expected_version.is_some_and(|version| parent.current_version() != Some(version))
        || !current
            .center
            .node_is_reachable(&origin.request.binding.node, now_ms)
    {
        return Err(PortError::Conflict);
    }
    match origin.request.operation {
        LifecycleOperation::Create {
            target_incarnation, ..
        }
        | LifecycleOperation::Resume {
            target_incarnation, ..
        } => Ok(target_incarnation),
        _ => Err(PortError::Conflict),
    }
}

pub(super) fn map_error(error: BatchError) -> DecisionError {
    match error {
        BatchError::Capacity => DecisionError::Capacity,
        BatchError::InvalidTargets => DecisionError::Invalid,
        BatchError::Identity | BatchError::Conflict | BatchError::WrongPhase => {
            DecisionError::Conflict
        }
    }
}

fn port_error(error: BatchError) -> PortError {
    authority_error(map_error(error).into())
}
