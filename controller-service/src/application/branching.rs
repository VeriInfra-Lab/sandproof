//! Wire types for same-VM training fan-out.
pub mod historical;

#[cfg(feature = "durable")]
mod authorization;
#[cfg(feature = "durable")]
pub(crate) use authorization::observation_guard;
#[cfg(feature = "durable")]
pub use authorization::{HostBranchAuthorizationError, HostBranchObservation};

#[path = "branch_snapshot.rs"]
mod branch_snapshot;
pub use branch_snapshot::{
    BranchFreezeReceipt, BranchResumeCleanup, BranchResumeCleanupReceipt,
    BranchResumeMemberReceipt, BranchResumePermit, BranchResumeReceipt, BranchResumeSelection,
    BranchSnapshot, BranchSnapshotMember,
};

use sandproof_protocol::{
    ResourceId, SandboxId,
    internal::NodeIdentity,
    lifecycle::{
        AuthenticatedCenterContext, ContentDigest, IncarnationId, LifecycleAccessIdentity,
        OperationKey, PROTOCOL_VERSION, RequestSequence, RequestWindowId, SessionId,
    },
};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, num::NonZeroU16};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicBranchBatchRequest {
    pub window: RequestWindowId,
    pub sequence: RequestSequence,
    pub expected_version: u64,
    pub checkpoint: ResourceId,
    pub count: NonZeroU16,
}

/// Complete guest ownership identity. The checkpoint lives inside this execution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchBatchIdentity {
    pub parent: SessionId,
    pub incarnation: IncarnationId,
    pub checkpoint: ResourceId,
    pub batch: ResourceId,
}

/// Center response to the original authorized operation. An active or failed
/// batch exposes no SDK sandbox IDs. Failed means precise cleanup is confirmed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicBranchBatch {
    pub operation: OperationKey,
    pub parent: SessionId,
    pub result: PublicBranchBatchResult,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum PublicBranchBatchResult {
    Pending {},
    CleaningUp {},
    Ready { branches: Vec<SandboxId> },
    Failed { reason: BranchStartFailure },
    Retired {},
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchStartFailure {
    CheckpointUnavailable,
    GuestSetupFailed,
    GuestCapacity,
    ParentEnded,
}

/// Internal branch selector. The host independently resolves this identity
/// against its own ready record. An address, port or credential is not a selector.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchAccessSelector {
    pub batch: BranchBatchIdentity,
    pub operation: OperationKey,
    pub branch: SandboxId,
}

/// Effective wire identity consists of the existing parent header and the
/// separately bounded branch selector header. Neither one grants authorization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchAccessIdentity {
    pub parent: LifecycleAccessIdentity,
    pub selector: BranchAccessSelector,
}

impl BranchAccessIdentity {
    /// Check the negotiated parent identity and selector consistency. Only
    /// the receiver's exact, current, durable route can authorize a relay.
    #[must_use]
    pub fn valid_for(&self, context: &AuthenticatedCenterContext) -> bool {
        self.parent.validate(context).is_ok() && self.selector.matches_parent(&self.parent)
    }
}

impl BranchAccessSelector {
    #[must_use]
    pub fn matches_parent(&self, parent: &LifecycleAccessIdentity) -> bool {
        self.batch.parent == parent.session
            && self.batch.incarnation == parent.incarnation
            && self.operation.deployment == parent.operation.deployment
            && self.operation.owner == parent.operation.owner
            && self.operation != parent.operation
    }
}

/// Valid local guest ports reserved exclusively for training envd listeners.
/// Runtime dispatch must take a port from the original verified branch plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BranchRelayPort(NonZeroU16);

impl BranchRelayPort {
    pub const FIRST: u16 = 31_000;
    pub const LAST: u16 = 31_099;

    #[must_use]
    pub const fn new(port: u16) -> Option<Self> {
        if port < Self::FIRST || port > Self::LAST {
            return None;
        }
        match NonZeroU16::new(port) {
            Some(port) => Some(Self(port)),
            None => None,
        }
    }

    #[must_use]
    pub const fn get(self) -> u16 {
        self.0.get()
    }

    #[must_use]
    pub const fn nonzero(self) -> NonZeroU16 {
        self.0
    }
}

/// The host plans these endpoints before startup. A guest cannot supply a different
/// address for data forwarding. Ordinals are zero-based positions in this list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchTarget {
    pub sandbox: SandboxId,
    pub port: NonZeroU16,
}

/// Match the complete observed target set against the original host plan.
/// This checks the receipt's shape; it does not prove an endpoint is reachable
/// or authorize forwarding.
#[must_use]
pub fn valid_ready_targets(
    planned: &[BranchTarget],
    observed: &[BranchTarget],
    count: NonZeroU16,
) -> bool {
    if planned.len() != usize::from(count.get()) || planned != observed {
        return false;
    }
    let mut ids = HashSet::with_capacity(planned.len());
    let mut ports = HashSet::with_capacity(planned.len());
    planned
        .iter()
        .all(|target| ids.insert(&target.sandbox) && ports.insert(target.port))
}

/// Distinct prefix so an older host cannot treat a branch stream as parent data.
pub const BRANCH_DATA_PATH_PREFIX: &str = "/internal/branch-data";
pub const BRANCH_DATA_SELECTOR_HEADER: &str = "x-sandproof-branch-selector";

pub const BRANCH_CONTROL_PATH: &str = "/internal/v2/branch-control";
pub const BRANCH_CONTROL_BODY_BYTES: usize = 24 * 1024;
/// Maximum covered by the guest control protocol and native template policy.
pub const MAX_HOT_FANOUT_BRANCHES: u16 = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchControlRequest {
    pub parent: LifecycleAccessIdentity,
    pub operation: OperationKey,
    pub batch: BranchBatchIdentity,
    pub targets: Vec<BranchTarget>,
    pub action: BranchControlAction,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BranchControlAction {
    Start {},
    Observe {},
    Release { branch: Option<SandboxId> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchControlReply {
    pub original: BranchControlRequest,
    pub status: BranchControlStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum BranchControlStatus {
    Pending {},
    Ready {},
    CleaningUp {},
    Released {},
    /// The exact native launch exited. Its allocations are still owned.
    ParentExited {
        source: ContentDigest,
    },
    Failed {
        reason: BranchStartFailure,
    },
}

/// Local provider calls require the already held original execution gate.
/// An unsuccessful guest call is never evidence of parent exit.
#[derive(Clone, Copy)]
pub enum BranchProviderRequest<'a> {
    Guest(&'a [u8]),
    ConfirmParentExit(&'a crate::capture::SourceProcessIdentity),
}

pub enum BranchProviderReply {
    Guest(Vec<u8>),
    ParentExited,
}

impl BranchControlRequest {
    #[must_use]
    pub fn valid_for(&self, context: &AuthenticatedCenterContext) -> bool {
        self.parent.validate(context).is_ok() && self.matches_node(context.expected_node())
    }

    #[must_use]
    pub fn matches_node(&self, node: &NodeIdentity) -> bool {
        let count = u16::try_from(self.targets.len())
            .ok()
            .filter(|count| *count <= MAX_HOT_FANOUT_BRANCHES)
            .and_then(NonZeroU16::new);
        self.parent.node == *node
            && self.parent.protocol_version == PROTOCOL_VERSION
            && self.parent.accepted_version != 0
            && node.deployment_id == self.parent.center.deployment
            && node.deployment_id == self.parent.operation.deployment
            && node.deployment_id == self.operation.deployment
            && self.batch.parent == self.parent.session
            && self.batch.incarnation == self.parent.incarnation
            && self.operation.owner == self.parent.operation.owner
            && self.operation != self.parent.operation
            && count.is_some_and(|count| valid_ready_targets(&self.targets, &self.targets, count))
            && self
                .targets
                .iter()
                .all(|target| BranchRelayPort::new(target.port.get()).is_some())
            && match &self.action {
                BranchControlAction::Release {
                    branch: Some(branch),
                } => self.targets.iter().any(|target| &target.sandbox == branch),
                _ => true,
            }
    }
}

impl BranchControlReply {
    #[must_use]
    pub fn matches(&self, request: &BranchControlRequest) -> bool {
        self.original == *request
            && !matches!(
                (&request.action, self.status),
                (
                    BranchControlAction::Release { .. },
                    BranchControlStatus::Ready {} | BranchControlStatus::Failed { .. }
                )
            )
    }
}
