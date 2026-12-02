use super::BranchAccessIdentity;

#[path = "observation_guard.rs"]
pub(crate) mod observation_guard;
use crate::application::{ApplicationError, DataKind, HostBranchRoute};
use sandproof_protocol::lifecycle::AuthenticatedCenterContext;
use std::sync::Arc;

/// Original route bound to a request that reached a durable Active branch
/// before its listener was observed by this manager. Kept only in memory.
pub struct HostBranchObservation {
    pub(crate) identity: BranchAccessIdentity,
    pub(crate) context: AuthenticatedCenterContext,
    pub(crate) kind: DataKind,
    pub(crate) route: HostBranchRoute,
}

pub enum HostBranchAuthorizationError {
    Application(ApplicationError),
    ObservationPending(Arc<HostBranchObservation>),
}

impl From<ApplicationError> for HostBranchAuthorizationError {
    fn from(error: ApplicationError) -> Self {
        Self::Application(error)
    }
}
