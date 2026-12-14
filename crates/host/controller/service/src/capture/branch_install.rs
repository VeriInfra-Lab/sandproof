//! The exact center decision and host-owned next-generation credentials.
#[cfg(feature = "durable")]
use super::BranchFreezeReceipt;
#[cfg(feature = "durable")]
use crate::application::branching::BranchSnapshot;
use crate::application::branching::{BranchResumePermit, BranchSnapshotMember};
#[cfg(feature = "durable")]
use sandproof_protocol::lifecycle::AcceptedLifecycleIntent;
use sandproof_protocol::{checkpoint::restore::RestoreRouteIdentity, lifecycle::ContentDigest};
use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchInstallPlan {
    permit: BranchResumePermit,
    tokens: Vec<String>,
}

impl std::fmt::Debug for BranchInstallPlan {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BranchInstallPlan")
            .field("permit", &self.permit)
            .finish_non_exhaustive()
    }
}

pub struct BranchInstallTarget<'a> {
    pub member: &'a BranchSnapshotMember,
    pub token: Option<&'a str>,
}

impl BranchInstallPlan {
    #[cfg(feature = "durable")]
    pub(crate) fn new(permit: BranchResumePermit, tokens: Vec<String>) -> Self {
        Self { permit, tokens }
    }

    #[must_use]
    pub const fn permit(&self) -> &BranchResumePermit {
        &self.permit
    }

    pub fn targets(&self) -> impl Iterator<Item = BranchInstallTarget<'_>> {
        self.permit
            .selection
            .retained
            .iter()
            .zip(&self.tokens)
            .map(|(member, token)| BranchInstallTarget {
                member,
                token: Some(token),
            })
            .chain(
                self.permit
                    .selection
                    .discard
                    .iter()
                    .map(|member| BranchInstallTarget {
                        member,
                        token: None,
                    }),
            )
    }

    /// # Errors
    /// Invalid original receipt serialization cannot identify a decision.
    pub fn decision_digest(&self) -> serde_json::Result<ContentDigest> {
        self.permit.digest()
    }

    #[cfg(feature = "durable")]
    pub(crate) fn matches_freeze(
        &self,
        unload: &AcceptedLifecycleIntent,
        freeze: &BranchFreezeReceipt,
        resume: &AcceptedLifecycleIntent,
    ) -> serde_json::Result<bool> {
        let Some(snapshot) =
            BranchSnapshot::from_observation(unload, freeze.request().members.clone())
        else {
            return Ok(false);
        };
        let selected = &self.permit.selection;
        let all = snapshot.members();
        Ok(self.permit.resume == *resume
            && snapshot.resume_incarnation(resume) == Some(selected.target_incarnation)
            && snapshot.digest()? == self.permit.frozen_members
            && self.permit.frozen_members == freeze.request().roster_sha256
            && selected.retained.len() + selected.discard.len() == all.len()
            && all
                .iter()
                .filter(|member| selected.retained.contains(member))
                .eq(&selected.retained)
            && all
                .iter()
                .filter(|member| selected.discard.contains(member))
                .eq(&selected.discard)
            && selected
                .retained
                .iter()
                .all(|member| !selected.discard.contains(member))
            && self.tokens.len() == selected.retained.len()
            && self.tokens.iter().all(|token| {
                token.len() == 64
                    && token
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            }))
    }
}

/// Token-free evidence from the protected listener on the exact activation.
/// Digests follow the two arrays in the original center decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchInstallEvidence {
    pub decision: ContentDigest,
    pub retained: Vec<ContentDigest>,
    pub discard: Vec<ContentDigest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restored_routes: Vec<RestoreRouteIdentity>,
}

impl BranchInstallEvidence {
    /// # Errors
    /// Encoding errors cannot produce a matching stable decision identity.
    pub fn matches(&self, plan: &BranchInstallPlan) -> serde_json::Result<bool> {
        let selected = plan
            .permit
            .selection
            .retained
            .iter()
            .filter(|member| member.restored.is_some());
        Ok(self.decision == plan.decision_digest()?
            && selected.clone().count() == self.restored_routes.len()
            && selected.zip(&self.restored_routes).all(|(member, route)| {
                member.matches_successor(route, plan.permit.selection.target_incarnation)
            })
            && self.retained.len() == plan.permit.selection.retained.len()
            && self.discard.len() == plan.permit.selection.discard.len()
            && self
                .retained
                .iter()
                .chain(&self.discard)
                .all(|value| value.as_bytes() != &[0; 32]))
    }
}
