//! The registered production host's in-place restore calls.

use super::RegisteredHost;
use sandproof_controller_service::{
    JournalError,
    application::{
        ApplicationError, CheckpointPreparationAction, CheckpointPreparationStatus,
        CheckpointRestoreIngress, RestoreSdkAssignment, branching::BranchRelayPort,
    },
};
use sandproof_host_service::checkpoint_material::restore::{
    RegisteredRestorePlan, RestoreGuestObservation, RestoreGuestProcess, RestoreQualifiedRoute,
};
use sandproof_node::{
    NativeBranchControl, NodeHost,
    branch_recovery::{RecoveryAction, RecoveryProgress},
};
use sandproof_protocol::{
    checkpoint::{TargetId, restore::RestorePreparationReceipt},
    lifecycle::{AuthenticatedCenterContext, ContentDigest},
};
use std::path::PathBuf;

impl RegisteredHost {
    pub(super) async fn receive_checkpoint_restore(
        &self,
        call: sandproof_internal::checkpoint_restore::RestorePreparationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<RestorePreparationReceipt>, sandproof_internal::ReceiveError> {
        use sandproof_host_service::checkpoint_material::restore::RestoreGuestIdentity;
        use sandproof_internal::ReceiveError;
        use sandproof_node::branch_recovery::RecoveryPlan;
        use sandproof_protocol::checkpoint::Action;
        use std::num::NonZeroU64;

        let dispatch = &call.dispatch;
        let config = self
            .checkpoint_save
            .as_ref()
            .filter(|config| {
                config.revision == dispatch.template_revision
                    && config.isolated_validation.tenant.get().to_string()
                        == dispatch.operation.owner.as_str()
            })
            .ok_or(ReceiveError::Unavailable)?;
        let root = self
            .checkpoint_preparation
            .as_ref()
            .filter(|preparation| preparation.root == config.root)
            .ok_or(ReceiveError::Unavailable)?
            .root
            .clone();
        let Action::Restore {
            expected,
            checkpoint,
        } = &dispatch.request.action
        else {
            return Err(ReceiveError::Conflict);
        };
        // The persisted native branch record owns the initial execution.
        // A selected replacement needs its own installed route before it can
        // be used as the source of another Restore.
        if !dispatch.valid()
            || (matches!(expected.execution.target, TargetId::Branch { .. })
                && expected.execution.generation.get() != 1)
        {
            return Err(ReceiveError::Conflict);
        }
        let carrier = self
            .facade
            .lifecycle()
            .checkpoint_preparation_carrier(
                context.clone(),
                dispatch.carrier.clone(),
                dispatch.template_revision.clone(),
                config.isolated_validation.descriptor_digest,
            )
            .await
            .map_err(restore_receive_error)?;
        let (operation, candidate) = call.guest_ids().ok_or(ReceiveError::Conflict)?;
        let runtime = NodeHost::checkpoint_runtime_id(&self.native_namespace, carrier.vm());
        let progress = RecoveryProgress::new(RecoveryPlan {
            key: dispatch.operation.clone(),
            node: dispatch.carrier.node.clone(),
            source: expected.clone(),
            checkpoint: checkpoint.clone(),
            candidate_generation: dispatch.candidate.generation,
        })
        .map_err(|_| ReceiveError::Conflict)?;
        let original = RegisteredRestorePlan::new(
            dispatch,
            &progress,
            &RestoreGuestIdentity {
                operation,
                candidate,
                runtime: runtime
                    .as_str()
                    .try_into()
                    .map_err(|_| ReceiveError::Conflict)?,
                runtime_generation: NonZeroU64::new(carrier.generation())
                    .ok_or(ReceiveError::Conflict)?,
                scope: config.scope.clone(),
                material_budget: config.max_bytes,
            },
        )
        .map_err(|_| ReceiveError::Conflict)?;
        Box::pin(self.drive_restore_preparation(context, root, original, &progress, call.action))
            .await
    }

    async fn drive_restore_preparation(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        progress: &RecoveryProgress,
        requested: sandproof_internal::checkpoint_restore::RestorePreparationAction,
    ) -> Result<Option<RestorePreparationReceipt>, sandproof_internal::ReceiveError> {
        use sandproof_host_service::checkpoint_material::restore::RestoreGuestEffect;
        use sandproof_internal::{ReceiveError, checkpoint_restore::RestorePreparationAction};

        let prior = self
            .checkpoint_preparation(
                context.clone(),
                root.clone(),
                original.preparation().clone(),
                CheckpointPreparationAction::Read,
                |_, _, _| Err(JournalError::UnresolvedAction),
            )
            .await
            .map_err(restore_receive_error)?;
        if requested == RestorePreparationAction::Read
            || matches!(prior, CheckpointPreparationStatus::Prepared(_))
        {
            return original.receipt(prior).map_err(|_| ReceiveError::Conflict);
        }
        let action = match (requested, prior) {
            (RestorePreparationAction::Prepare, CheckpointPreparationStatus::Absent) => {
                CheckpointPreparationAction::Prepare
            }
            (_, CheckpointPreparationStatus::Unknown(_)) => CheckpointPreparationAction::Observe,
            _ => return Ok(None),
        };
        let source = self
            .checkpoint_restore_source(context.clone(), root.clone(), original.clone())
            .await
            .map_err(restore_receive_error)?
            .ok_or(ReceiveError::Unavailable)?;
        let close = confirmed_position(progress, RecoveryAction::VerifyAndReserve)?;
        let initial = action == CheckpointPreparationAction::Prepare;
        if initial {
            self.checkpoint_restore_close_ingress(
                context.clone(),
                root.clone(),
                original.clone(),
                close.clone(),
                source,
                false,
            )
            .await
            .map_err(restore_receive_error)?;
        }
        // Observations never establish the first fence or send Freeze. The
        // drained ingress guard independently checks the exact durable host
        // reservation, gate, and relay census on both paths.
        let freeze = confirmed_position(&close, RecoveryAction::CloseRoutes)?;
        let frozen = self
            .checkpoint_restore_effect(
                context.clone(),
                root.clone(),
                original.clone(),
                freeze.clone(),
                source,
                !initial,
            )
            .await
            .map_err(restore_receive_error)?;
        if !frozen.is_some_and(|evidence| evidence.effect == RestoreGuestEffect::SourceFrozen) {
            return Err(ReceiveError::Unavailable);
        }
        let prepare = confirmed_position(&freeze, RecoveryAction::DrainAndFreezeSource)?;
        self.checkpoint_restore_prepare(context, root, original, prepare, action)
            .await
            .map_err(restore_receive_error)
    }
}

fn restore_receive_error(error: ApplicationError) -> sandproof_internal::ReceiveError {
    use sandproof_internal::ReceiveError;
    match error {
        ApplicationError::Conflict | ApplicationError::Invalid | ApplicationError::NotFound => {
            ReceiveError::Conflict
        }
        ApplicationError::QuotaExceeded => ReceiveError::Capacity,
        _ => ReceiveError::Unavailable,
    }
}

fn confirmed_position(
    progress: &RecoveryProgress,
    action: RecoveryAction,
) -> Result<RecoveryProgress, sandproof_internal::ReceiveError> {
    use sandproof_node::branch_recovery::{ActionOutcome, RecoveryReceipt};
    progress
        .with_receipt(&RecoveryReceipt {
            expected: progress.clone(),
            action,
            outcome: ActionOutcome::Confirmed,
        })
        .map_err(|_| sandproof_internal::ReceiveError::Conflict)
}

impl RegisteredHost {
    /// Start, observe or read the original preparation. Only confirmed
    /// `SQLite` evidence is projected to the center's prepared receipt.
    pub(crate) async fn checkpoint_restore_prepare(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        progress: RecoveryProgress,
        action: CheckpointPreparationAction,
    ) -> Result<Option<RestorePreparationReceipt>, ApplicationError> {
        original
            .require_preparation(&progress)
            .map_err(|_| ApplicationError::Conflict)?;
        let callback_plan = original.clone();
        let confirmed = self
            .checkpoint_preparation(
                context,
                root,
                original.preparation().clone(),
                action,
                move |mut guest, generation, io| {
                    callback_plan.prepare_io(&progress, generation, io, &mut guest)
                },
            )
            .await?;
        original
            .receipt(confirmed)
            .map_err(|_| ApplicationError::OutcomeUnknown)
    }

    /// Read C from the original VM under its helper gate.
    pub(crate) async fn checkpoint_restore_source(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
    ) -> Result<Option<RestoreGuestProcess>, ApplicationError> {
        self.restore_control(
            context,
            root,
            original,
            CheckpointRestoreIngress::Read,
            |plan, mut guest, _, _, _| plan.guest().observe_source(&mut guest),
        )
        .await
    }

    /// Reserve coexistence and close only the original ingress. A busy drain
    /// can be observed later under the same key before issuing the first freeze.
    pub(crate) async fn checkpoint_restore_close_ingress(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        progress: RecoveryProgress,
        source: RestoreGuestProcess,
        observe_only: bool,
    ) -> Result<(), ApplicationError> {
        if original.guest().recovery_plan() != progress.plan()
            || progress.next_action() != Some(RecoveryAction::CloseRoutes)
        {
            return Err(ApplicationError::Conflict);
        }
        let plan = original.clone();
        let ingress =
            CheckpointRestoreIngress::Close(Box::new(move |mut guest, credential, port| {
                if !observe_only
                    && !plan
                        .guest()
                        .bind_registered_source_credential(credential, port, &mut guest)?
                {
                    return Ok(None);
                }
                plan.guest()
                    .reserve_coexistence(source, observe_only, &mut guest)
            }));
        self.restore_control(context, root, original, ingress, |_, _, _, _, _| Ok(()))
            .await
    }

    /// Discard B only in the confirmed `KeepSource` phase. Exact guest discard
    /// may still be unknown. Local material closure remains a separate action.
    #[expect(dead_code, reason = "called by the dedicated restore phase driver")]
    pub(crate) async fn checkpoint_restore_discard(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        progress: RecoveryProgress,
    ) -> Result<bool, ApplicationError> {
        self.restore_control(
            context,
            root,
            original,
            CheckpointRestoreIngress::KeepSource,
            move |plan, mut guest, _, _, _| plan.guest().discard(&progress, &mut guest),
        )
        .await
    }

    /// Apply a physical phase or observe a lost reply through the VMM gate.
    /// Route publication, data-plane drain and capacity settlement require
    /// their independent original receipts.
    pub(crate) async fn checkpoint_restore_effect(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        progress: RecoveryProgress,
        source: RestoreGuestProcess,
        observe_only: bool,
    ) -> Result<Option<RestoreGuestObservation>, ApplicationError> {
        let ingress = match progress.next_action() {
            Some(RecoveryAction::ActivateCandidate) if !observe_only => {
                return Err(ApplicationError::Conflict);
            }
            Some(RecoveryAction::ActivateCandidate | RecoveryAction::RetireSource) => {
                CheckpointRestoreIngress::SelectedSdk(None)
            }
            Some(RecoveryAction::ContinueSource) => CheckpointRestoreIngress::KeepSource,
            _ => CheckpointRestoreIngress::Drained,
        };
        self.restore_control(
            context,
            root,
            original,
            ingress,
            move |plan, mut guest, local, assignment, _| {
                let prepared = if matches!(
                    progress.next_action(),
                    Some(RecoveryAction::ActivateCandidate | RecoveryAction::RetireSource)
                ) {
                    if assignment.is_none() {
                        return Ok(None);
                    }
                    Some(prepared_digest(local)?)
                } else {
                    None
                };
                plan.guest().drive_registered_effect(
                    &progress,
                    source,
                    prepared,
                    assignment,
                    observe_only,
                    &mut guest,
                )
            },
        )
        .await
    }

    /// Install the SDK route owned by the already confirmed Redis selection.
    /// The supplied port is the original protected allocation and must come
    /// from the Restore-only range assigned by the product caller.
    #[expect(dead_code, reason = "called by the dedicated restore selection driver")]
    pub(crate) async fn checkpoint_restore_activate_selected(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        progress: RecoveryProgress,
        source: RestoreGuestProcess,
        port: BranchRelayPort,
    ) -> Result<Option<RestoreGuestObservation>, ApplicationError> {
        if original.guest().recovery_plan() != progress.plan()
            || progress.next_action() != Some(RecoveryAction::ActivateCandidate)
        {
            return Err(ApplicationError::Conflict);
        }
        self.restore_control(
            context,
            root,
            original,
            CheckpointRestoreIngress::SelectedSdk(Some(port)),
            move |plan, mut guest, local, assignment, _| {
                plan.guest().drive_registered_effect(
                    &progress,
                    source,
                    Some(prepared_digest(local)?),
                    assignment,
                    false,
                    &mut guest,
                )
            },
        )
        .await
    }

    /// Verify the selected worker and exact application endpoint after the
    /// center's confirmed decision. A qualified C reopens only its own native
    /// ingress. B qualification keeps C fenced; it grants no public route.
    #[expect(dead_code, reason = "called by the dedicated restore phase driver")]
    pub(crate) async fn checkpoint_restore_route_qualification(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        active: RecoveryProgress,
        source: RestoreGuestProcess,
    ) -> Result<Option<RestoreQualifiedRoute>, ApplicationError> {
        let (action, selection_effect) = match active.next_action() {
            Some(action @ RecoveryAction::ContinueSource) => (action, false),
            Some(action @ RecoveryAction::ActivateCandidate) => (action, true),
            _ => return Err(ApplicationError::Conflict),
        };
        let ingress = if selection_effect {
            CheckpointRestoreIngress::SelectedSdk(None)
        } else {
            CheckpointRestoreIngress::ReopenSource
        };
        self.restore_control(
            context,
            root,
            original,
            ingress,
            move |plan, mut guest, local, assignment, source_port| {
                use sandproof_host_service::checkpoint_material::restore::RestoreGuestEffect;
                use sandproof_node::branch_recovery::{ActionOutcome, RecoveryReceipt};

                if selection_effect && assignment.is_none() {
                    return Ok(None);
                }
                let prepared = selection_effect
                    .then(|| prepared_digest(local))
                    .transpose()?;
                let Some(effect) = plan.guest().drive_registered_effect(
                    &active, source, prepared, assignment, true, &mut guest,
                )?
                else {
                    return if selection_effect {
                        Ok(None)
                    } else {
                        Err(JournalError::UnresolvedAction)
                    };
                };
                let process = match effect.effect {
                    RestoreGuestEffect::SourceContinuing => source,
                    RestoreGuestEffect::CandidateActive(candidate) => candidate,
                    _ => return Err(JournalError::InvalidHostEvidence),
                };
                let ready = active
                    .with_receipt(&RecoveryReceipt {
                        expected: active.clone(),
                        action,
                        outcome: ActionOutcome::Confirmed,
                    })
                    .map_err(|_| JournalError::Conflict)?;
                let route = plan
                    .guest()
                    .observe_ready_route(&ready, process, &mut guest)?;
                if let (Some(route), Some(assignment)) = (&route, assignment)
                    && route.port != assignment.port().nonzero()
                {
                    return Err(JournalError::InvalidHostEvidence);
                }
                if !selection_effect {
                    let route = route.as_ref().ok_or(JournalError::UnresolvedAction)?;
                    if source_port.is_some_and(|port| route.port != port.nonzero()) {
                        return Err(JournalError::InvalidHostEvidence);
                    }
                }
                Ok(route)
            },
        )
        .await
    }

    async fn restore_control<T: Send + 'static>(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        ingress: CheckpointRestoreIngress<NativeBranchControl>,
        apply: impl FnOnce(
            RegisteredRestorePlan,
            &NativeBranchControl,
            CheckpointPreparationStatus,
            Option<&RestoreSdkAssignment>,
            Option<BranchRelayPort>,
        ) -> Result<T, JournalError>
        + Send
        + 'static,
    ) -> Result<T, ApplicationError> {
        let runtime = original.preparation().runtime_id.clone();
        if original.preparation().reader.node != self.node {
            return Err(ApplicationError::Conflict);
        }
        self.facade
            .lifecycle()
            .with_checkpoint_restore_control(
                context,
                root,
                original.preparation().clone(),
                ingress,
                move |host: &NodeHost, carrier, source| {
                    let driver = host.checkpoint_candidate_control(carrier, source)?;
                    if driver.runtime_id() != runtime.as_str() {
                        return Err(ApplicationError::Conflict);
                    }
                    Ok(driver)
                },
                move |guest, status, assignment, source_port| {
                    apply(original, guest, status, assignment, source_port)
                },
            )
            .await
    }
}

fn prepared_digest(local: CheckpointPreparationStatus) -> Result<ContentDigest, JournalError> {
    let CheckpointPreparationStatus::Prepared(evidence) = local else {
        return Err(JournalError::UnresolvedAction);
    };
    let [digest] = evidence.as_slice() else {
        return Err(JournalError::InvalidHostEvidence);
    };
    Ok(*digest)
}
