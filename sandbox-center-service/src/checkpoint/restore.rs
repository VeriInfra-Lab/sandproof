use super::{Allocation, CheckpointReceipt, HostDisposition, RecoverySelection};
use crate::business::SharedBusinessAuthority;
use sandproof_api::PortError;
use sandproof_protocol::{checkpoint::Action, internal::NodeIdentity};

impl SharedBusinessAuthority {
    /// Resolve a restore using committed preparation or precommit failure
    /// evidence from the original authenticated host. A durable choice is
    /// replayed without attempting another write. Neither an unknown write nor
    /// an undecided read grants any permission to reopen a route.
    ///
    /// `CleaningUp` must follow durable host quarantine and cancellation of any
    /// further preparation dispatch for this operation. It does not certify
    /// cleanup or continued execution. Those receipts are sent separately.
    ///
    /// # Errors
    /// Rejects unrelated hosts, plans and dispositions. Storage and revalidation
    /// errors convey no choice unless the original authority confirms it.
    pub fn reconcile_restore_selection(
        &self,
        authenticated_host: &NodeIdentity,
        receipt: &CheckpointReceipt,
        now_ms: u64,
    ) -> Result<RecoverySelection, PortError> {
        if authenticated_host != &receipt.plan.host {
            return Err(PortError::Conflict);
        }
        if !matches!(&receipt.plan.request.action, Action::Restore { .. })
            || !matches!(&receipt.plan.allocation, Allocation::Restore { .. })
            || !matches!(
                receipt.disposition,
                HostDisposition::Prepared { .. } | HostDisposition::CleaningUp { .. }
            )
        {
            return Err(PortError::Invalid);
        }

        let current = self.checkpoint_restore_selection(&receipt.plan)?;
        if current != RecoverySelection::Undecided {
            return Ok(current);
        }
        let submitted = self.observe_checkpoint_operation(authenticated_host, receipt, now_ms);
        let confirmed = self.checkpoint_restore_selection(&receipt.plan)?;
        if confirmed == RecoverySelection::Undecided {
            submitted?;
        }
        Ok(confirmed)
    }
}

use super::{CheckpointPlan, WorkPosition};
use sandproof_protocol::{
    checkpoint::restore::{RestoreDispatch, RestorePoll},
    lifecycle::{ContentDigest, LifecycleAccessIdentity, OperationKey, PROTOCOL_VERSION},
};
use sha2::{Digest, Sha256};

impl SharedBusinessAuthority {
    /// Claim once for this restore, then project only the immutable accepted
    /// Redis plan and the actual carrier from the lifecycle authority.
    ///
    /// # Errors
    /// Missing, foreign, non-restore, stale or ambiguous work never obtains
    /// initial-send permission. A lost claim reply must use Observe.
    pub fn checkpoint_restore_dispatch(
        &self,
        host: &NodeIdentity,
        key: &OperationKey,
    ) -> Result<(RestoreDispatch, RestorePoll), PortError> {
        let work = self.checkpoint_work(host, key)?;
        let dispatch = self.restore_dispatch_plan(&work.plan)?;
        if !matches!(work.position, WorkPosition::Queued) {
            return Ok((dispatch, RestorePoll::Observe));
        }
        match self.claim_checkpoint_dispatch(key) {
            Ok(confirmed) if confirmed == work.plan => Ok((dispatch, RestorePoll::Start)),
            Err(PortError::Conflict) => {
                let current = self.checkpoint_work(host, key)?;
                if current.plan != work.plan || matches!(current.position, WorkPosition::Queued) {
                    return Err(PortError::Conflict);
                }
                Ok((dispatch, RestorePoll::Observe))
            }
            Ok(_) => Err(PortError::Conflict),
            Err(error) => Err(error),
        }
    }

    fn restore_dispatch_plan(&self, plan: &CheckpointPlan) -> Result<RestoreDispatch, PortError> {
        let Action::Restore { expected, .. } = &plan.request.action else {
            return Err(PortError::Invalid);
        };
        let Allocation::Restore { execution } = &plan.allocation else {
            return Err(PortError::Invalid);
        };
        let version = plan.lifecycle_version.ok_or(PortError::Invalid)?;
        let envelope = self.snapshot()?;
        let parent = envelope
            .center
            .lifecycle_session(&plan.operation.owner, &expected.execution.session)
            .and_then(|session| {
                session
                    .operations()
                    .iter()
                    .map(sandproof_center_core::LifecycleOperationRecord::intent)
                    .find(|intent| intent.accepted_version == version)
            })
            .ok_or(PortError::NotFound)?;
        let bytes = serde_json::to_vec(plan).map_err(|_| PortError::Invalid)?;
        let dispatch = RestoreDispatch {
            operation: plan.operation.clone(),
            request: plan.request.clone(),
            carrier: LifecycleAccessIdentity {
                protocol_version: PROTOCOL_VERSION,
                center: parent.center.clone(),
                node: parent.request.binding.node.clone(),
                session: parent.request.binding.session.clone(),
                operation: parent.request.binding.key.clone(),
                accepted_version: parent.accepted_version,
                incarnation: expected.execution.incarnation,
            },
            candidate: execution.clone(),
            template_revision: plan.template_revision.clone(),
            manifest: plan.input_manifest.ok_or(PortError::Invalid)?,
            adoption: plan.input_adoption.ok_or(PortError::Invalid)?,
            original_prepare: ContentDigest::from_sha256(Sha256::digest(bytes).into()),
        };
        if &dispatch.carrier.node == &plan.host && dispatch.valid() {
            Ok(dispatch)
        } else {
            Err(PortError::Conflict)
        }
    }
}

use super::CandidateEvidence;
use crate::{CenterApplication, HostPort, TemplateProvider};
use sandproof_protocol::checkpoint::restore::{
    RestorePreparationReceipt, RestorePreparationStatus,
};

/// Protected host restore continuation. Only a confirmed original host
/// preparation row may become a receipt here.
pub trait CheckpointRestoreHost {
    /// Send the exact original plan once, or observe it without redispatch.
    ///
    /// # Errors
    /// A host refusal or unknown reply grants no data access or cleanup authority.
    fn restore_preparation(
        &self,
        dispatch: &RestoreDispatch,
        poll: RestorePoll,
    ) -> Result<Option<RestorePreparationReceipt>, PortError>;
}

impl<H: HostPort, T: TemplateProvider> CenterApplication<SharedBusinessAuthority, H, T> {
    /// Advance the preparation cut of an original restore with its registered
    /// protected host adapter. Any committed selection is returned for the
    /// next cut. Publication requires an independently ready host route.
    ///
    /// # Errors
    /// Missing authority, failed dispatch or foreign evidence leaves recall
    /// of the original operation to the next observation.
    pub fn drive_checkpoint_restore_preparation(
        &self,
        host: &NodeIdentity,
        key: &OperationKey,
        receiver: &impl CheckpointRestoreHost,
    ) -> Result<RecoverySelection, PortError> {
        let authority = self
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .clone();
        let work = authority.checkpoint_work(host, key)?;
        let selection = work.restore_selection.ok_or(PortError::Invalid)?;
        if selection != RecoverySelection::Undecided {
            return Ok(selection);
        }
        if !work.material_reader_held {
            return Err(PortError::Conflict);
        }
        let (dispatch, poll) = authority.checkpoint_restore_dispatch(host, key)?;
        let Some(receipt) = receiver.restore_preparation(&dispatch, poll)? else {
            return authority.checkpoint_restore_selection(&work.plan);
        };
        if receipt.dispatch != dispatch {
            return Err(PortError::Conflict);
        }
        let disposition = match receipt.status {
            RestorePreparationStatus::Prepared { prepared } if *prepared.as_bytes() != [0; 32] => {
                HostDisposition::Prepared {
                    candidates: vec![CandidateEvidence {
                        execution: dispatch.candidate,
                        port: None,
                        prepared,
                    }],
                }
            }
            RestorePreparationStatus::CleaningUp { evidence }
                if *evidence.as_bytes() != [0; 32] =>
            {
                HostDisposition::CleaningUp { evidence }
            }
            _ => return Err(PortError::Conflict),
        };
        authority.reconcile_restore_selection(
            host,
            &CheckpointReceipt {
                plan: work.plan,
                disposition,
            },
            self.now()?,
        )
    }
}
