//! Protected physical retirement of the original adopted checkpoint.
pub use sandproof_controller_service::{CheckpointMaterialRetired, CheckpointMaterialRetirement};

pub(crate) const PATH: &str = "/internal/checkpoint-material-retirement";
pub(crate) const BODY_BYTES: usize = 8192;
