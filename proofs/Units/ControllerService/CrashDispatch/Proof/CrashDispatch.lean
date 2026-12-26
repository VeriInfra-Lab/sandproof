import Qedup
import Aeneas
import Proofs.Units.ControllerService.CrashDispatch.Contract

namespace Proofs.Units.ControllerService.CrashDispatch

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.sandbox_controller_core.capture
open Extracted.SandproofControllerService.application.coordinator.execution
open Extracted.SandproofControllerService.application.coordinator.recovery
open Extracted.SandproofControllerService.application.coordinator.crash_dispatch

private theorem unfold_route_non_uncertain
    (cmd : Command) (status : Option EffectStatus) (phase : Phase) (term : Bool)
    (cc : Option CaptureCommit) (obs : Bool) (jb : Option Bool)
    (hce cam tcm huap acm : Bool)
    (h : ¬isUncertainStatus status) :
    classify_crash_dispatch_route cmd status phase term cc obs jb hce cam tcm huap acm =
      ok CrashDispatchRoute.RejectInvalid := by
  unfold classify_crash_dispatch_route
  cases status with
  | none => simp
  | some st => cases st <;> simp_all [isUncertainStatus]

private theorem post_commit_stop_eq
    (s e g v) (status : Option EffectStatus) (hce cam tcm : Bool)
    (h : isUncertainStatus status) :
    reconcile_dispatched_post_commit_action (Command.StopVm s e g v) status Phase.Pausing false
      (some CaptureCommit.Registered) hce cam tcm =
      if hce && cam then ok DispatchedRecoveryAction.ResumePostCommitUnload
      else ok DispatchedRecoveryAction.Reject := by
  rcases h with rfl | rfl <;> cases hce <;> cases cam <;>
    simp [reconcile_dispatched_post_commit_action]

private theorem post_commit_cleanup_eq
    (cmd : Command) (status : Option EffectStatus) (cc : Option CaptureCommit) (hce cam tcm : Bool)
    (h : isUncertainStatus status)
    (hcl : (∃ s g v, cmd = Command.CleanupVm s g v) ∨ (∃ s g sl, cmd = Command.CleanupSlot s g sl)) :
    reconcile_dispatched_post_commit_action cmd status Phase.Paused false cc hce cam tcm =
      match cc, hce, cam with
      | some CaptureCommit.Registered, true, true =>
        ok DispatchedRecoveryAction.ResumePostCommitUnload
      | _, _, _ => ok DispatchedRecoveryAction.Reject := by
  unfold reconcile_dispatched_post_commit_action
  rcases hcl with ⟨s, g, v, rfl⟩ | ⟨s, g, sl, rfl⟩ <;>
    rcases h with rfl | rfl <;>
    cases cc with
    | none => simp
    | some c => cases c <;> cases hce <;> cases cam <;> simp

private theorem terminal_cleanup_eq
    (cmd : Command) (status : Option EffectStatus) (phase : Phase)
    (cc : Option CaptureCommit) (hce cam tcm : Bool)
    (h : isUncertainStatus status) (hp : phase = Phase.Revoking ∨ phase = Phase.Destroyed)
    (hcl : (∃ s g v, cmd = Command.CleanupVm s g v) ∨ (∃ s g sl, cmd = Command.CleanupSlot s g sl)) :
    reconcile_dispatched_post_commit_action cmd status phase true cc hce cam tcm =
      if tcm then ok DispatchedRecoveryAction.ResumeTerminalCleanup
      else ok DispatchedRecoveryAction.Reject := by
  unfold reconcile_dispatched_post_commit_action
  rcases hcl with ⟨s, g, v, rfl⟩ | ⟨s, g, sl, rfl⟩ <;>
    rcases hp with rfl | rfl <;> rcases h with rfl | rfl <;> cases tcm <;> simp

private theorem stop_vm_pausing_unobs_eq
    (s e g v) (status : Option EffectStatus) (cc : Option CaptureCommit) (jb : Option Bool)
    (hce cam tcm huap acm : Bool) (h : isUncertainStatus status) :
    classify_crash_dispatch_route (Command.StopVm s e g v) status Phase.Pausing false cc false
      jb hce cam tcm huap acm =
      match cc, hce, cam with
      | some CaptureCommit.Registered, true, true => ok CrashDispatchRoute.SafeResumeAction
      | some CaptureCommit.Registered, _, _ => ok CrashDispatchRoute.RejectInvalid
      | _, _, _ => ok CrashDispatchRoute.ObserveOnly := by
  have hpc := post_commit_stop_eq s e g v status hce cam tcm h
  rcases h with rfl | rfl <;>
    cases jb with
    | none =>
      cases cc with
      | none => simp [classify_crash_dispatch_route, matches_reclaim_target, classify_reclaim_target]
      | some c =>
        cases c with
        | NotRegistered =>
          simp [classify_crash_dispatch_route, matches_reclaim_target, classify_reclaim_target]
        | Unknown =>
          simp [classify_crash_dispatch_route, matches_reclaim_target, classify_reclaim_target]
        | Registered =>
          simp [classify_crash_dispatch_route, matches_reclaim_target, classify_reclaim_target, hpc]
          cases hce <;> cases cam <;> simp
    | some b =>
      cases b <;>
        cases cc with
        | none =>
          simp [classify_crash_dispatch_route, matches_reclaim_target, classify_reclaim_target]
        | some c =>
          cases c with
          | NotRegistered =>
            simp [classify_crash_dispatch_route, matches_reclaim_target, classify_reclaim_target]
          | Unknown =>
            simp [classify_crash_dispatch_route, matches_reclaim_target, classify_reclaim_target]
          | Registered =>
            simp [classify_crash_dispatch_route, matches_reclaim_target, classify_reclaim_target, hpc]
            cases hce <;> cases cam <;> simp

private theorem cleanup_paused_unobs_eq
    (cmd : Command) (status : Option EffectStatus) (cc : Option CaptureCommit) (jb : Option Bool)
    (hce cam tcm huap acm : Bool) (h : isUncertainStatus status)
    (hcl : (∃ s g v, cmd = Command.CleanupVm s g v) ∨ (∃ s g sl, cmd = Command.CleanupSlot s g sl)) :
    classify_crash_dispatch_route cmd status Phase.Paused false cc false jb hce cam tcm huap acm =
      match cc, hce, cam with
      | some CaptureCommit.Registered, true, true => ok CrashDispatchRoute.SafeResumeAction
      | _, _, _ => ok CrashDispatchRoute.RejectInvalid := by
  have hpc := post_commit_cleanup_eq cmd status cc hce cam tcm h hcl
  rcases hcl with ⟨s, g, v, rfl⟩ | ⟨s, g, sl, rfl⟩ <;>
    rcases h with rfl | rfl <;>
    cases jb with
    | none =>
      simp [classify_crash_dispatch_route, matches_reclaim_target, classify_reclaim_target, hpc]
      cases cc with
      | none => simp
      | some c => cases c <;> cases hce <;> cases cam <;> simp
    | some b =>
      cases b <;>
        (simp [classify_crash_dispatch_route, matches_reclaim_target, classify_reclaim_target, hpc]
         cases cc with
         | none => simp
         | some c => cases c <;> cases hce <;> cases cam <;> simp)

private theorem cleanup_terminal_unobs_eq
    (cmd : Command) (status : Option EffectStatus) (phase : Phase)
    (cc : Option CaptureCommit) (jb : Option Bool) (hce cam tcm huap acm : Bool)
    (h : isUncertainStatus status) (hp : phase = Phase.Revoking ∨ phase = Phase.Destroyed)
    (hcl : (∃ s g v, cmd = Command.CleanupVm s g v) ∨ (∃ s g sl, cmd = Command.CleanupSlot s g sl)) :
    classify_crash_dispatch_route cmd status phase true cc false jb hce cam tcm huap acm =
      if tcm then ok CrashDispatchRoute.SafeAbortTerminal
      else ok CrashDispatchRoute.RejectInvalid := by
  have htc := terminal_cleanup_eq cmd status phase cc hce cam tcm h hp hcl
  rcases hcl with ⟨s, g, v, rfl⟩ | ⟨s, g, sl, rfl⟩ <;>
    rcases hp with rfl | rfl <;>
    rcases h with rfl | rfl <;>
    cases jb with
    | none =>
      simp [classify_crash_dispatch_route, matches_reclaim_target, classify_reclaim_target, htc]
      cases tcm <;> simp
    | some b =>
      cases b <;>
        (simp [classify_crash_dispatch_route, matches_reclaim_target, classify_reclaim_target, htc]
         cases tcm <;> simp)

@[qedup.proof of := OpenFenceCrashRouteExhaustive]
theorem open_fence_crash_route_exhaustive_ok : OpenFenceCrashRouteExhaustive := by
  intro s e status phase term cc obs jb hce cam tcm huap acm
  by_cases h : isUncertainStatus status
  · rcases h with rfl | rfl <;>
      cases term <;> cases phase <;>
      simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
        matches_reclaim_target, classify_reclaim_target]
    all_goals
      cases obs <;> cases jb with
      | none => simp
      | some b => cases b <;> simp
  · simp [exactRoute5, h, unfold_route_non_uncertain _ _ _ _ _ _ _ _ _ _ _ _ h]

@[qedup.proof of := TerminalFenceCrashRouteExhaustive]
theorem terminal_fence_crash_route_exhaustive_ok : TerminalFenceCrashRouteExhaustive := by
  intro s e status phase term cc obs jb hce cam tcm huap acm
  by_cases h : isUncertainStatus status
  · rcases h with rfl | rfl <;>
      cases term <;> cases phase <;>
      simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
        matches_reclaim_target, classify_reclaim_target]
    all_goals
      cases obs <;> cases jb with
      | none => simp
      | some b => cases b <;> simp
  · simp [exactRoute5, h, unfold_route_non_uncertain _ _ _ _ _ _ _ _ _ _ _ _ h]

@[qedup.proof of := PrepareVmCrashRouteExhaustive]
theorem prepare_vm_crash_route_exhaustive_ok : PrepareVmCrashRouteExhaustive := by
  intro s e g v sl src status phase term cc obs jb hce cam tcm huap acm
  by_cases h : isUncertainStatus status
  · rcases h with rfl | rfl <;>
      cases term <;> cases phase <;>
      simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
        matches_reclaim_target, classify_reclaim_target]
    all_goals
      cases obs <;> cases jb with
      | none => simp
      | some b => cases b <;> simp
  · simp [exactRoute5, h, unfold_route_non_uncertain _ _ _ _ _ _ _ _ _ _ _ _ h]

@[qedup.proof of := ConfigureNetworkDenyAllCrashRouteExhaustive]
theorem configure_network_deny_all_crash_route_exhaustive_ok :
    ConfigureNetworkDenyAllCrashRouteExhaustive := by
  intro s e g v sl status phase term cc obs jb hce cam tcm huap acm
  by_cases h : isUncertainStatus status
  · rcases h with rfl | rfl <;>
      cases term <;> cases phase <;>
      simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
        matches_reclaim_target, classify_reclaim_target]
  · simp [exactRoute5, h, unfold_route_non_uncertain _ _ _ _ _ _ _ _ _ _ _ _ h]

@[qedup.proof of := ConfigureNetworkIpv4CrashRouteExhaustive]
theorem configure_network_ipv4_crash_route_exhaustive_ok :
    ConfigureNetworkIpv4CrashRouteExhaustive := by
  intro s e g v sl ia ao do_ status phase term cc obs jb hce cam tcm huap acm
  by_cases h : isUncertainStatus status
  · rcases h with rfl | rfl <;>
      cases term <;> cases phase <;>
      simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
        matches_reclaim_target, classify_reclaim_target]
    all_goals
      cases obs <;> cases jb with
      | none => simp
      | some b => cases b <;> simp
  · simp [exactRoute5, h, unfold_route_non_uncertain _ _ _ _ _ _ _ _ _ _ _ _ h]

@[qedup.proof of := ConfigureNetworkStaticAllowlistRejectedIff]
theorem configure_network_static_allowlist_rejected_iff_ok :
    ConfigureNetworkStaticAllowlistRejectedIff := by
  intro s e g v sl eps status phase term cc obs jb hce cam tcm huap acm
  by_cases h : isUncertainStatus status
  · rcases h with rfl | rfl <;>
      cases term <;> cases phase <;>
      simp [exactRoute5, classify_crash_dispatch_route,
        matches_reclaim_target, classify_reclaim_target]
  · simp [exactRoute5, unfold_route_non_uncertain _ _ _ _ _ _ _ _ _ _ _ _ h]

@[qedup.proof of := ActivateVmCrashRouteExhaustive]
theorem activate_vm_crash_route_exhaustive_ok : ActivateVmCrashRouteExhaustive := by
  intro s e g v status phase term cc obs jb hce cam tcm huap acm
  by_cases h : isUncertainStatus status
  · rcases h with rfl | rfl <;>
      cases term <;> cases phase <;>
      simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
        matches_reclaim_target, classify_reclaim_target]
    all_goals
      cases obs <;> cases acm <;> cases jb with
      | none => simp
      | some b => cases b <;> simp
  · simp [exactRoute5, h, unfold_route_non_uncertain _ _ _ _ _ _ _ _ _ _ _ _ h]

@[qedup.proof of := FreezeVmCrashRouteExhaustive]
theorem freeze_vm_crash_route_exhaustive_ok : FreezeVmCrashRouteExhaustive := by
  intro s e g v status phase term cc obs jb hce cam tcm huap acm
  by_cases h : isUncertainStatus status
  · rcases h with rfl | rfl <;>
      cases term <;> cases phase <;>
      simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
        matches_reclaim_target, classify_reclaim_target]
  · simp [exactRoute5, h, unfold_route_non_uncertain _ _ _ _ _ _ _ _ _ _ _ _ h]

@[qedup.proof of := ApplyFilePolicyCrashRouteExhaustive]
theorem apply_file_policy_crash_route_exhaustive_ok : ApplyFilePolicyCrashRouteExhaustive := by
  intro s e g ws fp status phase term cc obs jb hce cam tcm huap acm
  by_cases h : isUncertainStatus status
  · rcases h with rfl | rfl <;>
      cases term <;> cases phase <;>
      simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
        matches_reclaim_target, classify_reclaim_target]
  · simp [exactRoute5, h, unfold_route_non_uncertain _ _ _ _ _ _ _ _ _ _ _ _ h]

@[qedup.proof of := SealSnapshotCrashRouteExhaustive]
theorem seal_snapshot_crash_route_exhaustive_ok : SealSnapshotCrashRouteExhaustive := by
  intro s e g v ws snap m status phase term cc obs jb hce cam tcm huap acm
  by_cases h : isUncertainStatus status
  · rcases h with rfl | rfl <;>
      cases term <;> cases phase <;>
      simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
        matches_reclaim_target, classify_reclaim_target]
  · simp [exactRoute5, h, unfold_route_non_uncertain _ _ _ _ _ _ _ _ _ _ _ _ h]

@[qedup.proof of := CommitSnapshotCrashRouteExhaustive]
theorem commit_snapshot_crash_route_exhaustive_ok : CommitSnapshotCrashRouteExhaustive := by
  intro s e g snap m status phase term cc obs jb hce cam tcm huap acm
  by_cases h : isUncertainStatus status
  · rcases h with rfl | rfl <;>
      cases term <;> cases phase <;>
      simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
        matches_reclaim_target, classify_reclaim_target]
  · simp [exactRoute5, h, unfold_route_non_uncertain _ _ _ _ _ _ _ _ _ _ _ _ h]

@[qedup.proof of := StopVmCrashRouteExhaustive]
theorem stop_vm_crash_route_exhaustive_ok : StopVmCrashRouteExhaustive := by
  intro s e g v status phase term cc obs jb hce cam tcm huap acm
  by_cases h : isUncertainStatus status
  · cases term <;> cases phase
    case false.Pausing =>
      cases obs
      · rw [stop_vm_pausing_unobs_eq s e g v status cc jb hce cam tcm huap acm h]
        cases cc with
        | none => simp [exactRoute5, h]
        | some c => cases c <;> cases hce <;> cases cam <;> simp [exactRoute5, h]
      · rcases h with rfl | rfl <;>
          cases jb with
          | none =>
            simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
              matches_reclaim_target, classify_reclaim_target]
          | some b =>
            cases b <;>
              simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
                matches_reclaim_target, classify_reclaim_target]
    case true.Revoking =>
      rcases h with rfl | rfl <;>
        cases obs <;> cases jb with
        | none =>
          simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
            matches_reclaim_target, classify_reclaim_target]
        | some b =>
          cases b <;>
            simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
              matches_reclaim_target, classify_reclaim_target]
    all_goals
      rcases h with rfl | rfl <;>
        cases jb with
        | none =>
          simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
            matches_reclaim_target, classify_reclaim_target]
        | some b =>
          cases b <;>
            simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
              matches_reclaim_target, classify_reclaim_target]
  · simp [exactRoute5, h, unfold_route_non_uncertain _ _ _ _ _ _ _ _ _ _ _ _ h]

@[qedup.proof of := AbortPrepareCrashRouteExhaustive]
theorem abort_prepare_crash_route_exhaustive_ok : AbortPrepareCrashRouteExhaustive := by
  intro s e g v sl status phase term cc obs jb hce cam tcm huap acm
  by_cases h : isUncertainStatus status
  · rcases h with rfl | rfl <;>
      cases term <;> cases phase <;>
      simp [exactRoute5, isUncertainStatus, classify_crash_dispatch_route,
        matches_reclaim_target, classify_reclaim_target]
    all_goals
      cases jb with
      | none => simp
      | some b => cases b <;> cases obs <;> cases huap <;> simp
  · simp [exactRoute5, h, unfold_route_non_uncertain _ _ _ _ _ _ _ _ _ _ _ _ h]

private theorem cleanup_invalid_eq
    (cmd : Command) (status : Option EffectStatus) (phase : Phase) (term : Bool)
    (cc : Option CaptureCommit) (obs : Bool) (jb : Option Bool)
    (hce cam tcm huap acm : Bool) (h : isUncertainStatus status)
    (hcl : (∃ s g v, cmd = Command.CleanupVm s g v) ∨ (∃ s g sl, cmd = Command.CleanupSlot s g sl))
    (hnt : ¬(term = true ∧ (phase = Phase.Revoking ∨ phase = Phase.Destroyed)))
    (hnp : ¬(term = false ∧ phase = Phase.Paused)) :
    classify_crash_dispatch_route cmd status phase term cc obs jb hce cam tcm huap acm =
      ok CrashDispatchRoute.RejectInvalid := by
  rcases hcl with ⟨s, g, v, rfl⟩ | ⟨s, g, sl, rfl⟩ <;>
    cases term <;> cases phase <;>
    try (simp_all; done)
  all_goals
    rcases h with rfl | rfl <;>
      cases jb with
      | none => simp [classify_crash_dispatch_route, matches_reclaim_target, classify_reclaim_target]
      | some b =>
        cases b <;>
          simp [classify_crash_dispatch_route, matches_reclaim_target, classify_reclaim_target]

private theorem cleanup_obs_eq
    (cmd : Command) (status : Option EffectStatus) (phase : Phase) (term : Bool)
    (cc : Option CaptureCommit) (jb : Option Bool) (hce cam tcm huap acm : Bool)
    (h : isUncertainStatus status)
    (hcl : (∃ s g v, cmd = Command.CleanupVm s g v) ∨ (∃ s g sl, cmd = Command.CleanupSlot s g sl))
    (hvalid : (term = true ∧ (phase = Phase.Revoking ∨ phase = Phase.Destroyed)) ∨
              (term = false ∧ phase = Phase.Paused)) :
    classify_crash_dispatch_route cmd status phase term cc true jb hce cam tcm huap acm =
      ok CrashDispatchRoute.ObserveOnly := by
  rcases hcl with ⟨s, g, v, rfl⟩ | ⟨s, g, sl, rfl⟩ <;>
    rcases hvalid with ⟨rfl, rfl | rfl⟩ | ⟨rfl, rfl⟩ <;>
    rcases h with rfl | rfl <;>
    cases jb with
    | none => simp [classify_crash_dispatch_route, matches_reclaim_target, classify_reclaim_target]
    | some b =>
      cases b <;>
        simp [classify_crash_dispatch_route, matches_reclaim_target, classify_reclaim_target]

@[qedup.proof of := CleanupVmAndSlotCrashRouteExhaustive]
theorem cleanup_vm_and_slot_crash_route_exhaustive_ok : CleanupVmAndSlotCrashRouteExhaustive := by
  intro cmd status phase term cc obs jb hce cam tcm huap acm hcmd
  by_cases h : isUncertainStatus status
  · by_cases hvalid :
        (term = true ∧ (phase = Phase.Revoking ∨ phase = Phase.Destroyed)) ∨
        (term = false ∧ phase = Phase.Paused)
    · cases obs
      · rcases hvalid with ⟨rfl, hp⟩ | ⟨rfl, rfl⟩
        · rw [cleanup_terminal_unobs_eq cmd status phase cc jb hce cam tcm huap acm h hp hcmd]
          cases tcm <;> simp [exactRoute5, h, hp]
        · rw [cleanup_paused_unobs_eq cmd status cc jb hce cam tcm huap acm h hcmd]
          cases cc with
          | none => simp [exactRoute5, h]
          | some c => cases c <;> cases hce <;> cases cam <;> simp [exactRoute5, h]
      · rw [cleanup_obs_eq cmd status phase term cc jb hce cam tcm huap acm h hcmd hvalid]
        simp [exactRoute5, h, hvalid]
    · have hnt : ¬(term = true ∧ (phase = Phase.Revoking ∨ phase = Phase.Destroyed)) :=
        fun x => hvalid (Or.inl x)
      have hnp : ¬(term = false ∧ phase = Phase.Paused) :=
        fun x => hvalid (Or.inr x)
      rw [cleanup_invalid_eq cmd status phase term cc obs jb hce cam tcm huap acm h hcmd hnt hnp]
      simp [exactRoute5, hnt, hnp]
  · simp [exactRoute5, h, unfold_route_non_uncertain _ _ _ _ _ _ _ _ _ _ _ _ h]

@[qedup.proof of := NoUnsafeRedispatch]
theorem no_unsafe_redispatch_ok : NoUnsafeRedispatch := by
  intro cmd status phase term cc obs jb hce cam tcm huap acm hcmd
  rcases hcmd with ⟨s, e, g, v, rfl⟩ | ⟨s, e, g, v, ws, snap, m, rfl⟩ |
      ⟨s, e, g, snap, m, rfl⟩ | ⟨⟨s, e, g, v, rfl⟩, hcc, _⟩
  · exact fun heq => (freeze_vm_crash_route_exhaustive_ok s e g v status phase term cc obs jb hce
      cam tcm huap acm).2.1.mp heq
  · exact fun heq => (seal_snapshot_crash_route_exhaustive_ok s e g v ws snap m status phase term
      cc obs jb hce cam tcm huap acm).2.1.mp heq
  · exact fun heq => (commit_snapshot_crash_route_exhaustive_ok s e g snap m status phase term cc
      obs jb hce cam tcm huap acm).2.1.mp heq
  · exact fun heq => hcc ((stop_vm_crash_route_exhaustive_ok s e g v status phase term cc obs jb
      hce cam tcm huap acm).2.1.mp heq).2.2.2.2.1

@[qedup.proof of := DenyAllAndFilePolicyAlwaysObserveOnly]
theorem deny_all_and_file_policy_always_observe_only_ok :
    DenyAllAndFilePolicyAlwaysObserveOnly := by
  intro cmd status phase term cc obs jb hce cam tcm huap acm hcmd
  rcases hcmd with ⟨s, e, g, v, sl, rfl⟩ | ⟨s, e, g, ws, fp, rfl⟩
  · have hex := configure_network_deny_all_crash_route_exhaustive_ok s e g v sl status phase term
      cc obs jb hce cam tcm huap acm
    by_cases h : isUncertainStatus status ∧
        ((term = false ∧ phase = Phase.Starting) ∨ (term = true ∧ phase = Phase.Revoking))
    · exact Or.inl (hex.1.mpr h)
    · exact Or.inr (hex.2.2.2.2.mpr ⟨h, not_false, not_false, not_false⟩)
  · have hex := apply_file_policy_crash_route_exhaustive_ok s e g ws fp status phase term cc obs
      jb hce cam tcm huap acm
    by_cases h : isUncertainStatus status ∧
        ((term = false ∧ phase = Phase.Starting) ∨ (term = true ∧ phase = Phase.Revoking))
    · exact Or.inl (hex.1.mpr h)
    · exact Or.inr (hex.2.2.2.2.mpr ⟨h, not_false, not_false, not_false⟩)

@[qedup.proof of := TerminalStartupNeverResumedOrReclaimed]
theorem terminal_startup_never_resumed_or_reclaimed_ok :
    TerminalStartupNeverResumedOrReclaimed := by
  intro cmd status cc obs jb hce cam tcm huap acm hcmd
  rcases hcmd with ⟨s, e, rfl⟩ | ⟨s, e, g, v, sl, src, rfl⟩ | ⟨s, e, g, v, rfl⟩
  · have hex := open_fence_crash_route_exhaustive_ok s e status Phase.Revoking true cc obs jb hce
      cam tcm huap acm
    exact ⟨fun h => Bool.false_ne_true (hex.2.1.mp h).2.1.symm,
      fun h => hex.2.2.1.mp h, fun h => hex.2.2.2.1.mp h⟩
  · have hex := prepare_vm_crash_route_exhaustive_ok s e g v sl src status Phase.Revoking true cc
      obs jb hce cam tcm huap acm
    exact ⟨fun h => hex.2.1.mp h,
      fun h => Bool.false_ne_true (hex.2.2.1.mp h).2.1.symm, fun h => hex.2.2.2.1.mp h⟩
  · have hex := activate_vm_crash_route_exhaustive_ok s e g v status Phase.Revoking true cc obs jb
      hce cam tcm huap acm
    exact ⟨fun h => Bool.false_ne_true (hex.2.1.mp h).2.1.symm,
      fun h => hex.2.2.1.mp h, fun h => hex.2.2.2.1.mp h⟩

@[qedup.proof of := PostCommitAndTerminalCleanupExact]
theorem post_commit_and_terminal_cleanup_exact_ok : PostCommitAndTerminalCleanupExact := by
  intro cmd status phase term cc jb hce cam tcm huap acm hcmd
  by_cases h : isUncertainStatus status
  · rcases hcmd with ⟨s, e, g, v, rfl, rfl, rfl, rfl⟩ | ⟨hcl, hph⟩
    · rw [stop_vm_pausing_unobs_eq s e g v status (some CaptureCommit.Registered) jb hce cam tcm
        huap acm h, post_commit_stop_eq s e g v status hce cam tcm h]
      cases hce <;> cases cam <;> simp
    · rcases hph with ⟨rfl, hp⟩ | ⟨rfl, rfl⟩
      · rw [cleanup_terminal_unobs_eq cmd status phase cc jb hce cam tcm huap acm h hp hcl,
          terminal_cleanup_eq cmd status phase cc hce cam tcm h hp hcl]
        cases tcm <;> simp
      · rw [cleanup_paused_unobs_eq cmd status cc jb hce cam tcm huap acm h hcl,
          post_commit_cleanup_eq cmd status cc hce cam tcm h hcl]
        cases cc with
        | none => simp
        | some c => cases c <;> cases hce <;> cases cam <;> simp
  · have hleg_rej : reconcile_dispatched_post_commit_action cmd status phase term cc hce cam tcm =
        ok DispatchedRecoveryAction.Reject := by
      unfold reconcile_dispatched_post_commit_action
      cases status with
      | none => simp
      | some st => cases st <;> simp_all [isUncertainStatus]
    rcases hcmd with ⟨s, e, g, v, rfl, rfl, rfl, rfl⟩ | ⟨hcl, hph⟩
    · rw [unfold_route_non_uncertain (Command.StopVm s e g v) status Phase.Pausing false
        (some CaptureCommit.Registered) false jb hce cam tcm huap acm h, hleg_rej]
      simp
    · rw [unfold_route_non_uncertain cmd status phase term cc false jb hce cam tcm huap acm h,
        hleg_rej]
      simp

private theorem progress_of_exact5 {obs : Bool} {r : Result CrashDispatchRoute}
    {o_prop res comp abort : Prop}
    (hex : exactRoute5 r o_prop res comp abort)
    (h : (obs = true ∧ o_prop) ∨ res ∨ comp ∨ abort) : isProgressRoute obs r := by
  rcases h with ⟨hobs, ho⟩ | hr | hc | ha
  · exact Or.inl ⟨hobs, hex.1.mpr ho⟩
  · exact Or.inr (Or.inl (hex.2.1.mpr hr))
  · exact Or.inr (Or.inr (Or.inl (hex.2.2.1.mpr hc)))
  · exact Or.inr (Or.inr (Or.inr (hex.2.2.2.1.mpr ha)))

@[qedup.proof of := StartupCommandsCrashProgress]
theorem startup_commands_crash_progress_ok : StartupCommandsCrashProgress := by
  intro cmd status phase term cc obs jb hce cam tcm huap acm hcmd hlegal
  rcases hlegal with ⟨hunc, hph, hact⟩
  rcases hcmd with ⟨s, e, rfl⟩ | ⟨s, e, g, v, sl, src, rfl⟩ |
      ⟨s, e, g, v, sl, np, rfl⟩ | ⟨s, e, g, ws, fp, rfl⟩ | ⟨s, e, g, v, rfl⟩
  · refine progress_of_exact5
      (open_fence_crash_route_exhaustive_ok s e status phase term cc obs jb hce cam tcm huap acm) ?_
    cases obs
    · rcases hact with ⟨ht, hp, hjb⟩
      exact Or.inr (Or.inl ⟨hunc, ht, hp, rfl, hjb⟩)
    · rcases hph with ⟨ht, hp⟩ | ⟨ht, hp⟩
      · exact Or.inl ⟨rfl, hunc, Or.inl ⟨ht, hp, rfl⟩⟩
      · exact Or.inl ⟨rfl, hunc, Or.inr ⟨ht, hp⟩⟩
  · refine progress_of_exact5
      (prepare_vm_crash_route_exhaustive_ok s e g v sl src status phase term cc obs jb hce cam tcm
        huap acm) ?_
    cases obs
    · rcases hact with ⟨ht, hp, hjb⟩
      exact Or.inr (Or.inr (Or.inl ⟨hunc, ht, hp, rfl, hjb⟩))
    · rcases hph with ⟨ht, hp⟩ | ⟨ht, hp⟩
      · exact Or.inl ⟨rfl, hunc, Or.inl ⟨ht, hp, rfl⟩⟩
      · exact Or.inl ⟨rfl, hunc, Or.inr ⟨ht, hp⟩⟩
  · cases np with
    | DenyAll =>
      cases obs
      · exact False.elim hact
      · exact progress_of_exact5
          (configure_network_deny_all_crash_route_exhaustive_ok s e g v sl status phase term cc
            true jb hce cam tcm huap acm) (Or.inl ⟨rfl, hunc, hph⟩)
    | Ipv4 ia ao do_ =>
      refine progress_of_exact5
        (configure_network_ipv4_crash_route_exhaustive_ok s e g v sl ia ao do_ status phase term cc
          obs jb hce cam tcm huap acm) ?_
      cases obs
      · rcases hact with ⟨ht, hp, hjb⟩
        exact Or.inr (Or.inr (Or.inl ⟨hunc, ht, hp, rfl, hjb⟩))
      · rcases hph with ⟨ht, hp⟩ | ⟨ht, hp⟩
        · exact Or.inl ⟨rfl, hunc, Or.inl ⟨ht, hp, rfl⟩⟩
        · exact Or.inl ⟨rfl, hunc, Or.inr ⟨ht, hp⟩⟩
    | StaticAllowlist _ => exact False.elim hph
  · cases obs
    · exact False.elim hact
    · exact progress_of_exact5
        (apply_file_policy_crash_route_exhaustive_ok s e g ws fp status phase term cc true jb hce
          cam tcm huap acm) (Or.inl ⟨rfl, hunc, hph⟩)
  · refine progress_of_exact5
      (activate_vm_crash_route_exhaustive_ok s e g v status phase term cc obs jb hce cam tcm huap
        acm) ?_
    cases obs
    · rcases hact with ⟨ht, hbranch⟩
      exact Or.inr (Or.inl ⟨hunc, ht, rfl, hbranch⟩)
    · rcases hph with ⟨ht, hp⟩ | ⟨ht, hp⟩
      · exact Or.inl ⟨rfl, hunc, Or.inl ⟨ht, hp, rfl⟩⟩
      · exact Or.inl ⟨rfl, hunc, Or.inr ⟨ht, hp⟩⟩

@[qedup.proof of := PauseAndTerminalCommandsCrashProgress]
theorem pause_and_terminal_commands_crash_progress_ok : PauseAndTerminalCommandsCrashProgress := by
  intro cmd status phase term cc obs jb hce cam tcm huap acm hcmd hlegal
  rcases hlegal with ⟨hunc, hph, hact⟩
  rcases hcmd with ⟨s, e, rfl⟩ | ⟨s, e, g, v, rfl⟩ | ⟨s, e, g, v, ws, snap, m, rfl⟩ |
      ⟨s, e, g, snap, m, rfl⟩ | ⟨s, e, g, v, rfl⟩ | ⟨s, e, g, v, sl, rfl⟩ |
      ⟨s, g, v, rfl⟩ | ⟨s, g, sl, rfl⟩
  · refine progress_of_exact5
      (terminal_fence_crash_route_exhaustive_ok s e status phase term cc obs jb hce cam tcm huap
        acm) ?_
    cases obs
    · rcases hact with ⟨ht, hp, hjb⟩
      exact Or.inr (Or.inr (Or.inr ⟨hunc, ht, hp, rfl, hjb⟩))
    · rcases hph with ⟨ht, hp⟩
      exact Or.inl ⟨rfl, hunc, ht, hp, rfl⟩
  · cases obs
    · exact False.elim hact
    · exact progress_of_exact5
        (freeze_vm_crash_route_exhaustive_ok s e g v status phase term cc true jb hce cam tcm huap
          acm) (Or.inl ⟨rfl, hunc, hph⟩)
  · cases obs
    · exact False.elim hact
    · exact progress_of_exact5
        (seal_snapshot_crash_route_exhaustive_ok s e g v ws snap m status phase term cc true jb hce
          cam tcm huap acm) (Or.inl ⟨rfl, hunc, hph⟩)
  · cases obs
    · exact False.elim hact
    · exact progress_of_exact5
        (commit_snapshot_crash_route_exhaustive_ok s e g snap m status phase term cc true jb hce cam
          tcm huap acm) (Or.inl ⟨rfl, hunc, hph⟩)
  · refine progress_of_exact5
      (stop_vm_crash_route_exhaustive_ok s e g v status phase term cc obs jb hce cam tcm huap
        acm) ?_
    cases obs
    · rcases hact with ⟨ht, hp, hjb⟩ | ⟨ht, hp, hcc, hhce, hcam⟩
      · exact Or.inr (Or.inr (Or.inr ⟨hunc, ht, hp, rfl, hjb⟩))
      · exact Or.inr (Or.inl ⟨hunc, ht, hp, rfl, hcc, hhce, hcam⟩)
    · rcases hph with ⟨ht, hp⟩ | ⟨ht, hp⟩
      · exact Or.inl ⟨rfl, hunc, Or.inl ⟨ht, hp, rfl⟩⟩
      · exact Or.inl ⟨rfl, hunc, Or.inr ⟨ht, hp, Or.inl rfl⟩⟩
  · refine progress_of_exact5
      (abort_prepare_crash_route_exhaustive_ok s e g v sl status phase term cc obs jb hce cam tcm
        huap acm) ?_
    cases obs
    · rcases hact with ⟨ht, hp, hjb, hhuap⟩
      exact Or.inr (Or.inr (Or.inr ⟨hunc, ht, hp, hjb, rfl, hhuap⟩))
    · rcases hph with ⟨ht, hp⟩
      exact Or.inl ⟨rfl, hunc, ht, hp, hact, Or.inl rfl⟩
  · refine progress_of_exact5
      (cleanup_vm_and_slot_crash_route_exhaustive_ok (Command.CleanupVm s g v) status phase term cc
        obs jb hce cam tcm huap acm (Or.inl ⟨s, g, v, rfl⟩)) ?_
    cases obs
    · rcases hact with ⟨ht, hp, htcm⟩ | ⟨ht, hp, hcc, hhce, hcam⟩
      · exact Or.inr (Or.inr (Or.inr ⟨hunc, ⟨ht, hp⟩, rfl, htcm⟩))
      · exact Or.inr (Or.inl ⟨hunc, ⟨ht, hp⟩, rfl, hcc, hhce, hcam⟩)
    · exact Or.inl ⟨rfl, hunc, hph, rfl⟩
  · refine progress_of_exact5
      (cleanup_vm_and_slot_crash_route_exhaustive_ok (Command.CleanupSlot s g sl) status phase term
        cc obs jb hce cam tcm huap acm (Or.inr ⟨s, g, sl, rfl⟩)) ?_
    cases obs
    · rcases hact with ⟨ht, hp, htcm⟩ | ⟨ht, hp, hcc, hhce, hcam⟩
      · exact Or.inr (Or.inr (Or.inr ⟨hunc, ⟨ht, hp⟩, rfl, htcm⟩))
      · exact Or.inr (Or.inl ⟨hunc, ⟨ht, hp⟩, rfl, hcc, hhce, hcam⟩)
    · exact Or.inl ⟨rfl, hunc, hph, rfl⟩

@[qedup.proof of := All12CommandsCrashProgress]
theorem all12_commands_crash_progress_ok : All12CommandsCrashProgress := by
  intro cmd status phase term cc obs jb hce cam tcm huap acm hlegal
  cases cmd with
  | InstallFence s e b =>
    cases b
    · exact startup_commands_crash_progress_ok _ status phase term cc obs jb hce cam tcm huap acm
        (Or.inl ⟨s, e, rfl⟩) hlegal
    · exact pause_and_terminal_commands_crash_progress_ok _ status phase term cc obs jb hce cam tcm
        huap acm (Or.inl ⟨s, e, rfl⟩) hlegal
  | PrepareVm s e g v sl src =>
    exact startup_commands_crash_progress_ok _ status phase term cc obs jb hce cam tcm huap acm
      (Or.inr (Or.inl ⟨s, e, g, v, sl, src, rfl⟩)) hlegal
  | ConfigureNetwork s e g v sl np =>
    exact startup_commands_crash_progress_ok _ status phase term cc obs jb hce cam tcm huap acm
      (Or.inr (Or.inr (Or.inl ⟨s, e, g, v, sl, np, rfl⟩))) hlegal
  | ApplyFilePolicy s e g ws fp =>
    exact startup_commands_crash_progress_ok _ status phase term cc obs jb hce cam tcm huap acm
      (Or.inr (Or.inr (Or.inr (Or.inl ⟨s, e, g, ws, fp, rfl⟩)))) hlegal
  | ActivateVm s e g v =>
    exact startup_commands_crash_progress_ok _ status phase term cc obs jb hce cam tcm huap acm
      (Or.inr (Or.inr (Or.inr (Or.inr ⟨s, e, g, v, rfl⟩)))) hlegal
  | FreezeVm s e g v =>
    exact pause_and_terminal_commands_crash_progress_ok _ status phase term cc obs jb hce cam tcm
      huap acm (Or.inr (Or.inl ⟨s, e, g, v, rfl⟩)) hlegal
  | SealSnapshot s e g v ws snap m =>
    exact pause_and_terminal_commands_crash_progress_ok _ status phase term cc obs jb hce cam tcm
      huap acm (Or.inr (Or.inr (Or.inl ⟨s, e, g, v, ws, snap, m, rfl⟩))) hlegal
  | CommitSnapshot s e g snap m =>
    exact pause_and_terminal_commands_crash_progress_ok _ status phase term cc obs jb hce cam tcm
      huap acm (Or.inr (Or.inr (Or.inr (Or.inl ⟨s, e, g, snap, m, rfl⟩)))) hlegal
  | StopVm s e g v =>
    exact pause_and_terminal_commands_crash_progress_ok _ status phase term cc obs jb hce cam tcm
      huap acm (Or.inr (Or.inr (Or.inr (Or.inr (Or.inl ⟨s, e, g, v, rfl⟩))))) hlegal
  | AbortPrepare s e g v sl =>
    exact pause_and_terminal_commands_crash_progress_ok _ status phase term cc obs jb hce cam tcm
      huap acm (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inl ⟨s, e, g, v, sl, rfl⟩)))))) hlegal
  | CleanupVm s g v =>
    exact pause_and_terminal_commands_crash_progress_ok _ status phase term cc obs jb hce cam tcm
      huap acm
      (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inl ⟨s, g, v, rfl⟩))))))) hlegal
  | CleanupSlot s g sl =>
    exact pause_and_terminal_commands_crash_progress_ok _ status phase term cc obs jb hce cam tcm
      huap acm
      (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr ⟨s, g, sl, rfl⟩))))))) hlegal

end Proofs.Units.ControllerService.CrashDispatch
