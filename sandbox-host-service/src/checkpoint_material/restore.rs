//! Private material reader and guest preparation for one in-place recovery.
//!
//! The caller owns the durable recovery position and original VM gate. Guest
//! observations must enter the host's original durable restore record before
//! being reported as committed host evidence to the center.

use super::{
    ApplicationError, ControllerHost, HostLifecycle, import_guest_request, verify_guest_import,
};
use sandproof_controller_service::{CheckpointMaterialWork, CheckpointReadMaterial, JournalError};
use sandproof_node::branch_recovery::{RecoveryAction, RecoveryPlan, RecoveryProgress};
use sandproof_protocol::{
    ResourceId,
    checkpoint::{TargetExecution, TargetId},
    lifecycle::{AuthenticatedCenterContext, ContentDigest},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fmt::Write as _, num::NonZeroU64, path::PathBuf};

mod effects;
mod system;
pub use effects::{
    RestoreGuestEffect, RestoreGuestObservation, RestoreGuestProcess, RestoreQualifiedRoute,
};
pub use system::RegisteredRestorePlan;

const VERSION: u32 = 1;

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
        })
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
        let reply = self.reply(response)?;
        match reply.status {
            GuestStatus::Prepared => self
                .prepared_fact(reply.receipt.ok_or(JournalError::InvalidHostEvidence)?)
                .map(Some),
            GuestStatus::Unknown | GuestStatus::Unavailable if reply.receipt.is_none() => Ok(None),
            _ => Err(JournalError::InvalidHostEvidence),
        }
    }

    fn prepared_fact(&self, original: Value) -> Result<PreparedRestore, JournalError> {
        let receipt: GuestPrepared = serde_json::from_value(original.clone())?;
        if receipt.workspace != "/work" || self.wire["material_sha256"] != receipt.material_sha256 {
            return Err(JournalError::InvalidHostEvidence);
        }
        let bytes = serde_json::to_vec(&(&self.reader, &self.candidate, &self.wire, &original))?;
        Ok(PreparedRestore {
            execution: self.candidate.clone(),
            prepared: ContentDigest::from_sha256(Sha256::digest(bytes).into()),
            guest_plan: self.wire.clone(),
            guest_receipt: original,
        })
    }

    fn prepare_from_materials(
        &self,
        materials: &mut [CheckpointReadMaterial],
        guest: &mut impl RestoreGuestTransport,
    ) -> Result<Option<PreparedRestore>, JournalError> {
        let [material] = materials else {
            return Err(JournalError::UnsupportedInput);
        };
        let request = import_guest_request(material, &self.wire)?;
        let response = guest.import(&request, material)?;
        verify_guest_import(&response, &self.wire)?;
        self.prepared(&guest.exchange(&self.request("checkpoint_prepare")?)?)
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
        self.require(progress, RecoveryAction::DiscardCandidate)?;
        let response = guest.exchange(&self.request("checkpoint_discard")?)?;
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
            .open_checkpoint_material(request, std::time::Duration::from_secs(60))
            .map_err(|_| JournalError::UnresolvedAction)?;
        material.write_import_payload(&mut stream)?;
        stream.finish_upload()?;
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

impl<H: ControllerHost + Send + 'static> HostLifecycle<H> {
    /// Import the unchanged adopted manifest under the real durable reader and
    /// then prepare the same private B. Call after the original host has
    /// persisted its preparation claim. Unknown preparation is re-observed
    /// against that original plan. The reader is retained for explicit release.
    ///
    /// # Errors
    /// Refuses work outside the preparation stage, ambiguous or changed
    /// evidence, and material graphs the original importer cannot support.
    pub async fn prepare_restore_candidate(
        &self,
        context: AuthenticatedCenterContext,
        root: PathBuf,
        progress: &RecoveryProgress,
        plan: RestoreGuestPlan,
        mut guest: impl RestoreGuestTransport + Send + 'static,
    ) -> Result<Option<PreparedRestore>, ApplicationError> {
        plan.require(progress, RecoveryAction::PrepareCandidate)
            .map_err(|_| ApplicationError::Conflict)?;
        self.with_checkpoint_reader(context, root, plan.reader.clone(), move |materials| {
            plan.prepare_from_materials(materials, &mut guest)
        })
        .await
    }
}
