import Qedup
import Aeneas
import Extracted.SandproofControllerService.Types
import Extracted.SandproofControllerService.Funs

namespace Proofs.Units.ControllerService.CrashDispatch

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.sandbox_controller_core.capture
open Extracted.SandproofControllerService.application.coordinator.execution
open Extracted.SandproofControllerService.application.coordinator.recovery
open Extracted.SandproofControllerService.application.coordinator.crash_dispatch

/-- Effect status is uncertain (`Dispatched` or `OutcomeUnknown`). -/
def isUncertainStatus (status : Option EffectStatus) : Prop :=
  status = some EffectStatus.Dispatched ∨ status = some EffectStatus.OutcomeUnknown

/-- Route makes genuine progress: an active recovery step (`SafeResumeAction`,
`SafeCompensateFailLive`, `SafeAbortTerminal`), or `ObserveOnly` when a physical
observation is actually available (`obs = true`). `ObserveOnly` with `obs = false`
is NOT counted as progress when an action still needs observation or reclaim. -/
def isProgressRoute (obs : Bool) (r : Result CrashDispatchRoute) : Prop :=
  (obs = true ∧ r = ok CrashDispatchRoute.ObserveOnly) ∨
  r = ok CrashDispatchRoute.SafeResumeAction ∨
  r = ok CrashDispatchRoute.SafeCompensateFailLive ∨
  r = ok CrashDispatchRoute.SafeAbortTerminal

/-- Exact exhaustive 5-way `↔` characterization for `CrashDispatchRoute`. -/
def exactRoute5 (r : Result CrashDispatchRoute) (obs res comp abort : Prop) : Prop :=
  (r = ok CrashDispatchRoute.ObserveOnly ↔ obs) ∧
  (r = ok CrashDispatchRoute.SafeResumeAction ↔ res) ∧
  (r = ok CrashDispatchRoute.SafeCompensateFailLive ↔ comp) ∧
  (r = ok CrashDispatchRoute.SafeAbortTerminal ↔ abort) ∧
  (r = ok CrashDispatchRoute.RejectInvalid ↔ (¬obs ∧ ¬res ∧ ¬comp ∧ ¬abort))

/-- 1. Exact exhaustive classification for `InstallFence { terminal := false }`. -/
@[qedup.spec id := "open_fence_crash_route_exhaustive", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def OpenFenceCrashRouteExhaustive : Prop :=
  ∀ s e status phase term cc obs jb hce cam tcm huap acm,
    exactRoute5
      (classify_crash_dispatch_route (Command.InstallFence s e false)
        status phase term cc obs jb hce cam tcm huap acm)
      (isUncertainStatus status ∧
        ((term = false ∧ phase = Phase.Starting ∧ obs = true) ∨
         (term = true ∧ phase = Phase.Revoking)))
      (isUncertainStatus status ∧ term = false ∧ phase = Phase.Starting ∧ obs = false ∧
        jb = some true)
      False
      False

/-- 2. Exact exhaustive classification for `InstallFence { terminal := true }`. -/
@[qedup.spec id := "terminal_fence_crash_route_exhaustive", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def TerminalFenceCrashRouteExhaustive : Prop :=
  ∀ s e status phase term cc obs jb hce cam tcm huap acm,
    exactRoute5
      (classify_crash_dispatch_route (Command.InstallFence s e true)
        status phase term cc obs jb hce cam tcm huap acm)
      (isUncertainStatus status ∧ term = true ∧ phase = Phase.Revoking ∧ obs = true)
      False
      False
      (isUncertainStatus status ∧ term = true ∧ phase = Phase.Revoking ∧ obs = false ∧
        jb = some true)

/-- 3. Exact exhaustive classification for `PrepareVm`. -/
@[qedup.spec id := "prepare_vm_crash_route_exhaustive", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def PrepareVmCrashRouteExhaustive : Prop :=
  ∀ s e g v sl src status phase term cc obs jb hce cam tcm huap acm,
    exactRoute5
      (classify_crash_dispatch_route (Command.PrepareVm s e g v sl src)
        status phase term cc obs jb hce cam tcm huap acm)
      (isUncertainStatus status ∧
        ((term = false ∧ phase = Phase.Starting ∧ obs = true) ∨
         (term = true ∧ (phase = Phase.Revoking ∨ phase = Phase.Destroyed))))
      False
      (isUncertainStatus status ∧ term = false ∧ phase = Phase.Starting ∧ obs = false ∧
        jb = some true)
      False

/-- 4. Exact exhaustive classification for `ConfigureNetwork(DenyAll)`. -/
@[qedup.spec id := "configure_network_deny_all_crash_route_exhaustive", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def ConfigureNetworkDenyAllCrashRouteExhaustive : Prop :=
  ∀ s e g v sl status phase term cc obs jb hce cam tcm huap acm,
    exactRoute5
      (classify_crash_dispatch_route (Command.ConfigureNetwork s e g v sl NetworkPolicy.DenyAll)
        status phase term cc obs jb hce cam tcm huap acm)
      (isUncertainStatus status ∧
        ((term = false ∧ phase = Phase.Starting) ∨ (term = true ∧ phase = Phase.Revoking)))
      False
      False
      False

/-- 5. Exact exhaustive classification for `ConfigureNetwork(Ipv4)`. -/
@[qedup.spec id := "configure_network_ipv4_crash_route_exhaustive", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def ConfigureNetworkIpv4CrashRouteExhaustive : Prop :=
  ∀ s e g v sl ia ao do_ status phase term cc obs jb hce cam tcm huap acm,
    exactRoute5
      (classify_crash_dispatch_route
        (Command.ConfigureNetwork s e g v sl (NetworkPolicy.Ipv4 ia ao do_))
        status phase term cc obs jb hce cam tcm huap acm)
      (isUncertainStatus status ∧
        ((term = false ∧ phase = Phase.Starting ∧ obs = true) ∨
         (term = true ∧ phase = Phase.Revoking)))
      False
      (isUncertainStatus status ∧ term = false ∧ phase = Phase.Starting ∧ obs = false ∧
        jb = some true)
      False

/-- 6. Exact exhaustive classification for unsupported `ConfigureNetwork(StaticAllowlist)`. -/
@[qedup.spec id := "configure_network_static_allowlist_rejected_iff", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def ConfigureNetworkStaticAllowlistRejectedIff : Prop :=
  ∀ s e g v sl eps status phase term cc obs jb hce cam tcm huap acm,
    exactRoute5
      (classify_crash_dispatch_route
        (Command.ConfigureNetwork s e g v sl (NetworkPolicy.StaticAllowlist eps))
        status phase term cc obs jb hce cam tcm huap acm)
      False
      False
      False
      False

/-- 7. Exact exhaustive classification for `ActivateVm`. -/
@[qedup.spec id := "activate_vm_crash_route_exhaustive", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def ActivateVmCrashRouteExhaustive : Prop :=
  ∀ s e g v status phase term cc obs jb hce cam tcm huap acm,
    exactRoute5
      (classify_crash_dispatch_route (Command.ActivateVm s e g v)
        status phase term cc obs jb hce cam tcm huap acm)
      (isUncertainStatus status ∧
        ((term = false ∧ (phase = Phase.Starting ∨ phase = Phase.Pausing) ∧ obs = true) ∨
         (term = true ∧ phase = Phase.Revoking)))
      (isUncertainStatus status ∧ term = false ∧ obs = false ∧
        ((phase = Phase.Starting ∧ (jb = some true ∨ acm = true)) ∨
         (phase = Phase.Pausing ∧ acm = true)))
      False
      False

/-- 8. Exact exhaustive classification for `FreezeVm`. -/
@[qedup.spec id := "freeze_vm_crash_route_exhaustive", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def FreezeVmCrashRouteExhaustive : Prop :=
  ∀ s e g v status phase term cc obs jb hce cam tcm huap acm,
    exactRoute5
      (classify_crash_dispatch_route (Command.FreezeVm s e g v)
        status phase term cc obs jb hce cam tcm huap acm)
      (isUncertainStatus status ∧
        ((term = false ∧ phase = Phase.Pausing) ∨ (term = true ∧ phase = Phase.Revoking)))
      False
      False
      False

/-- 9. Exact exhaustive classification for `ApplyFilePolicy`. -/
@[qedup.spec id := "apply_file_policy_crash_route_exhaustive", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def ApplyFilePolicyCrashRouteExhaustive : Prop :=
  ∀ s e g ws fp status phase term cc obs jb hce cam tcm huap acm,
    exactRoute5
      (classify_crash_dispatch_route (Command.ApplyFilePolicy s e g ws fp)
        status phase term cc obs jb hce cam tcm huap acm)
      (isUncertainStatus status ∧
        ((term = false ∧ phase = Phase.Starting) ∨ (term = true ∧ phase = Phase.Revoking)))
      False
      False
      False

/-- 10. Exact exhaustive classification for `SealSnapshot`. -/
@[qedup.spec id := "seal_snapshot_crash_route_exhaustive", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def SealSnapshotCrashRouteExhaustive : Prop :=
  ∀ s e g v ws snap m status phase term cc obs jb hce cam tcm huap acm,
    exactRoute5
      (classify_crash_dispatch_route (Command.SealSnapshot s e g v ws snap m)
        status phase term cc obs jb hce cam tcm huap acm)
      (isUncertainStatus status ∧
        ((term = false ∧ phase = Phase.Pausing) ∨ (term = true ∧ phase = Phase.Revoking)))
      False
      False
      False

/-- 11. Exact exhaustive classification for `CommitSnapshot`. -/
@[qedup.spec id := "commit_snapshot_crash_route_exhaustive", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def CommitSnapshotCrashRouteExhaustive : Prop :=
  ∀ s e g snap m status phase term cc obs jb hce cam tcm huap acm,
    exactRoute5
      (classify_crash_dispatch_route (Command.CommitSnapshot s e g snap m)
        status phase term cc obs jb hce cam tcm huap acm)
      (isUncertainStatus status ∧
        ((term = false ∧ phase = Phase.Pausing) ∨ (term = true ∧ phase = Phase.Revoking)))
      False
      False
      False

/-- 12. Exact exhaustive classification for `StopVm` (terminal, pre-commit, post-commit). -/
@[qedup.spec id := "stop_vm_crash_route_exhaustive", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def StopVmCrashRouteExhaustive : Prop :=
  ∀ s e g v status phase term cc obs jb hce cam tcm huap acm,
    exactRoute5
      (classify_crash_dispatch_route (Command.StopVm s e g v)
        status phase term cc obs jb hce cam tcm huap acm)
      (isUncertainStatus status ∧
        ((term = true ∧ phase = Phase.Revoking ∧ obs = true) ∨
         (term = false ∧ phase = Phase.Pausing ∧
           (obs = true ∨ cc ≠ some CaptureCommit.Registered))))
      (isUncertainStatus status ∧ term = false ∧ phase = Phase.Pausing ∧ obs = false ∧
        cc = some CaptureCommit.Registered ∧ hce = true ∧ cam = true)
      False
      (isUncertainStatus status ∧ term = true ∧ phase = Phase.Revoking ∧ obs = false ∧
        jb = some true)

/-- 13. Exact exhaustive classification for `AbortPrepare`. -/
@[qedup.spec id := "abort_prepare_crash_route_exhaustive", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def AbortPrepareCrashRouteExhaustive : Prop :=
  ∀ s e g v sl status phase term cc obs jb hce cam tcm huap acm,
    exactRoute5
      (classify_crash_dispatch_route (Command.AbortPrepare s e g v sl)
        status phase term cc obs jb hce cam tcm huap acm)
      (isUncertainStatus status ∧ term = true ∧ phase = Phase.Revoking ∧ jb = some true ∧
        (obs = true ∨ huap = true))
      False
      False
      (isUncertainStatus status ∧ term = true ∧ phase = Phase.Revoking ∧ jb = some true ∧
        obs = false ∧ huap = false)

/-- 14. Exact exhaustive classification for `CleanupVm` and `CleanupSlot`. -/
@[qedup.spec id := "cleanup_vm_and_slot_crash_route_exhaustive", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def CleanupVmAndSlotCrashRouteExhaustive : Prop :=
  ∀ (cmd : Command) status phase term cc obs jb hce cam tcm huap acm,
    ((∃ s g v, cmd = Command.CleanupVm s g v) ∨ (∃ s g sl, cmd = Command.CleanupSlot s g sl)) →
    let term_cl := term = true ∧ (phase = Phase.Revoking ∨ phase = Phase.Destroyed)
    let post_cl := term = false ∧ phase = Phase.Paused
    exactRoute5
      (classify_crash_dispatch_route cmd status phase term cc obs jb hce cam tcm huap acm)
      (isUncertainStatus status ∧ (term_cl ∨ post_cl) ∧ obs = true)
      (isUncertainStatus status ∧ post_cl ∧ obs = false ∧
        cc = some CaptureCommit.Registered ∧ hce = true ∧ cam = true)
      False
      (isUncertainStatus status ∧ term_cl ∧ obs = false ∧ tcm = true)

/-- 15. `NoUnsafeRedispatch`: `FreezeVm`, `SealSnapshot`, `CommitSnapshot`, and pre-commit
`StopVm` (`capture_commit ≠ some Registered ∧ sandbox_terminal = false`) NEVER return
`SafeResumeAction` in any state. -/
@[qedup.spec id := "no_unsafe_redispatch", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def NoUnsafeRedispatch : Prop :=
  ∀ (cmd : Command) status phase term cc obs jb hce cam tcm huap acm,
    ((∃ s e g v, cmd = Command.FreezeVm s e g v) ∨
     (∃ s e g v ws snap m, cmd = Command.SealSnapshot s e g v ws snap m) ∨
     (∃ s e g snap m, cmd = Command.CommitSnapshot s e g snap m) ∨
     ((∃ s e g v, cmd = Command.StopVm s e g v) ∧
       cc ≠ some CaptureCommit.Registered ∧ term = false)) →
    classify_crash_dispatch_route cmd status phase term cc obs jb hce cam tcm huap acm ≠
      ok CrashDispatchRoute.SafeResumeAction

/-- 16. Grounded in `crates/host/node/src/linux/execution.rs`: `ConfigureNetwork(DenyAll)`
and `ApplyFilePolicy` are already established by `PrepareVm`, so they only ever return
`ObserveOnly` (in active/revoking phases) or `RejectInvalid` — never redispatch/compensate/abort. -/
@[qedup.spec id := "deny_all_and_file_policy_always_observe_only", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def DenyAllAndFilePolicyAlwaysObserveOnly : Prop :=
  ∀ (cmd : Command) status phase term cc obs jb hce cam tcm huap acm,
    ((∃ s e g v sl, cmd = Command.ConfigureNetwork s e g v sl NetworkPolicy.DenyAll) ∨
     (∃ s e g ws fp, cmd = Command.ApplyFilePolicy s e g ws fp)) →
    let r := classify_crash_dispatch_route cmd status phase term cc obs jb hce cam tcm huap acm
    r = ok CrashDispatchRoute.ObserveOnly ∨ r = ok CrashDispatchRoute.RejectInvalid

/-- 17. During terminal `Revoking`, startup commands (`InstallFence { terminal := false }`,
`PrepareVm`, `ActivateVm`) never return `SafeResumeAction`, `SafeCompensateFailLive`, or
`SafeAbortTerminal`. -/
@[qedup.spec id := "terminal_startup_never_resumed_or_reclaimed", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def TerminalStartupNeverResumedOrReclaimed : Prop :=
  ∀ (cmd : Command) status cc obs jb hce cam tcm huap acm,
    ((∃ s e, cmd = Command.InstallFence s e false) ∨
     (∃ s e g v sl src, cmd = Command.PrepareVm s e g v sl src) ∨
     (∃ s e g v, cmd = Command.ActivateVm s e g v)) →
    let r := classify_crash_dispatch_route cmd status Phase.Revoking true cc obs jb hce cam tcm
      huap acm
    r ≠ ok CrashDispatchRoute.SafeResumeAction ∧
    r ≠ ok CrashDispatchRoute.SafeCompensateFailLive ∧
    r ≠ ok CrashDispatchRoute.SafeAbortTerminal

/-- 18. Exact delegation `↔`: when `physical_observed = false`, post-commit `StopVm` and
both post-commit/terminal `CleanupVm`/`CleanupSlot` agree exactly with
`execution::reconcile_dispatched_post_commit_action`. -/
@[qedup.spec id := "post_commit_and_terminal_cleanup_exact", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def PostCommitAndTerminalCleanupExact : Prop :=
  ∀ (cmd : Command) status phase term cc jb hce cam tcm huap acm,
    ((∃ s e g v, cmd = Command.StopVm s e g v ∧ term = false ∧ phase = Phase.Pausing ∧
        cc = some CaptureCommit.Registered) ∨
     (((∃ s g v, cmd = Command.CleanupVm s g v) ∨ (∃ s g sl, cmd = Command.CleanupSlot s g sl)) ∧
       ((term = true ∧ (phase = Phase.Revoking ∨ phase = Phase.Destroyed)) ∨
        (term = false ∧ phase = Phase.Paused)))) →
    let unified := classify_crash_dispatch_route cmd status phase term cc false jb hce cam tcm
      huap acm
    let legacy := reconcile_dispatched_post_commit_action cmd status phase term cc hce cam tcm
    (unified = ok CrashDispatchRoute.SafeResumeAction ↔
      legacy = ok DispatchedRecoveryAction.ResumePostCommitUnload) ∧
    (unified = ok CrashDispatchRoute.SafeAbortTerminal ↔
      legacy = ok DispatchedRecoveryAction.ResumeTerminalCleanup) ∧
    (unified = ok CrashDispatchRoute.RejectInvalid ↔
      legacy = ok DispatchedRecoveryAction.Reject)

/-- Non-circular command-lifecycle phase relation covering all 12 `core::Command` variants:
each command belongs to its owning `(phase, terminal)` stage, plus any startup or pause command
interrupted by a terminal `Kill` transitioning into `Phase.Revoking`. -/
def isValidLifecyclePhase (cmd : Command) (phase : Phase) (term : Bool) : Prop :=
  match cmd with
  | Command.InstallFence _ _ false =>
      (term = false ∧ phase = Phase.Starting) ∨ (term = true ∧ phase = Phase.Revoking)
  | Command.InstallFence _ _ true =>
      term = true ∧ phase = Phase.Revoking
  | Command.PrepareVm _ _ _ _ _ _ =>
      (term = false ∧ phase = Phase.Starting) ∨
      (term = true ∧ (phase = Phase.Revoking ∨ phase = Phase.Destroyed))
  | Command.ConfigureNetwork _ _ _ _ _ NetworkPolicy.DenyAll =>
      (term = false ∧ phase = Phase.Starting) ∨ (term = true ∧ phase = Phase.Revoking)
  | Command.ConfigureNetwork _ _ _ _ _ (NetworkPolicy.Ipv4 _ _ _) =>
      (term = false ∧ phase = Phase.Starting) ∨ (term = true ∧ phase = Phase.Revoking)
  | Command.ConfigureNetwork _ _ _ _ _ (NetworkPolicy.StaticAllowlist _) =>
      False
  | Command.ActivateVm _ _ _ _ =>
      (term = false ∧ (phase = Phase.Starting ∨ phase = Phase.Pausing)) ∨
      (term = true ∧ phase = Phase.Revoking)
  | Command.FreezeVm _ _ _ _ =>
      (term = false ∧ phase = Phase.Pausing) ∨ (term = true ∧ phase = Phase.Revoking)
  | Command.ApplyFilePolicy _ _ _ _ _ =>
      (term = false ∧ phase = Phase.Starting) ∨ (term = true ∧ phase = Phase.Revoking)
  | Command.SealSnapshot _ _ _ _ _ _ _ =>
      (term = false ∧ phase = Phase.Pausing) ∨ (term = true ∧ phase = Phase.Revoking)
  | Command.CommitSnapshot _ _ _ _ _ =>
      (term = false ∧ phase = Phase.Pausing) ∨ (term = true ∧ phase = Phase.Revoking)
  | Command.StopVm _ _ _ _ =>
      (term = true ∧ phase = Phase.Revoking) ∨ (term = false ∧ phase = Phase.Pausing)
  | Command.AbortPrepare _ _ _ _ _ =>
      term = true ∧ phase = Phase.Revoking
  | Command.CleanupVm _ _ _ | Command.CleanupSlot _ _ _ =>
      (term = true ∧ (phase = Phase.Revoking ∨ phase = Phase.Destroyed)) ∨
      (term = false ∧ phase = Phase.Paused)

/-- Non-circular actionable crash state:
- When `obs = true`, a physical receipt is present, so `ObserveOnly` (or any active route)
  makes genuine progress (for `AbortPrepare`, journal binding `jb = some true` gates entry).
- When `obs = false`, `ObserveOnly` is NOT counted as progress; genuine progress requires a
  bound active recovery step (`SafeResumeAction`, `SafeCompensateFailLive`, or
  `SafeAbortTerminal`). -/
def isActionableCrashState
    (cmd : Command) (status : Option EffectStatus) (phase : Phase) (term : Bool)
    (cc : Option CaptureCommit) (obs : Bool) (jb : Option Bool)
    (hce cam tcm huap acm : Bool) : Prop :=
  isUncertainStatus status ∧
  isValidLifecyclePhase cmd phase term ∧
  if obs then
    match cmd with
    | Command.AbortPrepare _ _ _ _ _ => jb = some true
    | _ => True
  else
    match cmd with
    | Command.InstallFence _ _ false =>
        term = false ∧ phase = Phase.Starting ∧ jb = some true
    | Command.InstallFence _ _ true =>
        term = true ∧ phase = Phase.Revoking ∧ jb = some true
    | Command.PrepareVm _ _ _ _ _ _ =>
        term = false ∧ phase = Phase.Starting ∧ jb = some true
    | Command.ConfigureNetwork _ _ _ _ _ (NetworkPolicy.Ipv4 _ _ _) =>
        term = false ∧ phase = Phase.Starting ∧ jb = some true
    | Command.ActivateVm _ _ _ _ =>
        term = false ∧
          ((phase = Phase.Starting ∧ (jb = some true ∨ acm = true)) ∨
           (phase = Phase.Pausing ∧ acm = true))
    | Command.StopVm _ _ _ _ =>
        (term = true ∧ phase = Phase.Revoking ∧ jb = some true) ∨
        (term = false ∧ phase = Phase.Pausing ∧ cc = some CaptureCommit.Registered ∧
          hce = true ∧ cam = true)
    | Command.AbortPrepare _ _ _ _ _ =>
        term = true ∧ phase = Phase.Revoking ∧ jb = some true ∧ huap = false
    | Command.CleanupVm _ _ _ | Command.CleanupSlot _ _ _ =>
        (term = true ∧ (phase = Phase.Revoking ∨ phase = Phase.Destroyed) ∧ tcm = true) ∨
        (term = false ∧ phase = Phase.Paused ∧ cc = some CaptureCommit.Registered ∧
          hce = true ∧ cam = true)
    | _ => False

/-- 19. Genuine progress for all startup commands (`OpenFence`, `PrepareVm`, `ConfigureNetwork`,
`ApplyFilePolicy`, `ActivateVm`) across every actionable crash state (`ObserveOnly` with
`obs = false` is excluded from progress). -/
@[qedup.spec id := "startup_commands_crash_progress", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def StartupCommandsCrashProgress : Prop :=
  ∀ (cmd : Command) status phase term cc obs jb hce cam tcm huap acm,
    ((∃ s e, cmd = Command.InstallFence s e false) ∨
     (∃ s e g v sl src, cmd = Command.PrepareVm s e g v sl src) ∨
     (∃ s e g v sl np, cmd = Command.ConfigureNetwork s e g v sl np) ∨
     (∃ s e g ws fp, cmd = Command.ApplyFilePolicy s e g ws fp) ∨
     (∃ s e g v, cmd = Command.ActivateVm s e g v)) →
    isActionableCrashState cmd status phase term cc obs jb hce cam tcm huap acm →
    isProgressRoute obs
      (classify_crash_dispatch_route cmd status phase term cc obs jb hce cam tcm huap acm)

/-- 20. Genuine progress for all pause and terminal commands (`FreezeVm`, `SealSnapshot`,
`CommitSnapshot`, `StopVm`, `AbortPrepare`, `TerminalFence`, `CleanupVm`, `CleanupSlot`)
across every actionable crash state (`ObserveOnly` with `obs = false` is excluded). -/
@[qedup.spec id := "pause_and_terminal_commands_crash_progress", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def PauseAndTerminalCommandsCrashProgress : Prop :=
  ∀ (cmd : Command) status phase term cc obs jb hce cam tcm huap acm,
    ((∃ s e, cmd = Command.InstallFence s e true) ∨
     (∃ s e g v, cmd = Command.FreezeVm s e g v) ∨
     (∃ s e g v ws snap m, cmd = Command.SealSnapshot s e g v ws snap m) ∨
     (∃ s e g snap m, cmd = Command.CommitSnapshot s e g snap m) ∨
     (∃ s e g v, cmd = Command.StopVm s e g v) ∨
     (∃ s e g v sl, cmd = Command.AbortPrepare s e g v sl) ∨
     (∃ s g v, cmd = Command.CleanupVm s g v) ∨
     (∃ s g sl, cmd = Command.CleanupSlot s g sl)) →
    isActionableCrashState cmd status phase term cc obs jb hce cam tcm huap acm →
    isProgressRoute obs
      (classify_crash_dispatch_route cmd status phase term cc obs jb hce cam tcm huap acm)

/-- 21. Master `All12CommandsCrashProgress`: for ALL 12 `core::Command` variants in every
actionable crash state, `classify_crash_dispatch_route` makes genuine progress (`ObserveOnly`
only when `obs = true`, otherwise one of the 3 active recovery branches). -/
@[qedup.spec id := "all12_commands_crash_progress", root := "sandproof_controller_service::application::coordinator::crash_dispatch::classify_crash_dispatch_route"]
def All12CommandsCrashProgress : Prop :=
  ∀ (cmd : Command) status phase term cc obs jb hce cam tcm huap acm,
    isActionableCrashState cmd status phase term cc obs jb hce cam tcm huap acm →
    isProgressRoute obs
      (classify_crash_dispatch_route cmd status phase term cc obs jb hce cam tcm huap acm)

end Proofs.Units.ControllerService.CrashDispatch
