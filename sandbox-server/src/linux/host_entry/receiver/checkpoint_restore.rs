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
    RegisteredRestorePlan, RestoreGuestEffect, RestoreGuestObservation, RestoreGuestProcess,
    RestoreGuestTransport, RestoreQualifiedRoute,
};
use sandproof_internal::{
    ReceiveError,
    checkpoint_restore::{
        RestorePhaseAction, RestorePhaseCall, RestorePhaseReceipt, RestorePhaseStatus,
        RestorePreparationCall,
    },
};
use sandproof_node::{
    NativeBranchControl, NodeHost,
    branch_recovery::{
        ActionOutcome, RecoveryAction, RecoveryProgress, RecoveryReceipt, Selection,
    },
};
use sandproof_protocol::{
    checkpoint::{TargetId, restore::RestorePreparationReceipt},
    lifecycle::{AuthenticatedCenterContext, ContentDigest},
};
use std::path::PathBuf;

impl RegisteredHost {
    pub(super) async fn receive_checkpoint_restore(
        &self,
        call: RestorePreparationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<RestorePreparationReceipt>, sandproof_internal::ReceiveError> {
        let (root, original, progress) = self.registered_restore_plan(&call, &context).await?;
        Box::pin(self.drive_restore_preparation(context, root, original, progress, call.action)).await
    }

    async fn drive_restore_preparation(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        progress: RecoveryProgress,
        requested: sandproof_internal::checkpoint_restore::RestorePreparationAction,
    ) -> Result<Option<RestorePreparationReceipt>, ReceiveError> {
        use sandproof_internal::checkpoint_restore::RestorePreparationAction;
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
        let freeze = confirmed_position(close, RecoveryAction::CloseRoutes)?;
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
        let prepare = confirmed_position(freeze, RecoveryAction::DrainAndFreezeSource)?;
        self.checkpoint_restore_prepare(context, root, original, prepare, action)
            .await
            .map_err(restore_receive_error)
    }

    async fn registered_restore_plan(
        &self,
        call: &RestorePreparationCall,
        context: &AuthenticatedCenterContext,
    ) -> Result<(PathBuf, RegisteredRestorePlan, RecoveryProgress), ReceiveError> {
        use sandproof_host_service::checkpoint_material::restore::RestoreGuestIdentity;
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
        Ok((root, original, progress))
    }

    pub(super) async fn receive_checkpoint_restore_phase(
        &self,
        call: RestorePhaseCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<RestorePhaseReceipt>, ReceiveError> {
        use sandproof_internal::checkpoint_restore::RestorePreparationAction;

        let original_call = RestorePreparationCall {
            dispatch: call.dispatch.clone(),
            action: RestorePreparationAction::Read,
        };
        let (root, original, progress) = self
            .registered_restore_plan(&original_call, &context)
            .await?;
        let progress = selected_position(progress)?;
        let prepared = call.action.prepared();
        let port = match call.action {
            RestorePhaseAction::ActivateSelected { port, .. } => {
                Some(BranchRelayPort::new(port.get()).ok_or(ReceiveError::Conflict)?)
            }
            _ => None,
        };
        let action = call.action;
        let result = self
            .restore_control(
                context,
                root,
                original,
                CheckpointRestoreIngress::SelectedSdk { prepared, port },
                move |plan, mut guest, _, assignment, _| {
                    let Some(assignment) = assignment else {
                        return Ok(None);
                    };
                    match action {
                        RestorePhaseAction::RetireSource {
                            port,
                            activation,
                            observe_only,
                            ..
                        } => {
                            if port != assignment.port().nonzero() {
                                return Err(JournalError::Conflict);
                            }
                            retire_registered_source(
                                plan.guest(),
                                progress,
                                assignment,
                                prepared,
                                activation,
                                observe_only,
                                &mut guest,
                            )
                        }
                        RestorePhaseAction::ActivateSelected { .. }
                        | RestorePhaseAction::ObserveSelected { .. } => {
                            observe_registered_selection(
                                plan.guest(),
                                progress,
                                assignment,
                                prepared,
                                matches!(action, RestorePhaseAction::ActivateSelected { .. }),
                                &mut guest,
                            )
                        }
                    }
                },
            )
            .await
            .map_err(restore_receive_error)?;
        Ok(result.map(|status| RestorePhaseReceipt {
            dispatch: call.dispatch,
            status,
        }))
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
    progress: RecoveryProgress,
    action: RecoveryAction,
) -> Result<RecoveryProgress, sandproof_internal::ReceiveError> {
    recovery_position(progress, action, ActionOutcome::Confirmed)
        .map_err(|_| ReceiveError::Conflict)
}

fn recovery_position(
    progress: RecoveryProgress,
    action: RecoveryAction,
    outcome: ActionOutcome,
) -> Result<RecoveryProgress, JournalError> {
    progress
        .with_receipt(&RecoveryReceipt {
            expected: progress.clone(),
            action,
            outcome,
        })
        .map_err(|_| JournalError::Conflict)
}

fn selected_position(mut progress: RecoveryProgress) -> Result<RecoveryProgress, ReceiveError> {
    // The receiver rechecks both the exact durable Prepared row and the
    // original drained native gate before consuming this confirmed choice.
    for action in [
        RecoveryAction::VerifyAndReserve,
        RecoveryAction::CloseRoutes,
        RecoveryAction::DrainAndFreezeSource,
        RecoveryAction::PrepareCandidate,
    ] {
        progress = confirmed_position(progress, action)?;
    }
    let progress = recovery_position(
        progress,
        RecoveryAction::ResolveSelection {
            prefer: Selection::Candidate,
        },
        ActionOutcome::Decided(Selection::Candidate),
    )
    .map_err(|_| ReceiveError::Conflict)?;
    confirmed_position(progress, RecoveryAction::FenceSource)
}

fn observe_registered_selection(
    plan: &sandproof_host_service::checkpoint_material::restore::RestoreGuestPlan,
    progress: RecoveryProgress,
    assignment: &RestoreSdkAssignment,
    prepared: ContentDigest,
    apply: bool,
    guest: &mut impl RestoreGuestTransport,
) -> Result<Option<RestorePhaseStatus>, JournalError> {
    let Some(source) = plan.observe_source(guest)? else {
        return Ok(None);
    };
    let mut active = plan.drive_registered_effect(
        &progress,
        source,
        Some(prepared),
        Some(assignment),
        true,
        guest,
    )?;
    if active.is_none() && apply {
        active = plan.drive_registered_effect(
            &progress,
            source,
            Some(prepared),
            Some(assignment),
            false,
            guest,
        )?;
    }
    let Some(RestoreGuestObservation {
        effect: RestoreGuestEffect::CandidateActive(candidate),
        ..
    }) = active
    else {
        return Ok(None);
    };
    let ready = recovery_position(
        progress,
        RecoveryAction::ActivateCandidate,
        ActionOutcome::Confirmed,
    )?;
    let Some(route) = plan.observe_ready_route(&ready, candidate, guest)? else {
        return Ok(None);
    };
    if route.port != assignment.port().nonzero() {
        return Err(JournalError::InvalidHostEvidence);
    }
    Ok(Some(RestorePhaseStatus::CandidateReady {
        prepared,
        port: route.port,
        activation: route.evidence,
    }))
}

fn retire_registered_source(
    plan: &sandproof_host_service::checkpoint_material::restore::RestoreGuestPlan,
    progress: RecoveryProgress,
    assignment: &RestoreSdkAssignment,
    prepared: ContentDigest,
    activation: ContentDigest,
    observe_only: bool,
    guest: &mut impl RestoreGuestTransport,
) -> Result<Option<RestorePhaseStatus>, JournalError> {
    let Some((source, candidate)) = plan.observe_retirement_pair(prepared, guest)? else {
        return Ok(None);
    };
    let ready = recovery_position(
        progress,
        RecoveryAction::ActivateCandidate,
        ActionOutcome::Confirmed,
    )?;
    let Some(route) = plan.observe_ready_route(&ready, candidate, guest)? else {
        return Ok(None);
    };
    if route.port != assignment.port().nonzero() || route.evidence != activation {
        return Err(JournalError::ConflictingReceipt);
    }
    let published = recovery_position(
        ready.clone(),
        RecoveryAction::PublishCandidate,
        ActionOutcome::Confirmed,
    )?;
    let retired =
        plan.retire_registered_source(&published, source, prepared, observe_only, guest)?;
    let Some(evidence) = retired else {
        return Ok(None);
    };
    if plan.observe_ready_route(&ready, candidate, guest)?.as_ref() != Some(&route) {
        return Ok(None);
    }
    Ok(Some(RestorePhaseStatus::SourceRetired {
        prepared,
        port: route.port,
        activation,
        evidence,
    }))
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
            Some(RecoveryAction::DrainAndFreezeSource) => CheckpointRestoreIngress::Drained,
            Some(RecoveryAction::ContinueSource) => CheckpointRestoreIngress::KeepSource,
            _ => return Err(ApplicationError::Conflict),
        };
        self.restore_control(
            context,
            root,
            original,
            ingress,
            move |plan, mut guest, _, _, _| {
                plan.guest().drive_registered_effect(
                    &progress,
                    source,
                    None,
                    None,
                    observe_only,
                    &mut guest,
                )
            },
        )
        .await
    }

    /// Reopen C only after the confirmed KeepSource decision and exact listener proof.
    #[expect(dead_code, reason = "called by the KeepSource phase driver")]
    pub(crate) async fn checkpoint_restore_route_qualification(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        active: RecoveryProgress,
        source: RestoreGuestProcess,
    ) -> Result<Option<RestoreQualifiedRoute>, ApplicationError> {
        if active.next_action() != Some(RecoveryAction::ContinueSource) {
            return Err(ApplicationError::Conflict);
        }
        self.restore_control(
            context,
            root,
            original,
            CheckpointRestoreIngress::ReopenSource,
            move |plan, mut guest, _, _, source_port| {
                let effect = plan
                    .guest()
                    .drive_registered_effect(&active, source, None, None, true, &mut guest)?;
                if !effect.is_some_and(|value| value.effect == RestoreGuestEffect::SourceContinuing)
                {
                    return Err(JournalError::UnresolvedAction);
                }
                let ready = recovery_position(
                    active,
                    RecoveryAction::ContinueSource,
                    ActionOutcome::Confirmed,
                )?;
                let route = plan
                    .guest()
                    .observe_ready_route(&ready, source, &mut guest)?
                    .ok_or(JournalError::UnresolvedAction)?;
                if source_port.is_some_and(|port| route.port != port.nonzero()) {
                    return Err(JournalError::InvalidHostEvidence);
                }
                Ok(Some(route))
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
