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

/// Debug-only deterministic crash boundary for Mode 2 -> Mode 1 winner promote.
/// Compiles to a no-op in release builds and non-Linux targets.
pub fn promote_fault_point(stage: &str) {
    #[cfg(all(target_os = "linux", debug_assertions))]
    adapter::faults::hit_promote_stage(stage);
    #[cfg(not(all(target_os = "linux", debug_assertions)))]
    let _ = stage;
}
