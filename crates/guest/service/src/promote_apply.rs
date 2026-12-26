//! Shared, hardened manifest validation and two-phase contained apply for
//! workspace promote diffs across Mode 1 (`GuestHttp`) and Mode 2 (`sandproof-branchd`).

use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use sandproof_guest_runtime::branch_ns::{BranchPathError, ContainedRoot, RawLeafStat};
use sandproof_protocol::lifecycle::{
    ContentDigest, MAX_PROMOTE_DIFF_BYTES, MAX_PROMOTE_DIFF_ENTRIES, PROMOTE_DIFF_FORMAT_VERSION,
    PromoteDiffEntryDecision, PromoteDiffManifest, PromoteDiffOp, PromotePathFlags,
    decide_promote_diff_entry, inspect_promote_diff_path,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

const MAX_PREFLIGHT_SCAN_DEPTH: usize = 64;
const MAX_PREFLIGHT_DELETE_VISITED: usize = 16_384;

/// Request payload for `POST /promote/apply-diff`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyDiffRequest {
    pub diff_digest: ContentDigest,
    pub diff_bytes: u64,
    pub manifest: PromoteDiffManifest,
}

/// Response payload for `POST /promote/apply-diff`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyDiffResponse {
    pub applied_ops: u64,
    pub applied_bytes: u64,
    pub diff_digest: ContentDigest,
}

/// Typed failure returned by pre-flight validation or contained diff application.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromoteApplyError {
    UnsupportedFormat,
    DigestMismatch,
    EntryDigestMismatch,
    InvalidPath,
    PathEscape,
    SymlinkOrHardlink,
    SpecialFile,
    QuotaExceeded,
    InvalidMode,
    Inactive,
    Branch(BranchPathError),
}

impl std::fmt::Display for PromoteApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for PromoteApplyError {}

impl PromoteApplyError {
    /// Map a `BranchPathError` into the appropriate promote error classification.
    #[must_use]
    pub const fn from_branch(err: BranchPathError) -> Self {
        match err {
            BranchPathError::Traversal => Self::PathEscape,
            BranchPathError::SymlinkLoop => Self::SymlinkOrHardlink,
            other => Self::Branch(other),
        }
    }

    /// Map this error to `(StatusCode, message, close_connection)`.
    #[must_use]
    pub const fn http_status_parts(self) -> (StatusCode, &'static str, bool) {
        match self {
            Self::UnsupportedFormat => (StatusCode::BAD_REQUEST, "unsupported diff format", false),
            Self::DigestMismatch => (StatusCode::BAD_REQUEST, "diff digest mismatch", false),
            Self::EntryDigestMismatch => (
                StatusCode::BAD_REQUEST,
                "diff entry SHA-256 mismatch",
                false,
            ),
            Self::InvalidPath => (StatusCode::BAD_REQUEST, "invalid diff path", false),
            Self::PathEscape => (StatusCode::FORBIDDEN, "path escapes branch root", false),
            Self::SymlinkOrHardlink => (
                StatusCode::FORBIDDEN,
                "symlinks and hardlinks are forbidden in promote diff",
                false,
            ),
            Self::SpecialFile => (
                StatusCode::BAD_REQUEST,
                "special files are forbidden in promote diff",
                false,
            ),
            Self::QuotaExceeded => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "promote diff quota exceeded",
                false,
            ),
            Self::InvalidMode => (StatusCode::BAD_REQUEST, "invalid file or dir mode", false),
            Self::Inactive => (StatusCode::UNAUTHORIZED, "branch inactive", true),
            Self::Branch(err) => map_branch_status(err),
        }
    }

    /// Convert this error into a bounded JSON HTTP error response.
    #[must_use]
    pub fn into_response(self) -> Response {
        let (status, message, close) = self.http_status_parts();
        json_error_response(status, message, close)
    }
}

const fn map_branch_status(err: BranchPathError) -> (StatusCode, &'static str, bool) {
    match err {
        BranchPathError::Traversal => (StatusCode::FORBIDDEN, "path escapes branch root", false),
        BranchPathError::SymlinkLoop => (
            StatusCode::FORBIDDEN,
            "symlinks and hardlinks are forbidden in promote diff",
            false,
        ),
        BranchPathError::NotFound => (StatusCode::NOT_FOUND, "path not found", false),
        BranchPathError::AlreadyExists => (StatusCode::CONFLICT, "path already exists", false),
        BranchPathError::IsDirectory => (StatusCode::BAD_REQUEST, "path is a directory", false),
        BranchPathError::NotDirectory => (StatusCode::BAD_REQUEST, "not a directory", false),
        BranchPathError::PermissionDenied => (StatusCode::FORBIDDEN, "permission denied", false),
        BranchPathError::ResourceExhausted => (
            StatusCode::PAYLOAD_TOO_LARGE,
            "resource limit exceeded",
            false,
        ),
        BranchPathError::InvalidPath | BranchPathError::InvalidRoot => {
            (StatusCode::BAD_REQUEST, "invalid path", false)
        }
        BranchPathError::Io(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "filesystem I/O error",
            false,
        ),
    }
}

/// Encode a JSON value with the given HTTP status.
#[must_use]
pub fn json_ok_response(status: StatusCode, value: &impl Serialize) -> Response {
    match serde_json::to_vec(value) {
        Ok(body) => (status, [("content-type", "application/json")], body).into_response(),
        Err(_) => json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "JSON encode failed",
            false,
        ),
    }
}

/// Encode a structured JSON error response.
#[must_use]
pub fn json_error_response(status: StatusCode, message: &str, close: bool) -> Response {
    let body = serde_json::json!({
        "code": status.as_u16(),
        "message": message,
    });
    let mut resp = match serde_json::to_vec(&body) {
        Ok(bytes) => (status, [("content-type", "application/json")], bytes).into_response(),
        Err(_) => status.into_response(),
    };
    if close {
        resp.headers_mut()
            .insert("connection", HeaderValue::from_static("close"));
    }
    resp
}

/// Admit a single promote diff entry against `decide_promote_diff_entry` using
/// real `RawLeafStat` inode flags and real running quota counters.
///
/// # Errors
/// Exhaustively maps every rejection from `decide_promote_diff_entry` and
/// rejects malformed paths or arithmetic overflow.
pub(crate) fn admit_stat_entry(
    flags: PromotePathFlags,
    stat: RawLeafStat,
    entry_bytes: u64,
    cumulative_bytes: u64,
    max_total_bytes: u64,
    entry_count: u64,
    max_entries: u64,
) -> Result<(u64, u64), PromoteApplyError> {
    let decision = decide_promote_diff_entry(
        flags.is_absolute,
        flags.has_parent_dir,
        stat.is_symlink,
        stat.is_hardlink,
        stat.is_special_device,
        entry_bytes,
        cumulative_bytes,
        max_total_bytes,
        entry_count,
        max_entries,
    );
    match decision {
        PromoteDiffEntryDecision::ApplyRegularOrDir => {
            if flags.is_malformed {
                return Err(PromoteApplyError::InvalidPath);
            }
            let next_bytes = cumulative_bytes
                .checked_add(entry_bytes)
                .ok_or(PromoteApplyError::QuotaExceeded)?;
            let next_entries = entry_count
                .checked_add(1)
                .ok_or(PromoteApplyError::QuotaExceeded)?;
            Ok((next_bytes, next_entries))
        }
        PromoteDiffEntryDecision::RejectPathEscape => Err(PromoteApplyError::PathEscape),
        PromoteDiffEntryDecision::RejectSymlinkOrHardlink => {
            Err(PromoteApplyError::SymlinkOrHardlink)
        }
        PromoteDiffEntryDecision::RejectSpecialFile => Err(PromoteApplyError::SpecialFile),
        PromoteDiffEntryDecision::RejectQuotaExceeded => Err(PromoteApplyError::QuotaExceeded),
    }
}

fn verify_manifest_header(req: &ApplyDiffRequest) -> Result<(), PromoteApplyError> {
    if req.manifest.format_version != PROMOTE_DIFF_FORMAT_VERSION {
        return Err(PromoteApplyError::UnsupportedFormat);
    }
    let actual_digest =
        ContentDigest::from_sha256(Sha256::digest(req.manifest.canonical_bytes()).into());
    if actual_digest != req.diff_digest {
        return Err(PromoteApplyError::DigestMismatch);
    }
    let payload_bytes = req
        .manifest
        .payload_bytes()
        .ok_or(PromoteApplyError::QuotaExceeded)?;
    if payload_bytes != req.diff_bytes {
        return Err(PromoteApplyError::DigestMismatch);
    }
    Ok(())
}

fn validate_op_payload(op: &PromoteDiffOp) -> Result<(&str, u64), PromoteApplyError> {
    match op {
        PromoteDiffOp::UpsertFile {
            path,
            mode,
            sha256,
            bytes,
        } => {
            if *mode > 0o777 {
                return Err(PromoteApplyError::InvalidMode);
            }
            let actual: [u8; 32] = Sha256::digest(bytes).into();
            if actual != *sha256 {
                return Err(PromoteApplyError::EntryDigestMismatch);
            }
            let len = u64::try_from(bytes.len()).map_err(|_| PromoteApplyError::QuotaExceeded)?;
            Ok((path.as_str(), len))
        }
        PromoteDiffOp::CreateDir { path, mode } => {
            if *mode > 0o777 {
                return Err(PromoteApplyError::InvalidMode);
            }
            Ok((path.as_str(), 0))
        }
        PromoteDiffOp::DeletePath { path } => Ok((path.as_str(), 0)),
    }
}

fn stat_for_preflight(
    root: &ContainedRoot,
    path: &str,
    flags: PromotePathFlags,
) -> Result<RawLeafStat, PromoteApplyError> {
    match root.stat_relative_nofollow(path) {
        Ok(st) => Ok(st),
        Err(BranchPathError::Traversal | BranchPathError::InvalidPath)
            if flags.is_absolute || flags.has_parent_dir || flags.is_malformed =>
        {
            Ok(RawLeafStat::default())
        }
        Err(err) => Err(PromoteApplyError::from_branch(err)),
    }
}

fn preflight_delete_subtree(root: &ContainedRoot, path: &str) -> Result<(), PromoteApplyError> {
    let entries = root
        .scan_relative_subtree_nofollow(
            path,
            MAX_PREFLIGHT_SCAN_DEPTH,
            MAX_PREFLIGHT_DELETE_VISITED,
        )
        .map_err(PromoteApplyError::from_branch)?;
    let max_visited = u64::try_from(MAX_PREFLIGHT_DELETE_VISITED).unwrap_or(u64::MAX);
    let mut visited: u64 = 0;
    for (child_rel, child_stat) in entries {
        let child_flags = inspect_promote_diff_path(&child_rel);
        (_, visited) = admit_stat_entry(
            child_flags,
            child_stat,
            0,
            0,
            MAX_PROMOTE_DIFF_BYTES,
            visited,
            max_visited,
        )?;
    }
    Ok(())
}

fn preflight_manifest(
    root: &ContainedRoot,
    req: &ApplyDiffRequest,
) -> Result<(u64, u64), PromoteApplyError> {
    verify_manifest_header(req)?;
    let mut cumulative_bytes: u64 = 0;
    let mut entry_count: u64 = 0;
    for op in &req.manifest.ops {
        let (path, entry_bytes) = validate_op_payload(op)?;
        let flags = inspect_promote_diff_path(path);
        let stat = stat_for_preflight(root, path, flags)?;
        (cumulative_bytes, entry_count) = admit_stat_entry(
            flags,
            stat,
            entry_bytes,
            cumulative_bytes,
            MAX_PROMOTE_DIFF_BYTES,
            entry_count,
            MAX_PROMOTE_DIFF_ENTRIES,
        )?;
        match op {
            PromoteDiffOp::CreateDir { .. } => {
                if stat.exists && !stat.is_dir {
                    return Err(PromoteApplyError::Branch(BranchPathError::AlreadyExists));
                }
            }
            PromoteDiffOp::UpsertFile { .. } => {
                if stat.exists && stat.is_dir {
                    return Err(PromoteApplyError::Branch(BranchPathError::IsDirectory));
                }
            }
            PromoteDiffOp::DeletePath { path } => {
                if stat.exists && stat.is_dir {
                    preflight_delete_subtree(root, path)?;
                }
            }
        }
    }
    Ok((entry_count, cumulative_bytes))
}

/// Validate and apply a verified promote diff manifest to `root` in two phases:
/// 1. Read-only pre-flight (manifest format/digest/modes/SHA-256 + live `NOFOLLOW`
///    stat of every target and full delete subtree fed into `decide_promote_diff_entry`).
/// 2. Atomic per-op apply checking `still_active()` before every op, ending with
///    `sync_filesystem()`.
///
/// # Errors
/// Fails closed without partial apply on pre-flight rejection, returns
/// `PromoteApplyError::Inactive` if `still_active()` returns `false`, or propagates
/// contained filesystem errors.
pub fn apply_verified_manifest_to_contained_root(
    root: &ContainedRoot,
    req: &ApplyDiffRequest,
    mut still_active: impl FnMut() -> bool,
) -> Result<ApplyDiffResponse, PromoteApplyError> {
    if !still_active() {
        return Err(PromoteApplyError::Inactive);
    }
    let (applied_ops, applied_bytes) = preflight_manifest(root, req)?;

    for op in &req.manifest.ops {
        if !still_active() {
            return Err(PromoteApplyError::Inactive);
        }
        match op {
            PromoteDiffOp::CreateDir { path, mode } => {
                root.apply_promote_create_dir(path, *mode)
                    .map_err(PromoteApplyError::from_branch)?;
            }
            PromoteDiffOp::UpsertFile {
                path, mode, bytes, ..
            } => {
                root.apply_promote_upsert_file(path, *mode, bytes)
                    .map_err(PromoteApplyError::from_branch)?;
            }
            PromoteDiffOp::DeletePath { path } => {
                root.apply_promote_delete_path(path)
                    .map_err(PromoteApplyError::from_branch)?;
            }
        }
    }

    root.sync_filesystem()
        .map_err(PromoteApplyError::from_branch)?;
    Ok(ApplyDiffResponse {
        applied_ops,
        applied_bytes,
        diff_digest: req.diff_digest,
    })
}
