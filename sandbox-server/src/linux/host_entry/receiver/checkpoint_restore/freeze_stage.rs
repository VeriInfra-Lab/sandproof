//! Opt-in host evidence for the completed original freeze-once exchange.

use sandproof_host_service::checkpoint_material::restore::RegisteredRestorePlan;
use sandproof_node::NativeBranchControl;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, io::Write, sync::Mutex, time::Duration};

pub(super) const REVISION: &str = "stable-memcg-session-freeze-evidence-v1";

static WRITTEN: Mutex<Option<HashSet<String>>> = Mutex::new(None);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    version: u16,
    diagnostic: Option<Diagnostic>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Diagnostic {
    operation_sha256: String,
    stage: String,
    result: String,
}

fn readback(raw: &[u8], operation: &str, confirmed: bool) -> Option<Diagnostic> {
    if raw.len() > 512 {
        return None;
    }
    let reply: Reply = serde_json::from_slice(raw).ok()?;
    let diagnostic = reply.diagnostic?;
    let expected = if confirmed {
        "confirmed"
    } else {
        "unconfirmed"
    };
    (reply.version == 1
        && diagnostic.operation_sha256 == operation
        && diagnostic.result == expected
        && matches!(
            diagnostic.stage.as_str(),
            "fence-prerequisite"
                | "fence-sdk-registration"
                | "fence-sdk-owner"
                | "fence-sdk-drain"
                | "fence-sdk-write"
                | "fence-sdk-freeze"
                | "fence-sdk-recheck"
                | "worker-intent-write"
                | "worker-fence-check"
                | "worker-confirmation"
        )
        && (!confirmed || diagnostic.stage == "worker-confirmation"))
        .then_some(diagnostic)
}

fn evidence_line(key: &[u8], guest_operation: &str, detail: &Diagnostic) -> String {
    let operation = Sha256::digest(key);
    format!(
        "restore_freeze_evidence operation_sha256={operation:x} guest_operation_sha256={guest_operation} stage={} result={}",
        detail.stage, detail.result
    )
}

fn enabled(revision: &str, setting: Option<&str>) -> bool {
    revision == REVISION && setting == Some("1")
}

pub(super) fn record(plan: &RegisteredRestorePlan, guest: &NativeBranchControl, confirmed: bool) {
    if !enabled(
        plan.template_revision().as_str(),
        option_env!("SANDPROOF_RESTORE_FREEZE_EVIDENCE"),
    ) {
        return;
    }
    let Ok((request, guest_operation)) = plan.guest().freeze_stage_request() else {
        return;
    };
    let Ok(raw) = guest.exchange_checkpoint(&request, Duration::from_millis(250)) else {
        return;
    };
    let Some(detail) = readback(&raw, &guest_operation, confirmed) else {
        return;
    };
    let Ok(key) = serde_json::to_vec(&plan.preparation().reader.operation) else {
        return;
    };
    let line = evidence_line(&key, &guest_operation, &detail);
    if let Ok(mut state) = WRITTEN.try_lock() {
        let written = state.get_or_insert_with(HashSet::new);
        if written.len() < 64 && written.insert(line.clone()) {
            let _ = writeln!(std::io::stderr().lock(), "{line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{REVISION, enabled, evidence_line, readback};
    use serde_json::json;

    #[test]
    fn freeze_evidence_requires_opt_in_and_its_own_media_revision() {
        assert!(!enabled(REVISION, None));
        assert!(enabled(REVISION, Some("1")));
        assert!(!enabled("stable-memcg-session-fenced-resume-v3", Some("1")));
    }

    #[test]
    fn freeze_evidence_accepts_only_the_original_bounded_diagnostic() {
        let operation = "a".repeat(64);
        let mut reply = json!({
            "version": 1,
            "diagnostic": {"operation_sha256": operation, "stage": "fence-sdk-drain",
                           "result": "unconfirmed"},
        });
        let read = |reply: &serde_json::Value, expected: &str, confirmed| {
            readback(&serde_json::to_vec(reply).unwrap(), expected, confirmed)
        };
        let unconfirmed = read(&reply, &operation, false).unwrap();
        assert_eq!(
            evidence_line(b"abc", &operation, &unconfirmed),
            format!(
                "restore_freeze_evidence operation_sha256=ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad guest_operation_sha256={operation} stage=fence-sdk-drain result=unconfirmed"
            )
        );
        assert!(read(&reply, &"b".repeat(64), false).is_none());
        assert!(read(&reply, &operation, true).is_none());
        reply["diagnostic"]["result"] = json!("confirmed");
        assert!(read(&reply, &operation, true).is_none());
        reply["diagnostic"]["stage"] = json!("worker-confirmation");
        assert!(read(&reply, &operation, true).is_some());
        reply["diagnostic"]["extra"] = json!("private data");
        assert!(read(&reply, &operation, true).is_none());
        assert!(readback(&[b' '; 513], &operation, false).is_none());
    }
}
