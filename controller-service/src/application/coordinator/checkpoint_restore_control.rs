//! Protected control exchange for restore effects outside material preparation.

use super::{ApplicationError, ControllerApplication, ControllerHost, map_journal};
use crate::{
    JournalError,
    application::HostBranchParent,
    capture::SourceProcessIdentity,
    controller::{CheckpointPreparation, CheckpointPreparationStatus, PreparationBinding},
};
use sandproof_protocol::lifecycle::AuthenticatedCenterContext;
use std::path::Path;

impl<H: ControllerHost> ControllerApplication<H> {
    /// Run one bounded private restore control exchange under the original
    /// carrier/process gate. This does not create a reader or preparation claim.
    ///
    /// # Errors
    /// Refuses a changed carrier, node, private plan or uncertain evidence.
    pub fn with_checkpoint_restore_control<B, T>(
        &self,
        context: &AuthenticatedCenterContext,
        root: &Path,
        original: &CheckpointPreparation,
        connect: impl Fn(&H, &HostBranchParent, &SourceProcessIdentity) -> Result<B, ApplicationError>,
        apply: impl FnOnce(&B, CheckpointPreparationStatus) -> Result<T, JournalError>,
    ) -> Result<T, ApplicationError> {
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

        let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        let carrier = inner
            .journal
            .require_checkpoint_reader_destination(destination, context, self.clock.now_ms()?)
            .map_err(map_journal)?;
        if carrier.generation() != original.runtime_generation.get() {
            return Err(ApplicationError::Conflict);
        }
        let _gate = inner
            .host
            .acquire_data_gate(carrier.sandbox(), carrier.vm(), carrier.generation())?
            .ok_or(ApplicationError::Busy)?;
        let process = inner
            .journal
            .source_for_capture::<H::Evidence>(carrier.sandbox())
            .map_err(map_journal)?;
        let binding = PreparationBinding {
            original,
            carrier: &carrier,
            process: &process,
        };
        let prior = inner
            .journal
            .checkpoint_preparation(root, &binding)
            .map_err(map_journal)?;
        let driver = connect(&inner.host, &carrier, &process)?;
        let observed = apply(&driver, prior).map_err(map_journal)?;
        connect(&inner.host, &carrier, &process)?;
        Ok(observed)
    }
}
