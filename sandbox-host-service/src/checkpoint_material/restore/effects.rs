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
    prepared: Option<Value>,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceReply {
    version: u32,
    plan: Value,
    source: Value,
    status: String,
    process: Option<RestoreGuestProcess>,
    #[serde(rename = "scope")]
    scope: Option<SourceScope>,
}

impl RestoreGuestPlan {
    fn source_target(&self) -> Value {
        let mut source = self.wire["target"].clone();
        source["generation"] = json!(self.recovery.source.execution.generation);
        source
    }

    /// Read the exact registered original worker while holding its native gate.
    ///
    /// # Errors
    /// Refuses a mismatched plan, target, or incomplete guest observation.
    pub fn observe_source(
        &self,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<Option<RestoreGuestProcess>, JournalError> {
        let source = self.source_target();
        let request = serde_json::to_vec(&json!({
            "operation": "checkpoint_restore_probe_source",
            "version": VERSION, "plan": self.wire, "source": source,
        }))?;
        let reply: SourceReply = serde_json::from_slice(&guest.exchange(&request)?)?;
        if reply.version != VERSION || reply.plan != self.wire || reply.source != source {
            return Err(JournalError::InvalidHostEvidence);
        }
        match (reply.status.as_str(), reply.process, reply.scope) {
            ("source_observed", Some(process), Some(_)) => Ok(Some(process)),
            ("unknown", None, None) => Ok(None),
            _ => Err(JournalError::InvalidHostEvidence),
        }
    }

    /// Drive a physical effect with preparation evidence read from the original
    /// host journal. After manager restart, recover the same raw guest receipt
    /// from its private plan before any activation or from a stable observation.
    ///
    /// # Errors
    /// Host and guest preparation must match exactly; status-only or conflicting
    /// observations do not authorize a replacement or retirement.
    pub fn drive_registered_effect(
        &self,
        progress: &RecoveryProgress,
        source: RestoreGuestProcess,
        prepared: Option<ContentDigest>,
        observe_only: bool,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<Option<RestoreGuestObservation>, JournalError> {
        if self.recovery != *progress.plan() {
            return Err(JournalError::Conflict);
        }
        let mut fact = None;
        if progress.next_action() == Some(RecoveryAction::ActivateCandidate) && !observe_only {
            let request = self.request("checkpoint_observe")?;
            fact = self.prepared(&guest.exchange(&request)?)?;
            if let Some(ref fact) = fact
                && Some(fact.prepared) != prepared
            {
                return Err(JournalError::ConflictingReceipt);
            }
        }
        let observe_only = observe_only
            || (progress.next_action() == Some(RecoveryAction::ActivateCandidate)
                && fact.is_none());
        self.drive(
            progress,
            source,
            fact.as_ref(),
            prepared,
            observe_only,
            guest,
        )
    }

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
        self.drive(
            progress,
            source_process,
            prepared,
            prepared.map(|fact| fact.prepared),
            observe_only,
            guest,
        )
    }

    fn drive(
        &self,
        progress: &RecoveryProgress,
        source_process: RestoreGuestProcess,
        prepared: Option<&PreparedRestore>,
        prepared_digest: Option<ContentDigest>,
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
        let source = self.source_target();
        let mut request = json!({
            "operation": if observe_only { "checkpoint_restore_observe" } else { operation },
            "version": VERSION, "plan": self.wire, "source": source, "process": source_process,
        });
        let replacement = matches!(expected, "candidate_active" | "source_exited");
        if replacement && prepared_digest.is_none() {
            return Err(JournalError::InvalidHostEvidence);
        }
        if !observe_only && expected == "candidate_active" {
            let fact = prepared
                .filter(|fact| fact.execution == self.candidate && fact.guest_plan == self.wire)
                .ok_or(JournalError::InvalidHostEvidence)?;
            request["prepared"] = fact.guest_receipt.clone();
        }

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
        let candidate = if replacement {
            let original = fact
                .prepared
                .clone()
                .ok_or(JournalError::InvalidHostEvidence)?;
            let original = self.prepared_fact(original)?;
            let process = serde_json::from_value(original.guest_receipt["process"].clone())?;
            if Some(original.prepared) != prepared_digest || fact.candidate != Some(process) {
                return Err(JournalError::ConflictingReceipt);
            }
            Some(process)
        } else if fact.prepared.is_none() && fact.candidate.is_none() {
            None
        } else {
            return Err(JournalError::InvalidHostEvidence);
        };
        let effect = match expected {
            "source_frozen" if fact.candidate.is_none() => RestoreGuestEffect::SourceFrozen,
            "source_continuing" if fact.candidate.is_none() => RestoreGuestEffect::SourceContinuing,
            "candidate_active" => RestoreGuestEffect::CandidateActive(
                candidate.ok_or(JournalError::InvalidHostEvidence)?,
            ),
            "source_exited" => RestoreGuestEffect::SourceExited,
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
