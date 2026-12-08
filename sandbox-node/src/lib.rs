#![forbid(unsafe_code)]

//! Trusted node-side worker. A physical observation is returned only after
//! checking the exact claimed host resource; the guest cannot publish state.

#[cfg(target_os = "linux")]
mod adapter;
#[cfg(target_os = "linux")]
mod fault;
#[cfg(target_os = "linux")]
mod host_capacity;
#[cfg(target_os = "linux")]
mod host_epoch;
#[cfg(target_os = "linux")]
mod source_observation;
#[cfg(target_os = "linux")]
pub use host_epoch::ProtectedHostEpochSource;
#[cfg(target_os = "linux")]
mod physical_profile;
#[cfg(target_os = "linux")]
pub use adapter::NodeHost;
#[cfg(target_os = "linux")]
pub use physical_profile::PhysicalProfileLease;

#[cfg(target_os = "linux")]
mod disk_space;
#[cfg(target_os = "linux")]
mod json_file;
#[cfg(target_os = "linux")]
pub use disk_space::{DiskSpace, disk_space};

#[cfg(any(target_os = "linux", test))]
mod startup;

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
pub use linux::{
    CAPTURE_WORKER_INPUT_BYTES, CAPTURE_WORKER_OUTPUT_BYTES, CredentialFault, ExecutionReport,
    HostInventory, HostMetadataEnvelope, HostObservation, HotFanoutTemplate,
    LaunchCredentialStatus, LinuxObservation, LinuxWorker, NativeBranchControl, NodeConfig,
    ObservedSlot, PreparedCaptureWorker, ProtectedCaptureSettings, RouteCapacityExceeded,
    run_capture_worker,
};

#[cfg(target_os = "linux")]
pub mod full_snapshot;

pub mod branch_recovery;
