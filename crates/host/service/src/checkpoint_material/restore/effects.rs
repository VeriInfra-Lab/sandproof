use super::{PreparedRestore, RestoreGuestPlan, RestoreGuestTransport, VERSION};
use sandproof_controller_service::{JournalError, application::RestoreSdkAssignment};
use sandproof_node::branch_recovery::{RecoveryAction, RecoveryProgress};
use sandproof_protocol::{checkpoint::TargetExecution, lifecycle::ContentDigest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::num::{NonZeroU16, NonZeroU32, NonZeroU64};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreGuestProcess {
    pub pid: NonZeroU32,
    pub start_ticks: NonZeroU64,
    pub pid_namespace: NonZeroU64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EffectAccess {
    Apply,
    Observe,
    FreezeIfUnstarted,
}

impl EffectAccess {
    fn from_observe_only(observe_only: bool) -> Self {
        if observe_only {
            Self::Observe
        } else {
            Self::Apply
        }
    }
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RetirementPairReply {
    version: u32,
    plan: Value,
    source: Value,
    status: String,
    process: Option<RestoreGuestProcess>,
    prepared: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CoexistenceReply {
    version: u32,
    plan: Value,
    source: Value,
    process: RestoreGuestProcess,
    status: String,
    reservation: Option<ContentDigest>,
}

/// Exact selected execution and listener observation from protected guest control.
#[derive(Debug, PartialEq, Eq)]
pub struct RestoreQualifiedRoute {
    pub execution: TargetExecution,
    pub port: NonZeroU16,
    pub evidence: ContentDigest,
    /// Verified authentication rejection of the old credential on this listener.
    pub source_revoked: Option<ContentDigest>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RouteReply {
    version: u32,
    plan: Value,
    target: Value,
    process: RestoreGuestProcess,
    status: String,
    listener: Option<ReadyListener>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ReadyListener {
    port: NonZeroU16,
    evidence: ContentDigest,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_revoked: Option<ContentDigest>,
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

    /// Recover the exact C and B even after the original C was retired.
    ///
    /// # Errors
    /// Rejects an unexpected guest plan, target or prepared candidate.
    pub fn observe_retirement_pair(
        &self,
        prepared: ContentDigest,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<Option<(RestoreGuestProcess, RestoreGuestProcess)>, JournalError> {
        let source = self.source_target();
        let request = serde_json::to_vec(&json!({
            "operation": "checkpoint_restore_probe_retirement",
            "version": VERSION, "plan": self.wire, "source": source,
        }))?;
        let reply: RetirementPairReply = serde_json::from_slice(&guest.exchange(&request)?)?;
        if reply.version != VERSION || reply.plan != self.wire || reply.source != source {
            return Err(JournalError::InvalidHostEvidence);
        }
        match (reply.status.as_str(), reply.process, reply.prepared) {
            ("retirement_observed", Some(process), Some(raw)) => {
                let candidate = self.prepared_fact(raw)?;
                if candidate.prepared != prepared {
                    return Err(JournalError::ConflictingReceipt);
                }
                let replacement =
                    serde_json::from_value(candidate.guest_receipt["process"].clone())?;
                Ok(Some((process, replacement)))
            }
            ("unknown", None, None) => Ok(None),
            _ => Err(JournalError::InvalidHostEvidence),
        }
    }

    /// Apply or observe whole C writer retirement on the protected production path.
    ///
    /// # Errors
    /// Absence of a verified C writer retirement grants no release receipt.
    pub fn retire_registered_source(
        &self,
        progress: &RecoveryProgress,
        source: RestoreGuestProcess,
        prepared: ContentDigest,
        observe_only: bool,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<Option<ContentDigest>, JournalError> {
        if progress.next_action() != Some(RecoveryAction::RetireSource) {
            return Err(JournalError::Conflict);
        }
        Ok(self
            .drive_registered_effect(progress, source, Some(prepared), None, observe_only, guest)?
            .filter(|value| value.effect == RestoreGuestEffect::SourceExited)
            .map(|value| value.evidence))
    }

    /// Bind the original host-protected C SDK credential to its registered
    /// guest execution. The guest must confirm real authentication and only
    /// echo the non-secret identity.
    ///
    /// # Errors
    /// An unknown or foreign reply grants no authority to close C.
    pub fn bind_source_credential(
        &self,
        credential: &str,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<bool, JournalError> {
        self.bind_registered_source_credential(credential, None, guest)
    }

    /// In addition to SDK authentication, bind the port of a derived source to
    /// the original host branch selector.
    ///
    /// # Errors
    /// A changed or unconfirmed branch listener grants no ingress authority.
    pub fn bind_registered_source_credential(
        &self,
        credential: &str,
        port: Option<sandproof_controller_service::application::branching::BranchRelayPort>,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<bool, JournalError> {
        let runtime = json!({
            "runtime_id": self.wire["runtime_id"], "generation": self.wire["generation"],
        });
        let target = self.source_target();
        let mut request = json!({
            "operation": "checkpoint_restore_bind_source_credential", "version": VERSION,
            "runtime": runtime, "target": target, "access_token": credential,
        });
        if let Some(port) = port {
            request["source_port"] = json!(port.get());
        }
        let request = serde_json::to_vec(&request)?;
        // Parse failure may be caused by a foreign response; never include
        // the protected payload in any returned diagnostic.
        let raw = guest.exchange(&request)?;
        let reply: Value =
            serde_json::from_slice(&raw).map_err(|_| JournalError::InvalidHostEvidence)?;
        let mut expected =
            json!({"version": VERSION, "runtime": runtime, "target": target, "status": "bound"});
        if let Some(port) = port {
            expected["source_port"] = json!(port.get());
        }
        if reply == expected {
            return Ok(true);
        }
        expected["status"] = json!("unknown");
        if reply == expected {
            Ok(false)
        } else {
            Err(JournalError::InvalidHostEvidence)
        }
    }

    /// Request the exact protected guest reservation without freezing C.
    ///
    /// # Errors
    /// Foreign, incomplete or unavailable facts cannot close ingress.
    pub fn reserve_coexistence(
        &self,
        process: RestoreGuestProcess,
        observe_only: bool,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<Option<ContentDigest>, JournalError> {
        let (reply, _) = self.coexistence_reply(&self.wire, process, observe_only, guest)?;
        match (reply.status.as_str(), reply.reservation) {
            ("reserved", Some(reservation)) if *reservation.as_bytes() != [0; 32] => {
                Ok(Some(reservation))
            }
            ("rejected", None) => Err(JournalError::CaptureMaterialQuotaExceeded),
            ("unknown", None) => Ok(None),
            _ => Err(JournalError::InvalidHostEvidence),
        }
    }

    /// Read the original, durable capacity rejection without issuing Reserve.
    ///
    /// # Errors
    /// Wrong or malformed guest replies cannot demonstrate refusal.
    pub fn observe_coexistence_refusal(
        &self,
        process: RestoreGuestProcess,
        legacy_budget: Option<NonZeroU64>,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<Option<ContentDigest>, JournalError> {
        let current = self.refusal_in_plan(&self.wire, process, guest);
        if matches!(current, Ok(Some(_))) {
            return current;
        }
        let Some(budget) = legacy_budget.filter(|budget| {
            *budget > self.material_budget && budget.get() <= i64::MAX.unsigned_abs()
        }) else {
            return current;
        };
        // Compatibility is confined to Observe: a legacy guest with an
        // existing rejection will match this exact immutable body, while an
        // absent, reserved, or changed row supplies no failure receipt.
        let mut legacy = self.wire.clone();
        legacy["max_material_bytes"] = json!(budget);
        if let Ok(Some(evidence)) = self.refusal_in_plan(&legacy, process, guest) {
            return Ok(Some(evidence));
        }
        current
    }

    fn refusal_in_plan(
        &self,
        plan: &Value,
        process: RestoreGuestProcess,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<Option<ContentDigest>, JournalError> {
        let (reply, raw) = self.coexistence_reply(plan, process, true, guest)?;
        match (reply.status.as_str(), reply.reservation) {
            ("rejected", None) => Ok(Some(ContentDigest::from_sha256(Sha256::digest(raw).into()))),
            ("unknown", None) => Ok(None),
            ("reserved", Some(reservation)) if *reservation.as_bytes() != [0; 32] => Ok(None),
            _ => Err(JournalError::InvalidHostEvidence),
        }
    }

    fn coexistence_reply(
        &self,
        plan: &Value,
        process: RestoreGuestProcess,
        observe_only: bool,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<(CoexistenceReply, Vec<u8>), JournalError> {
        let source = self.source_target();
        let operation = if observe_only {
            "checkpoint_restore_observe_coexistence"
        } else {
            "checkpoint_restore_reserve_coexistence"
        };
        let request = serde_json::to_vec(&json!({
            "operation": operation,
            "version": VERSION, "plan": plan, "source": source, "process": process,
        }))?;
        let raw = guest.exchange(&request)?;
        let reply: CoexistenceReply = serde_json::from_slice(&raw)?;
        if reply.version != VERSION
            || &reply.plan != plan
            || reply.source != source
            || reply.process != process
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        Ok((reply, raw))
    }

    /// Observe an authenticated application listener tied to the exact selected
    /// execution. Its physical readiness is separate from guest process activation.
    ///
    /// # Errors
    /// Refuses a source/target/worker substitution, an unsupported phase, or a
    /// reply without an independently verified listener.
    pub fn observe_ready_route(
        &self,
        progress: &RecoveryProgress,
        process: RestoreGuestProcess,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<Option<RestoreQualifiedRoute>, JournalError> {
        let (target, execution) = match progress.next_action() {
            Some(RecoveryAction::PublishSource) => {
                (self.source_target(), &self.recovery.source.execution)
            }
            Some(RecoveryAction::PublishCandidate) => {
                (self.wire["target"].clone(), &self.candidate)
            }
            _ => return Err(JournalError::Conflict),
        };
        if self.recovery != *progress.plan() {
            return Err(JournalError::Conflict);
        }
        let request = serde_json::to_vec(&json!({
            "operation": "checkpoint_restore_observe_route", "version": VERSION,
            "plan": self.wire, "target": target, "process": process,
        }))?;
        let reply: RouteReply = serde_json::from_slice(&guest.exchange(&request)?)?;
        if reply.version != VERSION
            || reply.plan != self.wire
            || reply.target != target
            || reply.process != process
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        match (reply.status.as_str(), reply.listener) {
            ("ready", Some(listener)) if *listener.evidence.as_bytes() != [0; 32] => {
                let selected = progress.next_action() == Some(RecoveryAction::PublishCandidate);
                let source_revoked = match listener.source_revoked {
                    Some(proof) if selected && *proof.as_bytes() != [0; 32] => {
                        Some(ContentDigest::from_sha256(
                            Sha256::digest(serde_json::to_vec(&(
                                &self.reader,
                                &self.wire,
                                &target,
                                process,
                                listener.port,
                                listener.evidence,
                                proof,
                            ))?)
                            .into(),
                        ))
                    }
                    None if !selected => None,
                    // Older guests cannot authorize the selected SDK route.
                    None => return Ok(None),
                    Some(_) => return Err(JournalError::InvalidHostEvidence),
                };
                let listener_facts = ReadyListener {
                    source_revoked: None,
                    ..listener
                };
                let facts = serde_json::to_vec(&(
                    &self.reader,
                    &self.wire,
                    target,
                    process,
                    &listener_facts,
                ))?;
                Ok(Some(RestoreQualifiedRoute {
                    execution: execution.clone(),
                    port: listener_facts.port,
                    evidence: ContentDigest::from_sha256(Sha256::digest(facts).into()),
                    source_revoked,
                }))
            }
            ("unknown", None) => Ok(None),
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
        assignment: Option<&RestoreSdkAssignment>,
        observe_only: bool,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<Option<RestoreGuestObservation>, JournalError> {
        if self.recovery != *progress.plan() {
            return Err(JournalError::Conflict);
        }
        let mut fact = None;
        if progress.next_action() == Some(RecoveryAction::ActivateCandidate)
            && !observe_only
            && assignment.is_some()
        {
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
            fact.as_ref().map(|fact| (fact, assignment)),
            prepared,
            EffectAccess::from_observe_only(observe_only),
            guest,
        )
    }

    /// Start the exact freeze only if the guest has no original intent.
    ///
    /// # Errors
    /// Refuses a changed recovery or guest receipt.
    pub fn freeze_source_if_unstarted(
        &self,
        progress: &RecoveryProgress,
        process: RestoreGuestProcess,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<Option<RestoreGuestObservation>, JournalError> {
        self.require(progress, RecoveryAction::DrainAndFreezeSource)?;
        self.drive(
            progress,
            process,
            None,
            None,
            EffectAccess::FreezeIfUnstarted,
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
            prepared.map(|fact| (fact, None)),
            prepared.map(|fact| fact.prepared),
            EffectAccess::from_observe_only(observe_only),
            guest,
        )
    }

    fn drive(
        &self,
        progress: &RecoveryProgress,
        source_process: RestoreGuestProcess,
        prepared: Option<(&PreparedRestore, Option<&RestoreSdkAssignment>)>,
        prepared_digest: Option<ContentDigest>,
        access: EffectAccess,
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
            Some(RecoveryAction::RetireSource) => (
                "checkpoint_restore_retire_registered_source",
                "source_exited",
            ),
            _ => return Err(JournalError::Conflict),
        };
        if self.recovery != *progress.plan() {
            return Err(JournalError::Conflict);
        }
        let source = self.source_target();
        let operation = match (access, expected) {
            (EffectAccess::Observe, "source_exited") => "checkpoint_restore_observe_retired_source",
            (EffectAccess::Observe, _) => "checkpoint_restore_observe",
            (EffectAccess::FreezeIfUnstarted, "source_frozen") => {
                "checkpoint_restore_freeze_if_unstarted_or_observe"
            }
            (EffectAccess::FreezeIfUnstarted, _) => return Err(JournalError::Conflict),
            (EffectAccess::Apply, _) => operation,
        };
        let mut request = json!({
            "operation": operation,
            "version": VERSION, "plan": self.wire, "source": source, "process": source_process,
        });
        let replacement = matches!(expected, "candidate_active" | "source_exited");
        if replacement && prepared_digest.is_none() {
            return Err(JournalError::InvalidHostEvidence);
        }
        if access == EffectAccess::Apply && expected == "candidate_active" {
            let (fact, assignment) = prepared
                .filter(|(fact, _)| {
                    fact.execution == self.candidate && fact.guest_plan == self.wire
                })
                .ok_or(JournalError::InvalidHostEvidence)?;
            request["prepared"] = fact.guest_receipt.clone();
            if let Some(assignment) = assignment {
                request["route"] = json!({
                    "port": assignment.port().get(), "access_token": assignment.credential(),
                });
            }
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
            return if access == EffectAccess::Apply {
                Err(JournalError::InvalidHostEvidence)
            } else {
                Ok(None)
            };
        }
        let fact = reply.receipt.ok_or(JournalError::InvalidHostEvidence)?;
        let candidate = self.effect_candidate(&fact, replacement, prepared_digest)?;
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

    fn effect_candidate(
        &self,
        fact: &EffectReceipt,
        replacement: bool,
        prepared_digest: Option<ContentDigest>,
    ) -> Result<Option<RestoreGuestProcess>, JournalError> {
        if replacement {
            let original = fact
                .prepared
                .clone()
                .ok_or(JournalError::InvalidHostEvidence)?;
            let original = self.prepared_fact(original)?;
            let process = serde_json::from_value(original.guest_receipt["process"].clone())?;
            if Some(original.prepared) != prepared_digest || fact.candidate != Some(process) {
                return Err(JournalError::ConflictingReceipt);
            }
            Ok(Some(process))
        } else if fact.prepared.is_none() && fact.candidate.is_none() {
            Ok(None)
        } else {
            Err(JournalError::InvalidHostEvidence)
        }
    }
}
