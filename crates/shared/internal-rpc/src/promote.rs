//! Internal mTLS RPC contracts for cross-layer Mode 2 -> Mode 1 winner promote.
//!
//! Only the authenticated center may call these endpoints on the hosting node;
//! all durable promote records remain solely in the host's `SQLite` WAL.

use sandproof_protocol::internal::NodeIdentity;
use sandproof_protocol::lifecycle::{
    AuthenticatedCenterContext, ContentDigest, LifecycleAccessIdentity, MAX_PROMOTE_DIFF_BYTES,
    OperationKey, PromoteDiffManifest, PromoteRequestAdmission, PublicPromoteState,
    PublicPromoteView, SessionId, format_promote_key, valid_promote_key_for_session,
    validate_public_promote_request,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)]
pub enum HostPromotePhase {
    PinAndApply {
        access: LifecycleAccessIdentity,
        winner_branch_id: u64,
        winner_snapshot_id: u64,
        expected_accepted_version: u64,
        diff_digest: ContentDigest,
        diff_bytes: u64,
        #[serde(default)]
        diff_manifest: Option<PromoteDiffManifest>,
    },
    CommitAndSettle {
        mode1_commit_version: u64,
        diff_digest: ContentDigest,
        diff_bytes: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostPromoteCall {
    pub node: NodeIdentity,
    pub session: SessionId,
    pub key: OperationKey,
    pub phase: HostPromotePhase,
}

impl HostPromoteCall {
    /// Validate complete node, deployment, promote-key, and phase-specific bounds
    /// against the mutually authenticated center context.
    #[must_use]
    pub fn valid_for(&self, context: &AuthenticatedCenterContext) -> bool {
        if self.node != *context.expected_node() || self.key.deployment != self.node.deployment_id {
            return false;
        }
        let promote_key = format_promote_key(&self.session, &self.key);
        if !valid_promote_key_for_session(&self.session, &promote_key) {
            return false;
        }
        match &self.phase {
            HostPromotePhase::PinAndApply {
                access,
                winner_branch_id,
                winner_snapshot_id,
                expected_accepted_version,
                diff_bytes,
                ..
            } => {
                match validate_public_promote_request(
                    *winner_branch_id,
                    *winner_snapshot_id,
                    *expected_accepted_version,
                    *diff_bytes,
                    MAX_PROMOTE_DIFF_BYTES,
                    access.accepted_version == *expected_accepted_version,
                ) {
                    PromoteRequestAdmission::Admit => {}
                    PromoteRequestAdmission::RejectInvalidWinner
                    | PromoteRequestAdmission::RejectInvalidVersion
                    | PromoteRequestAdmission::RejectDiffTooLarge
                    | PromoteRequestAdmission::RejectVersionMismatch => return false,
                }
                access.validate(context).is_ok()
                    && access.session == self.session
                    && access.node == self.node
                    && access.operation.owner == self.key.owner
            }
            HostPromotePhase::CommitAndSettle {
                mode1_commit_version,
                diff_bytes,
                ..
            } => *mode1_commit_version > 0 && *diff_bytes <= MAX_PROMOTE_DIFF_BYTES,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostPromoteQuery {
    pub node: NodeIdentity,
    pub session: SessionId,
    pub promote_key: String,
}

impl HostPromoteQuery {
    /// Validate node binding and canonical `<session>:<window>:<sequence>` key syntax.
    #[must_use]
    pub fn valid_for(&self, context: &AuthenticatedCenterContext) -> bool {
        self.node == *context.expected_node()
            && valid_promote_key_for_session(&self.session, &self.promote_key)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostPromoteReply {
    pub view: PublicPromoteView,
}

impl HostPromoteReply {
    /// Verify the returned view belongs to `call` and reflects its phase invariants.
    #[must_use]
    pub fn matches_call(&self, call: &HostPromoteCall) -> bool {
        if self.view.session != call.session
            || self.view.promote_key != format_promote_key(&call.session, &call.key)
            || self.view.key != call.key
        {
            return false;
        }
        match &call.phase {
            HostPromotePhase::PinAndApply {
                winner_branch_id,
                winner_snapshot_id,
                diff_digest,
                diff_bytes,
                ..
            } => {
                self.view.state != PublicPromoteState::Idle
                    && self.view.winner_branch_id == *winner_branch_id
                    && self.view.winner_snapshot_id == *winner_snapshot_id
                    && self.view.diff_digest == Some(*diff_digest)
                    && self.view.diff_bytes == *diff_bytes
                    && (!matches!(
                        self.view.state,
                        PublicPromoteState::WinnerPinned | PublicPromoteState::Mode1Applying
                    ) || self.view.winner_pinned_mode2)
            }
            HostPromotePhase::CommitAndSettle {
                mode1_commit_version,
                diff_digest,
                diff_bytes,
            } => {
                self.view.state == PublicPromoteState::Settled
                    && self.view.mode1_commit_version == *mode1_commit_version
                    && self.view.mode1_durable
                    && !self.view.winner_pinned_mode2
                    && self.view.diff_digest == Some(*diff_digest)
                    && self.view.diff_bytes == *diff_bytes
            }
        }
    }

    /// Verify the returned view matches `query`'s session, promote key, and deployment.
    #[must_use]
    pub fn matches_query(&self, query: &HostPromoteQuery) -> bool {
        self.view.session == query.session
            && self.view.promote_key == query.promote_key
            && self.view.key.deployment == query.node.deployment_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sandproof_protocol::lifecycle::{CenterIdentity, PROTOCOL_VERSION};

    fn fixture_context() -> (NodeIdentity, AuthenticatedCenterContext, OperationKey) {
        let node = NodeIdentity {
            deployment_id: "dep-1".try_into().unwrap(),
            node_id: "host-a".try_into().unwrap(),
            node_generation: 1.try_into().unwrap(),
        };
        let center = CenterIdentity {
            deployment: node.deployment_id.clone(),
            center: "center-1".try_into().unwrap(),
        };
        let key = OperationKey {
            deployment: node.deployment_id.clone(),
            owner: "tenant-1".try_into().unwrap(),
            window: 1.try_into().unwrap(),
            sequence: 2.try_into().unwrap(),
        };
        let ctx = AuthenticatedCenterContext::from_verified_peer_registration(center, node.clone());
        (node, ctx, key)
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn host_promote_call_and_query_validation_and_reply_matching() {
        let (node, ctx, key) = fixture_context();
        let session: SessionId = "sess-1".try_into().unwrap();
        let digest = ContentDigest::from_sha256([0xAA; 32]);
        let access = LifecycleAccessIdentity {
            protocol_version: PROTOCOL_VERSION,
            center: ctx.center().clone(),
            node: node.clone(),
            session: session.clone(),
            operation: key.clone(),
            accepted_version: 2,
            incarnation: 101.try_into().unwrap(),
        };

        let pin_call = HostPromoteCall {
            node: node.clone(),
            session: session.clone(),
            key: key.clone(),
            phase: HostPromotePhase::PinAndApply {
                access: access.clone(),
                winner_branch_id: 7,
                winner_snapshot_id: 9,
                expected_accepted_version: 2,
                diff_digest: digest,
                diff_bytes: 0,
                diff_manifest: None,
            },
        };
        assert!(pin_call.valid_for(&ctx));

        let mut wrong_version = pin_call.clone();
        if let HostPromotePhase::PinAndApply {
            ref mut expected_accepted_version,
            ..
        } = wrong_version.phase
        {
            *expected_accepted_version = 99;
        }
        assert!(!wrong_version.valid_for(&ctx));

        let mut wrong_owner = pin_call.clone();
        if let HostPromotePhase::PinAndApply { ref mut access, .. } = wrong_owner.phase {
            access.operation.owner = "other".try_into().unwrap();
        }
        assert!(!wrong_owner.valid_for(&ctx));

        let mut too_large = pin_call.clone();
        if let HostPromotePhase::PinAndApply {
            ref mut diff_bytes, ..
        } = too_large.phase
        {
            *diff_bytes = MAX_PROMOTE_DIFF_BYTES + 1;
        }
        assert!(!too_large.valid_for(&ctx));

        let commit_call = HostPromoteCall {
            node: node.clone(),
            session: session.clone(),
            key: key.clone(),
            phase: HostPromotePhase::CommitAndSettle {
                mode1_commit_version: 3,
                diff_digest: digest,
                diff_bytes: 0,
            },
        };
        assert!(commit_call.valid_for(&ctx));

        let mut zero_commit = commit_call.clone();
        zero_commit.phase = HostPromotePhase::CommitAndSettle {
            mode1_commit_version: 0,
            diff_digest: digest,
            diff_bytes: 0,
        };
        assert!(!zero_commit.valid_for(&ctx));

        let mut oversized_commit = commit_call.clone();
        oversized_commit.phase = HostPromotePhase::CommitAndSettle {
            mode1_commit_version: 3,
            diff_digest: digest,
            diff_bytes: MAX_PROMOTE_DIFF_BYTES + 1,
        };
        assert!(!oversized_commit.valid_for(&ctx));

        let query = HostPromoteQuery {
            node,
            session: session.clone(),
            promote_key: format_promote_key(&session, &key),
        };
        assert!(query.valid_for(&ctx));

        let bad_query = HostPromoteQuery {
            promote_key: "other:1:2".into(),
            ..query.clone()
        };
        assert!(!bad_query.valid_for(&ctx));

        let reply = HostPromoteReply {
            view: PublicPromoteView {
                session: session.clone(),
                promote_key: query.promote_key.clone(),
                key: key.clone(),
                state: PublicPromoteState::Settled,
                winner_branch_id: 7,
                winner_snapshot_id: 9,
                mode1_commit_version: 3,
                winner_pinned_mode2: false,
                mode1_durable: true,
                diff_digest: Some(digest),
                diff_bytes: 0,
                diff_applied: true,
            },
        };
        assert!(reply.matches_call(&pin_call));
        assert!(reply.matches_call(&commit_call));
        assert!(reply.matches_query(&query));

        let mut idle_reply = reply.clone();
        idle_reply.view.state = PublicPromoteState::Idle;
        assert!(!idle_reply.matches_call(&pin_call));
        assert!(!idle_reply.matches_call(&commit_call));

        let mut unpinned_applying = reply.clone();
        unpinned_applying.view.state = PublicPromoteState::Mode1Applying;
        assert!(!unpinned_applying.matches_call(&pin_call));

        let mut wrong_digest = reply.clone();
        wrong_digest.view.diff_digest = Some(ContentDigest::from_sha256([0xBB; 32]));
        assert!(!wrong_digest.matches_call(&pin_call));
        assert!(!wrong_digest.matches_call(&commit_call));

        let mut wrong_bytes = reply;
        wrong_bytes.view.diff_bytes = 42;
        assert!(!wrong_bytes.matches_call(&pin_call));
        assert!(!wrong_bytes.matches_call(&commit_call));

        let json = serde_json::to_value(&pin_call).unwrap();
        let mut unknown = json.clone();
        unknown["extra"] = 1.into();
        assert!(serde_json::from_value::<HostPromoteCall>(unknown).is_err());
    }
}
