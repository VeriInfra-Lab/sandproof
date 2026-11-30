use super::{ApplicationError, ControllerHost, HostLifecycle, JournalError};
use sandproof_controller_service::{
    CheckpointMaterialRetired, CheckpointMaterialWork, CheckpointReadMaterial,
    HostCheckpointAdoption, HostCheckpointMaterialPlan, HostCheckpointMaterialReservation,
    HostCheckpointMaterialStatus,
};
use sandproof_protocol::lifecycle::{AuthenticatedCenterContext, LifecycleAccessIdentity};
use std::{io::Read, path::PathBuf};

impl<H: ControllerHost + Send + 'static> HostLifecycle<H> {
    /// Admit the authenticated capture before its first guest dispatch.
    ///
    /// # Errors
    /// Refuses busy, mismatched, foreign or over-budget work.
    pub async fn reserve_checkpoint_materials(
        &self,
        context: AuthenticatedCenterContext,
        parent: LifecycleAccessIdentity,
        root: PathBuf,
        plan: HostCheckpointMaterialPlan,
    ) -> Result<HostCheckpointMaterialReservation, HostCheckpointMaterialStatus, ApplicationError>
    {
        let permit = self.work_permit(false)?;
        self.execute_blocking(permit, move |app| {
            app.reserve_checkpoint_materials(&context, &parent, &root, &plan)
        })
        .await
    }

    /// Accept the original protected capture stream under a retained host work
    /// permit. Streams are ordered as the manifest and each has its own EOF.
    /// The connector supplies the timeout and captures the original VM gate
    /// in the returned streams until the call ends.
    ///
    /// # Errors
    /// Refuses unreserved, changed or incomplete material and keeps unknown work.
    pub async fn receive_checkpoint_materials(
        &self,
        context: AuthenticatedCenterContext,
        parent: LifecycleAccessIdentity,
        root: PathBuf,
        plan: HostCheckpointMaterialPlan,
        inputs: Vec<Box<dyn Read + Send>>,
    ) -> Result<HostCheckpointAdoption, ApplicationError> {
        let permit = self.work_permit(false)?;
        self.execute_blocking(permit, move |app| {
            let mut inputs = inputs;
            let mut readers: Vec<&mut dyn Read> = inputs
                .iter_mut()
                .map(|input| &mut **input as &mut dyn Read)
                .collect();
            app.receive_checkpoint_materials(&context, &parent, &root, &plan, &mut readers)
        })
        .await
    }

    /// Query the original save and complete a durable seal without guest IO.
    ///
    /// # Errors
    /// Leaves ambiguous material charged and refuses foreign or changed plans.
    pub async fn reconcile_checkpoint_materials(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        plan: HostCheckpointMaterialPlan,
    ) -> Result<Option<HostCheckpointMaterialStatus>, ApplicationError> {
        let permit = self.work_permit(true)?;
        self.execute_blocking(permit, move |app| {
            app.reconcile_checkpoint_materials(&context, &root, &plan)
        })
        .await
    }

    /// Transfer the original saved graph to a protected restore importer.
    ///
    /// # Errors
    /// Verification or transfer failure retains the exact durable reader.
    pub async fn with_checkpoint_reader<T: Send + 'static>(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        work: CheckpointMaterialWork,
        transfer: impl FnOnce(&mut [CheckpointReadMaterial]) -> Result<T, JournalError> + Send + 'static,
    ) -> Result<T, ApplicationError> {
        let permit = self.work_permit(false)?;
        self.execute_blocking(permit, move |app| {
            app.with_checkpoint_reader(&context, &root, &work, transfer)
        })
        .await
    }

    /// Settle only the exact reader whose protected receiver finished.
    ///
    /// # Errors
    /// Refuses unknown or changed work and storage uncertainty.
    pub async fn finish_checkpoint_reader(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        work: CheckpointMaterialWork,
    ) -> Result<(), ApplicationError> {
        let permit = self.work_permit(true)?;
        self.execute_blocking(permit, move |app| {
            app.finish_checkpoint_reader(&context, &root, &work)
        })
        .await
    }

    /// Drive the authenticated cutoff and read a matching physical receipt.
    ///
    /// # Errors
    /// Unknown physical or transaction outcomes keep responsibility.
    pub async fn retire_checkpoint_materials(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        work: CheckpointMaterialWork,
    ) -> Result<Option<CheckpointMaterialRetired>, ApplicationError> {
        let permit = self.work_permit(true)?;
        self.execute_blocking(permit, move |app| {
            app.retire_checkpoint_materials(&context, &root, &work)
        })
        .await
    }
}
