//! The protected guest capture and durable host adoption path.

use super::{ApplicationError, ControllerApplication, ControllerHost, HostLifecycle, JournalError};
use crate::checkpoint_material::{export_guest_request, verify_guest_export};
use sandproof_controller_service::{
    CheckpointMaterialFile, CheckpointMaterialKind, CheckpointMaterialSource,
    CheckpointMaterialTarget, CheckpointMaterialVersionKey, HostCheckpointMaterialPlan,
    HostCheckpointMaterialReservation, HostCheckpointMaterialStatus, application::HostBranchParent,
    capture::SourceProcessIdentity,
};
use sandproof_protocol::{
    ResourceId,
    checkpoint::{
        Action, TargetId,
        host::{
            SaveAdoption, SaveCleanup, SaveDispatch, SaveGuestCleanup, SaveOutcome,
            WHOLE_ROOT_SCOPE,
        },
    },
    lifecycle::{AuthenticatedCenterContext, ContentDigest},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fmt::Write as _,
    io::{Read, Write},
    num::{NonZeroU32, NonZeroU64},
    path::{Path, PathBuf},
};

/// Supplied only by trusted host template registration and boot identity.
pub struct CheckpointGuestBinding {
    pub revision: ResourceId,
    pub scope: ResourceId,
    pub template: ContentDigest,
    pub tool: ContentDigest,
    pub runtime: ResourceId,
    pub generation: NonZeroU64,
}

impl CheckpointGuestBinding {
    fn material_version(&self) -> CheckpointMaterialVersionKey {
        CheckpointMaterialVersionKey {
            template_revision: self.revision.clone(),
            template: self.template,
            scope: self.scope.clone(),
            tool: self.tool,
        }
    }
}

pub trait CheckpointGuestPort: Send + 'static {
    type Stream: Read;

    /// # Errors
    /// Unknown guest control results leave the original capture charged.
    fn capture(&self, request: &[u8]) -> Result<Vec<u8>, ApplicationError>;

    /// Bounded read-only diagnostic on the same original management connection.
    /// # Errors
    /// A missing diagnostic can never establish capture success or failure.
    fn capture_diagnostic(&self, _request: &[u8]) -> Result<Vec<u8>, ApplicationError> {
        Err(ApplicationError::OutcomeUnknown)
    }

    /// # Errors
    /// An invalid header, connection or deadline cannot supply artifact bytes.
    fn open_material(&self, request: &[u8]) -> Result<(Vec<u8>, Self::Stream), JournalError>;

    /// A transport failure does not establish that the original VM exited.
    /// Compare independently recorded process identity for this exact VM.
    fn original_process_exited(&self, _source: &SourceProcessIdentity) -> bool {
        false
    }

    /// One original failed-capture cleanup control exchange including its
    /// already durable byte-for-byte host manifest.
    ///
    /// # Errors
    /// Unsupported guests and ambiguous replies retain the original capture.
    fn capture_failure_cleanup(
        &self,
        _request: &[u8],
        _manifest: &[u8],
    ) -> Result<Vec<u8>, ApplicationError> {
        Err(ApplicationError::OutcomeUnknown)
    }
}

mod capture_diagnostic;

impl<H: ControllerHost + Send + 'static> HostLifecycle<H> {
    /// Adopt through the original capture API.
    ///
    /// # Errors
    /// A known failed adoption returns Failed. Use the outcome API for cleanup.
    pub async fn drive_checkpoint_capture<G: CheckpointGuestPort>(
        &self,
        context: AuthenticatedCenterContext,
        dispatch: SaveDispatch,
        root: PathBuf,
        observe: bool,
        validation_template: ContentDigest,
        prepare: impl FnOnce(
            &H,
            &HostBranchParent,
        ) -> Result<(G, CheckpointGuestBinding), ApplicationError>
        + Send
        + 'static,
    ) -> Result<Option<SaveAdoption>, ApplicationError> {
        match self
            .drive_checkpoint_save_outcome(
                context,
                dispatch,
                root,
                observe,
                validation_template,
                prepare,
            )
            .await?
        {
            Some(SaveOutcome::Adopted(adoption)) => Ok(Some(adoption)),
            Some(SaveOutcome::Cleanup(_) | SaveOutcome::SourceExited(_)) => {
                Err(ApplicationError::Failed)
            }
            None => Ok(None),
        }
    }

    /// Admit, capture and receive lazily opened, independently bounded streams
    /// while retaining the original VMM gate and host work permit.
    ///
    /// # Errors
    /// A mismatch or ambiguous crash retains the original durable charge.
    pub async fn drive_checkpoint_save_outcome<G: CheckpointGuestPort>(
        &self,
        context: AuthenticatedCenterContext,
        dispatch: SaveDispatch,
        root: PathBuf,
        observe: bool,
        validation_template: ContentDigest,
        prepare: impl FnOnce(
            &H,
            &HostBranchParent,
        ) -> Result<(G, CheckpointGuestBinding), ApplicationError>
        + Send
        + 'static,
    ) -> Result<Option<SaveOutcome>, ApplicationError> {
        // This guest revision exports complete image and layer artifacts. It
        // has no protocol for referencing parent artifacts on the host.
        if !dispatch.intent.physical_parents.is_empty() {
            return Err(ApplicationError::Conflict);
        }
        let permit = self.checkpoint_save_work_permit(&dispatch, observe)?;
        self.execute_blocking(permit, move |app| {
            if observe
                && let Some(receipt) = app.checkpoint_save_exit(&context, &dispatch, &root)?
            {
                return Ok(Some(SaveOutcome::SourceExited(Box::new(receipt))));
            }
            if let Some(cleanup) = app.checkpoint_capture_cleanup(&context, &dispatch, &root)? {
                if !observe || cleanup.guest.is_some() {
                    return Ok(Some(SaveOutcome::Cleanup(cleanup)));
                }
                return Ok(Some(reconcile_capture_cleanup(
                    app,
                    &context,
                    &dispatch,
                    &root,
                    validation_template,
                    cleanup,
                    prepare,
                )));
            }
            if observe
                && let Some(plan) = app.checkpoint_capture_plan(&context, &dispatch, &root)?
            {
                return reconcile_capture(
                    app,
                    &context,
                    &dispatch,
                    &root,
                    validation_template,
                    &plan,
                    prepare,
                );
            }
            let mut diagnostic = capture_diagnostic::Diagnostic::new(&dispatch, observe);
            diagnostic.note("host-gate", "started", None);
            let gate = app.prepare_checkpoint_capture(
                &context,
                &dispatch,
                &root,
                observe,
                validation_template,
                |host, parent| {
                    let driver = prepare(host, parent)?;
                    let identity = driver.1.material_version();
                    Ok((driver, identity))
                },
            );
            diagnostic.result("host-gate", &gate);
            let Some(gate) = gate? else {
                diagnostic.note("host-gate", "unavailable", None);
                return Ok(None);
            };
            let (guest, binding) = &gate.driver;
            let (capture, mut plan) =
                receive_capture_plan(guest, &dispatch, binding, observe, &mut diagnostic)?;
            if !reserve_capture_materials(
                app,
                &context,
                &dispatch,
                &root,
                &mut plan,
                validation_template,
                &diagnostic,
            )? {
                return Ok(None);
            }
            diagnostic.note("material-stream", "started", None);
            let result = app.receive_checkpoint_materials(
                &context,
                &dispatch.parent,
                &root,
                &plan,
                |ordinal, file| material_stream(guest, &plan, &capture, ordinal, file),
            );
            diagnostic.result("material-stream", &result);
            let receipt = match result {
                Ok(receipt) => receipt,
                Err(error) => {
                    if let Some(cleanup) =
                        app.checkpoint_capture_cleanup(&context, &dispatch, &root)?
                    {
                        return Ok(Some(SaveOutcome::Cleanup(cleanup)));
                    }
                    return Err(error);
                }
            };
            let receipt = receipt
                .for_save(&dispatch.intent, &plan)
                .map_err(|_| ApplicationError::OutcomeUnknown)?;
            let retired = retire_guest_staging(guest, &receipt, &plan, &capture)?;
            Ok(retired.then_some(SaveOutcome::Adopted(receipt)))
        })
        .await
    }

    fn checkpoint_save_work_permit(
        &self,
        dispatch: &SaveDispatch,
        observe: bool,
    ) -> Result<tokio::sync::OwnedSemaphorePermit, ApplicationError> {
        let permit = self.work_permit(observe);
        if permit.is_err() {
            capture_diagnostic::Diagnostic::new(dispatch, observe)
                .result("host-work-permit", &permit);
        }
        permit
    }
}

fn reconcile_capture_cleanup<H: ControllerHost, G: CheckpointGuestPort>(
    app: &ControllerApplication<H>,
    context: &AuthenticatedCenterContext,
    dispatch: &SaveDispatch,
    root: &Path,
    validation_template: ContentDigest,
    cleanup: SaveCleanup,
    prepare: impl FnOnce(&H, &HostBranchParent) -> Result<(G, CheckpointGuestBinding), ApplicationError>,
) -> SaveOutcome {
    let released = app
        .prepare_checkpoint_capture_cleanup(context, dispatch, root, validation_template, prepare)
        .and_then(|(gate, manifest)| {
            let (guest, binding) = &gate.driver;
            let evidence = retire_guest_capture(guest, dispatch, binding, &cleanup, &manifest)?;
            app.confirm_checkpoint_capture_release(context, dispatch, root, &cleanup, evidence)
        });
    // The committed local release stays queryable while guest or
    // journal completion is ambiguous.
    SaveOutcome::Cleanup(released.unwrap_or(cleanup))
}

// A sealed original plan may be reconciled after its source retires.
fn reconcile_capture<H: ControllerHost, G: CheckpointGuestPort>(
    app: &ControllerApplication<H>,
    context: &AuthenticatedCenterContext,
    dispatch: &SaveDispatch,
    root: &Path,
    validation_template: ContentDigest,
    plan: &HostCheckpointMaterialPlan,
    prepare: impl FnOnce(&H, &HostBranchParent) -> Result<(G, CheckpointGuestBinding), ApplicationError>,
) -> Result<Option<SaveOutcome>, ApplicationError> {
    let Some(HostCheckpointMaterialStatus::Adopted(adoption)) =
        app.reconcile_checkpoint_materials(context, root, plan)?
    else {
        return Ok(None);
    };
    let receipt = adoption
        .for_save(&dispatch.intent, plan)
        .map_err(|_| ApplicationError::OutcomeUnknown)?;
    let Some(gate) = app.prepare_checkpoint_staging_retirement(
        context,
        dispatch,
        root,
        &adoption,
        validation_template,
        prepare,
    )?
    else {
        // The original lifecycle release is already confirmed.
        return Ok(Some(SaveOutcome::Adopted(receipt)));
    };
    let (guest, binding) = &gate.capture.driver;
    if binding.template != plan.template || binding.tool != plan.tool {
        return Err(ApplicationError::Conflict);
    }
    let capture = guest_capture_plan(dispatch, binding)?;
    let retired = retire_guest_staging(guest, &receipt, plan, &capture)?
        || gate
            .source
            .as_ref()
            .is_some_and(|source| guest.original_process_exited(source));
    Ok(retired.then_some(SaveOutcome::Adopted(receipt)))
}

fn receive_capture_plan<G: CheckpointGuestPort>(
    guest: &G,
    dispatch: &SaveDispatch,
    binding: &CheckpointGuestBinding,
    observe: bool,
    diagnostic: &mut capture_diagnostic::Diagnostic<'_>,
) -> Result<(Value, HostCheckpointMaterialPlan), ApplicationError> {
    let capture = guest_capture_plan(dispatch, binding);
    match &capture {
        Ok(plan) => diagnostic.record_plan(plan),
        Err(_) => diagnostic.result("capture-plan", &capture),
    }
    let capture = capture?;
    let request = serde_json::to_vec(&json!({
        "operation": if observe { "checkpoint_observe" } else { "checkpoint_capture" },
        "version": 1, "plan": capture,
    }))
    .map_err(|_| ApplicationError::Invalid)?;
    diagnostic.note("guest-exchange", "started", None);
    let reply = guest.capture(&request);
    diagnostic.result("guest-exchange", &reply);
    if observe && reply.is_err() {
        diagnostic.observe_guest(guest, &capture, None);
    }
    let reply = reply?;
    let plan = material_plan(dispatch, binding, &capture, &reply);
    diagnostic.result("guest-receipt", &plan);
    if plan.is_err() {
        diagnostic.observe_guest(guest, &capture, Some(&reply));
    }
    Ok((capture, plan?))
}

fn reserve_capture_materials<H: ControllerHost>(
    app: &ControllerApplication<H>,
    context: &AuthenticatedCenterContext,
    dispatch: &SaveDispatch,
    root: &Path,
    plan: &mut HostCheckpointMaterialPlan,
    validation_template: ContentDigest,
    diagnostic: &capture_diagnostic::Diagnostic<'_>,
) -> Result<bool, ApplicationError> {
    if plan.scope.as_str() == WHOLE_ROOT_SCOPE {
        let bound = app.bind_captured_whole_root_version(
            context,
            dispatch,
            root,
            plan,
            validation_template,
        );
        diagnostic.result("host-version-bind", &bound);
        bound?;
    }
    let reserved = app.reserve_checkpoint_materials(context, &dispatch.parent, root, plan);
    diagnostic.result("host-material-reservation", &reserved);
    if reserved? == HostCheckpointMaterialReservation::Accepted {
        Ok(true)
    } else {
        diagnostic.note("host-material-reservation", "unavailable", None);
        Ok(false)
    }
}

fn retire_guest_staging<G: CheckpointGuestPort>(
    guest: &G,
    receipt: &SaveAdoption,
    plan: &HostCheckpointMaterialPlan,
    capture: &Value,
) -> Result<bool, ApplicationError> {
    let mut manifest = String::with_capacity(64);
    for byte in receipt.manifest.as_bytes() {
        write!(manifest, "{byte:02x}").map_err(|_| ApplicationError::Invalid)?;
    }
    let adoption = json!({"manifest_sha256": manifest, "files": plan.files});
    let request = serde_json::to_vec(&json!({
        "operation": "checkpoint_capture_retire", "version": 1,
        "plan": capture, "adoption": adoption,
    }))
    .map_err(|_| ApplicationError::Invalid)?;
    let expected = json!({
        "status": "retired", "version": 1, "plan": capture, "adoption": adoption,
    });
    // A lost, unknown or mismatched ack keeps the original dispatch pending.
    // Its next Observe reads the durable adoption and replays only retirement.
    Ok(guest.capture(&request).is_ok_and(|reply| {
        serde_json::from_slice::<Value>(&reply).is_ok_and(|reply| reply == expected)
    }))
}

fn retire_guest_capture<G: CheckpointGuestPort>(
    guest: &G,
    dispatch: &SaveDispatch,
    binding: &CheckpointGuestBinding,
    cleanup: &SaveCleanup,
    manifest: &[u8],
) -> Result<SaveGuestCleanup, ApplicationError> {
    let plan = guest_capture_plan(dispatch, binding)?;
    let mut digest = String::with_capacity(64);
    for byte in cleanup.manifest.as_bytes() {
        write!(digest, "{byte:02x}").expect("writing to String cannot fail");
    }
    for command in [
        "checkpoint_capture_failure_observe",
        "checkpoint_capture_failure_cleanup",
    ] {
        let request = serde_json::to_vec(&json!({
            "operation": command, "version": 2, "plan": plan, "manifest_sha256": digest,
        }))
        .map_err(|_| ApplicationError::OutcomeUnknown)?;
        let response = guest.capture_failure_cleanup(&request, manifest)?;
        if let Some(release) = verify_guest_capture_cleanup(&response, cleanup, &plan, &digest)? {
            return Ok(release);
        }
    }
    Err(ApplicationError::OutcomeUnknown)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptureReleaseSource {
    #[serde(rename = "pid")]
    _pid: NonZeroU32,
    #[serde(rename = "start_ticks")]
    _start_ticks: NonZeroU64,
    #[serde(rename = "pid_namespace")]
    _pid_namespace: NonZeroU64,
}

fn verify_guest_capture_cleanup(
    bytes: &[u8],
    cleanup: &SaveCleanup,
    plan: &Value,
    digest: &str,
) -> Result<Option<SaveGuestCleanup>, ApplicationError> {
    let parse = |_| ApplicationError::OutcomeUnknown;
    let reply: Value = serde_json::from_slice(bytes).map_err(parse)?;
    let mut expected = json!({
        "version": 1, "plan": plan, "operation": cleanup.intent.operation,
        "manifest_sha256": digest, "status": "unknown", "source": null,
    });
    if reply == expected {
        return Ok(None);
    }
    let _: CaptureReleaseSource = serde_json::from_value(reply["source"].clone()).map_err(parse)?;
    expected["source"] = reply["source"].clone();
    expected["status"] = "cleaned".into();
    if reply != expected {
        return Err(ApplicationError::OutcomeUnknown);
    }
    let hash = |fact| -> Result<ContentDigest, ApplicationError> {
        let canonical = serde_json::to_vec(&(fact, cleanup, &expected)).map_err(parse)?;
        Ok(ContentDigest::from_sha256(Sha256::digest(canonical).into()))
    };
    Ok(Some(SaveGuestCleanup {
        staging_retired: hash("checkpoint-guest-staging-retired-v1")?,
        source_continues: hash("checkpoint-guest-source-continues-v1")?,
    }))
}

fn guest_capture_plan(
    dispatch: &SaveDispatch,
    binding: &CheckpointGuestBinding,
) -> Result<Value, ApplicationError> {
    let intent = &dispatch.intent;
    let Action::Checkpoint { expected, .. } = &intent.request.action else {
        return Err(ApplicationError::Conflict);
    };
    if binding.revision != intent.template_revision
        || binding.scope != intent.scope
        || intent.storage_bytes.get() > i64::MAX.unsigned_abs()
    {
        return Err(ApplicationError::Conflict);
    }
    let execution = &expected.execution;
    let session = execution.session.as_protocol_id().as_str();
    let (kind, target) = match &execution.target {
        TargetId::Original { .. } => ("session", session),
        TargetId::Branch { branch } => ("branch", branch.as_str()),
    };
    for value in [
        session,
        target,
        binding.runtime.as_str(),
        binding.scope.as_str(),
        intent.checkpoint.as_str(),
    ] {
        if value.len() > 64
            || !value.as_bytes()[0].is_ascii_alphanumeric()
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(ApplicationError::Conflict);
        }
    }
    Ok(json!({
        "kind": "capture", "operation_id": intent.checkpoint, "runtime_id": binding.runtime,
        "generation": binding.generation, "checkpoint_id": intent.checkpoint,
        "target": {"session_id": session, "kind": kind, "target_id": target, "generation": execution.generation},
        "scope": intent.scope, "max_material_bytes": intent.storage_bytes,
    }))
}

fn material_plan(
    dispatch: &SaveDispatch,
    binding: &CheckpointGuestBinding,
    capture: &Value,
    reply: &[u8],
) -> Result<HostCheckpointMaterialPlan, ApplicationError> {
    let intent = &dispatch.intent;
    let Action::Checkpoint { expected, .. } = &intent.request.action else {
        return Err(ApplicationError::Conflict);
    };
    let value: Value =
        serde_json::from_slice(reply).map_err(|_| ApplicationError::OutcomeUnknown)?;
    let receipt = &value["receipt"];
    if value["version"] != 1
        || value["status"] != "captured"
        || value["plan"] != *capture
        || receipt["checkpoint_id"] != intent.checkpoint.as_str()
    {
        return Err(ApplicationError::OutcomeUnknown);
    }
    let files: Vec<CheckpointMaterialFile> = serde_json::from_value(receipt["files"].clone())
        .map_err(|_| ApplicationError::OutcomeUnknown)?;
    if !(2..=32).contains(&files.len())
        || files.iter().enumerate().any(|(ordinal, file)| {
            if ordinal == 0 {
                file.kind != CheckpointMaterialKind::ProcessImage || file.name.as_str() != "process"
            } else {
                file.kind != CheckpointMaterialKind::FileLayer
                    || file.name.as_str() != format!("layer-{:02}", ordinal - 1)
            }
        })
    {
        return Err(ApplicationError::Conflict);
    }
    if binding.scope.as_str() == WHOLE_ROOT_SCOPE
        && (receipt["workspace"] != "/" || files.len() != 2)
    {
        return Err(ApplicationError::OutcomeUnknown);
    }
    let total = files
        .iter()
        .try_fold(0_u64, |sum, file| sum.checked_add(file.bytes.get()));
    if !total.is_some_and(|n| (1..=intent.storage_bytes.get()).contains(&n)) {
        return Err(ApplicationError::QuotaExceeded);
    }
    let execution = &expected.execution;
    let target = match &execution.target {
        TargetId::Original { .. } => CheckpointMaterialTarget::Root,
        TargetId::Branch { branch } => CheckpointMaterialTarget::Branch {
            sandbox: branch.clone(),
        },
    };
    let checkpoint: ResourceId = intent
        .checkpoint
        .as_str()
        .try_into()
        .map_err(|_| ApplicationError::Conflict)?;
    Ok(HostCheckpointMaterialPlan {
        operation: intent.operation.clone(),
        accepted_request: serde_json::to_vec(intent).map_err(|_| ApplicationError::Invalid)?,
        source: CheckpointMaterialSource {
            node: intent.node.clone(),
            session: execution.session.clone(),
            target,
            incarnation: execution.incarnation,
            generation: execution.generation,
            capture: intent
                .operation
                .sequence
                .get()
                .try_into()
                .map_err(|_| ApplicationError::Conflict)?,
            writer: checkpoint.clone(),
        },
        checkpoint,
        template_revision: binding.revision.clone(),
        template: binding.template,
        scope: binding.scope.clone(),
        tool: binding.tool,
        logical_parent: None,
        physical_parents: Vec::new(),
        files,
        whole_root_material: None,
    })
}

fn material_stream<G: CheckpointGuestPort>(
    guest: &G,
    plan: &HostCheckpointMaterialPlan,
    capture: &Value,
    ordinal: usize,
    file: &CheckpointMaterialFile,
) -> Result<G::Stream, JournalError> {
    let request = export_guest_request(plan, capture, ordinal)?;
    let (reply, stream) = guest.open_material(&request)?;
    verify_guest_export(&reply, capture, ordinal, file)?;
    Ok(stream)
}
