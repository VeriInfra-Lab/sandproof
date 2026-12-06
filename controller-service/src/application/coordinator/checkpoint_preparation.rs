use super::{
    ApplicationError, ControllerApplication, ControllerHost, Inner,
    checkpoint_restore_control::{require_restore_drain, resolve_restore_branch},
    map_journal,
};
use crate::{
    CheckpointReadMaterial, JournalError,
    application::{
        HostBranchParent,
        branching::{
            BranchControlAction,
            historical::{HistoricalMaterialCorruption, HistoricalPrepareCall},
        },
    },
    capture::SourceProcessIdentity,
    controller::{
        CheckpointPreparation, CheckpointPreparationDomain, CheckpointPreparationStatus,
        PreparationBinding, RestoreFenceStatus,
    },
};
use sandproof_protocol::lifecycle::{AuthenticatedCenterContext, ContentDigest};
use std::ops::ControlFlow;
use std::path::Path;

/// The original protected worker chooses the operation to perform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckpointPreparationAction {
    Prepare,
    Observe,
    Read,
}

/// Protected request and the configured carrier readers for its preparation.
pub struct CheckpointPreparationRequest<'a> {
    pub context: &'a AuthenticatedCenterContext,
    pub root: &'a Path,
    pub original: &'a CheckpointPreparation,
    pub action: CheckpointPreparationAction,
    pub reader_profiles: &'a [crate::CheckpointCarrierReader],
}

type PreparationObservation =
    Result<ControlFlow<ContentDigest, Vec<Option<ContentDigest>>>, JournalError>;
type HistoricalPreparationOutcome =
    ControlFlow<Box<HistoricalMaterialCorruption>, CheckpointPreparationStatus>;
enum PreparationExchange {
    Observed(PreparationObservation),
    Changed(ContentDigest),
}
type PreparePermit<'a> = &'a mut dyn FnMut(usize, &ContentDigest) -> Result<bool, JournalError>;

/// The original guest adapter verifies import before requesting its one-time
/// prepare permit. Observe never restarts import.
pub enum CheckpointPreparationIo<'a> {
    Prepare(&'a mut [CheckpointReadMaterial], PreparePermit<'a>),
    Observe(&'a [Option<ContentDigest>], PreparePermit<'a>),
}

impl<H: ControllerHost> ControllerApplication<H> {
    /// Upgrade the registered material schema for the protected host at startup.
    ///
    /// # Errors
    /// Refuses a missing or changed material registration.
    pub fn upgrade_checkpoint_preparations(&self, root: &Path) -> Result<(), ApplicationError> {
        self.inner
            .lock()
            .map_err(|_| ApplicationError::Busy)?
            .journal
            .upgrade_checkpoint_preparations(root)
            .map_err(map_journal)
    }

    /// Observe the original terminal lifecycle and absence of preparation
    /// while holding the same authority lock as `BeginPrepare`.
    ///
    /// # Errors
    /// Identity or storage errors yield no terminal receipt.
    pub fn restore_ended_before_prepare(
        &self,
        context: &AuthenticatedCenterContext,
        root: &Path,
        dispatch: &sandproof_protocol::checkpoint::restore::RestoreDispatch,
    ) -> Result<Option<sandproof_protocol::lifecycle::TerminalLifecycleObservation>, ApplicationError>
    {
        self.inner
            .lock()
            .map_err(|_| ApplicationError::Busy)?
            .journal
            .restore_ended_before_prepare(root, dispatch, context)
            .map_err(map_journal)
    }

    /// Resolve the original live carrier under the management lock and retain
    /// its native helper gate across prepare or read-only observation.
    ///
    /// An absent Read/Observe has no side effect. An existing original claim
    /// may proceed from an exact import only if it never granted Prepare.
    ///
    /// # Errors
    /// Rejects foreign work, stale carrier/process, changed plans, storage
    /// faults or contradictory replies. The original claim and pin survive
    /// inconclusive or failed I/O.
    pub fn drive_checkpoint_preparation<B>(
        &self,
        request: &CheckpointPreparationRequest<'_>,
        connect: impl Fn(&H, &HostBranchParent, &SourceProcessIdentity) -> Result<B, ApplicationError>,
        guest: impl FnOnce(&B, u64, CheckpointPreparationIo<'_>) -> PreparationObservation,
    ) -> Result<CheckpointPreparationStatus, ApplicationError> {
        match self.drive_preparation(request, None, connect, guest)? {
            ControlFlow::Continue(status) => Ok(status),
            ControlFlow::Break(_) => Err(ApplicationError::Conflict),
        }
    }

    /// Check the original historical claim while driving its existing journaled preparation.
    /// # Errors
    /// An unauthenticated claim or an inconclusive write does not return a corruption receipt.
    pub fn drive_historical_checkpoint_preparation<B>(
        &self,
        request: &CheckpointPreparationRequest<'_>,
        call: &HistoricalPrepareCall,
        connect: impl Fn(&H, &HostBranchParent, &SourceProcessIdentity) -> Result<B, ApplicationError>,
        guest: impl FnOnce(&B, u64, CheckpointPreparationIo<'_>) -> PreparationObservation,
    ) -> Result<HistoricalPreparationOutcome, ApplicationError> {
        validate_historical_claim(request, call)?;
        self.drive_preparation(request, Some(call), connect, guest)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one carrier gate spans original preparation and its durable outcome"
    )]
    fn drive_preparation<B>(
        &self,
        request: &CheckpointPreparationRequest<'_>,
        historical: Option<&HistoricalPrepareCall>,
        connect: impl Fn(&H, &HostBranchParent, &SourceProcessIdentity) -> Result<B, ApplicationError>,
        guest: impl FnOnce(&B, u64, CheckpointPreparationIo<'_>) -> PreparationObservation,
    ) -> Result<HistoricalPreparationOutcome, ApplicationError> {
        let &CheckpointPreparationRequest {
            context,
            root,
            original,
            action,
            reader_profiles,
        } = request;
        let mut guest = Some(guest);
        let work = &original.reader;
        let destination = work
            .destination
            .as_ref()
            .ok_or(ApplicationError::Conflict)?;
        if destination.node != work.node
            || destination.operation.owner != work.operation.owner
            || destination.operation.deployment != work.operation.deployment
            || destination.operation == work.operation
        {
            return Err(ApplicationError::Conflict);
        }
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        let carrier = inner
            .journal
            .require_checkpoint_reader_destination(destination, context, self.clock.now_ms()?)
            .map_err(map_journal)?;
        if carrier.generation() != original.runtime_generation.get() {
            return Err(ApplicationError::Conflict);
        }
        let process = inner
            .journal
            .source_for_capture::<H::Evidence>(carrier.sandbox())
            .map_err(map_journal)?;
        let branch = resolve_restore_branch(
            &inner,
            destination,
            context,
            self.clock.now_ms()?,
            original,
            (root, &carrier, &process),
        )?;
        let binding = PreparationBinding {
            branch: branch.as_ref().map(|(scope, _)| scope),
            original,
            carrier: &carrier,
            process: &process,
        };
        let status = inner
            .journal
            .checkpoint_preparation(root, &binding)
            .map_err(map_journal)?;
        if let Some(call) = historical
            && let Some(receipt) = inner
                .journal
                .checkpoint_fork_corruption(root, &binding, call)
                .map_err(map_journal)?
        {
            return Ok(ControlFlow::Break(receipt));
        }
        let evidence = match (&status, action) {
            (CheckpointPreparationStatus::Absent, CheckpointPreparationAction::Prepare) => None,
            (
                CheckpointPreparationStatus::Unknown(evidence),
                CheckpointPreparationAction::Observe,
            ) => Some(evidence.as_slice()),
            _ => return Ok(ControlFlow::Continue(status)),
        };
        let _gate = inner
            .host
            .acquire_data_gate(carrier.sandbox(), carrier.vm(), carrier.generation())?
            .ok_or(ApplicationError::Busy)?;
        if original.domain == CheckpointPreparationDomain::Restore {
            if inner
                .journal
                .bind_checkpoint_restore_fence(root, &binding, None, None)
                .map_err(map_journal)?
                != RestoreFenceStatus::Closed
            {
                return Err(ApplicationError::OutcomeUnknown);
            }
            require_restore_drain(&inner, &binding, None)?;
        }
        let driver = connect(&inner.host, &carrier, &process)?;
        let generation = carrier.generation();
        let reader = super::checkpoint_material::verified_checkpoint_carrier_reader(
            &inner.journal,
            destination,
            reader_profiles,
        )?;
        let readers = reader.as_ref().map(std::slice::from_ref);
        let observed = exchange_checkpoint_preparation(
            &mut inner,
            root,
            &binding,
            evidence,
            readers,
            historical,
            |io| guest.take().ok_or(JournalError::InvalidHostEvidence)?(&driver, generation, io),
        )?;
        // Transport completion alone cannot record new evidence for an exited
        // VMM or a recycled PID. The production connector verifies the same
        // process from committed Prepare/Activate both times.
        connect(&inner.host, &carrier, &process)?;
        match observed {
            PreparationExchange::Observed(observed) => {
                record_checkpoint_preparation(&mut inner, &binding, observed)
                    .map(ControlFlow::Continue)
                    .map_err(map_journal)
            }
            PreparationExchange::Changed(witness) => inner
                .journal
                .record_checkpoint_fork_corruption(
                    root,
                    &binding,
                    historical.ok_or(ApplicationError::Conflict)?,
                    witness,
                )
                .map(ControlFlow::Break)
                .map_err(map_journal),
        }
    }
}

fn validate_historical_claim(
    request: &CheckpointPreparationRequest<'_>,
    call: &HistoricalPrepareCall,
) -> Result<(), ApplicationError> {
    let original = request.original;
    let work = &original.reader;
    let claim = &call.material;
    let appropriate = match (&call.branches.action, call.selected.is_empty()) {
        (BranchControlAction::Start {}, true) => CheckpointPreparationAction::Prepare,
        (BranchControlAction::Observe {}, true) => CheckpointPreparationAction::Observe,
        (BranchControlAction::Start {}, false) => CheckpointPreparationAction::Read,
        _ => return Err(ApplicationError::Conflict),
    };
    if original.domain != CheckpointPreparationDomain::Fork
        || request.action != appropriate
        || !call.valid_for(request.context)
        || work.destination.as_ref() != Some(&claim.destination)
        || claim.reader != work.operation
        || claim.node != work.node
        || claim.checkpoint.as_str() != work.material.checkpoint.as_str()
        || claim.manifest != work.material.manifest
        || claim.adoption != work.material.adoption
        || call.original_prepare != original.original_prepare
    {
        return Err(ApplicationError::Conflict);
    }
    Ok(())
}

fn record_checkpoint_preparation<H: ControllerHost>(
    inner: &mut Inner<H>,
    binding: &PreparationBinding<'_>,
    observed: PreparationObservation,
) -> Result<CheckpointPreparationStatus, JournalError> {
    match observed? {
        ControlFlow::Continue(observations) => inner
            .journal
            .record_checkpoint_preparation(binding, observations),
        ControlFlow::Break(evidence)
            if binding.original.domain == CheckpointPreparationDomain::Restore =>
        {
            inner
                .journal
                .record_checkpoint_restore_refusal(binding, evidence)
        }
        ControlFlow::Break(_) => Err(JournalError::InvalidHostEvidence),
    }
}

fn exchange_checkpoint_preparation<H: ControllerHost>(
    inner: &mut Inner<H>,
    root: &Path,
    binding: &PreparationBinding<'_>,
    evidence: Option<&[Option<ContentDigest>]>,
    readers: Option<&[ContentDigest]>,
    historical: Option<&HistoricalPrepareCall>,
    guest: impl FnOnce(CheckpointPreparationIo<'_>) -> PreparationObservation,
) -> Result<PreparationExchange, ApplicationError> {
    let work = &binding.original.reader;
    match evidence {
        None => {
            inner
                .journal
                .claim_checkpoint_preparation(root, binding, readers)
                .map_err(map_journal)?;
            let mut materials = if let Some(call) = historical {
                match inner
                    .journal
                    .open_historical_checkpoint_reader(root, work, readers, &call.material)
                    .map_err(map_journal)?
                {
                    Ok(materials) => materials,
                    Err(witness) => return Ok(PreparationExchange::Changed(witness)),
                }
            } else {
                inner
                    .journal
                    .open_checkpoint_reader(root, work, readers)
                    .map_err(map_journal)?
                    .1
            };
            let mut permit = |ordinal, plan: &ContentDigest| {
                inner
                    .journal
                    .permit_checkpoint_prepare(binding, ordinal, plan)
            };
            Ok(PreparationExchange::Observed(guest(
                CheckpointPreparationIo::Prepare(&mut materials, &mut permit),
            )))
        }
        Some(evidence) => {
            inner
                .journal
                .require_checkpoint_preparation_reader(work, readers)
                .map_err(map_journal)?;
            // A lost corruption commit can leave the original claim with no
            // Prepare grant. Recheck only its seal metadata. A prior grant or
            // candidate observation leaves the original guest path in charge.
            if let Some(call) = historical
                && inner
                    .journal
                    .checkpoint_fork_undispatched(binding)
                    .map_err(map_journal)?
                && let Err(witness) = inner
                    .journal
                    .open_historical_checkpoint_reader(root, work, readers, &call.material)
                    .map_err(map_journal)?
            {
                return Ok(PreparationExchange::Changed(witness));
            }
            let mut permit = |ordinal, plan: &ContentDigest| {
                inner
                    .journal
                    .permit_checkpoint_prepare(binding, ordinal, plan)
            };
            Ok(PreparationExchange::Observed(guest(
                CheckpointPreparationIo::Observe(evidence, &mut permit),
            )))
        }
    }
}
