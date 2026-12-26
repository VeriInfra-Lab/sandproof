//! Workspace promote diff manifest, path inspection, and pure entry admission.
//!
//! Carrying a digest or canonical encoding is distinct from hashing or
//! safely applying files inside a target workspace.

use serde::{Deserialize, Serialize};

pub const PROMOTE_DIFF_FORMAT_VERSION: u16 = 1;
pub const MAX_PROMOTE_DIFF_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_PROMOTE_DIFF_ENTRIES: u64 = 4096;
pub const MAX_PROMOTE_PATH_BYTES: usize = 1024;
pub const PROMOTE_DIFF_HASH_DOMAIN: &[u8] = b"VERINEST_PROMOTE_DIFF_V1\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromoteDiffEntryDecision {
    ApplyRegularOrDir,
    RejectPathEscape,
    RejectSymlinkOrHardlink,
    RejectSpecialFile,
    RejectQuotaExceeded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromotePathFlags {
    pub is_absolute: bool,
    pub has_parent_dir: bool,
    pub is_malformed: bool,
}

/// Pure, Charon/Aeneas-extractable admission decision for one promote diff entry.
#[must_use]
#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
pub const fn decide_promote_diff_entry(
    is_absolute: bool,
    has_parent_dir: bool,
    is_symlink: bool,
    is_hardlink: bool,
    is_special_device: bool,
    entry_bytes: u64,
    cumulative_bytes: u64,
    max_total_bytes: u64,
    entry_count: u64,
    max_entries: u64,
) -> PromoteDiffEntryDecision {
    if is_absolute || has_parent_dir {
        PromoteDiffEntryDecision::RejectPathEscape
    } else if is_symlink || is_hardlink {
        PromoteDiffEntryDecision::RejectSymlinkOrHardlink
    } else if is_special_device {
        PromoteDiffEntryDecision::RejectSpecialFile
    } else {
        match cumulative_bytes.checked_add(entry_bytes) {
            None => PromoteDiffEntryDecision::RejectQuotaExceeded,
            Some(next_bytes) => match entry_count.checked_add(1) {
                None => PromoteDiffEntryDecision::RejectQuotaExceeded,
                Some(next_entries) => {
                    if next_bytes > max_total_bytes || next_entries > max_entries {
                        PromoteDiffEntryDecision::RejectQuotaExceeded
                    } else {
                        PromoteDiffEntryDecision::ApplyRegularOrDir
                    }
                }
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum PromoteDiffOp {
    UpsertFile {
        path: String,
        mode: u32,
        sha256: [u8; 32],
        bytes: Vec<u8>,
    },
    CreateDir {
        path: String,
        mode: u32,
    },
    DeletePath {
        path: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromoteDiffManifest {
    pub format_version: u16,
    pub ops: Vec<PromoteDiffOp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromoteDiffValidationError {
    UnsupportedFormat,
    InvalidMode,
    PathEscape,
    InvalidPath,
    QuotaExceeded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromoteDiffValidationSummary {
    pub entry_count: u64,
    pub total_bytes: u64,
}

/// Validate manifest format version, mode bits (`<= 0o777`), path safety, and
/// cumulative entry/byte quotas strictly through `decide_promote_diff_entry`.
///
/// # Errors
/// Returns `PromoteDiffValidationError` if any check fails.
pub fn validate_diff_manifest(
    manifest: &PromoteDiffManifest,
    max_total_bytes: u64,
    max_entries: u64,
) -> Result<PromoteDiffValidationSummary, PromoteDiffValidationError> {
    if manifest.format_version != PROMOTE_DIFF_FORMAT_VERSION {
        return Err(PromoteDiffValidationError::UnsupportedFormat);
    }
    let mut cumulative_bytes: u64 = 0;
    let mut entry_count: u64 = 0;
    for op in &manifest.ops {
        let (path, entry_bytes) = match op {
            PromoteDiffOp::UpsertFile {
                path, mode, bytes, ..
            } => {
                if *mode > 0o777 {
                    return Err(PromoteDiffValidationError::InvalidMode);
                }
                let len = u64::try_from(bytes.len())
                    .map_err(|_| PromoteDiffValidationError::QuotaExceeded)?;
                (path.as_str(), len)
            }
            PromoteDiffOp::CreateDir { path, mode } => {
                if *mode > 0o777 {
                    return Err(PromoteDiffValidationError::InvalidMode);
                }
                (path.as_str(), 0)
            }
            PromoteDiffOp::DeletePath { path } => (path.as_str(), 0),
        };
        let flags = inspect_promote_diff_path(path);
        match decide_promote_diff_entry(
            flags.is_absolute,
            flags.has_parent_dir,
            false,
            false,
            false,
            entry_bytes,
            cumulative_bytes,
            max_total_bytes,
            entry_count,
            max_entries,
        ) {
            PromoteDiffEntryDecision::ApplyRegularOrDir => {
                if flags.is_malformed {
                    return Err(PromoteDiffValidationError::InvalidPath);
                }
            }
            PromoteDiffEntryDecision::RejectPathEscape => {
                return Err(PromoteDiffValidationError::PathEscape);
            }
            PromoteDiffEntryDecision::RejectSymlinkOrHardlink
            | PromoteDiffEntryDecision::RejectSpecialFile => {
                return Err(PromoteDiffValidationError::InvalidPath);
            }
            PromoteDiffEntryDecision::RejectQuotaExceeded => {
                return Err(PromoteDiffValidationError::QuotaExceeded);
            }
        }
        cumulative_bytes = cumulative_bytes
            .checked_add(entry_bytes)
            .ok_or(PromoteDiffValidationError::QuotaExceeded)?;
        entry_count = entry_count
            .checked_add(1)
            .ok_or(PromoteDiffValidationError::QuotaExceeded)?;
    }
    Ok(PromoteDiffValidationSummary {
        entry_count,
        total_bytes: cumulative_bytes,
    })
}

impl PromoteDiffManifest {
    /// Validate manifest format version, modes, paths, and quotas using
    /// `decide_promote_diff_entry`.
    /// # Errors
    /// Returns `PromoteDiffValidationError` if any check fails.
    pub fn validate(
        &self,
        max_total_bytes: u64,
        max_entries: u64,
    ) -> Result<PromoteDiffValidationSummary, PromoteDiffValidationError> {
        validate_diff_manifest(self, max_total_bytes, max_entries)
    }

    /// Checked sum of all `UpsertFile` payload lengths in bytes.
    #[must_use]
    pub fn payload_bytes(&self) -> Option<u64> {
        let mut total: u64 = 0;
        for op in &self.ops {
            let op_bytes = match op {
                PromoteDiffOp::UpsertFile { bytes, .. } => u64::try_from(bytes.len()).ok()?,
                PromoteDiffOp::CreateDir { .. } | PromoteDiffOp::DeletePath { .. } => 0,
            };
            total = total.checked_add(op_bytes)?;
        }
        Some(total)
    }

    /// Append the domain-separated canonical byte encoding of this manifest.
    pub fn write_canonical_bytes(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(PROMOTE_DIFF_HASH_DOMAIN);
        out.extend_from_slice(&(self.ops.len() as u64).to_be_bytes());
        for op in &self.ops {
            match op {
                PromoteDiffOp::UpsertFile {
                    path,
                    mode,
                    sha256,
                    bytes,
                } => {
                    out.push(0x01);
                    out.extend_from_slice(&(path.len() as u64).to_be_bytes());
                    out.extend_from_slice(path.as_bytes());
                    out.extend_from_slice(&mode.to_be_bytes());
                    out.extend_from_slice(sha256);
                    out.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
                    out.extend_from_slice(bytes);
                }
                PromoteDiffOp::CreateDir { path, mode } => {
                    out.push(0x02);
                    out.extend_from_slice(&(path.len() as u64).to_be_bytes());
                    out.extend_from_slice(path.as_bytes());
                    out.extend_from_slice(&mode.to_be_bytes());
                }
                PromoteDiffOp::DeletePath { path } => {
                    out.push(0x03);
                    out.extend_from_slice(&(path.len() as u64).to_be_bytes());
                    out.extend_from_slice(path.as_bytes());
                }
            }
        }
    }

    /// Return the domain-separated canonical byte encoding of this manifest.
    #[must_use]
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write_canonical_bytes(&mut out);
        out
    }
}

/// Inspect a relative workspace diff path for escape or malformed-shape flags.
#[must_use]
pub fn inspect_promote_diff_path(path: &str) -> PromotePathFlags {
    let is_absolute = path.starts_with('/') || path.starts_with('\\');
    let has_parent_dir = path.split(['/', '\\']).any(|seg| seg == "..");
    let is_malformed = path.is_empty()
        || path.len() > MAX_PROMOTE_PATH_BYTES
        || path.contains('\0')
        || path.contains('\\')
        || path.starts_with('/')
        || path.ends_with('/')
        || path.split('/').any(|seg| seg.is_empty() || seg == ".");

    PromotePathFlags {
        is_absolute,
        has_parent_dir,
        is_malformed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decide_promote_diff_entry_precedence_and_all_branches() {
        // 1. Path escape takes precedence over everything else.
        assert_eq!(
            decide_promote_diff_entry(true, true, true, true, true, 10, 0, 1, 0, 0),
            PromoteDiffEntryDecision::RejectPathEscape
        );
        assert_eq!(
            decide_promote_diff_entry(false, true, true, true, true, 10, 0, 1, 0, 0),
            PromoteDiffEntryDecision::RejectPathEscape
        );

        // 2. Symlink or hardlink takes precedence over special device and quota.
        assert_eq!(
            decide_promote_diff_entry(false, false, true, false, true, 10, 0, 1, 0, 0),
            PromoteDiffEntryDecision::RejectSymlinkOrHardlink
        );
        assert_eq!(
            decide_promote_diff_entry(false, false, false, true, true, 10, 0, 1, 0, 0),
            PromoteDiffEntryDecision::RejectSymlinkOrHardlink
        );

        // 3. Special file takes precedence over quota.
        assert_eq!(
            decide_promote_diff_entry(false, false, false, false, true, 10, 0, 1, 0, 0),
            PromoteDiffEntryDecision::RejectSpecialFile
        );

        // 4. Quota exceeded via byte overflow, entry count overflow, and limit comparisons.
        assert_eq!(
            decide_promote_diff_entry(
                false,
                false,
                false,
                false,
                false,
                1,
                u64::MAX,
                u64::MAX,
                0,
                10
            ),
            PromoteDiffEntryDecision::RejectQuotaExceeded
        );
        assert_eq!(
            decide_promote_diff_entry(
                false,
                false,
                false,
                false,
                false,
                0,
                0,
                u64::MAX,
                u64::MAX,
                u64::MAX
            ),
            PromoteDiffEntryDecision::RejectQuotaExceeded
        );
        assert_eq!(
            decide_promote_diff_entry(false, false, false, false, false, 5, 6, 10, 0, 10),
            PromoteDiffEntryDecision::RejectQuotaExceeded
        );
        assert_eq!(
            decide_promote_diff_entry(false, false, false, false, false, 1, 0, 10, 10, 10),
            PromoteDiffEntryDecision::RejectQuotaExceeded
        );

        // 5. Boundary admit at exact limits.
        assert_eq!(
            decide_promote_diff_entry(false, false, false, false, false, 4, 6, 10, 9, 10),
            PromoteDiffEntryDecision::ApplyRegularOrDir
        );
    }

    #[test]
    fn inspect_promote_diff_path_cases() {
        assert_eq!(
            inspect_promote_diff_path("/etc/passwd"),
            PromotePathFlags {
                is_absolute: true,
                has_parent_dir: false,
                is_malformed: true,
            }
        );
        assert_eq!(
            inspect_promote_diff_path("\\windows\\system32"),
            PromotePathFlags {
                is_absolute: true,
                has_parent_dir: false,
                is_malformed: true,
            }
        );
        assert_eq!(
            inspect_promote_diff_path(".."),
            PromotePathFlags {
                is_absolute: false,
                has_parent_dir: true,
                is_malformed: false,
            }
        );
        assert_eq!(
            inspect_promote_diff_path("a/../b"),
            PromotePathFlags {
                is_absolute: false,
                has_parent_dir: true,
                is_malformed: false,
            }
        );
        assert_eq!(
            inspect_promote_diff_path(""),
            PromotePathFlags {
                is_absolute: false,
                has_parent_dir: false,
                is_malformed: true,
            }
        );
        assert_eq!(
            inspect_promote_diff_path("."),
            PromotePathFlags {
                is_absolute: false,
                has_parent_dir: false,
                is_malformed: true,
            }
        );
        assert_eq!(
            inspect_promote_diff_path("a//b"),
            PromotePathFlags {
                is_absolute: false,
                has_parent_dir: false,
                is_malformed: true,
            }
        );
        assert_eq!(
            inspect_promote_diff_path("a/b/"),
            PromotePathFlags {
                is_absolute: false,
                has_parent_dir: false,
                is_malformed: true,
            }
        );
        assert_eq!(
            inspect_promote_diff_path("a\0b"),
            PromotePathFlags {
                is_absolute: false,
                has_parent_dir: false,
                is_malformed: true,
            }
        );
        assert_eq!(MAX_PROMOTE_PATH_BYTES, 1024);
        let too_long = "a".repeat(MAX_PROMOTE_PATH_BYTES + 1);
        assert_eq!(
            inspect_promote_diff_path(&too_long),
            PromotePathFlags {
                is_absolute: false,
                has_parent_dir: false,
                is_malformed: true,
            }
        );
        let max_len = "a".repeat(MAX_PROMOTE_PATH_BYTES);
        assert_eq!(
            inspect_promote_diff_path(&max_len),
            PromotePathFlags {
                is_absolute: false,
                has_parent_dir: false,
                is_malformed: false,
            }
        );
        assert_eq!(
            inspect_promote_diff_path("app/src/main.rs"),
            PromotePathFlags {
                is_absolute: false,
                has_parent_dir: false,
                is_malformed: false,
            }
        );
    }

    #[test]
    fn manifest_serde_roundtrip_and_deny_unknown_fields() {
        let manifest = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops: vec![
                PromoteDiffOp::CreateDir {
                    path: "app".to_owned(),
                    mode: 0o755,
                },
                PromoteDiffOp::UpsertFile {
                    path: "app/hello.txt".to_owned(),
                    mode: 0o644,
                    sha256: [0x11; 32],
                    bytes: b"hello\n".to_vec(),
                },
                PromoteDiffOp::DeletePath {
                    path: "app/old.txt".to_owned(),
                },
            ],
        };

        assert_eq!(manifest.payload_bytes(), Some(6));

        let json = serde_json::to_string(&manifest).expect("serialize manifest");
        let parsed: PromoteDiffManifest =
            serde_json::from_str(&json).expect("deserialize manifest");
        assert_eq!(parsed, manifest);

        let extra_manifest = r#"{"format_version":1,"ops":[],"extra":true}"#;
        assert!(serde_json::from_str::<PromoteDiffManifest>(extra_manifest).is_err());

        let extra_op = r#"{"format_version":1,"ops":[{"op":"delete_path","path":"a","extra":1}]}"#;
        assert!(serde_json::from_str::<PromoteDiffManifest>(extra_op).is_err());
    }

    #[test]
    fn golden_canonical_bytes_vector() {
        // SHA-256 of b"hello\n"
        let hello_sha256: [u8; 32] = [
            0x58, 0x91, 0xb5, 0xb5, 0x22, 0xd5, 0xdf, 0x08, 0x6d, 0x0f, 0xf0, 0xb1, 0x10, 0xfb,
            0xd9, 0xd2, 0x1b, 0xb4, 0xfc, 0x71, 0x63, 0xaf, 0x34, 0xd0, 0x82, 0x86, 0xa2, 0xe8,
            0x46, 0xf6, 0xbe, 0x03,
        ];

        let manifest = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops: vec![
                PromoteDiffOp::CreateDir {
                    path: "app".to_owned(),
                    mode: 0o755,
                },
                PromoteDiffOp::UpsertFile {
                    path: "app/hello.txt".to_owned(),
                    mode: 0o644,
                    sha256: hello_sha256,
                    bytes: b"hello\n".to_vec(),
                },
                PromoteDiffOp::DeletePath {
                    path: "app/old.txt".to_owned(),
                },
            ],
        };

        let canonical = manifest.canonical_bytes();
        let expected: &[u8] = &[
            0x56, 0x45, 0x52, 0x49, 0x4e, 0x45, 0x53, 0x54, 0x5f, 0x50, 0x52, 0x4f, 0x4d, 0x4f,
            0x54, 0x45, 0x5f, 0x44, 0x49, 0x46, 0x46, 0x5f, 0x56, 0x31, 0x00, // domain (25)
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, // ops.len() = 3
            0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x61, 0x70, 0x70, 0x00, 0x00,
            0x01, 0xed, // CreateDir("app", 0o755)
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0d, 0x61, 0x70, 0x70, 0x2f, 0x68,
            0x65, 0x6c, 0x6c, 0x6f, 0x2e, 0x74, 0x78, 0x74, 0x00, 0x00, 0x01, 0xa4, 0x58, 0x91,
            0xb5, 0xb5, 0x22, 0xd5, 0xdf, 0x08, 0x6d, 0x0f, 0xf0, 0xb1, 0x10, 0xfb, 0xd9, 0xd2,
            0x1b, 0xb4, 0xfc, 0x71, 0x63, 0xaf, 0x34, 0xd0, 0x82, 0x86, 0xa2, 0xe8, 0x46, 0xf6,
            0xbe, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x68, 0x65, 0x6c, 0x6c,
            0x6f, 0x0a, // UpsertFile("app/hello.txt", 0o644, sha256, "hello\n")
            0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0b, 0x61, 0x70, 0x70, 0x2f, 0x6f,
            0x6c, 0x64, 0x2e, 0x74, 0x78, 0x74, // DeletePath("app/old.txt")
        ];
        assert_eq!(canonical.len(), 141);
        assert_eq!(canonical.as_slice(), expected);
    }

    #[test]
    fn validate_diff_manifest_enforces_decide_promote_diff_entry_and_precedence() {
        let valid = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops: vec![
                PromoteDiffOp::CreateDir {
                    path: "app".to_owned(),
                    mode: 0o755,
                },
                PromoteDiffOp::UpsertFile {
                    path: "app/hello.txt".to_owned(),
                    mode: 0o644,
                    sha256: [0x11; 32],
                    bytes: b"hello".to_vec(),
                },
                PromoteDiffOp::DeletePath {
                    path: "app/old.txt".to_owned(),
                },
            ],
        };
        assert_eq!(
            valid.validate(10, 3),
            Ok(PromoteDiffValidationSummary {
                entry_count: 3,
                total_bytes: 5,
            })
        );
        assert_eq!(
            valid.validate(4, 3),
            Err(PromoteDiffValidationError::QuotaExceeded)
        );
        assert_eq!(
            valid.validate(10, 2),
            Err(PromoteDiffValidationError::QuotaExceeded)
        );

        let wrong_version = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION + 1,
            ops: vec![],
        };
        assert_eq!(
            wrong_version.validate(100, 10),
            Err(PromoteDiffValidationError::UnsupportedFormat)
        );

        let bad_mode = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops: vec![PromoteDiffOp::CreateDir {
                path: "app".to_owned(),
                mode: 0o4755,
            }],
        };
        assert_eq!(
            bad_mode.validate(100, 10),
            Err(PromoteDiffValidationError::InvalidMode)
        );

        // Absolute/escape path takes precedence over malformed and quota (max_entries = 0).
        let abs_escape = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops: vec![PromoteDiffOp::DeletePath {
                path: "/etc/passwd".to_owned(),
            }],
        };
        assert_eq!(
            abs_escape.validate(0, 0),
            Err(PromoteDiffValidationError::PathEscape)
        );

        let parent_escape = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops: vec![PromoteDiffOp::DeletePath {
                path: "app/../secret".to_owned(),
            }],
        };
        assert_eq!(
            parent_escape.validate(0, 0),
            Err(PromoteDiffValidationError::PathEscape)
        );

        let malformed = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops: vec![PromoteDiffOp::DeletePath {
                path: "app//file".to_owned(),
            }],
        };
        assert_eq!(
            malformed.validate(100, 10),
            Err(PromoteDiffValidationError::InvalidPath)
        );
    }
}
