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
use std::{
    collections::BTreeSet,
    ops::ControlFlow,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, PoisonError},
};

type CheckpointPreparationKey = (PathBuf, Vec<u8>);

static ACTIVE_CHECKPOINT_PREPARATIONS: LazyLock<Mutex<BTreeSet<CheckpointPreparationKey>>> =
    LazyLock::new(|| Mutex::new(BTreeSet::new()));

struct ActiveCheckpointPreparation {
    key: CheckpointPreparationKey,
}

impl ActiveCheckpointPreparation {
    fn acquire(root: &Path, operation: Vec<u8>) -> Result<Self, ApplicationError> {
        let key = (root.to_path_buf(), operation);
        let mut active = ACTIVE_CHECKPOINT_PREPARATIONS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !active.insert(key.clone()) {
            return Err(ApplicationError::Busy);
        }
        Ok(Self { key })
    }
}

impl Drop for ActiveCheckpointPreparation {
    fn drop(&mut self) {
        let mut active = ACTIVE_CHECKPOINT_PREPARATIONS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        active.remove(&self.key);
    }
}

enum PreparedExchange {
    Prepare(Vec<CheckpointReadMaterial>),
    Observe(Vec<Option<ContentDigest>>),
}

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
        let operation_key =
            serde_json::to_vec(&work.operation).map_err(|_| ApplicationError::Invalid)?;

        // Phase 1: short lock to validate carrier/plan/fences, acquire the host
        // gate + in-flight preparation guard, claim/open materials, and drop inner.
        let (carrier, process, branch, driver, generation, prepared, _prep_guard, _gate) = {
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
            let evidence = match (status, action) {
                (CheckpointPreparationStatus::Absent, CheckpointPreparationAction::Prepare) => None,
                (
                    CheckpointPreparationStatus::Unknown(evidence),
                    CheckpointPreparationAction::Observe,
                ) => Some(evidence),
                (other, _) => return Ok(ControlFlow::Continue(other)),
            };
            let prep_guard = ActiveCheckpointPreparation::acquire(root, operation_key)?;
            let gate = inner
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
            let prepared = match prepare_checkpoint_exchange(
                &mut inner,
                root,
                &binding,
                evidence,
                readers,
                historical,
            )? {
                Ok(prepared) => prepared,
                Err(witness) => {
                    connect(&inner.host, &carrier, &process)?;
                    return inner
                        .journal
                        .record_checkpoint_fork_corruption(
                            root,
                            &binding,
                            historical.ok_or(ApplicationError::Conflict)?,
                            witness,
                        )
                        .map(ControlFlow::Break)
                        .map_err(map_journal);
                }
            };
            (
                carrier,
                process,
                branch,
                driver,
                generation,
                prepared,
                prep_guard,
                gate,
            )
        };

        // Phase 2: unlocked heavy I/O (guest material import/observe). Only the
        // brief one-time prepare permit re-acquires `self.inner.lock()` in SQLite.
        let branch_scope = branch.as_ref().map(|(scope, _)| scope);
        let mut permit = |ordinal, plan: &ContentDigest| {
            let mut inner = self
                .inner
                .lock()
                .map_err(|_| JournalError::UnresolvedAction)?;
            let binding = PreparationBinding {
                branch: branch_scope,
                original,
                carrier: &carrier,
                process: &process,
            };
            inner
                .journal
                .permit_checkpoint_prepare(&binding, ordinal, plan)
        };
        let observed = match prepared {
            PreparedExchange::Prepare(mut materials) => guest(
                &driver,
                generation,
                CheckpointPreparationIo::Prepare(&mut materials, &mut permit),
            ),
            PreparedExchange::Observe(evidence) => guest(
                &driver,
                generation,
                CheckpointPreparationIo::Observe(&evidence, &mut permit),
            ),
        };

        // Phase 3: short lock to re-verify carrier/process/drain and record outcome.
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        let current_carrier = inner
            .journal
            .require_checkpoint_reader_destination(destination, context, self.clock.now_ms()?)
            .map_err(map_journal)?;
        if current_carrier != carrier
            || inner
                .journal
                .source_for_capture::<H::Evidence>(carrier.sandbox())
                .map_err(map_journal)?
                != process
        {
            return Err(ApplicationError::Conflict);
        }
        let binding = PreparationBinding {
            branch: branch_scope,
            original,
            carrier: &carrier,
            process: &process,
        };
        if original.domain == CheckpointPreparationDomain::Restore {
            require_restore_drain(&inner, &binding, None)?;
        }
        // Transport completion alone cannot record new evidence for an exited
        // VMM or a recycled PID. The production connector verifies the same
        // process from committed Prepare/Activate both times.
        connect(&inner.host, &carrier, &process)?;
        record_checkpoint_preparation(&mut inner, &binding, observed)
            .map(ControlFlow::Continue)
            .map_err(map_journal)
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

fn prepare_checkpoint_exchange<H: ControllerHost>(
    inner: &mut Inner<H>,
    root: &Path,
    binding: &PreparationBinding<'_>,
    evidence: Option<Vec<Option<ContentDigest>>>,
    readers: Option<&[ContentDigest]>,
    historical: Option<&HistoricalPrepareCall>,
) -> Result<Result<PreparedExchange, ContentDigest>, ApplicationError> {
    let work = &binding.original.reader;
    match evidence {
        None => {
            inner
                .journal
                .claim_checkpoint_preparation(root, binding, readers)
                .map_err(map_journal)?;
            let materials = if let Some(call) = historical {
                match inner
                    .journal
                    .open_historical_checkpoint_reader(root, work, readers, &call.material)
                    .map_err(map_journal)?
                {
                    Ok(materials) => materials,
                    Err(witness) => return Ok(Err(witness)),
                }
            } else {
                inner
                    .journal
                    .open_checkpoint_reader(root, work, readers)
                    .map_err(map_journal)?
                    .1
            };
            Ok(Ok(PreparedExchange::Prepare(materials)))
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
                return Ok(Err(witness));
            }
            Ok(Ok(PreparedExchange::Observe(evidence)))
        }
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
        CheckpointMaterialBinding, CheckpointMaterialFile, CheckpointMaterialKind,
        CheckpointMaterialSource, CheckpointMaterialTarget, CheckpointMaterialWork,
        HostCheckpointMaterialLimits, HostCheckpointMaterialPlan,
        HostCheckpointMaterialReservation,
    };
    use sandproof_protocol::lifecycle::{
        LifecycleAccessIdentity, LifecycleOperation, OperationKey,
    };
    use sha2::{Digest, Sha256};
    use std::io;
    use std::num::NonZeroU64;
    use std::os::unix::fs::DirBuilderExt as _;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    fn digest(bytes: &[u8]) -> ContentDigest {
        ContentDigest::from_sha256(Sha256::digest(bytes).into())
    }

    #[test]
    fn drive_checkpoint_preparation_releases_lock_during_guest_io() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("materials");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        let db = dir.path().join("controller.db");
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
        let context = v3::context();
        let payload = b"checkpoint-preparation-stream".to_vec();
        let plan = HostCheckpointMaterialPlan {
            operation: OperationKey {
                deployment: parent.operation.deployment.clone(),
                owner: parent.operation.owner.clone(),
                window: parent.operation.window,
                sequence: 20_u64.try_into().unwrap(),
            },
            accepted_request: br#"{"checkpoint":"prep-1","sequence":20}"#.to_vec(),
            checkpoint: "prep-1".try_into().unwrap(),
            source: CheckpointMaterialSource {
                node: parent.node.clone(),
                session: parent.session.clone(),
                target: CheckpointMaterialTarget::Root,
                incarnation: parent.incarnation,
                generation: NonZeroU64::new(1).unwrap(),
                capture: 20_u64.try_into().unwrap(),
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
                    sha256: digest(&payload),
                },
                CheckpointMaterialFile {
                    name: "layer".try_into().unwrap(),
                    kind: CheckpointMaterialKind::FileLayer,
                    bytes: NonZeroU64::new(payload.len() as u64).unwrap(),
                    sha256: digest(&payload),
                },
            ],
        };
        assert_eq!(
            app.reserve_checkpoint_materials(&context, &parent, &root, &plan)
                .unwrap(),
            HostCheckpointMaterialReservation::Accepted
        );
        let adoption = app
            .receive_checkpoint_materials(&context, &parent, &root, &plan, |_, _| {
                Ok(io::Cursor::new(payload.clone()))
            })
            .unwrap();

        let candidate_plan = digest(b"candidate-plan");
        let prepared_digest = digest(b"prepared-evidence");
        let adoption_digest = adoption.digest().unwrap();
        let preparation = CheckpointPreparation {
            reader: CheckpointMaterialWork {
                node: parent.node.clone(),
                operation: OperationKey {
                    deployment: parent.operation.deployment.clone(),
                    owner: parent.operation.owner.clone(),
                    window: parent.operation.window,
                    sequence: 21_u64.try_into().unwrap(),
                },
                material: CheckpointMaterialBinding {
                    checkpoint: adoption.checkpoint,
                    manifest: adoption.manifest_sha256,
                    adoption: adoption_digest,
                },
                destination: Some(parent),
            },
            domain: CheckpointPreparationDomain::Fork,
            restore_branch: None,
            source_route: None,
            original_prepare: digest(b"original-prepare"),
            runtime_id: "vm-fixture".try_into().unwrap(),
            runtime_generation: NonZeroU64::new(1).unwrap(),
            candidate_plans: vec![candidate_plan],
        };
        let request = CheckpointPreparationRequest {
            context: &context,
            root: &root,
            original: &preparation,
            action: CheckpointPreparationAction::Prepare,
            reader_profiles: &[],
        };

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let app_ref = &app;
        let request_ref = &request;
        std::thread::scope(|scope| {
            let driver = scope.spawn(move || {
                app_ref.drive_checkpoint_preparation(
                    request_ref,
                    |_, _, _| Ok(()),
                    |_, _, io| {
                        entered_tx.send(()).unwrap();
                        release_rx
                            .recv_timeout(Duration::from_secs(10))
                            .map_err(|_| JournalError::UnresolvedAction)?;
                        let CheckpointPreparationIo::Prepare(materials, permit) = io else {
                            return Err(JournalError::InvalidHostEvidence);
                        };
                        assert_eq!(materials.len(), 1);
                        assert!(permit(0, &candidate_plan)?);
                        Ok(ControlFlow::Continue(vec![Some(prepared_digest)]))
                    },
                )
            });

            entered_rx.recv_timeout(Duration::from_secs(10)).unwrap();

            // Unrelated application calls proceed without blocking while guest I/O runs.
            assert!(app.pending_workflows().unwrap().is_empty());
            // Concurrent Prepare sees the already-claimed Unknown state without blocking.
            assert_eq!(
                app.drive_checkpoint_preparation(
                    &request,
                    |_, _, _| Ok(()),
                    |_, _, _| unreachable!("should not run concurrently"),
                ),
                Ok(CheckpointPreparationStatus::Unknown(vec![None]))
            );
            // Concurrent Observe for the same in-flight operation fails fast with Busy.
            let observe_request = CheckpointPreparationRequest {
                action: CheckpointPreparationAction::Observe,
                ..request
            };
            assert_eq!(
                app.drive_checkpoint_preparation(
                    &observe_request,
                    |_, _, _| Ok(()),
                    |_, _, _| unreachable!("should not run concurrently"),
                ),
                Err(ApplicationError::Busy)
            );

            release_tx.send(()).unwrap();
            let status = driver.join().unwrap().unwrap();
            assert_eq!(
                status,
                CheckpointPreparationStatus::Prepared(vec![prepared_digest])
            );
        });
    }
}
