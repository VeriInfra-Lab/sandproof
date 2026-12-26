-- Repository-level concrete external type definitions for `sandproof_center_core`.
-- Axiom-free representations of opaque cross-crate types imported from `sandproof_protocol`.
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

@[rust_type "sandproof_protocol::DeploymentId"]
structure sandproof_protocol.DeploymentId where
  val : String
  deriving DecidableEq

@[rust_type "sandproof_protocol::TenantId"]
structure sandproof_protocol.TenantId where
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

@[rust_type "sandproof_protocol::lifecycle::identity::IncarnationId"]
structure sandproof_protocol.lifecycle.identity.IncarnationId where
  val : Std.U64
  deriving DecidableEq

@[rust_type "sandproof_protocol::lifecycle::digest::ContentDigest"]
structure sandproof_protocol.lifecycle.digest.ContentDigest where
  val : Aeneas.Std.Array Std.U8 32#usize
  deriving DecidableEq

@[rust_type "sandproof_protocol::lifecycle::identity::RequestSequence"]
structure sandproof_protocol.lifecycle.identity.RequestSequence where
  val : Std.U64
  deriving DecidableEq

@[rust_type "sandproof_protocol::lifecycle::identity::RequestWindowId"]
structure sandproof_protocol.lifecycle.identity.RequestWindowId where
  val : Std.U64
  deriving DecidableEq

@[rust_type "sandproof_protocol::lifecycle::identity::SessionId"]
structure sandproof_protocol.lifecycle.identity.SessionId where
  val : String
  deriving DecidableEq

@[rust_type "sandproof_protocol::lifecycle::identity::RetentionWindowId"]
structure sandproof_protocol.lifecycle.identity.RetentionWindowId where
  val : Std.U64
  deriving DecidableEq
