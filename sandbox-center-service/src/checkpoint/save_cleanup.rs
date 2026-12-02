//! Redis transition for the original Save failure and its independent guest closure.

use super::{HostDisposition, Progress, Record};
use sandproof_center_core::DecisionError;
use sandproof_protocol::{
    checkpoint::{Failure, host::SaveCleanup},
    internal::NodeIdentity,
    lifecycle::ContentDigest,
};
use serde::Serialize;
use sha2::{Digest, Sha256};

fn digest(evidence: impl Serialize) -> Result<ContentDigest, DecisionError> {
    let bytes = serde_json::to_vec(&evidence).map_err(|_| DecisionError::Invalid)?;
    Ok(ContentDigest::from_sha256(Sha256::digest(bytes).into()))
}

impl Record {
    pub(crate) fn with_save_cleanup(
        &self,
        host: &NodeIdentity,
        receipt: &SaveCleanup,
        now_ms: u64,
        result_retention_ms: u64,
    ) -> Result<Option<Self>, DecisionError> {
        let original = crate::checkpoint_dispatch::save_intent(&self.plan)
            .map_err(|_| DecisionError::Conflict)?;
        if &original.node != host || !receipt.matches(&original) {
            return Err(DecisionError::Conflict);
        }
        let evidence = digest((
            "save-host-cleanup",
            &receipt.intent,
            receipt.manifest,
            receipt.host_cleanup,
        ))?;
        let final_disposition = || {
            receipt
                .guest
                .as_ref()
                .map(|guest| {
                    Ok(HostDisposition::Cleaned {
                        reason: Failure::CaptureFailed,
                        evidence: digest(("save-guest-closure", evidence, guest))?,
                    })
                })
                .transpose()
        };
        let progress = match &self.progress {
            Progress::Claimed {} => Progress::SaveCleaningUp { evidence },
            Progress::SaveCleaningUp { evidence: original } if *original == evidence => {
                let Some(disposition) = final_disposition()? else {
                    return Ok(None);
                };
                Progress::Finished {
                    disposition,
                    result_expires_at_ms: now_ms
                        .checked_add(result_retention_ms)
                        .ok_or(DecisionError::Invalid)?,
                }
            }
            Progress::Finished { disposition, .. }
                if final_disposition()?.as_ref() == Some(disposition) =>
            {
                return Ok(None);
            }
            _ => return Err(DecisionError::Conflict),
        };
        let mut next = self.clone();
        next.progress = progress;
        Ok(Some(next))
    }
}
