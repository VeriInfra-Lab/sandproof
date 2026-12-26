//! Application-owned host and data-route contracts: no SDK DTOs or Linux commands.
//! Lifecycle preserves the original serial decision/effect boundary.
pub mod branching;
#[cfg(feature = "durable")]
mod data;
#[cfg(feature = "durable")]
mod data_drain;
pub mod fault;
#[cfg(feature = "host-artifacts")]
mod host;
#[cfg(feature = "durable")]
mod relay_child;
#[cfg(feature = "durable")]
pub use crate::controller::{
    HostBranchBatchKey, HostBranchBatchPhase, HostBranchClose, HostBranchLimits, HostBranchParent,
    HostBranchRoute, HostGuestBranch,
};
#[cfg(feature = "durable")]
pub use data::{DataAccessPort, DataAuthorization, DataKind, DataTarget};
#[cfg(feature = "durable")]
pub use data_drain::DataLease;
#[cfg(feature = "host-artifacts")]
pub use host::{
    AbortUnlaunchedPermit, ControllerHost, DataRelay, HostBranchParentIdentity, HostCapacity,
    HostSlots, LaunchConfiguration, LifecycleLaunchTarget, RestoreSdkAssignment, TemplateArtifacts,
    WorkEvidence, WorkExecution, WorkRecovery,
};
#[cfg(feature = "durable")]
pub use relay_child::{RelayReaper, TrackedRelayChild};

/// Business failure categories; transports decide their HTTP representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplicationError {
    Invalid,
    NotFound,
    Conflict,
    QuotaExceeded,
    Busy,
    /// A host data gate refused before acquiring or launching a relay.
    DataGateBusy,
    OutcomeUnknown,
    Failed,
}

mod clock;
#[cfg(feature = "durable")]
mod coordinator;
#[cfg(feature = "contention-diagnostics")]
pub mod diagnostics;
mod listing;
mod models;
pub use clock::{Clock, SystemClock};
#[cfg(all(feature = "durable", unix))]
pub use coordinator::RestoredDataPermit;
#[cfg(feature = "durable")]
pub use coordinator::recovery::{can_install_host_slot_binding, host_slot_requires_launch_options};
#[cfg(feature = "durable")]
pub use coordinator::{
    ApplicationConfig, ControllerApplication, DataPermit, ExpiryReport, HostBranchControl,
    HostBranchPermit, MaintenanceReport, RecoveryReport,
};
#[cfg(all(feature = "durable", unix))]
pub use coordinator::{
    CheckpointRestoreControlEvidence, CheckpointRestoreIngress, RestoreDrainCheck,
    RestoreDrainObserver,
};
pub use listing::{InstancePage, ListCursor, ListSelection, Order};
pub use models::*;

#[cfg(all(feature = "durable", unix))]
pub use crate::controller::{
    CheckpointHistoryRetirement, CheckpointPreparation, CheckpointPreparationDomain,
    CheckpointPreparationStatus,
};
#[cfg(all(feature = "durable", unix))]
pub use coordinator::checkpoint_preparation::{
    CheckpointPreparationAction, CheckpointPreparationIo, CheckpointPreparationRequest,
};
