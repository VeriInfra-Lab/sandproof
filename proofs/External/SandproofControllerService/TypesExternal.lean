-- Repository-level concrete external type definitions for `sandproof_controller_service`.
-- Reuses shared `sandproof_protocol` opaque types from `Extracted.SandproofCenterCore.TypesExternal`
-- so multi-crate V9 composition modules can import all 4 crates in one Lean environment.
import Aeneas
import Extracted.SandproofCenterCore.TypesExternal
import Extracted.SandboxControllerCore.Types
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
  capture_work : Bool := true
  unload_source : Bool := false
  original_continuation :
    Option Extracted.SandboxControllerCore.capture.continuation.OriginalContinuation := none
  terminal_drain :
    Option Extracted.SandboxControllerCore.capture.drain.CaptureDrainCoverage := none

@[rust_type "sandproof_protocol::SandboxId"]
structure sandproof_protocol.SandboxId where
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
