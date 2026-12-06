//! Center-side records for durable training operations in the business envelope.
//! Values passed to host adapters are data. Only the authority can publish a
//! result, and only an authenticated original host can supply durable evidence.

mod activation;
mod evidence;
mod material;
mod save_cleanup;
pub(crate) use evidence::ReaderRelease;
pub use evidence::{
    CandidateEvidence, CheckpointWork, ForkPlacement, ForkRouteRegistration, RestoreSourceRelease,
    WorkPosition,
};
use evidence::{matches_candidates, nonzero};
pub use material::{
    CheckpointRetirementHost, MaterialCutoff, MaterialKind, MaterialParent, MaterialRetirement,
    MaterialRetirementProgress, MaterialRetirementReceipt, MaterialRetirementStatus,
};

use crate::historical_fork::HistoricalForkPlan;
use sandproof_center_core::{CenterState, DecisionError};
use sandproof_protocol::{
    ResourceId, TenantId,
    checkpoint::{
        Action, Checkpoint, CheckpointId, Completion, Failure, ForkSource, OperationView, Outcome,
        Request, TargetExecution, TargetId, TargetPrecondition,
        host::{WHOLE_ROOT_SCOPE, WholeRootSaveMaterial},
        restore::RestoreRouteIdentity,
    },
    internal::NodeIdentity,
    lifecycle::{ContentDigest, OperationKey, SessionId},
};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

mod restore;
pub(crate) use restore::restore_dispatch_in;
pub use restore::{CheckpointRestoreHost, CheckpointRestoreRecoveryHost, DispatchedRestoreExit};

// Includes all ordered candidate evidence, final receipt, and retirement
// state up front, so admitted work is not stranded by a later receipt.
const MAX_RECORD_BYTES: usize = 96 * 1024;
const MAX_FANOUT: usize =
    sandproof_controller_service::application::branching::MAX_HOT_FANOUT_BRANCHES as usize;

// These inputs predate the material-version receipt. Their public scope is
// always read from the original Save, independently of the current default.
pub(super) fn legacy_workspace_scope(scope: &ResourceId) -> bool {
    matches!(
        scope.as_str(),
        "workspace" | "training-workspace" | "training-workspace-v1"
    )
}

fn matches_save_operation(checkpoint: &CheckpointId, operation: &OperationKey) -> bool {
    checkpoint.as_str()
        == format!(
            "cp-{}-{:016x}-{:016x}",
            operation.owner.as_str(),
            operation.window.get(),
            operation.sequence.get()
        )
}

fn reserved_save_id(checkpoint: &CheckpointId) -> bool {
    fn hex_field(field: &str) -> bool {
        field.len() == 16
            && field
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    }
    let mut reversed = checkpoint.as_str().rsplitn(3, '-');
    reversed.next().is_some_and(hex_field)
        && reversed.next().is_some_and(hex_field)
        && reversed
            .next()
            .is_some_and(|prefix| prefix.starts_with("cp-") && prefix.len() > 3)
}

fn original_window_closed(center: &CenterState, operation: &OperationKey) -> bool {
    center
        .public_request_window(&operation.owner)
        .is_ok_and(|window| window.is_none_or(|current| current.get() > operation.window.get()))
}

/// Fixed protected capacity per deployment; owners have separate budgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointLimits {
    pub max_operations: u16,
    pub max_storage_bytes_per_owner: u64,
    pub max_executions_per_owner: u16,
    pub default_retention_ms: u64,
    pub max_retention_ms: u64,
    pub result_retention_ms: u64,
}

impl CheckpointLimits {
    fn valid(self) -> bool {
        self.max_operations != 0
            && self.max_storage_bytes_per_owner != 0
            && self.max_executions_per_owner != 0
            && self.default_retention_ms != 0
            && self.default_retention_ms <= self.max_retention_ms
            && self.result_retention_ms != 0
    }
}

/// Protected material retention for one registered owner within the deployment cap.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointOwnerRetention {
    pub owner: TenantId,
    pub default_retention_ms: u64,
    pub max_retention_ms: u64,
}

/// Proposed allocation from the protected caller. No proposal is used during replay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Allocation {
    Save {
        checkpoint: CheckpointId,
        scope: ResourceId,
        storage_bytes: u64,
    },
    Restore {
        execution: TargetExecution,
    },
    Fork {
        placement: ForkPlacement,
    },
}

/// Immutable host work. Compare the whole plan on observations, including the
/// original operation, target version and checkpoint source manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointPlan {
    pub operation: OperationKey,
    pub request: Request,
    pub host: NodeIdentity,
    pub allocation: Allocation,
    pub lifecycle_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_route: Option<RestoreRouteIdentity>,
    pub template_revision: ResourceId,
    pub input_manifest: Option<ContentDigest>,
    pub input_adoption: Option<ContentDigest>,
    pub checkpoint_expires_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub physical_parents: Vec<MaterialParent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub historical: Option<HistoricalAllocation>,
}

/// The batch and its original carrier ownership reserved in the same envelope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalAllocation {
    pub batch: HistoricalForkPlan,
    pub captured: TargetExecution,
    pub scope: ResourceId,
    pub managed_create: Option<OperationKey>,
}

/// A trusted receiver must report committed `SQLite` facts. Unknown transport
/// results leave the persisted dispatch claim in place.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostDisposition {
    Adopted {
        manifest: ContentDigest,
        adoption: ContentDigest,
        reserved_bytes: u64,
        physical_parents: Vec<MaterialParent>,
    },
    Prepared {
        candidates: Vec<CandidateEvidence>,
    },
    Activated {
        candidates: Vec<CandidateEvidence>,
        activation: ContentDigest,
    },
    ForkRouted {
        routes: Vec<ForkRouteRegistration>,
    },
    CleaningUp {
        evidence: ContentDigest,
    },
    Cleaned {
        reason: Failure,
        evidence: ContentDigest,
    },
}

/// The center's persisted restore choice. An absent row or storage error
/// supplies no permission to activate either execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoverySelection {
    Undecided,
    KeepSource,
    UseReplacement,
    TargetEnded,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointReceipt {
    pub plan: CheckpointPlan,
    pub disposition: HostDisposition,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum Progress {
    Queued {},
    Claimed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_anchor: Option<Box<SaveExitAnchor>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        restore_exit: Option<Box<restore::RestoreExitAnchor>>,
    },
    Decided {
        candidates: Vec<CandidateEvidence>,
    },
    CleaningUp {
        evidence: ContentDigest,
    },
    SaveCleaningUp {
        evidence: ContentDigest,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_anchor: Option<Box<SaveExitAnchor>>,
    },
    Finished {
        disposition: HostDisposition,
        result_expires_at_ms: u64,
    },
}

/// Bounded original authority retained with one unresolved Save. It grants no
/// physical evidence and is dropped when the original operation settles.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SaveExitAnchor {
    pub(crate) parent: sandproof_protocol::lifecycle::LifecycleAccessIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    destroy: Option<sandproof_protocol::lifecycle::TerminalLifecycleObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    branch: Option<save_cleanup::SaveBranchExit>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    plan: CheckpointPlan,
    progress: Progress,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_whole_root: Option<WholeRootSaveMaterial>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adopted_whole_root: Option<WholeRootSaveMaterial>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deletion: Option<Deletion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reader_release: Option<ReaderRelease>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_release: Option<RestoreSourceRelease>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    historical_executions: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    historical_material_corruption: Option<ContentDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retirement: Option<MaterialRetirementStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restore_activation: Option<activation::Activation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Deletion {
    operation: OperationKey,
    request: Request,
    result_expires_at_ms: u64,
}

impl Deletion {
    pub(crate) fn replay(&self, request: &Request, now_ms: u64) -> Result<(), DecisionError> {
        if self.request != *request {
            return Err(DecisionError::Conflict);
        }
        if now_ms >= self.result_expires_at_ms {
            return Err(DecisionError::NotFound);
        }
        Ok(())
    }

    fn view(&self, now_ms: u64) -> Option<OperationView> {
        let Action::Delete { checkpoint } = &self.request.action else {
            return None;
        };
        (now_ms < self.result_expires_at_ms).then(|| OperationView {
            operation: self.operation.clone(),
            outcome: Outcome::Ready {
                completion: Completion::Deleted {
                    checkpoint: checkpoint.clone(),
                },
            },
            result_expires_at_ms: Some(self.result_expires_at_ms),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CheckpointLedger {
    limits: CheckpointLimits,
    templates: Vec<ResourceId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    owner_retention: Vec<CheckpointOwnerRetention>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    whole_root: Option<WholeRootRegistrations>,
    records: Vec<Record>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WholeRootRegistration {
    revision: ResourceId,
    material: WholeRootSaveMaterial,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum WholeRootRegistrations {
    Single(WholeRootRegistration),
    Multiple(Vec<WholeRootRegistration>),
}

impl WholeRootRegistrations {
    fn entries(&self) -> &[WholeRootRegistration] {
        match self {
            Self::Single(entry) => std::slice::from_ref(entry),
            Self::Multiple(entries) => entries,
        }
    }
}

pub(crate) use restore::RestoreExitAnchor;

pub(crate) fn target(action: &Action) -> Option<&TargetPrecondition> {
    match action {
        Action::Checkpoint { expected, .. }
        | Action::Restore { expected, .. }
        | Action::Close { expected }
        | Action::Fork {
            source: ForkSource::Target { expected },
            ..
        } => Some(expected),
        _ => None,
    }
}

pub(crate) fn source(action: &Action) -> Option<&CheckpointId> {
    match action {
        Action::Restore { checkpoint, .. }
        | Action::Fork {
            source: ForkSource::Checkpoint { checkpoint },
            ..
        } => Some(checkpoint),
        _ => None,
    }
}

impl CheckpointPlan {
    pub(super) fn valid(&self) -> bool {
        if let Some(history) = &self.historical {
            let plan = &history.batch;
            let placement = plan.placement();
            let source = plan.source();
            if plan.operation() != &self.operation
                || placement.execution.environment.node != self.host
                || source.environment.template_revision != self.template_revision
                || history.captured.session != source.original_session
                || self.input_manifest != Some(source.material_digest)
                || self
                    .input_adoption
                    .is_none_or(|digest| *digest.as_bytes() == [0; 32])
                || plan.managed_parent() != history.managed_create.is_some()
                || history.managed_create.as_ref().is_some_and(|create| {
                    create == &self.operation
                        || create.owner != self.operation.owner
                        || create.deployment != self.operation.deployment
                })
                || !matches!(&self.request.action, Action::Fork {
                    source: ForkSource::Checkpoint { checkpoint }, ..
                } if checkpoint.as_str() == source.checkpoint.as_str())
                || !matches!(&self.allocation, Allocation::Fork { placement: original } if
                    original.batch == plan.batch_identity() && original.targets == placement.targets
                        && original.branches.len() == placement.targets.len()
                        && original.branches.iter().zip(&placement.targets).all(|(branch, target)|
                            branch.session == placement.execution.session
                                && branch.incarnation == placement.execution.incarnation
                                && matches!(&branch.target, TargetId::Branch { branch } if branch == &target.sandbox)))
            {
                return false;
            }
        }
        if self.operation.deployment != self.host.deployment_id
            || self.operation.window != self.request.window
            || self.operation.sequence != self.request.sequence
            || self.request.protocol_version != sandproof_protocol::checkpoint::PROTOCOL_VERSION
            || self.lifecycle_version.is_some() != target(&self.request.action).is_some()
            || self.input_manifest.is_some() != source(&self.request.action).is_some()
            || self.input_adoption.is_some() != self.input_manifest.is_some()
            || self.source_route.as_ref().is_some_and(|route| {
                !matches!(&self.request.action,
                    Action::Checkpoint { expected, .. } | Action::Restore { expected, .. }
                    if route.matches_branch_source(&expected.execution, &self.operation))
            })
            || !material::valid_parents(&self.physical_parents)
            || (!matches!(self.allocation, Allocation::Save { .. })
                && !self.physical_parents.is_empty())
        {
            return false;
        }
        match (&self.request.action, &self.allocation) {
            (Action::Checkpoint { .. }, Allocation::Save { storage_bytes, .. }) => {
                *storage_bytes > 0 && self.checkpoint_expires_at_ms.is_some()
            }
            (Action::Restore { expected, .. }, Allocation::Restore { execution }) => {
                self.checkpoint_expires_at_ms.is_none()
                    && execution.target == expected.execution.target
                    && execution.session == expected.execution.session
                    && execution.incarnation == expected.execution.incarnation
                    && expected.version.checked_add(1).is_some()
                    && expected.execution.generation.get().checked_add(1)
                        == Some(execution.generation.get())
            }
            (Action::Fork { count, .. }, Allocation::Fork { placement }) => {
                self.checkpoint_expires_at_ms.is_none()
                    && usize::from(count.get()) <= MAX_FANOUT
                    && placement.valid(*count)
            }
            _ => false,
        }
    }

    fn charges(&self) -> (u64, u16) {
        match &self.allocation {
            Allocation::Save { storage_bytes, .. } => (*storage_bytes, 0),
            Allocation::Restore { .. } => (0, 1),
            Allocation::Fork { placement } => (
                0,
                u16::try_from(placement.branches.len()).unwrap_or(u16::MAX),
            ),
        }
    }

    fn accepts(&self, disposition: &HostDisposition) -> bool {
        match disposition {
            HostDisposition::Adopted {
                reserved_bytes,
                manifest,
                adoption,
                physical_parents,
            } => {
                nonzero(*manifest)
                    && nonzero(*adoption)
                    && *physical_parents == self.physical_parents
                    && matches!(&self.allocation, Allocation::Save { storage_bytes, .. }
                        if (1..=*storage_bytes).contains(reserved_bytes))
            }
            HostDisposition::Prepared { candidates } => {
                matches_candidates(&self.allocation, candidates)
            }
            HostDisposition::Activated {
                candidates,
                activation,
            } => nonzero(*activation) && matches_candidates(&self.allocation, candidates),
            HostDisposition::ForkRouted { routes } => {
                matches!(&self.allocation, Allocation::Fork { .. })
                    && routes.iter().enumerate().all(|(index, route)| {
                        nonzero(route.registration)
                            && !routes[..index]
                                .iter()
                                .any(|previous| previous.registration == route.registration)
                    })
                    && matches_candidates(
                        &self.allocation,
                        &routes
                            .iter()
                            .map(|route| route.candidate.clone())
                            .collect::<Vec<_>>(),
                    )
            }
            HostDisposition::CleaningUp { evidence } => nonzero(*evidence),
            HostDisposition::Cleaned { reason, evidence } => {
                nonzero(*evidence)
                    && matches!(
                        (&self.allocation, reason),
                        (_, Failure::TargetEnded | Failure::CheckpointUnavailable)
                            | (
                                Allocation::Save { .. },
                                Failure::CaptureFailed | Failure::UnsupportedScope
                            )
                            | (Allocation::Restore { .. }, Failure::RestoreFailed)
                            | (Allocation::Fork { .. }, Failure::ForkFailed)
                    )
            }
        }
    }
}

impl Record {
    pub(crate) const fn plan(&self) -> &CheckpointPlan {
        &self.plan
    }

    pub(crate) const fn historical_material_corruption(&self) -> Option<ContentDigest> {
        self.historical_material_corruption
    }

    pub(crate) fn record_historical_material_corruption(&mut self, evidence: ContentDigest) {
        self.historical_material_corruption = Some(evidence);
    }

    fn valid_historical_material_corruption(&self) -> bool {
        self.historical_material_corruption.is_none_or(|confirmed| {
            self.plan.historical.is_some()
                && nonzero(confirmed)
                && match &self.progress {
                    Progress::CleaningUp { evidence } => *evidence == confirmed,
                    Progress::Finished {
                        disposition:
                            HostDisposition::Cleaned {
                                reason: Failure::CheckpointUnavailable,
                                ..
                            },
                        ..
                    } => true,
                    _ => false,
                }
        })
    }

    fn valid_historical_execution_count(&self) -> bool {
        self.historical_executions.is_none_or(|count| {
            self.plan.historical.is_some()
                && count <= self.plan.charges().1
                && matches!(
                    &self.progress,
                    Progress::Finished {
                        disposition: HostDisposition::ForkRouted { .. },
                        ..
                    }
                )
        })
    }

    pub(crate) fn material_retirement(&self) -> Option<&MaterialRetirementStatus> {
        self.retirement.as_ref()
    }

    fn adopted_bytes(&self) -> Option<u64> {
        match self.progress {
            Progress::Finished {
                disposition: HostDisposition::Adopted { reserved_bytes, .. },
                ..
            } => Some(reserved_bytes),
            _ => None,
        }
    }

    fn saved(&self) -> Option<(Checkpoint, ContentDigest, ContentDigest)> {
        let Progress::Finished {
            disposition:
                HostDisposition::Adopted {
                    manifest, adoption, ..
                },
            ..
        } = self.progress
        else {
            return None;
        };
        let Allocation::Save {
            checkpoint, scope, ..
        } = &self.plan.allocation
        else {
            return None;
        };
        Some((
            Checkpoint {
                checkpoint: checkpoint.clone(),
                captured: target(&self.plan.request.action)?.execution.clone(),
                template_revision: self.plan.template_revision.clone(),
                scope: scope.clone(),
                save_method: sandproof_protocol::checkpoint::SaveMethod::Physical,
                checkpoint_expires_at_ms: self.plan.checkpoint_expires_at_ms?,
            },
            manifest,
            adoption,
        ))
    }

    fn published_save(&self) -> Option<(Checkpoint, ContentDigest, ContentDigest)> {
        let saved = self.saved()?;
        self.accepts_save_material(self.adopted_whole_root)
            .then_some(saved)
    }

    pub(crate) fn can_claim(&self) -> bool {
        match &self.plan.allocation {
            Allocation::Save { scope, .. } => {
                legacy_workspace_scope(scope) || self.expected_whole_root.is_some()
            }
            _ => true,
        }
    }

    pub(crate) fn accepts_save_material(&self, material: Option<WholeRootSaveMaterial>) -> bool {
        match &self.plan.allocation {
            Allocation::Save { scope, .. } if legacy_workspace_scope(scope) => material.is_none(),
            Allocation::Save { scope, .. } if scope.as_str() == WHOLE_ROOT_SCOPE => {
                material.is_some() && self.expected_whole_root == material
            }
            _ => false,
        }
    }

    pub(crate) fn observe_save_material(&mut self, material: WholeRootSaveMaterial) {
        self.adopted_whole_root = Some(material);
    }

    pub(crate) fn view(&self, now_ms: u64) -> Option<OperationView> {
        let (outcome, result_expires_at_ms) = match &self.progress {
            Progress::Queued {} => (Outcome::Pending {}, None),
            Progress::Claimed { .. } | Progress::Decided { .. } => (Outcome::Reconciling {}, None),
            Progress::CleaningUp { .. } | Progress::SaveCleaningUp { .. } => {
                (Outcome::CleaningUp {}, None)
            }
            Progress::Finished {
                disposition,
                result_expires_at_ms,
            } => {
                if now_ms >= *result_expires_at_ms {
                    return None;
                }
                let outcome = match disposition {
                    HostDisposition::Adopted { .. } => self.published_save().map_or(
                        Outcome::Reconciling {},
                        |(checkpoint, _, _)| Outcome::Ready {
                            completion: Completion::Saved { checkpoint },
                        },
                    ),
                    HostDisposition::Activated { .. } | HostDisposition::ForkRouted { .. } => {
                        Outcome::Ready {
                            completion: match &self.plan.allocation {
                                Allocation::Restore { execution } => Completion::Restored {
                                    current: TargetPrecondition {
                                        execution: execution.clone(),
                                        version: target(&self.plan.request.action)?
                                            .version
                                            .checked_add(1)?,
                                    },
                                },
                                Allocation::Fork { placement } => Completion::Forked {
                                    branches: placement
                                        .branches
                                        .iter()
                                        .map(|execution| TargetPrecondition {
                                            execution: execution.clone(),
                                            version: placement.version,
                                        })
                                        .collect(),
                                },
                                Allocation::Save { .. } => return None,
                            },
                        }
                    }
                    HostDisposition::Cleaned { reason, .. } => Outcome::Failed { reason: *reason },
                    HostDisposition::CleaningUp { .. } | HostDisposition::Prepared { .. } => {
                        return None;
                    }
                };
                (outcome, Some(*result_expires_at_ms))
            }
        };
        Some(OperationView {
            operation: self.plan.operation.clone(),
            outcome,
            result_expires_at_ms,
        })
    }

    pub(crate) fn activated(&self) -> bool {
        matches!(
            self.progress,
            Progress::Finished {
                disposition: HostDisposition::Activated { .. } | HostDisposition::ForkRouted { .. },
                ..
            }
        )
    }

    pub(crate) fn fork_routes(&self) -> Option<&[ForkRouteRegistration]> {
        match &self.progress {
            Progress::Finished {
                disposition: HostDisposition::ForkRouted { routes },
                ..
            } => Some(routes),
            _ => None,
        }
    }

    fn source_retirement_pending(&self) -> bool {
        self.activated()
            && self.source_release.is_none()
            && matches!(self.plan.allocation, Allocation::Restore { .. })
    }

    fn reader_held(&self) -> bool {
        self.plan.input_adoption.is_some()
            && (!self.cleaned() || self.restore_carrier_exited())
            && self.reader_release.is_none()
    }

    pub(crate) fn work(&self) -> CheckpointWork {
        CheckpointWork {
            plan: self.plan.clone(),
            position: match &self.progress {
                Progress::Queued {} => WorkPosition::Queued,
                Progress::Claimed { .. } => WorkPosition::Claimed,
                Progress::Decided { candidates } => WorkPosition::Selected {
                    candidates: candidates.clone(),
                },
                Progress::CleaningUp { evidence } | Progress::SaveCleaningUp { evidence, .. } => {
                    WorkPosition::CleaningUp {
                        evidence: *evidence,
                    }
                }
                Progress::Finished { disposition, .. } => WorkPosition::Completed {
                    disposition: disposition.clone(),
                },
            },
            restore_selection: self.recovery_selection(),
            material_reader_held: self.reader_held(),
            restore_source_retirement_pending: self.source_retirement_pending(),
            material_retirement: self.retirement.clone(),
        }
    }

    fn valid_reader_release(&self, release: &ReaderRelease) -> bool {
        (self.activated() || self.restore_carrier_exited())
            && self.plan.operation == release.operation
            && source(&self.plan.request.action) == Some(&release.checkpoint)
            && self.plan.input_adoption == Some(release.adoption)
            && release
                .manifest
                .is_none_or(|manifest| self.plan.input_manifest == Some(manifest))
            && nonzero(release.evidence)
    }

    pub(crate) fn release_reader(
        &mut self,
        host: &NodeIdentity,
        release: &ReaderRelease,
    ) -> Result<(), DecisionError> {
        if &self.plan.host != host
            || release.manifest.is_none()
            || !self.valid_reader_release(release)
            || self
                .reader_release
                .as_ref()
                .is_some_and(|previous| previous.manifest.is_some() && previous != release)
        {
            return Err(DecisionError::Conflict);
        }
        self.reader_release = Some(release.clone());
        Ok(())
    }

    fn valid_source_release(&self, release: &RestoreSourceRelease) -> bool {
        self.activated()
            && matches!(&self.plan.request.action, Action::Restore { expected, .. }
            if expected.execution == release.execution)
            && self.plan.operation == release.operation
            && nonzero(release.evidence)
    }

    pub(crate) fn release_restore_source(
        &mut self,
        host: &NodeIdentity,
        release: &RestoreSourceRelease,
    ) -> Result<(), DecisionError> {
        if &self.plan.host != host
            || !self.valid_source_release(release)
            || self
                .source_release
                .as_ref()
                .is_some_and(|previous| previous != release)
        {
            return Err(DecisionError::Conflict);
        }
        self.source_release = Some(release.clone());
        Ok(())
    }

    pub(crate) fn claim(
        &mut self,
        exit_anchor: Option<Box<SaveExitAnchor>>,
        restore_exit: Option<Box<restore::RestoreExitAnchor>>,
    ) -> Result<CheckpointPlan, DecisionError> {
        if !matches!(self.progress, Progress::Queued {}) {
            return Err(DecisionError::Conflict);
        }
        self.progress = Progress::Claimed {
            exit_anchor,
            restore_exit,
        };
        Ok(self.plan.clone())
    }

    pub(crate) fn reconciling(&self) -> bool {
        matches!(
            self.progress,
            Progress::Claimed { .. }
                | Progress::Decided { .. }
                | Progress::CleaningUp { .. }
                | Progress::SaveCleaningUp { .. }
        )
    }

    pub(crate) fn recovery_selection(&self) -> Option<RecoverySelection> {
        if !matches!(self.plan.allocation, Allocation::Restore { .. }) {
            return None;
        }
        Some(match self.progress {
            Progress::Queued {} | Progress::Claimed { .. } => RecoverySelection::Undecided,
            Progress::Decided { .. }
            | Progress::Finished {
                disposition: HostDisposition::Activated { .. },
                ..
            } => RecoverySelection::UseReplacement,
            Progress::Finished {
                disposition:
                    HostDisposition::Cleaned {
                        reason: Failure::TargetEnded,
                        ..
                    },
                ..
            } => RecoverySelection::TargetEnded,
            Progress::CleaningUp { .. }
            | Progress::Finished {
                disposition: HostDisposition::Cleaned { .. },
                ..
            } => RecoverySelection::KeepSource,
            Progress::Finished { .. } | Progress::SaveCleaningUp { .. } => return None,
        })
    }

    pub(crate) fn decided(&self) -> bool {
        matches!(self.progress, Progress::Decided { .. })
    }

    fn settled(&self) -> bool {
        matches!(self.progress, Progress::Finished { .. })
    }

    fn cleaned(&self) -> bool {
        matches!(
            self.progress,
            Progress::Finished {
                disposition: HostDisposition::Cleaned { .. },
                ..
            }
        )
    }

    fn reclaimable(&self, center: &CenterState, now_ms: u64) -> bool {
        let carrier_still_owned = self.plan.historical.as_ref().is_some_and(|history| {
            history.managed_create.is_some()
                && center
                    .lifecycle_session(
                        &self.plan.operation.owner,
                        &history.batch.placement().execution.session,
                    )
                    .is_some_and(|record| !record.released())
        });
        let finished_without_material = self.cleaned()
            && !carrier_still_owned
            && (self.recovery_selection() != Some(RecoverySelection::TargetEnded)
                || !target(&self.plan.request.action).is_some_and(|target| {
                    center
                        .lifecycle_session(&self.plan.operation.owner, &target.execution.session)
                        .is_some()
                }));
        // A confirmed retirement settles the bytes and all backing edges. A
        // canonical ID remains fenced by its original key after the row goes.
        let retired_save = self.physically_retired()
            && self.saved().is_some_and(|(saved, _, _)| {
                matches_save_operation(&saved.checkpoint, &self.plan.operation)
            });
        (finished_without_material || retired_save)
            && !self.reader_held()
            && !self.source_retirement_pending()
            && self.view(now_ms).is_none()
            && original_window_closed(center, &self.plan.operation)
            && self.deletion.as_ref().is_none_or(|deletion| {
                now_ms >= deletion.result_expires_at_ms
                    && original_window_closed(center, &deletion.operation)
            })
    }

    pub(crate) fn is_duplicate(&self, receipt: &CheckpointReceipt) -> Result<bool, DecisionError> {
        if receipt.plan != self.plan || !self.plan.accepts(&receipt.disposition) {
            return Err(DecisionError::Conflict);
        }
        if self.restore_activation.is_some()
            && matches!(receipt.disposition, HostDisposition::Activated { .. })
        {
            return Err(DecisionError::Conflict);
        }
        match &self.progress {
            Progress::Queued {} | Progress::SaveCleaningUp { .. } => Err(DecisionError::Conflict),
            Progress::Finished {
                disposition: HostDisposition::Activated { candidates, .. },
                ..
            } if matches!(&receipt.disposition, HostDisposition::Prepared { candidates: older } if older == candidates) => {
                Ok(true)
            }
            Progress::Finished {
                disposition: HostDisposition::ForkRouted { routes },
                ..
            } if matches!(&receipt.disposition, HostDisposition::Prepared { candidates }
                if routes.iter().map(|route| &route.candidate).eq(candidates)) =>
            {
                Ok(true)
            }
            Progress::Finished { disposition, .. } if disposition != &receipt.disposition => {
                Err(DecisionError::Conflict)
            }
            Progress::Finished { .. } => Ok(true),
            Progress::CleaningUp { evidence } => match &receipt.disposition {
                HostDisposition::CleaningUp { evidence: original } if original == evidence => {
                    Ok(true)
                }
                HostDisposition::Cleaned { .. } => Ok(false),
                _ => Err(DecisionError::Conflict),
            },
            Progress::Decided { candidates } => match &receipt.disposition {
                HostDisposition::CleaningUp { .. } if self.plan.historical.is_some() => Ok(false),
                HostDisposition::Prepared {
                    candidates: original,
                } if original == candidates => Ok(true),
                HostDisposition::Activated {
                    candidates: original,
                    ..
                } if original == candidates
                    && matches!(self.plan.allocation, Allocation::Restore { .. }) =>
                {
                    Ok(false)
                }
                HostDisposition::ForkRouted { routes }
                    if routes.iter().map(|route| &route.candidate).eq(candidates) =>
                {
                    Ok(false)
                }
                _ => Err(DecisionError::Conflict),
            },
            Progress::Claimed { .. }
                if matches!(
                    receipt.disposition,
                    HostDisposition::Activated { .. } | HostDisposition::ForkRouted { .. }
                ) =>
            {
                Err(DecisionError::Conflict)
            }
            Progress::Claimed { .. } => Ok(false),
        }
    }

    pub(crate) fn observe(&mut self, receipt: &CheckpointReceipt, result_expires_at_ms: u64) {
        self.progress = match &receipt.disposition {
            HostDisposition::CleaningUp { evidence } => Progress::CleaningUp {
                evidence: *evidence,
            },
            HostDisposition::Prepared { candidates } => Progress::Decided {
                candidates: candidates.clone(),
            },
            _ => Progress::Finished {
                disposition: receipt.disposition.clone(),
                result_expires_at_ms,
            },
        };
    }
}

impl CheckpointLedger {
    pub(crate) fn new(
        limits: CheckpointLimits,
        templates: Vec<ResourceId>,
        mut owner_retention: Vec<CheckpointOwnerRetention>,
    ) -> Result<Self, DecisionError> {
        owner_retention.sort_unstable_by(|a, b| a.owner.as_str().cmp(b.owner.as_str()));
        let ledger = Self {
            limits,
            templates,
            owner_retention,
            whole_root: None,
            records: Vec::new(),
        };
        if !ledger.config_valid() {
            return Err(DecisionError::Invalid);
        }
        Ok(ledger)
    }

    pub(crate) fn register_whole_roots(
        &mut self,
        registrations: Vec<(ResourceId, WholeRootSaveMaterial)>,
    ) -> Result<(), DecisionError> {
        let mut entries: Vec<_> = registrations
            .into_iter()
            .map(|(revision, material)| WholeRootRegistration { revision, material })
            .collect();
        entries.sort_unstable_by(|left, right| left.revision.as_str().cmp(right.revision.as_str()));
        self.whole_root = match entries.len() {
            0 => None,
            1 => entries.pop().map(WholeRootRegistrations::Single),
            _ => Some(WholeRootRegistrations::Multiple(entries)),
        };
        self.config_valid()
            .then_some(())
            .ok_or(DecisionError::Invalid)
    }

    fn whole_root_material(&self, revision: &ResourceId) -> Option<WholeRootSaveMaterial> {
        self.whole_root
            .as_ref()?
            .entries()
            .iter()
            .find(|binding| &binding.revision == revision)
            .map(|binding| binding.material)
    }

    pub(crate) fn append_whole_root_from(
        &mut self,
        expected: &Self,
        revision: &ResourceId,
    ) -> Result<(), DecisionError> {
        let prior = self.whole_root.as_ref().ok_or(DecisionError::Conflict)?;
        let material = expected
            .whole_root_material(revision)
            .ok_or(DecisionError::Invalid)?;
        if self.templates.contains(revision) {
            return Err(DecisionError::Conflict);
        }
        let mut registrations: Vec<_> = prior
            .entries()
            .iter()
            .map(|entry| (entry.revision.clone(), entry.material))
            .collect();
        registrations.push((revision.clone(), material));
        self.templates.push(revision.clone());
        self.templates
            .sort_unstable_by(|left, right| left.as_str().cmp(right.as_str()));
        self.register_whole_roots(registrations)
    }

    fn config_valid(&self) -> bool {
        self.limits.valid()
            && self.whole_root.as_ref().is_none_or(|registration| {
                let entries = registration.entries();
                (matches!(registration, WholeRootRegistrations::Single(_))
                    || (2..=32).contains(&entries.len()))
                    && entries
                        .windows(2)
                        .all(|pair| pair[0].revision.as_str() < pair[1].revision.as_str())
                    && entries.iter().all(|entry| {
                        self.templates.contains(&entry.revision) && entry.material.valid()
                    })
            })
            && !self.templates.is_empty()
            && self
                .templates
                .iter()
                .enumerate()
                .all(|(index, template)| !self.templates[..index].contains(template))
            && self.owner_retention.iter().all(|policy| {
                policy.default_retention_ms > 0
                    && policy.default_retention_ms <= policy.max_retention_ms
                    && policy.max_retention_ms <= self.limits.max_retention_ms
            })
            && self
                .owner_retention
                .windows(2)
                .all(|pair| pair[0].owner.as_str() < pair[1].owner.as_str())
    }

    pub(crate) fn supports_template(&self, revision: &ResourceId) -> bool {
        self.templates.contains(revision)
    }

    pub(crate) const fn limits(&self) -> CheckpointLimits {
        self.limits
    }

    pub(crate) fn protected_configuration(&self) -> impl Serialize + '_ {
        #[derive(Serialize)]
        #[serde(untagged)]
        enum Configuration<'a> {
            Deployment(CheckpointLimits, &'a [ResourceId]),
            Owners(
                CheckpointLimits,
                &'a [ResourceId],
                &'a [CheckpointOwnerRetention],
            ),
            WholeRoot(
                CheckpointLimits,
                &'a [ResourceId],
                &'a [CheckpointOwnerRetention],
                &'a WholeRootRegistrations,
            ),
        }
        if let Some(whole_root) = &self.whole_root {
            Configuration::WholeRoot(
                self.limits,
                &self.templates,
                &self.owner_retention,
                whole_root,
            )
        } else if self.owner_retention.is_empty() {
            Configuration::Deployment(self.limits, &self.templates)
        } else {
            Configuration::Owners(self.limits, &self.templates, &self.owner_retention)
        }
    }

    pub(crate) fn material_retention(
        &self,
        owner: &TenantId,
        requested: Option<NonZeroU64>,
    ) -> Option<u64> {
        let (default, maximum) = self
            .owner_retention
            .iter()
            .find(|policy| policy.owner == *owner)
            .map_or(
                (
                    self.limits.default_retention_ms,
                    self.limits.max_retention_ms,
                ),
                |policy| (policy.default_retention_ms, policy.max_retention_ms),
            );
        let duration = requested.map_or(default, NonZeroU64::get);
        (duration <= maximum).then_some(duration)
    }

    pub(crate) fn required_bytes(&self) -> usize {
        usize::from(self.limits.max_operations) * MAX_RECORD_BYTES
    }

    pub(crate) fn find(&self, key: &OperationKey) -> Option<&Record> {
        self.records.iter().find(|row| row.plan.operation == *key)
    }

    pub(crate) fn find_mut(&mut self, key: &OperationKey) -> Option<&mut Record> {
        self.records
            .iter_mut()
            .find(|row| row.plan.operation == *key)
    }

    pub(crate) fn deletion(&self, key: &OperationKey) -> Option<&Deletion> {
        self.records
            .iter()
            .filter_map(|row| row.deletion.as_ref())
            .find(|entry| entry.operation == *key)
    }

    pub(crate) fn has_key(&self, key: &OperationKey) -> bool {
        self.find(key).is_some() || self.deletion(key).is_some()
    }

    pub(crate) fn operation(&self, key: &OperationKey, now_ms: u64) -> Option<OperationView> {
        self.find(key)
            .and_then(|row| row.view(now_ms))
            .or_else(|| self.deletion(key)?.view(now_ms))
    }

    pub(crate) fn logically_delete(
        &mut self,
        operation: OperationKey,
        request: &Request,
        now_ms: u64,
    ) -> Result<(), DecisionError> {
        let Action::Delete { checkpoint } = &request.action else {
            return Err(DecisionError::Invalid);
        };
        let row = self.records.iter_mut().find(|row| {
            row.plan.operation.owner == operation.owner
                && matches!(&row.plan.allocation, Allocation::Save { checkpoint: saved, .. } if saved == checkpoint)
                && row.saved().is_some()
        }).ok_or(DecisionError::NotFound)?;
        if row.deletion.is_some() || row.retirement.is_some() {
            return Err(DecisionError::NotFound);
        }
        // Space for this original logical operation was reserved when saving.
        // All physical charges and existing readers stay in the same envelope.
        row.deletion = Some(Deletion {
            operation,
            request: request.clone(),
            result_expires_at_ms: now_ms
                .checked_add(self.limits.result_retention_ms)
                .ok_or(DecisionError::Invalid)?,
        });
        Ok(())
    }

    pub(crate) fn checkpoint(
        &self,
        owner: &TenantId,
        id: &CheckpointId,
        now_ms: u64,
    ) -> Option<(Checkpoint, ContentDigest, ContentDigest, &NodeIdentity)> {
        self.records
            .iter()
            .filter(|row| {
                row.plan.operation.owner == *owner
                    && row.deletion.is_none()
                    && row.retirement.is_none()
            })
            .filter_map(|row| {
                row.published_save()
                    .map(|(saved, manifest, adoption)| (saved, manifest, adoption, &row.plan.host))
            })
            .find(|(checkpoint, _, _, _)| {
                checkpoint.checkpoint == *id && now_ms < checkpoint.checkpoint_expires_at_ms
            })
    }

    pub(crate) fn published_page(
        &self,
        owner: &TenantId,
        after: Option<&CheckpointId>,
        size: usize,
        now_ms: u64,
    ) -> Vec<Checkpoint> {
        let mut page: Vec<_> = self
            .records
            .iter()
            .filter(|row| {
                row.plan.operation.owner == *owner
                    && row.deletion.is_none()
                    && row.retirement.is_none()
            })
            .filter_map(Record::published_save)
            .map(|(saved, _, _)| saved)
            .filter(|saved| {
                now_ms < saved.checkpoint_expires_at_ms
                    && after.is_none_or(|id| saved.checkpoint.as_str() > id.as_str())
            })
            .collect();
        page.sort_unstable_by(|a, b| a.checkpoint.as_str().cmp(b.checkpoint.as_str()));
        page.truncate(size);
        page
    }

    pub(crate) fn unfinished_keys(&self) -> Vec<OperationKey> {
        self.records
            .iter()
            .filter(|row| {
                !row.settled()
                    || row.reader_held()
                    || row.source_retirement_pending()
                    || row
                        .retirement
                        .as_ref()
                        .is_some_and(|state| state.evidence.is_none())
            })
            .map(|row| row.plan.operation.clone())
            .collect()
    }

    pub(crate) fn unfinished_historical_keys(&self) -> Vec<OperationKey> {
        self.records
            .iter()
            .filter(|row| !row.settled() && row.plan.historical.is_some())
            .map(|row| row.plan.operation.clone())
            .collect()
    }

    pub(crate) fn unfinished_save_keys(&self) -> Vec<OperationKey> {
        self.records
            .iter()
            .filter(|row| !row.settled() && matches!(row.plan.allocation, Allocation::Save { .. }))
            .map(|row| row.plan.operation.clone())
            .collect()
    }

    pub(crate) fn pending_restore_preparations(&self) -> Vec<(OperationKey, NodeIdentity)> {
        self.records
            .iter()
            .filter(|row| {
                row.activated() && (row.source_retirement_pending() || row.reader_held())
                    || row.reader_held() && row.retired_restore_activation().is_some()
                    || !row.settled()
                        && matches!(
                            row.recovery_selection(),
                            Some(
                                RecoverySelection::Undecided
                                    | RecoverySelection::UseReplacement
                                    | RecoverySelection::KeepSource
                            )
                        )
            })
            .map(|row| (row.plan.operation.clone(), row.plan.host.clone()))
            .collect()
    }

    pub(crate) fn pins_save_source(
        &self,
        owner: &TenantId,
        session: &SessionId,
        now_ms: u64,
    ) -> bool {
        self.records.iter().any(|row| {
            row.reconciling()
                && row.plan.operation.owner == *owner
                && row
                    .plan
                    .checkpoint_expires_at_ms
                    .is_some_and(|at| now_ms < at)
                && matches!(&row.plan.request.action, Action::Checkpoint { expected, .. }
                    if expected.execution.session == *session)
        })
    }

    pub(crate) fn find_checkpoint_reader(&self, owner: &TenantId, id: &CheckpointId) -> bool {
        self.records.iter().any(|row| {
            row.plan.operation.owner == *owner
                && row.reader_held()
                && source(&row.plan.request.action) == Some(id)
        })
    }

    pub(crate) fn execution_generation(
        &self,
        owner: &TenantId,
        execution: &TargetExecution,
    ) -> u64 {
        self.records
            .iter()
            .filter(|row| row.plan.operation.owner == *owner && row.settled() && !row.cleaned())
            .filter_map(|row| match &row.plan.allocation {
                Allocation::Restore {
                    execution: replacement,
                } if same_execution_target(replacement, execution) => {
                    Some(replacement.generation.get())
                }
                _ => None,
            })
            .max()
            .unwrap_or(1)
    }

    pub(crate) fn retains_historical_batch(&self, operation: &OperationKey) -> bool {
        self.find(operation)
            .is_some_and(|row| row.plan.historical.is_some() && !row.settled())
    }

    pub(crate) fn shares_historical_batch(
        &self,
        batch: &crate::branch_batch::BranchBatchRecord,
    ) -> bool {
        let (operation, _, targets) = batch.recorded_plan();
        self.find(operation).is_some_and(|record| {
            record.plan.historical.as_ref().is_some_and(|history| {
                batch.matches_original_identity(&history.batch.batch_identity())
                    && history.batch.placement().targets == targets
            })
        })
    }

    pub(crate) fn reconcile_historical_executions(
        &mut self,
        batch: &crate::branch_batch::BranchBatchRecord,
    ) {
        if !self.shares_historical_batch(batch) {
            return;
        }
        if let Some(row) = self.find_mut(batch.recorded_plan().0)
            && matches!(
                &row.progress,
                Progress::Finished {
                    disposition: HostDisposition::ForkRouted { .. },
                    ..
                }
            )
        {
            row.historical_executions = u16::try_from(batch.reserved()).ok();
        }
    }

    pub(crate) fn queued_historical_plans(&self) -> impl Iterator<Item = &CheckpointPlan> {
        self.records.iter().filter_map(|row| {
            (matches!(row.progress, Progress::Queued {}) && row.plan.historical.is_some())
                .then_some(&row.plan)
        })
    }

    pub(crate) fn managed_parents(&self) -> impl Iterator<Item = &HistoricalAllocation> {
        self.records
            .iter()
            .filter_map(|row| row.plan.historical.as_ref())
            .filter(|history| history.managed_create.is_some())
    }

    pub(crate) fn blocks_session(&self, owner: &TenantId, session: &SessionId) -> bool {
        self.records.iter().any(|row| {
            row.plan.operation.owner == *owner
                && ((!row.settled()
                    && target(&row.plan.request.action)
                        .is_some_and(|exec| exec.execution.session == *session))
                    || (row.source_retirement_pending()
                        && target(&row.plan.request.action)
                            .is_some_and(|exec| exec.execution.session == *session))
                    || ((if row.plan.historical.is_some() {
                        !row.settled()
                    } else {
                        !row.cleaned()
                    }) && matches!(&row.plan.allocation, Allocation::Fork { placement }
                        if placement.batch.parent == *session)))
        })
    }

    pub(crate) fn route_fences(&self) -> Vec<(TenantId, TargetExecution)> {
        self.records
            .iter()
            .filter_map(|row| match &row.plan.request.action {
                Action::Restore { expected, .. }
                    if !row.cleaned()
                        || row.recovery_selection() == Some(RecoverySelection::TargetEnded) =>
                {
                    Some((row.plan.operation.owner.clone(), expected.execution.clone()))
                }
                _ => None,
            })
            .collect()
    }

    pub(crate) fn names_branch(&self, sandbox: &sandproof_protocol::SandboxId) -> bool {
        self.records.iter().any(|row| {
            matches!(&row.plan.allocation, Allocation::Fork { placement }
            if placement.branches.iter().any(|execution| {
                matches!(&execution.target, TargetId::Branch { branch } if branch == sandbox)
            }))
        })
    }

    pub(crate) fn holds_branch_port(&self, parent: &SessionId, port: std::num::NonZeroU16) -> bool {
        self.records.iter().any(|row| {
            row.holds_restore_port(parent, port)
                || (row.plan.historical.is_none()
                    && !row.cleaned()
                    && matches!(&row.plan.allocation,
                    Allocation::Fork { placement } if placement.batch.parent == *parent
                        && placement.targets.iter().any(|endpoint| endpoint.port == port)))
        })
    }

    fn charges(&self, owner: &TenantId) -> Option<(u64, u16)> {
        self.records
            .iter()
            .filter(|row| row.plan.operation.owner == *owner && !row.cleaned())
            .try_fold((0u64, 0u16), |(bytes, executions), row| {
                let (additional_bytes, additional_executions) = row.plan.charges();
                let additional_bytes = if row.physically_retired() {
                    0
                } else {
                    additional_bytes
                };
                let additional_executions = if row.source_release.is_some() {
                    0
                } else {
                    row.historical_executions.unwrap_or(additional_executions)
                };
                Some((
                    bytes.checked_add(additional_bytes)?,
                    executions.checked_add(additional_executions)?,
                ))
            })
    }

    fn has_room(&self, plan: &CheckpointPlan) -> bool {
        let Some((bytes, executions)) = self.charges(&plan.operation.owner) else {
            return false;
        };
        let (new_bytes, new_executions) = plan.charges();
        new_bytes
            <= self
                .limits
                .max_storage_bytes_per_owner
                .saturating_sub(bytes)
            && new_executions
                <= self
                    .limits
                    .max_executions_per_owner
                    .saturating_sub(executions)
    }

    pub(crate) fn reserve(
        &mut self,
        center: &CenterState,
        plan: CheckpointPlan,
        now_ms: u64,
    ) -> Result<(), DecisionError> {
        if !plan.valid() || !self.supports_template(&plan.template_revision) {
            return Err(DecisionError::Invalid);
        }
        if let Allocation::Save { checkpoint, .. } = &plan.allocation
            && reserved_save_id(checkpoint)
            && !matches_save_operation(checkpoint, &plan.operation)
        {
            return Err(DecisionError::Conflict);
        }
        let expected_whole_root = match &plan.allocation {
            Allocation::Save { scope, .. } if !legacy_workspace_scope(scope) => {
                if scope.as_str() != WHOLE_ROOT_SCOPE || !plan.physical_parents.is_empty() {
                    return Err(DecisionError::Conflict);
                }
                Some(
                    self.whole_root_material(&plan.template_revision)
                        .ok_or(DecisionError::Conflict)?,
                )
            }
            _ => None,
        };
        self.records.retain(|row| !row.reclaimable(center, now_ms));
        if self.records.len() >= usize::from(self.limits.max_operations) || !self.has_room(&plan) {
            return Err(DecisionError::Capacity);
        }
        if self.records.iter().any(|row| {
            conflicting_records(&row.plan, &plan)
                || matches!(&plan.allocation, Allocation::Fork { placement } if placement.targets.iter()
                    .any(|endpoint| row.holds_restore_port(&placement.batch.parent, endpoint.port)))
                || (!row.settled()
                    && row.plan.operation.owner == plan.operation.owner
                    && target(&row.plan.request.action)
                        .zip(target(&plan.request.action))
                        .is_some_and(|(a, b)| same_execution_target(&a.execution, &b.execution)))
        }) {
            return Err(DecisionError::Conflict);
        }
        self.records.push(Record {
            plan,
            progress: Progress::Queued {},
            expected_whole_root,
            adopted_whole_root: None,
            deletion: None,
            reader_release: None,
            source_release: None,
            historical_executions: None,
            historical_material_corruption: None,
            retirement: None,
            restore_activation: None,
        });
        Ok(())
    }

    pub(crate) fn valid_for(&self, center: &CenterState) -> bool {
        self.config_valid()
            && self.owner_retention.iter().all(|policy| center.tenant_is_registered(&policy.owner))
            && self.records.len() <= usize::from(self.limits.max_operations)
            && self.records.iter().enumerate().all(|(index, row)| {
                let plan = &row.plan;
                let Some((bytes, executions)) = self.charges(&plan.operation.owner) else {
                    return false;
                };
                plan.valid()
                    && row.valid_historical_material_corruption()
                    && self.supports_template(&plan.template_revision)
                    && row.expected_whole_root.is_none_or(|material| {
                        (self.whole_root_material(&plan.template_revision) == Some(material)) && matches!(&plan.allocation, Allocation::Save { scope, .. }
                            if scope.as_str() == WHOLE_ROOT_SCOPE && plan.physical_parents.is_empty())
                    })
                    && row.adopted_whole_root.is_none_or(|material| {
                        row.expected_whole_root == Some(material)
                            && matches!(row.progress, Progress::Finished {
                                disposition: HostDisposition::Adopted { .. }, ..
                            })
                    })
                    && &plan.operation.deployment == center.deployment()
                    && !center.has_lifecycle_key(&plan.operation)
                    && row.reader_release.as_ref().is_none_or(|release| row.valid_reader_release(release))
                    && row.source_release.as_ref().is_none_or(|release| row.valid_source_release(release))
                    && row.valid_retirement()
                    && row.valid_restore_activation()
                    && row.valid_historical_execution_count()
                    && (!row.reader_held() || self.records[..index].iter().any(|parent| {
                        parent.plan.host == plan.host && parent.plan.operation.owner == plan.operation.owner
                            && parent.retirement.is_none()
                            && parent.saved().is_some_and(|(saved, manifest, adoption)| {
                                source(&plan.request.action) == Some(&saved.checkpoint)
                                    && plan.input_manifest == Some(manifest) && plan.input_adoption == Some(adoption)
                            })
                    }))
                    && (!row.holds_parents() || plan.physical_parents.iter().all(|edge| {
                        self.records[..index].iter().any(|parent| {
                            parent.plan.host == plan.host && parent.plan.operation.owner == plan.operation.owner
                                && parent.retirement.is_none()
                                && parent.saved().is_some_and(|(saved, _, adoption)| {
                                    saved.checkpoint == edge.checkpoint && adoption == edge.adoption
                                })
                        })
                    }))
                    && row.deletion.as_ref().is_none_or(|deleted| {
                        deleted.operation.owner == plan.operation.owner
                            && deleted.operation.deployment == plan.operation.deployment
                            && deleted.operation.window == deleted.request.window
                            && deleted.operation.sequence == deleted.request.sequence
                            && deleted.operation != plan.operation
                            && deleted.request.protocol_version == sandproof_protocol::checkpoint::PROTOCOL_VERSION
                            && deleted.result_expires_at_ms > 0
                            && !center.has_lifecycle_key(&deleted.operation)
                            && row.saved().is_some_and(|(saved, _, _)| {
                                matches!(&deleted.request.action, Action::Delete { checkpoint } if saved.checkpoint == *checkpoint)
                            })
                            && self.records[..index].iter().all(|old| {
                                old.plan.operation != deleted.operation
                                    && old.deletion.as_ref().is_none_or(|entry| entry.operation != deleted.operation)
                            })
                    })
                    && self.records[..index].iter().all(|old| {
                        old.deletion.as_ref().is_none_or(|entry| entry.operation != plan.operation)
                    })
                    && bytes <= self.limits.max_storage_bytes_per_owner
                    && executions <= self.limits.max_executions_per_owner
                    && self.records[..index]
                        .iter()
                        .all(|old| !conflicting_records(&old.plan, plan))
                    && match &row.progress {
                        Progress::Finished {
                            disposition,
                            result_expires_at_ms,
                        } => {
                            *result_expires_at_ms > 0
                                && !matches!(
                                    disposition,
                                    HostDisposition::CleaningUp { .. } | HostDisposition::Prepared { .. }
                                )
                                && plan.accepts(disposition)
                        }
                        Progress::Decided { candidates } => matches_candidates(&plan.allocation, candidates),
                        Progress::CleaningUp { evidence } => nonzero(*evidence),
                        Progress::Claimed { exit_anchor, restore_exit } =>
                            exit_anchor.as_ref().is_none_or(|anchor| anchor.valid_for(plan))
                            && restore_exit.as_ref().is_none_or(|anchor| anchor.valid_for(plan)),
                        Progress::SaveCleaningUp { evidence, exit_anchor } => {
                            matches!(plan.allocation, Allocation::Save { .. }) && nonzero(*evidence)
                                && exit_anchor.as_ref().is_none_or(|anchor| anchor.valid_for(plan))
                        }
                        Progress::Queued {} => true,
                    }
                    && serde_json::to_vec(row).is_ok_and(|value| value.len() <= MAX_RECORD_BYTES)
            })
    }
}

fn same_execution_target(left: &TargetExecution, right: &TargetExecution) -> bool {
    left.target == right.target
        && left.session == right.session
        && left.incarnation == right.incarnation
}

fn conflicting_records(left: &CheckpointPlan, right: &CheckpointPlan) -> bool {
    left.operation == right.operation
        || match (&left.allocation, &right.allocation) {
            (Allocation::Save { checkpoint: a, .. }, Allocation::Save { checkpoint: b, .. }) => {
                a == b
            }
            (Allocation::Fork { placement: a }, Allocation::Fork { placement: b }) => {
                // Historical pairs already use the original BranchBatchLedger to
                // fence each live port and allow reuse after its exact release.
                let compare_ports = left.historical.is_none() || right.historical.is_none();
                a.batch.batch == b.batch.batch
                    || a.targets.iter().any(|x| {
                        b.targets.iter().any(|y| {
                            x.sandbox == y.sandbox
                                || (compare_ports
                                    && a.batch.parent == b.batch.parent
                                    && x.port == y.port)
                        })
                    })
            }
            _ => false,
        }
}
