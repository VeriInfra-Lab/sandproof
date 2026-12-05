//! Exact roster observation from the protected source listener.
use super::FullCaptureWorkRequest;
use crate::application::branching::{BranchSnapshot, BranchSnapshotMember};
use sandproof_protocol::{
    ResourceId,
    lifecycle::{AcceptedLifecycleIntent, CaptureBinding, ContentDigest, LifecycleOperation},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchFreezeRequest {
    pub source_runtime_id: ResourceId,
    pub source_generation: u64,
    pub capture: CaptureBinding,
    #[serde(with = "digest_hex")]
    pub source_work_sha256: ContentDigest,
    #[serde(with = "digest_hex")]
    pub full_work_sha256: ContentDigest,
    #[serde(with = "digest_hex")]
    pub roster_sha256: ContentDigest,
    pub members: Vec<BranchSnapshotMember>,
}

impl BranchFreezeRequest {
    /// Project the exact original work and canonical roster. The request still
    /// needs the original host gate and a positively identified source process.
    /// # Errors
    /// Encoding failure does not supply a work identity.
    pub fn for_capture(
        full: &FullCaptureWorkRequest,
        generation: u64,
        snapshot: &BranchSnapshot,
    ) -> serde_json::Result<Option<Self>> {
        let LifecycleOperation::Unload {
            source_incarnation,
            capture,
        } = snapshot.unload().request.operation
        else {
            return Ok(None);
        };
        if generation == 0
            || full.pause.binding.operation != snapshot.unload().request.binding
            || source_incarnation != full.pause.binding.source_incarnation
            || capture != full.pause.binding.capture
        {
            return Ok(None);
        }
        Ok(Some(Self {
            source_runtime_id: full.pause.source_resource.id.clone(),
            source_generation: generation,
            capture: full.pause.binding.clone(),
            source_work_sha256: full.pause.source_work_binding,
            full_work_sha256: full.binding_digest()?,
            roster_sha256: ContentDigest::from_sha256(
                Sha256::digest(serde_json::to_vec(snapshot)?).into(),
            ),
            members: snapshot.members().to_vec(),
        }))
    }

    /// Reconstruct and verify the exact canonical roster on reopen.
    /// # Errors
    /// Failed canonical encoding makes the saved observation unusable.
    pub fn matches_work(
        &self,
        unload: &AcceptedLifecycleIntent,
        full: &FullCaptureWorkRequest,
        generation: u64,
    ) -> serde_json::Result<bool> {
        let Some(snapshot) = BranchSnapshot::from_observation(unload, self.members.clone()) else {
            return Ok(false);
        };
        Ok(Self::for_capture(full, generation, &snapshot)?.as_ref() == Some(self))
    }

    #[cfg(feature = "durable")]
    pub(crate) fn matches_roster(
        &self,
        unload: &AcceptedLifecycleIntent,
    ) -> serde_json::Result<bool> {
        let Some(snapshot) = BranchSnapshot::from_observation(unload, self.members.clone()) else {
            return Ok(false);
        };
        Ok(snapshot.members() == self.members
            && self.roster_sha256
                == ContentDigest::from_sha256(
                    Sha256::digest(serde_json::to_vec(&snapshot)?).into(),
                ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchFreezeReceipt {
    version: u16,
    status: FreezeState,
    freeze: BranchFreezeRequest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FreezeState {
    Frozen,
}

impl BranchFreezeReceipt {
    #[must_use]
    pub fn confirms(&self, request: &BranchFreezeRequest) -> bool {
        self.version == 1 && self.freeze == *request
    }

    #[must_use]
    pub const fn request(&self) -> &BranchFreezeRequest {
        &self.freeze
    }
}

mod digest_hex {
    use super::{ContentDigest, Deserialize};
    use serde::{Deserializer, Serializer, de::Error};
    use std::fmt::Write as _;

    pub(super) fn serialize<S: Serializer>(
        digest: &ContentDigest,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut encoded = String::with_capacity(64);
        for byte in digest.as_bytes() {
            write!(encoded, "{byte:02x}").expect("writing to a String cannot fail");
        }
        serializer.serialize_str(&encoded)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<ContentDigest, D::Error> {
        let encoded = String::deserialize(deserializer)?;
        if encoded.len() != 64
            || !encoded
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(D::Error::custom("expected lowercase SHA-256"));
        }
        let mut bytes = [0; 32];
        for (byte, digits) in bytes.iter_mut().zip(encoded.as_bytes().chunks_exact(2)) {
            let nibble = |digit: u8| {
                if digit.is_ascii_digit() {
                    digit - b'0'
                } else {
                    digit - b'a' + 10
                }
            };
            *byte = nibble(digits[0]) << 4 | nibble(digits[1]);
        }
        Ok(ContentDigest::from_sha256(bytes))
    }
}
