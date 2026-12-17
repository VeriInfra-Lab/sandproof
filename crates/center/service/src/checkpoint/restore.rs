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

use super::{CheckpointLedger, CheckpointPlan, Progress, WorkPosition};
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
        restore_dispatch_in(&self.snapshot()?.center, plan)
    }
}

pub(crate) fn restore_dispatch_in(
    center: &sandproof_center_core::CenterState,
    plan: &CheckpointPlan,
) -> Result<RestoreDispatch, PortError> {
    let Action::Restore { expected, .. } = &plan.request.action else {
        return Err(PortError::Invalid);
    };
    let version = plan.lifecycle_version.ok_or(PortError::Invalid)?;
    let parent = center
        .lifecycle_session(&plan.operation.owner, &expected.execution.session)
        .and_then(|session| {
            session
                .operations()
                .iter()
                .map(sandproof_center_core::LifecycleOperationRecord::intent)
                .find(|intent| intent.accepted_version == version)
        })
        .ok_or(PortError::NotFound)?;
    restore_dispatch_with_carrier(
        plan,
        LifecycleAccessIdentity {
            protocol_version: PROTOCOL_VERSION,
            center: parent.center.clone(),
            node: parent.request.binding.node.clone(),
            session: parent.request.binding.session.clone(),
            operation: parent.request.binding.key.clone(),
            accepted_version: parent.accepted_version,
            incarnation: expected.execution.incarnation,
        },
    )
}

fn restore_dispatch_with_carrier(
    plan: &CheckpointPlan,
    carrier: LifecycleAccessIdentity,
) -> Result<RestoreDispatch, PortError> {
    let Allocation::Restore { execution } = &plan.allocation else {
        return Err(PortError::Invalid);
    };
    let dispatch = RestoreDispatch {
        source_route: plan.source_route.clone(),
        operation: plan.operation.clone(),
        request: plan.request.clone(),
        carrier,
        candidate: execution.clone(),
        template_revision: plan.template_revision.clone(),
        manifest: plan.input_manifest.ok_or(PortError::Invalid)?,
        adoption: plan.input_adoption.ok_or(PortError::Invalid)?,
        original_prepare: prepare_digest(plan)?,
    };
    if dispatch.carrier.node == plan.host
        && plan.lifecycle_version == Some(dispatch.carrier.accepted_version)
        && dispatch.valid()
    {
        Ok(dispatch)
    } else {
        Err(PortError::Conflict)
    }
}

use sandproof_center_core::CenterState;
use sandproof_protocol::{checkpoint::TargetId, lifecycle::TerminalLifecycleObservation};
use serde::{Deserialize, Serialize};

/// Only the original carrier is new to the immutable checkpoint plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestoreExitAnchor {
    carrier: LifecycleAccessIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    terminal: Option<TerminalLifecycleObservation>,
}

impl RestoreExitAnchor {
    pub(crate) fn at_claim(center: &CenterState, plan: &CheckpointPlan) -> Option<Box<Self>> {
        let dispatch = restore_dispatch_in(center, plan).ok()?;
        matches!(&dispatch.candidate.target, TargetId::Original { .. }).then(|| {
            Box::new(Self {
                carrier: dispatch.carrier,
                terminal: None,
            })
        })
    }

    pub(super) fn valid_for(&self, plan: &CheckpointPlan) -> bool {
        restore_dispatch_with_carrier(plan, self.carrier.clone()).is_ok_and(|dispatch| {
            matches!(&dispatch.candidate.target, TargetId::Original { .. })
                && self
                    .terminal
                    .as_ref()
                    .is_none_or(|terminal| dispatch.matches_terminal(terminal))
        })
    }
}

/// Immutable inputs for observing an issued Restore on the original host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DispatchedRestoreExit {
    pub dispatch: RestoreDispatch,
    pub terminal: TerminalLifecycleObservation,
    pub expected_prepared: Option<ContentDigest>,
}

impl super::Record {
    pub(crate) fn restore_exit_observation(
        &self,
    ) -> Option<(RestoreDispatch, &TerminalLifecycleObservation)> {
        let Progress::Claimed {
            restore_exit: Some(anchor),
            ..
        } = &self.progress
        else {
            return None;
        };
        Some((
            restore_dispatch_with_carrier(&self.plan, anchor.carrier.clone()).ok()?,
            anchor.terminal.as_ref()?,
        ))
    }
}

impl super::Record {
    pub(crate) fn dispatched_restore_exit(&self) -> Option<DispatchedRestoreExit> {
        if let Some((dispatch, terminal)) = self.restore_exit_observation() {
            return Some(DispatchedRestoreExit {
                dispatch,
                terminal: terminal.clone(),
                expected_prepared: None,
            });
        }
        let (permit, terminal) = self.retired_restore_activation()?;
        Some(DispatchedRestoreExit {
            dispatch: permit.dispatch.clone(),
            terminal: terminal.clone(),
            expected_prepared: Some(permit.prepared),
        })
    }

    /// Compare the authenticated host proof with the current durable row.
    pub(crate) fn settle_dispatched_restore_exit(
        &mut self,
        host: &NodeIdentity,
        dispatch: &RestoreDispatch,
        proof: &sandproof_controller_service::DispatchedRestoreTerminalReceipt,
        now_ms: u64,
        result_retention_ms: u64,
    ) -> Result<bool, sandproof_center_core::DecisionError> {
        use sandproof_center_core::DecisionError;

        let settlement = &proof.settlement;
        let reader = &settlement.reader;
        let Action::Restore { checkpoint, .. } = &dispatch.request.action else {
            return Err(DecisionError::Conflict);
        };
        if &self.plan.host != host
            || &dispatch.carrier.node != host
            || &reader.node != host
            || self.plan.operation != dispatch.operation
            || reader.operation != dispatch.operation
            || reader.checkpoint.as_str() != checkpoint.as_str()
            || reader.manifest != dispatch.manifest
            || reader.adoption != dispatch.adoption
            || !dispatch.valid()
            || !dispatch.matches_terminal(&settlement.terminal)
            || !super::nonzero(settlement.evidence)
            || proof.prepared.is_some_and(|digest| !super::nonzero(digest))
        {
            return Err(DecisionError::Conflict);
        }
        let bytes = serde_json::to_vec(&(
            "center-dispatched-restore-exit-v1",
            dispatch,
            &settlement.terminal,
            proof.prepared,
            settlement.evidence,
        ))
        .map_err(|_| DecisionError::Invalid)?;
        let evidence = ContentDigest::from_sha256(Sha256::digest(bytes).into());

        if self.retired_restore_activation().is_some() {
            let original = self
                .dispatched_restore_exit()
                .ok_or(DecisionError::Conflict)?;
            if original.dispatch != *dispatch
                || original.terminal != settlement.terminal
                || original.expected_prepared != proof.prepared
            {
                return Err(DecisionError::Conflict);
            }
            // Destroy already established and published the public outcome.
            let release = super::ReaderRelease {
                operation: dispatch.operation.clone(),
                checkpoint: checkpoint.clone(),
                adoption: reader.adoption,
                manifest: Some(reader.manifest),
                evidence,
            };
            if self.reader_release.as_ref() == Some(&release) {
                return Ok(false);
            }
            self.release_reader(host, &release)?;
            return Ok(true);
        }

        let receipt = CheckpointReceipt {
            plan: self.plan.clone(),
            disposition: HostDisposition::Cleaned {
                reason: sandproof_protocol::checkpoint::Failure::TargetEnded,
                evidence,
            },
        };
        if self.is_duplicate(&receipt)? {
            return Ok(false);
        }
        let Some((original, terminal)) = self.restore_exit_observation() else {
            return Err(DecisionError::Conflict);
        };
        if original != *dispatch || terminal != &settlement.terminal {
            return Err(DecisionError::Conflict);
        }
        let expires = now_ms
            .checked_add(result_retention_ms)
            .ok_or(DecisionError::Invalid)?;
        self.observe(&receipt, expires);
        Ok(true)
    }
}

impl CheckpointLedger {
    pub(crate) fn retain_claimed_restore_exit(
        &mut self,
        center: &CenterState,
        terminal: &TerminalLifecycleObservation,
    ) -> bool {
        let mut changed = false;
        for row in &mut self.records {
            let Progress::Claimed { restore_exit, .. } = &mut row.progress else {
                continue;
            };
            // A pre-upgrade claim gains an anchor only where Center can
            // still reconstruct the exact accepted original dispatch.
            let Some(mut anchor) = restore_exit
                .clone()
                .or_else(|| RestoreExitAnchor::at_claim(center, &row.plan))
            else {
                continue;
            };
            if anchor.terminal.is_some()
                || super::save_cleanup::original_lifecycle_source_ended(center, &anchor.carrier)
                    .ok()
                    != Some(terminal)
            {
                continue;
            }
            anchor.terminal = Some(terminal.clone());
            *restore_exit = Some(anchor);
            changed = true;
        }
        changed
    }
}

pub(super) fn prepare_digest(plan: &CheckpointPlan) -> Result<ContentDigest, PortError> {
    let bytes = serde_json::to_vec(plan).map_err(|_| PortError::Invalid)?;
    Ok(ContentDigest::from_sha256(Sha256::digest(bytes).into()))
}

use super::CandidateEvidence;
use crate::{CenterApplication, HostPort, TemplateProvider};
use sandproof_controller_service::{
    CheckpointMaterialReaderReleased, DispatchedRestoreTerminalReceipt,
    FencedRestoreTerminalReceipt,
};
use sandproof_internal::checkpoint_restore::{RestorePhaseCall, RestorePhaseReceipt};
use sandproof_protocol::checkpoint::restore::{
    RestoreActivationPermit, RestoreActivationReceipt, RestorePreparationReceipt,
    RestorePreparationStatus,
};

/// Protected host restore continuation. Only a confirmed original host
/// preparation row may become a receipt here.
pub trait CheckpointRestoreHost {
    /// # Errors
    /// Unknown results grant no SDK route or second activate permission.
    fn restore_activation(
        &self,
        _permit: &RestoreActivationPermit,
        _poll: RestorePoll,
    ) -> Result<Option<RestoreActivationReceipt>, PortError> {
        Err(PortError::OutcomeUnknown)
    }
    /// Query a no-Prepare receipt after the original carrier terminated.
    ///
    /// # Errors
    /// An old or inconclusive host grants no cleanup authority.
    fn restore_ended_before_prepare(
        &self,
        _dispatch: &RestoreDispatch,
    ) -> Result<Option<RestorePreparationReceipt>, PortError> {
        Err(PortError::OutcomeUnknown)
    }

    /// Close the original fenced reader after a confirmed native carrier exit.
    ///
    /// # Errors
    /// Older hosts or uncertain native evidence cannot authorize settlement.
    fn finish_fenced_restore_after_terminal(
        &self,
        _dispatch: &RestoreDispatch,
        _terminal: &TerminalLifecycleObservation,
    ) -> Result<Option<RestorePreparationReceipt>, PortError> {
        Ok(None)
    }

    /// Close the original issued Prepare's reader after the original native Destroy.
    ///
    /// # Errors
    /// Unknown or foreign retirement evidence preserves the original reader.
    fn finish_dispatched_restore_after_terminal(
        &self,
        _dispatch: &RestoreDispatch,
        _terminal: &TerminalLifecycleObservation,
        _expected_prepared: Option<ContentDigest>,
    ) -> Result<Option<RestorePreparationReceipt>, PortError> {
        Ok(None)
    }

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

/// Protected reconciliation of a confirmed Restore decision.
pub trait CheckpointRestoreRecoveryHost {
    /// # Errors
    /// No authenticated confirmation means the public route stays fenced.
    fn restore_phase(
        &self,
        call: &RestorePhaseCall,
    ) -> Result<Option<RestorePhaseReceipt>, PortError>;
}

impl CheckpointRestoreRecoveryHost for crate::RegisteredHosts {
    fn restore_phase(
        &self,
        call: &RestorePhaseCall,
    ) -> Result<Option<RestorePhaseReceipt>, PortError> {
        let client = self.client(&call.dispatch.carrier.node)?;
        self.runtime
            .block_on(client.checkpoint_restore_phase(call))
            .map_err(|_| PortError::OutcomeUnknown)
    }
}

impl<H: HostPort, T: TemplateProvider> CenterApplication<SharedBusinessAuthority, H, T> {
    /// # Errors
    /// Unconfirmed work retains the original selection and route fence.
    pub fn drive_checkpoint_restore(
        &self,
        host: &NodeIdentity,
        key: &OperationKey,
        receiver: &(impl CheckpointRestoreHost + CheckpointRestoreRecoveryHost),
    ) -> Result<(), PortError> {
        let authority = self
            .authority
            .lock()
            .map_err(|_| PortError::OutcomeUnknown)?
            .clone();
        let work = authority.checkpoint_work(host, key)?;
        match (work.restore_selection, work.position) {
            (Some(RecoverySelection::Undecided), _) => self
                .drive_checkpoint_restore_preparation(host, key, receiver)
                .map(|_| ()),
            (Some(RecoverySelection::UseReplacement), WorkPosition::Selected { .. }) => {
                let (permit, poll) =
                    authority.checkpoint_restore_activation_dispatch(host, key, self.now()?)?;
                let Some(receipt) = receiver.restore_activation(&permit, poll)? else {
                    return Ok(());
                };
                if !receipt.matches(&permit) {
                    return Err(PortError::Conflict);
                }
                authority.publish_checkpoint_restore_activation(host, &receipt, self.now()?)
            }
            (Some(RecoverySelection::UseReplacement), WorkPosition::Completed { .. })
                if work.restore_source_retirement_pending || work.material_reader_held =>
            {
                let Some(observe) = authority.published_restore_retirement(host, key, true)? else {
                    return Ok(());
                };
                if let Some(receipt) = receiver.restore_phase(&observe)? {
                    return authority
                        .confirm_published_restore_settlement(host, &observe, &receipt);
                }
                // Resume the same idempotent guest retirement. Its durable
                // exiting/source_exited phases fence repeated physical effects.
                let Some(resume) = authority.published_restore_retirement(host, key, false)? else {
                    return Ok(());
                };
                let Some(receipt) = receiver.restore_phase(&resume)? else {
                    return Ok(());
                };
                authority.confirm_published_restore_settlement(host, &resume, &receipt)
            }
            (Some(RecoverySelection::TargetEnded), WorkPosition::Completed { .. })
                if work.material_reader_held =>
            {
                let Some(exit) = authority.checkpoint_dispatched_restore_exit(host, key)? else {
                    return Ok(());
                };
                self.settle_dispatched_restore_exit(&authority, host, receiver, exit)
            }
            (Some(RecoverySelection::KeepSource), WorkPosition::CleaningUp { evidence }) => {
                let call = authority.checkpoint_restore_keep_source_call(
                    host,
                    &work.plan,
                    evidence,
                    self.now()?,
                )?;
                let Some(receipt) = receiver.restore_phase(&call)? else {
                    return Ok(());
                };
                authority.confirm_checkpoint_restore_keep_source(host, &call, &receipt, self.now()?)
            }
            (Some(_), _) => Ok(()),
            (None, _) => Err(PortError::Invalid),
        }
    }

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
        if let Some((dispatch, terminal)) = authority.checkpoint_restore_exit_dispatch(host, key)? {
            let receipt = match receiver.restore_ended_before_prepare(&dispatch)? {
                Some(receipt) => Some(receipt),
                None => receiver.finish_fenced_restore_after_terminal(&dispatch, &terminal)?,
            };
            if let Some(receipt) = receipt {
                if receipt.dispatch != dispatch {
                    return Err(PortError::Conflict);
                }
                authority.confirm_checkpoint_restore_ended_before_prepare(
                    host,
                    &receipt,
                    self.now()?,
                )?;
            } else {
                self.settle_dispatched_restore_exit(
                    &authority,
                    host,
                    receiver,
                    DispatchedRestoreExit {
                        dispatch,
                        terminal,
                        expected_prepared: None,
                    },
                )?;
            }
            return authority.checkpoint_restore_selection(&work.plan);
        }
        let (dispatch, poll) = authority.checkpoint_restore_dispatch(host, key)?;
        let Some(receipt) = receiver.restore_preparation(&dispatch, poll)? else {
            return authority.checkpoint_restore_selection(&work.plan);
        };
        if receipt.dispatch != dispatch {
            return Err(PortError::Conflict);
        }
        let disposition = match receipt.status {
            RestorePreparationStatus::AdmissionRefused { evidence } => {
                authority.confirm_checkpoint_restore_admission_refusal(
                    host,
                    &dispatch,
                    evidence,
                    self.now()?,
                )?;
                return authority.checkpoint_restore_selection(&work.plan);
            }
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

    fn settle_dispatched_restore_exit(
        &self,
        authority: &SharedBusinessAuthority,
        host: &NodeIdentity,
        receiver: &impl CheckpointRestoreHost,
        exit: DispatchedRestoreExit,
    ) -> Result<(), PortError> {
        let DispatchedRestoreExit {
            dispatch,
            terminal,
            expected_prepared,
        } = exit;
        let Some(receipt) = receiver.finish_dispatched_restore_after_terminal(
            &dispatch,
            &terminal,
            expected_prepared,
        )?
        else {
            return Ok(());
        };
        let RestorePreparationStatus::EndedDispatchedAfterTerminal {
            terminal: observed,
            prepared,
            reader: reader_digest,
            evidence,
        } = receipt.status
        else {
            return Err(PortError::Conflict);
        };
        if receipt.dispatch != dispatch
            || *observed != terminal
            || expected_prepared.is_some_and(|expected| Some(expected) != prepared)
        {
            return Err(PortError::Conflict);
        }
        let Action::Restore { checkpoint, .. } = &dispatch.request.action else {
            return Err(PortError::Conflict);
        };
        let reader = CheckpointMaterialReaderReleased {
            operation: dispatch.operation.clone(),
            node: host.clone(),
            checkpoint: checkpoint
                .as_str()
                .try_into()
                .map_err(|_| PortError::Invalid)?,
            manifest: dispatch.manifest,
            adoption: dispatch.adoption,
        };
        // The protected host sends the digest of its actual reader receipt.
        // Reconstruct the typed proof only when the complete identity agrees.
        if reader.digest().map_err(|_| PortError::Invalid)? != reader_digest {
            return Err(PortError::Conflict);
        }
        let proof = DispatchedRestoreTerminalReceipt {
            prepared,
            settlement: FencedRestoreTerminalReceipt {
                terminal,
                reader,
                evidence,
            },
        };
        authority.confirm_checkpoint_dispatched_restore_exit(host, &dispatch, &proof, self.now()?)
    }
}
