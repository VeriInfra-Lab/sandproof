use super::{ApplicationError, ControllerApplication, ControllerHost, map_journal};
use crate::{
    CheckpointMaterialFile, CheckpointMaterialReaderReleased, CheckpointMaterialRetired,
    CheckpointMaterialRetirement, CheckpointMaterialWork, CheckpointReadMaterial,
    ControllerJournal, HostCheckpointAdoption, HostCheckpointMaterialLimits,
    HostCheckpointMaterialPlan, HostCheckpointMaterialReservation, HostCheckpointMaterialStatus,
    JournalError,
};
use sandproof_protocol::{
    internal::NodeIdentity,
    lifecycle::{AuthenticatedCenterContext, ContentDigest, LifecycleAccessIdentity},
};
use std::{
    collections::BTreeSet,
    io::Read,
    num::NonZeroU64,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, PoisonError},
};

type CheckpointStageKey = (PathBuf, [u8; 32]);

static ACTIVE_CHECKPOINT_STAGES: LazyLock<Mutex<BTreeSet<CheckpointStageKey>>> =
    LazyLock::new(|| Mutex::new(BTreeSet::new()));

struct ActiveCheckpointStage {
    key: CheckpointStageKey,
}

impl ActiveCheckpointStage {
    fn acquire(root: &Path, digest: ContentDigest) -> Result<Self, ApplicationError> {
        let key = (root.to_path_buf(), *digest.as_bytes());
        let mut active = ACTIVE_CHECKPOINT_STAGES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !active.insert(key.clone()) {
            return Err(ApplicationError::Busy);
        }
        Ok(Self { key })
    }
}

impl Drop for ActiveCheckpointStage {
    fn drop(&mut self) {
        let mut active = ACTIVE_CHECKPOINT_STAGES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        active.remove(&self.key);
    }
}

impl<H: ControllerHost> ControllerApplication<H> {
    /// Retire terminal replay rows after the registered center closes its
    /// public request windows and explicitly releases the exact listed keys.
    ///
    /// # Errors
    /// Rejects another node, owner, regressing window, or inconsistent store.
    pub fn retire_checkpoint_history(
        &self,
        context: &AuthenticatedCenterContext,
        root: &Path,
        retirement: &crate::application::CheckpointHistoryRetirement,
    ) -> Result<usize, ApplicationError> {
        self.with_checkpoint_journal(context, &retirement.node, |journal| {
            journal
                .retire_checkpoint_history(root, retirement)
                .map_err(map_journal)
        })
    }

    fn with_checkpoint_journal<T>(
        &self,
        context: &AuthenticatedCenterContext,
        node: &NodeIdentity,
        apply: impl FnOnce(&mut ControllerJournal) -> Result<T, ApplicationError>,
    ) -> Result<T, ApplicationError> {
        if node != context.expected_node() || node.deployment_id != context.center().deployment {
            return Err(ApplicationError::Conflict);
        }
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        if !inner.journal.checkpoint_material_node_is_current(node) {
            return Err(ApplicationError::Conflict);
        }
        apply(&mut inner.journal)
    }

    /// Register the exclusively managed root during trusted host initialization.
    ///
    /// # Errors
    /// Refuses changed or invalid registration and unavailable storage.
    pub fn configure_checkpoint_materials(
        &self,
        root: &Path,
        limits: HostCheckpointMaterialLimits,
    ) -> Result<(), ApplicationError> {
        self.inner
            .lock()
            .map_err(|_| ApplicationError::Busy)?
            .journal
            .configure_checkpoint_materials(root, limits)
            .map_err(map_journal)
    }

    /// Reserve from the authenticated center's original accepted capture plan.
    ///
    /// # Errors
    /// Refuses foreign, stale, conflicting or over-budget work.
    pub fn reserve_checkpoint_materials(
        &self,
        context: &AuthenticatedCenterContext,
        parent: &LifecycleAccessIdentity,
        root: &Path,
        plan: &HostCheckpointMaterialPlan,
    ) -> Result<HostCheckpointMaterialReservation, ApplicationError> {
        self.with_checkpoint_journal(context, &plan.source.node, |journal| {
            journal
                .require_checkpoint_capture_parent(plan, parent, context, self.clock.now_ms()?)
                .map_err(map_journal)?;
            journal
                .reserve_checkpoint_materials(root, plan)
                .map_err(map_journal)
        })
    }

    /// Receive independent EOF-bounded artifact streams from the protected
    /// capture driver. The caller holds the original VM/worker gate and a
    /// finite I/O deadline until all reads and syncs finish.
    ///
    /// Releases `self.inner.lock()` across multi-GB vsock streaming, SHA-256
    /// hashing, disk writes, and `sync_all()` so other sandboxes are not stalled.
    ///
    /// # Errors
    /// Keeps the original responsibility if bytes, identity or storage fail.
    pub fn receive_checkpoint_materials<R: Read>(
        &self,
        context: &AuthenticatedCenterContext,
        parent: &LifecycleAccessIdentity,
        root: &Path,
        plan: &HostCheckpointMaterialPlan,
        connect: impl FnMut(usize, &CheckpointMaterialFile) -> Result<R, JournalError>,
    ) -> Result<HostCheckpointAdoption, ApplicationError> {
        if &plan.source.node != context.expected_node()
            || plan.source.node.deployment_id != context.center().deployment
        {
            return Err(ApplicationError::Conflict);
        }
        // Phase 1: short lock to validate parent/plan and register in-flight stage guard.
        let (digest, _stage_guard) = {
            let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
            if !inner
                .journal
                .checkpoint_material_node_is_current(&plan.source.node)
            {
                return Err(ApplicationError::Conflict);
            }
            inner
                .journal
                .require_checkpoint_capture_parent(plan, parent, context, self.clock.now_ms()?)
                .map_err(map_journal)?;
            match inner
                .journal
                .prepare_checkpoint_material_stage(root, plan)
                .map_err(map_journal)?
            {
                Ok(digest) => (digest, ActiveCheckpointStage::acquire(root, digest)?),
                Err(_) => {
                    return inner
                        .journal
                        .adopt_checkpoint_materials(root, plan)
                        .map_err(map_journal);
                }
            }
        };

        // Phase 2: unlocked heavy streaming, SHA-256 hashing, disk write, and sync.
        let staged =
            ControllerJournal::stage_checkpoint_material_files(root, digest, &plan.files, connect);

        // Phase 3: short lock to re-validate, commit seal, and adopt materials.
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        if !inner
            .journal
            .checkpoint_material_node_is_current(&plan.source.node)
        {
            ControllerJournal::discard_staged_checkpoint_material_result(root, digest, &staged);
            return Err(ApplicationError::Conflict);
        }
        if staged.is_ok()
            && let Err(error) = inner.journal.require_checkpoint_capture_parent(
                plan,
                parent,
                context,
                self.clock.now_ms()?,
            )
        {
            ControllerJournal::discard_staged_checkpoint_material_result(root, digest, &staged);
            return Err(map_journal(error));
        }
        inner
            .journal
            .finish_checkpoint_material_stage(root, plan, digest, staged)
            .map_err(map_journal)?;
        inner
            .journal
            .adopt_checkpoint_materials(root, plan)
            .map_err(map_journal)
    }

    /// Reconcile the original save without obtaining new guest streams.
    ///
    /// # Errors
    /// Refuses mismatched or unverifiable work and leaves the original charge.
    pub fn reconcile_checkpoint_materials(
        &self,
        context: &AuthenticatedCenterContext,
        root: &Path,
        plan: &HostCheckpointMaterialPlan,
    ) -> Result<Option<HostCheckpointMaterialStatus>, ApplicationError> {
        self.with_checkpoint_journal(context, &plan.source.node, |journal| {
            let status = journal
                .checkpoint_material_status(root, plan)
                .map_err(map_journal)?;
            if matches!(
                status.as_ref(),
                Some(
                    HostCheckpointMaterialStatus::Sealed | HostCheckpointMaterialStatus::Adopted(_)
                )
            ) {
                return journal
                    .adopt_checkpoint_materials(root, plan)
                    .map(|receipt| Some(HostCheckpointMaterialStatus::Adopted(Box::new(receipt))))
                    .map_err(map_journal);
            }
            Ok(status)
        })
    }

    /// Check the original Create template associated with a private fork carrier.
    ///
    /// # Errors
    /// Foreign, changed or unregistered carriers cannot run checkpoint work.
    pub fn require_checkpoint_fork_carrier(
        &self,
        context: &AuthenticatedCenterContext,
        claim: &sandproof_protocol::checkpoint::host::ForkReadIntent,
        descriptor: sandproof_protocol::lifecycle::ContentDigest,
    ) -> Result<crate::application::HostBranchParent, ApplicationError> {
        if claim.node != claim.destination.node {
            return Err(ApplicationError::Conflict);
        }
        self.require_checkpoint_preparation_carrier(
            context,
            &claim.destination,
            &claim.template_revision,
            descriptor,
        )
    }

    /// Resolve only the current carrier and its original committed template descriptor.
    ///
    /// # Errors
    /// Missing or changed authority, execution and template bindings fail closed.
    pub fn require_checkpoint_preparation_carrier(
        &self,
        context: &AuthenticatedCenterContext,
        destination: &LifecycleAccessIdentity,
        revision: &sandproof_protocol::ResourceId,
        descriptor: sandproof_protocol::lifecycle::ContentDigest,
    ) -> Result<crate::application::HostBranchParent, ApplicationError> {
        self.checkpoint_control_carrier(context, destination, revision, descriptor, false)
    }

    /// Resolve the same published Restore carrier through a newer lifecycle renewal.
    /// # Errors
    /// Missing original history, changed incarnation or expired carrier refuses.
    pub fn require_checkpoint_retirement_carrier(
        &self,
        context: &AuthenticatedCenterContext,
        destination: &LifecycleAccessIdentity,
        revision: &sandproof_protocol::ResourceId,
        descriptor: sandproof_protocol::lifecycle::ContentDigest,
    ) -> Result<crate::application::HostBranchParent, ApplicationError> {
        self.checkpoint_control_carrier(context, destination, revision, descriptor, true)
    }

    fn checkpoint_control_carrier(
        &self,
        context: &AuthenticatedCenterContext,
        destination: &LifecycleAccessIdentity,
        revision: &sandproof_protocol::ResourceId,
        descriptor: sandproof_protocol::lifecycle::ContentDigest,
        retiring: bool,
    ) -> Result<crate::application::HostBranchParent, ApplicationError> {
        self.with_checkpoint_journal(context, &destination.node, |journal| {
            let route = if retiring {
                journal
                    .checkpoint_restore_retirement_route(destination, context)
                    .map_err(map_journal)?
                    .ok_or(ApplicationError::NotFound)?
            } else {
                destination.clone()
            };
            let carrier = journal
                .require_checkpoint_reader_destination(&route, context, self.clock.now_ms()?)
                .map_err(map_journal)?;
            if !journal
                .checkpoint_validation_template_matches(&route, revision, &descriptor)
                .map_err(map_journal)?
            {
                return Err(ApplicationError::Conflict);
            }
            Ok(carrier)
        })
    }

    /// Stream the exact saved graph under the original restore/fork operation.
    ///
    /// # Errors
    /// Refuses unknown or closed work. Failed transfer retains the reader pin.
    pub fn with_checkpoint_reader<T>(
        &self,
        context: &AuthenticatedCenterContext,
        root: &Path,
        work: &CheckpointMaterialWork,
        transfer: impl FnOnce(&mut [CheckpointReadMaterial]) -> Result<T, JournalError>,
    ) -> Result<T, ApplicationError> {
        self.with_checkpoint_journal(context, &work.node, |journal| {
            if let Some(destination) = &work.destination {
                journal
                    .require_checkpoint_reader_destination(
                        destination,
                        context,
                        self.clock.now_ms()?,
                    )
                    .map_err(map_journal)?;
            }
            journal
                .with_checkpoint_reader(root, work, transfer)
                .map_err(map_journal)
        })
    }

    /// Finish the reader after verified installation or known receiver cleanup.
    ///
    /// # Errors
    /// Refuses unknown, foreign or mismatched readers.
    pub fn finish_checkpoint_reader(
        &self,
        context: &AuthenticatedCenterContext,
        root: &Path,
        work: &CheckpointMaterialWork,
    ) -> Result<CheckpointMaterialReaderReleased, ApplicationError> {
        self.with_checkpoint_journal(context, &work.node, |journal| {
            journal
                .finish_checkpoint_reader(root, work)
                .map_err(map_journal)
        })
    }

    /// Install the exact center cutoff and, once unheld, remove and sync the
    /// original local materials before returning the durable retirement.
    ///
    /// # Errors
    /// Unknown filesystem or commit results retain their original charge.
    pub fn retire_checkpoint_materials(
        &self,
        context: &AuthenticatedCenterContext,
        root: &Path,
        permit: &CheckpointMaterialRetirement,
    ) -> Result<Option<CheckpointMaterialRetired>, ApplicationError> {
        self.with_checkpoint_journal(context, &permit.host, |journal| {
            journal
                .retire_checkpoint_materials(root, permit, self.clock.now_ms()?)
                .map_err(map_journal)
        })
    }
}

use sandproof_protocol::checkpoint::host::{SaveCleanup, SaveDispatch, SaveGuestCleanup};

/// Retains the native VMM gate through capture and all independent readers.
pub struct CheckpointCaptureGate<B> {
    pub driver: B,
    _gate: std::fs::File,
}

/// Original staging driver, with independent process evidence for exit checks.
pub struct CheckpointStagingGate<B> {
    pub capture: CheckpointCaptureGate<B>,
    pub source: Option<crate::capture::SourceProcessIdentity>,
}

impl<H: ControllerHost> ControllerApplication<H> {
    /// Reopen only the original Save's management gate for staging retirement.
    ///
    /// # Errors
    /// Changed identity, an unconfirmed exit or an unavailable gate leaves the
    /// original obligation pending. No capture admission occurs here.
    pub fn prepare_checkpoint_staging_retirement<B>(
        &self,
        context: &AuthenticatedCenterContext,
        dispatch: &SaveDispatch,
        root: &Path,
        adoption: &HostCheckpointAdoption,
        validation_template: sandproof_protocol::lifecycle::ContentDigest,
        prepare: impl FnOnce(&H, &crate::application::HostBranchParent) -> Result<B, ApplicationError>,
    ) -> Result<Option<CheckpointStagingGate<B>>, ApplicationError> {
        if !dispatch.valid() || dispatch.parent.validate(context).is_err() {
            return Err(ApplicationError::Conflict);
        }
        let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        if !inner
            .journal
            .checkpoint_material_node_is_current(&dispatch.intent.node)
        {
            return Err(ApplicationError::Conflict);
        }
        let plan = inner
            .journal
            .checkpoint_capture_plan(root, &dispatch.intent)
            .map_err(map_journal)?
            .ok_or(ApplicationError::Conflict)?;
        adoption
            .for_save(&dispatch.intent, &plan)
            .map_err(map_journal)?;
        let status = inner
            .journal
            .checkpoint_material_status(root, &plan)
            .map_err(map_journal)?;
        if !matches!(status, Some(HostCheckpointMaterialStatus::Adopted(original)) if *original == *adoption)
        {
            return Err(ApplicationError::Conflict);
        }
        let Some(route) = inner
            .journal
            .checkpoint_staging_route(&dispatch.parent, context)
            .map_err(map_journal)?
        else {
            return Ok(None);
        };
        require_validation_template(&inner.journal, dispatch, validation_template)?;
        let native = inner
            .journal
            .current_branch_parent(&route, context, self.clock.now_ms()?)
            .map_err(map_journal)?;
        let gate = inner
            .host
            .acquire_checkpoint_gate(native.sandbox(), native.vm(), native.generation())?
            .ok_or(ApplicationError::Busy)?;
        let driver = prepare(&inner.host, &native)?;
        let source = inner
            .journal
            .source_for_capture::<H::Evidence>(native.sandbox())
            .ok();
        Ok(Some(CheckpointStagingGate {
            capture: CheckpointCaptureGate {
                driver,
                _gate: gate,
            },
            source,
        }))
    }

    /// Validate and reserve the original key and worst-case bytes before capture.
    ///
    /// # Errors
    /// Refuses a foreign parent, unavailable gate or an unapproved driver.
    pub fn prepare_checkpoint_capture<B>(
        &self,
        context: &AuthenticatedCenterContext,
        dispatch: &SaveDispatch,
        root: &Path,
        observe: bool,
        validation_template: sandproof_protocol::lifecycle::ContentDigest,
        prepare: impl FnOnce(
            &H,
            &crate::application::HostBranchParent,
        )
            -> Result<(B, crate::CheckpointMaterialVersionKey), ApplicationError>,
    ) -> Result<Option<CheckpointCaptureGate<B>>, ApplicationError> {
        if !dispatch.valid() {
            return Err(ApplicationError::Conflict);
        }
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        let native = inner
            .journal
            .current_branch_parent(&dispatch.parent, context, self.clock.now_ms()?)
            .map_err(map_journal)?;
        require_validation_template(&inner.journal, dispatch, validation_template)?;
        if observe
            && !inner
                .journal
                .checkpoint_capture_started(root, &dispatch.intent)
                .map_err(map_journal)?
        {
            return Ok(None);
        }
        let gate = inner
            .host
            .acquire_checkpoint_gate(native.sandbox(), native.vm(), native.generation())?
            .ok_or(ApplicationError::Busy)?;
        // For a replacement, reject an old or unresolved host route before
        // any guest command or capture reservation enters the journal.
        if let Some(route) = &dispatch.source_route {
            let sandproof_protocol::checkpoint::Action::Checkpoint { expected, .. } =
                &dispatch.intent.request.action
            else {
                return Err(ApplicationError::Conflict);
            };
            if inner
                .journal
                .checkpoint_restored_ingress_closed(&route.operation)
                .map_err(map_journal)?
            {
                return Err(ApplicationError::Conflict);
            }
            let process = inner
                .journal
                .source_for_capture::<H::Evidence>(native.sandbox())
                .map_err(map_journal)?;
            inner
                .journal
                .checkpoint_restored_branch_source(
                    root,
                    (&expected.execution, &dispatch.intent.operation),
                    route,
                    &native,
                    &process,
                )
                .map_err(map_journal)?;
        }
        let (driver, version) = prepare(&inner.host, &native)?;
        let backing = if observe {
            None
        } else {
            original_save_backing(&inner, &native, dispatch)?
        };
        let eligible = observe
            || inner
                .journal
                .admit_checkpoint_capture(
                    root,
                    &dispatch.intent,
                    Some(&version),
                    backing.as_ref().map(|backing| (dispatch, backing)),
                )
                .map_err(map_journal)?;
        Ok(eligible.then_some(CheckpointCaptureGate {
            driver,
            _gate: gate,
        }))
    }

    /// Read the original physical exit decision after committed host release.
    ///
    /// # Errors
    /// Refuses foreign authority, changed dispatch and an inconsistent store.
    pub fn checkpoint_save_exit(
        &self,
        context: &AuthenticatedCenterContext,
        dispatch: &SaveDispatch,
        root: &Path,
    ) -> Result<Option<sandproof_protocol::checkpoint::host::SaveExitCleanup>, ApplicationError>
    {
        if !dispatch.valid() || dispatch.parent.validate(context).is_err() {
            return Err(ApplicationError::Conflict);
        }
        self.with_checkpoint_journal(context, &dispatch.intent.node, |journal| {
            journal
                .checkpoint_save_exit(root, dispatch)
                .map_err(map_journal)
        })
    }

    /// Read a material plan reserved for this exact original capture.
    ///
    /// # Errors
    /// Refuses foreign authority or a changed capture.
    pub fn checkpoint_capture_plan(
        &self,
        context: &AuthenticatedCenterContext,
        dispatch: &SaveDispatch,
        root: &Path,
    ) -> Result<Option<HostCheckpointMaterialPlan>, ApplicationError> {
        if !dispatch.valid() || dispatch.parent.validate(context).is_err() {
            return Err(ApplicationError::Conflict);
        }
        self.with_checkpoint_journal(context, &dispatch.intent.node, |journal| {
            journal
                .checkpoint_capture_plan(root, &dispatch.intent)
                .map_err(map_journal)
        })
    }

    /// Read the exact durable host release, even after the original carrier
    /// is unavailable. This fact alone does not settle the guest capture.
    ///
    /// # Errors
    /// Refuses foreign authority, changed input and an inconsistent store.
    pub fn checkpoint_capture_cleanup(
        &self,
        context: &AuthenticatedCenterContext,
        dispatch: &SaveDispatch,
        root: &Path,
    ) -> Result<Option<SaveCleanup>, ApplicationError> {
        if !dispatch.valid() || dispatch.parent.validate(context).is_err() {
            return Err(ApplicationError::Conflict);
        }
        self.with_checkpoint_journal(context, &dispatch.intent.node, |journal| {
            journal
                .checkpoint_capture_cleanup(root, &dispatch.intent)
                .map_err(map_journal)
        })
    }

    /// Reacquire the original execution and gate for an already fenced capture.
    ///
    /// # Errors
    /// A changed or no longer available carrier cannot retire the capture.
    pub fn prepare_checkpoint_capture_cleanup<B>(
        &self,
        context: &AuthenticatedCenterContext,
        dispatch: &SaveDispatch,
        root: &Path,
        validation_template: sandproof_protocol::lifecycle::ContentDigest,
        prepare: impl FnOnce(&H, &crate::application::HostBranchParent) -> Result<B, ApplicationError>,
    ) -> Result<(CheckpointCaptureGate<B>, Vec<u8>), ApplicationError> {
        if !dispatch.valid() {
            return Err(ApplicationError::Conflict);
        }
        let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        let native = inner
            .journal
            .current_branch_parent(&dispatch.parent, context, self.clock.now_ms()?)
            .map_err(map_journal)?;
        require_validation_template(&inner.journal, dispatch, validation_template)?;
        let Some(cleanup) = inner
            .journal
            .checkpoint_capture_cleanup(root, &dispatch.intent)
            .map_err(map_journal)?
        else {
            return Err(ApplicationError::Conflict);
        };
        if cleanup.guest.is_some() {
            return Err(ApplicationError::Conflict);
        }
        let manifest = inner
            .journal
            .checkpoint_capture_failed_manifest(root, &cleanup)
            .map_err(map_journal)?
            .ok_or(ApplicationError::OutcomeUnknown)?;
        let gate = inner
            .host
            .acquire_checkpoint_gate(native.sandbox(), native.vm(), native.generation())?
            .ok_or(ApplicationError::Busy)?;
        let driver = prepare(&inner.host, &native)?;
        Ok((
            CheckpointCaptureGate {
                driver,
                _gate: gate,
            },
            manifest,
        ))
    }

    /// Persist a verified original guest release while the caller retains the
    /// original native gate.
    ///
    /// # Errors
    /// Refuses any changed binding, manifest or release evidence.
    pub fn confirm_checkpoint_capture_release(
        &self,
        context: &AuthenticatedCenterContext,
        dispatch: &SaveDispatch,
        root: &Path,
        cleanup: &SaveCleanup,
        evidence: SaveGuestCleanup,
    ) -> Result<SaveCleanup, ApplicationError> {
        if !dispatch.valid()
            || dispatch.parent.validate(context).is_err()
            || cleanup.intent != dispatch.intent
        {
            return Err(ApplicationError::Conflict);
        }
        self.with_checkpoint_journal(context, &dispatch.intent.node, |journal| {
            journal
                .confirm_checkpoint_capture_release(root, cleanup, evidence)
                .map_err(map_journal)
        })
    }
}

fn require_validation_template(
    journal: &ControllerJournal,
    dispatch: &SaveDispatch,
    digest: sandproof_protocol::lifecycle::ContentDigest,
) -> Result<(), ApplicationError> {
    if !journal
        .checkpoint_validation_template_matches(
            &dispatch.parent,
            &dispatch.intent.template_revision,
            &digest,
        )
        .map_err(map_journal)?
    {
        return Err(ApplicationError::Conflict);
    }
    Ok(())
}

impl<H: ControllerHost> ControllerApplication<H> {
    /// Read the scope and single-candidate bytes from the exact adopted manifest.
    ///
    /// # Errors
    /// Refuses a different owner, adoption, revision or registered node.
    pub fn checkpoint_restore_material_bounds(
        &self,
        context: &AuthenticatedCenterContext,
        root: &Path,
        work: &CheckpointMaterialWork,
        revision: &sandproof_protocol::ResourceId,
    ) -> Result<(sandproof_protocol::ResourceId, NonZeroU64), ApplicationError> {
        self.with_checkpoint_journal(context, &work.node, |journal| {
            journal
                .checkpoint_restore_material_bounds(root, work, revision)
                .map_err(map_journal)
        })
    }

    /// Attach the provisioned whole-root version to a verified original guest capture.
    /// The caller holds the live capture gate and has checked the full guest receipt.
    ///
    /// # Errors
    /// Refuses a foreign or unadmitted capture and an unregistered material version.
    pub fn bind_captured_whole_root_version(
        &self,
        context: &AuthenticatedCenterContext,
        dispatch: &SaveDispatch,
        root: &Path,
        plan: &mut HostCheckpointMaterialPlan,
        template: sandproof_protocol::lifecycle::ContentDigest,
    ) -> Result<(), ApplicationError> {
        if !dispatch.valid() || plan.operation != dispatch.intent.operation {
            return Err(ApplicationError::Conflict);
        }
        self.with_checkpoint_journal(context, &dispatch.intent.node, |journal| {
            journal
                .require_checkpoint_capture_parent(
                    plan,
                    &dispatch.parent,
                    context,
                    self.clock.now_ms()?,
                )
                .map_err(map_journal)?;
            require_validation_template(journal, dispatch, template)?;
            if !journal
                .checkpoint_capture_started(root, &dispatch.intent)
                .map_err(map_journal)?
            {
                return Err(ApplicationError::Conflict);
            }
            journal
                .bind_captured_whole_root_version(root, plan, template)
                .map_err(map_journal)
        })
    }

    /// Record a locally provisioned material version and any verified readers.
    ///
    /// # Errors
    /// Refuses changed or retired dependencies and unavailable storage.
    pub fn register_checkpoint_material_version(
        &self,
        root: &Path,
        descriptor: &crate::CheckpointMaterialVersion,
    ) -> Result<(), ApplicationError> {
        self.inner
            .lock()
            .map_err(|_| ApplicationError::Busy)?
            .journal
            .register_checkpoint_material_version(root, descriptor)
            .map_err(map_journal)
    }

    /// Read the exact saved material using the runtime pinned for this operation.
    ///
    /// # Errors
    /// Refuses unverified runtimes, unknown provenance and mismatched replays.
    pub fn with_versioned_checkpoint_reader<T>(
        &self,
        context: &AuthenticatedCenterContext,
        root: &Path,
        work: &CheckpointMaterialWork,
        available: &[sandproof_protocol::lifecycle::ContentDigest],
        transfer: impl FnOnce(
            &crate::CheckpointMaterialReadVersion,
            &mut [CheckpointReadMaterial],
        ) -> Result<T, JournalError>,
    ) -> Result<T, ApplicationError> {
        self.with_checkpoint_journal(context, &work.node, |journal| {
            if let Some(destination) = &work.destination {
                journal
                    .require_checkpoint_reader_destination(
                        destination,
                        context,
                        self.clock.now_ms()?,
                    )
                    .map_err(map_journal)?;
            }
            journal
                .with_versioned_checkpoint_reader(root, work, available, transfer)
                .map_err(map_journal)
        })
    }

    /// Close a material version after its last local material retirement.
    ///
    /// # Errors
    /// Refuses outstanding or unverifiable references.
    pub fn retire_checkpoint_material_version(
        &self,
        root: &Path,
        key: &crate::CheckpointMaterialVersionKey,
    ) -> Result<(), ApplicationError> {
        self.inner
            .lock()
            .map_err(|_| ApplicationError::Busy)?
            .journal
            .retire_checkpoint_material_version(root, key)
            .map_err(map_journal)
    }

    /// Close checkpoint usage of the dependency. This does not establish
    /// that a template is inactive or that a local replica has been removed.
    ///
    /// # Errors
    /// Refuses unresolved material, active versions and unknown dependencies.
    pub fn claim_checkpoint_material_dependency_retirement(
        &self,
        root: &Path,
        dependency: &sandproof_protocol::lifecycle::ContentDigest,
    ) -> Result<(), ApplicationError> {
        self.inner
            .lock()
            .map_err(|_| ApplicationError::Busy)?
            .journal
            .claim_checkpoint_material_dependency_retirement(root, dependency)
            .map_err(map_journal)
    }

    /// Bind one local replica to its original dependency cutoff.
    ///
    /// # Errors
    /// Refuses pending references, changed identity and unavailable authority.
    pub fn begin_checkpoint_dependency_release(
        &self,
        root: &Path,
        item: &crate::CheckpointDependencyRelease,
    ) -> Result<crate::CheckpointDependencyReleaseState, ApplicationError> {
        self.inner
            .lock()
            .map_err(|_| ApplicationError::Busy)?
            .journal
            .begin_checkpoint_dependency_release(root, item)
            .map_err(map_journal)
    }

    /// Accept the trusted physical manager's confirmation after directory sync.
    ///
    /// # Errors
    /// Refuses missing, mismatched and unverifiable original bindings.
    pub fn complete_checkpoint_dependency_release(
        &self,
        root: &Path,
        item: &crate::CheckpointDependencyRelease,
    ) -> Result<crate::CheckpointDependencyReleaseState, ApplicationError> {
        self.inner
            .lock()
            .map_err(|_| ApplicationError::Busy)?
            .journal
            .complete_checkpoint_dependency_release(root, item)
            .map_err(map_journal)
    }
}

pub(super) fn verified_checkpoint_carrier_reader(
    journal: &ControllerJournal,
    destination: &LifecycleAccessIdentity,
    readers: &[crate::CheckpointCarrierReader],
) -> Result<Option<sandproof_protocol::lifecycle::ContentDigest>, ApplicationError> {
    for reader in readers {
        if journal
            .checkpoint_validation_template_matches(
                destination,
                &reader.revision,
                &reader.descriptor,
            )
            .map_err(map_journal)?
        {
            return Ok(Some(reader.runtime));
        }
    }
    if readers.is_empty() {
        return Ok(None);
    }
    Err(ApplicationError::Conflict)
}

fn original_save_backing<H: ControllerHost>(
    inner: &super::Inner<H>,
    native: &crate::application::HostBranchParent,
    dispatch: &SaveDispatch,
) -> Result<Option<crate::HostSaveBacking>, ApplicationError> {
    use sandproof_protocol::checkpoint::{Action, TargetId, host::WHOLE_ROOT_SCOPE};
    if dispatch.intent.scope.as_str() != WHOLE_ROOT_SCOPE
        || !matches!(&dispatch.intent.request.action, Action::Checkpoint { expected, .. }
            if matches!(expected.execution.target, TargetId::Original { .. }))
        || inner
            .journal
            .bounded_host_config()
            .map_err(map_journal)?
            .is_none()
    {
        return Ok(None);
    }
    let Some(slot) = inner
        .journal
        .host_slot_context(native.sandbox())
        .map_err(map_journal)?
    else {
        return Ok(None);
    };
    if slot.binding.vm != native.vm() || slot.binding.generation != native.generation() {
        return Err(ApplicationError::Conflict);
    }
    let backing = inner.host.register_checkpoint_save_backing(&slot)?;
    if backing
        .as_ref()
        .is_some_and(|backing| backing.slot != slot || !backing.valid())
    {
        return Err(ApplicationError::Conflict);
    }
    Ok(backing)
}

impl<H: ControllerHost> ControllerApplication<H> {
    /// Settle the original fenced, unprepared Restore after native retirement.
    ///
    /// # Errors
    /// Unknown, stale or conflicting physical retirement yields no authority.
    pub fn finish_fenced_restore_after_terminal(
        &self,
        root: &Path,
        dispatch: &sandproof_protocol::checkpoint::restore::RestoreDispatch,
        terminal: &sandproof_protocol::lifecycle::TerminalLifecycleObservation,
        context: &AuthenticatedCenterContext,
        project: impl FnOnce(
            &crate::FencedRestorePlanInput,
        ) -> Result<crate::application::CheckpointPreparation, JournalError>,
    ) -> Result<Option<crate::FencedRestoreTerminalReceipt>, ApplicationError> {
        self.with_checkpoint_journal(context, &dispatch.carrier.node, |journal| {
            journal
                .finish_fenced_restore_after_terminal(
                    root,
                    dispatch,
                    terminal,
                    context,
                    project,
                    &mut crate::NeverCrash,
                )
                .map_err(map_journal)
        })
    }
    /// Settle only the issued Restore proved by the original native retirement.
    ///
    /// # Errors
    /// Changed identities, ambiguous evidence and uncertain commits preserve the reader.
    pub fn finish_dispatched_restore_after_terminal(
        &self,
        root: &Path,
        dispatch: &sandproof_protocol::checkpoint::restore::RestoreDispatch,
        observation: (
            &sandproof_protocol::lifecycle::TerminalLifecycleObservation,
            Option<ContentDigest>,
        ),
        context: &AuthenticatedCenterContext,
        project: impl FnOnce(
            &crate::FencedRestorePlanInput,
        ) -> Result<crate::application::CheckpointPreparation, JournalError>,
    ) -> Result<Option<crate::DispatchedRestoreTerminalReceipt>, ApplicationError> {
        self.with_checkpoint_journal(context, &dispatch.carrier.node, |journal| {
            journal
                .finish_dispatched_restore_after_terminal(
                    root,
                    dispatch,
                    observation,
                    context,
                    project,
                    &mut crate::NeverCrash,
                )
                .map_err(map_journal)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::tests_support::lifecycle_application::{
        self as v3,
        fixture::{State, TestEpoch},
    };
    use crate::{
        CheckpointMaterialFile, CheckpointMaterialKind, CheckpointMaterialSource,
        CheckpointMaterialTarget, HostCheckpointMaterialLimits, HostCheckpointMaterialPlan,
    };
    use sandproof_protocol::lifecycle::{LifecycleOperation, OperationKey};
    use sha2::{Digest, Sha256};
    use std::io;
    use std::os::unix::fs::DirBuilderExt as _;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    fn digest(bytes: &[u8]) -> ContentDigest {
        ContentDigest::from_sha256(Sha256::digest(bytes).into())
    }

    fn running_app(
        dir: &Path,
    ) -> (
        ControllerApplication<v3::fixture::TestHost>,
        AuthenticatedCenterContext,
        LifecycleAccessIdentity,
        PathBuf,
    ) {
        let root = dir.canonicalize().unwrap().join("materials");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        let db = dir.join("controller.db");
        let state = Arc::new(Mutex::new(State {
            epoch: TestEpoch::Matching,
            source: Some(crate::capture::SourceProcessIdentity {
                pid: 1234,
                start_time_ticks: 5678,
                boot_id: "fixture-boot".into(),
            }),
            ..State::default()
        }));
        let app = v3::application(&db, state, true);
        app.record_lifecycle_intent(&v3::request(), &v3::context())
            .unwrap();
        app.establish_lifecycle_host_epoch().unwrap();
        v3::advance(&app).unwrap();
        app.configure_checkpoint_materials(
            &root,
            HostCheckpointMaterialLimits {
                max_checkpoints: 4,
                max_bytes: 1_048_576,
            },
        )
        .unwrap();
        let req = v3::request();
        let LifecycleOperation::Create {
            target_incarnation, ..
        } = req.request.operation
        else {
            unreachable!();
        };
        let parent = LifecycleAccessIdentity {
            protocol_version: req.request.binding.protocol_version,
            center: req.center,
            node: req.request.binding.node,
            session: req.request.binding.session,
            operation: req.request.binding.key,
            accepted_version: req.accepted_version,
            incarnation: target_incarnation,
        };
        (app, v3::context(), parent, root)
    }

    fn plan_for(
        parent: &LifecycleAccessIdentity,
        id: &str,
        sequence: u64,
        payload: &[u8],
    ) -> HostCheckpointMaterialPlan {
        HostCheckpointMaterialPlan {
            operation: OperationKey {
                deployment: parent.operation.deployment.clone(),
                owner: parent.operation.owner.clone(),
                window: parent.operation.window,
                sequence: sequence.try_into().unwrap(),
            },
            accepted_request: format!(r#"{{"checkpoint":"{id}","sequence":{sequence}}}"#)
                .into_bytes(),
            checkpoint: id.try_into().unwrap(),
            source: CheckpointMaterialSource {
                node: parent.node.clone(),
                session: parent.session.clone(),
                target: CheckpointMaterialTarget::Root,
                incarnation: parent.incarnation,
                generation: NonZeroU64::new(1).unwrap(),
                capture: sequence.try_into().unwrap(),
                writer: "original-writer".try_into().unwrap(),
            },
            template_revision: "template-revision".try_into().unwrap(),
            template: digest(b"template"),
            scope: "workspace".try_into().unwrap(),
            tool: digest(b"tool"),
            whole_root_material: None,
            logical_parent: None,
            physical_parents: vec![],
            files: vec![
                CheckpointMaterialFile {
                    name: "process".try_into().unwrap(),
                    kind: CheckpointMaterialKind::ProcessImage,
                    bytes: NonZeroU64::new(payload.len() as u64).unwrap(),
                    sha256: digest(payload),
                },
                CheckpointMaterialFile {
                    name: "layer".try_into().unwrap(),
                    kind: CheckpointMaterialKind::FileLayer,
                    bytes: NonZeroU64::new(payload.len() as u64).unwrap(),
                    sha256: digest(payload),
                },
            ],
        }
    }

    struct BlockingReader {
        data: Vec<u8>,
        offset: usize,
        entered: Option<mpsc::Sender<()>>,
        release: mpsc::Receiver<()>,
    }

    impl Read for BlockingReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if let Some(entered) = self.entered.take() {
                entered.send(()).unwrap();
                self.release
                    .recv_timeout(Duration::from_secs(10))
                    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "test timeout"))?;
            }
            let remaining = &self.data[self.offset..];
            let n = remaining.len().min(buf.len());
            buf[..n].copy_from_slice(&remaining[..n]);
            self.offset += n;
            Ok(n)
        }
    }

    #[test]
    fn receive_checkpoint_materials_releases_lock_during_slow_stream() {
        let dir = tempfile::tempdir().unwrap();
        let (app, context, parent, root) = running_app(dir.path());
        let payload = b"checkpoint-memory-image-bytes".to_vec();
        let plan1 = plan_for(&parent, "cp-1", 10, &payload);
        let plan2 = plan_for(&parent, "cp-2", 11, b"unrelated-plan");
        assert_eq!(
            app.reserve_checkpoint_materials(&context, &parent, &root, &plan1)
                .unwrap(),
            HostCheckpointMaterialReservation::Accepted
        );

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let reader_payload = payload.clone();
        std::thread::scope(|scope| {
            let receiver = scope.spawn(|| {
                let mut blocking = Some(BlockingReader {
                    data: reader_payload.clone(),
                    offset: 0,
                    entered: Some(entered_tx),
                    release: release_rx,
                });
                app.receive_checkpoint_materials(&context, &parent, &root, &plan1, |index, _| {
                    if index == 0 {
                        Ok(
                            Box::new(blocking.take().ok_or(JournalError::InvalidHostEvidence)?)
                                as Box<dyn Read>,
                        )
                    } else {
                        Ok(Box::new(io::Cursor::new(reader_payload.clone())) as Box<dyn Read>)
                    }
                })
            });

            entered_rx.recv_timeout(Duration::from_secs(10)).unwrap();

            // While receiver is blocked inside Read::read, unrelated operations
            // must acquire ControllerApplication immediately without stalling.
            assert!(app.pending_workflows().unwrap().is_empty());
            assert_eq!(
                app.reconcile_checkpoint_materials(&context, &root, &plan1)
                    .unwrap(),
                Some(HostCheckpointMaterialStatus::Reserved)
            );
            assert_eq!(
                app.reserve_checkpoint_materials(&context, &parent, &root, &plan2)
                    .unwrap(),
                HostCheckpointMaterialReservation::Accepted
            );
            // Concurrent duplicate receive on the same plan fails fast with Busy.
            let dup = app.receive_checkpoint_materials(&context, &parent, &root, &plan1, |_, _| {
                Ok(io::Cursor::new(payload.clone()))
            });
            assert_eq!(dup, Err(ApplicationError::Busy));

            release_tx.send(()).unwrap();
            let adoption = receiver.join().unwrap().unwrap();
            assert_eq!(adoption.checkpoint, plan1.checkpoint);
        });
    }

    #[test]
    fn receive_checkpoint_materials_cleans_guard_after_failure_or_panic() {
        let dir = tempfile::tempdir().unwrap();
        let (app, context, parent, root) = running_app(dir.path());
        let payload = b"retryable-payload".to_vec();
        let plan = plan_for(&parent, "cp-retry", 12, &payload);
        assert_eq!(
            app.reserve_checkpoint_materials(&context, &parent, &root, &plan)
                .unwrap(),
            HostCheckpointMaterialReservation::Accepted
        );

        // Stream failure releases the in-flight guard cleanly.
        let err = app
            .receive_checkpoint_materials::<io::Cursor<Vec<u8>>>(
                &context,
                &parent,
                &root,
                &plan,
                |_, _| Err(JournalError::InvalidHostEvidence),
            )
            .unwrap_err();
        assert_eq!(err, ApplicationError::Busy);

        // Panic during connect releases the guard without poisoning ControllerApplication.
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = app.receive_checkpoint_materials::<io::Cursor<Vec<u8>>>(
                &context,
                &parent,
                &root,
                &plan,
                |_, _| panic!("simulated transport panic"),
            );
        }));
        assert!(panicked.is_err());

        // Subsequent retry succeeds cleanly.
        let adoption = app
            .receive_checkpoint_materials(&context, &parent, &root, &plan, |_, _| {
                Ok(io::Cursor::new(payload.clone()))
            })
            .unwrap();
        assert_eq!(adoption.checkpoint, plan.checkpoint);
    }
}
