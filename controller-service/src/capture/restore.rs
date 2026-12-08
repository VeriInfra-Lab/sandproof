//! Values derived from the original persisted restore claim. These are not
//! public request DTOs, and deserialization cannot mint an activation permit.
use super::{
    BranchInstallPlan, CommittedCaptureExpectation, SourceObservationRequirement,
    SourceProcessIdentity,
};
use crate::application::branching::BranchSnapshotMember;
use sandbox_controller_core::{EffectId, Generation, OperationId};
use sandproof_protocol::{
    WorkAction,
    lifecycle::{AcceptedLifecycleIntent, ContentDigest},
};
use sha2::{Digest, Sha256};

/// A trusted provider's positive observation that the exact original loaded
/// candidate has exited. Missing records, timeouts or another process never
/// establish this fact. It grants no load, retry, release or material deletion.
/// The controller separately requires its saved activation marker and rechecks
/// current authority before and after the lock-free physical observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreCandidateExitObservation {
    pub action: WorkAction<EffectId>,
    pub work_binding: ContentDigest,
    pub process: SourceProcessIdentity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreWorkRequest {
    intent: AcceptedLifecycleIntent,
    source: SourceObservationRequirement,
    committed: CommittedCaptureExpectation,
    operation: OperationId,
    generation: Generation,
    branch_install: Option<Box<BranchInstallPlan>>,
    branch_revoked: Vec<BranchSnapshotMember>,
    observe_parent_only: bool,
}

impl RestoreWorkRequest {
    #[cfg(feature = "durable")]
    pub(crate) const fn from_claim(
        intent: AcceptedLifecycleIntent,
        source: SourceObservationRequirement,
        committed: CommittedCaptureExpectation,
        operation: OperationId,
        generation: Generation,
        branch_install: Option<Box<BranchInstallPlan>>,
    ) -> Self {
        Self {
            intent,
            source,
            committed,
            operation,
            generation,
            branch_install,
            branch_revoked: Vec::new(),
            observe_parent_only: false,
        }
    }

    #[must_use]
    pub const fn intent(&self) -> &AcceptedLifecycleIntent {
        &self.intent
    }
    #[must_use]
    pub const fn source(&self) -> &SourceObservationRequirement {
        &self.source
    }
    #[must_use]
    pub const fn committed(&self) -> &CommittedCaptureExpectation {
        &self.committed
    }
    #[must_use]
    pub const fn operation(&self) -> OperationId {
        self.operation
    }
    #[must_use]
    pub const fn generation(&self) -> Generation {
        self.generation
    }
    #[must_use]
    pub fn branch_install(&self) -> Option<&BranchInstallPlan> {
        self.branch_install.as_deref()
    }
    #[cfg(feature = "durable")]
    pub(crate) fn with_branch_revocations(mut self, members: Vec<BranchSnapshotMember>) -> Self {
        self.branch_revoked = members;
        self
    }
    #[must_use]
    pub fn branch_revocations(&self) -> &[BranchSnapshotMember] {
        &self.branch_revoked
    }

    #[cfg(feature = "durable")]
    pub(crate) fn for_parent_observation(mut self) -> Self {
        self.observe_parent_only = true;
        self
    }

    /// Parent liveness does not authorize observing or publishing branch routes.
    #[must_use]
    pub const fn observe_parent_only(&self) -> bool {
        self.observe_parent_only
    }

    /// Bind every original source and target field without manufacturing a
    /// physical observation or confusing a native ID with a protocol counter.
    /// # Errors
    /// Encoding failure supplies neither a work digest nor dispatch authority.
    pub fn binding_digest(&self) -> serde_json::Result<ContentDigest> {
        let bytes = serde_json::to_vec(&(
            &self.intent,
            &self.source,
            self.committed.work(),
            self.committed.manifest_digest(),
            self.committed.seal_action(),
            self.operation,
            self.generation,
        ))?;
        let bytes = if let Some(freeze) = self.committed.branch_freeze() {
            serde_json::to_vec(&(bytes, freeze))?
        } else {
            bytes
        };
        Ok(ContentDigest::from_sha256(Sha256::digest(bytes).into()))
    }
}

/// Exact new-generation credential preparation from the original Resume claim.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreLaunchTarget {
    original_workspace: sandproof_protocol::checkpoint::host::InitialWorkspaceTarget,
    generation: Generation,
    work_binding: ContentDigest,
}

impl RestoreLaunchTarget {
    #[cfg(feature = "durable")]
    pub(crate) fn from_work(
        original_workspace: sandproof_protocol::checkpoint::host::InitialWorkspaceTarget,
        work: &RestoreWorkRequest,
    ) -> serde_json::Result<Self> {
        Ok(Self {
            original_workspace,
            generation: work.generation(),
            work_binding: work.binding_digest()?,
        })
    }

    #[must_use]
    pub const fn original_workspace(
        &self,
    ) -> &sandproof_protocol::checkpoint::host::InitialWorkspaceTarget {
        &self.original_workspace
    }

    #[must_use]
    pub const fn generation(&self) -> Generation {
        self.generation
    }

    /// Compare a later physical dispatch with the original immutable work.
    /// # Errors
    /// An unencodable work identity cannot match.
    pub fn matches_work(&self, work: &RestoreWorkRequest) -> serde_json::Result<bool> {
        Ok(self.generation == work.generation()
            && self.original_workspace.session == work.intent().request.binding.session
            && self.work_binding == work.binding_digest()?)
    }
}

/// Constructed only after the original dispatch transaction has recorded the
/// irreversible `MayHaveExecuted` state for this exact candidate and action.
/// Losing the reply does not authorize a second load from the source bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreActivationPermit {
    action: WorkAction<EffectId>,
    work_binding: ContentDigest,
}
impl RestoreActivationPermit {
    #[cfg(feature = "durable")]
    pub(crate) const fn after_dispatch_commit(
        action: WorkAction<EffectId>,
        work_binding: ContentDigest,
    ) -> Self {
        Self {
            action,
            work_binding,
        }
    }
    #[must_use]
    pub const fn action(&self) -> &WorkAction<EffectId> {
        &self.action
    }
    #[must_use]
    pub const fn work_binding(&self) -> &ContentDigest {
        &self.work_binding
    }
}
