use super::{RestoreGuestIdentity, RestoreGuestPlan, RestoreGuestTransport};
use crate::{ApplicationError, ControllerHost, HostLifecycle};
use sandproof_controller_service::{
    CheckpointMaterialBinding, CheckpointMaterialWork, JournalError,
    application::{
        CheckpointPreparation, CheckpointPreparationDomain, CheckpointPreparationIo,
        CheckpointPreparationStatus, CheckpointRestoreIngress, HostBranchParent,
        RestoreSdkAssignment, branching::BranchRelayPort,
    },
    capture::SourceProcessIdentity,
};
use sandproof_node::branch_recovery::{RecoveryAction, RecoveryProgress};
use sandproof_protocol::{
    checkpoint::{
        Action, TargetId,
        restore::{RestoreDispatch, RestorePreparationReceipt, RestorePreparationStatus},
    },
    lifecycle::{AuthenticatedCenterContext, ContentDigest},
};
use sha2::{Digest, Sha256};
use std::{ops::ControlFlow, path::PathBuf};

/// Guest freeze behavior for an already registered checkpoint template revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreFreezeMode {
    Legacy,
    Resumable,
    Diagnostic,
}

impl RestoreFreezeMode {
    /// Use the persisted registration ID carried by `RestoreDispatch`. The guest
    /// revision by itself is a different identity used by startup and media.
    #[must_use]
    pub fn for_revision(revision: &sandproof_protocol::ResourceId) -> Self {
        match revision.as_str() {
            "wholecheckpoint-stable-memcg-session-fenced-resume-v1"
            | "wholecheckpoint-stable-memcg-session-fenced-resume-v2"
            | "wholecheckpoint-stable-memcg-session-fenced-resume-v3" => Self::Resumable,
            "wholecheckpoint-stable-memcg-session-freeze-evidence-v1" => Self::Diagnostic,
            _ => Self::Legacy,
        }
    }
}

/// A single original Redis restore projected into the host's preparation claim.
#[derive(Clone)]
pub struct RegisteredRestorePlan {
    guest: RestoreGuestPlan,
    preparation: CheckpointPreparation,
    dispatch: RestoreDispatch,
}

impl RegisteredRestorePlan {
    /// Bind the original dispatch and stable listener/candidate allocations.
    ///
    /// # Errors
    /// Rejects foreign carrier, target, input material, or operation.
    pub fn new(
        original: &RestoreDispatch,
        progress: &RecoveryProgress,
        guest: &RestoreGuestIdentity,
    ) -> Result<Self, JournalError> {
        let Action::Restore {
            expected,
            checkpoint,
        } = &original.request.action
        else {
            return Err(JournalError::Conflict);
        };
        let recovery = progress.plan();
        if !original.valid()
            || original.operation != recovery.key
            || original.carrier.node != recovery.node
            || *expected != recovery.source
            || *checkpoint != recovery.checkpoint
            || original.candidate.generation != recovery.candidate_generation
        {
            return Err(JournalError::Conflict);
        }
        let reader = CheckpointMaterialWork {
            operation: original.operation.clone(),
            node: original.carrier.node.clone(),
            material: CheckpointMaterialBinding {
                checkpoint: checkpoint.as_str().try_into()?,
                manifest: original.manifest,
                adoption: original.adoption,
            },
            destination: Some(original.carrier.clone()),
        };
        let runtime = guest.runtime.clone();
        let generation = guest.runtime_generation;
        let guest = RestoreGuestPlan::new(progress, reader.clone(), guest)?;
        let candidate =
            ContentDigest::from_sha256(Sha256::digest(serde_json::to_vec(&guest.wire)?).into());
        Ok(Self {
            guest,
            dispatch: original.clone(),
            preparation: CheckpointPreparation {
                domain: CheckpointPreparationDomain::Restore,
                restore_branch: match &expected.execution.target {
                    TargetId::Original { .. } => None,
                    TargetId::Branch { branch } => Some(branch.clone()),
                },
                source_route: original.source_route.clone(),
                reader,
                original_prepare: original.original_prepare,
                runtime_id: runtime,
                runtime_generation: generation,
                candidate_plans: vec![candidate],
            },
        })
    }

    #[must_use]
    pub const fn preparation(&self) -> &CheckpointPreparation {
        &self.preparation
    }

    #[must_use]
    pub const fn guest(&self) -> &RestoreGuestPlan {
        &self.guest
    }

    /// Descriptor revision already verified for this restore's original carrier.
    #[must_use]
    pub const fn template_revision(&self) -> &sandproof_protocol::ResourceId {
        &self.dispatch.template_revision
    }

    /// The registered receiver verifies the original carrier and descriptor
    /// before using this capability to drive the guest.
    #[must_use]
    pub fn freeze_mode(&self) -> RestoreFreezeMode {
        RestoreFreezeMode::for_revision(self.template_revision())
    }

    /// Convert only an exact host-journal readback to the center receipt.
    ///
    /// # Errors
    /// Rejects malformed evidence for this single-candidate operation.
    pub fn receipt(
        &self,
        confirmed: CheckpointPreparationStatus,
    ) -> Result<Option<RestorePreparationReceipt>, JournalError> {
        match confirmed {
            CheckpointPreparationStatus::Prepared(evidence) => match evidence.as_slice() {
                [prepared] if *prepared.as_bytes() != [0; 32] => {
                    Ok(Some(RestorePreparationReceipt {
                        dispatch: self.dispatch.clone(),
                        status: RestorePreparationStatus::Prepared {
                            prepared: *prepared,
                        },
                    }))
                }
                _ => Err(JournalError::InvalidHostEvidence),
            },
            CheckpointPreparationStatus::RestoreRefused(evidence) => {
                Ok(Some(RestorePreparationReceipt {
                    dispatch: self.dispatch.clone(),
                    status: RestorePreparationStatus::CleaningUp { evidence },
                }))
            }
            CheckpointPreparationStatus::Absent | CheckpointPreparationStatus::Unknown(_) => {
                Ok(None)
            }
        }
    }

    /// Bind the already observed pre-fence refusal to the authenticated dispatch.
    #[must_use]
    pub fn admission_refusal_receipt(&self, evidence: ContentDigest) -> RestorePreparationReceipt {
        RestorePreparationReceipt {
            dispatch: self.dispatch.clone(),
            status: RestorePreparationStatus::AdmissionRefused { evidence },
        }
    }

    /// Validate the stage before the host is allowed to commit a first claim.
    ///
    /// # Errors
    /// A different original or phase is not preparation work.
    pub fn require_preparation(&self, progress: &RecoveryProgress) -> Result<(), JournalError> {
        self.guest
            .require(progress, RecoveryAction::PrepareCandidate)
    }

    /// Execute within the original preparation callback. Observe cannot
    /// open or replay a material stream.
    ///
    /// # Errors
    /// Rejects a changed plan, stage, generation, or prior evidence.
    pub fn prepare_io(
        &self,
        progress: &RecoveryProgress,
        generation: u64,
        io: CheckpointPreparationIo<'_>,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<ControlFlow<ContentDigest, Vec<Option<ContentDigest>>>, JournalError> {
        self.guest
            .require(progress, RecoveryAction::PrepareCandidate)?;
        if generation != self.preparation.runtime_generation.get() {
            return Err(JournalError::Conflict);
        }
        let (imported, prior, permit) = match io {
            CheckpointPreparationIo::Prepare(materials, permit) => {
                self.guest.import_materials(materials, guest)?;
                (true, None, permit)
            }
            CheckpointPreparationIo::Observe([prior], permit) => {
                let imported = if prior.is_none() {
                    guest
                        .exchange(&self.guest.request("checkpoint_material_observe")?)
                        .and_then(|response| {
                            super::verify_guest_import(&response, &self.guest.wire)
                        })
                        .is_ok()
                } else {
                    false
                };
                (imported, *prior, permit)
            }
            CheckpointPreparationIo::Observe(_, _) => {
                return Err(JournalError::InvalidHostEvidence);
            }
        };
        let operation = if imported && permit(0, &self.preparation.candidate_plans[0])? {
            "checkpoint_prepare"
        } else {
            "checkpoint_observe"
        };
        let observation = self
            .guest
            .preparation_observation(&guest.exchange(&self.guest.request(operation)?)?)?;
        let fact = match observation {
            ControlFlow::Continue(fact) => fact,
            ControlFlow::Break(refusal) if prior.is_none() => {
                return Ok(ControlFlow::Break(refusal));
            }
            ControlFlow::Break(_) => return Err(JournalError::ConflictingReceipt),
        };
        if let (Some(expected), Some(actual)) = (prior, &fact)
            && expected != actual.prepared
        {
            return Err(JournalError::ConflictingReceipt);
        }
        Ok(ControlFlow::Continue(vec![fact.map(|fact| fact.prepared)]))
    }
}

impl<H: ControllerHost + Send + 'static> HostLifecycle<H> {
    /// Execute on the bounded blocking lane and native carrier guard used by
    /// preparation, without starting or releasing a reader.
    ///
    /// # Errors
    /// Busy, mismatched or uncertain observations preserve the original operation.
    pub async fn with_checkpoint_restore_control<B: Send + 'static, T: Send + 'static>(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        plan: CheckpointPreparation,
        ingress: CheckpointRestoreIngress<B>,
        connect: impl Fn(&H, &HostBranchParent, &SourceProcessIdentity) -> Result<B, ApplicationError>
        + Send
        + 'static,
        apply: impl FnOnce(
            &B,
            CheckpointPreparationStatus,
            Option<&RestoreSdkAssignment>,
            Option<BranchRelayPort>,
            bool,
        ) -> Result<
            (
                T,
                Option<sandproof_controller_service::application::CheckpointRestoreControlEvidence>,
            ),
            JournalError,
        > + Send
        + 'static,
    ) -> Result<T, ApplicationError> {
        let permit = self.work_permit(true)?;
        self.execute_blocking(permit, move |app| {
            app.with_checkpoint_restore_control(&context, &root, &plan, ingress, connect, apply)
        })
        .await
    }
}
