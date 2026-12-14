//! Credential-free branch identities for the original whole-VM lifecycle.
use super::{BranchAccessSelector, BranchRelayPort, BranchTarget, MAX_HOT_FANOUT_BRANCHES};
use sandproof_protocol::checkpoint::{TargetId, restore::RestoreRouteIdentity};
use sandproof_protocol::lifecycle::{
    AcceptedLifecycleIntent, ContentDigest, IncarnationId, LifecycleOperation, OperationKey,
    ResumeObservation, UnloadObservation,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, num::NonZeroU16};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchSnapshotMember {
    pub selector: BranchAccessSelector,
    /// The original Fork allocation, retained for matching its batch and Close.
    pub target: BranchTarget,
    /// The published replacement whose original source has already retired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored: Option<RestoreRouteIdentity>,
}

impl BranchSnapshotMember {
    /// The actual listener port. The original allocation still identifies the batch.
    #[must_use]
    pub fn effective_port(&self) -> NonZeroU16 {
        self.restored
            .as_ref()
            .map_or(self.target.port, |route| route.port)
    }

    /// Match a live selected listener after the same member moved to the target VM.
    #[must_use]
    pub fn matches_successor(&self, route: &RestoreRouteIdentity, target: IncarnationId) -> bool {
        self.restored.as_ref().is_some_and(|original| {
            let mut expected = original.execution.clone();
            expected.incarnation = target;
            route.operation == original.operation
                && route.execution == expected
                && route.port == original.port
                && route.listener != original.listener
                && route.listener.as_bytes() != &[0; 32]
        })
    }

    fn valid_restored(&self, unload: &OperationKey) -> bool {
        self.restored.as_ref().is_none_or(|route| {
            route.matches_branch_source(&route.execution, &self.selector.operation)
                && route.operation != *unload
                && route.execution.session == self.selector.batch.parent
                && route.execution.incarnation == self.selector.batch.incarnation
                && matches!(&route.execution.target, TargetId::Branch { branch }
                    if branch == &self.selector.branch)
                && BranchRelayPort::new(route.port.get()).is_some()
        })
    }
}

/// Observation of the branch membership for one exact Unload. This value
/// contains no guest token and never grants a route or a restore action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchSnapshot {
    unload: AcceptedLifecycleIntent,
    members: Vec<BranchSnapshotMember>,
}

impl BranchSnapshot {
    /// Build the canonical membership from the original host or center ledger.
    /// Repeated IDs and ports cannot be represented as a single frozen set.
    #[must_use]
    pub fn from_observation(
        unload: &AcceptedLifecycleIntent,
        mut members: Vec<BranchSnapshotMember>,
    ) -> Option<Self> {
        let LifecycleOperation::Unload {
            source_incarnation, ..
        } = unload.request.operation
        else {
            return None;
        };
        let source = &unload.request.binding;
        let mut branches = HashSet::new();
        let mut ports = HashSet::new();
        if members.len() > usize::from(MAX_HOT_FANOUT_BRANCHES)
            || !members.iter().all(|member| {
                let selector = &member.selector;
                selector.batch.parent == source.session
                    && selector.batch.incarnation == source_incarnation
                    && selector.operation.owner == source.key.owner
                    && selector.operation.deployment == source.key.deployment
                    && selector.operation != source.key
                    && selector.branch == member.target.sandbox
                    && BranchRelayPort::new(member.target.port.get()).is_some()
                    && branches.insert(&member.target.sandbox)
                    && ports.insert(member.target.port)
                    && member.valid_restored(&source.key)
                    && (member.restored.is_none() || ports.insert(member.effective_port()))
            })
        {
            return None;
        }
        members.sort_unstable_by(|a, b| a.target.sandbox.as_str().cmp(b.target.sandbox.as_str()));
        Some(Self {
            unload: unload.clone(),
            members,
        })
    }

    #[must_use]
    pub const fn unload(&self) -> &AcceptedLifecycleIntent {
        &self.unload
    }

    #[must_use]
    pub fn members(&self) -> &[BranchSnapshotMember] {
        &self.members
    }

    /// # Errors
    /// Returns the canonical receipt encoding error.
    pub fn digest(&self) -> Result<ContentDigest, serde_json::Error> {
        Ok(ContentDigest::from_sha256(
            Sha256::digest(serde_json::to_vec(self)?).into(),
        ))
    }

    /// Verify the original source and its destination. Both ledgers must also
    /// confirm their own current request and the original committed manifest.
    #[must_use]
    pub fn resume_incarnation(&self, resume: &AcceptedLifecycleIntent) -> Option<IncarnationId> {
        let LifecycleOperation::Unload {
            source_incarnation,
            capture,
        } = self.unload.request.operation
        else {
            return None;
        };
        let LifecycleOperation::Resume {
            source_incarnation: source,
            capture: captured,
            target_incarnation,
            ..
        } = resume.request.operation
        else {
            return None;
        };
        let old = &self.unload.request.binding;
        let new = &resume.request.binding;
        (resume.center == self.unload.center
            && resume.retention == self.unload.retention
            && new.node == old.node
            && new.session == old.session
            && new.key.owner == old.key.owner
            && new.key.deployment == old.key.deployment
            && resume.accepted_version > self.unload.accepted_version
            && source == source_incarnation
            && captured == capture
            && target_incarnation.get() > source.get())
        .then_some(target_incarnation)
    }
}

/// Current branch disposition. Before route publication all discarded members
/// need exact cleanup and retained members need fresh generation authorization.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchResumeSelection {
    pub target_incarnation: IncarnationId,
    pub retained: Vec<BranchSnapshotMember>,
    pub discard: Vec<BranchSnapshotMember>,
}

/// Original center permission for the exact captured image and target runtime.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchResumePermit {
    pub resume: AcceptedLifecycleIntent,
    pub frozen_members: ContentDigest,
    pub selection: BranchResumeSelection,
}

impl BranchResumePermit {
    /// # Errors
    /// Encoding failure cannot identify the original installation.
    pub fn digest(&self) -> Result<ContentDigest, serde_json::Error> {
        Ok(ContentDigest::from_sha256(
            Sha256::digest(serde_json::to_vec(self)?).into(),
        ))
    }
}

/// The authenticated host's durable capture result, after original drain and exit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchFreezeReceipt {
    pub frozen_members: ContentDigest,
    pub drained: ContentDigest,
    pub observation: UnloadObservation,
}

/// Each digest seals the host journal outcome for that exact selected member.
/// In retained order the outcomes prove new-generation authorization and
/// readiness; in discard order they prove complete removal from the loaded VM.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchResumeReceipt {
    pub permit: BranchResumePermit,
    pub observation: ResumeObservation,
    pub retained_receipts: Vec<BranchResumeMemberReceipt>,
    pub discard_receipts: Vec<BranchResumeMemberReceipt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restored_routes: Vec<RestoreRouteIdentity>,
}

/// Receipt from the exact native candidate and frozen member under the permit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchResumeMemberReceipt {
    pub member: BranchSnapshotMember,
    pub durable_outcome: ContentDigest,
}

/// Append-only removal of one installed or in-flight member. The original
/// Close key is the member's immutable batch operation and branch selector.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchResumeCleanup {
    pub resume: AcceptedLifecycleIntent,
    pub frozen_members: ContentDigest,
    pub initial_decision: ContentDigest,
    pub member: BranchSnapshotMember,
}

/// Durable evidence from the original target runtime that this exact member
/// has lost authorization, stopped, released mounts and closed its listener.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchResumeCleanupReceipt {
    pub cleanup: BranchResumeCleanup,
    pub removed: ContentDigest,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MEMBER: &str = concat!(
        r#"{"selector":{"batch":{"parent":"sandbox-1","incarnation":1,"checkpoint":"checkpoint-a","batch":"batch-a"},"#,
        r#""operation":{"deployment":"scope","owner":"1","window":1,"sequence":2},"branch":"branch-a"},"#,
        r#""target":{"sandbox":"branch-a","port":31000}}"#,
    );

    #[test]
    fn ordinary_member_retains_original_wire_bytes() {
        let member: BranchSnapshotMember = serde_json::from_str(MEMBER).unwrap();
        assert_eq!(member.effective_port().get(), 31_000);
        assert_eq!(serde_json::to_string(&member).unwrap(), MEMBER);
    }

    #[test]
    fn restored_member_binds_exact_branch_generation_key_and_port() {
        let mut member: BranchSnapshotMember = serde_json::from_str(MEMBER).unwrap();
        let unload = serde_json::from_value(json!({
            "deployment": "scope", "owner": "1", "window": 1, "sequence": 5
        }))
        .unwrap();
        let route: RestoreRouteIdentity = serde_json::from_value(json!({
            "operation": {"deployment": "scope", "owner": "1", "window": 1, "sequence": 4},
            "execution": {
                "target": {"kind": "branch", "branch": "branch-a"},
                "session": "sandbox-1", "incarnation": 1, "generation": 2
            },
            "port": 31002, "listener": vec![7; 32]
        }))
        .unwrap();
        member.restored = Some(route.clone());
        assert!(member.valid_restored(&unload));
        assert_eq!(member.effective_port().get(), 31_002);
        assert_eq!(
            serde_json::from_slice::<BranchSnapshotMember>(&serde_json::to_vec(&member).unwrap())
                .unwrap(),
            member,
        );
        for (field, wrong) in [
            ("target", json!({"kind": "branch", "branch": "branch-b"})),
            ("session", json!("sandbox-2")),
            ("incarnation", json!(2)),
            ("generation", json!(1)),
        ] {
            let mut changed = serde_json::to_value(&route).unwrap();
            changed["execution"][field] = wrong;
            member.restored = Some(serde_json::from_value(changed).unwrap());
            assert!(!member.valid_restored(&unload), "{field}");
        }
        let mut changed = route;
        changed.operation = unload.clone();
        member.restored = Some(changed);
        assert!(!member.valid_restored(&unload));
    }
}
