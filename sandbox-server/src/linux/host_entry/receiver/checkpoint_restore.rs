//! The registered production host's in-place restore calls.

mod freeze_stage;
pub(in crate::linux::host_entry) use freeze_stage::start as start_restore_freeze_evidence;

use super::RegisteredHost;
use sandproof_controller_service::{
    JournalError,
    application::{
        ApplicationError, CheckpointPreparationAction, CheckpointPreparationStatus,
        CheckpointRestoreControlEvidence, CheckpointRestoreIngress, RestoreSdkAssignment,
        branching::BranchRelayPort,
    },
};
use sandproof_host_service::checkpoint_material::restore::{
    RegisteredRestorePlan, RestoreGuestEffect, RestoreGuestObservation, RestoreGuestProcess,
    RestoreGuestTransport,
};
use sandproof_internal::{
    ReceiveError,
    checkpoint_restore::{
        RestoreActivationAction, RestoreActivationCall, RestorePhaseAction, RestorePhaseCall,
        RestorePhaseReceipt, RestorePhaseStatus, RestorePreparationCall,
    },
};
use sandproof_node::{
    NativeBranchControl, NodeHost,
    branch_recovery::{
        ActionOutcome, RecoveryAction, RecoveryProgress, RecoveryReceipt, Selection,
    },
};
use sandproof_protocol::{
    checkpoint::restore::{
        RestoreActivationReceipt, RestorePreparationReceipt, RestoreRouteIdentity,
    },
    lifecycle::{AuthenticatedCenterContext, ContentDigest},
};
use std::path::PathBuf;

// Registration checks this revision and its protected descriptor against the
// original accepted Create before this control path can run.
fn supports_freeze_if_unstarted(revision: &str) -> bool {
    matches!(
        revision,
        "stable-memcg-session-fenced-resume-v1"
            | "stable-memcg-session-fenced-resume-v2"
            | "stable-memcg-session-fenced-resume-v3"
            | freeze_stage::REVISION
    )
}

#[derive(Clone, Copy)]
enum FreezeDispatch {
    Initial,
    Resume,
    Observe,
}

impl FreezeDispatch {
    fn may_read_admission_refusal(self, error: ApplicationError) -> bool {
        matches!(
            (self, error),
            (Self::Initial, ApplicationError::QuotaExceeded)
                | (Self::Resume, ApplicationError::NotFound)
        )
    }
}

impl RegisteredHost {
    pub(super) async fn receive_checkpoint_restore(
        &self,
        call: RestorePreparationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<RestorePreparationReceipt>, sandproof_internal::ReceiveError> {
        use sandproof_internal::checkpoint_restore::RestorePreparationAction;
        if let RestorePreparationAction::FinishFencedAfterTerminal { terminal } = &call.action {
            return self
                .finish_restore_fenced_reader(&call, context, terminal)
                .await;
        }
        if let RestorePreparationAction::FinishDispatchedAfterTerminal {
            terminal,
            expected_prepared,
        } = &call.action
        {
            return self
                .finish_dispatched_restore_reader(&call, context, terminal, *expected_prepared)
                .await;
        }
        if call.action == RestorePreparationAction::ObserveEndedBeforePrepare {
            let (root, _) = self.restore_registration(&call.dispatch)?;
            let terminal = self
                .facade
                .lifecycle()
                .restore_ended_before_prepare(context, root, call.dispatch.clone())
                .await
                .map_err(restore_receive_error)?;
            return Ok(terminal.map(|terminal| RestorePreparationReceipt {
                dispatch: call.dispatch,
                status: sandproof_protocol::checkpoint::restore::RestorePreparationStatus::EndedBeforePrepare {
                    terminal: Box::new(terminal),
                },
            }));
        }
        let (root, original, progress) =
            self.registered_restore_plan(&call, &context, false).await?;
        Box::pin(self.drive_restore_preparation(context, root, original, progress, call.action))
            .await
    }

    async fn finish_restore_fenced_reader(
        &self,
        call: &RestorePreparationCall,
        context: AuthenticatedCenterContext,
        terminal: &sandproof_protocol::lifecycle::TerminalLifecycleObservation,
    ) -> Result<Option<RestorePreparationReceipt>, ReceiveError> {
        let (root, _) = self.restore_registration(&call.dispatch)?;
        let original_call = call.clone();
        let settled = self
            .facade
            .lifecycle()
            .finish_fenced_restore_after_terminal(
                context,
                root,
                call.dispatch.clone(),
                terminal.clone(),
                move |input| project_terminal_restore(&original_call, input),
            )
            .await
            .map_err(restore_receive_error)?;
        settled.map(|proof| {
            let reader = proof.reader.digest().map_err(|_| ReceiveError::Unavailable)?;
            Ok(RestorePreparationReceipt {
                dispatch: call.dispatch.clone(),
                status: sandproof_protocol::checkpoint::restore::RestorePreparationStatus::EndedFencedBeforePrepare {
                    terminal: Box::new(proof.terminal),
                    reader,
                    evidence: proof.evidence,
                },
            })
        }).transpose()
    }

    async fn finish_dispatched_restore_reader(
        &self,
        call: &RestorePreparationCall,
        context: AuthenticatedCenterContext,
        terminal: &sandproof_protocol::lifecycle::TerminalLifecycleObservation,
        expected_prepared: Option<ContentDigest>,
    ) -> Result<Option<RestorePreparationReceipt>, ReceiveError> {
        let (root, _) = self.restore_registration(&call.dispatch)?;
        let original_call = call.clone();
        let settled = self
            .facade
            .lifecycle()
            .finish_dispatched_restore_after_terminal(
                context,
                root,
                call.dispatch.clone(),
                (terminal.clone(), expected_prepared),
                move |input| project_terminal_restore(&original_call, input),
            )
            .await
            .map_err(restore_receive_error)?;
        settled.map(|proof| {
            let reader = proof.settlement.reader.digest().map_err(|_| ReceiveError::Unavailable)?;
            Ok(RestorePreparationReceipt {
                dispatch: call.dispatch.clone(),
                status: sandproof_protocol::checkpoint::restore::RestorePreparationStatus::EndedDispatchedAfterTerminal {
                    terminal: Box::new(proof.settlement.terminal),
                    prepared: proof.prepared,
                    reader,
                    evidence: proof.settlement.evidence,
                },
            })
        }).transpose()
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
            || matches!(
                prior,
                CheckpointPreparationStatus::Prepared(_)
                    | CheckpointPreparationStatus::RestoreRefused(_)
            )
        {
            return original.receipt(prior).map_err(|_| ReceiveError::Conflict);
        }
        let (freeze_dispatch, action) = match (requested, prior) {
            (RestorePreparationAction::Prepare, CheckpointPreparationStatus::Absent) => (
                FreezeDispatch::Initial,
                CheckpointPreparationAction::Prepare,
            ),
            (RestorePreparationAction::Observe, CheckpointPreparationStatus::Absent) => {
                (FreezeDispatch::Resume, CheckpointPreparationAction::Prepare)
            }
            (_, CheckpointPreparationStatus::Unknown(_)) => (
                FreezeDispatch::Observe,
                CheckpointPreparationAction::Observe,
            ),
            _ => return Ok(None),
        };
        let close = confirmed_position(&progress, RecoveryAction::VerifyAndReserve)?;
        if matches!(freeze_dispatch, FreezeDispatch::Initial) {
            let result = Box::pin(self.start_restore_ingress(
                context.clone(),
                root.clone(),
                original.clone(),
                close.clone(),
            ))
            .await;
            if result
                .as_ref()
                .is_err_and(|error| freeze_dispatch.may_read_admission_refusal(*error))
            {
                return Box::pin(
                    self.observe_restore_admission_refusal(context, root, original, None),
                )
                .await;
            }
            result.map_err(restore_receive_error)?;
        }
        let freeze = confirmed_position(&close, RecoveryAction::CloseRoutes)?;
        let result = Box::pin(self.checkpoint_restore_effect(
            context.clone(),
            root.clone(),
            original.clone(),
            freeze.clone(),
            freeze_dispatch,
        ))
        .await;
        if result
            .as_ref()
            .is_err_and(|error| freeze_dispatch.may_read_admission_refusal(*error))
        {
            let legacy_budget = self.checkpoint_save.as_ref().map(|config| config.max_bytes);
            return Box::pin(self.observe_restore_admission_refusal(
                context,
                root,
                original,
                legacy_budget,
            ))
            .await;
        }
        let frozen = result.map_err(restore_receive_error)?;
        if matches!(freeze_dispatch, FreezeDispatch::Resume)
            && !supports_freeze_if_unstarted(original.template_revision().as_str())
        {
            return Ok(None);
        }
        if !frozen.is_some_and(|evidence| evidence.effect == RestoreGuestEffect::SourceFrozen) {
            return Err(ReceiveError::Unavailable);
        }
        let prepare = confirmed_position(&freeze, RecoveryAction::DrainAndFreezeSource)?;
        Box::pin(self.checkpoint_restore_prepare(context, root, original, prepare, action))
            .await
            .map_err(restore_receive_error)
    }

    async fn observe_restore_admission_refusal(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        legacy_budget: Option<std::num::NonZeroU64>,
    ) -> Result<Option<RestorePreparationReceipt>, ReceiveError> {
        let evidence = self
            .restore_control(
                context,
                root,
                original.clone(),
                CheckpointRestoreIngress::ObserveAdmissionRefusal,
                move |plan, mut guest, _, _, _, _| {
                    let Some(source) = plan.guest().observe_source(&mut guest)? else {
                        return Ok(None);
                    };
                    plan.guest()
                        .observe_coexistence_refusal(source, legacy_budget, &mut guest)
                },
            )
            .await
            .map_err(restore_receive_error)?;
        Ok(evidence.map(|evidence| original.admission_refusal_receipt(evidence)))
    }

    fn restore_registration(
        &self,
        dispatch: &sandproof_protocol::checkpoint::restore::RestoreDispatch,
    ) -> Result<(PathBuf, ContentDigest), ReceiveError> {
        let config = self
            .checkpoint_save
            .as_ref()
            .filter(|config| {
                config.isolated_validation.tenant.get().to_string()
                    == dispatch.operation.owner.as_str()
            })
            .ok_or(ReceiveError::Unavailable)?;
        let preparation = self
            .checkpoint_preparation
            .as_ref()
            .filter(|preparation| preparation.root == config.root)
            .ok_or(ReceiveError::Unavailable)?;
        let root = preparation.root.clone();
        let descriptor = preparation
            .readers
            .iter()
            .find(|reader| reader.revision == dispatch.template_revision)
            .map(|reader| reader.descriptor)
            .or_else(|| {
                (preparation.readers.is_empty() && config.revision == dispatch.template_revision)
                    .then_some(config.isolated_validation.descriptor_digest)
            })
            .ok_or(ReceiveError::Unavailable)?;
        Ok((root, descriptor))
    }

    async fn registered_restore_plan(
        &self,
        call: &RestorePreparationCall,
        context: &AuthenticatedCenterContext,
        retiring: bool,
    ) -> Result<(PathBuf, RegisteredRestorePlan, RecoveryProgress), ReceiveError> {
        use sandproof_protocol::checkpoint::Action;
        use std::num::NonZeroU64;

        let dispatch = &call.dispatch;
        let (root, descriptor) = self.restore_registration(dispatch)?;
        let Action::Restore { checkpoint, .. } = &dispatch.request.action else {
            return Err(ReceiveError::Conflict);
        };
        // A replacement must carry the exact previously published route.
        // The controller resolves its installed listener and retirement under
        // the original VM gate before any request can reach the guest.
        if !dispatch.valid() {
            return Err(ReceiveError::Conflict);
        }
        let lifecycle = self.facade.lifecycle();
        let carrier = if retiring {
            lifecycle
                .checkpoint_retirement_carrier(
                    context.clone(),
                    dispatch.carrier.clone(),
                    dispatch.template_revision.clone(),
                    descriptor,
                )
                .await
        } else {
            lifecycle
                .checkpoint_preparation_carrier(
                    context.clone(),
                    dispatch.carrier.clone(),
                    dispatch.template_revision.clone(),
                    descriptor,
                )
                .await
        }
        .map_err(restore_receive_error)?;
        let (scope, material_budget) = self
            .facade
            .lifecycle()
            .checkpoint_restore_material_bounds(
                context.clone(),
                root.clone(),
                sandproof_controller_service::CheckpointMaterialWork {
                    operation: dispatch.operation.clone(),
                    node: dispatch.carrier.node.clone(),
                    material: sandproof_controller_service::CheckpointMaterialBinding {
                        checkpoint: checkpoint
                            .as_str()
                            .try_into()
                            .map_err(|_| ReceiveError::Conflict)?,
                        manifest: dispatch.manifest,
                        adoption: dispatch.adoption,
                    },
                    destination: Some(dispatch.carrier.clone()),
                },
                dispatch.template_revision.clone(),
            )
            .await
            .map_err(restore_receive_error)?;
        let runtime = NodeHost::checkpoint_runtime_id(&self.native_namespace, carrier.vm());
        let (original, progress) = project_restore_plan(
            call,
            runtime
                .as_str()
                .try_into()
                .map_err(|_| ReceiveError::Conflict)?,
            NonZeroU64::new(carrier.generation()).ok_or(ReceiveError::Conflict)?,
            scope,
            material_budget,
        )
        .map_err(|_| ReceiveError::Conflict)?;
        Ok((root, original, progress))
    }

    pub(super) async fn receive_checkpoint_restore_activation(
        &self,
        call: RestoreActivationCall,
        context: AuthenticatedCenterContext,
    ) -> Result<Option<RestoreActivationReceipt>, ReceiveError> {
        use sandproof_internal::checkpoint_restore::RestorePreparationAction;

        let permit = call.permit;
        let port = BranchRelayPort::new(permit.port.get()).ok_or(ReceiveError::Conflict)?;
        let original_call = RestorePreparationCall {
            dispatch: permit.dispatch.clone(),
            action: RestorePreparationAction::Read,
        };
        let (root, original, progress) = self
            .registered_restore_plan(&original_call, &context, false)
            .await?;
        let progress = selected_position(progress)?;
        let apply = call.action == RestoreActivationAction::Activate;
        let prepared = permit.prepared;
        let operation = permit.dispatch.operation.clone();
        let execution = permit.dispatch.candidate.clone();
        let result = self
            .restore_control_with_route(
                context,
                root,
                original,
                CheckpointRestoreIngress::SelectedSdk {
                    prepared,
                    port: apply.then_some(port),
                },
                move |plan, mut guest, _, assignment, _, _| {
                    let Some(assignment) = assignment else {
                        return Ok((None, None));
                    };
                    if assignment.port() != port {
                        return Err(JournalError::ConflictingReceipt);
                    }
                    let proof = observe_registered_selection(
                        plan.guest(),
                        &progress,
                        assignment,
                        prepared,
                        apply,
                        &mut guest,
                    )?;
                    let route = proof.as_ref().map(|proof| RestoreRouteIdentity {
                        operation,
                        execution,
                        port: port.nonzero(),
                        listener: proof.listener,
                    });
                    Ok((
                        proof,
                        route.map(CheckpointRestoreControlEvidence::SelectedRoute),
                    ))
                },
            )
            .await
            .map_err(restore_receive_error)?;
        Ok(result.map(|proof| RestoreActivationReceipt {
            permit,
            activated: proof.activated,
            listener: proof.listener,
            source_revoked: proof.source_revoked,
        }))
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
            .registered_restore_plan(
                &original_call,
                &context,
                matches!(&call.action, RestorePhaseAction::RetireSource { .. }),
            )
            .await?;
        let result = match call.action {
            RestorePhaseAction::KeepSource { refusal } => {
                Box::pin(self.restore_keep_source(context, root, original, progress, refusal))
                    .await?
            }
            RestorePhaseAction::RetireSource {
                prepared,
                port,
                listener,
                observe_only,
            } => {
                let progress = selected_position(progress)?;
                let operation = call.dispatch.operation.clone();
                let execution = call.dispatch.candidate.clone();
                let reader_work = original.preparation().reader.clone();
                let mut status = self
                    .restore_control_with_route(
                        context.clone(),
                        root.clone(),
                        original,
                        CheckpointRestoreIngress::RetirePublished {
                            prepared,
                            route: RestoreRouteIdentity {
                                operation: operation.clone(),
                                execution: execution.clone(),
                                port,
                                listener,
                            },
                        },
                        move |plan, mut guest, _, assignment, _, _| {
                            let Some(assignment) = assignment else {
                                return Ok((None, None));
                            };
                            if port != assignment.port().nonzero() {
                                return Err(JournalError::ConflictingReceipt);
                            }
                            let observed = retire_registered_source(
                                plan.guest(),
                                &progress,
                                assignment,
                                prepared,
                                listener,
                                observe_only,
                                &mut guest,
                            )?;
                            let proof = match &observed {
                                Some(RestorePhaseStatus::SourceRetired { evidence, .. }) => {
                                    Some(CheckpointRestoreControlEvidence::SourceRetired {
                                        selected: RestoreRouteIdentity {
                                            operation,
                                            execution,
                                            port,
                                            listener,
                                        },
                                        evidence: *evidence,
                                    })
                                }
                                _ => None,
                            };
                            Ok((observed, proof))
                        },
                    )
                    .await
                    .map_err(restore_receive_error)?;
                // The protected guest confirmed C exited and the selected listener
                // stayed ready. The original host transaction persisted that proof.
                if let Some(RestorePhaseStatus::SourceRetired { reader, .. }) = &mut status {
                    *reader = Some(
                        self.facade
                            .lifecycle()
                            .finish_checkpoint_reader(context, root, reader_work)
                            .await
                            .map_err(restore_receive_error)?,
                    );
                }
                status
            }
        };
        Ok(result.map(|status| RestorePhaseReceipt {
            dispatch: call.dispatch,
            status,
        }))
    }
    async fn restore_keep_source(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        progress: RecoveryProgress,
        refusal: ContentDigest,
    ) -> Result<Option<RestorePhaseStatus>, ReceiveError> {
        let discard = keep_source_position(progress)?;
        let discard_position = discard.clone();
        let discarded = self
            .restore_control(
                context.clone(),
                root.clone(),
                original.clone(),
                CheckpointRestoreIngress::DiscardCandidate(refusal),
                move |plan, mut guest, _, _, _, send| {
                    plan.guest()
                        .discard_registered(&discard_position, !send, &mut guest)
                },
            )
            .await
            .map_err(restore_receive_error)?;
        if !discarded {
            return Ok(None);
        }
        let Some(source) = Box::pin(self.checkpoint_restore_source(
            context.clone(),
            root.clone(),
            original.clone(),
        ))
        .await
        .map_err(restore_receive_error)?
        else {
            return Ok(None);
        };
        let resume = confirmed_position(&discard, RecoveryAction::DiscardCandidate)?;
        let resume_position = resume.clone();
        let continued = self
            .restore_control(
                context.clone(),
                root.clone(),
                original.clone(),
                CheckpointRestoreIngress::ContinueSource(refusal),
                move |plan, mut guest, _, _, _, send| {
                    observe_source_continue(&plan, &resume_position, source, !send, &mut guest)
                },
            )
            .await
            .map_err(restore_receive_error)?;
        if !continued {
            return Ok(None);
        }
        let ready = confirmed_position(&resume, RecoveryAction::ContinueSource)?;
        let listener = Box::pin(self.restore_control(
            context.clone(),
            root.clone(),
            original.clone(),
            CheckpointRestoreIngress::ReopenSource(refusal),
            move |plan, mut guest, _, _, source_port, _| {
                if !observe_source_continue(&plan, &resume, source, true, &mut guest)? {
                    return Err(JournalError::UnresolvedAction);
                }
                let route = plan
                    .guest()
                    .observe_ready_route(&ready, source, &mut guest)?
                    .ok_or(JournalError::UnresolvedAction)?;
                if source_port.is_some_and(|port| route.port != port.nonzero()) {
                    return Err(JournalError::InvalidHostEvidence);
                }
                Ok(route.evidence)
            },
        ))
        .await
        .map_err(restore_receive_error)?;
        let reader = self
            .facade
            .lifecycle()
            .finish_checkpoint_reader(context, root, original.preparation().reader.clone())
            .await
            .map_err(restore_receive_error)?;
        Ok(Some(RestorePhaseStatus::SourceResumed {
            refusal,
            listener,
            reader,
        }))
    }
}

fn project_terminal_restore(
    call: &RestorePreparationCall,
    input: &sandproof_controller_service::FencedRestorePlanInput,
) -> Result<sandproof_controller_service::application::CheckpointPreparation, JournalError> {
    let (plan, _) = project_restore_plan(
        call,
        input.runtime_id.clone(),
        input.generation,
        input.scope.clone(),
        input.material_budget,
    )?;
    Ok(plan.preparation().clone())
}

fn project_restore_plan(
    call: &RestorePreparationCall,
    runtime: sandproof_protocol::ResourceId,
    runtime_generation: std::num::NonZeroU64,
    scope: sandproof_protocol::ResourceId,
    material_budget: std::num::NonZeroU64,
) -> Result<(RegisteredRestorePlan, RecoveryProgress), JournalError> {
    use sandproof_host_service::checkpoint_material::restore::RestoreGuestIdentity;
    use sandproof_node::branch_recovery::RecoveryPlan;
    use sandproof_protocol::checkpoint::Action;

    let dispatch = &call.dispatch;
    let Action::Restore {
        expected,
        checkpoint,
    } = &dispatch.request.action
    else {
        return Err(JournalError::Conflict);
    };
    let (operation, candidate) = call.guest_ids().ok_or(JournalError::Conflict)?;
    let progress = RecoveryProgress::new(RecoveryPlan {
        key: dispatch.operation.clone(),
        node: dispatch.carrier.node.clone(),
        source: expected.clone(),
        checkpoint: checkpoint.clone(),
        candidate_generation: dispatch.candidate.generation,
    })
    .map_err(|_| JournalError::Conflict)?;
    let original = RegisteredRestorePlan::new(
        dispatch,
        &progress,
        &RestoreGuestIdentity {
            operation,
            candidate,
            runtime,
            runtime_generation,
            scope,
            material_budget,
        },
    )?;
    Ok((original, progress))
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
    recovery_position(progress, action, ActionOutcome::Confirmed)
        .map_err(|_| ReceiveError::Conflict)
}

fn recovery_position(
    progress: &RecoveryProgress,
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
        progress = confirmed_position(&progress, action)?;
    }
    let progress = recovery_position(
        &progress,
        RecoveryAction::ResolveSelection {
            prefer: Selection::Candidate,
        },
        ActionOutcome::Decided(Selection::Candidate),
    )
    .map_err(|_| ReceiveError::Conflict)?;
    confirmed_position(&progress, RecoveryAction::FenceSource)
}

fn keep_source_position(mut progress: RecoveryProgress) -> Result<RecoveryProgress, ReceiveError> {
    for action in [
        RecoveryAction::VerifyAndReserve,
        RecoveryAction::CloseRoutes,
        RecoveryAction::DrainAndFreezeSource,
    ] {
        progress = confirmed_position(&progress, action)?;
    }
    let failed = recovery_position(
        &progress,
        RecoveryAction::PrepareCandidate,
        ActionOutcome::PreparationFailed,
    )
    .map_err(|_| ReceiveError::Conflict)?;
    recovery_position(
        &failed,
        RecoveryAction::ResolveSelection {
            prefer: Selection::Source,
        },
        ActionOutcome::Decided(Selection::Source),
    )
    .map_err(|_| ReceiveError::Conflict)
}

fn observe_source_continue(
    plan: &RegisteredRestorePlan,
    progress: &RecoveryProgress,
    source: RestoreGuestProcess,
    observe_only: bool,
    guest: &mut impl RestoreGuestTransport,
) -> Result<bool, JournalError> {
    Ok(plan
        .guest()
        .drive_registered_effect(progress, source, None, None, observe_only, guest)?
        .is_some_and(|fact| fact.effect == RestoreGuestEffect::SourceContinuing))
}

struct RegisteredActivation {
    activated: ContentDigest,
    listener: ContentDigest,
    source_revoked: ContentDigest,
}

fn observe_registered_selection(
    plan: &sandproof_host_service::checkpoint_material::restore::RestoreGuestPlan,
    progress: &RecoveryProgress,
    assignment: &RestoreSdkAssignment,
    prepared: ContentDigest,
    apply: bool,
    guest: &mut impl RestoreGuestTransport,
) -> Result<Option<RegisteredActivation>, JournalError> {
    let Some(source) = plan.observe_source(guest)? else {
        return Ok(None);
    };
    let mut active = plan.drive_registered_effect(
        progress,
        source,
        Some(prepared),
        Some(assignment),
        true,
        guest,
    )?;
    if active.is_none() && apply {
        active = plan.drive_registered_effect(
            progress,
            source,
            Some(prepared),
            Some(assignment),
            false,
            guest,
        )?;
    }
    let Some(RestoreGuestObservation {
        effect: RestoreGuestEffect::CandidateActive(candidate),
        evidence: activated,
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
    let Some(source_revoked) = route.source_revoked else {
        return Ok(None);
    };
    Ok(Some(RegisteredActivation {
        activated,
        listener: route.evidence,
        source_revoked,
    }))
}

fn retire_registered_source(
    plan: &sandproof_host_service::checkpoint_material::restore::RestoreGuestPlan,
    progress: &RecoveryProgress,
    assignment: &RestoreSdkAssignment,
    prepared: ContentDigest,
    listener: ContentDigest,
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
    if route.port != assignment.port().nonzero() || route.evidence != listener {
        return Err(JournalError::ConflictingReceipt);
    }
    let published = recovery_position(
        &ready,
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
        listener,
        evidence,
        reader: None,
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
            |plan, mut guest, _, _, _, _| plan.guest().observe_source(&mut guest),
        )
        .await
    }

    async fn start_restore_ingress(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        progress: RecoveryProgress,
    ) -> Result<(), ApplicationError> {
        let source = Box::pin(self.checkpoint_restore_source(
            context.clone(),
            root.clone(),
            original.clone(),
        ))
        .await?
        .ok_or(ApplicationError::OutcomeUnknown)?;
        Box::pin(
            self.checkpoint_restore_close_ingress(context, root, original, progress, source, false),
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
        let config = self
            .checkpoint_save
            .as_ref()
            .ok_or(ApplicationError::NotFound)?;
        let revision = config.revision.clone();
        let (template, tool) = (config.template, config.tool);
        let plan = original.clone();
        let readers = self
            .checkpoint_preparation
            .as_ref()
            .map(|config| config.readers.clone())
            .unwrap_or_default();
        let ingress = CheckpointRestoreIngress::Close {
            reader_profiles: readers,
            check_material: Box::new(move |material| {
                plan.guest()
                    .check_admission_material(material, &revision, template, tool)
            }),
            admit: Box::new({
                let plan = original.clone();
                move |mut guest, credential, port| {
                    if !observe_only
                        && !plan
                            .guest()
                            .bind_registered_source_credential(credential, port, &mut guest)?
                    {
                        return Ok(None);
                    }
                    plan.guest()
                        .reserve_coexistence(source, observe_only, &mut guest)
                }
            }),
        };
        self.restore_control(context, root, original, ingress, |_, _, _, _, _, _| Ok(()))
            .await
    }

    /// Apply a physical phase or observe a lost reply through the VMM gate.
    /// Route publication, data-plane drain and capacity settlement require
    /// their independent original receipts.
    async fn checkpoint_restore_effect(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        original: RegisteredRestorePlan,
        progress: RecoveryProgress,
        dispatch: FreezeDispatch,
    ) -> Result<Option<RestoreGuestObservation>, ApplicationError> {
        if progress.next_action() != Some(RecoveryAction::DrainAndFreezeSource) {
            return Err(ApplicationError::Conflict);
        }
        let trace = freeze_stage::Trace::for_plan(&original);
        let drain = trace.clone().map(
            |trace| -> Box<sandproof_controller_service::application::RestoreDrainObserver> {
                Box::new(move |check, result| trace.drain(check, result))
            },
        );
        let ingress = match dispatch {
            FreezeDispatch::Resume => CheckpointRestoreIngress::ResumePreparation(drain),
            FreezeDispatch::Initial | FreezeDispatch::Observe => {
                CheckpointRestoreIngress::Drained(drain)
            }
        };
        let outer_trace = trace.clone();
        let outcome = self
            .restore_control(
                context,
                root,
                original,
                ingress,
                move |plan, mut guest, _, _, _, _| {
                    let source = plan.guest().observe_source(&mut guest);
                    if let Some(trace) = &trace {
                        trace.boundary("source-probe", freeze_stage::observed_result(&source));
                    }
                    let Some(source) = source? else {
                        return Ok(None);
                    };
                    if supports_freeze_if_unstarted(plan.template_revision().as_str())
                        && !matches!(dispatch, FreezeDispatch::Observe)
                    {
                        let mut transport = freeze_stage::FreezeTransport {
                            guest,
                            trace: trace.as_ref(),
                        };
                        let outcome = plan.guest().freeze_source_if_unstarted(
                            &progress,
                            source,
                            &mut transport,
                        );
                        if let Some(trace) = &trace {
                            trace
                                .boundary("freeze-return", freeze_stage::observed_result(&outcome));
                            match &outcome {
                                Ok(observation) => {
                                    trace.record(&plan, guest, observation.is_some());
                                }
                                Err(_) => trace.boundary("guest-diagnostic", "skipped-after-error"),
                            }
                        }
                        return outcome;
                    }
                    if let Some(trace) = &trace {
                        trace.boundary("freeze-path", "observe-only");
                    }
                    plan.guest().drive_registered_effect(
                        &progress,
                        source,
                        None,
                        None,
                        !matches!(dispatch, FreezeDispatch::Initial),
                        &mut guest,
                    )
                },
            )
            .await;
        if let Some(trace) = outer_trace {
            trace.boundary("control-return", freeze_stage::control_result(&outcome));
        }
        outcome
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
            bool,
        ) -> Result<T, JournalError>
        + Send
        + 'static,
    ) -> Result<T, ApplicationError> {
        self.restore_control_with_route(
            context,
            root,
            original,
            ingress,
            move |plan, guest, status, assignment, source_port, send| {
                apply(plan, guest, status, assignment, source_port, send).map(|value| (value, None))
            },
        )
        .await
    }

    async fn restore_control_with_route<T: Send + 'static>(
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
            bool,
        )
            -> Result<(T, Option<CheckpointRestoreControlEvidence>), JournalError>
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
                move |guest, status, assignment, source_port, send| {
                    apply(original, guest, status, assignment, source_port, send)
                },
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::{ApplicationError, FreezeDispatch};

    #[test]
    fn unfenced_restore_observe_preserves_admission_refusal_readback() {
        assert!(FreezeDispatch::Resume.may_read_admission_refusal(ApplicationError::NotFound));
        assert!(
            FreezeDispatch::Initial.may_read_admission_refusal(ApplicationError::QuotaExceeded)
        );
        assert!(!FreezeDispatch::Resume.may_read_admission_refusal(ApplicationError::Busy));
        assert!(
            !FreezeDispatch::Resume.may_read_admission_refusal(ApplicationError::OutcomeUnknown)
        );
        assert!(!FreezeDispatch::Observe.may_read_admission_refusal(ApplicationError::NotFound));
    }
}
