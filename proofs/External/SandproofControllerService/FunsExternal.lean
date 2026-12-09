-- Repository-level concrete external function definitions for `sandproof_controller_service`.
-- Axiom-free definitions for Rust stdlib combinators and cross-crate derived `PartialEq` / pure accessors.
import Aeneas
import Extracted.SandproofControllerService.Types
open Aeneas Aeneas.Std Result ControlFlow Error
open Extracted.SandproofControllerService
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

@[rust_fun "core::option::{core::option::Option<@T>}::is_some_and"]
def core.option.Option.is_some_and
  {T : Type} {T1 : Type} (opsfunctionFnOnceT1TupleTBoolInst :
  core.ops.function.FnOnce T1 T Bool)
  (opt : Option T) (f : T1) : Result Bool :=
  match opt with
  | none => ok false
  | some x => opsfunctionFnOnceT1TupleTBoolInst.call_once f x

@[rust_fun "core::option::{core::option::Option<@T>}::map"]
def core.option.Option.map
  {T : Type} {U : Type} {F : Type} (opsfunctionFnOnceFTupleTUInst :
  core.ops.function.FnOnce F T U)
  (opt : Option T) (f : F) : Result (Option U) :=
  match opt with
  | none => ok none
  | some x => do
    let y ← opsfunctionFnOnceFTupleTUInst.call_once f x
    ok (some y)

@[rust_fun
  "core::option::{core::cmp::PartialEq<core::option::Option<@T>, core::option::Option<@T>>}::eq"]
def core.option.Option.Insts.CoreCmpPartialEqOption.eq
  {T : Type} (cmpPartialEqInst : core.cmp.PartialEq T T)
  (a b : Option T) : Result Bool :=
  match a, b with
  | none, none => ok true
  | some x, some y => cmpPartialEqInst.eq x y
  | _, _ => ok false

@[rust_fun "core::result::{core::result::Result<@T, @E>}::ok"]
def core.result.Result.ok
  {T : Type} {E : Type} (r : core.result.Result T E) : Result (Option T) :=
  match r with
  | core.result.Result.Ok v => Aeneas.Std.Result.ok (some v)
  | core.result.Result.Err _ => Aeneas.Std.Result.ok none

@[rust_fun
  "sandbox_controller_core::capture::{core::cmp::PartialEq<sandbox_controller_core::capture::CaptureCommit, sandbox_controller_core::capture::CaptureCommit>}::eq"]
def sandbox_controller_core.capture.CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq
  (a b : sandbox_controller_core.capture.CaptureCommit) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandbox_controller_core::capture::{sandbox_controller_core::capture::CaptureHandoff}::commit"]
def sandbox_controller_core.capture.CaptureHandoff.commit
  (h : sandbox_controller_core.capture.CaptureHandoff) :
  Result sandbox_controller_core.capture.CaptureCommit :=
  match h.commit_val with
  | .notRegistered => ok sandbox_controller_core.capture.CaptureCommit.NotRegistered
  | .unknown => ok sandbox_controller_core.capture.CaptureCommit.Unknown
  | .registered => ok sandbox_controller_core.capture.CaptureCommit.Registered

@[rust_fun
  "sandbox_controller_core::capture::{sandbox_controller_core::capture::CaptureHandoff}::may_stop_original"]
def sandbox_controller_core.capture.CaptureHandoff.may_stop_original
  (h : sandbox_controller_core.capture.CaptureHandoff) : Result Bool :=
  ok (decide (h.commit_val = .registered ∧ h.eligibility_val = .recoverable ∧ h.unload_source = true))

@[rust_fun
  "sandbox_controller_core::capture::{sandbox_controller_core::capture::CaptureHandoff}::{core::ops::function::FnOnce<@, (sandbox_controller_core::capture::CaptureHandoff), bool>}::call_once"]
def P.Insts.CoreOpsFunctionFnOnceTupleCaptureHandoffBool.call_once
  (f : sandbox_controller_core.capture.CaptureHandoff → Result Bool)
  (x : sandbox_controller_core.capture.CaptureHandoff) : Result Bool :=
  f x

@[rust_fun
  "sandbox_controller_core::ids::{core::cmp::PartialEq<sandbox_controller_core::ids::VmId, sandbox_controller_core::ids::VmId>}::eq"]
def sandbox_controller_core.ids.VmId.Insts.CoreCmpPartialEqVmId.eq
  (a b : sandbox_controller_core.ids.VmId) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandbox_controller_core::ids::{core::cmp::PartialEq<sandbox_controller_core::ids::FsId, sandbox_controller_core::ids::FsId>}::eq"]
def sandbox_controller_core.ids.FsId.Insts.CoreCmpPartialEqFsId.eq
  (a b : sandbox_controller_core.ids.FsId) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandbox_controller_core::ids::{core::cmp::PartialEq<sandbox_controller_core::ids::SandboxId, sandbox_controller_core::ids::SandboxId>}::eq"]
def sandbox_controller_core.ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq
  (a b : sandbox_controller_core.ids.SandboxId) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandbox_controller_core::ids::{core::cmp::PartialEq<sandbox_controller_core::ids::OperationId, sandbox_controller_core::ids::OperationId>}::eq"]
def sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq
  (a b : sandbox_controller_core.ids.OperationId) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandbox_controller_core::ids::{core::cmp::PartialEq<sandbox_controller_core::ids::TenantId, sandbox_controller_core::ids::TenantId>}::eq"]
def sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq
  (a b : sandbox_controller_core.ids.TenantId) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandbox_controller_core::maintenance::slots::{core::cmp::PartialEq<sandbox_controller_core::maintenance::slots::HostSlotId, sandbox_controller_core::maintenance::slots::HostSlotId>}::eq"]
def sandbox_controller_core.maintenance.slots.HostSlotId.Insts.CoreCmpPartialEqHostSlotId.eq
  (a b : sandbox_controller_core.maintenance.slots.HostSlotId) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandbox_controller_core::maintenance::slots::{core::cmp::PartialEq<sandbox_controller_core::maintenance::slots::HostBinding, sandbox_controller_core::maintenance::slots::HostBinding>}::eq"]
def sandbox_controller_core.maintenance.slots.HostBinding.Insts.CoreCmpPartialEqHostBinding.eq
  (a b : sandbox_controller_core.maintenance.slots.HostBinding) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::Actor, sandbox_controller_core::model::Actor>}::eq"]
def sandbox_controller_core.model.Actor.Insts.CoreCmpPartialEqActor.eq
  (a b : sandbox_controller_core.model.Actor) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::Phase, sandbox_controller_core::model::Phase>}::eq"]
def sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq
  (a b : sandbox_controller_core.model.Phase) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::RestoreSource, sandbox_controller_core::model::RestoreSource>}::eq"]
def sandbox_controller_core.model.RestoreSource.Insts.CoreCmpPartialEqRestoreSource.eq
  (a b : sandbox_controller_core.model.RestoreSource) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::OperationResult, sandbox_controller_core::model::OperationResult>}::eq"]
def sandbox_controller_core.model.OperationResult.Insts.CoreCmpPartialEqOperationResult.eq
  (a b : sandbox_controller_core.model.OperationResult) : Result Bool :=
  ok (decide (a = b))

@[rust_fun "sandbox_controller_core::model::OperationResult::Paused"]
def sandbox_controller_core.model.OperationResult.Paused.constructor
  (rs : sandbox_controller_core.model.RestoreSource) :
  Result sandbox_controller_core.model.OperationResult :=
  ok (sandbox_controller_core.model.OperationResult.Paused rs)

@[rust_fun
  "sandbox_controller_core::model::OperationResult::{core::ops::function::FnOnce<@, (sandbox_controller_core::model::RestoreSource), sandbox_controller_core::model::OperationResult>}::call_once"]
def P.Insts.CoreOpsFunctionFnOnceTupleRestoreSourceOperationResult.call_once
  (f : sandbox_controller_core.model.RestoreSource →
    Result sandbox_controller_core.model.OperationResult)
  (x : sandbox_controller_core.model.RestoreSource) :
  Result sandbox_controller_core.model.OperationResult :=
  f x

@[rust_fun
  "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::OperationKind, sandbox_controller_core::model::OperationKind>}::eq"]
def sandbox_controller_core.model.OperationKind.Insts.CoreCmpPartialEqOperationKind.eq
  (a b : sandbox_controller_core.model.OperationKind) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::OperationStatus, sandbox_controller_core::model::OperationStatus>}::eq"]
def sandbox_controller_core.model.OperationStatus.Insts.CoreCmpPartialEqOperationStatus.eq
  (a b : sandbox_controller_core.model.OperationStatus) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::EffectId, sandbox_controller_core::model::EffectId>}::eq"]
def sandbox_controller_core.model.EffectId.Insts.CoreCmpPartialEqEffectId.eq
  (a b : sandbox_controller_core.model.EffectId) : Result Bool :=
  ok (decide (a = b))

@[rust_fun "sandbox_controller_core::model::{sandbox_controller_core::model::EffectId}::command"]
def sandbox_controller_core.model.EffectId.command
  (self : sandbox_controller_core.model.EffectId) :
  Result sandbox_controller_core.model.Command :=
  ok self.logical.command

@[rust_fun
  "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::OperationKey, sandbox_controller_core::model::OperationKey>}::eq"]
def sandbox_controller_core.model.OperationKey.Insts.CoreCmpPartialEqOperationKey.eq
  (a b : sandbox_controller_core.model.OperationKey) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandproof_protocol::{core::cmp::PartialEq<sandproof_protocol::WorkAction<@C>, sandproof_protocol::WorkAction<@C>>}::eq"]
def sandproof_protocol.WorkAction.Insts.CoreCmpPartialEqWorkAction.eq
  {C : Type} (corecmpPartialEqInst : core.cmp.PartialEq C C)
  (a b : sandproof_protocol.WorkAction C) : Result Bool := do
  if decide (a.identity = b.identity) then
    corecmpPartialEqInst.eq a.command b.command
  else
    ok false

@[rust_fun
  "sandproof_protocol::lifecycle::digest::{core::cmp::PartialEq<sandproof_protocol::lifecycle::digest::ContentDigest, sandproof_protocol::lifecycle::digest::ContentDigest>}::eq"]
def sandproof_protocol.lifecycle.digest.ContentDigest.Insts.CoreCmpPartialEqContentDigest.eq
  (a b : sandproof_protocol.lifecycle.digest.ContentDigest) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandproof_protocol::lifecycle::identity::{core::cmp::PartialEq<sandproof_protocol::lifecycle::identity::IncarnationId, sandproof_protocol::lifecycle::identity::IncarnationId>}::eq"]
def sandproof_protocol.lifecycle.identity.IncarnationId.Insts.CoreCmpPartialEqIncarnationId.eq
  (a b : sandproof_protocol.lifecycle.identity.IncarnationId) : Result Bool :=
  ok (decide (a = b))

@[rust_fun
  "sandproof_protocol::lifecycle::identity::{sandproof_protocol::lifecycle::identity::IncarnationId}::checked_next"]
def sandproof_protocol.lifecycle.identity.IncarnationId.checked_next
  (self : sandproof_protocol.lifecycle.identity.IncarnationId) :
  Result (core.result.Result sandproof_protocol.lifecycle.identity.IncarnationId
    sandproof_protocol.internal.InternalError) :=
  match Std.U64.checked_add self.val 1#u64 with
  | some next => ok (core.result.Result.Ok ⟨next⟩)
  | none => ok (core.result.Result.Err sandproof_protocol.internal.InternalError.InvalidCounter)

end
