-- Repository-level concrete external function definitions for `sandproof_center_core`.
-- Axiom-free definitions for Rust stdlib combinators and cross-crate `sandproof_protocol` accessors.
import Aeneas
import Extracted.SandproofCenterCore.Types
open Aeneas Aeneas.Std Result ControlFlow Error
open Extracted.SandproofCenterCore
open scoped Classical

set_option linter.dupNamespace false
set_option linter.hashCommand false
set_option linter.unusedVariables false
set_option linter.style.whitespace false
set_option linter.style.setOption false
set_option linter.style.longLine false

set_option maxHeartbeats 1000000
set_option maxRecDepth 2048

noncomputable section

@[rust_fun "core::cmp::impls::{core::cmp::PartialEq<bool, bool>}::ne"]
def Bool.Insts.CoreCmpPartialEqBool.ne (a b : Bool) : Result Bool :=
  ok (a != b)

@[rust_fun
  "core::convert::num::{core::convert::TryFrom<u64, u128, core::num::error::TryFromIntError>}::try_from"]
def U64.Insts.CoreConvertTryFromU128TryFromIntError.try_from
  (x : Std.U128) :
  Result (core.result.Result Std.U64 core.num.error.TryFromIntError) :=
  if h : x.val ≤ UScalar.cMax UScalarTy.U64 then
    ok (core.result.Result.Ok (Std.U64.ofNat x.val h))
  else
    ok (core.result.Result.Err ())

@[rust_fun "core::option::{core::option::Option<@T>}::as_ref"]
def core.option.Option.as_ref {T : Type} (x : Option T) : Result (Option T) :=
  ok x

@[rust_fun
  "sandproof_protocol::lifecycle::authority::{core::clone::Clone<sandproof_protocol::lifecycle::authority::AcceptedLifecycleIntent>}::clone"]
def sandproof_protocol.lifecycle.authority.AcceptedLifecycleIntent.Insts.CoreCloneClone.clone
  (x : sandproof_protocol.lifecycle.authority.AcceptedLifecycleIntent) :
  Result sandproof_protocol.lifecycle.authority.AcceptedLifecycleIntent :=
  ok x

@[rust_fun
  "sandproof_protocol::lifecycle::identity::{core::cmp::PartialEq<sandproof_protocol::lifecycle::identity::SessionId, sandproof_protocol::lifecycle::identity::SessionId>}::eq"]
def sandproof_protocol.lifecycle.identity.SessionId.Insts.CoreCmpPartialEqSessionId.eq
  (a b : sandproof_protocol.lifecycle.identity.SessionId) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandproof_protocol::lifecycle::identity::{sandproof_protocol::lifecycle::identity::CaptureId}::get"]
def sandproof_protocol.lifecycle.identity.CaptureId.get
  (self : sandproof_protocol.lifecycle.identity.CaptureId) : Result Std.U64 :=
  ok self.val

@[rust_fun
  "sandproof_protocol::lifecycle::identity::{core::cmp::PartialEq<sandproof_protocol::lifecycle::identity::OperationKey, sandproof_protocol::lifecycle::identity::OperationKey>}::eq"]
def sandproof_protocol.lifecycle.identity.OperationKey.Insts.CoreCmpPartialEqOperationKey.eq
  (a b : sandproof_protocol.lifecycle.identity.OperationKey) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandproof_protocol::lifecycle::public::{core::cmp::PartialEq<sandproof_protocol::lifecycle::public::CreateParameters, sandproof_protocol::lifecycle::public::CreateParameters>}::eq"]
def sandproof_protocol.lifecycle.public.CreateParameters.Insts.CoreCmpPartialEqCreateParameters.eq
  (a b : sandproof_protocol.lifecycle.public.CreateParameters) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandproof_protocol::lifecycle::unload::{sandproof_protocol::lifecycle::unload::UnloadOutcome}::continued"]
def sandproof_protocol.lifecycle.unload.UnloadOutcome.continued
  (self : sandproof_protocol.lifecycle.unload.UnloadOutcome) :
  Result (Option sandproof_protocol.lifecycle.observation.CurrentReadyFacts) :=
  match self with
  | sandproof_protocol.lifecycle.unload.UnloadOutcome.OriginalContinued facts => ok (some facts)
  | _ => ok none

end
