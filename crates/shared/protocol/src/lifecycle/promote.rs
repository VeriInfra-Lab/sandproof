//! Public promote request, view, pure admission predicate, and key helpers.
//!
//! These contracts carry caller-declared promote metadata and canonical key
//! formatting; actual state transitions and durable apply remain in the core
//! reducer and host runtime.

use super::{ContentDigest, OperationKey, PromoteDiffManifest, SessionId};
use serde::{Deserialize, Serialize};

pub const PROMOTE_PATH: &str = "/internal/lifecycle/promote";
pub const PROMOTE_QUERY_PATH: &str = "/internal/lifecycle/promote-query";
pub const PROMOTE_BODY_BYTES: usize = 24 * 1024 * 1024;
pub const PROMOTE_QUERY_BODY_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromoteRequestAdmission {
    Admit,
    RejectInvalidWinner,
    RejectInvalidVersion,
    RejectDiffTooLarge,
    RejectVersionMismatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicPromoteState {
    Idle,
    WinnerPinned,
    Mode1Applying,
    Mode1Committed,
    Settled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicPromoteRequest {
    pub key: OperationKey,
    pub winner_branch_id: u64,
    pub winner_snapshot_id: u64,
    pub expected_accepted_version: u64,
    pub diff_digest: ContentDigest,
    pub diff_bytes: u64,
    #[serde(default)]
    pub diff_manifest: Option<PromoteDiffManifest>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicPromoteView {
    pub session: SessionId,
    pub promote_key: String,
    pub key: OperationKey,
    pub state: PublicPromoteState,
    pub winner_branch_id: u64,
    pub winner_snapshot_id: u64,
    pub mode1_commit_version: u64,
    pub winner_pinned_mode2: bool,
    pub mode1_durable: bool,
    #[serde(default)]
    pub diff_digest: Option<ContentDigest>,
    #[serde(default)]
    pub diff_bytes: u64,
    #[serde(default)]
    pub diff_applied: bool,
}

/// Pure, Charon/Aeneas-extractable admission check for a public promote request.
#[must_use]
pub const fn validate_public_promote_request(
    winner_branch_id: u64,
    winner_snapshot_id: u64,
    expected_accepted_version: u64,
    diff_bytes: u64,
    max_diff_bytes: u64,
    expected_version_matches: bool,
) -> PromoteRequestAdmission {
    if winner_branch_id == 0 || winner_snapshot_id == 0 {
        PromoteRequestAdmission::RejectInvalidWinner
    } else if expected_accepted_version == 0 {
        PromoteRequestAdmission::RejectInvalidVersion
    } else if diff_bytes > max_diff_bytes {
        PromoteRequestAdmission::RejectDiffTooLarge
    } else if !expected_version_matches {
        PromoteRequestAdmission::RejectVersionMismatch
    } else {
        PromoteRequestAdmission::Admit
    }
}

/// Format the canonical promote key `<session>:<window>:<sequence>`.
#[must_use]
pub fn format_promote_key(session: &SessionId, key: &OperationKey) -> String {
    format!(
        "{}:{}:{}",
        session.as_protocol_id().as_str(),
        key.window.get(),
        key.sequence.get()
    )
}

/// Validate that `promote_key` matches `<session>:<window>:<sequence>` with
/// canonical positive `u64` decimal counters and safe path/length bounds.
#[must_use]
pub fn valid_promote_key_for_session(session: &SessionId, promote_key: &str) -> bool {
    if promote_key.is_empty() || promote_key.len() > 256 {
        return false;
    }
    if promote_key.contains('/') || promote_key.contains('\0') {
        return false;
    }
    let prefix = format!("{}:", session.as_protocol_id().as_str());
    let Some(rest) = promote_key.strip_prefix(&prefix) else {
        return false;
    };
    let mut parts = rest.split(':');
    let (Some(window_str), Some(seq_str), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    is_canonical_positive_u64(window_str) && is_canonical_positive_u64(seq_str)
}

fn is_canonical_positive_u64(part: &str) -> bool {
    if part.is_empty() || part.starts_with('0') || !part.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    matches!(part.parse::<u64>(), Ok(value) if value > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::{
        MAX_PROMOTE_DIFF_BYTES, PROMOTE_DIFF_FORMAT_VERSION, PromoteDiffOp, RequestSequence,
        RequestWindowId,
    };
    use crate::{DeploymentId, TenantId};

    fn sample_session() -> SessionId {
        SessionId::try_from("sess-alpha_1").expect("valid session id")
    }

    fn sample_key() -> OperationKey {
        OperationKey {
            deployment: DeploymentId::try_from("dep-1").expect("valid deployment id"),
            owner: TenantId::try_from("tenant-1").expect("valid tenant id"),
            window: RequestWindowId::try_from(7).expect("valid window"),
            sequence: RequestSequence::try_from(42).expect("valid sequence"),
        }
    }

    #[test]
    fn validate_public_promote_request_precedence_and_all_branches() {
        // 1. Invalid winner (branch 0 or snapshot 0) takes precedence over all later checks.
        assert_eq!(
            validate_public_promote_request(0, 1, 0, 999, 100, false),
            PromoteRequestAdmission::RejectInvalidWinner
        );
        assert_eq!(
            validate_public_promote_request(1, 0, 0, 999, 100, false),
            PromoteRequestAdmission::RejectInvalidWinner
        );

        // 2. Invalid version takes precedence over diff size and version mismatch.
        assert_eq!(
            validate_public_promote_request(1, 2, 0, 999, 100, false),
            PromoteRequestAdmission::RejectInvalidVersion
        );

        // 3. Diff too large takes precedence over version mismatch.
        assert_eq!(
            validate_public_promote_request(1, 2, 3, 101, 100, false),
            PromoteRequestAdmission::RejectDiffTooLarge
        );

        // 4. Version mismatch rejects when other bounds pass.
        assert_eq!(
            validate_public_promote_request(1, 2, 3, 100, 100, false),
            PromoteRequestAdmission::RejectVersionMismatch
        );

        // 5. Boundary admit when diff_bytes == max_diff_bytes and version matches.
        assert_eq!(
            validate_public_promote_request(1, 2, 3, 100, 100, true),
            PromoteRequestAdmission::Admit
        );
    }

    #[test]
    fn format_and_validate_promote_key_cases() {
        let session = sample_session();
        let other_session = SessionId::try_from("sess-beta").expect("valid session id");
        let key = sample_key();

        let formatted = format_promote_key(&session, &key);
        assert_eq!(formatted, "sess-alpha_1:7:42");
        assert!(valid_promote_key_for_session(&session, &formatted));
        assert!(!valid_promote_key_for_session(&other_session, &formatted));

        // Leading zero, zero value, extra colon, empty part.
        assert!(!valid_promote_key_for_session(
            &session,
            "sess-alpha_1:07:42"
        ));
        assert!(!valid_promote_key_for_session(
            &session,
            "sess-alpha_1:7:042"
        ));
        assert!(!valid_promote_key_for_session(
            &session,
            "sess-alpha_1:0:42"
        ));
        assert!(!valid_promote_key_for_session(&session, "sess-alpha_1:7:0"));
        assert!(!valid_promote_key_for_session(
            &session,
            "sess-alpha_1:7:42:1"
        ));
        assert!(!valid_promote_key_for_session(&session, "sess-alpha_1:7:"));
        assert!(!valid_promote_key_for_session(&session, "sess-alpha_1::42"));
        assert!(!valid_promote_key_for_session(
            &session,
            "sess-alpha_1:7:+42"
        ));
        assert!(!valid_promote_key_for_session(&session, ""));

        // Slash and NUL rejected.
        assert!(!valid_promote_key_for_session(
            &session,
            "sess-alpha_1:7/1:42"
        ));
        assert!(!valid_promote_key_for_session(
            &session,
            "sess-alpha_1:7\0:42"
        ));

        // Overflow u64 rejected.
        assert!(!valid_promote_key_for_session(
            &session,
            "sess-alpha_1:18446744073709551616:1"
        ));
        assert!(valid_promote_key_for_session(
            &session,
            "sess-alpha_1:18446744073709551615:1"
        ));

        // Longest valid key (128-char session + two u64::MAX counters) passes,
        // while length > 256 is rejected.
        let long_sess = SessionId::try_from("s".repeat(128).as_str()).expect("valid 128-char id");
        let max_u64_key = format!(
            "{}:{}:{}",
            long_sess.as_protocol_id().as_str(),
            u64::MAX,
            u64::MAX
        );
        assert_eq!(max_u64_key.len(), 170);
        assert!(valid_promote_key_for_session(&long_sess, &max_u64_key));

        let too_long_key = format!(
            "{}:{}:{}",
            long_sess.as_protocol_id().as_str(),
            "1".repeat(64),
            "2".repeat(63)
        );
        assert_eq!(too_long_key.len(), 257);
        assert!(!valid_promote_key_for_session(&long_sess, &too_long_key));
    }

    #[test]
    fn public_promote_serde_roundtrip_and_deny_unknown_fields() {
        let session = sample_session();
        let key = sample_key();
        let digest = ContentDigest::from_sha256([0xAB; 32]);

        let req_without_manifest = PublicPromoteRequest {
            key: key.clone(),
            winner_branch_id: 3,
            winner_snapshot_id: 9,
            expected_accepted_version: 2,
            diff_digest: digest,
            diff_bytes: 0,
            diff_manifest: None,
        };
        let json = serde_json::to_string(&req_without_manifest).expect("serialize request");
        let parsed: PublicPromoteRequest =
            serde_json::from_str(&json).expect("deserialize request");
        assert_eq!(parsed, req_without_manifest);

        // Omitted diff_manifest defaults to None.
        let omitted_manifest = serde_json::json!({
            "key": key,
            "winner_branch_id": 3,
            "winner_snapshot_id": 9,
            "expected_accepted_version": 2,
            "diff_digest": digest,
            "diff_bytes": 0
        });
        let parsed_omitted: PublicPromoteRequest =
            serde_json::from_value(omitted_manifest).expect("deserialize without diff_manifest");
        assert_eq!(parsed_omitted, req_without_manifest);

        let manifest = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops: vec![PromoteDiffOp::CreateDir {
                path: "out".to_owned(),
                mode: 0o755,
            }],
        };
        let req_with_manifest = PublicPromoteRequest {
            key: sample_key(),
            winner_branch_id: 4,
            winner_snapshot_id: 10,
            expected_accepted_version: 5,
            diff_digest: digest,
            diff_bytes: MAX_PROMOTE_DIFF_BYTES,
            diff_manifest: Some(manifest),
        };
        let json_with = serde_json::to_string(&req_with_manifest).expect("serialize with manifest");
        let parsed_with: PublicPromoteRequest =
            serde_json::from_str(&json_with).expect("deserialize with manifest");
        assert_eq!(parsed_with, req_with_manifest);

        // deny_unknown_fields on PublicPromoteRequest
        let mut unknown_req = serde_json::to_value(&req_without_manifest).expect("to_value");
        unknown_req["extra"] = serde_json::Value::Bool(true);
        assert!(serde_json::from_value::<PublicPromoteRequest>(unknown_req).is_err());

        let view = PublicPromoteView {
            session: session.clone(),
            promote_key: format_promote_key(&session, &sample_key()),
            key: sample_key(),
            state: PublicPromoteState::Mode1Committed,
            winner_branch_id: 4,
            winner_snapshot_id: 10,
            mode1_commit_version: 6,
            winner_pinned_mode2: true,
            mode1_durable: true,
            diff_digest: Some(digest),
            diff_bytes: 128,
            diff_applied: true,
        };
        let view_json = serde_json::to_string(&view).expect("serialize view");
        let parsed_view: PublicPromoteView =
            serde_json::from_str(&view_json).expect("deserialize view");
        assert_eq!(parsed_view, view);

        // Omitted binding metadata fields default cleanly on deserialization.
        let omitted_view = serde_json::json!({
            "session": session,
            "promote_key": format_promote_key(&session, &sample_key()),
            "key": sample_key(),
            "state": "mode1_committed",
            "winner_branch_id": 4,
            "winner_snapshot_id": 10,
            "mode1_commit_version": 6,
            "winner_pinned_mode2": true,
            "mode1_durable": true
        });
        let parsed_omitted_view: PublicPromoteView =
            serde_json::from_value(omitted_view).expect("deserialize view with defaults");
        assert_eq!(
            parsed_omitted_view,
            PublicPromoteView {
                diff_digest: None,
                diff_bytes: 0,
                diff_applied: false,
                ..view.clone()
            }
        );

        let mut unknown_view = serde_json::to_value(&view).expect("to_value");
        unknown_view["extra"] = serde_json::Value::Null;
        assert!(serde_json::from_value::<PublicPromoteView>(unknown_view).is_err());
    }
}
