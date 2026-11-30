use super::{PreparedRestore, RestoreGuestPlan, RestoreGuestTransport, VERSION};
use sandproof_controller_service::JournalError;
use sandproof_node::branch_recovery::{RecoveryAction, RecoveryProgress};
use sandproof_protocol::lifecycle::ContentDigest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::num::{NonZeroU32, NonZeroU64};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreGuestProcess {
    pub pid: NonZeroU32,
    pub start_ticks: NonZeroU64,
    pub pid_namespace: NonZeroU64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DirectoryIdentity {
    device: u64,
    inode: NonZeroU64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SourceScope {
    cgroup: DirectoryIdentity,
    workspace: DirectoryIdentity,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct EffectReceipt {
    source_scope: SourceScope,
    candidate: Option<RestoreGuestProcess>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EffectReply {
    version: u32,
    plan: Value,
    source: Value,
    process: RestoreGuestProcess,
    status: String,
    receipt: Option<EffectReceipt>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RestoreGuestEffect {
    SourceFrozen,
    SourceContinuing,
    /// Original prepared worker is running. Route readiness is separate.
    CandidateActive(RestoreGuestProcess),
    /// Writers are gone. Physical mount and allocation cleanup are separate.
    SourceExited,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RestoreGuestObservation {
    pub effect: RestoreGuestEffect,
    pub evidence: ContentDigest,
}

impl RestoreGuestPlan {
    /// Apply or observe one private physical effect of the exact recovery.
    /// The caller owns the durable position, confirmed choice and VM gate.
    /// Use read-only observation after losing a reply.
    ///
    /// # Errors
    /// Refuses unrelated phases, mismatched B preparation or guest evidence.
    pub fn drive_effect(
        &self,
        progress: &RecoveryProgress,
        source_process: RestoreGuestProcess,
        prepared: Option<&PreparedRestore>,
        observe_only: bool,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<Option<RestoreGuestObservation>, JournalError> {
        let (operation, expected) = match progress.next_action() {
            Some(RecoveryAction::DrainAndFreezeSource) => {
                ("checkpoint_freeze_source", "source_frozen")
            }
            Some(RecoveryAction::ContinueSource) => {
                ("checkpoint_continue_source", "source_continuing")
            }
            Some(RecoveryAction::ActivateCandidate) => {
                ("checkpoint_activate_candidate", "candidate_active")
            }
            Some(RecoveryAction::RetireSource) => ("checkpoint_retire_source", "source_exited"),
            _ => return Err(JournalError::Conflict),
        };
        if self.recovery != *progress.plan() {
            return Err(JournalError::Conflict);
        }
        let mut source = self.wire["target"].clone();
        source["generation"] = json!(self.recovery.source.execution.generation);

        let mut request = json!({
            "operation": if observe_only { "checkpoint_restore_observe" } else { operation },
            "version": VERSION, "plan": self.wire, "source": source, "process": source_process,
        });
        let candidate = if matches!(expected, "candidate_active" | "source_exited") {
            let prepared = prepared
                .filter(|fact| fact.execution == self.candidate && fact.guest_plan == self.wire)
                .ok_or(JournalError::InvalidHostEvidence)?;
            if !observe_only && expected == "candidate_active" {
                request["prepared"] = prepared.guest_receipt.clone();
            }
            Some(serde_json::from_value(
                prepared.guest_receipt["process"].clone(),
            )?)
        } else {
            None
        };

        let raw = guest.exchange(&serde_json::to_vec(&request)?)?;
        let reply: EffectReply = serde_json::from_slice(&raw)?;
        if reply.version != VERSION
            || reply.plan != self.wire
            || reply.source != source
            || reply.process != source_process
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        if reply.status == "unknown" && reply.receipt.is_none() {
            return Ok(None);
        }
        if reply.status != expected {
            // An observation of the previous cut can be accurate if the
            // current effect has not been dispatched yet.
            return if observe_only {
                Ok(None)
            } else {
                Err(JournalError::InvalidHostEvidence)
            };
        }
        let fact = reply.receipt.ok_or(JournalError::InvalidHostEvidence)?;
        let effect = match expected {
            "source_frozen" if fact.candidate.is_none() => RestoreGuestEffect::SourceFrozen,
            "source_continuing" if fact.candidate.is_none() => RestoreGuestEffect::SourceContinuing,
            "candidate_active" if fact.candidate == candidate => {
                RestoreGuestEffect::CandidateActive(
                    candidate.ok_or(JournalError::InvalidHostEvidence)?,
                )
            }
            "source_exited" if fact.candidate == candidate && candidate.is_some() => {
                RestoreGuestEffect::SourceExited
            }
            _ => return Err(JournalError::InvalidHostEvidence),
        };
        let bytes = serde_json::to_vec(&(
            &self.reader,
            &self.wire,
            &source,
            source_process,
            reply.status,
            fact,
        ))?;
        Ok(Some(RestoreGuestObservation {
            effect,
            evidence: ContentDigest::from_sha256(Sha256::digest(bytes).into()),
        }))
    }
}
