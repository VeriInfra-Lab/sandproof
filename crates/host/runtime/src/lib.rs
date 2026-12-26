#![forbid(unsafe_code)]

//! Host-only Firecracker/jailer operations. This crate does not publish a
//! sandbox lifecycle state or grant a user permission to execute in the VM.

pub mod egress;

#[cfg(target_os = "linux")]
mod child_process;
#[cfg(target_os = "linux")]
pub use child_process::{HelperLimits, OwnedChild};

#[cfg(target_os = "linux")]
mod uplink;

#[cfg(target_os = "linux")]
pub use uplink::UplinkState;

#[cfg(any(target_os = "linux", all(unix, test)))]
mod hot_fanout_wire;
#[cfg(target_os = "linux")]
pub use hot_fanout_wire::HotFanoutMaterialStream;

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
pub use linux::{
    CLAIM_RECORD_NAMES, CapturedFullSnapshot, ConsolePolicy, FullCaptureApiContext,
    FullCaptureLimits, FullCaptureRequestEnd, FullCaptureRequestOutcome, FullMaterialRetirement,
    HostResources, JailObservation, LoadedSnapshotObservation, LoadedSnapshotState,
    MAX_CLAIM_RECORD_BYTES, MAX_HELPER_MARKER_BYTES, Observation, OriginalConfigurationObservation,
    OriginalPauseObservation, PausedOriginalVm, PreparedTrackedChild, PrewarmedNetworkHandoff,
    PublishedFullCapture, RetirementManifest, Runtime, RuntimeConfig, RuntimeError,
    RuntimeHelperGate, RuntimeHelperGuard, RuntimeHostSlot, RuntimeObservationConfig,
    RuntimePhysicalObserver, RuntimeProcessIdentity, RuntimeRouteSnapshot, RuntimeRouteState,
    SnapshotLayout, SnapshotRestoreOptions, SourceConfigurationLimits, TEMPLATE_MANIFEST_FILE,
    TEMPLATE_SEAL_INSTANCE_ID, TEMPLATE_SEAL_ZERO_HASH, TemplateBundleInspection,
    TemplateSnapshotManifest, VerifiedTemplateBundle, VmState, WORKCHECKPOINT_LEGACY_KERNEL_BYTES,
    WORKCHECKPOINT_LEGACY_KERNEL_SHA256, WorkcheckpointKernel, check_trusted_path,
    check_trusted_path_for_owner, inspect_template_snapshot_bundle,
    open_and_inspect_template_snapshot_bundle, timing_log_enabled,
};
#[cfg(target_os = "linux")]
pub use snapshot_store::material_retirement::allow_artifact_retirement;

#[cfg(target_os = "linux")]
pub mod snapshot_store;

#[cfg(target_os = "linux")]
mod snapshot_policy;

#[cfg(target_os = "linux")]
mod material_project;
#[cfg(target_os = "linux")]
pub use material_project::{MaterialProjectSettings, ProjectTool};

#[cfg(target_os = "linux")]
pub mod promote_diff;
