use super::{ApplicationError, ControllerHost, HostLifecycle, JournalError};
use sandproof_controller_service::{
    CheckpointMaterialFile, CheckpointMaterialReaderReleased, CheckpointMaterialRetired,
    CheckpointMaterialRetirement, CheckpointMaterialWork, CheckpointReadMaterial,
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
    ) -> Result<HostCheckpointMaterialReservation, ApplicationError> {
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
    pub async fn receive_checkpoint_materials<R: Read>(
        &self,
        context: AuthenticatedCenterContext,
        parent: LifecycleAccessIdentity,
        root: PathBuf,
        plan: HostCheckpointMaterialPlan,
        connect: impl FnMut(usize, &CheckpointMaterialFile) -> Result<R, JournalError> + Send + 'static,
    ) -> Result<HostCheckpointAdoption, ApplicationError> {
        let permit = self.work_permit(false)?;
        self.execute_blocking(permit, move |app| {
            app.receive_checkpoint_materials(&context, &parent, &root, &plan, connect)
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
    ) -> Result<CheckpointMaterialReaderReleased, ApplicationError> {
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
        retirement: CheckpointMaterialRetirement,
    ) -> Result<Option<CheckpointMaterialRetired>, ApplicationError> {
        let permit = self.work_permit(true)?;
        self.execute_blocking(permit, move |app| {
            app.retire_checkpoint_materials(&context, &root, &retirement)
        })
        .await
    }
}

use sandproof_controller_service::CheckpointMaterialTarget;
use serde_json::{Value, json};
use std::fmt::Write as _;

/// Frame the exact protected guest capture operation selected by the host.
///
/// # Errors
/// Refuses a plan for another target, material or writer.
pub fn export_guest_request(
    original: &HostCheckpointMaterialPlan,
    capture: &Value,
    ordinal: usize,
) -> Result<Vec<u8>, JournalError> {
    let session = original.source.session.as_protocol_id().as_str();
    let (kind, target) = match &original.source.target {
        CheckpointMaterialTarget::Root => ("session", session),
        CheckpointMaterialTarget::Branch { sandbox } => ("branch", sandbox.as_str()),
    };
    if capture["kind"] != "capture"
        || capture["checkpoint_id"] != original.checkpoint.as_str()
        || capture["operation_id"] != original.source.writer.as_str()
        || capture["scope"] != original.scope.as_str()
        || capture["target"]
            != json!({
                "session_id": session, "kind": kind, "target_id": target,
                "generation": original.source.generation,
            })
        || ordinal >= original.files.len()
    {
        return Err(JournalError::InvalidHostEvidence);
    }
    Ok(serde_json::to_vec(&json!({
        "operation": "checkpoint_material_read", "version": 1,
        "plan": capture, "ordinal": ordinal,
    }))?)
}

/// Accept an export header only for the original capture and expected file.
///
/// # Errors
/// Missing, changed or unsupported headers cannot authorize reading bytes.
pub fn verify_guest_export(
    response: &[u8],
    capture: &Value,
    ordinal: usize,
    file: &CheckpointMaterialFile,
) -> Result<(), JournalError> {
    verify_guest_reply(
        response,
        &json!({
            "status": "stream", "plan": capture, "ordinal": ordinal, "file": file,
        }),
    )
}

/// Frame a self-contained v2 import of this preserved host manifest.
///
/// # Errors
/// Refuses a mismatched destination plan or unsupported external dependencies.
pub fn import_guest_request(
    source: &CheckpointReadMaterial,
    prepare: &Value,
) -> Result<Vec<u8>, JournalError> {
    let plan = source.plan();
    if !plan.physical_parents.is_empty() {
        return Err(JournalError::UnsupportedInput);
    }
    let mut expected_digest = String::new();
    for byte in plan.manifest_sha256()?.as_bytes() {
        write!(expected_digest, "{byte:02x}").expect("writing to String cannot fail");
    }
    if prepare["kind"] != "prepare"
        || prepare["checkpoint_id"] != plan.checkpoint.as_str()
        || prepare["scope"] != plan.scope.as_str()
        || prepare["material_sha256"] != expected_digest
    {
        return Err(JournalError::InvalidHostEvidence);
    }
    Ok(serde_json::to_vec(&json!({
        "operation": "checkpoint_material_import", "version": 2,
        "plan": prepare, "original_operation": plan.operation, "original_source": plan.source,
    }))?)
}

/// Write a complete framed v2 import while the socket stays bidirectional.
///
/// # Errors
/// Partial bytes or a failed flush leave the original import unresolved.
pub fn write_guest_import(
    source: &mut CheckpointReadMaterial,
    mut stream: impl std::io::Write,
) -> Result<(), JournalError> {
    let manifest = source.plan().manifest_sha256()?;
    source.write_import_payload(&mut stream)?;
    stream.write_all(b"SPC-END\0")?;
    stream.write_all(manifest.as_bytes())?;
    stream.flush()?;
    Ok(())
}

/// Confirm only the exact original guest import operation.
///
/// # Errors
/// Refuses any reply other than exact installation of the selected prepare.
pub fn verify_guest_import(response: &[u8], prepare: &Value) -> Result<(), JournalError> {
    verify_guest_reply(response, &json!({"status": "imported", "plan": prepare}))
}

fn verify_guest_reply(response: &[u8], expected: &Value) -> Result<(), JournalError> {
    if serde_json::from_slice::<Value>(response)? != *expected {
        return Err(JournalError::InvalidHostEvidence);
    }
    Ok(())
}

mod preparation;
