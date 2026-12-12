//! Private material reader and guest preparation for one in-place recovery.
//!
//! The caller owns the durable recovery position and original VM gate. Guest
//! observations must enter the host's original durable restore record before
//! being reported as committed host evidence to the center.

use super::{import_guest_request, verify_guest_import};
use sandproof_controller_service::{
    CheckpointMaterialWork, CheckpointReadMaterial, HostCheckpointMaterialPlan, JournalError,
};
use sandproof_node::branch_recovery::{RecoveryAction, RecoveryPlan, RecoveryProgress};
use sandproof_protocol::{
    ResourceId,
    checkpoint::{TargetExecution, TargetId},
    lifecycle::ContentDigest,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fmt::Write as _, num::NonZeroU64, ops::ControlFlow};

mod effects;
mod system;
pub use effects::{
    RestoreGuestEffect, RestoreGuestObservation, RestoreGuestProcess, RestoreQualifiedRoute,
};
pub use system::{RegisteredRestorePlan, RestoreFreezeMode};

const VERSION: u32 = 1;
const WHOLE_ROOT_SCOPE: &str = "training-whole-root-v1";

/// Original host allocations for the selected private listener and candidate.
/// The VM listener generation and the logical target generation are separate.
pub struct RestoreGuestIdentity {
    pub operation: ResourceId,
    pub runtime: ResourceId,
    pub runtime_generation: NonZeroU64,
    pub candidate: ResourceId,
    pub scope: ResourceId,
    pub material_budget: NonZeroU64,
}

#[derive(Clone)]
pub struct RestoreGuestPlan {
    recovery: RecoveryPlan,
    reader: CheckpointMaterialWork,
    candidate: TargetExecution,
    wire: Value,
    material_budget: NonZeroU64,
    root: &'static str,
}

impl RestoreGuestPlan {
    #[must_use]
    pub const fn recovery_plan(&self) -> &RecoveryPlan {
        &self.recovery
    }

    /// Bind the confirmed center read permit to the protected original guest
    /// allocation. The caller must supply guest identities from its durable
    /// host reservation so retries use exactly the same private plan.
    ///
    /// # Errors
    /// Refuses another operation, host, checkpoint, or invalid target/budget.
    pub fn new(
        progress: &RecoveryProgress,
        reader: CheckpointMaterialWork,
        guest: &RestoreGuestIdentity,
    ) -> Result<Self, JournalError> {
        let recovery = progress.plan();
        if reader.operation != recovery.key
            || reader.node != recovery.node
            || reader.material.checkpoint.as_str() != recovery.checkpoint.as_str()
            || guest.material_budget.get() > i64::MAX.unsigned_abs()
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        let mut candidate = recovery.source.execution.clone();
        candidate.generation = recovery.candidate_generation;
        let session = &candidate.session;
        let (kind, target) = match &candidate.target {
            TargetId::Original { session: original } if original == session => {
                ("session", original.as_protocol_id())
            }
            TargetId::Branch { branch } => ("branch", branch),
            TargetId::Original { .. } => return Err(JournalError::InvalidHostEvidence),
        };
        let mut manifest = String::new();
        for byte in reader.material.manifest.as_bytes() {
            write!(manifest, "{byte:02x}").expect("writing to a String cannot fail");
        }
        let wire = json!({
            "kind": "prepare", "operation_id": guest.operation,
            "runtime_id": guest.runtime, "generation": guest.runtime_generation,
            "checkpoint_id": reader.material.checkpoint,
            "target": {"session_id": session, "kind": kind, "target_id": target, "generation": candidate.generation},
            "scope": guest.scope, "max_material_bytes": guest.material_budget,
            "candidate_id": guest.candidate, "material_sha256": manifest,
        });
        Ok(Self {
            recovery: recovery.clone(),
            reader,
            candidate,
            wire,
            material_budget: guest.material_budget,
            root: if guest.scope.as_str() == WHOLE_ROOT_SCOPE {
                "/"
            } else {
                "/work"
            },
        })
    }

    /// Check original material against the protected destination before C is fenced.
    ///
    /// # Errors
    /// A foreign registered scope, revision, template, tool or exceeded byte budget.
    pub fn check_admission_material(
        &self,
        material: &HostCheckpointMaterialPlan,
        revision: &ResourceId,
        template: ContentDigest,
        tool: ContentDigest,
    ) -> Result<(), JournalError> {
        if self.wire["scope"] != material.scope.as_str()
            || &material.template_revision != revision
            || material.template != template
            || material.tool != tool
        {
            return Err(JournalError::Conflict);
        }
        let total = material
            .files
            .iter()
            .try_fold(0_u64, |total, file| total.checked_add(file.bytes.get()));
        if total.is_none_or(|total| total > self.material_budget.get()) {
            return Err(JournalError::CaptureMaterialQuotaExceeded);
        }
        Ok(())
    }

    fn require(
        &self,
        progress: &RecoveryProgress,
        action: RecoveryAction,
    ) -> Result<(), JournalError> {
        if progress.plan() != &self.recovery || progress.next_action() != Some(action) {
            return Err(JournalError::Conflict);
        }
        Ok(())
    }

    /// Address the exact guest plan's read-only freeze diagnostic.
    ///
    /// # Errors
    /// The original registered plan must include a guest operation identity.
    pub fn freeze_stage_request(&self) -> Result<(Vec<u8>, String), JournalError> {
        let operation = self.wire["operation_id"]
            .as_str()
            .ok_or(JournalError::InvalidHostEvidence)?;
        Ok((
            self.request("checkpoint_observe_restore_freeze_stage")?,
            format!("{:x}", Sha256::digest(operation.as_bytes())),
        ))
    }

    fn request(&self, operation: &str) -> Result<Vec<u8>, JournalError> {
        Ok(serde_json::to_vec(
            &json!({"operation": operation, "version": VERSION, "plan": self.wire}),
        )?)
    }

    fn reply(&self, response: &[u8]) -> Result<GuestReply, JournalError> {
        let reply: GuestReply = serde_json::from_slice(response)?;
        if reply.version != VERSION || reply.plan != self.wire {
            return Err(JournalError::InvalidHostEvidence);
        }
        Ok(reply)
    }

    fn prepared(&self, response: &[u8]) -> Result<Option<PreparedRestore>, JournalError> {
        match self.preparation_observation(response)? {
            ControlFlow::Continue(prepared) => Ok(prepared),
            ControlFlow::Break(_) => Ok(None),
        }
    }

    fn preparation_observation(
        &self,
        response: &[u8],
    ) -> Result<ControlFlow<ContentDigest, Option<PreparedRestore>>, JournalError> {
        let reply = self.reply(response)?;
        match reply.status {
            GuestStatus::Prepared => self
                .prepared_fact(reply.receipt.ok_or(JournalError::InvalidHostEvidence)?)
                .map(|value| ControlFlow::Continue(Some(value))),
            GuestStatus::Unavailable if reply.receipt.is_none() => {
                let original = serde_json::to_vec(&("restore_prepare_unavailable", &self.wire))?;
                Ok(ControlFlow::Break(ContentDigest::from_sha256(
                    Sha256::digest(original).into(),
                )))
            }
            GuestStatus::Unknown if reply.receipt.is_none() => Ok(ControlFlow::Continue(None)),
            _ => Err(JournalError::InvalidHostEvidence),
        }
    }

    fn prepared_fact(&self, original: Value) -> Result<PreparedRestore, JournalError> {
        let receipt: GuestPrepared = serde_json::from_value(original.clone())?;
        if receipt.workspace != self.root || self.wire["material_sha256"] != receipt.material_sha256
        {
            return Err(JournalError::InvalidHostEvidence);
        }
        let prepared = sandproof_internal::checkpoint_preparation::prepared_guest_reply_digest(
            &self.wire, &original,
        )?;
        Ok(PreparedRestore {
            execution: self.candidate.clone(),
            prepared,
            guest_plan: self.wire.clone(),
            guest_receipt: original,
        })
    }

    fn import_materials(
        &self,
        materials: &mut [CheckpointReadMaterial],
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<(), JournalError> {
        let [material] = materials else {
            return Err(JournalError::UnsupportedInput);
        };
        let request = import_guest_request(material, &self.wire)?;
        let response = guest.import(&request, material)?;
        verify_guest_import(&response, &self.wire)
    }

    /// Re-observe an original candidate without reopening the material reader,
    /// restaging B, or issuing a prepare after an ambiguous reply.
    ///
    /// # Errors
    /// Refuses a different recovery position, a foreign reply or a transport error.
    pub fn observe(
        &self,
        progress: &RecoveryProgress,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<Option<PreparedRestore>, JournalError> {
        self.require(progress, RecoveryAction::PrepareCandidate)?;
        self.prepared(&guest.exchange(&self.request("checkpoint_observe")?)?)
    }

    /// Discard a candidate only after the original C was chosen.
    ///
    /// # Errors
    /// Refuses an undisclosed choice, a foreign reply, or an unavailable transport.
    pub fn discard(
        &self,
        progress: &RecoveryProgress,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<bool, JournalError> {
        self.discard_registered(progress, false, guest)
    }

    /// Apply the original discard or observe it without guest cleanup effects.
    ///
    /// # Errors
    /// Refuses a changed plan or an inconclusive transport.
    pub fn discard_registered(
        &self,
        progress: &RecoveryProgress,
        observe_only: bool,
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<bool, JournalError> {
        self.require(progress, RecoveryAction::DiscardCandidate)?;
        let operation = if observe_only {
            "checkpoint_restore_observe_discarded"
        } else {
            "checkpoint_discard"
        };
        let response = guest.exchange(&self.request(operation)?)?;
        let reply = self.reply(&response)?;
        match (reply.status, reply.receipt) {
            (GuestStatus::Discarded, None) => Ok(true),
            (GuestStatus::Unknown | GuestStatus::Unavailable, None) => Ok(false),
            _ => Err(JournalError::InvalidHostEvidence),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct PreparedRestore {
    pub execution: TargetExecution,
    /// Hash of the original private plan and exact observed process receipt.
    /// This is a guest fact. Commit it to the host's restore record before
    /// sending the center's `Prepared` evidence.
    pub prepared: ContentDigest,
    guest_plan: Value,
    guest_receipt: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GuestReply {
    version: u32,
    plan: Value,
    status: GuestStatus,
    receipt: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum GuestStatus {
    Prepared,
    Unknown,
    Unavailable,
    Discarded,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct GuestPrepared {
    workspace: String,
    #[serde(rename = "process")]
    _process: RestoreGuestProcess,
    #[serde(default, rename = "keeper")]
    _keeper: Option<RestoreGuestProcess>,
    #[serde(default, rename = "scope")]
    _scope: Option<effects::DirectoryIdentity>,
    #[serde(default, rename = "material_occupancy")]
    _material_occupancy: Option<Vec<Value>>,
    material_sha256: String,
}

/// The trusted host transport retains the original VM gate across the bounded
/// import or control exchange. Do not implement it using a public guest port.
pub trait RestoreGuestTransport {
    /// Stream the manifest and its files, half-close, and read the final reply.
    ///
    /// # Errors
    /// Failed or ambiguous transfer supplies no import evidence.
    fn import(
        &mut self,
        request: &[u8],
        material: &mut CheckpointReadMaterial,
    ) -> Result<Vec<u8>, JournalError>;

    /// # Errors
    /// Failed or ambiguous exchange supplies no candidate observation.
    fn exchange(&mut self, request: &[u8]) -> Result<Vec<u8>, JournalError>;
}

#[cfg(target_os = "linux")]
impl RestoreGuestTransport for &sandproof_node::NativeBranchControl {
    fn import(
        &mut self,
        request: &[u8],
        material: &mut CheckpointReadMaterial,
    ) -> Result<Vec<u8>, JournalError> {
        let mut stream = self
            .open_checkpoint_material(request, std::time::Duration::from_mins(1))
            .map_err(|_| JournalError::UnresolvedAction)?;
        super::write_guest_import(material, &mut stream)?;
        Ok(stream.reply()?)
    }

    fn exchange(&mut self, request: &[u8]) -> Result<Vec<u8>, JournalError> {
        use sandproof_controller_service::application::branching::{
            BranchProviderReply, BranchProviderRequest,
        };
        match sandproof_node::NativeBranchControl::exchange(
            self,
            BranchProviderRequest::Guest(request),
        ) {
            Ok(BranchProviderReply::Guest(bytes)) => Ok(bytes),
            _ => Err(JournalError::UnresolvedAction),
        }
    }
}
