//! Protected adapter for the existing whole-envelope transaction. No transport
//! or filesystem call takes place while holding the decision lock.

use super::to_authority;
use super::{
    Envelope, SharedBusinessAuthority,
    branching::{live_branch_incarnation, live_incarnation},
};
use crate::{
    application::authority_error,
    checkpoint::{
        Allocation, CheckpointPlan, CheckpointReceipt, CheckpointRetirementHost, CheckpointWork,
        DispatchedRestoreExit, ForkPlacement, ForkRouteRegistration, HostDisposition,
        MaterialParent, MaterialRetirement, MaterialRetirementProgress, MaterialRetirementReceipt,
        RecoverySelection, RestoreSourceRelease, source, target,
    },
};
use sandproof_api::PortError;
use sandproof_center_core::DecisionError;
use sandproof_controller_service::{
    CheckpointMaterialReaderReleased, DispatchedRestoreTerminalReceipt,
};
use sandproof_internal::checkpoint_restore::{
    RestorePhaseAction, RestorePhaseCall, RestorePhaseReceipt, RestorePhaseStatus,
};
use sandproof_protocol::{
    ResourceId, TenantId,
    checkpoint::{
        Acceptance, Action, Checkpoint, CheckpointId, OperationView, Request, TargetId,
        TargetPrecondition,
        host::{SaveAdoption, WholeRootSaveMaterial},
    },
    internal::NodeIdentity,
    lifecycle::{LifecycleOperation, OperationKey, RequestSequence, RequestWindowId, SessionId},
};
use sandproof_protocol::{
    checkpoint::restore::{RestoreDispatch, RestorePreparationReceipt, RestorePreparationStatus},
    lifecycle::ContentDigest as RestoreExitDigest,
};
use sha2::{Digest, Sha256};

impl SharedBusinessAuthority {
    /// Admit into the original Redis envelope, with a protected allocation
    /// proposal that will be ignored if the original request already exists.
    ///
    /// # Errors
    /// Storage ambiguity, conflicting input, stale target or insufficient
    /// capacity cannot authorize another dispatch.
    pub fn accept_checkpoint_operation(
        &self,
        owner: &TenantId,
        request: &Request,
        allocation: Allocation,
        now_ms: u64,
    ) -> Result<Acceptance, PortError> {
        self.accept_checkpoint_operation_with_parents(
            owner,
            request,
            allocation,
            Vec::new(),
            now_ms,
        )
    }

    /// # Errors
    /// Every physical parent must be a readable checkpoint of the same owner
    /// on the exact original host. Replay ignores revised allocation proposals.
    pub fn accept_checkpoint_operation_with_parents(
        &self,
        owner: &TenantId,
        request: &Request,
        allocation: Allocation,
        parents: Vec<MaterialParent>,
        now_ms: u64,
    ) -> Result<Acceptance, PortError> {
        self.accept_checkpoint_with_allocation(
            owner,
            request,
            || Ok(allocation),
            parents,
            None,
            now_ms,
        )
    }

    pub(crate) fn accept_checkpoint_save_for_writer(
        &self,
        owner: &TenantId,
        request: &Request,
        allocation: Allocation,
        writer_revision: Option<&ResourceId>,
        now_ms: u64,
    ) -> Result<Acceptance, PortError> {
        self.accept_checkpoint_with_allocation(
            owner,
            request,
            || Ok(allocation),
            Vec::new(),
            writer_revision,
            now_ms,
        )
    }

    /// Admit a public restore using the successor of the original execution.
    ///
    /// # Errors
    /// The original checkpoint authority checks the target, source and
    /// coexistence budget. Overflow forbids a fresh successor.
    pub fn accept_checkpoint_restore(
        &self,
        owner: &TenantId,
        request: &Request,
        now_ms: u64,
    ) -> Result<Acceptance, PortError> {
        let Action::Restore { expected, .. } = &request.action else {
            return Err(PortError::Invalid);
        };
        self.accept_checkpoint_with_allocation(
            owner,
            request,
            || {
                let mut execution = expected.execution.clone();
                execution.generation = execution
                    .generation
                    .checked_add(1)
                    .ok_or(PortError::Invalid)?;
                Ok(Allocation::Restore { execution })
            },
            Vec::new(),
            None,
            now_ms,
        )
    }

    fn accept_checkpoint_with_allocation(
        &self,
        owner: &TenantId,
        request: &Request,
        allocation: impl FnOnce() -> Result<Allocation, PortError>,
        parents: Vec<MaterialParent>,
        writer_revision: Option<&ResourceId>,
        now_ms: u64,
    ) -> Result<Acceptance, PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let current = authority.snapshot_envelope().map_err(authority_error)?;
        let ledger = current
            .metadata
            .checkpoints
            .as_ref()
            .ok_or(PortError::NotFound)?;
        let operation = key(&current, owner, request.window, request.sequence);
        if replay_checkpoint_request(ledger, &operation, request, now_ms)? {
            return Ok(Acceptance { operation });
        }
        if ledger.deletion(&operation).is_some() {
            return Err(PortError::Conflict);
        }
        if current.center.has_lifecycle_key(&operation)
            || current.metadata.has_branch_key(&operation)
        {
            return Err(PortError::Conflict);
        }
        if request.protocol_version != sandproof_protocol::checkpoint::PROTOCOL_VERSION {
            return Err(PortError::Invalid);
        }
        if current
            .center
            .public_request_window(owner)
            .map_err(|error| authority_error(error.into()))?
            != Some(request.window)
        {
            return Err(authority_error(DecisionError::Stale.into()));
        }
        let plan = build_plan(
            &current,
            operation.clone(),
            request,
            allocation()?,
            parents,
            now_ms,
        )?;
        if writer_revision.is_some_and(|revision| revision != &plan.template_revision) {
            return Err(PortError::Conflict);
        }
        if current
            .metadata
            .cache_cutoffs
            .iter()
            .any(|cache| ledger.uses_cutoff_cache(&current.center, &current.metadata, cache, &plan))
        {
            return Err(PortError::Conflict);
        }
        authority
            .decide(|confirmed| {
                let mut next = confirmed.clone();
                next.metadata
                    .checkpoints
                    .as_mut()
                    .ok_or(DecisionError::Unavailable)?
                    .reserve(&confirmed.center, plan, now_ms)?;
                Ok((next, Acceptance { operation }))
            })
            .map_err(authority_error)
    }

    /// Reaffirm the original recovery key when admission of new requests is disabled.
    pub(crate) fn replay_checkpoint_recovery(
        &self,
        owner: &TenantId,
        request: &Request,
        now_ms: u64,
    ) -> Result<Acceptance, PortError> {
        let current = self.snapshot()?;
        let operation = key(&current, owner, request.window, request.sequence);
        let replayed = match &request.action {
            Action::Close { .. } => match &current.metadata.branch_batches {
                Some(batches) => batches
                    .replay_checkpoint_close(&operation, request, now_ms)
                    .map_err(|error| authority_error(error.into()))?,
                None => false,
            },
            Action::Restore { .. } => match &current.metadata.checkpoints {
                Some(ledger) => replay_checkpoint_request(ledger, &operation, request, now_ms)?,
                None => false,
            },
            _ => false,
        };
        if replayed {
            Ok(Acceptance { operation })
        } else {
            Err(PortError::Conflict)
        }
    }

    /// # Errors
    /// Missing, retired and foreign operations are invisible.
    pub fn query_checkpoint_operation(
        &self,
        owner: &TenantId,
        window: RequestWindowId,
        sequence: RequestSequence,
        now_ms: u64,
    ) -> Result<OperationView, PortError> {
        let current = self.snapshot()?;
        let operation = key(&current, owner, window, sequence);
        current
            .metadata
            .checkpoints
            .as_ref()
            .and_then(|ledger| ledger.operation(&operation, now_ms))
            .or_else(|| {
                current
                    .metadata
                    .branch_batches
                    .as_ref()?
                    .checkpoint_close_view(&operation, now_ms)
            })
            .ok_or(PortError::NotFound)
    }

    /// # Errors
    /// Only an unexpired, adopted checkpoint of the authenticated owner is visible.
    pub fn query_checkpoint(
        &self,
        owner: &TenantId,
        checkpoint: &CheckpointId,
        now_ms: u64,
    ) -> Result<Checkpoint, PortError> {
        self.snapshot()?
            .metadata
            .checkpoints
            .as_ref()
            .and_then(|ledger| ledger.checkpoint(owner, checkpoint, now_ms))
            .map(|(saved, _, _, _)| saved)
            .ok_or(PortError::NotFound)
    }

    /// # Errors
    /// A missing authority or page size outside 1–64 cannot expose a page.
    /// The public adapter owns the authenticated cursor encoding.
    pub fn query_checkpoint_page(
        &self,
        owner: &TenantId,
        after: Option<&CheckpointId>,
        size: usize,
        now_ms: u64,
    ) -> Result<Vec<Checkpoint>, PortError> {
        if !(1..=64).contains(&size) {
            return Err(PortError::Invalid);
        }
        let current = self.snapshot()?;
        current
            .center
            .public_request_window(owner)
            .map_err(|error| authority_error(error.into()))?;
        let ledger = current
            .metadata
            .checkpoints
            .as_ref()
            .ok_or(PortError::NotFound)?;
        Ok(ledger.published_page(owner, after, size, now_ms))
    }

    /// # Errors
    /// An unresolved Redis authority cannot expose dispatch or reconciliation work.
    /// The keys themselves grant no permission to send or activate a candidate.
    pub fn unfinished_checkpoint_operations(&self) -> Result<Vec<OperationKey>, PortError> {
        Ok(self.snapshot()?.metadata.checkpoints.as_ref().map_or_else(
            Vec::new,
            crate::checkpoint::CheckpointLedger::unfinished_keys,
        ))
    }

    pub(crate) fn unfinished_historical_forks(&self) -> Result<Vec<OperationKey>, PortError> {
        Ok(self.snapshot()?.metadata.checkpoints.as_ref().map_or_else(
            Vec::new,
            crate::checkpoint::CheckpointLedger::unfinished_historical_keys,
        ))
    }

    pub(crate) fn unfinished_checkpoint_saves(&self) -> Result<Vec<OperationKey>, PortError> {
        Ok(self.snapshot()?.metadata.checkpoints.as_ref().map_or_else(
            Vec::new,
            crate::checkpoint::CheckpointLedger::unfinished_save_keys,
        ))
    }

    pub(crate) fn pending_restore_preparations(
        &self,
    ) -> Result<Vec<(OperationKey, NodeIdentity)>, PortError> {
        Ok(self.snapshot()?.metadata.checkpoints.as_ref().map_or_else(
            Vec::new,
            crate::checkpoint::CheckpointLedger::pending_restore_preparations,
        ))
    }

    /// Bind a public Close to the original branch and revoke its route in one CAS.
    ///
    /// # Errors
    /// Changed replay, wrong owner, a stale execution or an unavailable original
    /// authority cannot authorize a new Close.
    pub fn accept_checkpoint_branch_close(
        &self,
        owner: &TenantId,
        request: &Request,
        now_ms: u64,
    ) -> Result<Acceptance, PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        authority.snapshot_envelope().map_err(authority_error)?;
        authority
            .decide(|current| {
                let operation = key(current, owner, request.window, request.sequence);
                let batches = current
                    .metadata
                    .branch_batches
                    .as_ref()
                    .ok_or(DecisionError::NotFound)?;
                let checkpoints = current
                    .metadata
                    .checkpoints
                    .as_ref()
                    .ok_or(DecisionError::NotFound)?;
                if batches.replay_checkpoint_close(&operation, request, now_ms)? {
                    return Ok((current.clone(), Acceptance { operation }));
                }
                if current.center.has_lifecycle_key(&operation)
                    || current.metadata.has_training_key(&operation)
                {
                    return Err(DecisionError::Conflict.into());
                }
                if request.protocol_version != sandproof_protocol::checkpoint::PROTOCOL_VERSION {
                    return Err(DecisionError::Invalid.into());
                }
                let Action::Close { expected } = &request.action else {
                    return Err(DecisionError::Invalid.into());
                };
                let TargetId::Branch { branch } = &expected.execution.target else {
                    return Err(DecisionError::Invalid.into());
                };
                let batch = batches
                    .find_branch(owner, branch)
                    .ok_or(DecisionError::NotFound)?;
                if current.center.public_request_window(owner)? != Some(request.window) {
                    return Err(DecisionError::Stale.into());
                }
                let (_, identity, _) = batch.recorded_plan();
                if identity.parent != expected.execution.session
                    || identity.incarnation != expected.execution.incarnation
                {
                    return Err(DecisionError::Conflict.into());
                }
                let (_, template, _) =
                    live_target(current, owner, expected, now_ms).map_err(to_authority)?;
                if !checkpoints.supports_template(&template)
                    || checkpoints
                        .route_fences()
                        .iter()
                        .any(|(tenant, execution)| {
                            tenant == owner && execution == &expected.execution
                        })
                {
                    return Err(DecisionError::Conflict.into());
                }
                let expires_at_ms = now_ms
                    .checked_add(checkpoints.limits().result_retention_ms)
                    .ok_or(DecisionError::Invalid)?;
                let mut next = current.clone();
                next.metadata
                    .branch_batches
                    .as_mut()
                    .and_then(|ledger| ledger.find_branch_mut(owner, branch))
                    .ok_or(DecisionError::NotFound)?
                    .close_checkpoint_branch(&operation, branch, expected, expires_at_ms)
                    .map_err(super::branching::map_error)?;
                Ok((next, Acceptance { operation }))
            })
            .map_err(authority_error)
    }

    /// # Errors
    /// An unavailable authority or changed original target grants no activation.
    pub fn checkpoint_restore_activation_dispatch(
        &self,
        host: &NodeIdentity,
        key: &OperationKey,
        now_ms: u64,
    ) -> Result<
        (
            sandproof_protocol::checkpoint::restore::RestoreActivationPermit,
            sandproof_protocol::checkpoint::restore::RestorePoll,
        ),
        PortError,
    > {
        use sandproof_controller_service::application::branching::BranchRelayPort;
        use sandproof_protocol::checkpoint::restore::{RestoreActivationPermit, RestorePoll};

        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let current = authority.snapshot_envelope().map_err(authority_error)?;
        let ledger = current
            .metadata
            .checkpoints
            .as_ref()
            .ok_or(PortError::NotFound)?;
        let row = ledger.find(key).ok_or(PortError::NotFound)?;
        if &row.plan().host != host
            || row.recovery_selection() != Some(RecoverySelection::UseReplacement)
        {
            return Err(PortError::Conflict);
        }
        if let Some(permit) = row.activation_permit() {
            return Ok((permit.clone(), RestorePoll::Observe));
        }
        let crate::checkpoint::WorkPosition::Selected { candidates } = row.work().position else {
            return Err(PortError::Conflict);
        };
        let [candidate] = candidates.as_slice() else {
            return Err(PortError::Conflict);
        };
        require_current_restore_target(&current, row.plan(), now_ms)?;
        let dispatch = crate::checkpoint::restore_dispatch_in(&current.center, row.plan())?;
        let session = &dispatch.candidate.session;
        let port = (BranchRelayPort::FIRST..=BranchRelayPort::LAST)
            .filter_map(BranchRelayPort::new)
            .find(|port| {
                !ledger.holds_branch_port(session, port.nonzero())
                    && !current
                        .metadata
                        .branch_batches
                        .as_ref()
                        .is_some_and(|batches| batches.holds_port(session, port.get()))
            })
            .ok_or(PortError::QuotaExceeded)?
            .nonzero();
        let permit = RestoreActivationPermit {
            dispatch,
            prepared: candidate.prepared,
            port,
        };
        authority
            .decide(|confirmed| {
                let mut next = confirmed.clone();
                next.metadata
                    .checkpoints
                    .as_mut()
                    .and_then(|ledger| ledger.find_mut(key))
                    .ok_or(DecisionError::NotFound)?
                    .claim_restore_activation(&permit)?;
                Ok((next, (permit, RestorePoll::Start)))
            })
            .map_err(authority_error)
    }

    /// # Errors
    /// Only the original host's exact activation, live listener and old credential denial can publish.
    pub fn publish_checkpoint_restore_activation(
        &self,
        host: &NodeIdentity,
        receipt: &sandproof_protocol::checkpoint::restore::RestoreActivationReceipt,
        now_ms: u64,
    ) -> Result<(), PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let current = authority.snapshot_envelope().map_err(authority_error)?;
        let ledger = current
            .metadata
            .checkpoints
            .as_ref()
            .ok_or(PortError::NotFound)?;
        let key = &receipt.permit.dispatch.operation;
        let row = ledger.find(key).ok_or(PortError::NotFound)?;
        if &row.plan().host != host
            || !row
                .activation_permit()
                .is_some_and(|permit| receipt.matches(permit))
        {
            return Err(PortError::Conflict);
        }
        if let Some(original) = row.published_restore_activation() {
            return if original == receipt {
                Ok(())
            } else {
                Err(PortError::Conflict)
            };
        }
        require_current_restore_target(&current, row.plan(), now_ms)?;
        let expires = now_ms
            .checked_add(ledger.limits().result_retention_ms)
            .ok_or(PortError::Invalid)?;
        authority
            .decide(|confirmed| {
                let mut next = confirmed.clone();
                next.metadata
                    .checkpoints
                    .as_mut()
                    .and_then(|ledger| ledger.find_mut(key))
                    .ok_or(DecisionError::NotFound)?
                    .publish_restore_activation(receipt, expires)?;
                Ok((next, ()))
            })
            .map_err(authority_error)
    }

    /// Commit the logical reader cutoff and original public result together.
    /// Existing reader pins and physical storage charges remain reserved.
    ///
    /// # Errors
    /// Wrong owner, unsupported request, stale window or conflicting key cannot delete.
    pub fn logically_delete_checkpoint(
        &self,
        owner: &TenantId,
        request: &Request,
        now_ms: u64,
    ) -> Result<Acceptance, PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let current = authority.snapshot_envelope().map_err(authority_error)?;
        let ledger = current
            .metadata
            .checkpoints
            .as_ref()
            .ok_or(PortError::NotFound)?;
        let operation = key(&current, owner, request.window, request.sequence);
        if let Some(original) = ledger.deletion(&operation) {
            original
                .replay(request, now_ms)
                .map_err(|error| authority_error(error.into()))?;
            return Ok(Acceptance { operation });
        }
        if ledger.has_key(&operation)
            || current.center.has_lifecycle_key(&operation)
            || current.metadata.has_branch_key(&operation)
        {
            return Err(PortError::Conflict);
        }
        if request.protocol_version != sandproof_protocol::checkpoint::PROTOCOL_VERSION {
            return Err(PortError::Invalid);
        }
        if current
            .center
            .public_request_window(owner)
            .map_err(|error| authority_error(error.into()))?
            != Some(request.window)
        {
            return Err(PortError::Conflict);
        }
        authority
            .decide(|confirmed| {
                let mut next = confirmed.clone();
                next.metadata
                    .checkpoints
                    .as_mut()
                    .ok_or(DecisionError::Unavailable)?
                    .logically_delete(operation.clone(), request, now_ms)?;
                Ok((next, Acceptance { operation }))
            })
            .map_err(authority_error)
    }

    /// # Errors
    /// Only the first, confirmed dispatch claim returns a plan for initial send.
    /// An ambiguous claim must be resolved using the original key.
    pub fn claim_checkpoint_dispatch(
        &self,
        operation: &OperationKey,
    ) -> Result<CheckpointPlan, PortError> {
        self.claim_checkpoint_dispatch_using(operation, None, false)
    }

    pub(crate) fn claim_checkpoint_save_dispatch(
        &self,
        operation: &OperationKey,
    ) -> Result<CheckpointPlan, PortError> {
        self.claim_checkpoint_dispatch_using(operation, None, true)
    }

    /// # Errors
    /// Historical preparation requires a confirmed current carrier on the
    /// original material host. Its Create can still be pending.
    pub fn claim_historical_fork_dispatch(
        &self,
        operation: &OperationKey,
        now_ms: u64,
    ) -> Result<CheckpointPlan, PortError> {
        self.claim_checkpoint_dispatch_using(operation, Some(now_ms), false)
    }

    fn claim_checkpoint_dispatch_using(
        &self,
        operation: &OperationKey,
        now_ms: Option<u64>,
        save_only: bool,
    ) -> Result<CheckpointPlan, PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        authority.snapshot_envelope().map_err(authority_error)?;
        authority
            .decide(|current| {
                let mut next = current.clone();
                let record = next
                    .metadata
                    .checkpoints
                    .as_mut()
                    .and_then(|ledger| ledger.find_mut(operation))
                    .ok_or(DecisionError::NotFound)?;
                if save_only && !matches!(record.plan().allocation, Allocation::Save { .. }) {
                    return Err(DecisionError::Invalid.into());
                }
                if !record.can_claim() {
                    return Err(DecisionError::Conflict.into());
                }
                match (&record.plan().historical, now_ms) {
                    (Some(_), Some(now_ms)) => {
                        let plan = record.plan();
                        let Allocation::Fork { placement } = &plan.allocation else {
                            return Err(DecisionError::Conflict.into());
                        };
                        require_fork_carrier(current, plan, placement, now_ms)
                            .map_err(to_authority)?;
                    }
                    (None, None) => {}
                    _ => return Err(DecisionError::Invalid.into()),
                }
                let anchor = crate::checkpoint::CheckpointLedger::new_save_exit_anchor(
                    &current.center,
                    current.metadata.branch_batches.as_ref(),
                    record.plan(),
                );
                let restore_exit =
                    crate::checkpoint::RestoreExitAnchor::at_claim(&current.center, record.plan());
                let plan = record.claim(anchor, restore_exit)?;
                Ok((next, plan))
            })
            .map_err(authority_error)
    }

    /// # Errors
    /// Returns only claimed, unresolved plans after re-confirming Redis. This
    /// permits querying the original receiver. It grants no initial-send permit.
    pub fn checkpoint_reconciliation(
        &self,
        operation: &OperationKey,
    ) -> Result<CheckpointPlan, PortError> {
        self.snapshot()?
            .metadata
            .checkpoints
            .as_ref()
            .and_then(|ledger| ledger.find(operation))
            .filter(|record| record.reconciling())
            .map(|record| record.plan().clone())
            .ok_or(PortError::NotFound)
    }

    /// # Errors
    /// A foreign host, absent operation or unconfirmed Redis view supplies no
    /// worker decision. Public result expiry is independent of this read.
    pub fn checkpoint_work(
        &self,
        authenticated_host: &NodeIdentity,
        operation: &OperationKey,
    ) -> Result<CheckpointWork, PortError> {
        let current = self.snapshot()?;
        let original = current
            .metadata
            .checkpoints
            .as_ref()
            .and_then(|ledger| ledger.find(operation))
            .filter(|row| &row.plan().host == authenticated_host)
            .ok_or(PortError::NotFound)?;
        Ok(original.work())
    }

    /// Read the activation evidence only while the original carrier and its
    /// current version still agree. The host must recheck its local route
    /// and listener before admitting traffic.
    ///
    /// # Errors
    /// Inspection cannot expose prepared, stale or foreign routes.
    pub fn checkpoint_fork_placement(
        &self,
        authenticated_host: &NodeIdentity,
        operation: &OperationKey,
        now_ms: u64,
    ) -> Result<ForkPlacement, PortError> {
        self.checkpoint_fork_routes(authenticated_host, operation, now_ms)
            .map(|(placement, _)| placement)
    }

    /// Read the original ordered host route receipts under the live carrier.
    ///
    /// # Errors
    /// Unconfirmed, unregistered, stale, or foreign routes cannot be selected.
    pub fn checkpoint_fork_routes(
        &self,
        authenticated_host: &NodeIdentity,
        operation: &OperationKey,
        now_ms: u64,
    ) -> Result<(ForkPlacement, Vec<ForkRouteRegistration>), PortError> {
        let current = self.snapshot()?;
        let row = current
            .metadata
            .checkpoints
            .as_ref()
            .and_then(|ledger| ledger.find(operation))
            .filter(|row| &row.plan().host == authenticated_host)
            .ok_or(PortError::NotFound)?;
        let Allocation::Fork { placement } = &row.plan().allocation else {
            return Err(PortError::NotFound);
        };
        let routes = row.fork_routes().ok_or(PortError::NotFound)?;
        require_fork_carrier(&current, row.plan(), placement, now_ms)?;
        Ok((placement.clone(), routes.to_vec()))
    }

    /// # Errors
    /// Only an exact closure for a completed operation can release its reader.
    pub fn confirm_checkpoint_reader_release(
        &self,
        host: &NodeIdentity,
        receipt: &CheckpointMaterialReaderReleased,
    ) -> Result<(), PortError> {
        if host != &receipt.node {
            return Err(PortError::Conflict);
        }
        let release = crate::checkpoint::ReaderRelease {
            operation: receipt.operation.clone(),
            checkpoint: CheckpointId::try_from(receipt.checkpoint.as_str())
                .map_err(|_| PortError::Invalid)?,
            adoption: receipt.adoption,
            manifest: Some(receipt.manifest),
            evidence: receipt.digest().map_err(|_| PortError::Invalid)?,
        };
        self.change_checkpoints(|ledger| {
            ledger
                .find_mut(&release.operation)
                .ok_or(DecisionError::NotFound)?
                .release_reader(host, &release)
        })
    }

    /// # Errors
    /// Only exact retirement of the original C after publication can release
    /// the coexistence allowance, while retaining the selected result.
    pub fn confirm_checkpoint_restore_source_release(
        &self,
        host: &NodeIdentity,
        release: &RestoreSourceRelease,
    ) -> Result<(), PortError> {
        self.change_checkpoints(|ledger| {
            ledger
                .find_mut(&release.operation)
                .ok_or(DecisionError::NotFound)?
                .release_restore_source(host, release)
        })
    }

    /// # Errors
    /// A published checkpoint with new or existing readers, a physical child,
    /// or an unconfirmed authority view cannot permit host retirement.
    pub fn begin_checkpoint_material_retirement(
        &self,
        owner: &TenantId,
        checkpoint: &CheckpointId,
        now_ms: u64,
    ) -> Result<MaterialRetirement, PortError> {
        self.change_checkpoints(|ledger| ledger.begin_retirement(owner, checkpoint, now_ms))
    }

    /// Bounded discovery by the original Save key, including a previously
    /// committed permit whose host retirement has yet to be confirmed.
    ///
    /// # Errors
    /// An unconfirmed authority view cannot enumerate retirement work.
    pub fn pending_checkpoint_material_retirements(
        &self,
        now_ms: u64,
    ) -> Result<Vec<OperationKey>, PortError> {
        let current = self.snapshot()?;
        Ok(current
            .metadata
            .checkpoints
            .as_ref()
            .map_or_else(Vec::new, |ledger| ledger.pending_retirements(now_ms)))
    }

    /// Persist or resume the retirement permit under the discovered Save key.
    ///
    /// # Errors
    /// A missing original Save, an open cutoff or an outstanding reference
    /// cannot dispatch retirement.
    pub fn drive_checkpoint_material_retirement_for_save(
        &self,
        saving_operation: &OperationKey,
        now_ms: u64,
        host: &impl CheckpointRetirementHost,
    ) -> Result<MaterialRetirementProgress, PortError> {
        self.change_checkpoints(|ledger| {
            ledger.begin_retirement_for_save(saving_operation, now_ms)
        })?;
        self.reconcile_checkpoint_material_retirement(saving_operation, host)
    }

    /// # Errors
    /// Only exact committed host retirement of the original permit releases the
    /// physical storage charge and that checkpoint's edges to its parents.
    pub fn confirm_checkpoint_material_retirement(
        &self,
        host: &NodeIdentity,
        receipt: &MaterialRetirementReceipt,
    ) -> Result<(), PortError> {
        self.change_checkpoints(|ledger| ledger.confirm_retirement(host, receipt))
    }

    /// Drive one original retirement. The permit is committed before the
    /// host call. A hold or unavailable reply is resolved with the same permit.
    ///
    /// # Errors
    /// A mismatched responder, permit, or adopted byte count cannot settle quota.
    pub fn drive_checkpoint_material_retirement(
        &self,
        owner: &TenantId,
        checkpoint: &CheckpointId,
        now_ms: u64,
        host: &impl CheckpointRetirementHost,
    ) -> Result<MaterialRetirementProgress, PortError> {
        let permit = self.begin_checkpoint_material_retirement(owner, checkpoint, now_ms)?;
        self.reconcile_checkpoint_material_retirement(&permit.saving_operation, host)
    }

    /// Resume only the already committed permit under the original save key.
    ///
    /// # Errors
    /// Missing or unconfirmed material never authorizes a first host retirement.
    pub fn reconcile_checkpoint_material_retirement(
        &self,
        saving_operation: &OperationKey,
        host: &impl CheckpointRetirementHost,
    ) -> Result<MaterialRetirementProgress, PortError> {
        let current = self.snapshot()?;
        let status = current
            .metadata
            .checkpoints
            .as_ref()
            .and_then(|ledger| ledger.find(saving_operation))
            .and_then(crate::checkpoint::Record::material_retirement)
            .ok_or(PortError::NotFound)?;
        let permit = &status.permit;
        if status.evidence.is_some() {
            return Ok(MaterialRetirementProgress::Settled);
        }
        let Some((authenticated, receipt)) = host.retire_material(permit)? else {
            return Ok(MaterialRetirementProgress::Held);
        };
        if authenticated != permit.host || &receipt.retirement != permit {
            return Err(PortError::Conflict);
        }
        self.confirm_checkpoint_material_retirement(&authenticated, &receipt)?;
        Ok(MaterialRetirementProgress::Settled)
    }

    fn change_checkpoints<R>(
        &self,
        change: impl FnOnce(&mut crate::checkpoint::CheckpointLedger) -> Result<R, DecisionError>,
    ) -> Result<R, PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        authority.snapshot_envelope().map_err(authority_error)?;
        authority
            .decide(|current| {
                let mut next = current.clone();
                let ledger = next
                    .metadata
                    .checkpoints
                    .as_mut()
                    .ok_or(DecisionError::NotFound)?;
                let result = change(ledger)?;
                Ok((next, result))
            })
            .map_err(authority_error)
    }

    /// # Errors
    /// Activation requires the exact durable prepared choice. A read of a
    /// fenced Redis ledger never returns this choice.
    pub fn checkpoint_activation_decision(
        &self,
        operation: &OperationKey,
    ) -> Result<CheckpointPlan, PortError> {
        self.snapshot()?
            .metadata
            .checkpoints
            .as_ref()
            .and_then(|ledger| ledger.find(operation))
            .filter(|record| record.decided())
            .map(|record| record.plan().clone())
            .ok_or(PortError::NotFound)
    }

    /// # Errors
    /// A missing or changed plan, or Redis that cannot reconfirm the prior CAS,
    /// supplies no choice. Only `KeepSource` permits continuing the original C,
    /// subject to the host's independent identity and readiness checks.
    pub fn checkpoint_restore_selection(
        &self,
        original: &CheckpointPlan,
    ) -> Result<RecoverySelection, PortError> {
        let current = self.snapshot()?;
        let row = current
            .metadata
            .checkpoints
            .as_ref()
            .and_then(|ledger| ledger.find(&original.operation))
            .ok_or(PortError::NotFound)?;
        if row.plan() != original {
            return Err(PortError::Conflict);
        }
        row.recovery_selection().ok_or(PortError::Invalid)
    }

    pub(crate) fn checkpoint_restore_keep_source_call(
        &self,
        host: &NodeIdentity,
        plan: &CheckpointPlan,
        refusal: sandproof_protocol::lifecycle::ContentDigest,
        now_ms: u64,
    ) -> Result<RestorePhaseCall, PortError> {
        let current = self.snapshot()?;
        let record = current
            .metadata
            .checkpoints
            .as_ref()
            .and_then(|ledger| ledger.find(&plan.operation))
            .ok_or(PortError::NotFound)?;
        if record.plan() != plan
            || &plan.host != host
            || record.recovery_selection() != Some(RecoverySelection::KeepSource)
            || record.work().position
                != (crate::checkpoint::WorkPosition::CleaningUp { evidence: refusal })
        {
            return Err(PortError::Conflict);
        }
        require_current_restore_target(&current, plan, now_ms)?;
        Ok(RestorePhaseCall {
            dispatch: crate::checkpoint::restore_dispatch_in(&current.center, plan)?,
            action: RestorePhaseAction::KeepSource { refusal },
        })
    }

    pub(crate) fn published_restore_retirement(
        &self,
        host: &NodeIdentity,
        key: &OperationKey,
        observe_only: bool,
    ) -> Result<Option<RestorePhaseCall>, PortError> {
        let current = self.snapshot()?;
        let record = current
            .metadata
            .checkpoints
            .as_ref()
            .and_then(|ledger| ledger.find(key))
            .ok_or(PortError::NotFound)?;
        let work = record.work();
        if &work.plan.host != host {
            return Err(PortError::Conflict);
        }
        let Some(activation) = record.published_restore_activation() else {
            return Err(PortError::Conflict);
        };
        if !work.restore_source_retirement_pending && !work.material_reader_held {
            return Ok(None);
        }
        RestorePhaseCall::retire_published(activation, observe_only)
            .map(Some)
            .ok_or(PortError::Conflict)
    }

    pub(crate) fn confirm_published_restore_settlement(
        &self,
        host: &NodeIdentity,
        call: &RestorePhaseCall,
        receipt: &RestorePhaseReceipt,
    ) -> Result<(), PortError> {
        let RestorePhaseAction::RetireSource { observe_only, .. } = call.action else {
            return Err(PortError::Invalid);
        };
        if &call.dispatch.carrier.node != host || !call.accepts(receipt) {
            return Err(PortError::Conflict);
        }
        let RestorePhaseStatus::SourceRetired {
            evidence,
            reader: Some(reader),
            ..
        } = &receipt.status
        else {
            return Err(PortError::OutcomeUnknown);
        };
        let Action::Restore { expected, .. } = &call.dispatch.request.action else {
            return Err(PortError::Invalid);
        };
        let source_release = RestoreSourceRelease {
            operation: call.dispatch.operation.clone(),
            execution: expected.execution.clone(),
            evidence: *evidence,
        };
        let reader_release = crate::checkpoint::ReaderRelease {
            operation: reader.operation.clone(),
            checkpoint: CheckpointId::try_from(reader.checkpoint.as_str())
                .map_err(|_| PortError::Invalid)?,
            adoption: reader.adoption,
            manifest: Some(reader.manifest),
            evidence: reader.digest().map_err(|_| PortError::Invalid)?,
        };
        self.change_checkpoints(|ledger| {
            let record = ledger
                .find_mut(&call.dispatch.operation)
                .ok_or(DecisionError::NotFound)?;
            if record
                .published_restore_activation()
                .and_then(|activation| RestorePhaseCall::retire_published(activation, observe_only))
                .as_ref()
                != Some(call)
            {
                return Err(DecisionError::Conflict);
            }
            record.release_restore_source(host, &source_release)?;
            record.release_reader(host, &reader_release)
        })
    }

    pub(crate) fn checkpoint_restore_exit_dispatch(
        &self,
        host: &NodeIdentity,
        key: &OperationKey,
    ) -> Result<
        Option<(
            RestoreDispatch,
            sandproof_protocol::lifecycle::TerminalLifecycleObservation,
        )>,
        PortError,
    > {
        let current = self.snapshot()?;
        let record = current
            .metadata
            .checkpoints
            .as_ref()
            .and_then(|ledger| ledger.find(key))
            .filter(|record| &record.plan().host == host)
            .ok_or(PortError::NotFound)?;
        Ok(record
            .restore_exit_observation()
            .map(|(dispatch, terminal)| (dispatch, terminal.clone())))
    }

    /// Read the exact terminal observation for an issued original Restore.
    ///
    /// # Errors
    /// A missing record or a foreign node cannot select this work.
    pub fn checkpoint_dispatched_restore_exit(
        &self,
        host: &NodeIdentity,
        key: &OperationKey,
    ) -> Result<Option<DispatchedRestoreExit>, PortError> {
        let current = self.snapshot()?;
        let record = current
            .metadata
            .checkpoints
            .as_ref()
            .and_then(|ledger| ledger.find(key))
            .filter(|record| &record.plan().host == host)
            .ok_or(PortError::NotFound)?;
        Ok(record
            .work()
            .material_reader_held
            .then(|| record.dispatched_restore_exit())
            .flatten())
    }

    /// Settle the original dispatched Restore using the authenticated host's
    /// durable native-retirement proof.
    ///
    /// # Errors
    /// A changed original dispatch, terminal, prepared digest or reader, and
    /// uncertain authority state preserve the existing responsibility.
    pub fn confirm_checkpoint_dispatched_restore_exit(
        &self,
        host: &NodeIdentity,
        dispatch: &RestoreDispatch,
        proof: &DispatchedRestoreTerminalReceipt,
        now_ms: u64,
    ) -> Result<(), PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let mut next = authority.snapshot_envelope().map_err(authority_error)?;
        let ledger = next
            .metadata
            .checkpoints
            .as_mut()
            .ok_or(PortError::NotFound)?;
        let retention = ledger.limits().result_retention_ms;
        let changed = ledger
            .find_mut(&dispatch.operation)
            .ok_or(PortError::NotFound)?
            .settle_dispatched_restore_exit(host, dispatch, proof, now_ms, retention)
            .map_err(|error| authority_error(error.into()))?;
        if changed {
            authority
                .decide(|_| Ok((next, ())))
                .map_err(authority_error)?;
        }
        Ok(())
    }

    pub(crate) fn confirm_checkpoint_restore_ended_before_prepare(
        &self,
        host: &NodeIdentity,
        proof: &RestorePreparationReceipt,
        now_ms: u64,
    ) -> Result<(), PortError> {
        let dispatch = &proof.dispatch;
        let terminal = match &proof.status {
            RestorePreparationStatus::EndedBeforePrepare { terminal } => terminal,
            RestorePreparationStatus::EndedFencedBeforePrepare {
                terminal,
                reader,
                evidence,
            } => {
                let Action::Restore { checkpoint, .. } = &dispatch.request.action else {
                    return Err(PortError::Conflict);
                };
                let original = CheckpointMaterialReaderReleased {
                    operation: dispatch.operation.clone(),
                    node: dispatch.carrier.node.clone(),
                    checkpoint: checkpoint
                        .as_str()
                        .try_into()
                        .map_err(|_| PortError::Invalid)?,
                    manifest: dispatch.manifest,
                    adoption: dispatch.adoption,
                };
                if *evidence.as_bytes() == [0; 32]
                    || original.digest().map_err(|_| PortError::Invalid)? != *reader
                {
                    return Err(PortError::Conflict);
                }
                terminal
            }
            _ => return Err(PortError::Conflict),
        };
        if &dispatch.carrier.node != host
            || !dispatch.valid()
            || !dispatch.matches_terminal(terminal)
        {
            return Err(PortError::Conflict);
        }
        let evidence = serde_json::to_vec(&("restore-ended-before-prepare-v1", proof))
            .map_err(|_| PortError::Invalid)?;
        let evidence = RestoreExitDigest::from_sha256(Sha256::digest(evidence).into());
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let current = authority.snapshot_envelope().map_err(authority_error)?;
        let ledger = current
            .metadata
            .checkpoints
            .as_ref()
            .ok_or(PortError::NotFound)?;
        let record = ledger
            .find(&dispatch.operation)
            .ok_or(PortError::NotFound)?;
        if &record.plan().host != host {
            return Err(PortError::Conflict);
        }
        let receipt = CheckpointReceipt {
            plan: record.plan().clone(),
            disposition: HostDisposition::Cleaned {
                reason: sandproof_protocol::checkpoint::Failure::TargetEnded,
                evidence,
            },
        };
        if record
            .is_duplicate(&receipt)
            .map_err(|error| authority_error(error.into()))?
        {
            return Ok(());
        }
        let expires = now_ms
            .checked_add(ledger.limits().result_retention_ms)
            .ok_or(PortError::Invalid)?;
        authority
            .decide(|confirmed| {
                let mut next = confirmed.clone();
                let row = next
                    .metadata
                    .checkpoints
                    .as_mut()
                    .and_then(|ledger| ledger.find_mut(&dispatch.operation))
                    .ok_or(DecisionError::NotFound)?;
                if row.restore_exit_observation().as_ref()
                    != Some(&(dispatch.clone(), terminal.as_ref()))
                {
                    return Err(DecisionError::Conflict.into());
                }
                // Finished(TargetEnded) drops the logical reader and execution
                // charge. Its disposition digest commits the exact host proof.
                row.observe(&receipt, expires);
                Ok((next, ()))
            })
            .map_err(authority_error)
    }

    pub(crate) fn confirm_checkpoint_restore_admission_refusal(
        &self,
        host: &NodeIdentity,
        dispatch: &sandproof_protocol::checkpoint::restore::RestoreDispatch,
        evidence: sandproof_protocol::lifecycle::ContentDigest,
        now_ms: u64,
    ) -> Result<(), PortError> {
        if &dispatch.carrier.node != host || *evidence.as_bytes() == [0; 32] {
            return Err(PortError::Conflict);
        }
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let current = authority.snapshot_envelope().map_err(authority_error)?;
        let ledger = current
            .metadata
            .checkpoints
            .as_ref()
            .ok_or(PortError::NotFound)?;
        let record = ledger
            .find(&dispatch.operation)
            .ok_or(PortError::NotFound)?;
        let plan = record.plan();
        if &plan.host != host
            || crate::checkpoint::restore_dispatch_in(&current.center, plan)? != *dispatch
        {
            return Err(PortError::Conflict);
        }
        let receipt = CheckpointReceipt {
            plan: plan.clone(),
            disposition: HostDisposition::Cleaned {
                reason: sandproof_protocol::checkpoint::Failure::RestoreFailed,
                evidence,
            },
        };
        if record
            .is_duplicate(&receipt)
            .map_err(|error| authority_error(error.into()))?
        {
            return Ok(());
        }
        if record.work().position != crate::checkpoint::WorkPosition::Claimed
            || record.recovery_selection() != Some(RecoverySelection::Undecided)
        {
            return Err(PortError::Conflict);
        }
        require_current_restore_target(&current, plan, now_ms)?;
        let expires = now_ms
            .checked_add(ledger.limits().result_retention_ms)
            .ok_or(PortError::Invalid)?;
        authority
            .decide(|confirmed| {
                let mut next = confirmed.clone();
                next.metadata
                    .checkpoints
                    .as_mut()
                    .and_then(|ledger| ledger.find_mut(&dispatch.operation))
                    .ok_or(DecisionError::NotFound)?
                    .observe(&receipt, expires);
                Ok((next, ()))
            })
            .map_err(authority_error)
    }

    /// Publish failure and release only the original C fence, after the host
    /// proves B clean, C live and its authenticated listener reopened, and the
    /// original host reader durably closed.
    ///
    /// # Errors
    /// A different choice, source, host, lease or receipt leaves the fence.
    pub fn confirm_checkpoint_restore_keep_source(
        &self,
        host: &NodeIdentity,
        call: &RestorePhaseCall,
        receipt: &RestorePhaseReceipt,
        now_ms: u64,
    ) -> Result<(), PortError> {
        let RestorePhaseAction::KeepSource { refusal } = call.action else {
            return Err(PortError::Invalid);
        };
        if &call.dispatch.carrier.node != host || !call.accepts(receipt) {
            return Err(PortError::Conflict);
        }
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let current = authority.snapshot_envelope().map_err(authority_error)?;
        let ledger = current
            .metadata
            .checkpoints
            .as_ref()
            .ok_or(PortError::NotFound)?;
        let record = ledger
            .find(&call.dispatch.operation)
            .ok_or(PortError::NotFound)?;
        let plan = record.plan();
        if &plan.host != host
            || crate::checkpoint::restore_dispatch_in(&current.center, plan)? != call.dispatch
            || record.recovery_selection() != Some(RecoverySelection::KeepSource)
        {
            return Err(PortError::Conflict);
        }
        let facts = serde_json::to_vec(receipt).map_err(|_| PortError::Invalid)?;
        let receipt = CheckpointReceipt {
            plan: plan.clone(),
            disposition: HostDisposition::Cleaned {
                reason: sandproof_protocol::checkpoint::Failure::RestoreFailed,
                evidence: sandproof_protocol::lifecycle::ContentDigest::from_sha256(
                    Sha256::digest(facts).into(),
                ),
            },
        };
        if record
            .is_duplicate(&receipt)
            .map_err(|error| authority_error(error.into()))?
        {
            return Ok(());
        }
        if record.work().position
            != (crate::checkpoint::WorkPosition::CleaningUp { evidence: refusal })
        {
            return Err(PortError::Conflict);
        }
        require_current_restore_target(&current, plan, now_ms)?;
        let expires = now_ms
            .checked_add(ledger.limits().result_retention_ms)
            .ok_or(PortError::Invalid)?;
        authority
            .decide(|confirmed| {
                let mut next = confirmed.clone();
                next.metadata
                    .checkpoints
                    .as_mut()
                    .and_then(|ledger| ledger.find_mut(&call.dispatch.operation))
                    .ok_or(DecisionError::NotFound)?
                    .observe(&receipt, expires);
                Ok((next, ()))
            })
            .map_err(authority_error)
    }

    /// Supply a committed host observation from the protected host adapter.
    ///
    /// # Errors
    /// Old, mismatched, unclaimed and contradictory observations cannot affect
    /// the original reservation or public decision.
    pub fn observe_checkpoint_operation(
        &self,
        authenticated_host: &NodeIdentity,
        receipt: &CheckpointReceipt,
        now_ms: u64,
    ) -> Result<(), PortError> {
        self.observe_checkpoint_operation_with_material(authenticated_host, receipt, None, now_ms)
    }

    /// Confirm an exact registered Save outcome, including actual material provenance.
    ///
    /// # Errors
    /// A changed intent, host, material version or evidence conflicts with the original claim.
    pub fn observe_checkpoint_save_adoption(
        &self,
        authenticated_host: &NodeIdentity,
        plan: CheckpointPlan,
        adoption: SaveAdoption,
        now_ms: u64,
    ) -> Result<(), PortError> {
        let original = crate::checkpoint_dispatch::save_intent(&plan)?;
        if adoption.intent != original || adoption.physical_parents != plan.physical_parents {
            return Err(PortError::Conflict);
        }
        self.observe_checkpoint_operation_with_material(
            authenticated_host,
            &CheckpointReceipt {
                plan,
                disposition: HostDisposition::Adopted {
                    manifest: adoption.manifest,
                    adoption: adoption.adoption,
                    reserved_bytes: adoption.reserved_bytes.get(),
                    physical_parents: adoption.physical_parents,
                },
            },
            adoption.whole_root_material,
            now_ms,
        )
    }

    fn observe_checkpoint_operation_with_material(
        &self,
        authenticated_host: &NodeIdentity,
        receipt: &CheckpointReceipt,
        whole_root: Option<WholeRootSaveMaterial>,
        now_ms: u64,
    ) -> Result<(), PortError> {
        if authenticated_host != &receipt.plan.host
            || matches!(
                receipt.disposition,
                HostDisposition::Cleaned {
                    reason: sandproof_protocol::checkpoint::Failure::RestoreFailed,
                    ..
                }
            )
        {
            return Err(PortError::Conflict);
        }
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let current = authority.snapshot_envelope().map_err(authority_error)?;
        let ledger = current
            .metadata
            .checkpoints
            .as_ref()
            .ok_or(PortError::NotFound)?;
        let record = ledger
            .find(&receipt.plan.operation)
            .ok_or(PortError::NotFound)?;
        // An unselected original session needs the typed no-Prepare receipt.
        // Derived branches and post-refusal cleanup keep their existing path.
        if matches!(&record.plan().allocation, Allocation::Restore { execution }
            if matches!(execution.target, TargetId::Original { .. }))
            && record.work().position == crate::checkpoint::WorkPosition::Claimed
            && matches!(
                receipt.disposition,
                HostDisposition::Cleaned {
                    reason: sandproof_protocol::checkpoint::Failure::TargetEnded,
                    ..
                }
            )
        {
            return Err(PortError::Conflict);
        }
        if record.plan().historical.is_some() {
            return Err(PortError::Conflict);
        }
        if matches!(receipt.disposition, HostDisposition::Adopted { .. })
            && !record.accepts_save_material(whole_root)
        {
            return Err(PortError::Conflict);
        }
        if record
            .is_duplicate(receipt)
            .map_err(|error| authority_error(error.into()))?
        {
            return Ok(());
        }
        if matches!(receipt.plan.allocation, Allocation::Save { .. })
            && matches!(
                receipt.disposition,
                HostDisposition::CleaningUp { .. } | HostDisposition::Cleaned { .. }
            )
        {
            return Err(PortError::Conflict);
        }
        if matches!(
            receipt.disposition,
            HostDisposition::Prepared { .. }
                | HostDisposition::Activated { .. }
                | HostDisposition::ForkRouted { .. }
        ) {
            if let Some(expected) = target(&receipt.plan.request.action) {
                let (host, _, version) =
                    live_target(&current, &receipt.plan.operation.owner, expected, now_ms)?;
                if host != receipt.plan.host || Some(version) != receipt.plan.lifecycle_version {
                    return Err(PortError::Conflict);
                }
            }
            if let Allocation::Fork { placement } = &receipt.plan.allocation {
                require_fork_carrier(&current, &receipt.plan, placement, now_ms)?;
            }
        }
        // A Save adoption proves already copied, immutable host bytes. Its
        // exact claimed receipt can arrive after the original VM has ended.
        // That evidence grants no new capture, execution, or route permission.
        if matches!(receipt.disposition, HostDisposition::Adopted { .. })
            && receipt
                .plan
                .checkpoint_expires_at_ms
                .is_some_and(|deadline| now_ms >= deadline)
        {
            return Err(PortError::Conflict);
        }
        let result_expires_at_ms = now_ms
            .checked_add(ledger.limits().result_retention_ms)
            .ok_or(PortError::Invalid)?;
        authority
            .decide(|confirmed| {
                let mut next = confirmed.clone();
                let record = next
                    .metadata
                    .checkpoints
                    .as_mut()
                    .and_then(|ledger| ledger.find_mut(&receipt.plan.operation))
                    .ok_or(DecisionError::NotFound)?;
                record.observe(receipt, result_expires_at_ms);
                if let Some(material) = whole_root {
                    record.observe_save_material(material);
                }
                Ok((next, ()))
            })
            .map_err(authority_error)
    }

    pub(crate) fn resolve_checkpoint_save_dispatch(
        &self,
        plan: &CheckpointPlan,
        initial: bool,
    ) -> Result<sandproof_protocol::checkpoint::host::SaveDispatch, PortError> {
        let current = self.snapshot()?;
        if let Some(dispatch) = current
            .metadata
            .checkpoints
            .as_ref()
            .and_then(|ledger| ledger.find(&plan.operation))
            .filter(|record| record.plan() == plan)
            .and_then(crate::checkpoint::Record::save_exit_observe_dispatch)
        {
            return if initial {
                Err(PortError::Conflict)
            } else {
                Ok(dispatch)
            };
        }
        crate::checkpoint_dispatch::save_dispatch(&current.center, plan)
    }

    /// Preserve the host cleanup stage before accepting independently confirmed guest closure.
    ///
    /// # Errors
    /// Unknown commits and foreign or conflicting receipts confer no final decision.
    pub fn observe_checkpoint_save_cleanup(
        &self,
        host: &NodeIdentity,
        receipt: &sandproof_protocol::checkpoint::host::SaveCleanup,
        now_ms: u64,
    ) -> Result<(), PortError> {
        self.observe_save_failure(&receipt.intent.operation, |_, ledger, record| {
            record.with_save_cleanup(host, receipt, now_ms, ledger.limits().result_retention_ms)
        })
    }

    /// Settle a host-only Save cleanup after the independently confirmed exact Destroy.
    /// # Errors
    /// Missing or inconsistent exit, parent, generation or host evidence retains the Save.
    pub fn observe_checkpoint_save_exit_cleanup(
        &self,
        host: &NodeIdentity,
        receipt: &sandproof_protocol::checkpoint::host::SaveExitCleanup,
        now_ms: u64,
    ) -> Result<(), PortError> {
        self.observe_save_failure(&receipt.intent.operation, |_, ledger, record| {
            record.with_save_exit_cleanup(
                host,
                receipt,
                now_ms,
                ledger.limits().result_retention_ms,
            )
        })
    }

    fn observe_save_failure(
        &self,
        key: &OperationKey,
        decide: impl FnOnce(
            &Envelope,
            &crate::checkpoint::CheckpointLedger,
            &crate::checkpoint::Record,
        ) -> Result<Option<crate::checkpoint::Record>, DecisionError>,
    ) -> Result<(), PortError> {
        let mut authority = self.0.lock().map_err(|_| PortError::OutcomeUnknown)?;
        let current = authority.snapshot_envelope().map_err(authority_error)?;
        let ledger = current
            .metadata
            .checkpoints
            .as_ref()
            .ok_or(PortError::NotFound)?;
        let record = ledger.find(key).ok_or(PortError::NotFound)?;
        let Some(replacement) =
            decide(&current, ledger, record).map_err(|error| authority_error(error.into()))?
        else {
            return Ok(());
        };
        authority
            .decide(|confirmed| {
                let mut next = confirmed.clone();
                *next
                    .metadata
                    .checkpoints
                    .as_mut()
                    .and_then(|ledger| ledger.find_mut(key))
                    .ok_or(DecisionError::NotFound)? = replacement;
                Ok((next, ()))
            })
            .map_err(authority_error)
    }

    /// # Errors
    /// A fenced authority cannot grant an Unload or target admission decision.
    pub fn checkpoint_blocks_session(
        &self,
        owner: &TenantId,
        session: &SessionId,
    ) -> Result<bool, PortError> {
        Ok(self
            .snapshot()?
            .metadata
            .checkpoints
            .as_ref()
            .is_some_and(|ledger| ledger.blocks_session(owner, session)))
    }

    /// # Errors
    /// A fenced authority cannot grant a new material reader or physical release.
    pub fn checkpoint_has_pending_readers(
        &self,
        owner: &TenantId,
        checkpoint: &CheckpointId,
    ) -> Result<bool, PortError> {
        Ok(self
            .snapshot()?
            .metadata
            .checkpoints
            .as_ref()
            .is_some_and(|ledger| ledger.find_checkpoint_reader(owner, checkpoint)))
    }
}

pub(super) fn key(
    current: &Envelope,
    owner: &TenantId,
    window: RequestWindowId,
    sequence: RequestSequence,
) -> OperationKey {
    OperationKey {
        deployment: current.center.deployment().clone(),
        owner: owner.clone(),
        window,
        sequence,
    }
}

fn replay_checkpoint_request(
    ledger: &crate::checkpoint::CheckpointLedger,
    operation: &OperationKey,
    request: &Request,
    now_ms: u64,
) -> Result<bool, PortError> {
    let Some(original) = ledger.find(operation) else {
        return Ok(false);
    };
    if original.plan().request != *request {
        return Err(PortError::Conflict);
    }
    if original.view(now_ms).is_none() {
        return Err(PortError::NotFound);
    }
    Ok(true)
}

fn selected_branch_source(
    current: &Envelope,
    ledger: &crate::checkpoint::CheckpointLedger,
    operation: &OperationKey,
    action: &Action,
    host: &NodeIdentity,
) -> Result<Option<sandproof_protocol::checkpoint::restore::RestoreRouteIdentity>, PortError> {
    let (Action::Checkpoint { expected, .. } | Action::Restore { expected, .. }) = action else {
        return Ok(None);
    };
    if !matches!(expected.execution.target, TargetId::Branch { .. })
        || expected.execution.generation.get() == 1
    {
        return Ok(None);
    }
    ledger
        .released_branch_source_route(operation, &expected.execution, host)
        .or_else(|| {
            current
                .metadata
                .branch_batches
                .as_ref()
                .and_then(|batches| {
                    batches.resumed_for_execution(&operation.owner, &expected.execution)
                })
                .filter(|route| route.matches_branch_source(&expected.execution, operation))
                .cloned()
        })
        .map(Some)
        .ok_or(PortError::Busy)
}

fn build_plan(
    current: &Envelope,
    operation: OperationKey,
    request: &Request,
    allocation: Allocation,
    parents: Vec<MaterialParent>,
    now_ms: u64,
) -> Result<CheckpointPlan, PortError> {
    use sandproof_protocol::checkpoint::ForkSource;

    let ledger = current
        .metadata
        .checkpoints
        .as_ref()
        .ok_or(PortError::NotFound)?;
    let owner = &operation.owner;
    let target_live = target(&request.action)
        .map(|execution| live_target(current, owner, execution, now_ms))
        .transpose()?;
    let captured = source(&request.action)
        .map(|id| {
            let captured = ledger
                .checkpoint(owner, id, now_ms)
                .ok_or(PortError::NotFound)?;
            require_checkpoint_source_template(current, owner, &captured.0)?;
            Ok::<_, PortError>(captured)
        })
        .transpose()?;
    let (host, template_revision) = match (&target_live, &captured) {
        (Some((host, template, _)), source) => {
            if source.as_ref().is_some_and(|(saved, _, _, source_host)| {
                *source_host != host || saved.template_revision != *template
            }) {
                return Err(PortError::Conflict);
            }
            (host.clone(), template.clone())
        }
        (None, Some((saved, _, _, host))) if current.center.node_is_reachable(host, now_ms) => {
            ((*host).clone(), saved.template_revision.clone())
        }
        (None, Some(_)) => return Err(PortError::Busy),
        (None, None) => return Err(PortError::Invalid),
    };
    if parents.iter().any(|parent| {
        ledger
            .checkpoint(owner, &parent.checkpoint, now_ms)
            .is_none_or(|(_, _, adoption, parent_host)| {
                adoption != parent.adoption || parent_host != &host
            })
    }) {
        return Err(PortError::NotFound);
    }
    let checkpoint_expires_at_ms = if let Action::Checkpoint { retention_ms, .. } = request.action {
        let duration = ledger
            .material_retention(owner, retention_ms)
            .ok_or(PortError::Invalid)?;
        Some(now_ms.checked_add(duration).ok_or(PortError::Invalid)?)
    } else {
        None
    };
    let captured_session = captured
        .as_ref()
        .map(|(checkpoint, _, _, _)| checkpoint.captured.session.clone());
    let source_route = selected_branch_source(current, ledger, &operation, &request.action, &host)?;
    let plan = CheckpointPlan {
        source_route,
        operation,
        request: request.clone(),
        host,
        allocation,
        lifecycle_version: target_live.map(|(_, _, version)| version),
        template_revision,
        input_manifest: captured.as_ref().map(|(_, manifest, _, _)| *manifest),
        input_adoption: captured.map(|(_, _, adoption, _)| adoption),
        checkpoint_expires_at_ms,
        physical_parents: parents,
        historical: None,
    };
    if let Allocation::Fork { placement } = &plan.allocation {
        let expected = match &request.action {
            Action::Fork {
                source: ForkSource::Target { expected },
                ..
            } => &expected.execution.session,
            Action::Fork {
                source: ForkSource::Checkpoint { .. },
                ..
            } => captured_session.as_ref().ok_or(PortError::Invalid)?,
            _ => return Err(PortError::Invalid),
        };
        check_fork_admission(current, &plan, placement, expected, now_ms)?;
    }
    Ok(plan)
}

fn require_checkpoint_source_template(
    current: &Envelope,
    owner: &TenantId,
    saved: &Checkpoint,
) -> Result<(), PortError> {
    // A cold reader can outlive the original session. Resolve the immutable
    // revision retained in B without consulting the deployment's current alias.
    let Some(source) = current
        .center
        .lifecycle_session(owner, &saved.captured.session)
    else {
        return current
            .metadata
            .projection_templates()?
            .into_iter()
            .any(|template| template.revision() == &saved.template_revision)
            .then_some(())
            .ok_or(PortError::NotFound);
    };
    let original = source.operations().first().ok_or(PortError::Conflict)?;
    let LifecycleOperation::Create { create, .. } = &original.intent().request.operation else {
        return Err(PortError::Conflict);
    };
    if create.template_revision != saved.template_revision {
        return Err(PortError::Conflict);
    }
    current
        .metadata
        .artifact_binding(&create.template_revision, &create.template_digest)?;
    Ok(())
}

fn check_fork_admission(
    current: &Envelope,
    plan: &CheckpointPlan,
    placement: &crate::checkpoint::ForkPlacement,
    expected: &SessionId,
    now_ms: u64,
) -> Result<(), PortError> {
    if expected != &placement.batch.parent {
        // A managed replacement carrier must first be allocated by the
        // lifecycle reducer in a future coupled transaction.
        return Err(PortError::Conflict);
    }
    let expected_checkpoint = source(&plan.request.action).map(CheckpointId::as_str);
    if expected_checkpoint.is_some_and(|id| id != placement.batch.checkpoint.as_str()) {
        return Err(PortError::Conflict);
    }
    require_fork_carrier(current, plan, placement, now_ms)?;
    if current
        .metadata
        .branch_batches
        .as_ref()
        .is_some_and(|legacy| {
            legacy.batches().iter().any(|row| {
                let (_, batch, targets) = row.recorded_plan();
                batch.batch == placement.batch.batch
                    || placement.targets.iter().any(|target| {
                        row.names_branch(&target.sandbox)
                            || (row.reserved() != 0
                                && placement.batch.parent == batch.parent
                                && targets.iter().any(|previous| previous.port == target.port))
                    })
            })
        })
    {
        return Err(PortError::Conflict);
    }
    Ok(())
}

pub(super) fn require_fork_carrier(
    current: &Envelope,
    plan: &CheckpointPlan,
    placement: &crate::checkpoint::ForkPlacement,
    now_ms: u64,
) -> Result<(), PortError> {
    let owner = &plan.operation.owner;
    let session = &placement.batch.parent;
    let carrier = if plan.historical.is_some() {
        live_branch_incarnation(current, owner, session, now_ms, Some(placement.version))
    } else {
        live_incarnation(current, owner, session, now_ms, Some(placement.version))
    }?;
    if carrier != placement.batch.incarnation {
        return Err(PortError::Conflict);
    }
    let record = current
        .center
        .lifecycle_session(owner, session)
        .ok_or(PortError::NotFound)?;
    let origin = record
        .current_execution_origin()
        .ok_or(PortError::Conflict)?;
    let first = record.operations().first().ok_or(PortError::Conflict)?;
    let LifecycleOperation::Create { create, .. } = &first.intent().request.operation else {
        return Err(PortError::Conflict);
    };
    if origin.request.binding.node != plan.host
        || create.template_revision != plan.template_revision
        || record.current_version() != Some(placement.version)
        || placement
            .targets
            .iter()
            .any(|target| &target.sandbox == session.as_protocol_id())
    {
        return Err(PortError::Conflict);
    }
    Ok(())
}

fn require_current_restore_target(
    current: &Envelope,
    plan: &CheckpointPlan,
    now_ms: u64,
) -> Result<(), PortError> {
    let Action::Restore { expected, .. } = &plan.request.action else {
        return Err(PortError::Invalid);
    };
    let (node, revision, version) = live_target(current, &plan.operation.owner, expected, now_ms)?;
    if node != plan.host
        || revision != plan.template_revision
        || Some(version) != plan.lifecycle_version
    {
        return Err(PortError::Conflict);
    }
    if !current.center.node_is_reachable(&node, now_ms) {
        return Err(PortError::Busy);
    }
    Ok(())
}

fn live_target(
    current: &Envelope,
    owner: &TenantId,
    expected: &TargetPrecondition,
    now_ms: u64,
) -> Result<(NodeIdentity, ResourceId, u64), PortError> {
    let ledger = current
        .metadata
        .checkpoints
        .as_ref()
        .ok_or(PortError::NotFound)?;
    let execution = &expected.execution;
    let session = &execution.session;
    match &execution.target {
        TargetId::Original { session: expected } if expected == session => {}
        TargetId::Original { .. } => return Err(PortError::NotFound),
        TargetId::Branch { branch } => {
            let legacy_active = current
                .metadata
                .branch_batches
                .as_ref()
                .is_some_and(|legacy| {
                    legacy.batches().iter().any(|row| {
                        let (key, batch, _) = row.recorded_plan();
                        &key.owner == owner
                            && &batch.parent == session
                            && batch.incarnation == execution.incarnation
                            && row.target(branch).is_some()
                    })
                });
            if !legacy_active {
                return Err(PortError::NotFound);
            }
        }
    }
    let incarnation = if matches!(execution.target, TargetId::Branch { .. }) {
        live_branch_incarnation(current, owner, session, now_ms, None)?
    } else {
        live_incarnation(current, owner, session, now_ms, None)?
    };
    let generation = ledger.execution_generation(owner, execution);
    let resumed = current
        .metadata
        .branch_batches
        .as_ref()
        .and_then(|batches| batches.resumed_for_execution(owner, execution));
    let generation = resumed.map_or(generation, |route| {
        generation.max(route.execution.generation.get())
    });
    if incarnation != execution.incarnation || generation != execution.generation.get() {
        return Err(PortError::Conflict);
    }
    let record = current
        .center
        .lifecycle_session(owner, session)
        .ok_or(PortError::NotFound)?;
    let origin = record
        .current_execution_origin()
        .ok_or(PortError::Conflict)?;
    let first = record.operations().first().ok_or(PortError::Conflict)?;
    let LifecycleOperation::Create { create, .. } = &first.intent().request.operation else {
        return Err(PortError::Conflict);
    };
    current
        .metadata
        .artifact_binding(&create.template_revision, &create.template_digest)?;
    let version = record.current_version().ok_or(PortError::Conflict)?;
    if version.checked_add(execution.generation.get() - 1) != Some(expected.version) {
        return Err(PortError::Conflict);
    }
    Ok((
        origin.request.binding.node.clone(),
        create.template_revision.clone(),
        version,
    ))
}
