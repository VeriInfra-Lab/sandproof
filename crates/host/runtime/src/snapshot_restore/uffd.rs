//! Firecracker 1.16.1 `MemBackend::{File, Uffd}` protocol, UFFD `SCM_RIGHTS`
//! socket handshake parsing, and pre-fault-free `File` lazy-paging helpers.
//! Pure safe Rust (`#![forbid(unsafe_code)]`).

use super::super::RuntimeError;
use rustix::{
    cmsg_space,
    fs::{Advice, fadvise},
    net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, recvmsg, sockopt},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::IoSliceMut,
    mem::MaybeUninit,
    num::NonZeroU64,
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::Component,
};

#[allow(dead_code)]
const MAX_UFFD_HANDSHAKE_BYTES: usize = 65_536;
#[allow(dead_code)]
const MIN_PAGE_SIZE: u64 = 4096;
const UNIX_PATH_MAX: usize = 108;

/// Firecracker 1.16.1 `/snapshot/load` `mem_backend` configuration.
///
/// Both variants serialize `backend_type` and `backend_path` per the fixed
/// Firecracker 1.16.1 `OpenAPI` schema (`"File"` points to the guest memory file;
/// `"Uffd"` points to the UFFD handler Unix domain socket inside the jail).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "backend_type")]
pub enum MemBackend {
    File {
        backend_path: String,
    },
    Uffd {
        #[serde(rename = "backend_path")]
        uds_path: String,
    },
}

impl MemBackend {
    /// Default Firecracker jail path for the File demand-paging backend.
    #[must_use]
    pub fn default_restore_file() -> Self {
        Self::File {
            backend_path: "/restore/restore-memory.bin".into(),
        }
    }

    /// Return the configured backend path (memory file or UFFD Unix socket).
    #[must_use]
    pub fn backend_path(&self) -> &str {
        match self {
            Self::File { backend_path } => backend_path,
            Self::Uffd { uds_path } => uds_path,
        }
    }

    /// Validate chroot-relative path safety and Unix socket length limits.
    ///
    /// # Errors
    /// Returns [`RuntimeError::InvalidConfiguration`] if the path is empty,
    /// relative, contains `..` / NUL bytes, or (for `Uffd`) exceeds the Linux
    /// `sun_path` limit.
    pub fn validate(&self) -> Result<(), RuntimeError> {
        let path = self.backend_path();
        if path.is_empty() || !path.starts_with('/') || path.as_bytes().contains(&0) {
            return Err(RuntimeError::InvalidConfiguration(
                "mem_backend path must be a non-empty jail-absolute path",
            ));
        }
        if std::path::Path::new(path)
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(RuntimeError::InvalidConfiguration(
                "mem_backend path must not contain parent traversal",
            ));
        }
        if matches!(self, Self::Uffd { .. }) && path.len() >= UNIX_PATH_MAX {
            return Err(RuntimeError::InvalidConfiguration(
                "UFFD uds_path exceeds Linux Unix socket limit",
            ));
        }
        Ok(())
    }
}

/// Complete Firecracker 1.16.1 `PUT /snapshot/load` request payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotLoadRequest {
    pub snapshot_path: String,
    pub mem_backend: MemBackend,
    pub track_dirty_pages: bool,
    pub resume_vm: bool,
    #[serde(default)]
    pub network_overrides: Vec<serde_json::Value>,
    #[serde(default)]
    pub clock_realtime: bool,
}

impl SnapshotLoadRequest {
    /// Construct and validate a Firecracker 1.16.1 `/snapshot/load` request.
    ///
    /// # Errors
    /// Returns [`RuntimeError::InvalidConfiguration`] if `snapshot_path` or
    /// `mem_backend` fails jail-path validation.
    pub fn new(
        snapshot_path: impl Into<String>,
        mem_backend: MemBackend,
        track_dirty_pages: bool,
        resume_vm: bool,
    ) -> Result<Self, RuntimeError> {
        let snapshot_path = snapshot_path.into();
        if snapshot_path.is_empty()
            || !snapshot_path.starts_with('/')
            || snapshot_path.as_bytes().contains(&0)
            || std::path::Path::new(&snapshot_path)
                .components()
                .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(RuntimeError::InvalidConfiguration(
                "snapshot_path must be a non-empty jail-absolute path",
            ));
        }
        mem_backend.validate()?;
        Ok(Self {
            snapshot_path,
            mem_backend,
            track_dirty_pages,
            resume_vm,
            network_overrides: Vec::new(),
            clock_realtime: false,
        })
    }

    /// Standard `/snapshot/load` payload for `/restore/restore-state.bin` using
    /// the `File` backend with `resume_vm: false`.
    #[must_use]
    #[allow(dead_code)]
    pub fn default_paused_file(track_dirty_pages: bool) -> Self {
        Self {
            snapshot_path: "/restore/restore-state.bin".into(),
            mem_backend: MemBackend::default_restore_file(),
            track_dirty_pages,
            resume_vm: false,
            network_overrides: Vec::new(),
            clock_realtime: false,
        }
    }

    /// Serialize this request into a `serde_json::Value`.
    ///
    /// # Errors
    /// Returns [`RuntimeError::Json`] if serialization fails.
    #[allow(dead_code)]
    pub fn to_json_value(&self) -> Result<serde_json::Value, RuntimeError> {
        Ok(serde_json::to_value(self)?)
    }

    /// Serialize this request into JSON bytes ready for `PUT /snapshot/load`.
    ///
    /// # Errors
    /// Returns [`RuntimeError::Json`] if serialization fails.
    pub fn to_json_bytes(&self) -> Result<Vec<u8>, RuntimeError> {
        Ok(serde_json::to_vec(self)?)
    }
}

/// Guest memory region descriptor sent by Firecracker over the UFFD Unix
/// domain socket alongside the `userfaultfd` `SCM_RIGHTS` file descriptor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
pub struct GuestRegionUffdMapping {
    pub base_host_virt_addr: u64,
    pub size: u64,
    pub offset: u64,
    #[serde(default)]
    pub page_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size_kib: Option<u64>,
}

/// Parsed UFFD handshake from Firecracker: validated guest memory mappings
/// paired with the transferred `userfaultfd` descriptor.
#[derive(Debug)]
#[allow(dead_code)]
pub struct UffdHandshake {
    pub mappings: Vec<GuestRegionUffdMapping>,
    pub uffd: OwnedFd,
}

fn check_peer_uid(actual_uid: u32, expected_uid: u32) -> Result<u32, RuntimeError> {
    if actual_uid != expected_uid {
        return Err(RuntimeError::Protocol("UFFD socket peer UID mismatch"));
    }
    Ok(actual_uid)
}

/// Validate the peer UID of a connected UFFD Unix domain socket via `SO_PEERCRED`.
///
/// # Errors
/// Returns [`RuntimeError`] if `SO_PEERCRED` fails or the peer UID does not
/// match `expected_uid`.
#[allow(
    dead_code,
    reason = "experimental UFFD pager; hardened ahead of production activation"
)]
pub(crate) fn verify_uffd_peer_uid(
    socket: &UnixStream,
    expected_uid: u32,
) -> Result<u32, RuntimeError> {
    let cred = sockopt::socket_peercred(socket).map_err(std::io::Error::from)?;
    check_peer_uid(cred.uid.as_raw(), expected_uid)
}

fn region_page_size(region: &GuestRegionUffdMapping) -> Result<u64, RuntimeError> {
    if matches!(region.page_size_kib, Some(0)) {
        return Err(RuntimeError::Protocol("invalid UFFD region page_size_kib"));
    }
    let page_size = match (region.page_size, region.page_size_kib) {
        (Some(ps), _) => ps,
        (None, Some(kib)) if kib >= MIN_PAGE_SIZE => kib,
        (None, Some(kib)) => kib
            .checked_mul(1024)
            .ok_or(RuntimeError::Protocol("UFFD region page_size_kib overflow"))?,
        (None, None) => MIN_PAGE_SIZE,
    };
    if page_size < MIN_PAGE_SIZE || !page_size.is_power_of_two() {
        return Err(RuntimeError::Protocol("invalid UFFD region page size"));
    }
    Ok(page_size)
}

/// Validate a UFFD page-fault copy range against its region mapping and backing
/// memory image length, returning the checked file offset.
///
/// Rejects zero-length, unaligned, overflowing (`checked_add`), or out-of-bounds
/// fault addresses and lengths (`file_offset >= memory_bytes` or
/// `file_offset + len > memory_bytes`).
///
/// # Errors
/// Returns [`RuntimeError::Protocol`] on any invalid or out-of-bounds fault.
#[allow(
    dead_code,
    reason = "experimental UFFD pager; hardened ahead of production activation"
)]
pub(crate) fn validate_uffd_fault_range(
    region: &GuestRegionUffdMapping,
    fault_addr: u64,
    len: u64,
    memory_bytes: u64,
) -> Result<u64, RuntimeError> {
    let page_size = region_page_size(region)?;
    if region.size == 0
        || !region.size.is_multiple_of(page_size)
        || !region.offset.is_multiple_of(page_size)
        || !region.base_host_virt_addr.is_multiple_of(page_size)
    {
        return Err(RuntimeError::Protocol(
            "UFFD region size, offset, or address is not page-aligned",
        ));
    }
    if len == 0 || !len.is_multiple_of(page_size) || !fault_addr.is_multiple_of(page_size) {
        return Err(RuntimeError::Protocol(
            "UFFD fault address or length is zero or not page-aligned",
        ));
    }
    let region_end = region
        .base_host_virt_addr
        .checked_add(region.size)
        .ok_or(RuntimeError::Protocol("UFFD region address overflow"))?;
    let fault_end = fault_addr
        .checked_add(len)
        .ok_or(RuntimeError::Protocol("UFFD fault range overflow"))?;
    if fault_addr < region.base_host_virt_addr || fault_end > region_end {
        return Err(RuntimeError::Protocol(
            "UFFD fault address outside mapped region",
        ));
    }
    let rel_offset =
        fault_addr
            .checked_sub(region.base_host_virt_addr)
            .ok_or(RuntimeError::Protocol(
                "UFFD fault relative offset underflow",
            ))?;
    let file_offset = region
        .offset
        .checked_add(rel_offset)
        .ok_or(RuntimeError::Protocol("UFFD fault file offset overflow"))?;
    let file_end = file_offset
        .checked_add(len)
        .ok_or(RuntimeError::Protocol("UFFD fault file end overflow"))?;
    if file_offset >= memory_bytes || file_end > memory_bytes {
        return Err(RuntimeError::Protocol(
            "UFFD fault offset exceeds backing memory image",
        ));
    }
    Ok(file_offset)
}

/// Parse and validate Firecracker's UFFD region mapping JSON payload.
///
/// # Errors
/// Returns [`RuntimeError`] on malformed JSON, empty/oversized payloads,
/// unaligned region offsets/sizes, or overlapping virtual address ranges.
#[allow(
    dead_code,
    reason = "experimental UFFD pager; hardened ahead of production activation"
)]
pub(crate) fn parse_uffd_mappings(
    payload: &[u8],
) -> Result<Vec<GuestRegionUffdMapping>, RuntimeError> {
    if payload.is_empty() || payload.len() > MAX_UFFD_HANDSHAKE_BYTES {
        return Err(RuntimeError::Protocol("invalid UFFD mapping payload size"));
    }
    let mappings: Vec<GuestRegionUffdMapping> = serde_json::from_slice(payload)?;
    if mappings.is_empty() {
        return Err(RuntimeError::Protocol("UFFD mapping list is empty"));
    }
    let mut ranges: Vec<(u64, u64)> = Vec::with_capacity(mappings.len());
    let mut file_ranges: Vec<(u64, u64)> = Vec::with_capacity(mappings.len());
    for region in &mappings {
        let page_size = region_page_size(region)?;
        if region.size == 0
            || !region.size.is_multiple_of(page_size)
            || !region.offset.is_multiple_of(page_size)
            || !region.base_host_virt_addr.is_multiple_of(page_size)
        {
            return Err(RuntimeError::Protocol(
                "UFFD region size, offset, or address is not page-aligned",
            ));
        }
        let end = region
            .base_host_virt_addr
            .checked_add(region.size)
            .ok_or(RuntimeError::Protocol("UFFD region address overflow"))?;
        let file_end = region
            .offset
            .checked_add(region.size)
            .ok_or(RuntimeError::Protocol("UFFD region file offset overflow"))?;
        ranges.push((region.base_host_virt_addr, end));
        file_ranges.push((region.offset, file_end));
    }
    ranges.sort_unstable_by_key(|&(start, _)| start);
    for pair in ranges.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(RuntimeError::Protocol("overlapping UFFD memory regions"));
        }
    }
    file_ranges.sort_unstable_by_key(|&(start, _)| start);
    for pair in file_ranges.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(RuntimeError::Protocol("overlapping UFFD file offsets"));
        }
    }
    Ok(mappings)
}

/// Receive Firecracker's UFFD handshake (`Vec<GuestRegionUffdMapping>` + single
/// `SCM_RIGHTS` `userfaultfd` descriptor) in 100% safe Rust after verifying the
/// connecting peer UID via `SO_PEERCRED`.
///
/// # Errors
/// Returns [`RuntimeError`] if peer UID verification fails, the socket read
/// fails, no descriptor is attached, or the region JSON fails validation.
#[allow(
    dead_code,
    reason = "experimental UFFD pager; hardened ahead of production activation"
)]
pub(crate) fn receive_uffd_handshake(
    socket: &UnixStream,
    expected_peer_uid: u32,
) -> Result<UffdHandshake, RuntimeError> {
    verify_uffd_peer_uid(socket, expected_peer_uid)?;
    let mut payload = vec![0_u8; MAX_UFFD_HANDSHAKE_BYTES];
    let mut iov = [IoSliceMut::new(&mut payload)];
    let mut cmsg_buffer = [MaybeUninit::<u8>::uninit(); cmsg_space!(ScmRights(1))];
    let mut ancillary = RecvAncillaryBuffer::new(&mut cmsg_buffer);
    let msg = recvmsg(socket, &mut iov, &mut ancillary, RecvFlags::CMSG_CLOEXEC)
        .map_err(std::io::Error::from)?;
    if msg.bytes == 0 {
        return Err(RuntimeError::Protocol("UFFD handshake closed before data"));
    }
    if msg.bytes > MAX_UFFD_HANDSHAKE_BYTES {
        return Err(RuntimeError::Protocol("UFFD handshake payload truncated"));
    }
    let mut received_fd: Option<OwnedFd> = None;
    for cmsg in ancillary.drain() {
        if let RecvAncillaryMessage::ScmRights(fds) = cmsg {
            for fd in fds {
                if received_fd.is_some() {
                    return Err(RuntimeError::Protocol(
                        "UFFD handshake sent multiple descriptors",
                    ));
                }
                received_fd = Some(fd);
            }
        }
    }
    let uffd = received_fd.ok_or(RuntimeError::Protocol(
        "UFFD handshake missing SCM_RIGHTS descriptor",
    ))?;
    let mappings = parse_uffd_mappings(&payload[..msg.bytes])?;
    Ok(UffdHandshake { mappings, uffd })
}

/// Hint the Linux page cache for demand-paged `File` snapshot backing without
/// eagerly reading `memory.bin` upfront.
///
/// Setting `POSIX_FADV_RANDOM` suppresses sequential kernel readahead on random
/// guest memory faults during Firecracker's `mmap`-based `File` restore.
///
/// # Errors
/// Returns [`RuntimeError::Io`] if `posix_fadvise` fails.
pub(crate) fn advise_lazy_file_backing(memory_file: &File) -> Result<(), RuntimeError> {
    fadvise(memory_file, 0, None, Advice::Random).map_err(std::io::Error::from)?;
    Ok(())
}

/// Hint a specific hot byte range (e.g. guest runtime / envd pages) with
/// `POSIX_FADV_WILLNEED` for asynchronous kernel readahead without blocking
/// restore on the full memory image.
///
/// # Errors
/// Returns [`RuntimeError::Io`] if `posix_fadvise` fails.
#[allow(dead_code)]
pub(crate) fn advise_hot_window(
    memory_file: &File,
    offset: u64,
    len: u64,
) -> Result<(), RuntimeError> {
    let Some(nonzero_len) = NonZeroU64::new(len) else {
        return Ok(());
    };
    fadvise(memory_file, offset, Some(nonzero_len), Advice::WillNeed)
        .map_err(std::io::Error::from)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
    use std::{io::IoSlice, os::unix::fs::MetadataExt as _};

    #[test]
    fn mem_backend_file_and_uffd_serialize_and_validate() {
        let file_req = SnapshotLoadRequest::new(
            "/restore/restore-state.bin",
            MemBackend::File {
                backend_path: "/restore/restore-memory.bin".into(),
            },
            true,
            false,
        )
        .unwrap();
        let file_json = file_req.to_json_value().unwrap();
        assert_eq!(file_json["mem_backend"]["backend_type"], "File");
        assert_eq!(
            file_json["mem_backend"]["backend_path"],
            "/restore/restore-memory.bin"
        );
        assert_eq!(file_json["track_dirty_pages"], true);
        assert_eq!(file_json["resume_vm"], false);

        let uffd_req = SnapshotLoadRequest::new(
            "/restore/restore-state.bin",
            MemBackend::Uffd {
                uds_path: "/restore/uffd.sock".into(),
            },
            true,
            false,
        )
        .unwrap();
        let uffd_json = uffd_req.to_json_value().unwrap();
        assert_eq!(uffd_json["mem_backend"]["backend_type"], "Uffd");
        assert_eq!(
            uffd_json["mem_backend"]["backend_path"],
            "/restore/uffd.sock"
        );
        assert_eq!(uffd_json["track_dirty_pages"], true);

        let decoded: SnapshotLoadRequest =
            serde_json::from_slice(&uffd_req.to_json_bytes().unwrap()).unwrap();
        assert_eq!(decoded, uffd_req);

        for bad in [
            MemBackend::File {
                backend_path: "relative.bin".into(),
            },
            MemBackend::File {
                backend_path: "/restore/../escape.bin".into(),
            },
            MemBackend::Uffd {
                uds_path: format!("/{}", "a".repeat(108)),
            },
        ] {
            assert!(bad.validate().is_err());
        }
    }

    #[test]
    fn uffd_handshake_parses_regions_and_receives_scm_rights_fd() {
        let (tx, rx) = UnixStream::pair().unwrap();
        let temp = tempfile::tempfile().unwrap();
        let mappings = serde_json::to_vec(&vec![
            GuestRegionUffdMapping {
                base_host_virt_addr: 0x7f00_0000_0000,
                size: 512 * 1024 * 1024,
                offset: 0,
                page_size: Some(4096),
                page_size_kib: Some(4096),
            },
            GuestRegionUffdMapping {
                base_host_virt_addr: 0x7f00_4000_0000,
                size: 256 * 1024 * 1024,
                offset: 512 * 1024 * 1024,
                page_size: Some(4096),
                page_size_kib: None,
            },
        ])
        .unwrap();

        let iov = [IoSlice::new(&mappings)];
        let mut cmsg_space = [MaybeUninit::<u8>::uninit(); cmsg_space!(ScmRights(1))];
        let mut ancillary = SendAncillaryBuffer::new(&mut cmsg_space);
        let fds = [rustix::fd::AsFd::as_fd(&temp)];
        assert!(ancillary.push(SendAncillaryMessage::ScmRights(&fds)));
        sendmsg(&tx, &iov, &mut ancillary, SendFlags::empty()).unwrap();

        let my_uid = rustix::process::geteuid().as_raw();
        let handshake = receive_uffd_handshake(&rx, my_uid).unwrap();
        assert_eq!(handshake.mappings.len(), 2);
        assert_eq!(handshake.mappings[0].size, 512 * 1024 * 1024);
        assert_eq!(handshake.mappings[1].offset, 512 * 1024 * 1024);

        // Reject overlapping and unaligned mappings.
        let overlapping = serde_json::to_vec(&vec![
            GuestRegionUffdMapping {
                base_host_virt_addr: 0x1000,
                size: 8192,
                offset: 0,
                page_size: None,
                page_size_kib: None,
            },
            GuestRegionUffdMapping {
                base_host_virt_addr: 0x2000,
                size: 4096,
                offset: 8192,
                page_size: None,
                page_size_kib: None,
            },
        ])
        .unwrap();
        assert!(parse_uffd_mappings(&overlapping).is_err());

        // Exact Firecracker 1.16.1 handshake JSON includes page_size_kib.
        let fc116_json = br#"[{"base_host_virt_addr":126424935563264,"size":134217728,"offset":0,"page_size":4096,"page_size_kib":4096}]"#;
        let parsed = parse_uffd_mappings(fc116_json).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].page_size, Some(4096));
        assert_eq!(parsed[0].page_size_kib, Some(4096));
    }

    #[test]
    fn parse_uffd_mappings_rejects_file_offset_overflow_and_overlap() {
        let offset_overflow = serde_json::to_vec(&vec![GuestRegionUffdMapping {
            base_host_virt_addr: 0x1000,
            size: 8192,
            offset: u64::MAX - 4095,
            page_size: Some(4096),
            page_size_kib: None,
        }])
        .unwrap();
        assert!(
            parse_uffd_mappings(&offset_overflow).is_err(),
            "offset + size overflow must be rejected"
        );

        let overlapping_offsets = serde_json::to_vec(&vec![
            GuestRegionUffdMapping {
                base_host_virt_addr: 0x1000,
                size: 8192,
                offset: 0,
                page_size: Some(4096),
                page_size_kib: None,
            },
            GuestRegionUffdMapping {
                base_host_virt_addr: 0x4000,
                size: 4096,
                offset: 4096,
                page_size: Some(4096),
                page_size_kib: None,
            },
        ])
        .unwrap();
        assert!(
            parse_uffd_mappings(&overlapping_offsets).is_err(),
            "overlapping UFFD file offsets must be rejected"
        );
    }

    #[test]
    fn lazy_file_advise_does_not_prefault_sparse_memory_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("restore-memory.bin");
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.set_len(2 * 1024 * 1024 * 1024).unwrap();
        advise_lazy_file_backing(&file).unwrap();
        // Sparse file keeps zero allocated blocks after fadvise(RANDOM).
        assert_eq!(file.metadata().unwrap().blocks(), 0);
    }

    #[test]
    fn b6_verify_uffd_peer_uid_rejects_mismatch_and_accepts_expected() {
        let (_tx, rx) = UnixStream::pair().unwrap();
        let my_uid = rustix::process::geteuid().as_raw();
        assert_eq!(verify_uffd_peer_uid(&rx, my_uid).unwrap(), my_uid);
        let wrong_uid = my_uid.wrapping_add(1);
        assert!(verify_uffd_peer_uid(&rx, wrong_uid).is_err());
        assert_eq!(check_peer_uid(1000, 1000).unwrap(), 1000);
        assert!(check_peer_uid(1001, 1000).is_err());
    }

    #[test]
    fn b6_validate_uffd_fault_range_rejects_overflow_oob_and_unaligned() {
        let region = GuestRegionUffdMapping {
            base_host_virt_addr: 0x10_0000,
            size: 16 * 1024,
            offset: 4096,
            page_size: Some(4096),
            page_size_kib: None,
        };
        let memory_bytes = 20 * 1024;
        // Valid fault inside region & backing file
        assert_eq!(
            validate_uffd_fault_range(&region, 0x10_1000, 4096, memory_bytes).unwrap(),
            8192
        );
        // Zero length
        assert!(validate_uffd_fault_range(&region, 0x10_0000, 0, memory_bytes).is_err());
        // Unaligned fault address / length
        assert!(validate_uffd_fault_range(&region, 0x10_0001, 4096, memory_bytes).is_err());
        assert!(validate_uffd_fault_range(&region, 0x10_0000, 2048, memory_bytes).is_err());
        // Outside mapped region
        assert!(validate_uffd_fault_range(&region, 0x0f_f000, 4096, memory_bytes).is_err());
        assert!(validate_uffd_fault_range(&region, 0x10_3000, 8192, memory_bytes).is_err());
        // Exceeds backing memory file length
        assert!(validate_uffd_fault_range(&region, 0x10_3000, 4096, 16 * 1024).is_err());
        assert!(validate_uffd_fault_range(&region, 0x10_0000, 4096, 4096).is_err());
        // Address / offset arithmetic overflow
        let overflow_region = GuestRegionUffdMapping {
            base_host_virt_addr: u64::MAX - 8191,
            size: 4096,
            offset: u64::MAX - 4095,
            page_size: Some(4096),
            page_size_kib: None,
        };
        assert!(
            validate_uffd_fault_range(&overflow_region, u64::MAX - 8191, 4096, u64::MAX).is_err()
        );
        assert!(validate_uffd_fault_range(&region, u64::MAX - 4095, 8192, u64::MAX).is_err());
    }
}
