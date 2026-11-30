use super::{ApplicationError, ControllerApplication, ControllerHost, map_journal};
use crate::{
    CheckpointReadMaterial, JournalError,
    application::HostBranchParent,
    capture::SourceProcessIdentity,
    controller::{CheckpointPreparation, CheckpointPreparationStatus, PreparationBinding},
};
use sandproof_protocol::lifecycle::{AuthenticatedCenterContext, ContentDigest};
use std::path::Path;

/// The original protected worker chooses the operation to perform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckpointPreparationAction {
    Prepare,
    Observe,
    Read,
}

/// The guest adapter owns the original command and reply validation. Only a
/// newly committed claim can receive readers and actually send a prepare.
pub enum CheckpointPreparationIo<'a> {
    Prepare(&'a mut [CheckpointReadMaterial]),
    Observe(&'a [Option<ContentDigest>]),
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

    /// Resolve the original live carrier under the management lock and retain
    /// its native helper gate across prepare or read-only observation.
    ///
    /// An absent Read/Observe has no side effect. Retrying Prepare just reads
    /// that claim, including when the effect or a prior commit was ambiguous.
    ///
    /// # Errors
    /// Rejects foreign work, stale carrier/process, changed plans, storage
    /// faults or contradictory replies. The original claim and pin survive
    /// inconclusive or failed I/O.
    pub fn drive_checkpoint_preparation<B>(
        &self,
        context: &AuthenticatedCenterContext,
        root: &Path,
        original: &CheckpointPreparation,
        action: CheckpointPreparationAction,
        connect: impl Fn(&H, &HostBranchParent, &SourceProcessIdentity) -> Result<B, ApplicationError>,
        guest: impl FnOnce(
            &B,
            u64,
            CheckpointPreparationIo<'_>,
        ) -> Result<Vec<Option<ContentDigest>>, JournalError>,
    ) -> Result<CheckpointPreparationStatus, ApplicationError> {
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
        let binding = PreparationBinding {
            original,
            carrier: &carrier,
            process: &process,
        };
        let status = inner
            .journal
            .checkpoint_preparation(root, &binding)
            .map_err(map_journal)?;
        if !matches!(
            (&status, action),
            (
                CheckpointPreparationStatus::Absent,
                CheckpointPreparationAction::Prepare
            ) | (
                CheckpointPreparationStatus::Unknown(_),
                CheckpointPreparationAction::Observe
            )
        ) {
            return Ok(status);
        }
        let _gate = inner
            .host
            .acquire_data_gate(carrier.sandbox(), carrier.vm(), carrier.generation())?
            .ok_or(ApplicationError::Busy)?;
        let driver = connect(&inner.host, &carrier, &process)?;
        let generation = carrier.generation();
        let observed = match (&status, action) {
            (CheckpointPreparationStatus::Absent, CheckpointPreparationAction::Prepare) => {
                inner
                    .journal
                    .claim_checkpoint_preparation(root, &binding)
                    .map_err(map_journal)?;
                inner
                    .journal
                    .with_checkpoint_reader(root, work, |materials| {
                        guest(
                            &driver,
                            generation,
                            CheckpointPreparationIo::Prepare(materials),
                        )
                    })
                    .map_err(map_journal)?
            }
            (
                CheckpointPreparationStatus::Unknown(evidence),
                CheckpointPreparationAction::Observe,
            ) => {
                inner
                    .journal
                    .require_checkpoint_preparation_reader(work)
                    .map_err(map_journal)?;
                guest(
                    &driver,
                    generation,
                    CheckpointPreparationIo::Observe(evidence),
                )
                .map_err(map_journal)?
            }
            _ => return Ok(status),
        };
        // Transport completion alone cannot record new evidence for an exited
        // VMM or a recycled PID. The production connector verifies the same
        // process from committed Prepare/Activate both times.
        connect(&inner.host, &carrier, &process)?;
        inner
            .journal
            .record_checkpoint_preparation(&binding, observed)
            .map_err(map_journal)
    }
}
