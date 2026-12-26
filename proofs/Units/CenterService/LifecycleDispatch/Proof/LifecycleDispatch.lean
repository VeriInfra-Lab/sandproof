import Qedup
import Aeneas
import Proofs.Units.CenterService.LifecycleDispatch.Contract

namespace Proofs.Units.CenterService.LifecycleDispatch

open Aeneas Aeneas.Std Result
open Extracted.SandproofCenterService
open Extracted.SandproofCenterService.lifecycle_policy

@[qedup.proof of := DecideRenewalCheckpointRouteExact]
theorem decide_renewal_checkpoint_route_exact_ok :
    DecideRenewalCheckpointRouteExact := by
  intro is_renew matching_unfenced_routes checkpoint_is_fenced
  refine ⟨?_, ?_, ?_⟩
  · constructor
    · intro hOrd
      unfold decide_renewal_checkpoint_route at hOrd
      cases is_renew
      · exact Or.inl rfl
      · simp only [↓reduceIte] at hOrd
        by_cases hGe : matching_unfenced_routes >= 2#u64
        · simp [hGe] at hOrd
        · rw [if_neg hGe] at hOrd
          by_cases hEq : matching_unfenced_routes = 1#u64
          · simp [hEq] at hOrd
          · rw [if_neg hEq] at hOrd
            cases checkpoint_is_fenced
            · exact Or.inr ⟨by scalar_tac, rfl⟩
            · simp at hOrd
    · rintro (hNotRenew | ⟨hZero, hUnfenced⟩)
      · subst hNotRenew
        simp [decide_renewal_checkpoint_route]
      · cases is_renew
        · simp [decide_renewal_checkpoint_route]
        · subst hUnfenced
          have hNotGe : ¬(matching_unfenced_routes >= 2#u64) := by scalar_tac
          have hNotOne : ¬(matching_unfenced_routes = 1#u64) := by scalar_tac
          simp [decide_renewal_checkpoint_route, hNotGe, hNotOne]
  · constructor
    · intro hSel
      unfold decide_renewal_checkpoint_route at hSel
      cases is_renew
      · simp at hSel
      · simp only [↓reduceIte] at hSel
        by_cases hGe : matching_unfenced_routes >= 2#u64
        · simp [hGe] at hSel
        · rw [if_neg hGe] at hSel
          by_cases hEq : matching_unfenced_routes = 1#u64
          · exact ⟨rfl, by scalar_tac⟩
          · rw [if_neg hEq] at hSel
            cases checkpoint_is_fenced <;> simp at hSel
    · rintro ⟨hRenew, hOne⟩
      subst hRenew
      have hNotGe : ¬(matching_unfenced_routes >= 2#u64) := by scalar_tac
      have hEq : matching_unfenced_routes = 1#u64 := by scalar_tac
      simp [decide_renewal_checkpoint_route, hEq]
  · constructor
    · intro hPend
      unfold decide_renewal_checkpoint_route at hPend
      cases is_renew
      · simp at hPend
      · simp only [↓reduceIte] at hPend
        by_cases hGe : matching_unfenced_routes >= 2#u64
        · exact ⟨rfl, Or.inl (by scalar_tac)⟩
        · rw [if_neg hGe] at hPend
          by_cases hEq : matching_unfenced_routes = 1#u64
          · simp [hEq] at hPend
          · rw [if_neg hEq] at hPend
            cases checkpoint_is_fenced
            · simp at hPend
            · exact ⟨rfl, Or.inr ⟨by scalar_tac, rfl⟩⟩
    · rintro ⟨hRenew, hCond⟩
      subst hRenew
      unfold decide_renewal_checkpoint_route
      simp only [↓reduceIte]
      rcases hCond with hGe | ⟨hZero, hFenced⟩
      · have hGe' : matching_unfenced_routes >= 2#u64 := by scalar_tac
        simp [hGe']
      · subst hFenced
        have hNotGe : ¬(matching_unfenced_routes >= 2#u64) := by scalar_tac
        have hNotOne : ¬(matching_unfenced_routes = 1#u64) := by scalar_tac
        simp [hNotGe, hNotOne]

@[qedup.proof of := DecideCreateObservationReadinessFailClosed]
theorem decide_create_observation_readiness_fail_closed_ok :
    DecideCreateObservationReadinessFailClosed := by
  intro before_ms after_ms deadline_ok matches_request matches_current readiness
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro hLt
    have hLt' : after_ms < before_ms := by scalar_tac
    simp [decide_create_observation_readiness, hLt']
  · intro hLe hDead
    subst hDead
    have hNotLt : ¬(after_ms < before_ms) := by scalar_tac
    simp [decide_create_observation_readiness, hNotLt]
  · intro hLe hDead hMis
    subst hDead
    have hNotLt : ¬(after_ms < before_ms) := by scalar_tac
    rcases hMis with hReq | hCur
    · subst hReq
      simp [decide_create_observation_readiness, hNotLt]
    · subst hCur
      cases matches_request <;> simp [decide_create_observation_readiness, hNotLt]
  · constructor
    · intro hProc
      unfold decide_create_observation_readiness at hProc
      by_cases hLt : after_ms < before_ms
      · simp [hLt] at hProc
      · rw [if_neg hLt] at hProc
        cases deadline_ok
        · simp at hProc
        · cases matches_request
          · simp at hProc
          · cases matches_current
            · simp at hProc
            · cases readiness <;> simp at hProc
              exact ⟨by scalar_tac, rfl, rfl, rfl, rfl⟩
    · rintro ⟨hLe, hDead, hReq, hCur, hObs⟩
      subst hDead hReq hCur hObs
      have hNotLt : ¬(after_ms < before_ms) := by scalar_tac
      simp [decide_create_observation_readiness, hNotLt]
  · constructor
    · intro hRef
      unfold decide_create_observation_readiness at hRef
      by_cases hLt : after_ms < before_ms
      · simp [hLt] at hRef
      · rw [if_neg hLt] at hRef
        cases deadline_ok
        · simp at hRef
        · cases matches_request
          · simp at hRef
          · cases matches_current
            · simp at hRef
            · cases readiness <;> simp at hRef
              exact ⟨by scalar_tac, rfl, rfl, rfl, rfl⟩
    · rintro ⟨hLe, hDead, hReq, hCur, hRef⟩
      subst hDead hReq hCur hRef
      have hNotLt : ¬(after_ms < before_ms) := by scalar_tac
      simp [decide_create_observation_readiness, hNotLt]
  · intro hNonRef hEq
    unfold decide_create_observation_readiness at hEq
    by_cases hLt : after_ms < before_ms
    · simp [hLt] at hEq
    · rw [if_neg hLt] at hEq
      cases deadline_ok
      · simp at hEq
      · cases matches_request
        · simp at hEq
        · cases matches_current
          · simp at hEq
          · rcases hNonRef with rfl | rfl | rfl | rfl | rfl <;> simp at hEq
  · constructor
    · intro hFail
      unfold decide_create_observation_readiness at hFail
      by_cases hLt : after_ms < before_ms
      · scalar_tac
      · rw [if_neg hLt] at hFail
        cases deadline_ok
        · simp at hFail
        · cases matches_request <;> cases matches_current <;> cases readiness <;> simp at hFail
    · intro hLt
      have hLt' : after_ms < before_ms := by scalar_tac
      simp [decide_create_observation_readiness, hLt']
  · constructor
    · intro hTo
      unfold decide_create_observation_readiness at hTo
      by_cases hLt : after_ms < before_ms
      · simp [hLt] at hTo
      · rw [if_neg hLt] at hTo
        cases deadline_ok
        · exact ⟨by scalar_tac, rfl⟩
        · cases matches_request <;> cases matches_current <;> cases readiness <;> simp at hTo
    · rintro ⟨hLe, hDead⟩
      subst hDead
      have hNotLt : ¬(after_ms < before_ms) := by scalar_tac
      simp [decide_create_observation_readiness, hNotLt]
  · constructor
    · intro hSup
      unfold decide_create_observation_readiness at hSup
      by_cases hLt : after_ms < before_ms
      · simp [hLt] at hSup
      · rw [if_neg hLt] at hSup
        cases deadline_ok
        · simp at hSup
        · cases matches_request
          · exact ⟨by scalar_tac, rfl, Or.inl rfl⟩
          · cases matches_current
            · exact ⟨by scalar_tac, rfl, Or.inr rfl⟩
            · cases readiness <;> simp at hSup
    · rintro ⟨hLe, hDead, hMis⟩
      subst hDead
      have hNotLt : ¬(after_ms < before_ms) := by scalar_tac
      rcases hMis with hReq | hCur
      · subst hReq; simp [decide_create_observation_readiness, hNotLt]
      · subst hCur; cases matches_request <;> simp [decide_create_observation_readiness, hNotLt]
  · constructor
    · intro hPend
      unfold decide_create_observation_readiness at hPend
      by_cases hLt : after_ms < before_ms
      · simp [hLt] at hPend
      · rw [if_neg hLt] at hPend
        cases deadline_ok
        · simp at hPend
        · cases matches_request
          · simp at hPend
          · cases matches_current
            · simp at hPend
            · cases readiness <;> simp at hPend
              exact ⟨by scalar_tac, rfl, rfl, rfl, rfl⟩
    · rintro ⟨hLe, hDead, hReq, hCur, hPend⟩
      subst hDead hReq hCur hPend
      have hNotLt : ¬(after_ms < before_ms) := by scalar_tac
      simp [decide_create_observation_readiness, hNotLt]
  · constructor
    · intro hBusy
      unfold decide_create_observation_readiness at hBusy
      by_cases hLt : after_ms < before_ms
      · simp [hLt] at hBusy
      · rw [if_neg hLt] at hBusy
        cases deadline_ok
        · simp at hBusy
        · cases matches_request
          · simp at hBusy
          · cases matches_current
            · simp at hBusy
            · cases readiness <;> simp at hBusy
              · exact ⟨by scalar_tac, rfl, rfl, rfl, Or.inl rfl⟩
              · exact ⟨by scalar_tac, rfl, rfl, rfl, Or.inr (Or.inl rfl)⟩
              · exact ⟨by scalar_tac, rfl, rfl, rfl, Or.inr (Or.inr rfl)⟩
    · rintro ⟨hLe, hDead, hReq, hCur, hKind⟩
      subst hDead hReq hCur
      have hNotLt : ¬(after_ms < before_ms) := by scalar_tac
      rcases hKind with rfl | rfl | rfl <;>
        simp [decide_create_observation_readiness, hNotLt]

@[qedup.proof of := DecideCreateObservationFinalizeIff]
theorem decide_create_observation_finalize_iff_ok :
    DecideCreateObservationFinalizeIff := by
  intro checkpoint_required checkpoint_snapshot_present checkpoint_route_matches
    checkpoint_deadline_ok policy_healthy after_ms end_at_ms
  refine ⟨?_, ?_, ?_, ?_, ?_⟩
  · constructor
    · intro hAcc
      unfold decide_create_observation_finalize at hAcc
      cases checkpoint_required
      · simp only [Bool.false_eq_true, ↓reduceIte] at hAcc
        cases policy_healthy
        · simp at hAcc
        · by_cases hExp : after_ms >= end_at_ms
          · simp [hExp] at hAcc
          · exact ⟨Or.inl rfl, rfl, by scalar_tac⟩
      · cases checkpoint_snapshot_present
        · simp at hAcc
        · cases checkpoint_route_matches
          · simp at hAcc
          · cases checkpoint_deadline_ok
            · simp at hAcc
            · cases policy_healthy
              · simp at hAcc
              · by_cases hExp : after_ms >= end_at_ms
                · simp [hExp] at hAcc
                · exact ⟨Or.inr ⟨rfl, rfl, rfl⟩, rfl, by scalar_tac⟩
    · rintro ⟨hCp, hPol, hLt⟩
      subst hPol
      have hNotExp : ¬(after_ms >= end_at_ms) := by scalar_tac
      rcases hCp with hNoCp | ⟨hSnap, hRoute, hDead⟩
      · subst hNoCp
        simp [decide_create_observation_finalize, hNotExp]
      · subst hSnap hRoute hDead
        cases checkpoint_required <;> simp [decide_create_observation_finalize, hNotExp]
  · intro hReq hBad
    subst hReq
    rcases hBad with hSnap | hRoute
    · subst hSnap
      simp [decide_create_observation_finalize]
    · subst hRoute
      cases checkpoint_snapshot_present <;> simp [decide_create_observation_finalize]
  · constructor
    · intro hSup
      unfold decide_create_observation_finalize at hSup
      cases checkpoint_required
      · cases policy_healthy
        · simp at hSup
        · by_cases hExp : after_ms >= end_at_ms <;> simp [hExp] at hSup
      · cases checkpoint_snapshot_present
        · exact ⟨rfl, Or.inl rfl⟩
        · cases checkpoint_route_matches
          · exact ⟨rfl, Or.inr rfl⟩
          · cases checkpoint_deadline_ok
            · simp at hSup
            · cases policy_healthy
              · simp at hSup
              · by_cases hExp : after_ms >= end_at_ms <;> simp [hExp] at hSup
    · rintro ⟨hReq, hBad⟩
      subst hReq
      rcases hBad with hSnap | hRoute
      · subst hSnap; simp [decide_create_observation_finalize]
      · subst hRoute; cases checkpoint_snapshot_present <;> simp [decide_create_observation_finalize]
  · constructor
    · intro hTo
      unfold decide_create_observation_finalize at hTo
      cases checkpoint_required
      · cases policy_healthy
        · simp at hTo
        · by_cases hExp : after_ms >= end_at_ms <;> simp [hExp] at hTo
      · cases checkpoint_snapshot_present
        · simp at hTo
        · cases checkpoint_route_matches
          · simp at hTo
          · cases checkpoint_deadline_ok
            · exact ⟨rfl, rfl, rfl, rfl⟩
            · cases policy_healthy
              · simp at hTo
              · by_cases hExp : after_ms >= end_at_ms <;> simp [hExp] at hTo
    · rintro ⟨hReq, hSnap, hRoute, hDead⟩
      subst hReq hSnap hRoute hDead
      simp [decide_create_observation_finalize]
  · constructor
    · intro hBusy
      unfold decide_create_observation_finalize at hBusy
      cases checkpoint_required
      · cases policy_healthy
        · exact ⟨Or.inl rfl, Or.inl rfl⟩
        · by_cases hExp : after_ms >= end_at_ms
          · exact ⟨Or.inl rfl, Or.inr (by scalar_tac)⟩
          · simp [hExp] at hBusy
      · cases checkpoint_snapshot_present
        · simp at hBusy
        · cases checkpoint_route_matches
          · simp at hBusy
          · cases checkpoint_deadline_ok
            · simp at hBusy
            · cases policy_healthy
              · exact ⟨Or.inr ⟨rfl, rfl, rfl⟩, Or.inl rfl⟩
              · by_cases hExp : after_ms >= end_at_ms
                · exact ⟨Or.inr ⟨rfl, rfl, rfl⟩, Or.inr (by scalar_tac)⟩
                · simp [hExp] at hBusy
    · rintro ⟨hCp, hFail⟩
      rcases hCp with hNoCp | ⟨hSnap, hRoute, hDead⟩
      · subst hNoCp
        rcases hFail with hPol | hExp
        · subst hPol; simp [decide_create_observation_finalize]
        · have hExp' : after_ms >= end_at_ms := by scalar_tac
          cases policy_healthy <;> simp [decide_create_observation_finalize, hExp']
      · subst hSnap hRoute hDead
        rcases hFail with hPol | hExp
        · subst hPol; cases checkpoint_required <;> simp [decide_create_observation_finalize]
        · have hExp' : after_ms >= end_at_ms := by scalar_tac
          cases checkpoint_required <;> cases policy_healthy <;>
            simp [decide_create_observation_finalize, hExp']

@[qedup.proof of := DecideUnloadAdmissionGuards]
theorem decide_unload_admission_guards_ok :
    DecideUnloadAdmissionGuards := by
  intro phase is_resumed freeze_branches
  constructor
  · constructor
    · intro hRej
      cases phase <;> cases is_resumed <;> cases freeze_branches <;>
        simp [decide_unload_admission] at hRej ⊢
    · rintro ⟨hNotCr, hNotRun⟩
      cases phase
      · exact False.elim (hNotCr rfl)
      · exact False.elim (hNotRun rfl)
      · simp [decide_unload_admission]
      · simp [decide_unload_admission]
  · intro hAdmit
    rcases hAdmit with hPh | hPh <;> subst hPh <;>
      simp [decide_unload_admission]

@[qedup.proof of := DecideUnloadRetryReplayAndBounds]
theorem decide_unload_retry_replay_and_bounds_ok :
    DecideUnloadRetryReplayAndBounds := by
  intro has_replay is_pending has_time_left observation_expired
  refine ⟨?_, ?_, ?_⟩
  · constructor
    · intro hRep
      cases has_replay
      · cases is_pending <;> cases has_time_left <;>
          simp [decide_unload_retry] at hRep
      · rfl
    · intro hRep
      subst hRep
      simp [decide_unload_retry]
  · constructor
    · intro hSleep
      cases has_replay <;> cases is_pending <;> cases has_time_left <;>
        simp [decide_unload_retry] at hSleep ⊢
    · rintro ⟨hNoRep, hPend, hLeft⟩
      subst hNoRep hPend hLeft
      simp [decide_unload_retry]
  · intro hNoRep hStop
    subst hNoRep
    rcases hStop with hNotPend | hNoLeft
    · subst hNotPend
      simp [decide_unload_retry]
    · subst hNoLeft
      cases is_pending <;> simp [decide_unload_retry]

@[qedup.proof of := DecideQueryProjectionRunningIff]
theorem decide_query_projection_running_iff_ok :
    DecideQueryProjectionRunningIff := by
  intro intent_matches phase now_ms end_at_ms
  constructor
  · intro hRun
    unfold decide_query_projection_running at hRun
    cases intent_matches
    · simp at hRun
    · cases phase <;> simp only [bind_tc_ok] at hRun
      · simp at hRun
      · by_cases hLt : now_ms < end_at_ms
        · exact ⟨rfl, rfl, by scalar_tac⟩
        · simp [hLt] at hRun
      · simp at hRun
      · simp at hRun
  · rintro ⟨hMatch, hPhase, hLt⟩
    subst hMatch hPhase
    have hLt' : now_ms < end_at_ms := by scalar_tac
    simp [decide_query_projection_running, hLt']

@[qedup.proof of := DecideLifecycleBackgroundPendingIff]
theorem decide_lifecycle_background_pending_iff_ok :
    DecideLifecycleBackgroundPendingIff := by
  intro lock_ok batch_ok pending_count
  constructor
  · intro hPend
    unfold decide_lifecycle_background_pending at hPend
    cases lock_ok
    · simp at hPend
    · cases batch_ok
      · simp at hPend
      · simp only [↓reduceIte, ok.injEq, decide_eq_true_eq] at hPend
        exact ⟨rfl, rfl, by scalar_tac⟩
  · rintro ⟨hLock, hBatch, hPos⟩
    subst hLock hBatch
    have hGt : pending_count > 0#usize := by scalar_tac
    simp [decide_lifecycle_background_pending, hGt]

@[qedup.proof of := DecideReconcileTargetRouting]
theorem decide_reconcile_target_routing_ok :
    DecideReconcileTargetRouting := by
  intro record_ok record_matches record_current op is_resumed_exec
  constructor
  · intro hSkip
    rcases hSkip with h1 | h2 | h3
    · subst h1
      simp [decide_reconcile_target]
    · subst h2
      cases record_ok <;> simp [decide_reconcile_target]
    · subst h3
      cases record_ok <;> cases record_matches <;> simp [decide_reconcile_target]
  · intro h1 h2 h3
    subst h1 h2 h3
    refine ⟨?_, ?_, ?_, ?_, ?_⟩
    · simp [decide_reconcile_target]
    · simp [decide_reconcile_target]
    · simp [decide_reconcile_target]
    · intro hRes hOp
      subst hRes
      rcases hOp with hOp | hOp | hOp <;> subst hOp <;> simp [decide_reconcile_target]
    · intro hNotRes hOp
      subst hNotRes
      rcases hOp with hOp | hOp <;> subst hOp <;> simp [decide_reconcile_target]

@[qedup.proof of := DecideReconcileUnloadObservationIff]
theorem decide_reconcile_unload_observation_iff_ok :
    DecideReconcileUnloadObservationIff := by
  intro host_ok matches_request has_unloaded has_continued deadline_ok
  refine ⟨?_, ?_, ?_, ?_⟩
  · constructor
    · intro h
      cases host_ok <;> cases matches_request <;> cases has_unloaded <;>
        cases has_continued <;> cases deadline_ok <;>
        simp [decide_reconcile_unload_observation] at h ⊢
    · rintro ⟨h1, h2, h3, h4⟩
      subst h1 h2 h3 h4
      cases has_unloaded <;> simp [decide_reconcile_unload_observation]
  · constructor
    · intro h
      cases host_ok <;> cases matches_request <;> cases has_unloaded <;>
        cases has_continued <;> cases deadline_ok <;>
        simp [decide_reconcile_unload_observation] at h ⊢
    · rintro ⟨h1, h2, h3, h4, h5⟩
      subst h1 h2 h3 h4 h5
      simp [decide_reconcile_unload_observation]
  · constructor
    · intro h
      cases host_ok <;> cases matches_request <;> cases has_unloaded <;>
        cases has_continued <;> cases deadline_ok <;>
        simp [decide_reconcile_unload_observation] at h ⊢
    · rintro ⟨h1, h2, hOr, h4⟩
      subst h1 h2 h4
      rcases hOr with hUnl | hCont
      · subst hUnl
        cases has_continued <;> simp [decide_reconcile_unload_observation]
      · subst hCont
        cases has_unloaded <;> simp [decide_reconcile_unload_observation]
  · constructor
    · intro h
      cases host_ok <;> cases matches_request <;> cases has_unloaded <;>
        cases has_continued <;> cases deadline_ok <;>
        simp [decide_reconcile_unload_observation] at h ⊢
    · rintro (hHost | hMatch | ⟨hNoUnl, hNoCont⟩)
      · subst hHost; simp [decide_reconcile_unload_observation]
      · subst hMatch; cases host_ok <;> simp [decide_reconcile_unload_observation]
      · subst hNoUnl hNoCont
        cases host_ok <;> cases matches_request <;> simp [decide_reconcile_unload_observation]

@[qedup.proof of := DecideReconcileTerminalObservationIff]
theorem decide_reconcile_terminal_observation_iff_ok :
    DecideReconcileTerminalObservationIff := by
  intro host_ok matches_request is_cleaned
  constructor
  · intro h
    cases host_ok <;> cases matches_request <;> cases is_cleaned <;>
      simp [decide_reconcile_terminal_observation] at h ⊢
  · rintro ⟨h1, h2, h3⟩
    subst h1 h2 h3
    simp [decide_reconcile_terminal_observation]

@[qedup.proof of := DecideReconcileTerminalObservationNotReadyIff]
theorem decide_reconcile_terminal_observation_not_ready_iff_ok :
    DecideReconcileTerminalObservationNotReadyIff := by
  intro host_ok matches_request is_cleaned
  constructor
  · intro h
    cases host_ok <;> cases matches_request <;> cases is_cleaned <;>
      simp [decide_reconcile_terminal_observation] at h ⊢
  · rintro (h1 | h2 | h3)
    · subst h1; simp [decide_reconcile_terminal_observation]
    · subst h2; cases host_ok <;> simp [decide_reconcile_terminal_observation]
    · subst h3; cases host_ok <;> cases matches_request <;> simp [decide_reconcile_terminal_observation]

@[qedup.proof of := DecideReconcileTerminalConfirmIff]
theorem decide_reconcile_terminal_confirm_iff_ok :
    DecideReconcileTerminalConfirmIff := by
  intro observe_saved host_confirm_ok host_confirm_matches confirm_saved
  refine ⟨?_, ?_, ?_, ?_⟩
  · constructor
    · intro h
      cases observe_saved <;> cases host_confirm_ok <;>
        cases host_confirm_matches <;> cases confirm_saved <;>
        simp [decide_reconcile_terminal_confirm] at h ⊢
    · rintro ⟨h1, h2, h3, h4⟩
      subst h1 h2 h3 h4
      simp [decide_reconcile_terminal_confirm]
  · intro hFatal
    subst hFatal
    simp [decide_reconcile_terminal_confirm]
  · constructor
    · intro h
      cases observe_saved <;> cases host_confirm_ok <;>
        cases host_confirm_matches <;> cases confirm_saved <;>
        simp [decide_reconcile_terminal_confirm] at h ⊢
    · rintro (h1 | ⟨h1, h2, h3, h4⟩)
      · subst h1; simp [decide_reconcile_terminal_confirm]
      · subst h1 h2 h3 h4; simp [decide_reconcile_terminal_confirm]
  · constructor
    · intro h
      cases observe_saved <;> cases host_confirm_ok <;>
        cases host_confirm_matches <;> cases confirm_saved <;>
        simp [decide_reconcile_terminal_confirm] at h ⊢
    · rintro (h1 | ⟨h1, hRest⟩)
      · subst h1; simp [decide_reconcile_terminal_confirm]
      · subst h1
        rcases hRest with h2 | h3 | h4
        · subst h2; simp [decide_reconcile_terminal_confirm]
        · subst h3; cases host_confirm_ok <;> simp [decide_reconcile_terminal_confirm]
        · subst h4
          cases host_confirm_ok <;> cases host_confirm_matches <;>
            simp [decide_reconcile_terminal_confirm]

@[qedup.proof of := DecideWaitRunningStepIff]
theorem decide_wait_running_step_iff_ok :
    DecideWaitRunningStepIff := by
  intro intent_matches is_terminating observed phase has_running_facts
    now_ms end_at_ms post_deadline_ok
  refine ⟨?_, ?_, ?_, ?_⟩
  · constructor
    · intro h
      unfold decide_wait_running_step at h
      cases intent_matches
      · simp at h
      · cases is_terminating
        · cases observed
          · simp at h
          · cases phase <;> simp only [bind_tc_ok] at h
            · simp at h
            · cases has_running_facts
              · simp at h
              · by_cases hLt : now_ms < end_at_ms
                · cases post_deadline_ok
                  · simp [hLt] at h
                  · exact ⟨rfl, rfl, rfl, rfl, rfl, by scalar_tac, rfl⟩
                · simp [hLt] at h
            · simp at h
            · simp at h
        · simp at h
    · rintro ⟨h1, h2, h3, h4, h5, hLt, h7⟩
      subst h1 h2 h3 h4 h5 h7
      have hLt' : now_ms < end_at_ms := by scalar_tac
      simp [decide_wait_running_step, hLt']
  · constructor
    · intro hFail
      unfold decide_wait_running_step at hFail
      cases intent_matches
      · exact Or.inl rfl
      · cases is_terminating
        · cases observed
          · simp at hFail
          · cases phase <;> simp only [bind_tc_ok] at hFail
            · simp at hFail
            · cases has_running_facts
              · exact Or.inr (Or.inr ⟨rfl, rfl, rfl⟩)
              · by_cases hLt : now_ms < end_at_ms
                · cases post_deadline_ok <;> simp [hLt] at hFail
                · simp [hLt] at hFail
            · simp at hFail
            · simp at hFail
        · exact Or.inr (Or.inl rfl)
    · rintro (hMis | hTerm | ⟨hObs, hPhase, hNoFacts⟩)
      · subst hMis; simp [decide_wait_running_step]
      · subst hTerm; cases intent_matches <;> simp [decide_wait_running_step]
      · subst hObs hPhase hNoFacts
        cases intent_matches <;> cases is_terminating <;> simp [decide_wait_running_step]
  · constructor
    · intro hTo
      unfold decide_wait_running_step at hTo
      cases intent_matches
      · simp at hTo
      · cases is_terminating
        · cases observed
          · simp at hTo
          · cases phase <;> simp only [bind_tc_ok] at hTo
            · simp at hTo
            · cases has_running_facts
              · simp at hTo
              · by_cases hLt : now_ms < end_at_ms
                · cases post_deadline_ok
                  · exact ⟨rfl, rfl, rfl, rfl, rfl, by scalar_tac, rfl⟩
                  · simp [hLt] at hTo
                · simp [hLt] at hTo
            · simp at hTo
            · simp at hTo
        · simp at hTo
    · rintro ⟨h1, h2, h3, h4, h5, hLt, h7⟩
      subst h1 h2 h3 h4 h5 h7
      have hLt' : now_ms < end_at_ms := by scalar_tac
      simp [decide_wait_running_step, hLt']
  · constructor
    · intro hRetry
      unfold decide_wait_running_step at hRetry
      cases intent_matches
      · simp at hRetry
      · cases is_terminating
        · cases observed
          · exact ⟨rfl, rfl, Or.inl rfl⟩
          · cases phase <;> simp only [bind_tc_ok] at hRetry
            · exact ⟨rfl, rfl, Or.inr (Or.inl (by intro h; cases h))⟩
            · cases has_running_facts
              · simp at hRetry
              · by_cases hLt : now_ms < end_at_ms
                · cases post_deadline_ok <;> simp [hLt] at hRetry
                · exact ⟨rfl, rfl, Or.inr (Or.inr ⟨rfl, by scalar_tac⟩)⟩
            · exact ⟨rfl, rfl, Or.inr (Or.inl (by intro h; cases h))⟩
            · exact ⟨rfl, rfl, Or.inr (Or.inl (by intro h; cases h))⟩
        · simp at hRetry
    · rintro ⟨h1, h2, hCond⟩
      subst h1 h2
      rcases hCond with hNotObs | hNotRun | ⟨hFacts, hGe⟩
      · subst hNotObs; simp [decide_wait_running_step]
      · cases observed
        · simp [decide_wait_running_step]
        · cases phase
          · simp [decide_wait_running_step]
          · exact False.elim (hNotRun rfl)
          · simp [decide_wait_running_step]
          · simp [decide_wait_running_step]
      · subst hFacts
        have hNotLt : ¬(now_ms < end_at_ms) := by scalar_tac
        cases observed
        · simp [decide_wait_running_step]
        · cases phase <;> simp [decide_wait_running_step, hNotLt]

@[qedup.proof of := DecideWaitTerminalAbsentIff]
theorem decide_wait_terminal_absent_iff_ok :
    DecideWaitTerminalAbsentIff := by
  intro last_retired_present last_retired_cleaned last_retired_matches deadline_ok
  refine ⟨?_, ?_, ?_, ?_, ?_⟩
  · constructor
    · intro h
      cases last_retired_present <;> cases last_retired_cleaned <;>
        cases last_retired_matches <;> cases deadline_ok <;>
        simp [decide_wait_terminal_absent] at h ⊢
    · rintro ⟨h1, h2, h3, h4⟩
      subst h1 h2 h3 h4
      simp [decide_wait_terminal_absent]
  · intro hDead
    subst hDead
    simp [decide_wait_terminal_absent]
  · constructor
    · intro h
      cases last_retired_present <;> cases last_retired_cleaned <;>
        cases last_retired_matches <;> cases deadline_ok <;>
        simp [decide_wait_terminal_absent] at h ⊢
    · intro hDead
      subst hDead
      simp [decide_wait_terminal_absent]
  · constructor
    · intro h
      cases last_retired_present <;> cases last_retired_cleaned <;>
        cases last_retired_matches <;> cases deadline_ok <;>
        simp [decide_wait_terminal_absent] at h ⊢
    · rintro ⟨hDead, hBad⟩
      subst hDead
      rcases hBad with h1 | h2 | h3
      · subst h1; simp [decide_wait_terminal_absent]
      · subst h2; cases last_retired_present <;> simp [decide_wait_terminal_absent]
      · subst h3
        cases last_retired_present <;> cases last_retired_cleaned <;>
          simp [decide_wait_terminal_absent]
  · intro hRetry
    cases last_retired_present <;> cases last_retired_cleaned <;>
      cases last_retired_matches <;> cases deadline_ok <;>
      simp [decide_wait_terminal_absent] at hRetry

@[qedup.proof of := DecideWaitTerminalPresentIff]
theorem decide_wait_terminal_present_iff_ok :
    DecideWaitTerminalPresentIff := by
  intro has_current_op intent_matches has_terminal terminal_cleaned
    terminal_matches deadline_ok
  refine ⟨?_, ?_, ?_, ?_, ?_⟩
  · constructor
    · intro h
      cases has_current_op <;> cases intent_matches <;> cases has_terminal <;>
        cases terminal_cleaned <;> cases terminal_matches <;> cases deadline_ok <;>
        simp [decide_wait_terminal_present] at h ⊢
    · rintro ⟨h1, h2, h3, h4, h5, h6⟩
      subst h1 h2 h3 h4 h5 h6
      simp [decide_wait_terminal_present]
  · intro hFail
    rcases hFail with hNoOp | hMis
    · subst hNoOp
      simp [decide_wait_terminal_present]
    · subst hMis
      cases has_current_op <;> simp [decide_wait_terminal_present]
  · constructor
    · intro h
      cases has_current_op <;> cases intent_matches <;> cases has_terminal <;>
        cases terminal_cleaned <;> cases terminal_matches <;> cases deadline_ok <;>
        simp [decide_wait_terminal_present] at h ⊢
    · rintro (hNoOp | hMis)
      · subst hNoOp; simp [decide_wait_terminal_present]
      · subst hMis; cases has_current_op <;> simp [decide_wait_terminal_present]
  · constructor
    · intro h
      cases has_current_op <;> cases intent_matches <;> cases has_terminal <;>
        cases terminal_cleaned <;> cases terminal_matches <;> cases deadline_ok <;>
        simp [decide_wait_terminal_present] at h ⊢
    · rintro ⟨h1, h2, h3, h4, h5, h6⟩
      subst h1 h2 h3 h4 h5 h6
      simp [decide_wait_terminal_present]
  · constructor
    · intro h
      cases has_current_op <;> cases intent_matches <;> cases has_terminal <;>
        cases terminal_cleaned <;> cases terminal_matches <;> cases deadline_ok <;>
        simp [decide_wait_terminal_present] at h ⊢
    · rintro ⟨h1, h2, hBad⟩
      subst h1 h2
      rcases hBad with h3 | h4 | h5
      · subst h3; simp [decide_wait_terminal_present]
      · subst h4; cases has_terminal <;> simp [decide_wait_terminal_present]
      · subst h5
        cases has_terminal <;> cases terminal_cleaned <;>
          simp [decide_wait_terminal_present]

end Proofs.Units.CenterService.LifecycleDispatch
