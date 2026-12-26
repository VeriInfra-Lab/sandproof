//! Current stateful lifecycle contracts.
//!
//! These values do not enable a route or certify a snapshot. In particular,
//! carrying a digest is distinct from hashing and checking the original files.

mod access;
mod authority;
mod confirmation;
mod digest;
mod identity;
mod manifest;
mod observation;
mod promote;
mod promote_diff;
mod public;
mod renewal;
mod request;
mod resume;
mod terminal;
mod unload;

pub use access::{AccessIdentityError, LifecycleAccessIdentity};
pub use authority::{
    AcceptedIntentError, AcceptedLifecycleIntent, AuthenticatedCenterContext, CenterId,
    CenterIdentity, RecordedLifecycleIntent,
};
pub use confirmation::{ClosedLifecycleWindow, ConfirmedLifecycleResult, LifecycleWindowClose};
pub use digest::ContentDigest;
pub use identity::{
    CaptureId, ExpectedSession, IncarnationId, OperationBinding, OperationKey, RequestSequence,
    RequestWindowId, RetentionBinding, RetentionWindowId, SessionId,
};
pub use manifest::{
    CaptureBinding, MANIFEST_FORMAT_VERSION, MAX_WRITABLE_DRIVES, ManifestError, SnapshotFile,
    SnapshotFileKind, SnapshotManifest, VmCompatibility, WritableDrive, disk_bundle_path,
};
pub use observation::{
    CreateObservation, CreateRefusalReason, CurrentCreateReadiness, CurrentReadyFacts,
};
pub use promote::{
    PROMOTE_BODY_BYTES, PROMOTE_PATH, PROMOTE_QUERY_BODY_BYTES, PROMOTE_QUERY_PATH,
    PromoteRequestAdmission, PublicPromoteRequest, PublicPromoteState, PublicPromoteView,
    format_promote_key, valid_promote_key_for_session, validate_public_promote_request,
};
pub use promote_diff::{
    MAX_PROMOTE_DIFF_BYTES, MAX_PROMOTE_DIFF_ENTRIES, MAX_PROMOTE_PATH_BYTES,
    PROMOTE_DIFF_FORMAT_VERSION, PROMOTE_DIFF_HASH_DOMAIN, PromoteDiffEntryDecision,
    PromoteDiffManifest, PromoteDiffOp, PromoteDiffValidationError, PromoteDiffValidationSummary,
    PromotePathFlags, decide_promote_diff_entry, inspect_promote_diff_path, validate_diff_manifest,
};
pub use public::{
    CreateParameters, PublicAcceptance, PublicCreateRequest, PublicDestroyRequest,
    PublicRequestWindow, PublicResumeRequest, PublicSessionPhase, PublicSessionView,
    PublicUnloadRequest,
};
pub use renewal::{ConfirmedRenewal, RenewalConfirmation};
pub use request::{LifecycleOperation, LifecycleRequest, ValidationError};
pub use resume::{CurrentResumeReadiness, ResumeObservation};
pub use terminal::{TerminalLifecycleObservation, TerminalStatus};
pub use unload::{UnloadObservation, UnloadOutcome, UnloadedFacts};

/// The only supported lifecycle wire format. Mismatches are refused.
pub const PROTOCOL_VERSION: u16 = 4;
pub const LIFECYCLE_PATH: &str = "/internal/lifecycle";
pub const CREATE_OBSERVATION_PATH: &str = "/internal/lifecycle/create-observation";
pub const UNLOAD_OBSERVATION_PATH: &str = "/internal/lifecycle/unload-observation";
pub const RESUME_OBSERVATION_PATH: &str = "/internal/lifecycle/resume-observation";
pub const TERMINAL_OBSERVATION_PATH: &str = "/internal/lifecycle/terminal-observation";
/// Terminal envelopes carry no Create options; fixed full identities fit here.
pub const TERMINAL_RESULT_BODY_BYTES: usize = 8192;
pub const RESULT_CONFIRMATION_PATH: &str = "/internal/lifecycle/result-confirmation";
pub const WINDOW_CLOSE_PATH: &str = "/internal/lifecycle/window-close";
/// Only the internal SDK's already-applied Renew may use this confirmation.
pub const RENEWAL_CONFIRMATION_PATH: &str = "/internal/lifecycle/renewal-confirmation";
/// Full fixed identities and a deadline, without Create options or a manifest.
pub const RENEWAL_CONFIRMATION_BODY_BYTES: usize = 8192;
