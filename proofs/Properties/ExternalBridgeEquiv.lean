import Qedup
import Aeneas
import Extracted.SandboxControllerCore.Types
import Extracted.SandboxControllerCore.Funs
import Extracted.SandproofProtocol.Types
import Extracted.SandproofProtocol.Funs
import Extracted.SandproofCenterCore.Types
import Extracted.SandproofCenterCore.Funs
import Extracted.SandproofControllerService.Types
import Extracted.SandproofControllerService.Funs

/-!
# Cross-Crate External Bridge Equivalences (`ExternalBridgeEquiv`)

Machine-checked equivalence and exact specification theorems for every business-logic wrapper
declared in `proofs/External/Sandproof{CenterCore,ControllerService,Protocol}/`:
1. `effect_id_command_bridge_equiv`: proves `_root_.sandbox_controller_core.model.EffectId.command`
   (used by `SandproofControllerService`) equals `Extracted.SandboxControllerCore.model.EffectId.command`
   (real Aeneas extraction of `crates/host/controller/core/src/model.rs`) under a proven
   bijection between the per-crate `Command`/`EffectId` mirrors.
2. `incarnation_id_checked_next_bridge_equiv`: proves
   `_root_.sandproof_protocol.lifecycle.identity.IncarnationId.checked_next` (used by
   `SandproofControllerService`) equals
   `Extracted.SandproofProtocol.lifecycle.identity.IncarnationId.checked_next` (real Aeneas
   extraction of `crates/shared/protocol/src/lifecycle/identity.rs`), including overflow
   rejection (`InvalidCounter`) at `U64.max`.
3. `capture_handoff_commit_bridge_spec`: exact 3-variant match of
   `_root_.sandbox_controller_core.capture.CaptureHandoff.commit` against
   `crates/host/controller/core/src/capture.rs` (`CaptureHandoff::commit`, pending Aeneas root
   `sandbox_controller_core::capture::CaptureHandoff::commit` if extracted directly).
4. `capture_handoff_may_stop_original_bridge_spec`: proves
   `_root_.sandbox_controller_core.capture.CaptureHandoff.may_stop_original` equals
   `Extracted.SandboxControllerCore.capture.CaptureHandoff.may_stop_original` (real Aeneas
   extraction of `crates/host/controller/core/src/capture.rs`) and characterizes all 18 cases.
5. `unload_outcome_continued_bridge_spec`: exact 3-constructor match of
   `_root_.sandproof_protocol.lifecycle.unload.UnloadOutcome.continued` against
   `crates/shared/protocol/src/lifecycle/unload.rs` (`UnloadOutcome::continued`, pending Aeneas
   root `sandproof_protocol::lifecycle::unload::UnloadOutcome::continued` if extracted directly).
-/

namespace Proofs.Properties.ExternalBridgeEquiv

open Aeneas Aeneas.Std Result

/-! ## 1. `EffectId::command` Cross-Crate Bridge (`SandproofControllerService` ↔ `SandboxControllerCore`) -/

private abbrev CoreProtocol := Extracted.SandboxControllerCore.model.Protocol
private abbrev SvcProtocol :=
  Extracted.SandproofControllerService.sandbox_controller_core.model.Protocol
private abbrev CoreEndpoint := Extracted.SandboxControllerCore.model.Endpoint
private abbrev SvcEndpoint :=
  Extracted.SandproofControllerService.sandbox_controller_core.model.Endpoint
private abbrev CoreIpv4Cidr := Extracted.SandboxControllerCore.model.Ipv4Cidr
private abbrev SvcIpv4Cidr :=
  Extracted.SandproofControllerService.sandbox_controller_core.model.Ipv4Cidr
private abbrev CoreNetworkPolicy := Extracted.SandboxControllerCore.model.NetworkPolicy
private abbrev SvcNetworkPolicy :=
  Extracted.SandproofControllerService.sandbox_controller_core.model.NetworkPolicy
private abbrev CoreRestoreSource := Extracted.SandboxControllerCore.model.RestoreSource
private abbrev SvcRestoreSource :=
  Extracted.SandproofControllerService.sandbox_controller_core.model.RestoreSource
private abbrev CoreCommand := Extracted.SandboxControllerCore.model.Command
private abbrev SvcCommand :=
  Extracted.SandproofControllerService.sandbox_controller_core.model.Command
private abbrev CoreEffectId := Extracted.SandboxControllerCore.model.EffectId
private abbrev SvcEffectId :=
  Extracted.SandproofControllerService.sandbox_controller_core.model.EffectId

def toCoreProtocol : SvcProtocol → CoreProtocol
  | .Tcp => .Tcp
  | .Udp => .Udp

def toSvcProtocol : CoreProtocol → SvcProtocol
  | .Tcp => .Tcp
  | .Udp => .Udp

def toCoreEndpoint (e : SvcEndpoint) : CoreEndpoint :=
  ⟨e.address, e.prefix_length, toCoreProtocol e.protocol, e.port⟩

def toSvcEndpoint (e : CoreEndpoint) : SvcEndpoint :=
  ⟨e.address, e.prefix_length, toSvcProtocol e.protocol, e.port⟩

def toCoreIpv4Cidr (c : SvcIpv4Cidr) : CoreIpv4Cidr :=
  ⟨c.network, c.prefix_length⟩

def toSvcIpv4Cidr (c : CoreIpv4Cidr) : SvcIpv4Cidr :=
  ⟨c.network, c.prefix_length⟩

def toCoreNetworkPolicy : SvcNetworkPolicy → CoreNetworkPolicy
  | .DenyAll => .DenyAll
  | .StaticAllowlist eps =>
      .StaticAllowlist (alloc.vec.Vec.from (eps.val.map toCoreEndpoint) (by simp [eps.len_ineq]))
  | .Ipv4 ia allowOut denyOut =>
      .Ipv4 ia
        (alloc.vec.Vec.from (allowOut.val.map toCoreIpv4Cidr) (by simp [allowOut.len_ineq]))
        (alloc.vec.Vec.from (denyOut.val.map toCoreIpv4Cidr) (by simp [denyOut.len_ineq]))

def toSvcNetworkPolicy : CoreNetworkPolicy → SvcNetworkPolicy
  | .DenyAll => .DenyAll
  | .StaticAllowlist eps =>
      .StaticAllowlist (alloc.vec.Vec.from (eps.val.map toSvcEndpoint) (by simp [eps.len_ineq]))
  | .Ipv4 ia allowOut denyOut =>
      .Ipv4 ia
        (alloc.vec.Vec.from (allowOut.val.map toSvcIpv4Cidr) (by simp [allowOut.len_ineq]))
        (alloc.vec.Vec.from (denyOut.val.map toSvcIpv4Cidr) (by simp [denyOut.len_ineq]))

def toCoreRestoreSource (rs : SvcRestoreSource) : CoreRestoreSource :=
  ⟨rs.snapshot, ⟨rs.manifest.digest⟩⟩

def toSvcRestoreSource (rs : CoreRestoreSource) : SvcRestoreSource :=
  ⟨rs.snapshot, ⟨rs.manifest.digest⟩⟩

def toCoreCommand : SvcCommand → CoreCommand
  | .InstallFence sb ep term => .InstallFence sb ep term
  | .PrepareVm sb ep gen vm sl src =>
      .PrepareVm sb ep gen vm sl (src.map toCoreRestoreSource)
  | .ConfigureNetwork sb ep gen vm sl pol =>
      .ConfigureNetwork sb ep gen vm sl (toCoreNetworkPolicy pol)
  | .ActivateVm sb ep gen vm => .ActivateVm sb ep gen vm
  | .FreezeVm sb ep gen vm => .FreezeVm sb ep gen vm
  | .ApplyFilePolicy sb ep gen ws pol => .ApplyFilePolicy sb ep gen ws ⟨pol.digest⟩
  | .SealSnapshot sb ep gen vm ws sn man =>
      .SealSnapshot sb ep gen vm ws sn ⟨man.digest⟩
  | .CommitSnapshot sb ep gen sn man => .CommitSnapshot sb ep gen sn ⟨man.digest⟩
  | .StopVm sb ep gen vm => .StopVm sb ep gen vm
  | .AbortPrepare sb ep gen vm sl => .AbortPrepare sb ep gen vm sl
  | .CleanupVm sb gen vm => .CleanupVm sb gen vm
  | .CleanupSlot sb gen sl => .CleanupSlot sb gen sl

def toSvcCommand : CoreCommand → SvcCommand
  | .InstallFence sb ep term => .InstallFence sb ep term
  | .PrepareVm sb ep gen vm sl src =>
      .PrepareVm sb ep gen vm sl (src.map toSvcRestoreSource)
  | .ConfigureNetwork sb ep gen vm sl pol =>
      .ConfigureNetwork sb ep gen vm sl (toSvcNetworkPolicy pol)
  | .ActivateVm sb ep gen vm => .ActivateVm sb ep gen vm
  | .FreezeVm sb ep gen vm => .FreezeVm sb ep gen vm
  | .ApplyFilePolicy sb ep gen ws pol => .ApplyFilePolicy sb ep gen ws ⟨pol.digest⟩
  | .SealSnapshot sb ep gen vm ws sn man =>
      .SealSnapshot sb ep gen vm ws sn ⟨man.digest⟩
  | .CommitSnapshot sb ep gen sn man => .CommitSnapshot sb ep gen sn ⟨man.digest⟩
  | .StopVm sb ep gen vm => .StopVm sb ep gen vm
  | .AbortPrepare sb ep gen vm sl => .AbortPrepare sb ep gen vm sl
  | .CleanupVm sb gen vm => .CleanupVm sb gen vm
  | .CleanupSlot sb gen sl => .CleanupSlot sb gen sl

def toCoreEffectId (e : SvcEffectId) : CoreEffectId :=
  ⟨⟨toCoreCommand e.logical.command⟩, e.attempt⟩

def toSvcEffectId (e : CoreEffectId) : SvcEffectId :=
  ⟨⟨toSvcCommand e.logical.command⟩, e.attempt⟩

private lemma toSvcCommand_toCoreCommand (c : SvcCommand) :
    toSvcCommand (toCoreCommand c) = c := by
  cases c with
  | PrepareVm sb ep gen vm sl src =>
    cases src with
    | none => rfl
    | some rs => cases rs with | mk sn man => cases man; rfl
  | ConfigureNetwork sb ep gen vm sl pol =>
    cases pol with
    | DenyAll => rfl
    | StaticAllowlist eps =>
      simp only [toCoreCommand, toSvcCommand, toCoreNetworkPolicy, toSvcNetworkPolicy]
      congr 2
      apply alloc.vec.Vec.ext
      simp only [alloc.vec.Vec.from_val, List.map_map]
      have hId : toSvcEndpoint ∘ toCoreEndpoint = id := by
        funext e
        cases e with | mk a p pr po => cases pr <;> rfl
      simp [hId]
    | Ipv4 ia allowOut denyOut =>
      simp only [toCoreCommand, toSvcCommand, toCoreNetworkPolicy, toSvcNetworkPolicy]
      congr 2
      · apply alloc.vec.Vec.ext
        simp only [alloc.vec.Vec.from_val, List.map_map]
        have hId : toSvcIpv4Cidr ∘ toCoreIpv4Cidr = id := by
          funext c; cases c; rfl
        simp [hId]
      · apply alloc.vec.Vec.ext
        simp only [alloc.vec.Vec.from_val, List.map_map]
        have hId : toSvcIpv4Cidr ∘ toCoreIpv4Cidr = id := by
          funext c; cases c; rfl
        simp [hId]
  | ApplyFilePolicy sb ep gen ws pol => cases pol; rfl
  | SealSnapshot sb ep gen vm ws sn man => cases man; rfl
  | CommitSnapshot sb ep gen sn man => cases man; rfl
  | _ => rfl

private lemma toCoreCommand_toSvcCommand (c : CoreCommand) :
    toCoreCommand (toSvcCommand c) = c := by
  cases c with
  | PrepareVm sb ep gen vm sl src =>
    cases src with
    | none => rfl
    | some rs => cases rs with | mk sn man => cases man; rfl
  | ConfigureNetwork sb ep gen vm sl pol =>
    cases pol with
    | DenyAll => rfl
    | StaticAllowlist eps =>
      simp only [toSvcCommand, toCoreCommand, toSvcNetworkPolicy, toCoreNetworkPolicy]
      congr 2
      apply alloc.vec.Vec.ext
      simp only [alloc.vec.Vec.from_val, List.map_map]
      have hId : toCoreEndpoint ∘ toSvcEndpoint = id := by
        funext e
        cases e with | mk a p pr po => cases pr <;> rfl
      simp [hId]
    | Ipv4 ia allowOut denyOut =>
      simp only [toSvcCommand, toCoreCommand, toSvcNetworkPolicy, toCoreNetworkPolicy]
      congr 2
      · apply alloc.vec.Vec.ext
        simp only [alloc.vec.Vec.from_val, List.map_map]
        have hId : toCoreIpv4Cidr ∘ toSvcIpv4Cidr = id := by
          funext c; cases c; rfl
        simp [hId]
      · apply alloc.vec.Vec.ext
        simp only [alloc.vec.Vec.from_val, List.map_map]
        have hId : toCoreIpv4Cidr ∘ toSvcIpv4Cidr = id := by
          funext c; cases c; rfl
        simp [hId]
  | ApplyFilePolicy sb ep gen ws pol => cases pol; rfl
  | SealSnapshot sb ep gen vm ws sn man => cases man; rfl
  | CommitSnapshot sb ep gen sn man => cases man; rfl
  | _ => rfl

@[qedup.property id := "effect_id_command_bridge_equiv", stack := "pure_lean"]
def EffectIdCommandBridgeEquiv : Prop :=
  (∀ (self : SvcEffectId),
    (do
      let c ← _root_.sandbox_controller_core.model.EffectId.command self
      ok (toCoreCommand c)) =
    Extracted.SandboxControllerCore.model.EffectId.command (toCoreEffectId self)) ∧
  (∀ (self : CoreEffectId),
    _root_.sandbox_controller_core.model.EffectId.command (toSvcEffectId self) =
    (do
      let c ← Extracted.SandboxControllerCore.model.EffectId.command self
      ok (toSvcCommand c))) ∧
  (∀ (c : SvcCommand), toSvcCommand (toCoreCommand c) = c) ∧
  (∀ (c : CoreCommand), toCoreCommand (toSvcCommand c) = c)

@[qedup.proof of := EffectIdCommandBridgeEquiv]
theorem effect_id_command_bridge_equiv : EffectIdCommandBridgeEquiv := by
  refine ⟨?_, ?_, toSvcCommand_toCoreCommand, toCoreCommand_toSvcCommand⟩
  · intro self
    simp [_root_.sandbox_controller_core.model.EffectId.command,
      Extracted.SandboxControllerCore.model.EffectId.command,
      toCoreEffectId, bind_tc_ok]
  · intro self
    simp [_root_.sandbox_controller_core.model.EffectId.command,
      Extracted.SandboxControllerCore.model.EffectId.command,
      toSvcEffectId, bind_tc_ok]

/-! ## 2. `IncarnationId::checked_next` Cross-Crate Bridge (`SandproofControllerService` ↔ `SandproofProtocol`) -/

private abbrev SvcIncarnationId :=
  _root_.sandproof_protocol.lifecycle.identity.IncarnationId
private abbrev SvcInternalError :=
  Extracted.SandproofControllerService.sandproof_protocol.internal.InternalError
private abbrev ProtoInternalError :=
  Extracted.SandproofProtocol.internal.InternalError

def projectSvcIncarnationResult :
    core.result.Result SvcIncarnationId SvcInternalError →
    core.result.Result Extracted.SandproofProtocol.lifecycle.identity.IncarnationId ProtoInternalError
  | .Ok inc => .Ok inc.val
  | .Err .InvalidCounter => .Err .InvalidCounter
  | .Err .UnsupportedVersion => .Err .UnsupportedVersion
  | .Err .BindingMismatch => .Err .BindingMismatch

private lemma u64_checked_add_some_nz {a b c : Std.U64}
    (h : Std.U64.checked_add a b = some c) (hb : 0 < b.val) :
    c ≠ 0#u64 := by
  have hSpec := U64.checked_add_bv_spec a b
  rw [h] at hSpec
  intro h0
  have hv : c.val = 0 := congrArg UScalar.val h0
  scalar_tac

@[qedup.property id := "incarnation_id_checked_next_bridge_equiv", stack := "pure_lean"]
def IncarnationIdCheckedNextBridgeEquiv : Prop :=
  ∀ (self : SvcIncarnationId),
    (do
      let r ← _root_.sandproof_protocol.lifecycle.identity.IncarnationId.checked_next self
      ok (projectSvcIncarnationResult r)) =
    Extracted.SandproofProtocol.lifecycle.identity.IncarnationId.checked_next self.val

@[qedup.proof of := IncarnationIdCheckedNextBridgeEquiv]
theorem incarnation_id_checked_next_bridge_equiv : IncarnationIdCheckedNextBridgeEquiv := by
  intro self
  unfold _root_.sandproof_protocol.lifecycle.identity.IncarnationId.checked_next
    Extracted.SandproofProtocol.lifecycle.identity.IncarnationId.checked_next
    Extracted.SandproofProtocol.lifecycle.identity.checked_next_counter
    Extracted.SandproofProtocol.internal.PositiveCounter.get
    Extracted.SandproofProtocol.internal.PositiveCounter.Insts.CoreConvertTryFromU64InternalError.try_from
  cases hAdd : Std.U64.checked_add self.val 1#u64 with
  | none =>
    simp [projectSvcIncarnationResult, lift, hAdd, bind_tc_ok]
  | some nxt =>
    have hNz : nxt ≠ 0#u64 := u64_checked_add_some_nz hAdd (by decide)
    simp [projectSvcIncarnationResult, lift, hAdd, hNz, bind_tc_ok]

/-! ## 3 & 4. `CaptureHandoff::{commit, may_stop_original}` Cross-Crate Bridge -/

private abbrev SvcCaptureHandoff := _root_.sandbox_controller_core.capture.CaptureHandoff
private abbrev CoreCaptureHandoff := Extracted.SandboxControllerCore.capture.CaptureHandoff
private abbrev SvcCaptureCommit :=
  Extracted.SandproofControllerService.sandbox_controller_core.capture.CaptureCommit
private abbrev CoreCaptureCommit := Extracted.SandboxControllerCore.capture.CaptureCommit
private abbrev CoreRestoreEligibility := Extracted.SandboxControllerCore.capture.RestoreEligibility

def toCoreCaptureCommit : CaptureHandoffCommitTag → CoreCaptureCommit
  | .notRegistered => .NotRegistered
  | .unknown => .Unknown
  | .registered => .Registered

def toCoreRestoreEligibility : CaptureHandoffEligibilityTag → CoreRestoreEligibility
  | .capturing => .Capturing
  | .recoverable => .Recoverable
  | .revoked => .Revoked

def projectSvcCaptureCommit : SvcCaptureCommit → CoreCaptureCommit
  | .NotRegistered => .NotRegistered
  | .Unknown => .Unknown
  | .Registered => .Registered

def toCoreCaptureHandoff (h : SvcCaptureHandoff) : CoreCaptureHandoff :=
  { commit := toCoreCaptureCommit h.commit_val
    eligibility := toCoreRestoreEligibility h.eligibility_val
    capture_work := h.capture_work
    unload_source := h.unload_source
    original_continuation := h.original_continuation
    terminal_drain := h.terminal_drain }

@[qedup.property id := "capture_handoff_commit_bridge_spec", stack := "pure_lean"]
def CaptureHandoffCommitBridgeSpec : Prop :=
  ∀ (h : SvcCaptureHandoff),
    (do
      let c ← _root_.sandbox_controller_core.capture.CaptureHandoff.commit h
      ok (projectSvcCaptureCommit c)) =
    ok (toCoreCaptureHandoff h).commit ∧
    (_root_.sandbox_controller_core.capture.CaptureHandoff.commit h = ok .NotRegistered ↔
      h.commit_val = .notRegistered) ∧
    (_root_.sandbox_controller_core.capture.CaptureHandoff.commit h = ok .Unknown ↔
      h.commit_val = .unknown) ∧
    (_root_.sandbox_controller_core.capture.CaptureHandoff.commit h = ok .Registered ↔
      h.commit_val = .registered)

@[qedup.proof of := CaptureHandoffCommitBridgeSpec]
theorem capture_handoff_commit_bridge_spec : CaptureHandoffCommitBridgeSpec := by
  intro h
  cases hc : h.commit_val <;>
    simp [_root_.sandbox_controller_core.capture.CaptureHandoff.commit,
      projectSvcCaptureCommit, toCoreCaptureHandoff, toCoreCaptureCommit, hc, bind_tc_ok]

@[qedup.property id := "capture_handoff_may_stop_original_bridge_spec", stack := "pure_lean"]
def CaptureHandoffMayStopOriginalBridgeSpec : Prop :=
  ∀ (h : SvcCaptureHandoff),
    _root_.sandbox_controller_core.capture.CaptureHandoff.may_stop_original h =
      Extracted.SandboxControllerCore.capture.CaptureHandoff.may_stop_original
        (toCoreCaptureHandoff h) ∧
    (_root_.sandbox_controller_core.capture.CaptureHandoff.may_stop_original h = ok true ↔
      h.commit_val = .registered ∧
      h.eligibility_val = .recoverable ∧
      h.unload_source = true)

@[qedup.proof of := CaptureHandoffMayStopOriginalBridgeSpec]
theorem capture_handoff_may_stop_original_bridge_spec :
    CaptureHandoffMayStopOriginalBridgeSpec := by
  intro h
  constructor
  · cases hc : h.commit_val <;> cases he : h.eligibility_val <;> cases hu : h.unload_source <;>
      simp [_root_.sandbox_controller_core.capture.CaptureHandoff.may_stop_original,
        Extracted.SandboxControllerCore.capture.CaptureHandoff.may_stop_original,
        Extracted.SandboxControllerCore.capture.CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
        Extracted.SandboxControllerCore.capture.CaptureCommit.read_discriminant,
        Extracted.SandboxControllerCore.capture.RestoreEligibility.Insts.CoreCmpPartialEqRestoreEligibility.eq,
        Extracted.SandboxControllerCore.capture.RestoreEligibility.read_discriminant,
        toCoreCaptureHandoff, toCoreCaptureCommit, toCoreRestoreEligibility,
        hc, he, hu, bind_tc_ok]
  · cases hc : h.commit_val <;> cases he : h.eligibility_val <;> cases hu : h.unload_source <;>
      simp [_root_.sandbox_controller_core.capture.CaptureHandoff.may_stop_original, hc, he, hu]

/-! ## 5. `UnloadOutcome::continued` Cross-Crate Bridge (`SandproofCenterCore` ↔ `SandproofProtocol`) -/

private abbrev CenterUnloadOutcome :=
  Extracted.SandproofCenterCore.sandproof_protocol.lifecycle.unload.UnloadOutcome
private abbrev CenterUnloadedFacts :=
  Extracted.SandproofCenterCore.sandproof_protocol.lifecycle.unload.UnloadedFacts
private abbrev CenterReadyFacts :=
  Extracted.SandproofCenterCore.sandproof_protocol.lifecycle.observation.CurrentReadyFacts
private abbrev ProtoReadyFacts :=
  Extracted.SandproofProtocol.lifecycle.observation.CurrentReadyFacts

def toProtocolReadyFacts (f : CenterReadyFacts) : ProtoReadyFacts :=
  { started_at_ms := f.started_at_ms
    end_at_ms := f.end_at_ms
    max_end_at_ms := f.max_end_at_ms
    startup_deadline_ms := f.startup_deadline_ms
    observed_at_ms := f.observed_at_ms }

@[qedup.property id := "unload_outcome_continued_bridge_spec", stack := "pure_lean"]
def UnloadOutcomeContinuedBridgeSpec : Prop :=
  (_root_.sandproof_protocol.lifecycle.unload.UnloadOutcome.continued .Pending = ok none) ∧
  (∀ (facts : CenterUnloadedFacts),
    _root_.sandproof_protocol.lifecycle.unload.UnloadOutcome.continued (.Unloaded facts) =
      ok none) ∧
  (∀ (facts : CenterReadyFacts),
    _root_.sandproof_protocol.lifecycle.unload.UnloadOutcome.continued (.OriginalContinued facts) =
      ok (some facts) ∧
    (do
      let r ← _root_.sandproof_protocol.lifecycle.unload.UnloadOutcome.continued
        (.OriginalContinued facts)
      ok (r.map toProtocolReadyFacts)) = ok (some (toProtocolReadyFacts facts))) ∧
  (∀ (u : CenterUnloadOutcome) (facts : CenterReadyFacts),
    _root_.sandproof_protocol.lifecycle.unload.UnloadOutcome.continued u = ok (some facts) ↔
      u = .OriginalContinued facts) ∧
  (∀ (u : CenterUnloadOutcome),
    _root_.sandproof_protocol.lifecycle.unload.UnloadOutcome.continued u = ok none ↔
      (u = .Pending ∨ ∃ facts, u = .Unloaded facts))

@[qedup.proof of := UnloadOutcomeContinuedBridgeSpec]
theorem unload_outcome_continued_bridge_spec : UnloadOutcomeContinuedBridgeSpec := by
  refine ⟨rfl, fun _ => rfl, fun facts =>
    ⟨rfl, by simp [_root_.sandproof_protocol.lifecycle.unload.UnloadOutcome.continued, bind_tc_ok]⟩,
    ?_, ?_⟩
  · intro u facts
    cases u with
    | Pending => simp [_root_.sandproof_protocol.lifecycle.unload.UnloadOutcome.continued]
    | Unloaded f => simp [_root_.sandproof_protocol.lifecycle.unload.UnloadOutcome.continued]
    | OriginalContinued f =>
      simp [_root_.sandproof_protocol.lifecycle.unload.UnloadOutcome.continued, eq_comm]
  · intro u
    cases u with
    | Pending => simp [_root_.sandproof_protocol.lifecycle.unload.UnloadOutcome.continued]
    | Unloaded f => simp [_root_.sandproof_protocol.lifecycle.unload.UnloadOutcome.continued]
    | OriginalContinued f =>
      simp [_root_.sandproof_protocol.lifecycle.unload.UnloadOutcome.continued]

end Proofs.Properties.ExternalBridgeEquiv
