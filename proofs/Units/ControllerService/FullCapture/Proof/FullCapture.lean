import Qedup
import Proofs.Units.ControllerService.FullCapture.Contract

namespace Proofs.Units.ControllerService.FullCapture

open scoped Classical
open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.sandbox_controller_core.ids
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.full.claim
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.full.end
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.full.unloaded

@[qedup.proof of := PermitsProtectedDispatchBlocksNonterminalTeardown]
theorem permits_protected_dispatch_blocks_nonterminal_teardown_ok :
    PermitsProtectedDispatchBlocksNonterminalTeardown := by
  intro s e g v slot
  simp [permits_protected_dispatch, bind_tc_ok]

@[qedup.proof of := PermitsProtectedDispatchAllowsTerminalStop]
theorem permits_protected_dispatch_allows_terminal_stop_ok :
    PermitsProtectedDispatchAllowsTerminalStop := by
  intro cmd unfinished_capture
  cases cmd <;> cases unfinished_capture <;>
    simp [permits_protected_dispatch, bind_tc_ok]

@[qedup.proof of := PermitsCaptureAfterEndBlocksFreezeAndSeal]
theorem permits_capture_after_end_blocks_freeze_and_seal_ok :
    PermitsCaptureAfterEndBlocksFreezeAndSeal := by
  intro s e g v f sn m completed endRec
  simp [permits_capture_after_end, core.option.Option.is_none, bind_tc_ok]

@[qedup.proof of := RowReadyForUnloadedRequiresPausedStoppedAndCapture]
theorem row_ready_for_unloaded_requires_paused_stopped_and_capture_ok :
    RowReadyForUnloadedRequiresPausedStoppedAndCapture := by
  intro row op plan hNotReady
  unfold row_ready_for_unloaded
  rcases hNotReady with hTerm | hPhase | hVm | hCapture
  · simp [hTerm]
  · cases hT : row.terminal
    · simp [sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
        hPhase, bind_tc_ok]
    · simp
  · cases hT : row.terminal
    · simp only [Bool.false_eq_true, ↓reduceIte,
        sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq, bind_tc_ok]
      by_cases hP : row.phase = Phase.Paused
      · simp [hP, hVm]
      · simp [hP]
    · simp
  · cases hT : row.terminal
    · simp only [Bool.false_eq_true, ↓reduceIte,
        sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq, bind_tc_ok]
      by_cases hP : row.phase = Phase.Paused
      · simp only [hP, decide_true, ↓reduceIte]
        cases hV : row.current_vm with
        | some _ => simp [core.option.Option.is_none]
        | none =>
          simp only [core.option.Option.is_none, ↓reduceIte]
          cases hOp : row.current_operation with
          | none => simp [core.option.Option.is_some_and, bind_tc_ok]
          | some x =>
            simp only [core.option.Option.is_some_and,
              row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
              sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
              bind_tc_ok]
            by_cases hId : x.id = op
            · simp only [hId, decide_true, ↓reduceIte]
              cases hSnap : row.durable_snapshot <;> cases hTarget : plan.target_snapshot <;>
                simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq,
                  sandbox_controller_core.model.RestoreSource.Insts.CoreCmpPartialEqRestoreSource.eq,
                  bind_tc_ok, hCapture, core.option.Option.is_some_and] <;>
                try (split_ifs <;> simp [hCapture, core.option.Option.is_some_and])
            · simp [hId]
      · simp [hP]
    · simp

end Proofs.Units.ControllerService.FullCapture
