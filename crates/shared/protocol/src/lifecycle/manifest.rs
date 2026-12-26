use super::{CaptureId, ContentDigest, ExpectedSession, IncarnationId, OperationBinding};
use crate::ResourceId;
use serde::{Deserialize, Serialize};

pub const MANIFEST_FORMAT_VERSION: u16 = 1;
/// This implementation's bounded device profile, not a Firecracker limit.
pub const MAX_WRITABLE_DRIVES: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureBinding {
    pub operation: OperationBinding,
    pub source_incarnation: IncarnationId,
    pub capture: CaptureId,
}

/// Protected VM configuration, not a list of arbitrary host input paths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WritableDrive {
    pub drive_id: ResourceId,
    /// Path relative to the original jail; the VMM API uses a leading slash.
    pub jail_relative_path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VmCompatibility {
    pub snapshot_format: u16,
    pub tool: ContentDigest,
    pub cpu: ContentDigest,
    pub devices: ContentDigest,
    pub image_configuration: ContentDigest,
    /// Ordered exactly as in the protected device profile.
    pub writable_drives: Vec<WritableDrive>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SnapshotFileKind {
    State {},
    Memory {},
    Disk { drive_id: ResourceId },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotFile {
    pub kind: SnapshotFileKind,
    pub relative_path: String,
    pub length: u64,
    pub digest: ContentDigest,
}

/// Ordered state, memory and one disk per declared writable drive.
///
/// Validation proves shape and complete expected-value binding, not that files
/// exist, their contents match, a VM is frozen or publication is durable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotManifest {
    pub format_version: u16,
    pub binding: CaptureBinding,
    pub compatibility: VmCompatibility,
    pub files: Vec<SnapshotFile>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManifestError {
    UnsupportedVersion,
    BindingMismatch,
    InvalidBinding,
    IncompatibleProfile,
    InvalidDriveProfile,
    FileSetMismatch,
    InvalidPath,
    InvalidLength,
    LengthOverflow,
}

/// Fixed bundle names are generated from a bounded profile index, never a path.
#[must_use]
pub fn disk_bundle_path(index: usize) -> Option<String> {
    // Closed names for this bounded profile avoid a dynamic formatting graph.
    let name = match index {
        0 => "disk-0.img",
        1 => "disk-1.img",
        2 => "disk-2.img",
        3 => "disk-3.img",
        4 => "disk-4.img",
        5 => "disk-5.img",
        6 => "disk-6.img",
        7 => "disk-7.img",
        8 => "disk-8.img",
        9 => "disk-9.img",
        10 => "disk-10.img",
        11 => "disk-11.img",
        12 => "disk-12.img",
        13 => "disk-13.img",
        14 => "disk-14.img",
        15 => "disk-15.img",
        _ => return None,
    };
    Some(name.to_owned())
}

fn valid_jail_relative_path(path: &str) -> bool {
    if path.is_empty() || path.len() > 4096 {
        return false;
    }
    let mut length = 0usize;
    let mut dots = true;
    let bytes = path.as_bytes();
    let mut index = 0usize;
    let mut valid = true;
    while index < bytes.len() && valid {
        let byte = bytes[index];
        if byte == b'\0' || byte == b'\\' {
            valid = false;
        } else if byte == b'/' {
            valid = length > 0 && !(dots && length <= 2);
            if valid {
                length = 0;
                dots = true;
            }
        } else {
            length += 1;
            dots &= byte == b'.';
        }
        index += 1;
    }
    valid && length > 0 && !(dots && length <= 2)
}

fn distinct_drive(drives: &[WritableDrive], index: usize) -> bool {
    let mut earlier = 0usize;
    let mut distinct = true;
    while earlier < index && distinct {
        distinct = different_drive(&drives[index], &drives[earlier]);
        earlier += 1;
    }
    distinct
}

fn different_drive(drive: &WritableDrive, earlier: &WritableDrive) -> bool {
    drive.drive_id != earlier.drive_id && drive.jail_relative_path != earlier.jail_relative_path
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SnapshotFileShape {
    State,
    Memory,
    Disk,
}

pub(crate) const fn valid_drive_profile_bounds(snapshot_format: u16, drive_count: usize) -> bool {
    snapshot_format != 0 && drive_count > 0 && drive_count <= MAX_WRITABLE_DRIVES
}

pub(crate) fn check_manifest_header(
    format_version: u16,
    binding_matches: bool,
    protocol_version: u16,
    key_deployment_matches_node: bool,
    expected: ExpectedSession,
    compatibility_matches: bool,
) -> Result<(), ManifestError> {
    if format_version != MANIFEST_FORMAT_VERSION {
        return Err(ManifestError::UnsupportedVersion);
    }
    if !binding_matches {
        return Err(ManifestError::BindingMismatch);
    }
    if protocol_version != super::PROTOCOL_VERSION
        || !key_deployment_matches_node
        || !matches!(expected, ExpectedSession::Version(v) if v >= 1)
    {
        return Err(ManifestError::InvalidBinding);
    }
    if !compatibility_matches {
        return Err(ManifestError::IncompatibleProfile);
    }
    Ok(())
}

pub(crate) fn check_snapshot_file_entry(
    shape: SnapshotFileShape,
    index: usize,
    expected_drive_matches: bool,
    path_matches: bool,
    length: u64,
    running_total: u64,
) -> Result<u64, ManifestError> {
    match shape {
        SnapshotFileShape::State => {
            if index != 0 {
                return Err(ManifestError::FileSetMismatch);
            }
        }
        SnapshotFileShape::Memory => {
            if index != 1 {
                return Err(ManifestError::FileSetMismatch);
            }
        }
        SnapshotFileShape::Disk => {
            if index < 2 || index - 2 >= MAX_WRITABLE_DRIVES || !expected_drive_matches {
                return Err(ManifestError::FileSetMismatch);
            }
        }
    }
    if !path_matches {
        return Err(ManifestError::InvalidPath);
    }
    if length == 0 {
        return Err(ManifestError::InvalidLength);
    }
    running_total
        .checked_add(length)
        .ok_or(ManifestError::LengthOverflow)
}

impl VmCompatibility {
    /// # Errors
    /// Rejects missing/duplicate drives, path aliases and unsupported shape.
    pub fn validate(&self) -> Result<(), ManifestError> {
        if !valid_drive_profile_bounds(self.snapshot_format, self.writable_drives.len()) {
            return Err(ManifestError::InvalidDriveProfile);
        }
        let mut index = 0usize;
        let mut valid = true;
        while index < self.writable_drives.len() && valid {
            valid = valid_jail_relative_path(&self.writable_drives[index].jail_relative_path)
                && distinct_drive(&self.writable_drives, index);
            index += 1;
        }
        if valid {
            Ok(())
        } else {
            Err(ManifestError::InvalidDriveProfile)
        }
    }
}

fn file_length_into(
    file: &SnapshotFile,
    index: usize,
    profile: &VmCompatibility,
    running_total: u64,
) -> Result<u64, ManifestError> {
    let (shape, expected_drive_matches, expected_path) = match &file.kind {
        SnapshotFileKind::State {} => (
            SnapshotFileShape::State,
            false,
            Some("state.bin".to_owned()),
        ),
        SnapshotFileKind::Memory {} => (
            SnapshotFileShape::Memory,
            false,
            Some("memory.bin".to_owned()),
        ),
        SnapshotFileKind::Disk { drive_id } => {
            let expected_drive_matches = index >= 2
                && profile
                    .writable_drives
                    .get(index - 2)
                    .is_some_and(|d| d.drive_id == *drive_id);
            let expected_path = index.checked_sub(2).and_then(disk_bundle_path);
            (
                SnapshotFileShape::Disk,
                expected_drive_matches,
                expected_path,
            )
        }
    };
    let path_matches = expected_path.is_some_and(|expected| file.relative_path == expected);
    check_snapshot_file_entry(
        shape,
        index,
        expected_drive_matches,
        path_matches,
        file.length,
        running_total,
    )
}

impl SnapshotManifest {
    /// Compare against the original capture and protected device profile.
    ///
    /// Caller obtains both expected values from the original accepted capture
    /// and protected configuration, not by reading them back from this manifest.
    /// A later resume has its own operation key; it must not replace the capture
    /// operation in `expected`. The profile's shape does not establish external
    /// VMM compatibility, even when two arbitrary profiles compare equal.
    /// # Errors
    /// Preserves version, binding, profile, file-set, path and length order.
    pub fn validate(
        &self,
        expected: &CaptureBinding,
        profile: &VmCompatibility,
    ) -> Result<u64, ManifestError> {
        let operation = &self.binding.operation;
        check_manifest_header(
            self.format_version,
            self.binding == *expected,
            operation.protocol_version,
            operation.key.deployment == operation.node.deployment_id,
            operation.expected,
            self.compatibility == *profile,
        )?;
        profile.validate()?;
        if self.files.len() != 2 + profile.writable_drives.len() {
            return Err(ManifestError::FileSetMismatch);
        }
        let mut total = Ok(0u64);
        let mut index = 0usize;
        while index < self.files.len() {
            let Ok(current) = total else {
                break;
            };
            total = file_length_into(&self.files[index], index, profile, current);
            index += 1;
        }
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::ContentDigest;

    #[test]
    fn file_length_into_delegates_drive_and_bounds_checks_without_panic() {
        let digest = ContentDigest::from_sha256([1; 32]);
        let drive_id = ResourceId::try_from("rootfs").unwrap();
        let profile = VmCompatibility {
            snapshot_format: 1,
            tool: digest,
            cpu: digest,
            devices: digest,
            image_configuration: digest,
            writable_drives: vec![WritableDrive {
                drive_id: drive_id.clone(),
                jail_relative_path: "rootfs.ext4".into(),
            }],
        };
        let disk_file = SnapshotFile {
            kind: SnapshotFileKind::Disk { drive_id },
            relative_path: "disk-0.img".into(),
            length: 42,
            digest,
        };
        // Disk at index < 2 or out-of-range index must reject via check_snapshot_file_entry without panicking.
        assert_eq!(
            file_length_into(&disk_file, 0, &profile, 0),
            Err(ManifestError::FileSetMismatch)
        );
        assert_eq!(
            file_length_into(&disk_file, 3, &profile, 0),
            Err(ManifestError::FileSetMismatch)
        );
        assert_eq!(file_length_into(&disk_file, 2, &profile, 0), Ok(42));

        let wrong_drive = SnapshotFile {
            kind: SnapshotFileKind::Disk {
                drive_id: ResourceId::try_from("other").unwrap(),
            },
            relative_path: "disk-0.img".into(),
            length: 42,
            digest,
        };
        assert_eq!(
            file_length_into(&wrong_drive, 2, &profile, 0),
            Err(ManifestError::FileSetMismatch)
        );
    }
}
