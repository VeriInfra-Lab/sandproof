-- Repository-level concrete external type definitions for `sandproof_controller_service`.
-- Axiom-free representations of opaque cross-crate types imported from `sandproof_protocol`,
-- `sandbox_controller_core`, and `core::num::nonzero`.
import Aeneas
open Aeneas Aeneas.Std Result ControlFlow Error
set_option linter.dupNamespace false
set_option linter.hashCommand false
set_option linter.unusedVariables false
set_option linter.style.whitespace false
set_option linter.style.setOption false
set_option linter.style.longLine false

set_option maxHeartbeats 1000000
set_option maxRecDepth 2048

@[rust_type "core::num::niche_types::NonZeroU16Inner"]
structure core.num.niche_types.NonZeroU16Inner where
  val : Std.U16
  deriving DecidableEq

@[rust_type "core::num::niche_types::NonZeroU64Inner"]
structure core.num.niche_types.NonZeroU64Inner where
  val : Std.U64
  deriving DecidableEq

@[rust_type "core::num::nonzero::NonZero"]
structure core.num.nonzero.NonZero (T : Type) (Clause0_NonZeroInner : Type) where
  val : T

/-- Concrete tag mirroring `sandbox_controller_core::capture::CaptureCommit` before `Types.lean`. -/
inductive CaptureHandoffCommitTag where
  | notRegistered
  | unknown
  | registered
  deriving DecidableEq

/-- Concrete tag mirroring `sandbox_controller_core::capture::RestoreEligibility` before `Types.lean`. -/
inductive CaptureHandoffEligibilityTag where
  | capturing
  | recoverable
  | revoked
  deriving DecidableEq

@[rust_type "sandbox_controller_core::capture::CaptureHandoff"]
structure sandbox_controller_core.capture.CaptureHandoff where
  commit_val : CaptureHandoffCommitTag
  eligibility_val : CaptureHandoffEligibilityTag
  unload_source : Bool
  deriving DecidableEq

@[rust_type "sandproof_protocol::lifecycle::identity::RequestSequence"]
structure sandproof_protocol.lifecycle.identity.RequestSequence where
  val : Std.U64
  deriving DecidableEq

@[rust_type "sandproof_protocol::lifecycle::identity::RequestWindowId"]
structure sandproof_protocol.lifecycle.identity.RequestWindowId where
  val : Std.U64
  deriving DecidableEq

@[rust_type "sandproof_protocol::DeploymentId"]
structure sandproof_protocol.DeploymentId where
  val : String
  deriving DecidableEq

@[rust_type "sandproof_protocol::TenantId"]
structure sandproof_protocol.TenantId where
  val : String
  deriving DecidableEq

@[rust_type "sandproof_protocol::lifecycle::digest::ContentDigest"]
structure sandproof_protocol.lifecycle.digest.ContentDigest where
  val : String
  deriving DecidableEq

@[rust_type "sandproof_protocol::lifecycle::identity::IncarnationId"]
structure sandproof_protocol.lifecycle.identity.IncarnationId where
  val : Std.U64
  deriving DecidableEq

@[rust_type "sandproof_protocol::lifecycle::identity::SessionId"]
structure sandproof_protocol.lifecycle.identity.SessionId where
  val : String
  deriving DecidableEq

@[rust_type "sandproof_protocol::SandboxId"]
structure sandproof_protocol.SandboxId where
  val : String
  deriving DecidableEq

@[rust_type "sandproof_protocol::ResourceId"]
structure sandproof_protocol.ResourceId where
  val : String
  deriving DecidableEq

@[rust_type "sandproof_protocol::internal::PositiveCounter"]
structure sandproof_protocol.internal.PositiveCounter where
  val : Std.U64
  deriving DecidableEq

@[rust_type "sandproof_protocol::NodeId"]
structure sandproof_protocol.NodeId where
  val : String
  deriving DecidableEq

@[rust_type "sandproof_protocol::OperationId"]
structure sandproof_protocol.OperationId where
  val : String
  deriving DecidableEq

@[rust_type "sandproof_protocol::LogicalActionId"]
structure sandproof_protocol.LogicalActionId where
  val : String
  deriving DecidableEq

@[rust_type "sandproof_protocol::lifecycle::authority::CenterId"]
structure sandproof_protocol.lifecycle.authority.CenterId where
  val : String
  deriving DecidableEq

@[rust_type "sandproof_protocol::lifecycle::identity::CaptureId"]
structure sandproof_protocol.lifecycle.identity.CaptureId where
  val : Std.U64
  deriving DecidableEq

@[rust_type "sandproof_protocol::lifecycle::identity::RetentionWindowId"]
structure sandproof_protocol.lifecycle.identity.RetentionWindowId where
  val : Std.U64
  deriving DecidableEq
